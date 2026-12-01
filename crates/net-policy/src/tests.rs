use url_parser::Url;

use crate::index::HostIndexedContentSettings;
use crate::pattern::ContentSettingsPattern;
use crate::setting::{
    ContentSetting, CookieSettingOverrides, ContentSettingPatternSource, ContentSettingsType, CookieAccessSemantics,
    CookieScopeSemantics, CookieSettingOverride, CookieSettingWithMetadata, CookieSourceScheme, PrivacySetting, ProviderType,
    RuleMetaData,
};
use crate::settings::CookieSettings;
use crate::site::{Origin, SchemefulSite, SiteForCookies, is_domain_match};

fn parse(spec: &str) -> Url {
    Url::parse(spec).unwrap()
}

fn rule(primary: &str, secondary: &str, setting: ContentSetting) -> ContentSettingPatternSource {
    ContentSettingPatternSource {
        primary_pattern: ContentSettingsPattern::from_string(primary),
        secondary_pattern: ContentSettingsPattern::from_string(secondary),
        setting,
        metadata: RuleMetaData::default(),
        source: ProviderType::PrefProvider,
        incognito: false,
    }
}

fn sourced(mut entry: ContentSettingPatternSource, source: ProviderType) -> ContentSettingPatternSource {
    entry.source = source;
    entry
}

fn cookie_settings(rules: &[ContentSettingPatternSource]) -> CookieSettings {
    let mut settings = CookieSettings::new();
    settings.set_content_settings(ContentSettingsType::Cookies, rules);
    settings
}

fn setting_for(settings: &CookieSettings, request: &str, site: Option<&str>, top: Option<&str>) -> ContentSetting {
    let url = parse(request);
    let site_for_cookies = site.map_or_else(SiteForCookies::default, |site| SiteForCookies::from_url(&url_of(site)));
    let origin = top.map(|top| Origin::of(&url_of(top)));
    let first_party = CookieSettings::first_party_url(&site_for_cookies, origin.as_ref());
    settings.get_cookie_setting(&url, &site_for_cookies, first_party.as_ref(), CookieSettingOverrides::default()).0
}

fn url_of(spec: &str) -> Url {
    Url::parse(spec).unwrap()
}

#[test]
fn the_wildcard_pattern_ignores_the_unused_file_path_flag() {
    assert_eq!(ContentSettingsPattern::from_string("*"), ContentSettingsPattern::wildcard());
    assert_eq!(ContentSettingsPattern::from_string("*").to_spec(), "*");
}

#[test]
fn a_scheme_specific_pattern_precedes_a_host_only_pattern() {
    let specific = ContentSettingsPattern::from_string("https://foo.com");
    let host_only = ContentSettingsPattern::from_string("foo.com");
    assert_eq!(specific.compare(&host_only), crate::pattern::Relation::Predecessor);
    assert!(specific.matches_url(&parse("https://foo.com/x")));
    assert!(!specific.matches_url(&parse("http://foo.com/x")));
    assert!(host_only.matches_url(&parse("http://foo.com/x")));
}

#[test]
fn a_domain_wildcard_matches_subdomains_but_not_a_sibling() {
    let pattern = ContentSettingsPattern::from_string("[*.]example.com");
    assert!(pattern.matches_url(&parse("https://example.com/")));
    assert!(pattern.matches_url(&parse("https://www.corp.example.com/")));
    assert!(!pattern.matches_url(&parse("https://not-example.com/")));
}

#[test]
fn a_port_pattern_matches_the_default_port_only_when_written() {
    assert!(ContentSettingsPattern::from_string("https://foo.com:443").matches_url(&parse("https://foo.com/")));
    assert!(!ContentSettingsPattern::from_string("https://foo.com:8443").matches_url(&parse("https://foo.com/")));
    assert!(ContentSettingsPattern::from_string("foo.com").matches_url(&parse("http://foo.com:8080/")));
}

#[test]
fn malformed_patterns_match_nothing() {
    for spec in ["", "http://", "*foo.com", "http://*foo.com", "ftp://foo.com", "foo.com:abc", "[*.]1.2.3.4"] {
        let pattern = ContentSettingsPattern::from_string(spec);
        assert!(!pattern.is_valid(), "{spec} should be invalid");
        assert!(!pattern.matches_url(&parse("http://foo.com/")), "{spec} should match nothing");
        assert_eq!(pattern.to_spec(), "");
    }
}

