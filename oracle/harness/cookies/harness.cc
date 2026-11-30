#include <algorithm>
#include <cstdint>
#include <iostream>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "base/functional/bind.h"
#include "base/run_loop.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "base/time/time.h"
#include "net/base/schemeful_site.h"
#include "net/cookies/canonical_cookie.h"
#include "net/cookies/cookie_access_result.h"
#include "net/cookies/cookie_constants.h"
#include "net/cookies/cookie_deletion_info.h"
#include "net/cookies/cookie_inclusion_status.h"
#include "net/cookies/cookie_monster.h"
#include "net/cookies/cookie_options.h"
#include "net/cookies/cookie_partition_key.h"
#include "net/cookies/cookie_partition_key_collection.h"
#include "url/gurl.h"

namespace {

constexpr size_t kMaxString = 0xffff;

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
  bool I32(int32_t* out) {
    uint32_t raw;
    if (!U32(&raw)) return false;
    *out = static_cast<int32_t>(raw);
    return true;
  }
  bool I64(int64_t* out) {
    if (data_.size() < 8) return false;
    uint64_t value = 0;
    for (int i = 0; i < 8; ++i) {
      value = (value << 8) | static_cast<uint8_t>(data_[i]);
    }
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

std::string Statuses(const net::CookieInclusionStatus& status) {
  std::string exclusions;
  for (int reason = 0; reason <= static_cast<int>(net::CookieInclusionStatus::ExclusionReason::MAX_EXCLUSION_REASON); ++reason) {
    if (status.HasExclusionReason(static_cast<net::CookieInclusionStatus::ExclusionReason>(reason))) {
      if (!exclusions.empty()) exclusions.push_back(',');
      exclusions += std::to_string(reason);
    }
  }
  std::string warnings;
  for (int reason = 0; reason <= static_cast<int>(net::CookieInclusionStatus::WarningReason::MAX_WARNING_REASON); ++reason) {
    if (status.HasWarningReason(static_cast<net::CookieInclusionStatus::WarningReason>(reason))) {
      if (!warnings.empty()) warnings.push_back(',');
      warnings += std::to_string(reason);
    }
  }
  return (exclusions.empty() ? "-" : exclusions) + "|" + (warnings.empty() ? "-" : warnings);
}

int64_t Micros(base::Time time) {
  return time.ToDeltaSinceWindowsEpoch().InMicroseconds();
}

std::string Describe(const net::CanonicalCookie& cookie) {
  std::string out;
  out += "name=" + Hex(cookie.Name());
  out += " value=" + Hex(cookie.Value());
  out += " domain=" + Hex(cookie.Domain());
  out += " path=" + Hex(cookie.Path());
  out += " creation=" + std::to_string(Micros(cookie.CreationDate()));
  out += " expiry=" + std::to_string(Micros(cookie.ExpiryDate()));
  out += " last_access=" + std::to_string(Micros(cookie.LastAccessDate()));
  out += " last_update=" + std::to_string(Micros(cookie.LastUpdateDate()));
  out += " secure=" + std::to_string(cookie.SecureAttribute() ? 1 : 0);
  out += " httponly=" + std::to_string(cookie.IsHttpOnly() ? 1 : 0);
  out += " samesite=" + std::to_string(static_cast<int>(cookie.SameSite()));
  out += " priority=" + std::to_string(static_cast<int>(cookie.Priority()));
  out += " scheme=" + std::to_string(static_cast<int>(cookie.SourceScheme()));
  out += " port=" + std::to_string(cookie.SourcePort());
  out += " source=" + std::to_string(static_cast<int>(cookie.SourceType()));
  if (cookie.IsPartitioned()) {
    out += " partition=" + Hex(cookie.PartitionKey()->site().Serialize()) + ":" +
           std::to_string(cookie.PartitionKey()->IsThirdParty() ? 1 : 0);
  } else {
    out += " partition=-";
  }
  return out;
}

bool SameKey(const net::CanonicalCookie& a, const net::CanonicalCookie& b) {
  return a.StrictlyUniqueKey() == b.StrictlyUniqueKey();
}

class MemoryStore : public net::CookieMonster::PersistentCookieStore {
 public:
  void Load(LoadedCallback loaded_callback, const net::NetLogWithSource&) override {
    std::vector<std::unique_ptr<net::CanonicalCookie>> cookies;
    cookies.reserve(cookies_.size());
    for (const auto& cookie : cookies_) {
      cookies.push_back(std::make_unique<net::CanonicalCookie>(*cookie));
    }
    loaded_ += cookies.size();
    std::move(loaded_callback).Run(std::move(cookies));
  }

  void LoadCookiesForKey(const std::string&, LoadedCallback loaded_callback) override {
    std::move(loaded_callback).Run({});
  }

  void AddCookie(const net::CanonicalCookie& cookie) override {
    for (auto& existing : cookies_) {
      if (SameKey(*existing, cookie)) {
        *existing = cookie;
        return;
      }
    }
    cookies_.push_back(std::make_unique<net::CanonicalCookie>(cookie));
  }

  void UpdateCookieAccessTime(const net::CanonicalCookie& cookie) override {
    for (auto& existing : cookies_) {
      if (SameKey(*existing, cookie)) {
        *existing = cookie;
        return;
      }
    }
  }

  void DeleteCookie(const net::CanonicalCookie& cookie) override {
    cookies_.erase(std::remove_if(cookies_.begin(), cookies_.end(),
                                  [&cookie](const std::unique_ptr<net::CanonicalCookie>& existing) {
                                    return SameKey(*existing, cookie);
                                  }),
                   cookies_.end());
  }

  void SetForceKeepSessionState() override {}
  void SetBeforeCommitCallback(base::RepeatingClosure callback) override { before_commit_ = std::move(callback); }
  void Flush(base::OnceClosure callback) override {
    if (before_commit_) before_commit_.Run();
    if (callback) std::move(callback).Run();
  }

  size_t loaded() const { return loaded_; }
  void reset_loaded() { loaded_ = 0; }

 private:
  ~MemoryStore() override = default;
  std::vector<std::unique_ptr<net::CanonicalCookie>> cookies_;
  base::RepeatingClosure before_commit_;
  size_t loaded_ = 0;
};

std::optional<net::CookiePartitionKey> PartitionKey(bool present, const std::string& site, uint8_t ancestor) {
  if (!present) return std::nullopt;
  GURL url(site);
  if (!url.is_valid()) return std::nullopt;
  return net::CookiePartitionKey::FromWire(
      net::SchemefulSite(url),
      ancestor ? net::CookiePartitionKey::AncestorChainBit::kCrossSite
               : net::CookiePartitionKey::AncestorChainBit::kSameSite);
}

net::CookieOptions Options(uint8_t flags, uint8_t context) {
  net::CookieOptions options;
  if (flags & 1) {
    options.set_exclude_httponly();
  } else {
    options.set_include_httponly();
  }
  if (flags & 4) {
    options.set_update_access_time();
  } else {
    options.set_do_not_update_access_time();
  }
  if (flags & 2) options.set_return_excluded_cookies();
  auto type = static_cast<net::CookieOptions::SameSiteCookieContext::ContextType>(context);
  options.set_same_site_cookie_context(net::CookieOptions::SameSiteCookieContext(type, type));
  return options;
}

net::CookieSourceType SourceType(uint8_t value) {
  switch (value) {
    case 1: return net::CookieSourceType::kHTTP;
    case 2: return net::CookieSourceType::kScript;
    default: return net::CookieSourceType::kOther;
  }
}

class Session {
 public:
  explicit Session(base::test::TaskEnvironment* environment)
      : environment_(environment), store_(base::MakeRefCounted<MemoryStore>()),
        monster_(std::make_unique<net::CookieMonster>(store_, nullptr)) {
    base::RunLoop().RunUntilIdle();
  }

  std::string Advance(int64_t micros) {
    environment_->AdvanceClock(base::Microseconds(micros));
    return "advance\n";
  }

  std::string Create(const std::string& url_string, const std::string& line, uint8_t source_type,
                     bool has_partition, const std::string& site, uint8_t ancestor) {
    GURL url(url_string);
    std::optional<net::CookiePartitionKey> key = PartitionKey(has_partition, site, ancestor);
    net::CookieInclusionStatus status;
    std::unique_ptr<net::CanonicalCookie> cookie = net::CanonicalCookie::Create(
        url, line, base::Time::Now(), std::nullopt, key, SourceType(source_type), &status);
    std::string out = "create " + std::string(cookie ? "ok" : "reject") + "\n";
    out += "status " + Statuses(status) + "\n";
    out += "cookie " + (cookie ? Describe(*cookie) : "-") + "\n";
    return out;
  }

  std::string Insert(const std::string& url_string, const std::string& line, uint8_t source_type,
                     bool has_partition, const std::string& site, uint8_t ancestor, uint8_t flags, uint8_t context) {
    GURL url(url_string);
    std::optional<net::CookiePartitionKey> key = PartitionKey(has_partition, site, ancestor);
    net::CookieInclusionStatus status;
    std::unique_ptr<net::CanonicalCookie> cookie = net::CanonicalCookie::Create(
        url, line, base::Time::Now(), std::nullopt, key, SourceType(source_type), &status);
    std::string out = "insert create=" + std::string(cookie ? "ok" : "reject") + "\n";
    if (!cookie) {
      out += "status " + Statuses(status) + "\n";
      out += "cookie -\n";
      out += "access include=0 status " + Statuses(net::CookieInclusionStatus()) + " effective=-1 secure=0\n";
      return out;
    }
    std::string created = Describe(*cookie);
    std::optional<net::CookieAccessResult> result;
    monster_->SetCanonicalCookieAsync(
        std::move(cookie), url, Options(flags, context),
        base::BindOnce([](std::optional<net::CookieAccessResult>* out, net::CookieAccessResult value) { *out = value; }, &result),
        std::nullopt);
    base::RunLoop().RunUntilIdle();
    if (!result) {
      out += "access missing\n";
      out += "cookie " + created + "\n";
      return out;
    }
    out += "status " + Statuses(status) + "\n";
    out += "cookie " + created + "\n";
    out += "access include=" + std::to_string(result->status.IsInclude() ? 1 : 0) + " effective=" +
           std::to_string(static_cast<int>(result->effective_same_site)) + " secure=" +
           std::to_string(result->is_allowed_to_access_secure_cookies ? 1 : 0) + "\n";
    return out;
  }

  std::string Get(const std::string& url_string, uint8_t flags, uint8_t context, uint8_t mode,
                  bool has_partition, const std::string& site, uint8_t ancestor) {
    GURL url(url_string);
    net::CookiePartitionKeyCollection collection;
    if (mode == 1) {
      collection = net::CookiePartitionKeyCollection::ContainsAll();
    } else if (mode == 2) {
      std::optional<net::CookiePartitionKey> key = PartitionKey(has_partition, site, ancestor);
      if (key) collection = net::CookiePartitionKeyCollection(*key);
    }
    std::optional<net::CookieAccessResultList> included;
    std::optional<net::CookieAccessResultList> excluded;
    monster_->GetCookieListWithOptionsAsync(
        url, Options(flags, context), collection,
        base::BindOnce(
            [](std::optional<net::CookieAccessResultList>* in, std::optional<net::CookieAccessResultList>* ex,
               const net::CookieAccessResultList& included_list, const net::CookieAccessResultList& excluded_list) {
              *in = included_list;
              *ex = excluded_list;
            },
            &included, &excluded));
    base::RunLoop().RunUntilIdle();
    included = included.value_or(net::CookieAccessResultList());
    excluded = excluded.value_or(net::CookieAccessResultList());
    std::string out = "get included " + std::to_string(included->size()) + " excluded " + std::to_string(excluded->size()) + "\n";
    for (const auto& entry : *included) {
      out += "inc " + Describe(entry.cookie) + " eff=" + std::to_string(static_cast<int>(entry.access_result.effective_same_site)) +
             " status=" + Statuses(entry.access_result.status) + "\n";
    }
    for (const auto& entry : *excluded) {
      out += "exc " + Describe(entry.cookie) + " eff=" + std::to_string(static_cast<int>(entry.access_result.effective_same_site)) +
             " status=" + Statuses(entry.access_result.status) + "\n";
    }
    out += "line " + Hex(net::CanonicalCookie::BuildCookieLine(*included)) + "\n";
    return out;
  }

  net::CookieList AllCookies() {
    std::optional<net::CookieList> cookies;
    monster_->GetAllCookiesAsync(
        base::BindOnce([](std::optional<net::CookieList>* out, const net::CookieList& list) { *out = list; }, &cookies));
    base::RunLoop().RunUntilIdle();
    return cookies.value_or(net::CookieList());
  }

  std::string GetAll() {
    net::CookieList cookies = AllCookies();
    std::string out = "all " + std::to_string(cookies.size()) + "\n";
    for (const auto& cookie : cookies) out += "c " + Describe(cookie) + "\n";
    return out;
  }

  std::string Delete(const std::string& name, const std::string& domain, const std::string& path, int32_t port,
                     uint8_t scheme, const std::string& value, bool has_partition, const std::string& site, uint8_t ancestor) {
    std::optional<net::CookiePartitionKey> key = PartitionKey(has_partition, site, ancestor);
    std::unique_ptr<net::CanonicalCookie> target = net::CanonicalCookie::CreateUnsafeCookieForTesting(
        name, value, domain, path, base::Time(), base::Time(), base::Time(), base::Time(), false, false,
        net::CookieSameSite::UNSPECIFIED, net::COOKIE_PRIORITY_MEDIUM, net::CookieSourceType::kOther, key,
        net::CookieSourceScheme::kUnset, -1);
    std::optional<uint32_t> deleted;
    monster_->DeleteCanonicalCookieAsync(
        *target, base::BindOnce([](std::optional<uint32_t>* out, uint32_t count) { *out = count; }, &deleted));
    base::RunLoop().RunUntilIdle();
    return "delete " + std::to_string(deleted.value_or(0)) + "\n";
  }

  std::string DeleteAll() {
    net::CookieDeletionInfo info;
    std::optional<uint32_t> deleted;
    monster_->DeleteAllMatchingInfoAsync(
        std::move(info), base::BindOnce([](std::optional<uint32_t>* out, uint32_t count) { *out = count; }, &deleted));
    base::RunLoop().RunUntilIdle();
    return "deleteall " + std::to_string(deleted.value_or(0)) + "\n";
  }

  std::string Reopen() {
    monster_->FlushStore(base::OnceClosure());
    base::RunLoop().RunUntilIdle();
    monster_.reset();
    base::RunLoop().RunUntilIdle();
    monster_ = std::make_unique<net::CookieMonster>(store_, nullptr);
    base::RunLoop().RunUntilIdle();
    return "reopen\n";
  }

 private:
  base::test::TaskEnvironment* environment_;
  scoped_refptr<MemoryStore> store_;
  std::unique_ptr<net::CookieMonster> monster_;
};

std::string Execute(std::string_view input, base::test::TaskEnvironment* environment) {
  environment->AdvanceClock(base::Time::UnixEpoch() - base::Time::Now());
  Reader reader(input);
  uint8_t version;
  if (!reader.U8(&version) || version != 1) return "invalid record\n";
  Session session(environment);
  std::string out;
  while (!reader.Empty()) {
    uint8_t op;
    if (!reader.U8(&op)) return "invalid record\n";
    switch (op) {
      case 0: {
        std::string url, line;
        uint8_t source_type, has_partition, ancestor = 0;
        std::string site;
        if (!reader.Short(&url) || !reader.Short(&line) || !reader.U8(&source_type) || !reader.U8(&has_partition)) return "invalid record\n";
        if (has_partition > 1) return "invalid record\n";
        if (has_partition && (!reader.Short(&site) || !reader.U8(&ancestor) || ancestor > 1)) return "invalid record\n";
        out += session.Create(url, line, source_type, has_partition != 0, site, ancestor);
        break;
      }
      case 1: {
        std::string url, line;
        uint8_t source_type, has_partition, ancestor = 0, flags, context;
        std::string site;
        if (!reader.Short(&url) || !reader.Short(&line) || !reader.U8(&source_type) || !reader.U8(&has_partition)) return "invalid record\n";
        if (has_partition > 1) return "invalid record\n";
        if (has_partition && (!reader.Short(&site) || !reader.U8(&ancestor) || ancestor > 1)) return "invalid record\n";
        if (!reader.U8(&flags) || !reader.U8(&context) || context > 3) return "invalid record\n";
        out += session.Insert(url, line, source_type, has_partition != 0, site, ancestor, flags, context);
        break;
      }
      case 2: {
        std::string url;
        uint8_t flags, context, mode, has_partition, ancestor = 0;
        std::string site;
        if (!reader.Short(&url) || !reader.U8(&flags) || !reader.U8(&context) || context > 3 || !reader.U8(&mode) || mode > 2) return "invalid record\n";
        if (mode == 2) {
          if (!reader.U8(&has_partition) || has_partition > 1) return "invalid record\n";
          if (has_partition && (!reader.Short(&site) || !reader.U8(&ancestor) || ancestor > 1)) return "invalid record\n";
        } else {
          has_partition = 0;
        }
        out += session.Get(url, flags, context, mode, has_partition != 0, site, ancestor);
        break;
      }
      case 3: {
        std::string name, domain, path, value, site;
        int32_t port;
        uint8_t scheme, has_partition, ancestor = 0;
        if (!reader.Short(&name) || !reader.Short(&domain) || !reader.Short(&path) || !reader.I32(&port) ||
            !reader.U8(&scheme) || scheme > 2 || !reader.Short(&value) || !reader.U8(&has_partition) || has_partition > 1) {
          return "invalid record\n";
        }
        if (has_partition && (!reader.Short(&site) || !reader.U8(&ancestor) || ancestor > 1)) return "invalid record\n";
        out += session.Delete(name, domain, path, port, scheme, value, has_partition != 0, site, ancestor);
        break;
      }
      case 4:
        out += session.DeleteAll();
        break;
      case 5:
        out += session.GetAll();
        break;
      case 6:
        out += session.Reopen();
        break;
      case 7: {
        int64_t micros;
        if (!reader.I64(&micros)) return "invalid record\n";
        out += session.Advance(micros);
        break;
      }
      default:
        return "invalid record\n";
    }
  }
  return out;
}

bool ReadExact(char* data, size_t size) {
  std::cin.read(data, static_cast<std::streamsize>(size));
  return static_cast<size_t>(std::cin.gcount()) == size;
}

}  // namespace

int main(int argc, char** argv) {
  base::test::TaskEnvironment environment(base::test::TaskEnvironment::MainThreadType::IO,
                                          base::test::TaskEnvironment::TimeSource::MOCK_TIME,
                                          base::test::TaskEnvironment::ThreadPoolExecutionMode::QUEUED);
  environment.AdvanceClock(base::Time::UnixEpoch() - base::Time::Now());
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
    std::string output = Execute(input, &environment);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16), static_cast<char>(length >> 8),
                      static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
