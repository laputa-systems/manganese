//! The MGB1 record: scripted settings, requests and cookie domains decoded
//! into `CookieSettings` and its decisions.

use url_parser::Url;

use crate::pattern::ContentSettingsPattern;
use crate::setting::{
    ContentSetting, CookieSettingOverrides, ContentSettingPatternSource, ContentSettingsType, CookieSettingOverride,
    CookieSourceScheme, ProviderType, RuleMetaData, CONTENT_SETTINGS_TYPES,
};
use crate::settings::CookieSettings;
use crate::site::{Origin, SchemefulSite, SiteForCookies};

const SETUP: u8 = 0;
const SETTINGS: u8 = 1;
const REQUEST: u8 = 2;
const DOMAIN: u8 = 3;

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Reader { data, at: 0 }
    }

    fn u8(&mut self) -> Option<u8> {
        let value = *self.data.get(self.at)?;
        self.at += 1;
        Some(value)
    }

    fn u16(&mut self) -> Option<u16> {
        let bytes = self.data.get(self.at..self.at + 2)?;
        self.at += 2;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn i64(&mut self) -> Option<i64> {
        let bytes = self.data.get(self.at..self.at + 8)?;
        self.at += 8;
        Some(i64::from_be_bytes(bytes.try_into().ok()?))
    }

    fn short(&mut self) -> Option<String> {
        let size = usize::from(self.u16()?);
        let bytes = self.data.get(self.at..self.at + size)?;
        self.at += size;
        String::from_utf8(bytes.to_vec()).ok()
    }

    fn done(&self) -> bool {
        self.at >= self.data.len()
    }
}

pub fn hex(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push(char::from_digit(u32::from(byte >> 4), 16).expect("nibble"));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).expect("nibble"));
    }
    out
}

fn setting_name(setting: ContentSetting) -> &'static str {
    setting.name()
}

fn source_name(source: ProviderType) -> &'static str {
    source.setting_source().name()
}

struct Session {
    log: String,
    settings: CookieSettings,
    cookie_entries: Vec<ContentSettingPatternSource>,
}

impl Session {
    fn new() -> Self {
        Session { log: String::new(), settings: CookieSettings::new(), cookie_entries: Vec::new() }
    }

    fn line(&mut self, text: String) {
        self.log.push_str(&text);
        self.log.push('\n');
    }

    fn setup(
        &mut self,
        block_third_party_cookies: bool,
        secure_schemes: &[String],
        matching_schemes: &[String],
        third_party_schemes: &[String],
        secure_origins: &[(Origin, Vec<SchemefulSite>)],
    ) {
        self.line(format!(
            "> setup block_third_party_cookies={} secure_schemes={} matching_schemes={} third_party_schemes={} secure_origins={}",
            u8::from(block_third_party_cookies),
            secure_schemes.len(),
            matching_schemes.len(),
            third_party_schemes.len(),
            secure_origins.len()
        ));
        self.settings.set_block_third_party_cookies(block_third_party_cookies);
        self.settings.set_secure_origin_cookies_allowed_schemes(secure_schemes);
        self.settings.set_matching_scheme_cookies_allowed_schemes(matching_schemes);
        self.settings.set_third_party_cookies_allowed_schemes(third_party_schemes);
        self.settings.set_secure_origin_cookies_allowed_origins(secure_origins);
    }

    fn apply_settings(&mut self, content_type: ContentSettingsType, entries: &[ContentSettingPatternSource]) {
        self.line(format!("> settings type={} count={}", type_name(content_type), entries.len()));
        for (index, entry) in entries.iter().enumerate() {
            self.line(format!(
                "rule {index} primary={} secondary={} setting={} source={} otr={} expiration={} lifetime={}",
                hex(entry.primary_pattern.as_spec().as_bytes()),
                hex(entry.secondary_pattern.as_spec().as_bytes()),
                setting_name(entry.setting),
                source_name(entry.source),
                u8::from(entry.incognito),
                u8::from(entry.metadata.expires_at_micros.is_some()),
                entry.metadata.lifetime_micros
            ));
        }
        self.settings.set_content_settings(content_type, entries);
        if content_type == ContentSettingsType::Cookies {
            self.cookie_entries = entries.to_vec();
        }
    }