#[test]
fn cookies_are_allowed_by_default() {
    assert_eq!(setting_for(&cookie_settings(&[]), "http://foo.com", Some("http://foo.com"), Some("http://foo.com")), ContentSetting::Allow);
    assert_eq!(setting_for(&cookie_settings(&[]), "http://foo.com", Some("http://other.com"), Some("http://other.com")), ContentSetting::Allow);
}

#[test]
fn a_rule_needs_both_patterns_to_match() {
    let settings = cookie_settings(&[rule("http://foo.com", "http://other.com", ContentSetting::Block)]);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://foo.com"), Some("http://foo.com")), ContentSetting::Allow);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://other.com"), Some("http://other.com")), ContentSetting::Block);
}

#[test]
fn the_first_matching_provider_wins() {
    let settings = cookie_settings(&[
        sourced(rule("http://foo.com", "*", ContentSetting::Block), ProviderType::PolicyProvider),
        sourced(rule("http://foo.com", "*", ContentSetting::Allow), ProviderType::PrefProvider),
    ]);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://foo.com"), Some("http://foo.com")), ContentSetting::Block);
}

#[test]
fn a_more_specific_pattern_precedes_a_global_one_inside_a_provider() {
    let settings = cookie_settings(&[rule("*", "*", ContentSetting::Block), rule("http://foo.com", "*", ContentSetting::SessionOnly)]);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://foo.com"), Some("http://foo.com")), ContentSetting::SessionOnly);
    assert_eq!(setting_for(&settings, "http://other.com", Some("http://other.com"), Some("http://other.com")), ContentSetting::Block);
}

#[test]
fn third_party_blocking_uses_the_site_for_cookies() {
    let mut settings = cookie_settings(&[]);
    settings.set_block_third_party_cookies(true);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://foo.com"), Some("http://foo.com")), ContentSetting::Allow);
    assert_eq!(setting_for(&settings, "http://foo.com", Some("http://other.com"), Some("http://other.com")), ContentSetting::Block);
    assert_eq!(setting_for(&settings, "http://foo.com", None, Some("http://foo.com")), ContentSetting::Block);
}

#[test]
fn an_explicit_allow_rule_exempts_a_third_party_request() {
    let mut settings = cookie_settings(&[rule("http://foo.com", "http://other.com", ContentSetting::Allow)]);
    settings.set_block_third_party_cookies(true);
    assert_eq!(setting_for(&settings, "http://foo.com", None, Some("http://other.com")), ContentSetting::Allow);
    assert_eq!(setting_for(&settings, "http://foo.com", None, Some("http://third.com")), ContentSetting::Block);
}

#[test]
fn a_global_block_ignores_the_third_party_override() {
    let mut settings = cookie_settings(&[rule("*", "*", ContentSetting::Block)]);
    settings.set_block_third_party_cookies(true);
    let overrides = CookieSettingOverrides::from_mask(CookieSettingOverride::ForceEnableThirdPartyCookies.bit());
    let url = url_of("http://foo.com");
    let site = SiteForCookies::default();
    let first_party = Some(url_of("http://other.com"));
    assert_eq!(settings.get_cookie_setting(&url, &site, first_party.as_ref(), overrides).0, ContentSetting::Block);
}

#[test]
fn the_force_disable_override_beats_the_force_enable_one() {
    let settings = cookie_settings(&[]);
    let overrides = CookieSettingOverrides::from_mask(
        CookieSettingOverride::ForceDisableThirdPartyCookies.bit() | CookieSettingOverride::ForceEnableThirdPartyCookies.bit(),
    );
    assert!(settings.should_block_third_party_cookies(overrides));
    assert!(!settings.should_block_third_party_cookies(CookieSettingOverrides::from_mask(
        CookieSettingOverride::ForceEnableThirdPartyCookies.bit()
    )));
}

