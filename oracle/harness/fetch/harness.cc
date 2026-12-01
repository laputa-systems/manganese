// Drives net::URLRequest over a scripted URLRequestContext: a real
// net::HttpCache over an in-memory disk_cache backend whose network is a
// scripted HttpTransactionFactory, and a real net::CookieMonster over a
// scripted persistent store. Redirects, referrer policy, credentials, cache
// modes, priority, uploads and cancellation are recorded at the
// URLRequest boundary, and the cache and network events underneath it are
// recorded in the same order the http-cache box records them.

#include <algorithm>
#include <cstdint>
#include <cstdlib>
#include <iostream>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <tuple>
#include <utility>
#include <vector>

#include "base/command_line.h"
#include "base/containers/span.h"
#include "base/feature_list.h"
#include "base/functional/bind.h"
#include "base/functional/callback_helpers.h"
#include "base/memory/ref_counted.h"
#include "base/memory/weak_ptr.h"
#include "base/memory_coordinator/dummy_memory_consumer_registry.h"
#include "base/memory_coordinator/memory_consumer_registry.h"
#include "base/run_loop.h"
#include "base/task/sequenced_task_runner.h"
#include "base/test/scoped_mock_clock_override.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "base/time/clock.h"
#include "base/time/time.h"
#include "net/base/auth.h"
#include "net/base/completion_once_callback.h"
#include "net/base/elements_upload_data_stream.h"
#include "net/base/io_buffer.h"
#include "net/base/isolation_info.h"
#include "net/base/load_flags.h"
#include "net/base/network_handle.h"
#include "net/base/load_timing_info.h"
#include "net/base/net_error_details.h"
#include "net/base/net_errors.h"
#include "net/base/request_priority.h"
#include "net/base/upload_bytes_element_reader.h"
#include "net/base/upload_data_stream.h"
#include "net/cert/x509_certificate.h"
#include "net/cookies/canonical_cookie.h"
#include "net/cookies/cookie_access_result.h"
#include "net/cookies/cookie_options.h"
#include "net/cookies/cookie_monster.h"
#include "net/cookies/site_for_cookies.h"
#include "net/disk_cache/disk_cache.h"
#include "net/disk_cache/memory/mem_backend_impl.h"
#include "net/http/http_cache.h"
#include "net/http/http_request_headers.h"
#include "net/http/http_request_info.h"
#include "net/http/http_response_headers.h"
#include "net/http/http_response_info.h"
#include "net/http/http_transaction.h"
#include "net/http/http_transaction_factory.h"
#include "net/http/no_vary_search_cache_storage_file_operations.h"
#include "net/log/net_log_with_source.h"
#include "net/proxy_resolution/configured_proxy_resolution_service.h"
#include "net/ssl/ssl_private_key.h"
#include "net/traffic_annotation/network_traffic_annotation.h"
#include "net/url_request/redirect_info.h"
#include "net/url_request/referrer_policy.h"
#include "net/url_request/url_request.h"
#include "net/url_request/url_request_context.h"
#include "net/url_request/url_request_context_builder.h"
#include "net/websockets/websocket_handshake_stream_base.h"
#include "url/gurl.h"
#include "url/origin.h"

namespace {

constexpr int kReadSize = 4096;
constexpr char kUserAgent[] = "ManganeseFetch/1";

const net::NetworkTrafficAnnotationTag kTrafficAnnotation = net::DefineNetworkTrafficAnnotation(
    "manganese_fetch_harness", R"(
    semantics {
      sender: "Manganese fetch harness"
      description: "Drives net::URLRequest over a scripted network to compare the fetch request path."
      trigger: "A box record."
      data: "Scripted request URLs, headers, bodies and responses only."
      destination: LOCAL
    }
    policy {
      cookies: "Scripted cookie jar."
      settings: "No settings are read."
    })");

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
    *out = (static_cast<uint32_t>(static_cast<uint8_t>(data_[0])) << 8) |
           static_cast<uint8_t>(data_[1]);
    data_.remove_prefix(2);
    return true;
  }
  bool U32(uint32_t* out) {
    if (data_.size() < 4) return false;
    *out = (static_cast<uint32_t>(static_cast<uint8_t>(data_[0])) << 24) |
           (static_cast<uint32_t>(static_cast<uint8_t>(data_[1])) << 16) |
           (static_cast<uint32_t>(static_cast<uint8_t>(data_[2])) << 8) |
           static_cast<uint8_t>(data_[3]);
    data_.remove_prefix(4);
    return true;
  }
  bool I32(int32_t* out) {
    uint32_t raw;
    if (!U32(&raw)) return false;
    *out = static_cast<int32_t>(raw);
    return true;
  }
  bool I64(int64_t* out) {
    if (data_.size() < 8) return false;
    uint64_t value = 0;
    for (int i = 0; i < 8; ++i) value = (value << 8) | static_cast<uint8_t>(data_[i]);
    data_.remove_prefix(8);
    *out = static_cast<int64_t>(value);
    return true;
  }
  bool Short(std::string* out) {
    uint32_t size;
    if (!U16(&size)) return false;
    if (data_.size() < size) return false;
    out->assign(data_.substr(0, size));
    data_.remove_prefix(size);
    return true;
  }
  bool Bytes(uint32_t size, std::string* out) {
    if (data_.size() < size) return false;
    out->assign(data_.substr(0, size));
    data_.remove_prefix(size);
    return true;
  }
  bool Empty() const { return data_.empty(); }

 private:
  std::string_view data_;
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

class ScriptedClock : public base::Clock {
 public:
  base::Time Now() const override { return base::Time::UnixEpoch() + base::Microseconds(now_); }
  void Advance(int64_t micros) { now_ += micros; }

 private:
  int64_t now_ = 0;
};

struct Log {
  std::string text;
  void Add(std::string line) {
    text += line;
    text += '\n';
  }
};

enum class FaultOp : uint8_t {
  kOpenOrCreate = 0,
  kOpen = 1,
  kCreate = 2,
  kDoom = 3,
  kEntryDoom = 4,
  kReadMeta = 5,
  kWriteMeta = 6,
  kReadBody = 7,
  kWriteBody = 8,
};

