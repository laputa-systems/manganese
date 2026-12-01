//! `network::CookieSettings`: the cookie access policy over scripted content
//! settings, third-party blocking, scheme allowlists and the inherited
//! `CookieSettingsBase` decisions.

use std::collections::{BTreeMap, BTreeSet};

use url_parser::Url;

use crate::index::{HostIndexedContentSettings, Rule, get_content_setting};
use crate::pattern::ContentSettingsPattern;
use crate::setting::{
    ContentSetting, CookieSettingOverrides, ContentSettingPatternSource, ContentSettingsForOneType, ContentSettingsType,
    CONTENT_SETTINGS_TYPES, CookieAccessSemantics, CookieScopeSemantics, CookieSettingOverride, CookieSettingWithMetadata,
    CookieSourceScheme, PrivacySetting, ProviderType, SettingInfo, ThirdPartyCookieAllowMechanism,
};
use crate::site::{
    Origin, SchemefulSite, SiteForCookies, change_websocket_scheme_to_http, cookie_origin_url, is_domain_match, same_site,
};

#[derive(Clone, Debug)]
pub struct CookieSettings {
    block_third_party_cookies: bool,
    secure_origin_cookies_allowed_schemes: BTreeSet<String>,
    secure_origin_cookies_allowed_origins: BTreeMap<Origin, Vec<SchemefulSite>>,
    matching_scheme_cookies_allowed_schemes: BTreeSet<String>,
    third_party_cookies_allowed_schemes: BTreeSet<String>,
    content_settings: BTreeMap<ContentSettingsType, Vec<HostIndexedContentSettings>>,
}

impl Default for CookieSettings {
    fn default() -> Self {
        CookieSettings::new()
    }
}

#[derive(Clone, Debug)]
enum AccessChoice {
    AllowAllCookies(ThirdPartyCookieAllowMechanism),
    AllowPartitionedCookies,
    BlockAllCookies,
}

#[derive(Clone, Debug)]
pub struct DeleteCookieOnExitPredicate {
    settings: CookieSettings,
    entries: ContentSettingsForOneType,
}

impl DeleteCookieOnExitPredicate {
    #[must_use]
    pub fn run(&self, domain: &str, scheme: CookieSourceScheme) -> bool {
        self.settings.should_delete_cookie_on_exit(&self.entries, domain, scheme)
    }
}

impl CookieSettings {
    #[must_use]
    pub fn new() -> Self {
        let mut content_settings = BTreeMap::new();
        for content_type in CONTENT_SETTINGS_TYPES {
            content_settings.insert(content_type, Vec::new());
        }
        CookieSettings {
            block_third_party_cookies: false,
            secure_origin_cookies_allowed_schemes: BTreeSet::new(),
            secure_origin_cookies_allowed_origins: BTreeMap::new(),
            matching_scheme_cookies_allowed_schemes: BTreeSet::new(),
            third_party_cookies_allowed_schemes: BTreeSet::new(),
            content_settings,
        }
        .with_cookie_default()
    }

    fn with_cookie_default(mut self) -> Self {
        self.set_content_settings(ContentSettingsType::Cookies, &[]);
        self
    }

    pub fn set_block_third_party_cookies(&mut self, block: bool) {
        self.block_third_party_cookies = block;
    }

    pub fn set_secure_origin_cookies_allowed_schemes(&mut self, schemes: &[String]) {
        self.secure_origin_cookies_allowed_schemes = schemes.iter().cloned().collect();
    }

    pub fn set_secure_origin_cookies_allowed_origins(&mut self, origins: &[(Origin, Vec<SchemefulSite>)]) {
        self.secure_origin_cookies_allowed_origins.clear();
        for (origin, sites) in origins {
            if *origin != crate::site::Origin::Opaque {
                self.secure_origin_cookies_allowed_origins.insert(origin.clone(), sites.clone());
            }
        }
    }

    pub fn set_matching_scheme_cookies_allowed_schemes(&mut self, schemes: &[String]) {
        self.matching_scheme_cookies_allowed_schemes = schemes.iter().cloned().collect();
    }

    pub fn set_third_party_cookies_allowed_schemes(&mut self, schemes: &[String]) {
        self.third_party_cookies_allowed_schemes = schemes.iter().cloned().collect();
    }