#[test]
fn the_secure_origin_scheme_allowlist_requires_a_cryptographic_url() {
    let mut settings = cookie_settings(&[]);
    settings.set_secure_origin_cookies_allowed_schemes(&["chrome".to_owned()]);
    settings.set_block_third_party_cookies(true);
    assert!(settings.should_always_allow_cookies(&parse("https://foo.com"), Some(&parse("chrome://foo"))));
    assert!(!settings.should_always_allow_cookies(&parse("http://foo.com"), Some(&parse("chrome://foo"))));

    let overrides = CookieSettingOverrides::default();
    let sfc = SiteForCookies::default();
    let top = Origin::of(&parse("chrome://foo"));
    let first_party = CookieSettings::first_party_url(&sfc, Some(&top));
    assert_eq!(first_party, None);
    assert_eq!(
        settings.get_cookie_setting(&parse("https://foo.com"), &sfc, first_party.as_ref(), overrides).0,
        ContentSetting::Block
    );
}

#[test]
fn a_secure_origin_exception_is_schemeful_site_level() {
    let mut settings = cookie_settings(&[]);
    let origin = Origin::of(&parse("https://foo.com"));
    settings.set_secure_origin_cookies_allowed_origins(&[(
        origin.clone(),
        vec![SchemefulSite::of_url(&parse("https://bar.com")).unwrap()],
    )]);
    assert!(settings.has_secure_origin_exception(&origin, &parse("https://www.bar.com")));
    assert!(!settings.has_secure_origin_exception(&origin, &parse("https://baz.com")));
    assert!(!settings.has_secure_origin_exception(&origin, &parse("http://bar.com")));
}

#[test]
fn a_policy_allow_rule_reports_the_enterprise_mechanism() {
    let settings = cookie_settings(&[sourced(rule("http://foo.com", "http://other.com", ContentSetting::Allow), ProviderType::PolicyProvider)]);
    let mut settings = settings;
    settings.set_block_third_party_cookies(true);
    let url = parse("http://foo.com");
    let sfc = SiteForCookies::default();
    let first_party = CookieSettings::first_party_url(&sfc, Some(&Origin::of(&parse("http://other.com"))));
    let (setting, info) = settings.get_cookie_setting(&url, &sfc, first_party.as_ref(), CookieSettingOverrides::default());
    assert_eq!(setting, ContentSetting::Allow);
    assert_eq!(info.source, Some(crate::setting::SettingSource::Policy));
    assert_eq!(
        settings.get_third_party_cookie_allow_mechanism(&url, &sfc, first_party.as_ref(), CookieSettingOverrides::default()),
        crate::setting::ThirdPartyCookieAllowMechanism::AllowByEnterprisePolicyCookieAllowedForUrls
    );
}

#[test]
fn a_blocked_third_party_cookie_still_allows_partitioned_state() {
    let mut settings = cookie_settings(&[]);
    settings.set_block_third_party_cookies(true);
    let url = parse("http://foo.com");
    let sfc = SiteForCookies::default();
    let top = Origin::of(&parse("http://other.com"));
    let (full, metadata): (bool, CookieSettingWithMetadata) =
        settings.is_full_cookie_access_allowed(&url, &sfc, Some(&top), CookieSettingOverrides::default());
    assert!(!full);
    assert!(metadata.blocked_by_third_party_cookie_blocking());
    assert_eq!(
        settings.is_privacy_mode_enabled(&url, &sfc, Some(&top), CookieSettingOverrides::default()),
        PrivacySetting::PartitionedStateAllowedOnly
    );
    assert!(settings.is_any_storage_access_allowed(&url, &sfc, Some(&top), CookieSettingOverrides::default()).0);
}

#[test]
fn a_site_setting_block_denies_partitioned_state() {
    let mut settings = cookie_settings(&[rule("http://foo.com", "*", ContentSetting::Block)]);
    settings.set_block_third_party_cookies(true);
    let url = parse("http://foo.com");
    let sfc = SiteForCookies::default();
    let top = Origin::of(&parse("http://other.com"));
    let (full, metadata) = settings.is_full_cookie_access_allowed(&url, &sfc, Some(&top), CookieSettingOverrides::default());
    assert!(!full);
    assert!(!metadata.allow_partitioned_cookies);
    assert_eq!(
        settings.is_privacy_mode_enabled(&url, &sfc, Some(&top), CookieSettingOverrides::default()),
        PrivacySetting::StateDisallowed
    );
    assert!(!settings.is_any_storage_access_allowed(&url, &sfc, Some(&top), CookieSettingOverrides::default()).0);
}

