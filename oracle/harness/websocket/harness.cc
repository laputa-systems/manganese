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
#include "base/memory/scoped_refptr.h"
#include "base/memory_coordinator/dummy_memory_consumer_registry.h"
#include "base/memory_coordinator/memory_consumer_registry.h"
#include "base/run_loop.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "net/base/auth.h"
#include "net/base/io_buffer.h"
#include "net/base/ip_endpoint.h"
#include "net/base/isolation_info.h"
#include "net/base/net_errors.h"
#include "net/cert/cert_verifier.h"
#include "net/cert/cert_verify_result.h"
#include "net/cookies/site_for_cookies.h"
#include "net/base/network_handle.h"
#include "net/http/http_request_headers.h"
#include "net/http/http_util.h"
#include "net/http/http_response_headers.h"
#include "net/proxy_resolution/configured_proxy_resolution_service.h"
#include "net/proxy_resolution/proxy_config.h"
#include "net/proxy_resolution/proxy_config_with_annotation.h"
#include "net/socket/client_socket_factory.h"
#include "net/socket/datagram_client_socket.h"
#include "net/socket/socket_performance_watcher.h"
#include "net/socket/ssl_client_socket.h"
#include "net/socket/transport_client_socket.h"
#include "net/storage_access_api/status.h"
#include "net/traffic_annotation/network_traffic_annotation_test_helper.h"
#include "net/url_request/url_request_context.h"
#include "net/url_request/url_request_context_builder.h"
#include "net/websockets/websocket_channel.h"
#include "net/websockets/websocket_event_interface.h"
#include "net/websockets/websocket_handshake_challenge.h"
#include "net/websockets/websocket_frame.h"
#include "net/websockets/websocket_handshake_request_info.h"
#include "net/websockets/websocket_handshake_response_info.h"
#include "net/websockets/websocket_stream.h"
#include "url/gurl.h"
#include "url/origin.h"

namespace {

constexpr size_t kMaxSegment = 16 * 1024;
constexpr std::string_view kAcceptPlaceholder = "@ACCEPT@";

enum class End : uint8_t { kClose = 0, kReset = 1, kHang = 2 };

struct Action {
  uint8_t kind = 0;
  bool fin = true;
  uint8_t opcode = 0;
  std::string payload;
  uint16_t code = 1000;
  std::string reason;
};

struct Record {
  std::string url;
  std::string origin;
  std::string user_agent;
  std::string accept_language;
  std::vector<std::string> subprotocols;
  std::vector<std::pair<std::string, std::string>> headers;
  std::vector<std::string> segments;
  End end = End::kClose;
  std::vector<Action> actions;
  bool backpressure = false;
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
  uint8_t version, end, backpressure;
  uint32_t count;
  if (!reader.U8(&version) || version != 1) return std::nullopt;
  if (!reader.Short(&record.url) || !reader.Short(&record.origin) || !reader.Short(&record.user_agent) ||
      !reader.Short(&record.accept_language)) {
    return std::nullopt;
  }
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    record.subprotocols.emplace_back();
    if (!reader.Short(&record.subprotocols.back())) return std::nullopt;
  }
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    std::string name, value;
    if (!reader.Short(&name) || !reader.Short(&value)) return std::nullopt;
    record.headers.emplace_back(std::move(name), std::move(value));
  }
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    record.segments.emplace_back();
    if (!reader.Long(&record.segments.back()) || record.segments.back().empty() ||
        record.segments.back().size() > kMaxSegment) {
      return std::nullopt;
    }
  }
  if (!reader.U8(&end) || end > 2) return std::nullopt;
  record.end = static_cast<End>(end);
  if (!reader.U16(&count)) return std::nullopt;
  for (uint32_t i = 0; i < count; ++i) {
    Action action;
    if (!reader.U8(&action.kind)) return std::nullopt;
    if (action.kind == 0) {
      uint8_t fin;
      if (!reader.U8(&fin) || fin > 1 || !reader.U8(&action.opcode)) return std::nullopt;
      action.fin = fin == 1;
      if (!reader.Long(&action.payload)) return std::nullopt;
    } else if (action.kind == 1) {
      uint32_t code;
      if (!reader.U16(&code) || !reader.Short(&action.reason)) return std::nullopt;
      action.code = static_cast<uint16_t>(code);
    } else {
      return std::nullopt;
    }
    record.actions.push_back(std::move(action));
  }
  if (!reader.U8(&backpressure) || backpressure > 1 || !reader.Empty()) return std::nullopt;
  record.backpressure = backpressure == 1;
  return record;
}