    fn request(&mut self, url: &Url, site_for_cookies: &SiteForCookies, top: Option<&Origin>, cookie_scheme: CookieSourceScheme, overrides: CookieSettingOverrides, url_text: &str, site_text: &str, top_text: &str) {
        self.line(format!(
            "> request url={} sfc={} top={} cookie_scheme={} overrides={}",
            hex(url_text.as_bytes()),
            hex(site_text.as_bytes()),
            hex(top_text.as_bytes()),
            scheme_name(cookie_scheme),
            u8::from(overrides_has(overrides, CookieSettingOverride::TopLevelStorageAccessGrantEligible))
                | u8::from(overrides_has(overrides, CookieSettingOverride::StorageAccessGrantEligible)) << 1
                | u8::from(overrides_has(overrides, CookieSettingOverride::ForceDisableThirdPartyCookies)) << 2
                | u8::from(overrides_has(overrides, CookieSettingOverride::StorageAccessGrantEligibleViaHeader)) << 3
                | u8::from(overrides_has(overrides, CookieSettingOverride::AllowSameSiteNoneCookiesInSandbox)) << 4
                | u8::from(overrides_has(overrides, CookieSettingOverride::ForceEnableThirdPartyCookies)) << 5
        ));
        let first_party_url = CookieSettings::first_party_url(site_for_cookies, top);
        let (setting, info) = self
            .settings
            .get_cookie_setting(url, site_for_cookies, first_party_url.as_ref(), overrides);
        let mechanism = self
            .settings
            .get_third_party_cookie_allow_mechanism(url, site_for_cookies, first_party_url.as_ref(), overrides);
        self.line(format!("setting={}", setting_name(setting)));
        self.line(format!("mechanism={}", mechanism.name()));
        self.line(format!(
            "primary={} secondary={} source={}",
            hex(info.primary_pattern.as_spec().as_bytes()),
            hex(info.secondary_pattern.as_spec().as_bytes()),
            info.source.unwrap_or(crate::setting::SettingSource::None).name()
        ));
        self.line(format!(
            "privacy={}",
            self.settings.is_privacy_mode_enabled(url, site_for_cookies, top, overrides).name()
        ));
        let (full, metadata) = self
            .settings
            .is_full_cookie_access_allowed(url, site_for_cookies, top, overrides);
        self.line(format!(
            "metadata explicit={} third_party={} partitioned={} blocked_by_3pc={}",
            u8::from(metadata.is_explicit_setting),
            u8::from(metadata.is_third_party_request),
            u8::from(metadata.allow_partitioned_cookies),
            u8::from(metadata.blocked_by_third_party_cookie_blocking())
        ));
        self.line(format!("full_access={}", u8::from(full)));
        let (storage, _) = self
            .settings
            .is_any_storage_access_allowed(url, site_for_cookies, top, overrides);
        self.line(format!("storage_access={}", u8::from(storage)));
        self.line(format!(
            "session_only={}",
            u8::from(self.settings.is_cookie_session_only(Some(url)))
        ));
        match top {
            Some(top) => self.line(format!(
                "ignore_samesite={}",
                u8::from(self.settings.should_ignore_same_site_restrictions(url, site_for_cookies, top))
            )),
            None => self.line("ignore_samesite=-".to_owned()),
        }
        let predicate = self.settings.create_delete_cookie_on_exit_predicate();
        let domain = url.host_str().unwrap_or("");
        self.line(format!("delete_predicate={}", u8::from(predicate.is_some())));
        self.line(format!(
            "delete={}",
            predicate.as_ref().map_or_else(|| "-".to_owned(), |predicate| u8::from(predicate.run(domain, cookie_scheme)).to_string())
        ));
    }