const char* FaultName(FaultOp op) {
  switch (op) {
    case FaultOp::kOpenOrCreate: return "open_or_create";
    case FaultOp::kOpen: return "open";
    case FaultOp::kCreate: return "create";
    case FaultOp::kDoom: return "doom";
    case FaultOp::kEntryDoom: return "entry_doom";
    case FaultOp::kReadMeta: return "read_meta";
    case FaultOp::kWriteMeta: return "write_meta";
    case FaultOp::kReadBody: return "read_body";
    case FaultOp::kWriteBody: return "write_body";
  }
  return "unknown";
}

struct Fault {
  FaultOp op = FaultOp::kOpenOrCreate;
  std::string key;
  uint8_t stream = 0;
  uint32_t at = 0;
  int error = net::ERR_FAILED;
  bool used = false;

  bool Matches(FaultOp candidate, const std::string& candidate_key, uint8_t candidate_stream,
               uint32_t offset) const {
    if (op != candidate) return false;
    if (!key.empty() && key != candidate_key) return false;
    switch (candidate) {
      case FaultOp::kReadMeta:
      case FaultOp::kWriteMeta:
      case FaultOp::kReadBody:
      case FaultOp::kWriteBody:
        if (stream != candidate_stream) return false;
        if (offset < at) return false;
        break;
      default:
        break;
    }
    return true;
  }
};

enum class ScriptKind : uint8_t { kResponse = 0, kError = 1, kPending = 2 };

struct NetResponse {
  ScriptKind kind = ScriptKind::kResponse;
  int error = net::OK;
  std::string status;
  std::vector<std::pair<std::string, std::string>> headers;
  std::string body;
  bool truncated = false;
  uint32_t truncate_at = 0;
  int truncate_error = net::ERR_CONNECTION_RESET;
};

using BackendSlot = std::shared_ptr<std::unique_ptr<disk_cache::Backend>>;

class RecordingEntry;
class RecordingBackend : public disk_cache::Backend {
 public:
  RecordingBackend(std::unique_ptr<disk_cache::Backend> inner, Log* log, BackendSlot slot)
      : disk_cache::Backend(inner->GetCacheType()), inner_(std::move(inner)), log_(log), slot_(std::move(slot)) {}
  ~RecordingBackend() override { *slot_ = std::move(inner_); }

  base::expected<int32_t, net::Error> GetEntryCount(GetEntryCountCallback callback) const override {
    return inner_->GetEntryCount(std::move(callback));
  }
  disk_cache::EntryResult OpenOrCreateEntry(const std::string& key, net::RequestPriority priority,
                                            EntryResultCallback callback) override;
  disk_cache::EntryResult OpenEntry(const std::string& key, net::RequestPriority priority,
                                    EntryResultCallback callback) override;
  disk_cache::EntryResult CreateEntry(const std::string& key, net::RequestPriority priority,
                                      EntryResultCallback callback) override;
  net::Error DoomEntry(const std::string& key, net::RequestPriority priority,
                       CompletionOnceCallback callback) override {
    log_->Add("cache doom key=" + Hex(key));
    return inner_->DoomEntry(key, priority, std::move(callback));
  }
  net::Error DoomAllEntries(CompletionOnceCallback callback) override {
    log_->Add("cache doom_all");
    return inner_->DoomAllEntries(std::move(callback));
  }
  net::Error DoomEntriesBetween(base::Time initial_time, base::Time end_time,
                                CompletionOnceCallback callback) override {
    log_->Add("cache doom_between");
    return inner_->DoomEntriesBetween(initial_time, end_time, std::move(callback));
  }
  net::Error DoomEntriesSince(base::Time initial_time, CompletionOnceCallback callback) override {
    log_->Add("cache doom_since");
    return inner_->DoomEntriesSince(initial_time, std::move(callback));
  }
  int64_t CalculateSizeOfAllEntries(Int64CompletionOnceCallback callback) override {
    return inner_->CalculateSizeOfAllEntries(std::move(callback));
  }
  std::unique_ptr<disk_cache::Backend::Iterator> CreateIterator() override { return inner_->CreateIterator(); }
  void GetStats(base::StringPairs* stats) override { inner_->GetStats(stats); }
  void OnExternalCacheHit(const std::string& key) override { inner_->OnExternalCacheHit(key); }
  int64_t MaxFileSize() const override { return inner_->MaxFileSize(); }
  void SetMaxBytes(base::ByteSize max_bytes) override { inner_->SetMaxBytes(max_bytes); }
  base::ByteSize GetMaxBytesForTesting() const override { return inner_->GetMaxBytesForTesting(); }

 private:
  disk_cache::EntryResult Wrap(const std::string& key, disk_cache::EntryResult result, const char* operation);
  std::unique_ptr<disk_cache::Backend> inner_;
  Log* log_;
  BackendSlot slot_;
};

class RecordingEntry : public disk_cache::Entry {
 public:
  RecordingEntry(disk_cache::Entry* inner, Log* log) : inner_(inner), log_(log), key_(inner->GetKey()) {}
  void Doom() override {
    log_->Add("cache entry_doom key=" + Hex(key_));
    inner_->Doom();
  }
  void Close() override {
    inner_->Close();
    delete this;
  }
  std::string GetKey() const override { return key_; }
  base::Time GetLastUsed() const override { return inner_->GetLastUsed(); }
  int64_t GetDataSize(int index) const override { return inner_->GetDataSize(index); }
  int ReadData(int index, int64_t offset, net::IOBuffer* buf, int buf_len,
               CompletionOnceCallback callback) override {
    return inner_->ReadData(index, offset, buf, buf_len, std::move(callback));
  }
  int WriteData(int index, int64_t offset, net::IOBuffer* buf, int buf_len,
                CompletionOnceCallback callback, bool truncate) override {
    return inner_->WriteData(index, offset, buf, buf_len, std::move(callback), truncate);
  }
  int ReadSparseData(int64_t offset, net::IOBuffer* buf, int buf_len,
                     CompletionOnceCallback callback) override {
    return inner_->ReadSparseData(offset, buf, buf_len, std::move(callback));
  }
  int WriteSparseData(int64_t offset, net::IOBuffer* buf, int buf_len,
                      CompletionOnceCallback callback) override {
    return inner_->WriteSparseData(offset, buf, buf_len, std::move(callback));
  }
  disk_cache::RangeResult GetAvailableRange(int64_t offset, int len,
                                            disk_cache::RangeResultCallback callback) override {
    return inner_->GetAvailableRange(offset, len, std::move(callback));
  }
  bool CouldBeSparse() const override { return inner_->CouldBeSparse(); }
  void CancelSparseIO() override { inner_->CancelSparseIO(); }
  net::Error ReadyForSparseIO(CompletionOnceCallback callback) override {
    return inner_->ReadyForSparseIO(std::move(callback));
  }
  void SetEntryInMemoryData(uint8_t data) override { inner_->SetEntryInMemoryData(data); }
  void SetLastUsedTimeForTest(base::Time time) override { inner_->SetLastUsedTimeForTest(time); }