#[test]
fn a_storage_access_grant_needs_the_opt_in_override() {
    let mut settings = cookie_settings(&[rule("*", "*", ContentSetting::Allow)]);
    settings.set_block_third_party_cookies(true);
    settings.set_content_settings(
        ContentSettingsType::StorageAccess,
        &[rule("http://foo.com", "http://other.com", ContentSetting::Allow)],
    );
    let url = parse("http://foo.com");
    let sfc = SiteForCookies::default();
    let first_party = Some(url_of("http://other.com"));
    assert_eq!(
        settings.get_cookie_setting(&url, &sfc, first_party.as_ref(), CookieSettingOverrides::default()).0,
        ContentSetting::Block
    );
    let opt_in = CookieSettingOverrides::from_mask(CookieSettingOverride::StorageAccessGrantEligible.bit());
    assert_eq!(
        settings.get_cookie_setting(&url, &sfc, first_party.as_ref(), opt_in).0,
        ContentSetting::Allow
    );
}

#[test]
fn an_expired_storage_access_grant_does_not_apply() {
    let mut settings = cookie_settings(&[rule("*", "*", ContentSetting::Allow)]);
    settings.set_block_third_party_cookies(true);
    let expired = ContentSettingPatternSource {
        metadata: RuleMetaData { expires_at_micros: Some(0), lifetime_micros: 1 },
        ..rule("http://foo.com", "http://other.com", ContentSetting::Allow)
    };
    settings.set_content_settings(ContentSettingsType::StorageAccess, &[expired]);
    let opt_in = CookieSettingOverrides::from_mask(CookieSettingOverride::StorageAccessGrantEligible.bit());
    assert_eq!(
        settings.get_cookie_setting(&parse("http://foo.com"), &SiteForCookies::default(), Some(&parse("http://other.com")), opt_in).0,
        ContentSetting::Block
    );
}

#[test]
fn the_sandbox_override_only_covers_same_site_requests() {
    let mut settings = cookie_settings(&[]);
    settings.set_block_third_party_cookies(true);
    let overrides = CookieSettingOverrides::from_mask(CookieSettingOverride::AllowSameSiteNoneCookiesInSandbox.bit());
    let sfc = SiteForCookies::default();
    let same = Some(url_of("https://www.foo.com"));
    assert_eq!(
        settings.get_cookie_setting(&parse("https://foo.com"), &sfc, same.as_ref(), overrides).0,
        ContentSetting::Allow
    );
    let cross = Some(url_of("https://other.com"));
    assert_eq!(
        settings.get_cookie_setting(&parse("https://foo.com"), &sfc, cross.as_ref(), overrides).0,
        ContentSetting::Block
    );
}

#[test]
fn legacy_access_and_scope_default_to_nonlegacy() {
    let settings = cookie_settings(&[]);
    assert_eq!(settings.get_cookie_access_semantics_for_domain("foo.com"), CookieAccessSemantics::NonLegacy);
    assert_eq!(settings.get_cookie_scope_semantics_for_domain("foo.com"), CookieScopeSemantics::NonLegacy);
}

#[test]
fn a_legacy_access_rule_matches_the_exact_domain_only() {
    let mut settings = cookie_settings(&[]);
    settings.set_content_settings(
        ContentSettingsType::LegacyCookieAccess,
        &[rule("example.com", "*", ContentSetting::Allow)],
    );
    assert_eq!(settings.get_cookie_access_semantics_for_domain("example.com"), CookieAccessSemantics::Legacy);
    assert_eq!(settings.get_cookie_access_semantics_for_domain(".example.com"), CookieAccessSemantics::Legacy);
    assert_eq!(settings.get_cookie_access_semantics_for_domain("www.example.com"), CookieAccessSemantics::NonLegacy);
}

#[test]
fn a_domain_wildcard_legacy_rule_covers_subdomains() {
    let mut settings = cookie_settings(&[]);
    settings.set_content_settings(
        ContentSettingsType::LegacyCookieScope,
        &[rule("[*.]example.com", "*", ContentSetting::Allow)],
    );
    assert_eq!(settings.get_cookie_scope_semantics_for_domain("www.example.com"), CookieScopeSemantics::Legacy);
    assert_eq!(settings.get_cookie_scope_semantics_for_domain("other.com"), CookieScopeSemantics::NonLegacy);
}

