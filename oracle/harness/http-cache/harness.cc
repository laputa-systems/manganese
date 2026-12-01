// Drives net::HttpCache over its own disk_cache backend interface with a scripted
// network transaction factory. The backend is Chromium's in-memory MemBackendImpl
// wrapped by a recorder that also injects the record's scripted faults. Every
// request, network transaction, backend entry operation, served response and the
// resulting entry set is printed so the candidate can be compared against them.

#include <algorithm>
#include <cstdint>
#include <cstdlib>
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
#include "base/functional/callback_helpers.h"
#include "base/memory/ref_counted.h"
#include "base/memory_coordinator/dummy_memory_consumer_registry.h"
#include "base/memory_coordinator/memory_consumer_registry.h"
#include "base/run_loop.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "base/time/clock.h"
#include "base/time/time.h"
#include "net/base/auth.h"
#include "net/base/completion_once_callback.h"
#include "net/base/elements_upload_data_stream.h"
#include "net/base/io_buffer.h"
#include "net/base/load_flags.h"
#include "net/base/load_timing_info.h"
#include "net/base/net_error_details.h"
#include "net/base/net_errors.h"
#include "net/base/request_priority.h"
#include "net/base/upload_bytes_element_reader.h"
#include "net/base/upload_data_stream.h"
#include "net/cert/x509_certificate.h"
#include "net/disk_cache/disk_cache.h"
#include "net/disk_cache/memory/mem_backend_impl.h"
#include "net/http/http_cache.h"
#include "net/http/no_vary_search_cache_storage_file_operations.h"
#include "net/ssl/ssl_private_key.h"
#include "net/http/http_request_headers.h"
#include "net/http/http_request_info.h"
#include "net/http/http_response_headers.h"
#include "net/http/http_response_info.h"
#include "net/http/http_transaction.h"
#include "net/http/http_transaction_factory.h"
#include "net/http/http_util.h"
#include "net/log/net_log_with_source.h"
#include "url/gurl.h"

namespace {

constexpr int kReadSize = 4096;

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
  int64_t now_micros() const { return now_; }

 private:
  int64_t now_ = 0;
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