 private:
  ~RecordingEntry() override = default;
  disk_cache::Entry* inner_;
  Log* log_;
  std::string key_;
};

disk_cache::EntryResult RecordingBackend::Wrap(const std::string& key, disk_cache::EntryResult result,
                                               const char* operation) {
  net::Error error = result.net_error();
  if (error != net::OK) {
    log_->Add(std::string("cache ") + operation + " key=" + Hex(key) +
              " error=" + net::ErrorToShortString(error));
    return result;
  }
  const bool opened = result.opened();
  log_->Add(std::string("cache ") + operation + " key=" + Hex(key) +
            (opened ? " opened" : " created"));
  disk_cache::Entry* inner = result.ReleaseEntry();
  return opened ? disk_cache::EntryResult::MakeOpened(new RecordingEntry(inner, log_))
                : disk_cache::EntryResult::MakeCreated(new RecordingEntry(inner, log_));
}

disk_cache::EntryResult RecordingBackend::OpenOrCreateEntry(const std::string& key,
                                                            net::RequestPriority priority,
                                                            EntryResultCallback callback) {
  return Wrap(key, inner_->OpenOrCreateEntry(key, priority, std::move(callback)), "open_or_create");
}
disk_cache::EntryResult RecordingBackend::OpenEntry(const std::string& key,
                                                    net::RequestPriority priority,
                                                    EntryResultCallback callback) {
  return Wrap(key, inner_->OpenEntry(key, priority, std::move(callback)), "open");
}
disk_cache::EntryResult RecordingBackend::CreateEntry(const std::string& key,
                                                      net::RequestPriority priority,
                                                      EntryResultCallback callback) {
  return Wrap(key, inner_->CreateEntry(key, priority, std::move(callback)), "create");
}

class RecordingBackendFactory : public net::HttpCache::BackendFactory {
 public:
  RecordingBackendFactory(int64_t max_bytes, BackendSlot slot, Log* log)
      : max_bytes_(max_bytes), slot_(std::move(slot)), log_(log) {}

  disk_cache::BackendResult CreateBackend(
      net::NetLog* net_log,
      base::OnceCallback<void(disk_cache::BackendResult)> callback) override {
    if (*slot_) {
      return disk_cache::BackendResult::Make(
          std::make_unique<RecordingBackend>(std::move(*slot_), log_, slot_));
    }
    std::unique_ptr<net::HttpCache::BackendFactory> inner =
        net::HttpCache::DefaultBackend::InMemory(static_cast<int>(max_bytes_));
    disk_cache::BackendResult result = inner->CreateBackend(
        net_log, base::BindOnce(
                     [](BackendSlot slot, Log* log,
                        base::OnceCallback<void(disk_cache::BackendResult)> done,
                        disk_cache::BackendResult created) {
                       if (created.net_error != net::OK) {
                         log->Add("cache backend error=" +
                                  net::ErrorToShortString(created.net_error));
                         std::move(done).Run(std::move(created));
                         return;
                       }
                       std::unique_ptr<disk_cache::Backend> backend = std::move(created.backend);
                       std::move(done).Run(disk_cache::BackendResult::Make(
                           std::make_unique<RecordingBackend>(std::move(backend), log, slot)));
                     },
                     slot_, log_, std::move(callback)));
    if (result.net_error != net::OK) return result;
    std::unique_ptr<disk_cache::Backend> backend = std::move(result.backend);
    return disk_cache::BackendResult::Make(
        std::make_unique<RecordingBackend>(std::move(backend), log_, slot_));
  }

  std::optional<net::CacheType> GetCacheType() const override { return net::MEMORY_CACHE; }

 private:
  int64_t max_bytes_;
  BackendSlot slot_;
  Log* log_;
};

class ScriptedNetwork;
class ScriptedTransaction : public net::HttpTransaction {
 public:
  ScriptedTransaction(ScriptedNetwork* network, net::RequestPriority priority)
      : network_(network), priority_(priority) {}

  int Start(const net::HttpRequestInfo* request_info, net::CompletionOnceCallback callback,
            const net::NetLogWithSource& net_log) override;
  void DeliverResponse();
  int RestartIgnoringLastError(net::CompletionOnceCallback callback) override { return net::ERR_FAILED; }
  int RestartWithCertificate(scoped_refptr<net::X509Certificate> client_cert,
                             scoped_refptr<net::SSLPrivateKey> client_private_key,
                             net::CompletionOnceCallback callback) override {
    return net::ERR_FAILED;
  }
  int RestartWithAuth(const net::AuthCredentials& credentials,
                      net::CompletionOnceCallback callback) override {
    return net::ERR_FAILED;
  }
  bool IsReadyToRestartForAuth() override { return false; }
  int Read(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback callback) override;
  void StopCaching() override {}
  base::ByteSize GetTotalReceivedBytes() const override { return base::ByteSize(0); }
  base::ByteSize GetTotalSentBytes() const override { return base::ByteSize(0); }
  base::ByteSize GetReceivedBodyBytes() const override { return base::ByteSize(0); }
  void DoneReading() override {}
  const net::HttpResponseInfo* GetResponseInfo() const override { return &info_; }
  net::LoadState GetLoadState() const override { return net::LOAD_STATE_IDLE; }
  bool GetLoadTimingInfo(net::LoadTimingInfo* load_timing_info) const override { return false; }
  void PopulateLoadTimingInternalInfo(net::LoadTimingInternalInfo* info) const override {}
  bool GetRemoteEndpoint(net::IPEndPoint* endpoint) const override { return false; }
  void PopulateNetErrorDetails(net::NetErrorDetails* details) const override {}
  void SetPriority(net::RequestPriority priority) override { priority_ = priority; }
  void SetWebSocketHandshakeStreamCreateHelper(
      net::WebSocketHandshakeStreamBase::CreateHelper* helper) override {}
  void SetConnectedCallback(const ConnectedCallback& callback) override {}
  void SetRequestHeadersCallback(net::RequestHeadersCallback callback) override {}
  void SetEarlyResponseHeadersCallback(net::ResponseHeadersCallback callback) override {}
  void SetResponseHeadersCallback(net::ResponseHeadersCallback callback) override {}
  void SetModifyRequestHeadersCallback(
      base::RepeatingCallback<void(net::HttpRequestHeaders*)> callback) override {}
  void SetIsSharedDictionaryReadAllowedCallback(
      base::RepeatingCallback<bool()> callback) override {}
  net::ConnectionAttempts GetConnectionAttempts() const override { return {}; }
  void CloseConnectionOnDestruction() override {}