    fn domain(&mut self, domain: &str, cookie_scheme: CookieSourceScheme) {
        self.line(format!("> domain value={} cookie_scheme={}", hex(domain.as_bytes()), scheme_name(cookie_scheme)));
        let legacy_access = self.settings.get_setting_for_legacy_cookie_access(domain);
        let legacy_scope = self.settings.get_setting_for_legacy_cookie_scope(domain);
        self.line(format!("legacy_access_setting={}", setting_name(legacy_access)));
        self.line(format!("legacy_scope_setting={}", setting_name(legacy_scope)));
        let access = if legacy_access == ContentSetting::SessionOnly {
            "-".to_owned()
        } else {
            self.settings.get_cookie_access_semantics_for_domain(domain).name().to_owned()
        };
        let scope = if legacy_scope == ContentSetting::SessionOnly {
            "-".to_owned()
        } else {
            self.settings.get_cookie_scope_semantics_for_domain(domain).name().to_owned()
        };
        self.line(format!("access_semantics={access}"));
        self.line(format!("scope_semantics={scope}"));
        let origin = crate::site::cookie_origin_url(domain, cookie_scheme == CookieSourceScheme::Secure);
        self.line(format!(
            "session_only={}",
            u8::from(self.settings.is_cookie_session_only(origin.as_ref()))
        ));
        let entries = self.cookie_entries.clone();
        self.line(format!(
            "delete={}",
            u8::from(self.settings.should_delete_cookie_on_exit(&entries, domain, cookie_scheme))
        ));
        let predicate = self.settings.create_delete_cookie_on_exit_predicate();
        self.line(format!("predicate={}", u8::from(predicate.is_some())));
        self.line(format!(
            "predicate_delete={}",
            predicate.as_ref().map_or_else(|| "-".to_owned(), |predicate| u8::from(predicate.run(domain, cookie_scheme)).to_string())
        ));
    }

}

fn overrides_has(overrides: CookieSettingOverrides, item: CookieSettingOverride) -> bool {
    overrides.has(item)
}

fn scheme_name(scheme: CookieSourceScheme) -> &'static str {
    match scheme {
        CookieSourceScheme::Unset => "unset",
        CookieSourceScheme::NonSecure => "nonsecure",
        CookieSourceScheme::Secure => "secure",
    }
}

fn type_name(content_type: ContentSettingsType) -> &'static str {
    match content_type {
        ContentSettingsType::Cookies => "cookies",
        ContentSettingsType::LegacyCookieAccess => "legacy_cookie_access",
        ContentSettingsType::StorageAccess => "storage_access",
        ContentSettingsType::TopLevelStorageAccess => "top_level_storage_access",
        ContentSettingsType::FederatedIdentitySharing => "federated_identity_sharing",
        ContentSettingsType::LegacyCookieScope => "legacy_cookie_scope",
    }
}

fn setting_from_index(index: u8) -> Option<ContentSetting> {
    match index {
        1 => Some(ContentSetting::Allow),
        2 => Some(ContentSetting::Block),
        4 => Some(ContentSetting::SessionOnly),
        _ => None,
    }
}

fn scheme_from_index(index: u8) -> Option<CookieSourceScheme> {
    match index {
        0 => Some(CookieSourceScheme::Unset),
        1 => Some(CookieSourceScheme::NonSecure),
        2 => Some(CookieSourceScheme::Secure),
        _ => None,
    }
}

fn parse_url(text: &str) -> Option<Url> {
    Url::parse(text).ok()
}