struct Connection {
  std::string sent;
  bool alive = true;
};

class ScriptedSocket : public net::TransportClientSocket {
 public:
  ScriptedSocket(const Record& record, Connection* connection)
      : record_(&record), connection_(connection), served_(record.segments.size()) {}
  ~ScriptedSocket() override { connection_->alive = false; }

  int Bind(const net::IPEndPoint&) override { return net::OK; }
  int Connect(net::CompletionOnceCallback) override {
    connected_ = true;
    return net::OK;
  }
  void Disconnect() override { connected_ = false; }
  bool IsConnected() const override {
    if (!connected_) return false;
    if (socks_state_ != SocksState::kTunnel) return true;
    return HasUnreadData() || record_->end == End::kHang;
  }
  bool IsConnectedAndIdle() const override { return IsConnected() && !HasUnreadData() && socks_reply_.empty(); }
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
  int64_t GetTotalReceivedBytes() const override { return received_; }
  void ApplySocketTag(const net::SocketTag&) override {}
  int SetReceiveBufferSize(int32_t) override { return net::OK; }
  int SetSendBufferSize(int32_t) override { return net::OK; }

  int Read(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback callback) override {
    used_ = true;
    if (!socks_reply_.empty()) {
      size_t size = std::min<size_t>(buf_len, socks_reply_.size());
      buf->span().copy_prefix_from(base::as_byte_span(socks_reply_).first(size));
      socks_reply_.erase(0, size);
      return static_cast<int>(size);
    }
    if (socks_state_ != SocksState::kTunnel) return net::ERR_UNEXPECTED;
    if (segment_ < record_->segments.size()) {
      if (offset_ == 0) ServeSegment();
      std::string& segment = *served_[segment_];
      size_t size = std::min<size_t>(buf_len, segment.size() - offset_);
      buf->span().copy_prefix_from(base::as_byte_span(segment).subspan(offset_, size));
      offset_ += size;
      received_ += size;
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
        pending_read_ = std::move(callback);
        return net::ERR_IO_PENDING;
    }
  }

  int Write(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback, const net::NetworkTrafficAnnotationTag&) override {
    used_ = true;
    std::string_view data = base::as_string_view(buf->first(static_cast<size_t>(buf_len)));
    if (socks_state_ == SocksState::kGreeting) {
      socks_state_ = SocksState::kConnect;
      socks_reply_.append("\x05\x00", 2);
    } else if (socks_state_ == SocksState::kConnect) {
      socks_state_ = SocksState::kTunnel;
      socks_reply_.append("\x05\x00\x00\x01\x00\x00\x00\x00\x00\x00", 10);
    } else {
      connection_->sent.append(data);
    }
    return buf_len;
  }

 private:
  enum class SocksState { kGreeting, kConnect, kTunnel };

  bool HasUnreadData() const { return segment_ < record_->segments.size(); }

  void ServeSegment() {
    served_[segment_] = std::make_unique<std::string>(record_->segments[segment_]);
    ReplaceAccept(served_[segment_].get());
  }

  void ReplaceAccept(std::string* segment) {
    size_t position;
    while ((position = segment->find(kAcceptPlaceholder)) != std::string::npos) {
      std::string accept = AcceptFromSent();
      if (accept.empty()) return;
      segment->replace(position, kAcceptPlaceholder.size(), accept);
    }
  }

  std::string AcceptFromSent() const {
    std::string_view head = connection_->sent;
    size_t end = head.find("\r\n\r\n");
    if (end == std::string_view::npos) return {};
    head = head.substr(0, end);
    std::string key;
    size_t start = 0;
    while (start < head.size()) {
      size_t stop = head.find("\r\n", start);
      if (stop == std::string_view::npos) stop = head.size();
      std::string_view line = head.substr(start, stop - start);
      if (line.starts_with("Sec-WebSocket-Key:")) {
        std::string_view value = line.substr(sizeof("Sec-WebSocket-Key:") - 1);
        while (!value.empty() && value.front() == ' ') value.remove_prefix(1);
        key.assign(value);
      }
      start = stop + 2;
    }
    if (key.empty()) return {};
    return net::ComputeSecWebSocketAccept(key);
  }