 private:
  ScriptedNetwork* network_;
  net::RequestPriority priority_;
  NetResponse response_;
  net::HttpResponseInfo info_;
  int error_ = net::OK;
  bool pending_ = false;
  std::string method_;
  size_t cursor_ = 0;
  net::CompletionOnceCallback start_callback_;
  base::WeakPtrFactory<ScriptedTransaction> weak_factory_{this};
};

class ScriptedNetwork : public net::HttpTransactionFactory {
 public:
  ScriptedNetwork(Log* log, ScriptedClock* clock) : log_(log), clock_(clock) {}
  std::unique_ptr<net::HttpTransaction> CreateTransaction(net::RequestPriority priority) override {
    return std::make_unique<ScriptedTransaction>(this, priority);
  }
  net::HttpCache* GetCache() override { return nullptr; }
  net::HttpNetworkSession* GetSession() override { return nullptr; }
  void SetScript(std::vector<NetResponse> script) {
    script_ = std::move(script);
    next_ = 0;
  }
  bool exhausted() const { return next_ >= script_.size(); }
  const NetResponse& next_response() const { return script_[next_]; }
  void consume() { ++next_; }
  Log* log() const { return log_; }
  ScriptedClock* clock() const { return clock_; }

 private:
  Log* log_;
  ScriptedClock* clock_;
  std::vector<NetResponse> script_;
  size_t next_ = 0;
};

int ScriptedTransaction::Start(const net::HttpRequestInfo* request_info,
                               net::CompletionOnceCallback callback,
                               const net::NetLogWithSource& net_log) {
  method_ = request_info->method;
  std::string line = "net method=" + Hex(request_info->method) +
                     " url=" + Hex(request_info->url.spec()) +
                     " headers=" +
                     std::to_string(request_info->extra_headers.GetHeaderVector().size());
  for (const auto& header : request_info->extra_headers.GetHeaderVector()) {
    line += " " + Hex(header.key) + "=" + Hex(header.value);
  }
  network_->log()->Add(line);
  std::optional<std::string> cookie = request_info->extra_headers.GetHeader("Cookie");
  if (cookie) network_->log()->Add("cookie sent " + Hex(*cookie));
  if (request_info->upload_data_stream) {
    net::UploadDataStream* upload = request_info->upload_data_stream;
    int rv = upload->Init(base::DoNothing(), net::NetLogWithSource());
    std::string body;
    if (rv == net::OK) {
      auto buffer = base::MakeRefCounted<net::IOBufferWithSize>(kReadSize);
      for (;;) {
        int read = upload->Read(buffer.get(), kReadSize, base::DoNothing());
        if (read < 0) {
          body.clear();
          break;
        }
        if (read == 0) break;
        body.append(base::as_string_view(buffer->first(static_cast<size_t>(read))));
      }
    }
    network_->log()->Add("upload chunked=" + std::to_string(upload->is_chunked() ? 1 : 0) +
                         " length=" + std::to_string(body.size()) + " " + Hex(body));
  }
  start_callback_ = std::move(callback);
  base::SequencedTaskRunner::GetCurrentDefault()->PostTask(
      FROM_HERE,
      base::BindOnce(&ScriptedTransaction::DeliverResponse, weak_factory_.GetWeakPtr()));
  return net::ERR_IO_PENDING;
}

void ScriptedTransaction::DeliverResponse() {
  net::CompletionOnceCallback callback = std::move(start_callback_);
  if (network_->exhausted()) {
    network_->log()->Add("net exhausted");
    error_ = net::ERR_UNEXPECTED;
    std::move(callback).Run(error_);
    return;
  }
  response_ = network_->next_response();
  network_->consume();
  if (response_.kind == ScriptKind::kPending) {
    pending_ = true;
    return;
  }
  if (response_.kind == ScriptKind::kError) {
    error_ = response_.error;
    std::move(callback).Run(error_);
    return;
  }
  std::string raw = response_.status;
  raw.push_back('\0');
  for (const auto& [header_name, header_value] : response_.headers) {
    raw.append(header_name);
    raw.append(": ");
    raw.append(header_value);
    raw.push_back('\0');
  }
  raw.push_back('\0');
  info_.headers = base::MakeRefCounted<net::HttpResponseHeaders>(raw);
  info_.request_time = network_->clock()->Now();
  info_.response_time = info_.request_time;
  info_.original_response_time = info_.response_time;
  info_.was_cached = false;
  info_.network_accessed = true;
  std::move(callback).Run(net::OK);
}

int ScriptedTransaction::Read(net::IOBuffer* buf, int buf_len,
                              net::CompletionOnceCallback callback) {
  if (error_ != net::OK) return error_;
  if (method_ == "HEAD") return 0;
  if (pending_) return net::ERR_IO_PENDING;
  if (response_.truncated && cursor_ >= response_.truncate_at) {
    response_.truncated = false;
    return response_.truncate_error;
  }
  size_t limit = response_.body.size();
  if (response_.truncated) limit = std::min<size_t>(limit, response_.truncate_at);
  if (cursor_ >= limit) return 0;
  size_t size = std::min<size_t>(static_cast<size_t>(buf_len), limit - cursor_);
  buf->span().copy_prefix_from(base::as_byte_span(response_.body).subspan(cursor_, size));
  cursor_ += size;
  return static_cast<int>(size);
}

class ScriptedChunkedUpload : public net::UploadDataStream {
 public:
  explicit ScriptedChunkedUpload(std::vector<std::string> chunks)
      : net::UploadDataStream(true, 0), chunks_(std::move(chunks)) {}