  bool Matches(FaultOp candidate, const std::string& candidate_key, uint8_t candidate_stream, uint32_t offset) const {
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

struct NetResponse {
  int error = net::OK;
  std::string status;
  std::vector<std::pair<std::string, std::string>> headers;
  std::string body;
  bool truncated = false;
  uint32_t truncate_at = 0;
  int truncate_error = net::ERR_CONNECTION_RESET;
};

struct Log {
  std::string text;
  std::vector<Fault> faults;

  void Add(std::string line) {
    text += line;
    text += '\n';
  }

  int Take(FaultOp op, const std::string& key, uint8_t stream, uint32_t offset) {
    for (auto& fault : faults) {
      if (fault.used) continue;
      if (!fault.Matches(op, key, stream, offset)) continue;
      fault.used = true;
      Add(std::string("fault ") + FaultName(op) + " key=" + Hex(key) + " err=" + net::ErrorToShortString(fault.error));
      return fault.error;
    }
    return net::OK;
  }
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
  disk_cache::EntryResult OpenEntry(const std::string& key, net::RequestPriority priority, EntryResultCallback callback) override;
  disk_cache::EntryResult CreateEntry(const std::string& key, net::RequestPriority priority, EntryResultCallback callback) override;

  net::Error DoomEntry(const std::string& key, net::RequestPriority priority, CompletionOnceCallback callback) override {
    int error = log_->Take(FaultOp::kDoom, key, 0, 0);
    log_->Add("cache doom key=" + Hex(key));
    if (error != net::OK) return static_cast<net::Error>(error);
    return inner_->DoomEntry(key, priority, std::move(callback));
  }
  net::Error DoomAllEntries(CompletionOnceCallback callback) override {
    log_->Add("cache doom_all");
    return inner_->DoomAllEntries(std::move(callback));
  }
  net::Error DoomEntriesBetween(base::Time initial_time, base::Time end_time, CompletionOnceCallback callback) override {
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
    int error = log_->Take(FaultOp::kEntryDoom, key_, 0, 0);
    if (error != net::OK) return;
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

  int ReadData(int index, int64_t offset, net::IOBuffer* buf, int buf_len, CompletionOnceCallback callback) override {
    uint8_t stream = index == 0 ? 0 : 1;
    int error = log_->Take(stream == 0 ? FaultOp::kReadMeta : FaultOp::kReadBody, key_, stream,
                           static_cast<uint32_t>(offset));
    if (error != net::OK) return error;
    return inner_->ReadData(index, offset, buf, buf_len, std::move(callback));
  }
  int WriteData(int index, int64_t offset, net::IOBuffer* buf, int buf_len, CompletionOnceCallback callback,
                bool truncate) override {
    uint8_t stream = index == 0 ? 0 : 1;
    int error = log_->Take(stream == 0 ? FaultOp::kWriteMeta : FaultOp::kWriteBody, key_, stream,
                           static_cast<uint32_t>(offset));
    if (error != net::OK) return error;
    return inner_->WriteData(index, offset, buf, buf_len, std::move(callback), truncate);
  }
  int ReadSparseData(int64_t offset, net::IOBuffer* buf, int buf_len, CompletionOnceCallback callback) override {
    return inner_->ReadSparseData(offset, buf, buf_len, std::move(callback));
  }
  int WriteSparseData(int64_t offset, net::IOBuffer* buf, int buf_len, CompletionOnceCallback callback) override {
    return inner_->WriteSparseData(offset, buf, buf_len, std::move(callback));
  }
  disk_cache::RangeResult GetAvailableRange(int64_t offset, int len, disk_cache::RangeResultCallback callback) override {
    return inner_->GetAvailableRange(offset, len, std::move(callback));
  }
  bool CouldBeSparse() const override { return inner_->CouldBeSparse(); }
  void CancelSparseIO() override { inner_->CancelSparseIO(); }
  net::Error ReadyForSparseIO(CompletionOnceCallback callback) override { return inner_->ReadyForSparseIO(std::move(callback)); }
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
    log_->Add(std::string("cache ") + operation + " key=" + Hex(key) + " error=" + net::ErrorToShortString(error));
    return result;
  }
  const bool opened = result.opened();
  log_->Add(std::string("cache ") + operation + " key=" + Hex(key) + (opened ? " opened" : " created"));
  disk_cache::Entry* inner = result.ReleaseEntry();
  return opened ? disk_cache::EntryResult::MakeOpened(new RecordingEntry(inner, log_))
                : disk_cache::EntryResult::MakeCreated(new RecordingEntry(inner, log_));
}

disk_cache::EntryResult RecordingBackend::OpenOrCreateEntry(const std::string& key, net::RequestPriority priority,
                                                            EntryResultCallback callback) {
  int error = log_->Take(FaultOp::kOpenOrCreate, key, 0, 0);
  if (error != net::OK) return disk_cache::EntryResult::MakeError(static_cast<net::Error>(error));
  return Wrap(key, inner_->OpenOrCreateEntry(key, priority, std::move(callback)), "open_or_create");
}

disk_cache::EntryResult RecordingBackend::OpenEntry(const std::string& key, net::RequestPriority priority,
                                                    EntryResultCallback callback) {
  int error = log_->Take(FaultOp::kOpen, key, 0, 0);
  if (error != net::OK) return disk_cache::EntryResult::MakeError(static_cast<net::Error>(error));
  return Wrap(key, inner_->OpenEntry(key, priority, std::move(callback)), "open");
}

disk_cache::EntryResult RecordingBackend::CreateEntry(const std::string& key, net::RequestPriority priority,
                                                      EntryResultCallback callback) {
  int error = log_->Take(FaultOp::kCreate, key, 0, 0);
  if (error != net::OK) return disk_cache::EntryResult::MakeError(static_cast<net::Error>(error));
  return Wrap(key, inner_->CreateEntry(key, priority, std::move(callback)), "create");
}

class RecordingBackendFactory : public net::HttpCache::BackendFactory {
 public:
  RecordingBackendFactory(int64_t max_bytes, BackendSlot slot, Log* log)
      : max_bytes_(max_bytes), slot_(std::move(slot)), log_(log) {}

  disk_cache::BackendResult CreateBackend(net::NetLog* net_log,
                                          base::OnceCallback<void(disk_cache::BackendResult)> callback) override {
    if (*slot_) {
      return disk_cache::BackendResult::Make(
          std::make_unique<RecordingBackend>(std::move(*slot_), log_, slot_));
    }
    std::unique_ptr<net::HttpCache::BackendFactory> inner =
        net::HttpCache::DefaultBackend::InMemory(static_cast<int>(max_bytes_));
    disk_cache::BackendResult result = inner->CreateBackend(
        net_log, base::BindOnce(
                     [](BackendSlot slot, Log* log, base::OnceCallback<void(disk_cache::BackendResult)> done,
                        disk_cache::BackendResult created) {
                       if (created.net_error != net::OK) {
                         log->Add("cache backend error=" + net::ErrorToShortString(created.net_error));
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
    return disk_cache::BackendResult::Make(std::make_unique<RecordingBackend>(std::move(backend), log_, slot_));
  }

  std::optional<net::CacheType> GetCacheType() const override { return net::MEMORY_CACHE; }

 private:
  int64_t max_bytes_;
  BackendSlot slot_;
  Log* log_;
};

class ScriptedTransaction;

class ScriptedNetwork : public net::HttpTransactionFactory {
 public:
  ScriptedNetwork(Log* log, ScriptedClock* clock) : log_(log), clock_(clock) {}

  std::unique_ptr<net::HttpTransaction> CreateTransaction(net::RequestPriority priority) override;
  net::HttpCache* GetCache() override { return nullptr; }
  net::HttpNetworkSession* GetSession() override { return nullptr; }

  void SetScript(std::vector<NetResponse> script) {
    script_ = std::move(script);
    next_ = 0;
  }
  bool exhausted() const { return next_ >= script_.size(); }

 private:
  friend class ScriptedTransaction;
  Log* log_;
  ScriptedClock* clock_;
  std::vector<NetResponse> script_;
  size_t next_ = 0;
};

class ScriptedTransaction : public net::HttpTransaction {
 public:
  ScriptedTransaction(ScriptedNetwork* network, net::RequestPriority priority) : network_(network), priority_(priority) {}

  int Start(const net::HttpRequestInfo* request_info, net::CompletionOnceCallback callback,
            const net::NetLogWithSource& net_log) override {
    request_time_ = network_->clock_->Now();
    response_time_ = request_time_;
    std::string line = "net method=" + Hex(request_info->method) + " url=" + Hex(request_info->url.spec()) +
                       " headers=" + std::to_string(request_info->extra_headers.GetHeaderVector().size());
    for (const auto& header : request_info->extra_headers.GetHeaderVector()) {
      line += " " + Hex(header.key) + "=" + Hex(header.value);
    }
    network_->log_->Add(line);
    if (network_->exhausted()) {
      network_->log_->Add("net exhausted");
      error_ = net::ERR_UNEXPECTED;
      return error_;
    }
    response_ = network_->script_[network_->next_++];
    if (response_.error != net::OK) {
      error_ = response_.error;
      return error_;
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
    info_.request_time = request_time_;
    info_.response_time = response_time_;
    info_.original_response_time = response_time_;
    info_.was_cached = false;
    info_.network_accessed = true;
    return net::OK;
  }

  int RestartIgnoringLastError(net::CompletionOnceCallback callback) override { return net::ERR_FAILED; }
  int RestartWithCertificate(scoped_refptr<net::X509Certificate> client_cert,
                             scoped_refptr<net::SSLPrivateKey> client_private_key,
                             net::CompletionOnceCallback callback) override {
    return net::ERR_FAILED;
  }
  int RestartWithAuth(const net::AuthCredentials& credentials, net::CompletionOnceCallback callback) override {
    return net::ERR_FAILED;
  }
  bool IsReadyToRestartForAuth() override { return false; }

  int Read(net::IOBuffer* buf, int buf_len, net::CompletionOnceCallback callback) override {
    if (error_ != net::OK) return error_;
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
  void SetWebSocketHandshakeStreamCreateHelper(net::WebSocketHandshakeStreamBase::CreateHelper* helper) override {}
  void SetConnectedCallback(const ConnectedCallback& callback) override {}
  void SetRequestHeadersCallback(net::RequestHeadersCallback callback) override {}
  void SetEarlyResponseHeadersCallback(net::ResponseHeadersCallback callback) override {}
  void SetResponseHeadersCallback(net::ResponseHeadersCallback callback) override {}
  void SetModifyRequestHeadersCallback(base::RepeatingCallback<void(net::HttpRequestHeaders*)> callback) override {}
  void SetIsSharedDictionaryReadAllowedCallback(base::RepeatingCallback<bool()> callback) override {}
  net::ConnectionAttempts GetConnectionAttempts() const override { return {}; }
  void CloseConnectionOnDestruction() override {}

 private:
  ScriptedNetwork* network_;
  net::RequestPriority priority_;
  NetResponse response_;
  net::HttpResponseInfo info_;
  int error_ = net::OK;
  base::Time request_time_;
  base::Time response_time_;
  size_t cursor_ = 0;
};

std::unique_ptr<net::HttpTransaction> ScriptedNetwork::CreateTransaction(net::RequestPriority priority) {
  return std::make_unique<ScriptedTransaction>(this, priority);
}

int Await(int rv, bool* done, int* result) {
  if (rv != net::ERR_IO_PENDING) return rv;
  base::RunLoop().RunUntilIdle();
  return *done ? *result : net::ERR_IO_PENDING;
}

class Session {
 public:
  Session(Log* log, ScriptedClock* clock, base::test::TaskEnvironment* environment)
      : log_(log), clock_(clock), environment_(environment) {}

  void Setup(int64_t max_bytes, uint8_t mode) {
    max_bytes_ = max_bytes;
    mode_ = mode;
    slot_ = std::make_shared<std::unique_ptr<disk_cache::Backend>>();
    Build();
  }

  void Restart() {
    cache_.reset();
    network_ = nullptr;
    network_owned_.reset();
    log_->Add("> restart");
    Build();
  }

  void Advance(int64_t micros) {
    clock_->Advance(micros);
    log_->Add("> advance " + std::to_string(micros));
  }

  void Request(const std::string& url_string, const std::string& method, uint8_t load_kind,
               const std::vector<std::pair<std::string, std::string>>& headers, const std::string& body,
               std::vector<NetResponse> script) {
    log_->Add("> request method=" + Hex(method) + " url=" + Hex(url_string) + " load=" + std::to_string(load_kind) +
              " body=" + std::to_string(body.size()));
    network_->SetScript(std::move(script));
    GURL url(url_string);
    net::HttpRequestInfo info;
    info.url = url;
    info.method = method;
    info.load_flags = LoadFlags(load_kind);
    for (const auto& [name, value] : headers) info.extra_headers.SetHeader(name, value);
    std::unique_ptr<net::UploadDataStream> upload;
    if (!body.empty() || method == "POST" || method == "PUT" || method == "PATCH") {
      upload = net::ElementsUploadDataStream::CreateWithReader(
          std::make_unique<net::UploadBytesElementReader>(base::as_byte_span(body)));
      info.upload_data_stream = upload.get();
    }
    std::unique_ptr<net::HttpTransaction> transaction =
        cache_->CreateTransaction(net::DEFAULT_PRIORITY);
    bool done = false;
    int result = net::ERR_IO_PENDING;
    int rv = Await(transaction->Start(&info, base::BindOnce(
                                               [](bool* done, int* result, int value) {
                                                 *done = true;
                                                 *result = value;
                                               },
                                               &done, &result),
                                   net::NetLogWithSource()),
                   &done, &result);
    std::string body_out;
    std::string end = "ok";
    if (rv != net::OK) {
      log_->Add("result " + net::ErrorToShortString(rv));
    } else {
      const net::HttpResponseInfo* response = transaction->GetResponseInfo();
      const net::HttpResponseHeaders* response_headers = response ? response->headers.get() : nullptr;
      log_->Add("result ok status=" + std::to_string(response_headers ? response_headers->response_code() : -1) +
                " line=" + Hex(response_headers ? response_headers->GetStatusLine() : std::string()) +
                " cached=" + std::to_string(response && response->was_cached ? 1 : 0) +
                " network=" + std::to_string(response && response->network_accessed ? 1 : 0) +
                " async=" + std::to_string(response && response->async_revalidation_requested ? 1 : 0));
      if (response_headers) {
        size_t iter = 0;
        std::string name;
        std::string value;
        while (response_headers->EnumerateHeaderLines(&iter, &name, &value)) {
          log_->Add("header " + Hex(name) + "=" + Hex(value));
        }
      }
      auto buffer = base::MakeRefCounted<net::IOBufferWithSize>(kReadSize);
      for (;;) {
        done = false;
        result = net::ERR_IO_PENDING;
        rv = Await(transaction->Read(buffer.get(), kReadSize,
                                     base::BindOnce(
                                         [](bool* done, int* result, int value) {
                                           *done = true;
                                           *result = value;
                                         },
                                         &done, &result)),
                   &done, &result);
        if (rv > 0) {
          body_out.append(base::as_string_view(buffer->first(static_cast<size_t>(rv))));
          continue;
        }
        if (rv < 0) end = net::ErrorToShortString(rv);
        break;
      }
      log_->Add("body " + std::to_string(body_out.size()) + " " + Hex(body_out));
    }
    log_->Add("end " + end);
    transaction.reset();
    base::RunLoop().RunUntilIdle();
  }

  void Entries() {
    log_->Add("> entries");
    std::unique_ptr<disk_cache::Backend> probe;
    disk_cache::Backend* backend = cache_->GetCurrentBackend();
    if (!backend) {
      bool done = false;
      disk_cache::Backend* received = nullptr;
      cache_->GetBackend(base::BindOnce(
          [](bool* done, disk_cache::Backend** received, net::HttpCache::GetBackendResult result) {
            *done = true;
            *received = result.second;
          },
          &done, &received));
      base::RunLoop().RunUntilIdle();
      backend = received;
    }
    std::vector<std::pair<std::string, std::pair<bool, int64_t>>> entries;
    if (backend) {
      std::unique_ptr<disk_cache::Backend::Iterator> iterator = backend->CreateIterator();
      for (;;) {
        disk_cache::EntryResult result = iterator->OpenNextEntry(base::OnceCallback<void(disk_cache::EntryResult)>());
        if (result.net_error() != net::OK) break;
        disk_cache::Entry* entry = result.ReleaseEntry();
        int64_t meta = entry->GetDataSize(0);
        int64_t body = entry->GetDataSize(1);
        entries.emplace_back(entry->GetKey(), std::make_pair(meta > 0, body));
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

 private:
  static int LoadFlags(uint8_t kind) {
    switch (kind) {
      case 1: return net::LOAD_BYPASS_CACHE;
      case 2: return net::LOAD_VALIDATE_CACHE;
      case 3: return net::LOAD_DISABLE_CACHE;
      case 4: return net::LOAD_ONLY_FROM_CACHE;
      case 5: return net::LOAD_SUPPORT_ASYNC_REVALIDATION;
      case 6: return net::LOAD_BYPASS_CACHE | net::LOAD_SUPPORT_ASYNC_REVALIDATION;
      default: return net::LOAD_NORMAL;
    }
  }

  void Build() {
    auto network = std::make_unique<ScriptedNetwork>(log_, clock_);
    network_ = network.get();
    network_owned_ = std::move(network);
    cache_ = std::make_unique<net::HttpCache>(
        std::move(network_owned_),
        std::make_unique<RecordingBackendFactory>(max_bytes_, slot_, log_),
        std::unique_ptr<net::NoVarySearchCacheStorageFileOperations>());
    cache_->SetClockForTesting(clock_);
    cache_->set_mode(mode_ == 0 ? net::HttpCache::NORMAL : net::HttpCache::DISABLE);
  }

  Log* log_;
  ScriptedClock* clock_;
  base::test::TaskEnvironment* environment_;
  int64_t max_bytes_ = 1 << 20;
  uint8_t mode_ = 0;
  BackendSlot slot_;
  std::unique_ptr<ScriptedNetwork> network_owned_;
  ScriptedNetwork* network_ = nullptr;
  std::unique_ptr<net::HttpCache> cache_;
};

bool DecodeResponse(Reader& reader, NetResponse* response) {
  uint8_t kind;
  if (!reader.U8(&kind)) return false;
  if (kind == 1) {
    int32_t error;
    if (!reader.I32(&error)) return false;
    response->error = error;
    return true;
  }
  if (kind != 0) return false;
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

std::string Execute(std::string_view input, Log* log, ScriptedClock* clock, base::test::TaskEnvironment* environment) {
  Reader reader(input);
  uint8_t version;
  if (!reader.U8(&version) || version != 1) return "invalid record\n";
  log->text.clear();
  log->faults.clear();
  Session session(log, clock, environment);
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
        std::string url;
        std::string method;
        uint8_t load_kind;
        uint32_t count;
        if (!reader.Short(&url) || !reader.Short(&method) || !reader.U8(&load_kind) || load_kind > 6) {
          return "invalid record\n";
        }
        if (!reader.U16(&count)) return "invalid record\n";
        std::vector<std::pair<std::string, std::string>> headers;
        for (uint32_t i = 0; i < count; ++i) {
          std::string name;
          std::string value;
          if (!reader.Short(&name) || !reader.Short(&value)) return "invalid record\n";
          headers.emplace_back(std::move(name), std::move(value));
        }
        std::string body;
        uint32_t size;
        if (!reader.U32(&size) || !reader.Bytes(size, &body)) return "invalid record\n";
        uint32_t responses;
        if (!reader.U16(&responses)) return "invalid record\n";
        std::vector<NetResponse> script;
        for (uint32_t i = 0; i < responses; ++i) {
          NetResponse response;
          if (!DecodeResponse(reader, &response)) return "invalid record\n";
          script.push_back(std::move(response));
        }
        session.Request(url, method, load_kind, headers, body, std::move(script));
        break;
      }
      case 2: {
        int64_t micros;
        if (!reader.I64(&micros)) return "invalid record\n";
        session.Advance(micros);
        break;
      }
      case 3:
        session.Restart();
        break;
      case 4:
        session.Entries();
        break;
      case 5: {
        uint8_t kind;
        uint8_t stream;
        int32_t error;
        uint32_t at;
        std::string key;
        if (!reader.U8(&kind) || kind > static_cast<uint8_t>(FaultOp::kWriteBody) || !reader.Short(&key) ||
            !reader.U8(&stream) || !reader.U32(&at) || !reader.I32(&error)) {
          return "invalid record\n";
        }
        Fault fault;
        fault.op = static_cast<FaultOp>(kind);
        fault.key = std::move(key);
        fault.stream = stream;
        fault.at = at;
        fault.error = error;
        log->faults.push_back(std::move(fault));
        break;
      }
      default:
        return "invalid record\n";
    }
  }
  session.Entries();
  return log->text;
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
    std::string output = Execute(input, &log, &clock, &environment);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16),
                      static_cast<char>(length >> 8), static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