    pub fn set_content_settings(&mut self, content_type: ContentSettingsType, settings: &[ContentSettingPatternSource]) {
        let mut index = HostIndexedContentSettings::create(settings);
        if content_type == ContentSettingsType::Cookies {
            let needs_default = settings.last().is_none_or(|last| {
                last.primary_pattern != ContentSettingsPattern::wildcard()
                    || last.secondary_pattern != ContentSettingsPattern::wildcard()
            });
            if needs_default {
                let mut default = HostIndexedContentSettings::with_source(ProviderType::DefaultProvider);
                default.set_value(
                    ContentSettingsPattern::wildcard(),
                    ContentSettingsPattern::wildcard(),
                    ContentSetting::Allow,
                    crate::setting::RuleMetaData::default(),
                );
                index.push(default);
            }
        }
        self.content_settings.insert(content_type, index);
    }

    fn indices(&self, content_type: ContentSettingsType) -> &[HostIndexedContentSettings] {
        self.content_settings.get(&content_type).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn get_content_setting(&self, primary_url: Option<&Url>, secondary_url: Option<&Url>, content_type: ContentSettingsType) -> (ContentSetting, SettingInfo) {
        get_content_setting(self.indices(content_type), primary_url, secondary_url)
    }

    #[must_use]
    pub fn has_secure_origin_exception(&self, first_party_origin: &Origin, url: &Url) -> bool {
        let Some(sites) = self.secure_origin_cookies_allowed_origins.get(first_party_origin) else {
            return false;
        };
        let Some(site) = SchemefulSite::of_url(url) else {
            return false;
        };
        sites.contains(&site)
    }

    #[must_use]
    pub fn should_always_allow_cookies(&self, url: &Url, first_party_url: Option<&Url>) -> bool {
        let first_party_scheme = first_party_url.map_or("", Url::scheme);
        if is_cryptographic(url.scheme()) {
            if self.secure_origin_cookies_allowed_schemes.contains(first_party_scheme) {
                return true;
            }
            if let Some(first_party_url) = first_party_url {
                if self.has_secure_origin_exception(&Origin::of(first_party_url), url) {
                    return true;
                }
            }
        }
        self.matching_scheme_cookies_allowed_schemes.contains(url.scheme()) && url.scheme() == first_party_scheme
    }

    #[must_use]
    pub fn should_ignore_same_site_restrictions(&self, url: &Url, site_for_cookies: &SiteForCookies, top_level_origin: &Origin) -> bool {
        if !is_cryptographic(url.scheme()) {
            return false;
        }
        if self.secure_origin_cookies_allowed_schemes.contains(top_level_origin.scheme()) && !site_for_cookies.is_null() {
            return true;
        }
        self.has_secure_origin_exception(top_level_origin, url)
    }

    #[must_use]
    pub fn should_block_third_party_cookies(&self, overrides: CookieSettingOverrides) -> bool {
        if overrides.has(CookieSettingOverride::ForceDisableThirdPartyCookies) {
            return true;
        }
        if overrides.has(CookieSettingOverride::ForceEnableThirdPartyCookies) {
            return false;
        }
        self.block_third_party_cookies
    }

    fn is_third_party_cookies_allowed_scheme(&self, scheme: &str) -> bool {
        self.third_party_cookies_allowed_schemes.contains(scheme)
    }

    fn is_allowed_by_top_level_storage_access_grant(&self, url: &Url, first_party_url: Option<&Url>, overrides: CookieSettingOverrides) -> bool {
        overrides.has(CookieSettingOverride::TopLevelStorageAccessGrantEligible)
            && self.get_content_setting(Some(url), first_party_url, ContentSettingsType::TopLevelStorageAccess).0
                == ContentSetting::Allow
    }

    fn is_allowed_by_storage_access_grant(&self, url: &Url, first_party_url: Option<&Url>, overrides: CookieSettingOverrides) -> bool {
        if !overrides.has(CookieSettingOverride::StorageAccessGrantEligible)
            && !overrides.has(CookieSettingOverride::StorageAccessGrantEligibleViaHeader)
        {
            return false;
        }
        if let Some(first_party_url) = first_party_url {
            if same_site(url, first_party_url) {
                return true;
            }
        }
        if self.get_content_setting(Some(url), first_party_url, ContentSettingsType::StorageAccess).0
            == ContentSetting::Allow
        {
            return true;
        }
        overrides.has(CookieSettingOverride::StorageAccessGrantEligible)
            && self.get_content_setting(Some(url), first_party_url, ContentSettingsType::FederatedIdentitySharing).0
                == ContentSetting::Allow
    }

    fn is_allowed_by_sandbox_value(&self, url: &Url, first_party_url: Option<&Url>, overrides: CookieSettingOverrides) -> bool {
        overrides.has(CookieSettingOverride::AllowSameSiteNoneCookiesInSandbox)
            && first_party_url.is_some_and(|first_party_url| same_site(url, first_party_url))
    }

    #[must_use]
    fn decide_access(
        &self,
        url: &Url,
        first_party_url: Option<&Url>,
        is_third_party_request: bool,
        overrides: CookieSettingOverrides,
        setting: ContentSetting,
        is_explicit_setting: bool,
        block_third_party_cookies: bool,
        setting_info: &SettingInfo,
    ) -> AccessChoice {
        if !setting.is_allowed() {
            return AccessChoice::BlockAllCookies;
        }
        if !is_third_party_request {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::None);
        }
        if !block_third_party_cookies {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByGlobalSetting);
        }
        let first_party_scheme = first_party_url.map_or("", Url::scheme);
        if self.is_third_party_cookies_allowed_scheme(first_party_scheme) {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByScheme);
        }
        if self.is_allowed_by_top_level_storage_access_grant(url, first_party_url, overrides) {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByTopLevelStorageAccess);
        }
        if self.is_allowed_by_storage_access_grant(url, first_party_url, overrides) {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByStorageAccess);
        }
        if self.is_allowed_by_sandbox_value(url, first_party_url, overrides) {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowBySandboxValue);
        }
        if is_explicit_setting && setting_info.source == Some(crate::setting::SettingSource::Policy) {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByEnterprisePolicyCookieAllowedForUrls);
        }
        if is_explicit_setting {
            return AccessChoice::AllowAllCookies(ThirdPartyCookieAllowMechanism::AllowByExplicitSetting);
        }
        AccessChoice::AllowPartitionedCookies
    }

    #[must_use]
    pub fn get_cookie_setting_internal(
        &self,
        request_url: &Url,
        site_for_cookies: &SiteForCookies,
        first_party_url: Option<&Url>,
        overrides: CookieSettingOverrides,
    ) -> (CookieSettingWithMetadata, SettingInfo) {
        let mapped;
        let url = match change_websocket_scheme_to_http(request_url) {
            Some(mapped_url) => {
                mapped = mapped_url;
                &mapped
            }
            None => request_url,
        };

        if self.should_always_allow_cookies(url, first_party_url) {
            return (
                CookieSettingWithMetadata {
                    cookie_setting: ContentSetting::Allow,
                    allow_partitioned_cookies: true,
                    is_explicit_setting: false,
                    third_party_cookie_allow_mechanism: ThirdPartyCookieAllowMechanism::None,
                    is_third_party_request: false,
                },
                SettingInfo::default(),
            );
        }

        let is_third_party_request = !site_for_cookies.is_first_party(url);
        let (cookie_setting, setting_info) = self.get_content_setting(Some(url), first_party_url, ContentSettingsType::Cookies);
        let is_explicit_setting = setting_info.is_explicit();
        let block_third_party_cookies = self.should_block_third_party_cookies(overrides);
        let choice = self.decide_access(
            url,
            first_party_url,
            is_third_party_request,
            overrides,
            cookie_setting,
            is_explicit_setting,
            block_third_party_cookies,
            &setting_info,
        );
        let setting = match choice {
            AccessChoice::AllowAllCookies(mechanism) => CookieSettingWithMetadata {
                cookie_setting,
                allow_partitioned_cookies: true,
                is_explicit_setting,
                third_party_cookie_allow_mechanism: mechanism,
                is_third_party_request,
            },
            AccessChoice::AllowPartitionedCookies => CookieSettingWithMetadata {
                cookie_setting: ContentSetting::Block,
                allow_partitioned_cookies: true,
                is_explicit_setting,
                third_party_cookie_allow_mechanism: ThirdPartyCookieAllowMechanism::None,
                is_third_party_request,
            },
            AccessChoice::BlockAllCookies => CookieSettingWithMetadata {
                cookie_setting: ContentSetting::Block,
                allow_partitioned_cookies: false,
                is_explicit_setting,
                third_party_cookie_allow_mechanism: ThirdPartyCookieAllowMechanism::None,
                is_third_party_request,
            },
        };
        (setting, setting_info)
    }

    #[must_use]
    pub fn get_cookie_setting(&self, url: &Url, site_for_cookies: &SiteForCookies, first_party_url: Option<&Url>, overrides: CookieSettingOverrides) -> (ContentSetting, SettingInfo) {
        let (setting, info) = self.get_cookie_setting_internal(url, site_for_cookies, first_party_url, overrides);
        (setting.cookie_setting, info)
    }

    #[must_use]
    pub fn get_third_party_cookie_allow_mechanism(&self, url: &Url, site_for_cookies: &SiteForCookies, first_party_url: Option<&Url>, overrides: CookieSettingOverrides) -> ThirdPartyCookieAllowMechanism {
        self.get_cookie_setting_internal(url, site_for_cookies, first_party_url, overrides)
            .0
            .third_party_cookie_allow_mechanism
    }

    #[must_use]
    pub fn first_party_url(site_for_cookies: &SiteForCookies, top_frame_origin: Option<&Origin>) -> Option<Url> {
        match top_frame_origin {
            Some(origin) => origin.url(),
            None => site_for_cookies.representative_url(),
        }
    }

    #[must_use]
    pub fn get_cookie_setting_with_metadata(&self, url: &Url, site_for_cookies: &SiteForCookies, top_frame_origin: Option<&Origin>, overrides: CookieSettingOverrides) -> CookieSettingWithMetadata {
        let first_party_url = CookieSettings::first_party_url(site_for_cookies, top_frame_origin);
        self.get_cookie_setting_internal(url, site_for_cookies, first_party_url.as_ref(), overrides).0
    }

    #[must_use]
    pub fn privacy_setting(setting: &CookieSettingWithMetadata) -> PrivacySetting {
        if setting.cookie_setting.is_allowed() {
            return PrivacySetting::StateAllowed;
        }
        if setting.allow_partitioned_cookies {
            return PrivacySetting::PartitionedStateAllowedOnly;
        }
        PrivacySetting::StateDisallowed
    }

    #[must_use]
    pub fn is_privacy_mode_enabled(&self, url: &Url, site_for_cookies: &SiteForCookies, top_frame_origin: Option<&Origin>, overrides: CookieSettingOverrides) -> PrivacySetting {
        CookieSettings::privacy_setting(&self.get_cookie_setting_with_metadata(url, site_for_cookies, top_frame_origin, overrides))
    }

    #[must_use]
    pub fn is_full_cookie_access_allowed(&self, url: &Url, site_for_cookies: &SiteForCookies, top_frame_origin: Option<&Origin>, overrides: CookieSettingOverrides) -> (bool, CookieSettingWithMetadata) {
        let first_party_url = CookieSettings::first_party_url(site_for_cookies, top_frame_origin);
        let setting = self.get_cookie_setting_internal(url, site_for_cookies, first_party_url.as_ref(), overrides).0;
        (setting.cookie_setting.is_allowed(), setting)
    }

    #[must_use]
    pub fn is_any_storage_access_allowed(&self, url: &Url, site_for_cookies: &SiteForCookies, top_frame_origin: Option<&Origin>, overrides: CookieSettingOverrides) -> (bool, CookieSettingWithMetadata) {
        let (allow, setting) = self.is_full_cookie_access_allowed(url, site_for_cookies, top_frame_origin, overrides);
        (allow || setting.blocked_by_third_party_cookie_blocking(), setting)
    }

    #[must_use]
    pub fn is_cookie_session_only(&self, origin: Option<&Url>) -> bool {
        self.get_content_setting(origin, None, ContentSettingsType::Cookies).0 == ContentSetting::SessionOnly
    }

    #[must_use]
    pub fn get_setting_for_legacy_cookie_access(&self, cookie_domain: &str) -> ContentSetting {
        let url = cookie_origin_url(cookie_domain, false);
        self.get_content_setting(url.as_ref(), None, ContentSettingsType::LegacyCookieAccess).0
    }

    #[must_use]
    pub fn get_setting_for_legacy_cookie_scope(&self, cookie_domain: &str) -> ContentSetting {
        let Some(url) = cookie_origin_url(cookie_domain, false) else {
            return self.get_content_setting(None, None, ContentSettingsType::LegacyCookieScope).0;
        };
        let Some(site) = SchemefulSite::of_url(&url) else {
            return self.get_content_setting(None, None, ContentSettingsType::LegacyCookieScope).0;
        };
        let site_url = Url::parse(&format!("{}://{}/", site.scheme(), site.host())).ok();
        self.get_content_setting(site_url.as_ref(), None, ContentSettingsType::LegacyCookieScope).0
    }

    #[must_use]
    pub fn get_cookie_access_semantics_for_domain(&self, cookie_domain: &str) -> CookieAccessSemantics {
        match self.get_setting_for_legacy_cookie_access(cookie_domain) {
            ContentSetting::Allow => CookieAccessSemantics::Legacy,
            _ => CookieAccessSemantics::NonLegacy,
        }
    }

    #[must_use]
    pub fn get_cookie_scope_semantics_for_domain(&self, cookie_domain: &str) -> CookieScopeSemantics {
        match self.get_setting_for_legacy_cookie_scope(cookie_domain) {
            ContentSetting::Allow => CookieScopeSemantics::Legacy,
            _ => CookieScopeSemantics::NonLegacy,
        }
    }

    #[must_use]
    pub fn should_delete_cookie_on_exit(&self, cookie_settings: &[ContentSettingPatternSource], domain: &str, scheme: CookieSourceScheme) -> bool {
        let origin = cookie_origin_url(domain, scheme == CookieSourceScheme::Secure);
        let (setting, _) = self.get_content_setting(origin.as_ref(), None, ContentSettingsType::Cookies);
        if setting == ContentSetting::Allow {
            return false;
        }
        if scheme != CookieSourceScheme::Secure {
            return self.should_delete_cookie_on_exit(cookie_settings, domain, CookieSourceScheme::Secure);
        }
        let mut matches_session_only_rule = false;
        for entry in cookie_settings {
            if entry.source == ProviderType::WebuiAllowlistProvider && !entry.secondary_pattern.matches_all_hosts() {
                continue;
            }
            let host = if entry.primary_pattern.matches_all_hosts() {
                entry.secondary_pattern.host()
            } else {
                entry.primary_pattern.host()
            };
            if is_domain_match(domain, host) {
                match entry.setting {
                    ContentSetting::Allow => return false,
                    ContentSetting::SessionOnly => matches_session_only_rule = true,
                    ContentSetting::Block => {}
                }
            }
        }
        setting == ContentSetting::SessionOnly || matches_session_only_rule
    }

    #[must_use]
    pub fn has_session_only_origins(&self) -> bool {
        self.indices(ContentSettingsType::Cookies)
            .iter()
            .flat_map(HostIndexedContentSettings::rules)
            .any(|rule: &Rule| rule.setting == ContentSetting::SessionOnly)
    }

    #[must_use]
    pub fn create_delete_cookie_on_exit_predicate(&self) -> Option<DeleteCookieOnExitPredicate> {
        if !self.has_session_only_origins() {
            return None;
        }
        let mut entries = Vec::new();
        for index in self.indices(ContentSettingsType::Cookies) {
            for rule in index.rules() {
                entries.push(ContentSettingPatternSource {
                    primary_pattern: rule.primary_pattern.clone(),
                    secondary_pattern: rule.secondary_pattern.clone(),
                    setting: rule.setting,
                    metadata: rule.metadata,
                    source: index.source(),
                    incognito: index.off_the_record(),
                });
            }
        }
        let mut settings = CookieSettings::new();
        settings.set_content_settings(ContentSettingsType::Cookies, &entries);
        Some(DeleteCookieOnExitPredicate { settings, entries })
    }
}

fn is_cryptographic(scheme: &str) -> bool {
    matches!(scheme, "https" | "wss")
}