 private:
  int InitInternal(const net::NetLogWithSource&) override {
    index_ = 0;
    offset_ = 0;
    return net::OK;
  }
  int ReadInternal(net::IOBuffer* buf, int len) override {
    while (index_ < chunks_.size() && offset_ >= chunks_[index_].size()) {
      ++index_;
      offset_ = 0;
    }
    if (index_ >= chunks_.size()) {
      SetIsFinalChunk();
      return 0;
    }
    const std::string& chunk = chunks_[index_];
    size_t size = std::min<size_t>(chunk.size() - offset_, static_cast<size_t>(len));
    buf->span().copy_prefix_from(base::as_byte_span(chunk).subspan(offset_, size));
    offset_ += size;
    return static_cast<int>(size);
  }
  void ResetInternal() override {
    index_ = 0;
    offset_ = 0;
  }
  bool IsInMemory() const override { return true; }

  std::vector<std::string> chunks_;
  size_t index_ = 0;
  size_t offset_ = 0;
};

class MemoryStore : public net::CookieMonster::PersistentCookieStore {
 public:
  void Load(LoadedCallback loaded_callback, const net::NetLogWithSource&) override {
    std::vector<std::unique_ptr<net::CanonicalCookie>> cookies;
    cookies.reserve(cookies_.size());
    for (const auto& cookie : cookies_) {
      cookies.push_back(std::make_unique<net::CanonicalCookie>(*cookie));
    }
    std::move(loaded_callback).Run(std::move(cookies));
  }
  void LoadCookiesForKey(const std::string&, LoadedCallback loaded_callback) override {
    std::move(loaded_callback).Run({});
  }
  void AddCookie(const net::CanonicalCookie& cookie) override {
    for (auto& existing : cookies_) {
      if (existing->StrictlyUniqueKey() == cookie.StrictlyUniqueKey()) {
        *existing = cookie;
        return;
      }
    }
    cookies_.push_back(std::make_unique<net::CanonicalCookie>(cookie));
  }
  void UpdateCookieAccessTime(const net::CanonicalCookie& cookie) override {}
  void DeleteCookie(const net::CanonicalCookie& cookie) override {
    cookies_.erase(std::remove_if(cookies_.begin(), cookies_.end(),
                                  [&cookie](const std::unique_ptr<net::CanonicalCookie>& existing) {
                                    return existing->StrictlyUniqueKey() ==
                                           cookie.StrictlyUniqueKey();
                                  }),
                   cookies_.end());
  }
  void SetForceKeepSessionState() override {}
  void SetBeforeCommitCallback(base::RepeatingClosure callback) override {}
  void Flush(base::OnceClosure callback) override {
    if (callback) std::move(callback).Run();
  }

  std::vector<std::unique_ptr<net::CanonicalCookie>> sorted() const {
    std::vector<net::CanonicalCookie> cookies;
    for (const auto& cookie : cookies_) cookies.push_back(*cookie);
    std::sort(cookies.begin(), cookies.end(), [](const auto& a, const auto& b) {
      return std::tuple(a.Domain(), a.Path(), a.Name(), a.Value()) <
             std::tuple(b.Domain(), b.Path(), b.Name(), b.Value());
    });
    std::vector<std::unique_ptr<net::CanonicalCookie>> out;
    for (auto& cookie : cookies) out.push_back(std::make_unique<net::CanonicalCookie>(cookie));
    return out;
  }

 private:
  ~MemoryStore() override = default;
  std::vector<std::unique_ptr<net::CanonicalCookie>> cookies_;
};

struct RequestSpec {
  std::string url;
  std::string method;
  uint8_t cache_mode = 0;
  uint8_t credentials = 0;
  std::vector<std::pair<std::string, std::string>> headers;
  std::vector<std::string> chunks;
  bool chunked = false;
  uint16_t priority = 3;
  std::string referrer;
  uint8_t referrer_policy = 0;
  uint8_t abort = 0;
  uint32_t abort_arg = 0;
  std::vector<NetResponse> responses;
};

class Session;

class FetchDelegate : public net::URLRequest::Delegate {
 public:
  FetchDelegate(Session* session, const RequestSpec* spec)
      : session_(session), spec_(spec) {}
  void OnReceivedRedirect(net::URLRequest* request, const net::RedirectInfo& redirect_info,
                          bool* defer_redirect) override;
  void OnResponseStarted(net::URLRequest* request, int net_error) override;
  void OnReadCompleted(net::URLRequest* request, int bytes_read) override;

  bool done() const { return done_; }
  bool response_started() const { return response_started_; }
  void MarkAborted() { done_ = true; result_ = net::ERR_ABORTED; }
  int result() const { return result_; }
  const std::string& body() const { return body_; }
  void Pump(net::URLRequest* request);

 private:
  Session* session_;
  const RequestSpec* spec_;
  bool done_ = false;
  int result_ = net::ERR_IO_PENDING;
  bool response_started_ = false;
  net::URLRequest* request_ = nullptr;
  std::string body_;
  scoped_refptr<net::IOBufferWithSize> buffer_ =
      base::MakeRefCounted<net::IOBufferWithSize>(kReadSize);
};

int LoadFlagsForCacheMode(uint8_t mode) {
  switch (mode) {
    case 1: return net::LOAD_DISABLE_CACHE;
    case 2: return net::LOAD_BYPASS_CACHE;
    case 3: return net::LOAD_VALIDATE_CACHE;
    case 4: return net::LOAD_NORMAL;
    case 5: return net::LOAD_ONLY_FROM_CACHE;
    default: return net::LOAD_NORMAL;
  }
}

bool IsCrossOrigin(const GURL& a, const GURL& b) {
  return !url::Origin::Create(a).IsSameOriginWith(b);
}

class Session {
 public:
  Session(Log* log, ScriptedClock* clock, base::ScopedMockClockOverride* mock_clock)
      : log_(log), clock_(clock), mock_clock_(mock_clock), store_(base::MakeRefCounted<MemoryStore>()) {}
  ~Session() { context_.reset(); monster_ = nullptr; }

  void Setup(int64_t max_bytes, uint8_t mode) {
    max_bytes_ = max_bytes;
    mode_ = mode;
    slot_ = std::make_shared<std::unique_ptr<disk_cache::Backend>>();
    Build();
  }

  void Advance(int64_t micros) {
    clock_->Advance(micros);
    if (micros > 0) mock_clock_->Advance(base::Microseconds(micros));
    log_->Add("> advance " + std::to_string(micros));
  }

  void SeedCookie(const std::string& url_string, const std::string& line);

  void Jar(const char* prefix);