#[test]
fn delete_on_exit_needs_a_session_only_rule() {
    let settings = cookie_settings(&[rule("*", "*", ContentSetting::Allow)]);
    assert!(settings.create_delete_cookie_on_exit_predicate().is_none());
    let settings = cookie_settings(&[rule("*", "*", ContentSetting::SessionOnly)]);
    let predicate = settings.create_delete_cookie_on_exit_predicate().expect("a session-only rule");
    assert!(predicate.run("foo.com", CookieSourceScheme::NonSecure));
}

#[test]
fn delete_on_exit_follows_an_allow_rule_after_a_session_only_one() {
    let settings = cookie_settings(&[rule("https://foo.com", "*", ContentSetting::SessionOnly)]);
    let predicate = settings.create_delete_cookie_on_exit_predicate().expect("a session-only rule");
    assert!(predicate.run("foo.com", CookieSourceScheme::Secure));
    assert!(!predicate.run("other.com", CookieSourceScheme::Secure));

    let settings = cookie_settings(&[
        rule("https://foo.com", "*", ContentSetting::SessionOnly),
        rule("foo.com", "*", ContentSetting::Allow),
    ]);
    let predicate = settings.create_delete_cookie_on_exit_predicate().expect("a session-only rule");
    assert!(!predicate.run("foo.com", CookieSourceScheme::Secure));
}

#[test]
fn a_webui_third_party_exception_is_skipped_by_delete_on_exit() {
    let settings = cookie_settings(&[sourced(
        rule("*", "http://other.com", ContentSetting::SessionOnly),
        ProviderType::WebuiAllowlistProvider,
    )]);
    let predicate = settings.create_delete_cookie_on_exit_predicate().expect("a session-only rule");
    assert!(!predicate.run("other.com", CookieSourceScheme::Secure));
}

#[test]
fn a_delete_predicate_keeps_incognito_rules_in_their_own_index() {
    let entries = [
        rule("example.com", "http://foo.com", ContentSetting::SessionOnly),
        ContentSettingPatternSource { incognito: true, ..rule("*", "*", ContentSetting::SessionOnly) },
        rule("[*.]corp.example.com", "*", ContentSetting::Allow),
    ];
    let settings = cookie_settings(&entries);
    let predicate = settings.create_delete_cookie_on_exit_predicate().expect("a session-only rule");
    assert!(predicate.run("127.0.0.1", CookieSourceScheme::NonSecure));
}

#[test]
fn is_domain_match_follows_domain_cookie_rules() {
    assert!(is_domain_match("foo.com", "foo.com"));
    assert!(is_domain_match(".foo.com", "foo.com"));
    assert!(is_domain_match(".foo.com", "www.foo.com"));
    assert!(!is_domain_match("example.com", "not-example.com"));
}

#[test]
fn the_host_index_walks_subdomains_most_specific_first() {
    let entries = [
        rule("[*.]example.com", "*", ContentSetting::Block),
        rule("www.corp.example.com", "*", ContentSetting::Allow),
    ];
    let settings = cookie_settings(&entries);
    assert_eq!(setting_for(&settings, "http://www.corp.example.com", None, None), ContentSetting::Allow);
    assert_eq!(setting_for(&settings, "http://other.example.com", None, None), ContentSetting::Block);
}

#[test]
fn a_secondary_host_rule_indexes_by_the_top_frame() {
    let entries = [rule("*", "http://other.com", ContentSetting::Block)];
    let index = HostIndexedContentSettings::create(&entries);
    let primary = parse("http://foo.com");
    let secondary = parse("http://other.com");
    assert!(index[0].find(Some(&primary), Some(&secondary)).is_some());
    assert!(index[0].find(Some(&primary), Some(&parse("http://third.com"))).is_none());
}

#[test]
fn a_websocket_request_uses_the_http_rule() {
    let settings = cookie_settings(&[rule("http://foo.com", "*", ContentSetting::Block)]);
    assert_eq!(setting_for(&settings, "ws://foo.com/channel", Some("ws://foo.com/channel"), Some("ws://foo.com/channel")), ContentSetting::Block);
}
