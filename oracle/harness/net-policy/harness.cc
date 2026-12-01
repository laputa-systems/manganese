// Drives network::CookieSettings over scripted content settings, third-party
// blocking, scheme allowlists and scheme/origin exceptions. Each request's
// cookie setting, allow mechanism, metadata, privacy setting, access
// parameters, session-only flag, SameSite bypass and delete-on-exit decisions
// are printed so the candidate can be compared against them.

#include <cstdint>
#include <iterator>
#include <iostream>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

#include "base/command_line.h"
#include "base/feature_list.h"
#include "base/test/task_environment.h"
#include "base/test/test_timeouts.h"
#include "base/time/time.h"
#include "base/types/optional_ref.h"
#include "components/content_settings/core/common/content_settings.h"
#include "components/content_settings/core/common/content_settings_pattern.h"
#include "components/content_settings/core/common/content_settings_types.h"
#include "components/content_settings/core/common/content_settings_utils.h"
#include "components/content_settings/core/common/cookie_settings_base.h"
#include "net/base/network_delegate.h"
#include "net/base/schemeful_site.h"
#include "net/cookies/cookie_constants.h"
#include "net/cookies/cookie_setting_override.h"
#include "net/cookies/cookie_util.h"
#include "net/cookies/site_for_cookies.h"
#include "services/network/cookie_settings.h"
#include "url/gurl.h"
#include "url/origin.h"

