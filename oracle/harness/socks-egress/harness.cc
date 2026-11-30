#include <cstdint>
#include <iostream>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "base/command_line.h"
#include "base/containers/span.h"
#include "base/feature_list.h"
#include "base/functional/bind.h"
#include "base/memory/raw_ptr.h"
#include "base/memory_coordinator/dummy_memory_consumer_registry.h"
#include "base/memory_coordinator/memory_consumer_registry.h"
#include "base/run_loop.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "base/time/time.h"
#include "net/base/address_list.h"
#include "net/base/io_buffer.h"
#include "net/base/ip_endpoint.h"
#include "net/base/net_errors.h"
#include "net/base/network_anonymization_key.h"
#include "net/base/privacy_mode.h"
#include "net/base/proxy_chain.h"
#include "net/base/request_priority.h"
#include "net/dns/public/secure_dns_policy.h"
#include "net/http/http_network_session.h"
#include "net/http/http_transaction_factory.h"
#include "net/log/net_log_with_source.h"
#include "net/proxy_resolution/configured_proxy_resolution_service.h"
#include "net/proxy_resolution/proxy_config.h"
#include "net/proxy_resolution/proxy_config_with_annotation.h"
#include "net/proxy_resolution/proxy_info.h"
#include "net/proxy_resolution/proxy_resolution_request.h"
#include "net/socket/client_socket_factory.h"
#include "net/socket/connect_job.h"
#include "net/socket/connect_job_factory.h"
#include "net/socket/datagram_client_socket.h"
#include "net/socket/socket_performance_watcher.h"
#include "net/socket/socket_tag.h"
#include "net/socket/ssl_client_socket.h"
#include "net/socket/stream_socket.h"
#include "net/socket/transport_client_socket.h"
#include "net/traffic_annotation/network_traffic_annotation_test_helper.h"
#include "net/url_request/url_request_context.h"
#include "net/url_request/url_request_context_builder.h"
#include "url/gurl.h"
#include "url/scheme_host_port.h"

namespace {

constexpr size_t kMaxSegment = 16 * 1024;
constexpr int kTunnelReadSize = 4096;

enum class RelayConnect : uint8_t { kAccept = 0, kRefuse = 1, kHang = 2 };
enum class WriteKind : uint8_t { kAccept = 0, kHang = 1, kReset = 2 };
enum class End : uint8_t { kClose = 0, kReset = 1, kHang = 2 };

struct WriteStep {
  WriteKind kind;
  uint16_t limit;
};

struct Record {
  std::string url;
  RelayConnect connect = RelayConnect::kAccept;
  std::vector<WriteStep> writes;
  std::vector<std::string> segments;
  End end = End::kClose;
  std::string tunnel_data;
  uint32_t elapse_ms = 0;
  bool cancel = false;
};

class Reader {
 public:
  explicit Reader(std::string_view data) : data_(data) {}
  bool U8(uint8_t* out) {
    if (data_.size() < 1) return false;
    *out = static_cast<uint8_t>(data_[0]);
    data_.remove_prefix(1);
    return true;
  }
  bool U16(uint32_t* out) {
    if (data_.size() < 2) return false;
    *out = (static_cast<uint32_t>(static_cast<uint8_t>(data_[0])) << 8) | static_cast<uint8_t>(data_[1]);
    data_.remove_prefix(2);
    return true;
  }
  bool U32(uint32_t* out) {
    if (data_.size() < 4) return false;
    *out = (static_cast<uint32_t>(static_cast<uint8_t>(data_[0])) << 24) |
           (static_cast<uint32_t>(static_cast<uint8_t>(data_[1])) << 16) |
           (static_cast<uint32_t>(static_cast<uint8_t>(data_[2])) << 8) | static_cast<uint8_t>(data_[3]);
    data_.remove_prefix(4);
    return true;
  }
  bool Bytes(uint32_t size, std::string* out) {
    if (data_.size() < size) return false;
    out->assign(data_.substr(0, size));
    data_.remove_prefix(size);
    return true;
  }
  bool Short(std::string* out) {
    uint32_t size;
    return U16(&size) && Bytes(size, out);
  }
  bool Long(std::string* out) {
    uint32_t size;
    return U32(&size) && Bytes(size, out);
  }
  bool Empty() const { return data_.empty(); }