  raw_ptr<const Record> record_;
  raw_ptr<Connection> connection_;
  net::NetLogWithSource net_log_;
  SocksState socks_state_ = SocksState::kGreeting;
  std::string socks_reply_;
  std::vector<std::unique_ptr<std::string>> served_;
  size_t segment_ = 0;
  size_t offset_ = 0;
  int64_t received_ = 0;
  bool connected_ = false;
  bool used_ = false;
  net::CompletionOnceCallback pending_read_;
};

class ScriptedSocketFactory : public net::ClientSocketFactory {
 public:
  explicit ScriptedSocketFactory(const Record& record) : record_(&record) {}

  std::unique_ptr<net::DatagramClientSocket> CreateDatagramClientSocket(net::DatagramSocket::BindType,
                                                                        net::handles::NetworkHandle, net::NetLog*,
                                                                        const net::NetLogSource&) override {
    std::cerr << "unexpected datagram socket\n";
    std::abort();
  }
  std::unique_ptr<net::TransportClientSocket> CreateTransportClientSocket(
      const net::AddressList&, net::handles::NetworkHandle, std::unique_ptr<net::SocketPerformanceWatcher>,
      net::NetworkQualityEstimator*, net::NetLog*, const net::NetLogSource&) override {
    connections_.push_back(std::make_unique<Connection>());
    return std::make_unique<ScriptedSocket>(*record_, connections_.back().get());
  }
  std::unique_ptr<net::SSLClientSocket> CreateSSLClientSocket(net::SSLClientContext*, std::unique_ptr<net::StreamSocket>,
                                                              const net::HostPortPair&, const net::SSLConfig&) override {
    std::cerr << "unexpected TLS socket\n";
    std::abort();
  }

  const std::vector<std::unique_ptr<Connection>>& connections() const { return connections_; }

 private:
  raw_ptr<const Record> record_;
  std::vector<std::unique_ptr<Connection>> connections_;
};

class RejectingCertVerifier : public net::CertVerifier {
 public:
  int Verify(const RequestParams&, net::CertVerifyResult*, net::CompletionOnceCallback, std::unique_ptr<Request>*,
             const net::NetLogWithSource&) override {
    return net::ERR_CERT_INVALID;
  }
  void Verify2QwacBinding(const std::string&, const std::string&, const scoped_refptr<net::X509Certificate>&,
                          base::OnceCallback<void(const scoped_refptr<net::X509Certificate>&)> callback,
                          const net::NetLogWithSource&) override {
    std::move(callback).Run(nullptr);
  }
  void SetConfig(const Config&) override {}
  void AddObserver(Observer*) override {}
  void RemoveObserver(Observer*) override {}
};

std::string Hex(std::string_view data) {
  static constexpr char kDigits[] = "0123456789abcdef";
  std::string out;
  out.reserve(data.size() * 2);
  for (unsigned char byte : data) {
    out.push_back(kDigits[byte >> 4]);
    out.push_back(kDigits[byte & 0x0f]);
  }
  return out;
}

std::string Head(std::string* sent) {
  size_t end = sent->find("\r\n\r\n");
  if (end == std::string::npos) {
    std::string whole = std::move(*sent);
    sent->clear();
    return whole;
  }
  std::string head = sent->substr(0, end + 2);
  *sent = sent->substr(end + 4);
  return head;
}

// Canonicalises a request head by erasing the random Sec-WebSocket-Key value.
std::string CanonicalHead(std::string head) {
  size_t start = 0;
  while (start < head.size()) {
    size_t stop = head.find("\r\n", start);
    if (stop == std::string::npos) break;
    std::string_view line(head.data() + start, stop - start);
    if (line.starts_with("Sec-WebSocket-Key:")) {
      std::string prefix(line.substr(0, sizeof("Sec-WebSocket-Key:") - 1));
      head.replace(start, stop - start, prefix + " <redacted>");
      return head;
    }
    start = stop + 2;
  }
  return head;
}

