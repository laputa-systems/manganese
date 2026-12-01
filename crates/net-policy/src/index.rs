//! `HostIndexedContentSettings`: the per-provider rule index Chromium builds
//! from a scripted `ContentSettingsForOneType`, with its precedence order.

use std::collections::BTreeMap;

use url_parser::Url;

use crate::pattern::{ContentSettingsPattern, Relation};
use crate::setting::{ContentSetting, ContentSettingPatternSource, ProviderType, RuleMetaData, SettingInfo};

#[derive(Clone, Debug)]
pub struct Rule {
    pub primary_pattern: ContentSettingsPattern,
    pub secondary_pattern: ContentSettingsPattern,
    pub setting: ContentSetting,
    pub metadata: RuleMetaData,
}

#[derive(Clone, Debug, Default)]
pub struct HostIndexedContentSettings {
    primary_host_indexed: BTreeMap<String, Vec<Rule>>,
    secondary_host_indexed: BTreeMap<String, Vec<Rule>>,
    wildcard_settings: Vec<Rule>,
    source: ProviderType,
    off_the_record: bool,
}

impl HostIndexedContentSettings {
    #[must_use]
    pub fn create(settings: &[ContentSettingPatternSource]) -> Vec<Self> {
        let mut indices: Vec<HostIndexedContentSettings> = Vec::new();
        for entry in settings {
            let needs_new = indices
                .last()
                .is_none_or(|index| entry.source != index.source || entry.incognito != index.off_the_record);
            if needs_new {
                indices.push(HostIndexedContentSettings {
                    source: entry.source,
                    off_the_record: entry.incognito,
                    ..HostIndexedContentSettings::default()
                });
            }
            let index = indices.last_mut().expect("an index was just created");
            index.set_value(
                entry.primary_pattern.clone(),
                entry.secondary_pattern.clone(),
                entry.setting,
                entry.metadata,
            );
        }
        indices
    }

    #[must_use]
    pub fn with_source(source: ProviderType) -> Self {
        HostIndexedContentSettings { source, ..HostIndexedContentSettings::default() }
    }

    #[must_use]
    pub fn source(&self) -> ProviderType {
        self.source
    }

    pub fn set_value(&mut self, primary: ContentSettingsPattern, secondary: ContentSettingsPattern, setting: ContentSetting, metadata: RuleMetaData) {
        let rule = Rule { primary_pattern: primary.clone(), secondary_pattern: secondary.clone(), setting, metadata };
        let bucket = if !primary.host().is_empty() {
            self.primary_host_indexed.entry(primary.host().to_owned()).or_default()
        } else if !secondary.host().is_empty() {
            self.secondary_host_indexed.entry(secondary.host().to_owned()).or_default()
        } else {
            &mut self.wildcard_settings
        };
        if let Some(existing) = bucket
            .iter_mut()
            .find(|existing| existing.primary_pattern == primary && existing.secondary_pattern == secondary)
        {
            *existing = rule;
            return;
        }
        bucket.push(rule);
        bucket.sort_by(|a, b| rules_order(a, b));
    }

    #[must_use]
    pub fn find(&self, primary_url: Option<&Url>, secondary_url: Option<&Url>, ) -> Option<&Rule> {
        find_in_host_index(&self.primary_host_indexed, primary_url, primary_url, secondary_url)
            .or_else(|| find_in_host_index(&self.secondary_host_indexed, secondary_url, primary_url, secondary_url))
            .or_else(|| find_in_rules(&self.wildcard_settings, primary_url, secondary_url))
    }

    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.primary_host_indexed
            .values()
            .chain(self.secondary_host_indexed.values())
            .chain(std::iter::once(&self.wildcard_settings))
            .flatten()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.primary_host_indexed.is_empty() && self.secondary_host_indexed.is_empty() && self.wildcard_settings.is_empty()
    }
}

fn rules_order(a: &Rule, b: &Rule) -> std::cmp::Ordering {
    relation_order(b.primary_pattern.compare(&a.primary_pattern))
        .then_with(|| relation_order(b.secondary_pattern.compare(&a.secondary_pattern)))
}

fn relation_order(relation: Relation) -> std::cmp::Ordering {
    (relation as i8).cmp(&0)
}

fn find_in_host_index<'a>(
    index: &'a BTreeMap<String, Vec<Rule>>,
    key: Option<&Url>,
    primary_url: Option<&Url>,
    secondary_url: Option<&Url>,
) -> Option<&'a Rule> {
    let key = key?;
    let host = key.host_str()?;
    if host.is_empty() || index.is_empty() {
        return None;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    if matches!(key.host(), Some(url_parser::Host::Ipv4(_) | url_parser::Host::Ipv6(_))) {
        return index.get(host).and_then(|rules| find_in_rules(rules, primary_url, secondary_url));
    }
    let mut subdomain = host;
    while !subdomain.is_empty() {
        if let Some(rules) = index.get(subdomain) {
            if let Some(rule) = find_in_rules(rules, primary_url, secondary_url) {
                return Some(rule);
            }
        }
        subdomain = match subdomain.find('.') {
            Some(index) => &subdomain[index + 1..],
            None => "",
        };
    }
    None
}

fn find_in_rules<'a>(
    rules: &'a [Rule],
    primary_url: Option<&Url>,
    secondary_url: Option<&Url>,
) -> Option<&'a Rule> {
    rules.iter().find(|rule| {
        matches_url(&rule.primary_pattern, primary_url)
            && matches_url(&rule.secondary_pattern, secondary_url)
            && !rule.metadata.is_expired()
    })
}

fn matches_url(pattern: &ContentSettingsPattern, url: Option<&Url>) -> bool {
    match url {
        Some(url) => pattern.matches_url(url),
        None => pattern.matches_parts("", "", ""),
    }
}

#[must_use]
pub fn get_content_setting(
    indices: &[HostIndexedContentSettings],
    primary_url: Option<&Url>,
    secondary_url: Option<&Url>,
) -> (ContentSetting, SettingInfo) {
    for index in indices {
        if let Some(rule) = index.find(primary_url, secondary_url) {
            let info = SettingInfo {
                source: Some(index.source().setting_source()),
                primary_pattern: rule.primary_pattern.clone(),
                secondary_pattern: rule.secondary_pattern.clone(),
            };
            return (rule.setting, info);
        }
    }
    (
        ContentSetting::Block,
        SettingInfo {
            source: None,
            primary_pattern: ContentSettingsPattern::wildcard(),
            secondary_pattern: ContentSettingsPattern::wildcard(),
        },
    )
}