 private:
  std::string_view data_;
};

std::optional<Record> Decode(std::string_view input) {
  Reader reader(input);
  Record record;
  uint8_t byte;
  uint32_t count, value;
  if (!reader.U8(&byte) || byte != 1) return std::nullopt;
  if (!reader.Short(&record.url)) return std::nullopt;
  if (!reader.U8(&byte) || byte > 2) return std::nullopt;
  record.connect = static_cast<RelayConnect>(byte);
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    if (!reader.U8(&byte) || byte > 2 || !reader.U16(&value)) return std::nullopt;
    if (byte == 0 && value == 0) return std::nullopt;
    if (byte != 0 && value != 0) return std::nullopt;
    record.writes.push_back({static_cast<WriteKind>(byte), static_cast<uint16_t>(value)});
  }
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    record.segments.emplace_back();
    if (!reader.Long(&record.segments.back()) || record.segments.back().empty() ||
        record.segments.back().size() > kMaxSegment) {
      return std::nullopt;
    }
  }
  if (!reader.U8(&byte) || byte > 2) return std::nullopt;
  record.end = static_cast<End>(byte);
  if (!reader.Short(&record.tunnel_data)) return std::nullopt;
  if (!reader.U32(&record.elapse_ms)) return std::nullopt;
  if (!reader.U8(&byte) || byte > 1) return std::nullopt;
  record.cancel = byte == 1;
  if (!reader.Empty()) return std::nullopt;
  return record;
}

enum class ConnectState { kAccepted, kRefused, kPending };

struct Connection {
  std::string address;
  ConnectState state = ConnectState::kPending;
  std::string sent;
  bool closed = false;
};

class ScriptedRelay {
 public:
  explicit ScriptedRelay(const Record& record) : record_(&record) {}

  bool Exhausted() const { return segment_ >= record_->segments.size(); }

  int Read(net::IOBuffer* buf, int buf_len) {
    if (segment_ < record_->segments.size()) {
      const std::string& segment = record_->segments[segment_];
      size_t size = std::min<size_t>(buf_len, segment.size() - offset_);
      buf->span().copy_prefix_from(base::as_byte_span(segment).subspan(offset_, size));
      offset_ += size;
      if (offset_ == segment.size()) {
        ++segment_;
        offset_ = 0;
      }
      return static_cast<int>(size);
    }
    switch (record_->end) {
      case End::kClose:
        return 0;
      case End::kReset:
        return net::ERR_CONNECTION_RESET;
      case End::kHang:
        return net::ERR_IO_PENDING;
    }
  }

  int Write(std::string_view data, Connection* connection) {
    if (write_ < record_->writes.size()) {
      const WriteStep& step = record_->writes[write_];
      switch (step.kind) {
        case WriteKind::kHang:
          return net::ERR_IO_PENDING;
        case WriteKind::kReset:
          ++write_;
          return net::ERR_CONNECTION_RESET;
        case WriteKind::kAccept: {
          ++write_;
          size_t size = std::min<size_t>(step.limit, data.size());
          connection->sent.append(data.substr(0, size));
          return static_cast<int>(size);
        }
      }
    }
    connection->sent.append(data);
    return static_cast<int>(data.size());
  }

 private:
  raw_ptr<const Record> record_;
  size_t segment_ = 0;
  size_t offset_ = 0;
  size_t write_ = 0;
};

class ScriptedSocket : public net::TransportClientSocket {
 public:
  ScriptedSocket(const Record& record, ScriptedRelay* relay, Connection* connection)
      : record_(&record), relay_(relay), connection_(connection) {}
  ~ScriptedSocket() override { connection_->closed = true; }