  void Request(const RequestSpec& spec);

  void Entries();

 private:
  void Build() {
    auto network = std::make_unique<ScriptedNetwork>(log_, clock_);
    network_ = network.get();
    auto cache = std::make_unique<net::HttpCache>(
        std::move(network), std::make_unique<RecordingBackendFactory>(max_bytes_, slot_, log_),
        std::unique_ptr<net::NoVarySearchCacheStorageFileOperations>());
    cache->SetClockForTesting(clock_);
    cache->set_mode(mode_ == 0 ? net::HttpCache::NORMAL : net::HttpCache::DISABLE);

    net::URLRequestContextBuilder builder;
    builder.DisableHttpCache();
    builder.set_user_agent(kUserAgent);
    builder.set_proxy_resolution_service(net::ConfiguredProxyResolutionService::CreateDirect());
    auto monster = std::make_unique<net::CookieMonster>(store_, nullptr);
    monster_ = monster.get();
    builder.SetCookieStore(std::move(monster));
    builder.SetHttpTransactionFactoryForTesting(std::move(cache));
    context_ = builder.Build();
    base::RunLoop().RunUntilIdle();
  }

  friend class FetchDelegate;

  Log* log_;
  ScriptedClock* clock_;
  base::ScopedMockClockOverride* mock_clock_;
  scoped_refptr<MemoryStore> store_;
  net::CookieMonster* monster_ = nullptr;
  ScriptedNetwork* network_ = nullptr;
  int64_t max_bytes_ = 1 << 20;
  uint8_t mode_ = 0;
  BackendSlot slot_;
  std::unique_ptr<net::URLRequestContext> context_;
};

void Session::SeedCookie(const std::string& url_string, const std::string& line) {
  log_->Add("> cookie url=" + Hex(url_string) + " line=" + Hex(line));
  GURL url(url_string);
  net::CookieInclusionStatus status;
  std::unique_ptr<net::CanonicalCookie> cookie = net::CanonicalCookie::Create(
      url, line, base::Time::Now(), std::nullopt, std::nullopt,
      net::CookieSourceType::kHTTP, &status);
  if (!cookie) {
    log_->Add("seed reject");
    return;
  }
  std::optional<net::CookieAccessResult> result;
  net::CookieOptions options;
  options.set_include_httponly();
  options.set_do_not_update_access_time();
  options.set_same_site_cookie_context(
      net::CookieOptions::SameSiteCookieContext(
          net::CookieOptions::SameSiteCookieContext::ContextType::SAME_SITE_STRICT,
          net::CookieOptions::SameSiteCookieContext::ContextType::SAME_SITE_STRICT));
  monster_->SetCanonicalCookieAsync(
      std::move(cookie), url, options,
      base::BindOnce([](std::optional<net::CookieAccessResult>* out,
                        net::CookieAccessResult value) { *out = value; },
                     &result),
      std::nullopt);
  base::RunLoop().RunUntilIdle();
  log_->Add("seed include=" + std::to_string(result && result->status.IsInclude() ? 1 : 0));
}

void Session::Jar(const char* prefix) {
  std::optional<net::CookieList> cookies;
  monster_->GetAllCookiesAsync(base::BindOnce(
      [](std::optional<net::CookieList>* out, const net::CookieList& list) { *out = list; },
      &cookies));
  base::RunLoop().RunUntilIdle();
  net::CookieList list = cookies.value_or(net::CookieList());
  std::sort(list.begin(), list.end(), [](const auto& a, const auto& b) {
    return std::tuple(a.Domain(), a.Path(), a.Name(), a.Value()) <
           std::tuple(b.Domain(), b.Path(), b.Name(), b.Value());
  });
  log_->Add(std::string(prefix) + " " + std::to_string(list.size()));
  for (const auto& cookie : list) {
    log_->Add("c " + Hex(cookie.Name()) + " " + Hex(cookie.Value()) + " " +
              Hex(cookie.Domain()) + " " + Hex(cookie.Path()));
  }
}

void FetchDelegate::OnReceivedRedirect(net::URLRequest* request,
                                       const net::RedirectInfo& redirect_info,
                                       bool* defer_redirect) {
  session_->log_->Add("redirect status=" + std::to_string(redirect_info.status_code) +
                      " from=" + Hex(request->url().spec()) +
                      " to=" + Hex(redirect_info.new_url.spec()) +
                      " method=" + Hex(redirect_info.new_method) +
                      " ref=" + Hex(redirect_info.new_referrer) +
                      " policy=" + std::to_string(static_cast<int>(redirect_info.new_referrer_policy)) +
                      " priority=" + std::to_string(static_cast<int>(request->priority())));
  if (spec_->abort == 1) {
    request->Cancel();
    result_ = net::ERR_ABORTED;
    done_ = true;
    return;
  }
  if (spec_->credentials == 2) {
    bool cross = IsCrossOrigin(GURL(spec_->url), redirect_info.new_url);
    int flags = LoadFlagsForCacheMode(spec_->cache_mode);
    if (cross) {
      flags |= net::LOAD_DO_NOT_SAVE_COOKIES;
    }
    request->SetLoadFlags(flags);
  }
}

void FetchDelegate::OnResponseStarted(net::URLRequest* request, int net_error) {
  if (net_error != net::OK) {
    result_ = net_error;
    done_ = true;
    return;
  }
  response_started_ = true;
  const net::HttpResponseInfo& info = request->response_info();
  net::HttpResponseHeaders* headers = request->response_headers();
  std::vector<std::pair<std::string, std::string>> header_lines;
  if (headers) {
    size_t iter = 0;
    std::string name;
    std::string value;
    while (headers->EnumerateHeaderLines(&iter, &name, &value)) {
      header_lines.emplace_back(name, value);
    }
  }
  std::string line = "final status=" + std::to_string(request->GetResponseCode()) +
                     " line=" + Hex(headers ? headers->GetStatusLine() : std::string()) +
                     " cached=" + std::to_string(info.was_cached ? 1 : 0) +
                     " network=" + std::to_string(info.network_accessed ? 1 : 0) +
                     " async=" + std::to_string(info.async_revalidation_requested ? 1 : 0) +
                     " headers=" + std::to_string(header_lines.size()) +
                     " priority=" + std::to_string(static_cast<int>(request->priority()));
  for (const auto& [name, value] : header_lines) {
    line += " " + Hex(name) + "=" + Hex(value);
  }
  session_->log_->Add(line);
  if (spec_->abort == 2 && spec_->abort_arg == 0) {
    request->Cancel();
    result_ = net::ERR_ABORTED;
    done_ = true;
    return;
  }
  Pump(request);
}