namespace {

constexpr uint8_t kSetup = 0;
constexpr uint8_t kSettings = 1;
constexpr uint8_t kRequest = 2;
constexpr uint8_t kDomain = 3;

constexpr ContentSettingsType kContentSettingsTypes[] = {
    ContentSettingsType::COOKIES,
    ContentSettingsType::LEGACY_COOKIE_ACCESS,
    ContentSettingsType::STORAGE_ACCESS,
    ContentSettingsType::TOP_LEVEL_STORAGE_ACCESS,
    ContentSettingsType::FEDERATED_IDENTITY_SHARING,
    ContentSettingsType::LEGACY_COOKIE_SCOPE,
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

const char* SettingName(ContentSetting setting) {
  switch (setting) {
    case CONTENT_SETTING_ALLOW: return "allow";
    case CONTENT_SETTING_BLOCK: return "block";
    case CONTENT_SETTING_SESSION_ONLY: return "session_only";
    default: return "invalid";
  }
}

const char* SourceName(content_settings::SettingSource source) {
  using content_settings::SettingSource;
  switch (source) {
    case SettingSource::kNone: return "none";
    case SettingSource::kPolicy: return "policy";
    case SettingSource::kExtension: return "extension";
    case SettingSource::kUser: return "user";
    case SettingSource::kAllowList: return "allow_list";
    case SettingSource::kSupervised: return "supervised";
    case SettingSource::kInstalledWebApp: return "installed_web_app";
    case SettingSource::kOsJavascriptOptimizer: return "os_javascript_optimizer";
    case SettingSource::kTest: return "test";
  }
  return "invalid";
}

const char* MechanismName(content_settings::CookieSettingsBase::ThirdPartyCookieAllowMechanism mechanism) {
  using AllowMechanism = content_settings::CookieSettingsBase::ThirdPartyCookieAllowMechanism;
  switch (mechanism) {
    case AllowMechanism::kNone: return "none";
    case AllowMechanism::kAllowByExplicitSetting: return "explicit_setting";
    case AllowMechanism::kAllowByGlobalSetting: return "global_setting";
    case AllowMechanism::kAllowByStorageAccess: return "storage_access";
    case AllowMechanism::kAllowByTopLevelStorageAccess: return "top_level_storage_access";
    case AllowMechanism::kAllowByEnterprisePolicyCookieAllowedForUrls: return "enterprise_policy";
    case AllowMechanism::kAllowByScheme: return "scheme";
    case AllowMechanism::kAllowBySandboxValue: return "sandbox_value";
    default: return "invalid";
  }
}

const char* SchemeName(net::CookieSourceScheme scheme) {
  switch (scheme) {
    case net::CookieSourceScheme::kUnset: return "unset";
    case net::CookieSourceScheme::kNonSecure: return "nonsecure";
    case net::CookieSourceScheme::kSecure: return "secure";
    default: return "invalid";
  }
}

const char* TypeName(ContentSettingsType type) {
  switch (type) {
    case ContentSettingsType::COOKIES: return "cookies";
    case ContentSettingsType::LEGACY_COOKIE_ACCESS: return "legacy_cookie_access";
    case ContentSettingsType::STORAGE_ACCESS: return "storage_access";
    case ContentSettingsType::TOP_LEVEL_STORAGE_ACCESS: return "top_level_storage_access";
    case ContentSettingsType::FEDERATED_IDENTITY_SHARING: return "federated_identity_sharing";
    case ContentSettingsType::LEGACY_COOKIE_SCOPE: return "legacy_cookie_scope";
    default: return "invalid";
  }
}

class Log {
 public:
  void Add(std::string line) {
    text_ += line;
    text_ += '\n';
  }
  const std::string& text() const { return text_; }

 private:
  std::string text_;
};

bool DecodeScheme(uint8_t index, net::CookieSourceScheme* out) {
  switch (index) {
    case 0: *out = net::CookieSourceScheme::kUnset; return true;
    case 1: *out = net::CookieSourceScheme::kNonSecure; return true;
    case 2: *out = net::CookieSourceScheme::kSecure; return true;
    default: return false;
  }
}

bool DecodeSetting(uint8_t index, ContentSetting* out) {
  switch (index) {
    case CONTENT_SETTING_ALLOW: *out = CONTENT_SETTING_ALLOW; return true;
    case CONTENT_SETTING_BLOCK: *out = CONTENT_SETTING_BLOCK; return true;
    case CONTENT_SETTING_SESSION_ONLY: *out = CONTENT_SETTING_SESSION_ONLY; return true;
    default: return false;
  }
}

class Session {
 public:
  explicit Session(Log* log) : log_(log) {}

  void Setup(bool block, const std::vector<std::string>& secure_schemes, const std::vector<std::string>& matching_schemes,
             const std::vector<std::string>& third_party_schemes,
             const std::vector<std::pair<url::Origin, std::vector<net::SchemefulSite>>>& secure_origins) {
    log_->Add("> setup block_third_party_cookies=" + std::to_string(block ? 1 : 0) +
              " secure_schemes=" + std::to_string(secure_schemes.size()) +
              " matching_schemes=" + std::to_string(matching_schemes.size()) +
              " third_party_schemes=" + std::to_string(third_party_schemes.size()) +
              " secure_origins=" + std::to_string(secure_origins.size()));
    settings_.set_block_third_party_cookies(block);
    settings_.set_secure_origin_cookies_allowed_schemes(secure_schemes);
    settings_.set_matching_scheme_cookies_allowed_schemes(matching_schemes);
    settings_.set_third_party_cookies_allowed_schemes(third_party_schemes);
    settings_.set_secure_origin_cookies_allowed_origins(secure_origins);
  }

  void Settings(ContentSettingsType type, const ContentSettingsForOneType& settings) {
    log_->Add(std::string("> settings type=") + TypeName(type) + " count=" + std::to_string(settings.size()));
    for (size_t index = 0; index < settings.size(); ++index) {
      const auto& entry = settings[index];
      log_->Add("rule " + std::to_string(index) +
                " primary=" + Hex(entry.primary_pattern.ToString()) +
                " secondary=" + Hex(entry.secondary_pattern.ToString()) +
                " setting=" + SettingName(entry.GetContentSetting()) +
                " source=" + SourceName(content_settings::GetSettingSourceFromProviderType(entry.source)) +
                " otr=" + (entry.incognito ? "1" : "0") +
                " expiration=" + (entry.metadata.expiration().is_null() ? "0" : "1") +
                " lifetime=" + std::to_string(entry.metadata.lifetime().InMicroseconds()));
    }
    settings_.set_content_settings(type, settings);
    if (type == ContentSettingsType::COOKIES) cookie_settings_ = settings;
  }

  void Request(const GURL& url, const net::SiteForCookies& site_for_cookies, std::optional<url::Origin> top,
               net::CookieSourceScheme cookie_scheme, net::CookieSettingOverrides overrides,
               const std::string& url_text, const std::string& site_text, const std::string& top_text) {
    log_->Add("> request url=" + Hex(url_text) + " sfc=" + Hex(site_text) + " top=" + Hex(top_text) +
              " cookie_scheme=" + SchemeName(cookie_scheme) +
              " overrides=" + std::to_string(OverrideMask(overrides)));

    GURL first_party_url = top ? top->GetURL() : site_for_cookies.RepresentativeUrl();

    content_settings::SettingInfo info;
    ContentSetting setting = settings_.GetCookieSetting(url, site_for_cookies, first_party_url, overrides, &info);
    log_->Add(std::string("setting=") + SettingName(setting));
    log_->Add(std::string("mechanism=") +
              MechanismName(settings_.GetThirdPartyCookieAllowMechanism(url, site_for_cookies, first_party_url, overrides)));
    log_->Add("primary=" + Hex(info.primary_pattern.ToString()) +
              " secondary=" + Hex(info.secondary_pattern.ToString()) +
              " source=" + SourceName(info.source));

    net::NetworkDelegate::PrivacySetting privacy =
        settings_.IsPrivacyModeEnabled(url, site_for_cookies, top, overrides);
    log_->Add(std::string("privacy=") + PrivacyName(privacy));

    content_settings::CookieSettingsBase::CookieSettingWithMetadata metadata;
    bool full = settings_.IsFullCookieAccessAllowed(url, site_for_cookies, top, overrides,
                                                    /*cookie_partition_key=*/std::nullopt, &metadata);
    log_->Add("metadata explicit=" + std::to_string(metadata.is_explicit_setting() ? 1 : 0) +
              " third_party=" + std::to_string(metadata.is_third_party_request() ? 1 : 0) +
              " partitioned=" + std::to_string(metadata.allow_partitioned_cookies() ? 1 : 0) +
              " blocked_by_3pc=" + std::to_string(metadata.BlockedByThirdPartyCookieBlocking() ? 1 : 0));
    log_->Add("full_access=" + std::to_string(full ? 1 : 0));
    bool storage = settings_.IsAnyStorageAccessAllowed(url, site_for_cookies, top, overrides,
                                                       /*cookie_partition_key=*/std::nullopt);
    log_->Add("storage_access=" + std::to_string(storage ? 1 : 0));
    log_->Add("session_only=" + std::to_string(settings_.IsCookieSessionOnly(url) ? 1 : 0));
    if (top) {
      log_->Add("ignore_samesite=" + std::to_string(settings_.ShouldIgnoreSameSiteRestrictions(url, site_for_cookies, *top) ? 1 : 0));
    } else {
      log_->Add("ignore_samesite=-");
    }
    network::DeleteCookiePredicate predicate = settings_.CreateDeleteCookieOnExitPredicate();
    log_->Add("delete_predicate=" + std::to_string(predicate ? 1 : 0));
    if (predicate) {
      log_->Add("delete=" + std::to_string(predicate.Run(url.host(), cookie_scheme) ? 1 : 0));
    } else {
      log_->Add("delete=-");
    }
  }

  void Domain(const std::string& domain, net::CookieSourceScheme cookie_scheme) {
    log_->Add("> domain value=" + Hex(domain) + " cookie_scheme=" + SchemeName(cookie_scheme));
    ContentSetting legacy_access = settings_.GetSettingForLegacyCookieAccess(domain);
    ContentSetting legacy_scope = settings_.GetSettingForLegacyCookieScope(domain);
    log_->Add(std::string("legacy_access_setting=") + SettingName(legacy_access));
    log_->Add(std::string("legacy_scope_setting=") + SettingName(legacy_scope));
    if (legacy_access == CONTENT_SETTING_SESSION_ONLY) {
      log_->Add("access_semantics=-");
    } else {
      log_->Add(std::string("access_semantics=") + SemanticsName(settings_.GetCookieAccessSemanticsForDomain(domain)));
    }
    if (legacy_scope == CONTENT_SETTING_SESSION_ONLY) {
      log_->Add("scope_semantics=-");
    } else {
      log_->Add(std::string("scope_semantics=") + ScopeName(settings_.GetCookieScopeSemanticsForDomain(domain)));
    }
    GURL origin = net::cookie_util::CookieOriginToURL(domain, cookie_scheme == net::CookieSourceScheme::kSecure);
    log_->Add("session_only=" + std::to_string(settings_.IsCookieSessionOnly(origin) ? 1 : 0));
    log_->Add("delete=" + std::to_string(settings_.ShouldDeleteCookieOnExit(cookie_settings_, domain, cookie_scheme) ? 1 : 0));
    network::DeleteCookiePredicate predicate = settings_.CreateDeleteCookieOnExitPredicate();
    log_->Add("predicate=" + std::to_string(predicate ? 1 : 0));
    if (predicate) {
      log_->Add("predicate_delete=" + std::to_string(predicate.Run(domain, cookie_scheme) ? 1 : 0));
    } else {
      log_->Add("predicate_delete=-");
    }
  }

 private:
  static uint8_t OverrideMask(net::CookieSettingOverrides overrides) {
    uint8_t mask = 0;
    for (int value = static_cast<int>(net::CookieSettingOverride::kMinValue);
         value <= static_cast<int>(net::CookieSettingOverride::kMaxValue); ++value) {
      auto item = static_cast<net::CookieSettingOverride>(value);
      if (!overrides.Has(item)) continue;
      switch (item) {
        case net::CookieSettingOverride::kTopLevelStorageAccessGrantEligible: mask |= 1 << 0; break;
        case net::CookieSettingOverride::kStorageAccessGrantEligible: mask |= 1 << 1; break;
        case net::CookieSettingOverride::kForceDisableThirdPartyCookies: mask |= 1 << 2; break;
        case net::CookieSettingOverride::kStorageAccessGrantEligibleViaHeader: mask |= 1 << 3; break;
        case net::CookieSettingOverride::kAllowSameSiteNoneCookiesInSandbox: mask |= 1 << 4; break;
        case net::CookieSettingOverride::kForceEnableThirdPartyCookies: mask |= 1 << 5; break;
      }
    }
    return mask;
  }

  static const char* PrivacyName(net::NetworkDelegate::PrivacySetting privacy) {
    switch (privacy) {
      case net::NetworkDelegate::PrivacySetting::kStateAllowed: return "state_allowed";
      case net::NetworkDelegate::PrivacySetting::kPartitionedStateAllowedOnly: return "partitioned_state_allowed_only";
      case net::NetworkDelegate::PrivacySetting::kStateDisallowed: return "state_disallowed";
    }
    return "invalid";
  }

  static const char* SemanticsName(net::CookieAccessSemantics semantics) {
    switch (semantics) {
      case net::CookieAccessSemantics::LEGACY: return "legacy";
      case net::CookieAccessSemantics::NONLEGACY: return "nonlegacy";
      default: return "invalid";
    }
  }

  static const char* ScopeName(net::CookieScopeSemantics semantics) {
    switch (semantics) {
      case net::CookieScopeSemantics::LEGACY: return "legacy";
      case net::CookieScopeSemantics::NONLEGACY: return "nonlegacy";
      default: return "invalid";
    }
  }

  Log* log_;
  network::CookieSettings settings_;
  ContentSettingsForOneType cookie_settings_;
};

bool DecodeSettings(Reader& reader, ContentSettingsType type, ContentSettingsForOneType* out) {
  uint32_t count;
  if (!reader.U16(&count)) return false;
  for (uint32_t index = 0; index < count; ++index) {
    std::string primary;
    std::string secondary;
    uint8_t setting_index;
    uint8_t source_index;
    uint8_t incognito;
    uint8_t has_expiration;
    if (!reader.Short(&primary) || !reader.Short(&secondary) || !reader.U8(&setting_index) ||
        !reader.U8(&source_index) || !reader.U8(&incognito) || incognito > 1 || !reader.U8(&has_expiration) ||
        has_expiration > 1) {
      return false;
    }
    ContentSetting setting;
    if (!DecodeSetting(setting_index, &setting)) return false;
    if (source_index > static_cast<uint8_t>(content_settings::ProviderType::kNone)) return false;
    content_settings::RuleMetaData metadata;
    if (has_expiration) {
      int64_t expiration;
      int64_t lifetime;
      if (!reader.I64(&expiration) || !reader.I64(&lifetime) || lifetime <= 0) return false;
      metadata.SetExpirationAndLifetime(base::Time::Now() + base::Microseconds(expiration),
                                        base::Microseconds(lifetime));
    }
    if ((type == ContentSettingsType::LEGACY_COOKIE_ACCESS || type == ContentSettingsType::LEGACY_COOKIE_SCOPE) &&
        setting == CONTENT_SETTING_SESSION_ONLY) {
      return false;
    }
    out->emplace_back(ContentSettingsPattern::FromString(primary), ContentSettingsPattern::FromString(secondary),
                      base::Value(setting), static_cast<content_settings::ProviderType>(source_index),
                      incognito == 1, std::move(metadata));
  }
  return true;
}

std::string Execute(std::string_view input, Log* log) {
  Reader reader(input);
  uint8_t version;
  if (!reader.U8(&version) || version != 1) return "invalid record\n";
  Session session(log);
  while (!reader.Empty()) {
    uint8_t op;
    if (!reader.U8(&op)) return "invalid record\n";
    switch (op) {
      case kSetup: {
        uint8_t block;
        if (!reader.U8(&block) || block > 1) return "invalid record\n";
        std::vector<std::string> schemes[3];
        for (auto& scheme_list : schemes) {
          uint32_t count;
          if (!reader.U16(&count)) return "invalid record\n";
          for (uint32_t index = 0; index < count; ++index) {
            std::string scheme;
            if (!reader.Short(&scheme)) return "invalid record\n";
            scheme_list.push_back(std::move(scheme));
          }
        }
        uint32_t origin_count;
        if (!reader.U16(&origin_count)) return "invalid record\n";
        std::vector<std::pair<url::Origin, std::vector<net::SchemefulSite>>> origins;
        for (uint32_t index = 0; index < origin_count; ++index) {
          std::string origin_text;
          uint32_t site_count;
          if (!reader.Short(&origin_text) || !reader.U16(&site_count)) return "invalid record\n";
          url::Origin origin = url::Origin::Create(GURL(origin_text));
          std::vector<net::SchemefulSite> sites;
          for (uint32_t site_index = 0; site_index < site_count; ++site_index) {
            std::string site_text;
            if (!reader.Short(&site_text)) return "invalid record\n";
            sites.emplace_back(GURL(site_text));
          }
          origins.emplace_back(std::move(origin), std::move(sites));
        }
        session.Setup(block == 1, schemes[0], schemes[1], schemes[2], origins);
        break;
      }
      case kSettings: {
        uint8_t type_index;
        if (!reader.U8(&type_index) || type_index >= std::size(kContentSettingsTypes)) return "invalid record\n";
        ContentSettingsType type = kContentSettingsTypes[type_index];
        ContentSettingsForOneType settings;
        if (!DecodeSettings(reader, type, &settings)) return "invalid record\n";
        session.Settings(type, settings);
        break;
      }
      case kRequest: {
        std::string url_text;
        std::string site_text;
        std::string top_text;
        uint8_t scheme_index;
        uint8_t override_mask;
        if (!reader.Short(&url_text) || !reader.Short(&site_text) || !reader.Short(&top_text) ||
            !reader.U8(&scheme_index) || !reader.U8(&override_mask)) {
          return "invalid record\n";
        }
        net::CookieSourceScheme cookie_scheme;
        if (!DecodeScheme(scheme_index, &cookie_scheme)) return "invalid record\n";
        if (override_mask >= (1 << 6)) return "invalid record\n";
        net::CookieSettingOverrides overrides;
        for (int value = static_cast<int>(net::CookieSettingOverride::kMinValue);
             value <= static_cast<int>(net::CookieSettingOverride::kMaxValue); ++value) {
          if (override_mask & (1 << (value - static_cast<int>(net::CookieSettingOverride::kMinValue)))) {
            overrides.Put(static_cast<net::CookieSettingOverride>(value));
          }
        }
        GURL url(url_text);
        net::SiteForCookies site_for_cookies = site_text.empty() ? net::SiteForCookies()
                                                                 : net::SiteForCookies::FromUrl(GURL(site_text));
        std::optional<url::Origin> top;
        if (!top_text.empty()) top = url::Origin::Create(GURL(top_text));
        session.Request(url, site_for_cookies, top, cookie_scheme, overrides, url_text, site_text, top_text);
        break;
      }
      case kDomain: {
        std::string domain;
        uint8_t scheme_index;
        if (!reader.Short(&domain) || !reader.U8(&scheme_index)) return "invalid record\n";
        net::CookieSourceScheme cookie_scheme;
        if (!DecodeScheme(scheme_index, &cookie_scheme)) return "invalid record\n";
        session.Domain(domain, cookie_scheme);
        break;
      }
      default:
        return "invalid record\n";
    }
  }
  return log->text();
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
  base::test::TaskEnvironment environment(base::test::TaskEnvironment::MainThreadType::IO);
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
    Log record_log;
    std::string output = Execute(input, &record_log);
    uint32_t length = output.size();
    char header[4] = {static_cast<char>(length >> 24), static_cast<char>(length >> 16),
                      static_cast<char>(length >> 8), static_cast<char>(length)};
    std::cout.write(header, 4).write(output.data(), output.size()).flush();
  }
}