  int Bind(const net::IPEndPoint&) override { return net::OK; }
  int Connect(net::CompletionOnceCallback callback) override {
    switch (record_->connect) {
      case RelayConnect::kAccept:
        connection_->state = ConnectState::kAccepted;
        connected_ = true;
        return net::OK;
      case RelayConnect::kRefuse:
        connection_->state = ConnectState::kRefused;
        return net::ERR_CONNECTION_REFUSED;
      case RelayConnect::kHang:
        pending_connect_ = std::move(callback);
        return net::ERR_IO_PENDING;
    }
  }
  void Disconnect() override {
    connected_ = false;
    connection_->closed = true;
  }
  bool IsConnected() const override { return connected_ && !connection_->closed; }
  bool IsConnectedAndIdle() const override { return IsConnected() && relay_->Exhausted(); }
  int GetPeerAddress(net::IPEndPoint* address) const override {
    *address = net::IPEndPoint(net::IPAddress(127, 0, 0, 1), 1080);
    return net::OK;
  }
  int GetLocalAddress(net::IPEndPoint* address) const override {
    *address = net::IPEndPoint(net::IPAddress(127, 0, 0, 1), 40000);
    return net::OK;
  }
  const net::NetLogWithSource& NetLog() const override { return net_log_; }
  bool WasEverUsed() const override { return used_; }
  net::NextProto GetNegotiatedProtocol() const override { return net::NextProto::kProtoUnknown; }
  bool GetSSLInfo(net::SSLInfo*) override { return false; }
  int64_t GetTotalReceivedBytes() const override { return 0; }
  void ApplySocketTag(const net::SocketTag&) override {}
  int SetReceiveBufferSize(int32_t) override { return net::OK; }
  int SetSendBufferSize(int32_t) override { return net::OK; }

  int Read(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback callback) override {
    used_ = true;
    int rv = relay_->Read(buf, buf_len);
    if (rv == net::ERR_IO_PENDING) pending_read_ = std::move(callback);
    return rv;
  }

  int Write(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback callback,
            const net::NetworkTrafficAnnotationTag&) override {
    used_ = true;
    int rv = relay_->Write(base::as_string_view(buf->first(static_cast<size_t>(buf_len))), connection_);
    if (rv == net::ERR_IO_PENDING) pending_write_ = std::move(callback);
    return rv;
  }

 private:
  raw_ptr<const Record> record_;
  raw_ptr<ScriptedRelay> relay_;
  raw_ptr<Connection> connection_;
  net::NetLogWithSource net_log_;
  bool connected_ = false;
  bool used_ = false;
  net::CompletionOnceCallback pending_connect_;
  net::CompletionOnceCallback pending_read_;
  net::CompletionOnceCallback pending_write_;
};

class ScriptedSocketFactory : public net::ClientSocketFactory {
 public:
  explicit ScriptedSocketFactory(const Record& record) : record_(&record), relay_(record) {}

  std::unique_ptr<net::DatagramClientSocket> CreateDatagramClientSocket(net::DatagramSocket::BindType,
                                                                        net::handles::NetworkHandle, net::NetLog*,
                                                                        const net::NetLogSource&) override {
    std::cerr << "unexpected datagram socket\n";
    std::abort();
  }
  std::unique_ptr<net::TransportClientSocket> CreateTransportClientSocket(
      const net::AddressList& addresses, net::handles::NetworkHandle, std::unique_ptr<net::SocketPerformanceWatcher>,
      net::NetworkQualityEstimator*, net::NetLog*, const net::NetLogSource&) override {
    if (addresses.size() != 1) {
      std::cerr << "unexpected address list of " << addresses.size() << " entries\n";
      std::abort();
    }
    connections_.push_back(std::make_unique<Connection>());
    connections_.back()->address = addresses.front().ToString();
    return std::make_unique<ScriptedSocket>(*record_, &relay_, connections_.back().get());
  }
  std::unique_ptr<net::SSLClientSocket> CreateSSLClientSocket(net::SSLClientContext*, std::unique_ptr<net::StreamSocket>,
                                                              const net::HostPortPair&, const net::SSLConfig&) override {
    std::cerr << "unexpected TLS socket\n";
    std::abort();
  }

  const std::vector<std::unique_ptr<Connection>>& connections() const { return connections_; }

 private:
  raw_ptr<const Record> record_;
  ScriptedRelay relay_;
  std::vector<std::unique_ptr<Connection>> connections_;
};

class JobOwner : public net::ConnectJob::Delegate {
 public:
  void Start(std::unique_ptr<net::ConnectJob> job) {
    job_ = std::move(job);
    int rv = job_->Connect();
    if (rv != net::ERR_IO_PENDING) Finish(rv);
  }