std::string HeaderValue(std::string_view head, std::string_view name) {
  size_t start = 0;
  while (start < head.size()) {
    size_t stop = head.find("\r\n", start);
    if (stop == std::string_view::npos) stop = head.size();
    std::string_view line = head.substr(start, stop - start);
    if (line.size() > name.size() && line.substr(0, name.size()) == name && line[name.size()] == ':') {
      std::string_view value = line.substr(name.size() + 1);
      while (!value.empty() && value.front() == ' ') value.remove_prefix(1);
      return std::string(value);
    }
    start = stop + 2;
  }
  return {};
}

class Recorder {
 public:
  explicit Recorder(std::string* out) : out_(out) {}
  void Line(std::string_view line) {
    out_->append(line);
    out_->push_back('\n');
  }
  void Block(std::string_view tag, std::string_view data) {
    Line(std::string(tag) + " " + std::to_string(data.size()));
    out_->append(data);
    out_->push_back('\n');
  }
  void HexBlock(std::string_view tag, std::string_view data) {
    Line(std::string(tag) + " " + std::to_string(data.size()) + " " + Hex(data));
  }

 private:
  raw_ptr<std::string> out_;
};

class Events : public net::WebSocketEventInterface {
 public:
  Events(Recorder* recorder, bool backpressure) : recorder_(recorder), backpressure_(backpressure) {}

  void OnCreateURLRequest(net::URLRequest*) override {}
  int OnURLRequestConnected(net::URLRequest*, const net::TransportInfo&, net::CompletionOnceCallback) override {
    return net::OK;
  }
  void OnAddChannelResponse(std::unique_ptr<net::WebSocketHandshakeResponseInfo> response,
                            const std::string& selected_subprotocol,
                            const std::string& extensions) override {
    connected_ = true;
    if (response && response->headers) {
      recorder_->Line("connected " + std::to_string(response->headers->response_code()));
    } else {
      recorder_->Line("connected -");
    }
    recorder_->HexBlock("subprotocol", selected_subprotocol);
    recorder_->HexBlock("extensions", extensions);
  }
  void OnDataFrame(bool fin, WebSocketMessageType type, base::span<const char> payload) override {
    recorder_->Line(std::string("data ") + (fin ? "1" : "0") + " " + std::to_string(type));
    recorder_->HexBlock("payload", std::string_view(payload.data(), payload.size()));
    if (backpressure_) pending_ = true;
  }
  bool HasPendingDataFrames() override { return pending_; }
  void OnSendDataFrameDone() override { ++send_done_; }
  void OnClosingHandshake() override { recorder_->Line("closing"); }
  void OnDropChannel(bool was_clean, uint16_t code, const std::string& reason) override {
    dropped_ = true;
    was_clean_ = was_clean;
    code_ = code;
    reason_ = reason;
    recorder_->Line(std::string("drop ") + (was_clean ? "1" : "0") + " " + std::to_string(code));
    recorder_->Block("reason", reason);
  }
  void OnFailChannel(const std::string&, int net_error, std::optional<int> response_code) override {
    failed_ = true;
    net_error_ = net_error;
    response_code_ = response_code;
    recorder_->Line("fail " + net::ErrorToShortString(net_error) + " " +
                    (response_code ? std::to_string(*response_code) : "-"));
  }
  void OnStartOpeningHandshake(std::unique_ptr<net::WebSocketHandshakeRequestInfo>) override {}
  void OnSSLCertificateError(std::unique_ptr<SSLErrorCallbacks>, const GURL&, int, const net::SSLInfo&, bool) override {
    std::cerr << "unexpected certificate error\n";
    std::abort();
  }
  int OnAuthRequired(const net::AuthChallengeInfo&, scoped_refptr<net::HttpResponseHeaders>, const net::IPEndPoint&,
                     base::OnceCallback<void(const net::AuthCredentials*)>, std::optional<net::AuthCredentials>*) override {
    return net::ERR_FAILED;
  }

