//! Content setting values, provider identities, scripted rules and the cookie
//! access metadata Chromium reports alongside a decision.

use crate::pattern::ContentSettingsPattern;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentSetting {
    Allow,
    Block,
    SessionOnly,
}

impl ContentSetting {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ContentSetting::Allow => "allow",
            ContentSetting::Block => "block",
            ContentSetting::SessionOnly => "session_only",
        }
    }

    #[must_use]
    pub fn is_allowed(self) -> bool {
        matches!(self, ContentSetting::Allow | ContentSetting::SessionOnly)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContentSettingsType {
    Cookies,
    LegacyCookieAccess,
    StorageAccess,
    TopLevelStorageAccess,
    FederatedIdentitySharing,
    LegacyCookieScope,
}

pub const CONTENT_SETTINGS_TYPES: [ContentSettingsType; 6] = [
    ContentSettingsType::Cookies,
    ContentSettingsType::LegacyCookieAccess,
    ContentSettingsType::StorageAccess,
    ContentSettingsType::TopLevelStorageAccess,
    ContentSettingsType::FederatedIdentitySharing,
    ContentSettingsType::LegacyCookieScope,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProviderType {
    WebuiAllowlistProvider,
    ComponentExtensionProvider,
    PolicyProvider,
    SupervisedProvider,
    CustomExtensionProvider,
    InstalledWebappProvider,
    NotificationAndroidProvider,
    OneTimePermissionProvider,
    PrefProvider,
    JavascriptOptimizerAndroidProvider,
    ExtensionInstallTimePermissionProvider,
    ProviderForTests,
    OtherProviderForTests,
    DefaultProvider,
    #[default]
    None,
}

impl ProviderType {
    #[must_use]
    pub fn from_index(index: u8) -> Option<Self> {
        Some(match index {
            0 => ProviderType::WebuiAllowlistProvider,
            1 => ProviderType::ComponentExtensionProvider,
            2 => ProviderType::PolicyProvider,
            3 => ProviderType::SupervisedProvider,
            4 => ProviderType::CustomExtensionProvider,
            5 => ProviderType::InstalledWebappProvider,
            6 => ProviderType::NotificationAndroidProvider,
            7 => ProviderType::OneTimePermissionProvider,
            8 => ProviderType::PrefProvider,
            9 => ProviderType::JavascriptOptimizerAndroidProvider,
            10 => ProviderType::ExtensionInstallTimePermissionProvider,
            11 => ProviderType::ProviderForTests,
            12 => ProviderType::OtherProviderForTests,
            13 => ProviderType::DefaultProvider,
            14 => ProviderType::None,
            _ => return None,
        })
    }

    #[must_use]
    pub fn setting_source(self) -> SettingSource {
        match self {
            ProviderType::WebuiAllowlistProvider | ProviderType::ComponentExtensionProvider => SettingSource::AllowList,
            ProviderType::PolicyProvider => SettingSource::Policy,
            ProviderType::SupervisedProvider => SettingSource::Supervised,
            ProviderType::CustomExtensionProvider | ProviderType::ExtensionInstallTimePermissionProvider => SettingSource::Extension,
            ProviderType::InstalledWebappProvider => SettingSource::InstalledWebApp,
            ProviderType::JavascriptOptimizerAndroidProvider => SettingSource::OsJavascriptOptimizer,
            ProviderType::NotificationAndroidProvider
            | ProviderType::OneTimePermissionProvider
            | ProviderType::PrefProvider
            | ProviderType::DefaultProvider => SettingSource::User,
            ProviderType::ProviderForTests | ProviderType::OtherProviderForTests => SettingSource::Test,
            ProviderType::None => SettingSource::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingSource {
    None,
    Policy,
    Extension,
    User,
    AllowList,
    Supervised,
    InstalledWebApp,
    OsJavascriptOptimizer,
    Test,
}

impl SettingSource {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SettingSource::None => "none",
            SettingSource::Policy => "policy",
            SettingSource::Extension => "extension",
            SettingSource::User => "user",
            SettingSource::AllowList => "allow_list",
            SettingSource::Supervised => "supervised",
            SettingSource::InstalledWebApp => "installed_web_app",
            SettingSource::OsJavascriptOptimizer => "os_javascript_optimizer",
            SettingSource::Test => "test",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuleMetaData {
    pub expires_at_micros: Option<i64>,
    pub lifetime_micros: i64,
}

impl RuleMetaData {
    #[must_use]
    pub fn is_expired(self) -> bool {
        self.expires_at_micros.is_some_and(|expiration| expiration <= 0)
    }
}

#[derive(Clone, Debug)]
pub struct ContentSettingPatternSource {
    pub primary_pattern: ContentSettingsPattern,
    pub secondary_pattern: ContentSettingsPattern,
    pub setting: ContentSetting,
    pub metadata: RuleMetaData,
    pub source: ProviderType,
    pub incognito: bool,
}

pub type ContentSettingsForOneType = Vec<ContentSettingPatternSource>;

#[derive(Clone, Debug, Default)]
pub struct SettingInfo {
    pub source: Option<SettingSource>,
    pub primary_pattern: ContentSettingsPattern,
    pub secondary_pattern: ContentSettingsPattern,
}

impl SettingInfo {
    #[must_use]
    pub fn is_explicit(&self) -> bool {
        !self.primary_pattern.matches_all_hosts() || !self.secondary_pattern.matches_all_hosts()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThirdPartyCookieAllowMechanism {
    None,
    AllowByExplicitSetting,
    AllowByGlobalSetting,
    AllowByStorageAccess,
    AllowByTopLevelStorageAccess,
    AllowByEnterprisePolicyCookieAllowedForUrls,
    AllowByScheme,
    AllowBySandboxValue,
}

impl ThirdPartyCookieAllowMechanism {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ThirdPartyCookieAllowMechanism::None => "none",
            ThirdPartyCookieAllowMechanism::AllowByExplicitSetting => "explicit_setting",
            ThirdPartyCookieAllowMechanism::AllowByGlobalSetting => "global_setting",
            ThirdPartyCookieAllowMechanism::AllowByStorageAccess => "storage_access",
            ThirdPartyCookieAllowMechanism::AllowByTopLevelStorageAccess => "top_level_storage_access",
            ThirdPartyCookieAllowMechanism::AllowByEnterprisePolicyCookieAllowedForUrls => "enterprise_policy",
            ThirdPartyCookieAllowMechanism::AllowByScheme => "scheme",
            ThirdPartyCookieAllowMechanism::AllowBySandboxValue => "sandbox_value",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CookieSettingWithMetadata {
    pub cookie_setting: ContentSetting,
    pub allow_partitioned_cookies: bool,
    pub is_explicit_setting: bool,
    pub third_party_cookie_allow_mechanism: ThirdPartyCookieAllowMechanism,
    pub is_third_party_request: bool,
}

impl CookieSettingWithMetadata {
    #[must_use]
    pub fn blocked_by_third_party_cookie_blocking(&self) -> bool {
        !self.cookie_setting.is_allowed() && self.allow_partitioned_cookies
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PrivacySetting {
    StateAllowed,
    PartitionedStateAllowedOnly,
    StateDisallowed,
}

impl PrivacySetting {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PrivacySetting::StateAllowed => "state_allowed",
            PrivacySetting::PartitionedStateAllowedOnly => "partitioned_state_allowed_only",
            PrivacySetting::StateDisallowed => "state_disallowed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieSettingOverride {
    TopLevelStorageAccessGrantEligible,
    StorageAccessGrantEligible,
    ForceDisableThirdPartyCookies,
    StorageAccessGrantEligibleViaHeader,
    AllowSameSiteNoneCookiesInSandbox,
    ForceEnableThirdPartyCookies,
}

impl CookieSettingOverride {
    #[must_use]
    pub fn bit(self) -> u8 {
        match self {
            CookieSettingOverride::TopLevelStorageAccessGrantEligible => 1 << 0,
            CookieSettingOverride::StorageAccessGrantEligible => 1 << 1,
            CookieSettingOverride::ForceDisableThirdPartyCookies => 1 << 2,
            CookieSettingOverride::StorageAccessGrantEligibleViaHeader => 1 << 3,
            CookieSettingOverride::AllowSameSiteNoneCookiesInSandbox => 1 << 4,
            CookieSettingOverride::ForceEnableThirdPartyCookies => 1 << 5,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CookieSettingOverrides(u8);

impl CookieSettingOverrides {
    #[must_use]
    pub fn from_mask(mask: u8) -> Self {
        CookieSettingOverrides(mask & 0b11_1111)
    }

    #[must_use]
    pub fn has(self, item: CookieSettingOverride) -> bool {
        self.0 & item.bit() != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieSourceScheme {
    Unset,
    NonSecure,
    Secure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieAccessSemantics {
    Legacy,
    NonLegacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieScopeSemantics {
    Legacy,
    NonLegacy,
}

impl CookieAccessSemantics {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            CookieAccessSemantics::Legacy => "legacy",
            CookieAccessSemantics::NonLegacy => "nonlegacy",
        }
    }
}

impl CookieScopeSemantics {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            CookieScopeSemantics::Legacy => "legacy",
            CookieScopeSemantics::NonLegacy => "nonlegacy",
        }
    }
}