  void OnConnectJobComplete(int result, net::ConnectJob* job) override {
    if (job != job_.get()) {
      std::cerr << "completion from an unknown connect job\n";
      std::abort();
    }
    Finish(result);
  }

  void OnNeedsProxyAuth(const net::HttpResponseInfo&, net::HttpAuthController*, base::OnceClosure,
                        net::ConnectJob*) override {
    std::cerr << "unexpected proxy auth challenge\n";
    std::abort();
  }

  void Cancel() { job_.reset(); }

  std::optional<int> result() const { return result_; }
  std::unique_ptr<net::StreamSocket> TakeSocket() { return std::move(socket_); }

 private:
  void Finish(int result) {
    result_ = result;
    if (result == net::OK) socket_ = job_->PassSocket();
    job_.reset();
  }

  std::unique_ptr<net::ConnectJob> job_;
  std::optional<int> result_;
  std::unique_ptr<net::StreamSocket> socket_;
};

struct Completion {
  bool done = false;
  int result = net::ERR_IO_PENDING;
};

net::CompletionOnceCallback Capture(Completion& completion) {
  completion = Completion();
  return base::BindOnce(
      [](Completion* completion, int result) {
        completion->done = true;
        completion->result = result;
      },
      &completion);
}

int Await(int rv, Completion& completion) {
  if (rv != net::ERR_IO_PENDING) return rv;
  base::RunLoop().RunUntilIdle();
  return completion.done ? completion.result : net::ERR_IO_PENDING;
}

std::string ResultName(int rv) { return rv == net::OK ? "OK" : net::ErrorToShortString(rv); }

std::string Execute(std::string_view input, base::test::TaskEnvironment& environment) {
  std::optional<Record> decoded = Decode(input);
  if (!decoded) return "invalid record\n";
  const Record& record = *decoded;
  GURL url(record.url);
  if (!url.is_valid() || url.spec() != record.url || !url.SchemeIs("http")) return "invalid url\n";

  ScriptedSocketFactory factory(record);
  net::URLRequestContextBuilder builder;
  builder.DisableHttpCache();
  net::ProxyConfig proxy_config;
  proxy_config.proxy_rules().ParseFromString("socks5://127.0.0.1:1080");
  proxy_config.proxy_rules().bypass_rules.ParseFromString("<-loopback>");
  builder.set_proxy_resolution_service(net::ConfiguredProxyResolutionService::CreateFixedForTest(
      net::ProxyConfigWithAnnotation(proxy_config, TRAFFIC_ANNOTATION_FOR_TESTS)));
  builder.set_client_socket_factory_for_testing(&factory);
  std::unique_ptr<net::URLRequestContext> context = builder.Build();
  net::HttpNetworkSession* session = context->http_transaction_factory()->GetSession();

  net::ProxyInfo proxy_info;
  std::unique_ptr<net::ProxyResolutionRequest> proxy_request;
  Completion resolved;
  int rv = Await(context->proxy_resolution_service()->ResolveProxy(
                     url, "GET", net::NetworkAnonymizationKey(), net::handles::kInvalidNetworkHandle, &proxy_info,
                     Capture(resolved), &proxy_request, net::NetLogWithSource(), net::DEFAULT_PRIORITY),
                 resolved);
  if (rv != net::OK) return "proxy-resolution " + ResultName(rv) + "\n";
  net::ProxyChain appliance(net::ProxyServer::SCHEME_SOCKS5, net::HostPortPair("127.0.0.1", 1080));
  if (proxy_info.proxy_chain() != appliance) return "proxy " + proxy_info.ToDebugString() + "\n";

  std::string output;
  {
    net::CommonConnectJobParams common = session->CreateCommonConnectJobParams(false);
    net::ConnectJobFactory connect_job_factory;
    JobOwner owner;
    owner.Start(connect_job_factory.CreateConnectJob(
        url::SchemeHostPort(url), proxy_info.proxy_chain(), TRAFFIC_ANNOTATION_FOR_TESTS, {},
        net::ConnectJobFactory::AlpnMode::kHttpAll, false, net::PRIVACY_MODE_DISABLED,
        net::OnHostResolutionCallback(), net::DEFAULT_PRIORITY, net::SocketTag(), net::NetworkAnonymizationKey(),
        net::SecureDnsPolicy::kAllow, false, &common, net::handles::kInvalidNetworkHandle, &owner));
    base::RunLoop().RunUntilIdle();
    if (record.elapse_ms > 0) environment.FastForwardBy(base::Milliseconds(record.elapse_ms));

    std::string tunnel_write = "-";
    std::string tunnel_end = "-";
    std::string tunnel;
    std::unique_ptr<net::StreamSocket> socket;
    if (owner.result() == net::OK) {
      socket = owner.TakeSocket();
      Completion completion;
      int written = net::OK;
      size_t offset = 0;
      while (offset < record.tunnel_data.size()) {
        auto buffer = base::MakeRefCounted<net::StringIOBuffer>(record.tunnel_data.substr(offset));
        written = Await(socket->Write(buffer.get(), buffer->size(), Capture(completion), TRAFFIC_ANNOTATION_FOR_TESTS),
                        completion);
        if (written <= 0) break;
        offset += static_cast<size_t>(written);
        written = net::OK;
      }
      tunnel_write = ResultName(written);
      if (written == net::OK) {
        auto buffer = base::MakeRefCounted<net::IOBufferWithSize>(kTunnelReadSize);
        for (;;) {
          int read = Await(socket->Read(buffer.get(), kTunnelReadSize, Capture(completion)), completion);
          if (read > 0) {
            tunnel.append(base::as_string_view(buffer->first(static_cast<size_t>(read))));
            continue;
          }
          tunnel_end = read == 0 ? "EOF" : ResultName(read);
          break;
        }
      }
    }
    std::string result = owner.result() ? ResultName(*owner.result()) : "ERR_IO_PENDING";
    if (record.cancel) {
      owner.Cancel();
      socket.reset();
    }

    output += "result " + result + "\n";
    output += "tunnel-write " + tunnel_write + "\n";
    output += "tunnel " + std::to_string(tunnel.size()) + "\n" + tunnel + "\n";
    output += "tunnel-end " + tunnel_end + "\n";
    for (const auto& connection : factory.connections()) {
      const char* state = connection->state == ConnectState::kAccepted  ? "accepted"
                          : connection->state == ConnectState::kRefused ? "refused"
                                                                         : "pending";
      output += "connection " + connection->address + " " + state + " " + (connection->closed ? "closed" : "live") + "\n";
      output += "sent " + std::to_string(connection->sent.size()) + "\n" + connection->sent + "\n";
    }
    socket.reset();
    owner.Cancel();
  }
  base::RunLoop().RunUntilIdle();
  return output;
}