void FetchDelegate::Pump(net::URLRequest* request) {
  request_ = request;
  for (;;) {
    int rv = request->Read(buffer_.get(), kReadSize);
    if (rv == net::ERR_IO_PENDING) return;
    if (rv < 0) {
      result_ = rv;
      done_ = true;
      return;
    }
    body_.append(base::as_string_view(buffer_->first(static_cast<size_t>(rv))));
    if (rv == 0) {
      result_ = net::OK;
      done_ = true;
      return;
    }
    if (spec_->abort == 2 && body_.size() >= spec_->abort_arg) {
      request->Cancel();
      result_ = net::ERR_ABORTED;
      done_ = true;
      return;
    }
  }
}

void FetchDelegate::OnReadCompleted(net::URLRequest* request, int bytes_read) {
  if (bytes_read < 0) {
    result_ = bytes_read;
    done_ = true;
    return;
  }
  body_.append(base::as_string_view(buffer_->first(static_cast<size_t>(bytes_read))));
  if (bytes_read == 0) {
    result_ = net::OK;
    done_ = true;
    return;
  }
  if (spec_->abort == 2 && body_.size() >= spec_->abort_arg) {
    request->Cancel();
    result_ = net::ERR_ABORTED;
    done_ = true;
    return;
  }
  Pump(request);
}

void Session::Request(const RequestSpec& spec) {
  log_->Add("> request method=" + Hex(spec.method) + " url=" + Hex(spec.url) +
            " cache=" + std::to_string(spec.cache_mode) +
            " creds=" + std::to_string(spec.credentials) +
            " priority=" + std::to_string(spec.priority) +
            " body=" + std::to_string([&] {
              size_t total = 0;
              for (const auto& chunk : spec.chunks) total += chunk.size();
              return total;
            }()) +
            " chunked=" + std::to_string(spec.chunked ? 1 : 0) +
            " ref=" + Hex(spec.referrer) +
            " policy=" + std::to_string(spec.referrer_policy) +
            " abort=" + std::to_string(spec.abort) +
            " arg=" + std::to_string(spec.abort_arg));

  GURL url(spec.url);
  net::URLRequest::Delegate* delegate = nullptr;
  FetchDelegate fetch_delegate(this, &spec);
  delegate = &fetch_delegate;
  network_->SetScript(spec.responses);
  auto request = context_->CreateRequest(url, static_cast<net::RequestPriority>(spec.priority),
                                         delegate, kTrafficAnnotation,
                                         net::handles::kInvalidNetworkHandle);

  int flags = LoadFlagsForCacheMode(spec.cache_mode);
  if (spec.credentials == 1) {
    flags |= net::LOAD_DO_NOT_SAVE_COOKIES;
  }
  if (spec.credentials == 1) {
    flags |= net::LOAD_DO_NOT_SAVE_COOKIES;
  }
  request->SetLoadFlags(flags);
  if (spec.credentials == 1) request->set_disallow_credentials();
  request->set_method(spec.method);
  net::HttpRequestHeaders headers;
  for (const auto& [name, value] : spec.headers) headers.SetHeader(name, value);
  request->SetExtraRequestHeaders(headers);
  request->SetReferrer(spec.referrer);
  request->set_referrer_policy(static_cast<net::ReferrerPolicy>(spec.referrer_policy));
  request->set_site_for_cookies(net::SiteForCookies::FromUrl(url));
  request->set_isolation_info(net::IsolationInfo::Create(
      net::IsolationInfo::RequestType::kMainFrame, url::Origin::Create(url),
      url::Origin::Create(url), net::SiteForCookies::FromUrl(url)));
  std::string upload_body;
  for (const auto& chunk : spec.chunks) upload_body += chunk;
  if (!spec.chunks.empty() || spec.method == "POST" || spec.method == "PUT" ||
      spec.method == "PATCH") {
    std::unique_ptr<net::UploadDataStream> upload;
    if (spec.chunked) {
      upload = std::make_unique<ScriptedChunkedUpload>(spec.chunks);
    } else {
      upload = net::ElementsUploadDataStream::CreateWithReader(
          std::make_unique<net::UploadBytesElementReader>(base::as_byte_span(upload_body)));
    }
    request->set_upload(std::move(upload));
  }
  request->SetPriority(static_cast<net::RequestPriority>(spec.priority));
  net::URLRequest* raw = request.get();
  raw->Start();
  base::RunLoop().RunUntilIdle();
  if (!fetch_delegate.done()) {
    raw->Cancel();
    fetch_delegate.MarkAborted();
  }
  if (fetch_delegate.response_started()) {
    log_->Add("body " + std::to_string(fetch_delegate.body().size()) + " " +
              Hex(fetch_delegate.body()));
  }
  Jar("jar");
  log_->Add("chain " + std::to_string(raw->url_chain().size()));
  for (const auto& chain_url : raw->url_chain()) {
    log_->Add("u " + Hex(chain_url.spec()));
  }
  log_->Add("result " + net::ErrorToShortString(fetch_delegate.result()));
  log_->Add("end");
  base::RunLoop().RunUntilIdle();
}

void Session::Entries() {
  log_->Add("> entries");
  std::unique_ptr<disk_cache::Backend> probe;
  disk_cache::Backend* backend = nullptr;
  if (context_) {
    net::HttpTransactionFactory* factory = context_->http_transaction_factory();
    if (auto* cache = static_cast<net::HttpCache*>(factory)) backend = cache->GetCurrentBackend();
  }
  std::vector<std::pair<std::string, std::pair<bool, int64_t>>> entries;
  if (backend) {
    std::unique_ptr<disk_cache::Backend::Iterator> iterator = backend->CreateIterator();
    for (;;) {
      disk_cache::EntryResult result =
          iterator->OpenNextEntry(base::OnceCallback<void(disk_cache::EntryResult)>());
      if (result.net_error() != net::OK) break;
      disk_cache::Entry* entry = result.ReleaseEntry();
      entries.emplace_back(entry->GetKey(),
                           std::make_pair(entry->GetDataSize(0) > 0, entry->GetDataSize(1)));
      entry->Close();
    }
  }
  std::sort(entries.begin(), entries.end());
  log_->Add("entries " + std::to_string(entries.size()));
  for (const auto& [key, sizes] : entries) {
    log_->Add("entry " + Hex(key) + " meta=" + std::to_string(sizes.first ? 1 : 0) +
              " body=" + std::to_string(sizes.second));
  }
}