  bool connected() const { return connected_; }
  bool finished() const { return dropped_ || failed_; }
  bool dropped() const { return dropped_; }
  int consume_send_done() {
    int count = send_done_;
    send_done_ = 0;
    return count;
  }
  void clear_pending() { pending_ = false; }
  bool pending() const { return pending_; }

 private:
  raw_ptr<Recorder> recorder_;
  bool backpressure_ = false;
  bool pending_ = false;
  bool connected_ = false;
  bool dropped_ = false;
  bool failed_ = false;
  bool was_clean_ = false;
  uint16_t code_ = 0;
  std::string reason_;
  int net_error_ = 0;
  std::optional<int> response_code_;
  int send_done_ = 0;
};

std::string DecodeFrameHeader(std::string_view frame, size_t* header_length, size_t* payload_length, bool* fin,
                              bool* rsv1, bool* masked, int* length_bits, std::optional<uint32_t>* mask) {
  if (frame.size() < 2) return "short";
  const auto* bytes = reinterpret_cast<const unsigned char*>(frame.data());
  *fin = (bytes[0] & 0x80) != 0;
  *rsv1 = (bytes[0] & 0x40) != 0;
  if (bytes[0] & 0x30) return "reserved";
  uint8_t opcode = bytes[0] & 0x0f;
  if (opcode != 0x0 && opcode != 0x1 && opcode != 0x2 && opcode != 0x8 && opcode != 0x9 && opcode != 0xa) return "opcode";
  *masked = (bytes[1] & 0x80) != 0;
  uint64_t length = bytes[1] & 0x7f;
  size_t position = 2;
  if (length == 126) {
    *length_bits = 16;
    if (frame.size() < position + 2) return "short";
    length = (static_cast<uint64_t>(bytes[position]) << 8) | bytes[position + 1];
    position += 2;
  } else if (length == 127) {
    *length_bits = 64;
    if (frame.size() < position + 8) return "short";
    length = 0;
    for (int i = 0; i < 8; ++i) length = (length << 8) | bytes[position + i];
    position += 8;
  } else {
    *length_bits = 7;
  }
  if (!*masked) return "unmasked";
  if (frame.size() < position + 4) return "short";
  *mask = (static_cast<uint32_t>(bytes[position]) << 24) | (static_cast<uint32_t>(bytes[position + 1]) << 16) |
          (static_cast<uint32_t>(bytes[position + 2]) << 8) | bytes[position + 3];
  position += 4;
  if (frame.size() < position + length) return "short";
  *header_length = position;
  *payload_length = static_cast<size_t>(length);
  return {};
}

void RecordFrames(Recorder* recorder, std::string* rest) {
  while (!rest->empty()) {
    size_t header_length = 0, payload_length = 0;
    bool fin = false, rsv1 = false, masked = false;
    int length_bits = 0;
    std::optional<uint32_t> mask;
    std::string error = DecodeFrameHeader(*rest, &header_length, &payload_length, &fin, &rsv1, &masked, &length_bits, &mask);
    if (!error.empty()) {
      recorder->Line("badframe " + error);
      return;
    }
    const auto* bytes = reinterpret_cast<const unsigned char*>(rest->data());
    uint8_t opcode = bytes[0] & 0x0f;
    std::string payload = rest->substr(header_length, payload_length);
    for (size_t i = 0; i < payload.size(); ++i) {
      payload[i] = static_cast<char>(static_cast<unsigned char>(payload[i]) ^ ((*mask >> (24 - 8 * (i % 4))) & 0xff));
    }
    recorder->Line("frame " + std::string(fin ? "1" : "0") + " " + std::to_string(opcode) + " " +
                   std::to_string(length_bits) + " " + (masked ? "1" : "0") + (rsv1 ? " rsv1" : ""));
    recorder->HexBlock("payload", payload);
    rest->erase(0, header_length + payload_length);
  }
}