bool ReadExact(char* data, size_t size) {
  std::cin.read(data, static_cast<std::streamsize>(size));
  return static_cast<size_t>(std::cin.gcount()) == size;
}

}  // namespace

int main(int argc, char** argv) {
  base::CommandLine::Init(argc, argv);
  TestTimeouts::Initialize();
  base::FeatureList::InitInstance("", "");
  base::ScopedMemoryConsumerRegistry<base::DummyMemoryConsumerRegistry> memory_consumers;
  base::test::TaskEnvironment environment(base::test::TaskEnvironment::MainThreadType::IO,
                                          base::test::TaskEnvironment::TimeSource::MOCK_TIME,
                                          base::test::TaskEnvironment::ThreadPoolExecutionMode::QUEUED);
  char magic[4];
  if (!ReadExact(magic, 4) || std::string(magic, 4) != "MGB1") return 1;
  std::cout.write("MGB1", 4).flush();
  for (;;) {
    std::cin.read(magic, 4);
    if (std::cin.gcount() == 0 && std::cin.eof()) return 0;
    if (std::cin.gcount() != 4) return 1;
    uint32_t size = (static_cast<uint32_t>(static_cast<uint8_t>(magic[0])) << 24) |
                    (static_cast<uint32_t>(static_cast<uint8_t>(magic[1])) << 16) |
                    (static_cast<uint32_t>(static_cast<uint8_t>(magic[2])) << 8) | static_cast<uint8_t>(magic[3]);
    std::string input(size, '\0');
    if (!ReadExact(input.data(), size)) return 1;
    std::string output = Execute(input, environment);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16), static_cast<char>(length >> 8),
                      static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