fn decode_settings(reader: &mut Reader, content_type: ContentSettingsType) -> Option<Vec<ContentSettingPatternSource>> {
    let count = reader.u16()?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let primary = ContentSettingsPattern::from_string(&reader.short()?);
        let secondary = ContentSettingsPattern::from_string(&reader.short()?);
        let setting = setting_from_index(reader.u8()?)?;
        let source = ProviderType::from_index(reader.u8()?)?;
        let incognito = match reader.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let metadata = match reader.u8()? {
            0 => RuleMetaData::default(),
            1 => {
                let expiration = reader.i64()?;
                let lifetime = reader.i64()?;
                if lifetime <= 0 {
                    return None;
                }
                RuleMetaData { expires_at_micros: Some(expiration), lifetime_micros: lifetime }
            }
            _ => return None,
        };
        if matches!(content_type, ContentSettingsType::LegacyCookieAccess | ContentSettingsType::LegacyCookieScope)
            && setting == ContentSetting::SessionOnly
        {
            return None;
        }
        entries.push(ContentSettingPatternSource { primary_pattern: primary, secondary_pattern: secondary, setting, metadata, source, incognito });
    }
    Some(entries)
}

pub fn run(record: &[u8]) -> String {
    let mut reader = Reader::new(record);
    match reader.u8() {
        Some(1) => {}
        _ => return "invalid record\n".to_owned(),
    }
    let mut session = Session::new();
    while !reader.done() {
        let Some(op) = reader.u8() else { return "invalid record\n".to_owned() };
        let decoded = match op {
            SETUP => decode_setup(&mut reader).map(|(block, secure, matching, third_party, origins)| {
                session.setup(block, &secure, &matching, &third_party, &origins);
            }),
            SETTINGS => (|| {
                let index = reader.u8()?;
                let content_type = *CONTENT_SETTINGS_TYPES.get(usize::from(index))?;
                let entries = decode_settings(&mut reader, content_type)?;
                session.apply_settings(content_type, &entries);
                Some(())
            })(),
            REQUEST => (|| {
                let url_text = reader.short()?;
                let url = parse_url(&url_text)?;
                let site_for_cookies_text = reader.short()?;
                let site_for_cookies = if site_for_cookies_text.is_empty() {
                    SiteForCookies::default()
                } else {
                    SiteForCookies::from_url(&parse_url(&site_for_cookies_text)?)
                };
                let top_text = reader.short()?;
                let top = if top_text.is_empty() { None } else { Some(Origin::of(&parse_url(&top_text)?)) };
                let cookie_scheme = scheme_from_index(reader.u8()?)?;
                let overrides = CookieSettingOverrides::from_mask(reader.u8()?);
                session.request(&url, &site_for_cookies, top.as_ref(), cookie_scheme, overrides, &url_text, &site_for_cookies_text, &top_text);
                Some(())
            })(),
            DOMAIN => (|| {
                let domain = reader.short()?;
                let cookie_scheme = scheme_from_index(reader.u8()?)?;
                session.domain(&domain, cookie_scheme);
                Some(())
            })(),
            _ => None,
        };
        if decoded.is_none() {
            return "invalid record\n".to_owned();
        }
    }
    session.log
}

fn decode_setup(reader: &mut Reader) -> Option<(bool, Vec<String>, Vec<String>, Vec<String>, Vec<(Origin, Vec<SchemefulSite>)>)> {
    let block = match reader.u8()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let read_schemes = |reader: &mut Reader| -> Option<Vec<String>> {
        let count = reader.u16()?;
        let mut schemes = Vec::new();
        for _ in 0..count {
            schemes.push(reader.short()?);
        }
        Some(schemes)
    };
    let secure = read_schemes(reader)?;
    let matching = read_schemes(reader)?;
    let third_party = read_schemes(reader)?;
    let count = reader.u16()?;
    let mut origins = Vec::new();
    for _ in 0..count {
        let origin = Origin::of(&parse_url(&reader.short()?)?);
        let sites_count = reader.u16()?;
        let mut sites = Vec::new();
        for _ in 0..sites_count {
            let site = parse_url(&reader.short()?)?;
            if let Some(site) = SchemefulSite::of_url(&site) {
                sites.push(site);
            }
        }
        origins.push((origin, sites));
    }
    Some((block, secure, matching, third_party, origins))
}