std::string Execute(std::string_view input) {
  std::optional<Record> decoded = Decode(input);
  if (!decoded) return "invalid record\n";
  const Record& record = *decoded;
  GURL url(record.url);
  if (!url.is_valid() || url.spec() != record.url || !url.SchemeIs("ws")) return "invalid url\n";
  GURL origin_url(record.origin);
  url::Origin origin = url::Origin::Create(origin_url);
  if (record.origin != "null" && (!origin_url.is_valid() || origin.Serialize() != record.origin)) return "invalid origin\n";
  for (const auto& header : record.headers) {
    if (!net::HttpUtil::IsValidHeaderName(header.first) || !net::HttpUtil::IsValidHeaderValue(header.second)) {
      return "invalid header\n";
    }
  }

  ScriptedSocketFactory factory(record);
  net::URLRequestContextBuilder builder;
  builder.DisableHttpCache();
  builder.set_enable_brotli(true);
  builder.set_enable_zstd(true);
  builder.set_user_agent(record.user_agent);
  builder.set_accept_language(record.accept_language);
  net::ProxyConfig proxy_config;
  proxy_config.proxy_rules().ParseFromString("socks5://127.0.0.1:1080");
  proxy_config.proxy_rules().bypass_rules.ParseFromString("<-loopback>");
  builder.set_proxy_resolution_service(net::ConfiguredProxyResolutionService::CreateFixedForTest(
      net::ProxyConfigWithAnnotation(proxy_config, TRAFFIC_ANNOTATION_FOR_TESTS)));
  builder.set_client_socket_factory_for_testing(&factory);
  builder.SetCertVerifier(std::make_unique<RejectingCertVerifier>());
  std::unique_ptr<net::URLRequestContext> context = builder.Build();

  std::string output;
  Recorder recorder(&output);
  auto events = std::make_unique<Events>(&recorder, record.backpressure);
  Events* events_ptr = events.get();
  net::HttpRequestHeaders headers;
  for (const auto& header : record.headers) headers.SetHeader(header.first, header.second);
  net::IsolationInfo isolation = net::IsolationInfo::Create(net::IsolationInfo::RequestType::kOther, origin, origin,
                                                            net::SiteForCookies::FromOrigin(origin));
  auto* channel = new net::WebSocketChannel(std::move(events), context.get());
  bool finished = false;
  channel->SendAddChannelRequest(url, record.subprotocols, origin, net::StorageAccessApiStatus::kNone, isolation,
                                 headers, net::WebSocketPriorityHint::kDefault,
                                 TRAFFIC_ANNOTATION_FOR_TESTS,
                                 net::handles::kInvalidNetworkHandle);
  base::RunLoop().RunUntilIdle();
  finished = events_ptr->finished();

  bool connected = events_ptr->connected();
  for (const Action& action : record.actions) {
    if (finished || !connected) break;
    if (action.kind == 0) {
      auto buffer = base::MakeRefCounted<net::IOBufferWithSize>(std::max<size_t>(action.payload.size(), 1));
      if (!action.payload.empty()) buffer->span().copy_prefix_from(base::as_byte_span(action.payload));
      if (channel->SendFrame(action.fin, static_cast<net::WebSocketFrameHeader::OpCode>(action.opcode), buffer,
                            action.payload.size()) ==
          net::WebSocketChannel::CHANNEL_DELETED) {
        finished = true;
      }
      base::RunLoop().RunUntilIdle();
      recorder.Line("send-done " + std::to_string(events_ptr->consume_send_done()));
    } else {
      if (channel->StartClosingHandshake(action.code, action.reason) == net::WebSocketChannel::CHANNEL_DELETED) {
        finished = true;
      }
      base::RunLoop().RunUntilIdle();
      recorder.Line("close-sent");
    }
    finished = finished || events_ptr->finished();
  }

  for (int round = 0; round < 64 && connected && !finished; ++round) {
    if (channel->ReadFrames() == net::WebSocketChannel::CHANNEL_DELETED) {
      finished = true;
      break;
    }
    base::RunLoop().RunUntilIdle();
    finished = events_ptr->finished();
    if (!events_ptr->pending()) break;
    events_ptr->clear_pending();
  }
  base::RunLoop().RunUntilIdle();

  std::string sent = factory.connections().empty() ? std::string() : factory.connections().back()->sent;
  std::string head = CanonicalHead(Head(&sent));
  recorder.Block("head", head);
  RecordFrames(&recorder, &sent);
  recorder.Line("end");
  delete channel;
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
    std::string output = Execute(input);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16), static_cast<char>(length >> 8),
                      static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