bool DecodeResponse(Reader& reader, NetResponse* response) {
  uint8_t kind;
  if (!reader.U8(&kind) || kind > 2) return false;
  if (kind == 1) {
    int32_t error;
    if (!reader.I32(&error)) return false;
    response->kind = ScriptKind::kError;
    response->error = error;
    return true;
  }
  if (kind == 2) {
    response->kind = ScriptKind::kPending;
    return true;
  }
  response->kind = ScriptKind::kResponse;
  uint32_t count;
  if (!reader.Short(&response->status) || !reader.U16(&count)) return false;
  for (uint32_t i = 0; i < count; ++i) {
    std::string name;
    std::string value;
    if (!reader.Short(&name) || !reader.Short(&value)) return false;
    response->headers.emplace_back(std::move(name), std::move(value));
  }
  uint32_t size;
  if (!reader.U32(&size) || !reader.Bytes(size, &response->body)) return false;
  uint8_t truncated;
  if (!reader.U8(&truncated) || truncated > 1) return false;
  if (truncated) {
    response->truncated = true;
    int32_t error;
    if (!reader.U32(&response->truncate_at) || !reader.I32(&error)) return false;
    response->truncate_error = error;
  }
  return true;
}

std::string Execute(std::string_view input, Log* log, ScriptedClock* clock,
                    base::ScopedMockClockOverride* mock_clock) {
  Reader reader(input);
  uint8_t version;
  if (!reader.U8(&version) || version != 1) return "invalid record\n";
  log->text.clear();
  Session session(log, clock, mock_clock);
  while (!reader.Empty()) {
    uint8_t op;
    if (!reader.U8(&op)) return "invalid record\n";
    switch (op) {
      case 0: {
        uint32_t max_bytes;
        uint8_t mode;
        if (!reader.U32(&max_bytes) || !reader.U8(&mode) || mode > 1) return "invalid record\n";
        log->Add("> setup max_bytes=" + std::to_string(max_bytes) + " mode=" + std::to_string(mode));
        session.Setup(max_bytes, mode);
        break;
      }
      case 1: {
        RequestSpec spec;
        uint32_t count;
        if (!reader.Short(&spec.url) || !reader.Short(&spec.method) || !reader.U8(&spec.cache_mode) ||
            spec.cache_mode > 5 || !reader.U8(&spec.credentials) || spec.credentials > 2) {
          return "invalid record\n";
        }
        if (!reader.U16(&count)) return "invalid record\n";
        for (uint32_t i = 0; i < count; ++i) {
          std::string name;
          std::string value;
          if (!reader.Short(&name) || !reader.Short(&value)) return "invalid record\n";
          spec.headers.emplace_back(std::move(name), std::move(value));
        }
        uint8_t chunked;
        if (!reader.U8(&chunked) || chunked > 1) return "invalid record\n";
        spec.chunked = chunked == 1;
        if (!reader.U16(&count)) return "invalid record\n";
        for (uint32_t i = 0; i < count; ++i) {
          uint32_t size;
          std::string chunk;
          if (!reader.U32(&size) || !reader.Bytes(size, &chunk)) return "invalid record\n";
          spec.chunks.push_back(std::move(chunk));
        }
        uint32_t priority;
        if (!reader.U16(&priority) || priority > 5) return "invalid record\n";
        spec.priority = static_cast<uint16_t>(priority);
        if (!reader.Short(&spec.referrer) || !reader.U8(&spec.referrer_policy) ||
            spec.referrer_policy > 7 || !reader.U8(&spec.abort) || spec.abort > 3 ||
            !reader.U32(&spec.abort_arg)) {
          return "invalid record\n";
        }
        if (!reader.U16(&count)) return "invalid record\n";
        for (uint32_t i = 0; i < count; ++i) {
          NetResponse response;
          if (!DecodeResponse(reader, &response)) return "invalid record\n";
          spec.responses.push_back(std::move(response));
        }
        session.Request(spec);
        break;
      }
      case 2: {
        std::string url;
        std::string line;
        if (!reader.Short(&url) || !reader.Short(&line)) return "invalid record\n";
        session.SeedCookie(url, line);
        break;
      }
      case 3: {
        int64_t micros;
        if (!reader.I64(&micros)) return "invalid record\n";
        session.Advance(micros);
        break;
      }
      case 4:
        session.Entries();
        break;
      default:
        return "invalid record\n";
    }
  }
  return log->text;
}

bool ReadExact(char* data, size_t size) {
  std::cin.read(data, static_cast<std::streamsize>(size));
  return static_cast<size_t>(std::cin.gcount()) == size;
}

}  // namespace

int main(int argc, char** argv) {
  base::CommandLine::Init(argc, argv);
  base::ScopedMockClockOverride mock_clock;
  TestTimeouts::Initialize();
  base::FeatureList::InitInstance("", "");
  base::ScopedMemoryConsumerRegistry<base::DummyMemoryConsumerRegistry> memory_consumers;
  base::test::TaskEnvironment environment(base::test::TaskEnvironment::MainThreadType::IO,
                                          base::test::TaskEnvironment::ThreadPoolExecutionMode::QUEUED);
  Log log;
  ScriptedClock clock;
  char magic[4];
  if (!ReadExact(magic, 4) || std::string(magic, 4) != "MGB1") return 1;
  std::cout.write("MGB1", 4).flush();
  for (;;) {
    std::cin.read(magic, 4);
    if (std::cin.gcount() == 0 && std::cin.eof()) return 0;
    if (std::cin.gcount() != 4) return 1;
    uint32_t size = (static_cast<uint32_t>(static_cast<uint8_t>(magic[0])) << 24) |
                    (static_cast<uint32_t>(static_cast<uint8_t>(magic[1])) << 16) |
                    (static_cast<uint32_t>(static_cast<uint8_t>(magic[2])) << 8) |
                    static_cast<uint8_t>(magic[3]);
    std::string input(size, '\0');
    if (!ReadExact(input.data(), size)) return 1;
    std::string output = Execute(input, &log, &clock, &mock_clock);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16),
                      static_cast<char>(length >> 8), static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
