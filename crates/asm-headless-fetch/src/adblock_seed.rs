use std::io::{self, Read};
use std::path::{Component, Path};

use manganese_adblock::{Engine, Match, PermissionMask, RequestContext, Resource, ResourceType};
use profile_preferences::{Adblock, Preferences};
use serde_json_lenient::Value;

const FILTER_DIR: &str = "assets/filters";
const MAX_LIST_BYTES: usize = 20 * 1024 * 1024;
const MAX_CONDITION_DEPTH: u8 = 64;

pub(crate) struct ProfileFilters {
    engine: Engine,
    exceptions: Vec<String>,
}

impl ProfileFilters {
    pub(crate) fn open(root: &Path, preferences: &Preferences) -> io::Result<Option<Self>> {
        if matches!(preferences.adblock(), Adblock::Enabled(false)) { return Ok(None); }
        let helium = preferences.document().get("helium").and_then(|value| value.get("adblock"));
        let exceptions = helium.and_then(|adblock| adblock.get("site_exceptions")).and_then(Value::as_array)
            .into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let engine = load_engine(root, helium)?;
        Ok(Some(Self { engine, exceptions }))
    }

    pub(crate) fn document(&self, url: &str) -> Option<Match> {
        self.check(url, url, ResourceType::MainFrame, "GET")
    }

    pub(crate) fn resource(&self, url: &str, document: &str, method: &str) -> Option<Match> {
        self.check(url, document, ResourceType::XmlHttpRequest, method)
    }

    fn check(&self, url: &str, document: &str, resource_type: ResourceType, method: &str) -> Option<Match> {
        let destination = http1::request_url::RequestUrl::parse(url).ok()?.destination();
        let source = http1::request_url::RequestUrl::parse(document).ok()?.destination();
        let host = source.host();
        let site = manganese_url::registrable_domain(host, manganese_url::RegistryPolicy::IncludePrivate).unwrap_or(host);
        if self.exceptions.iter().any(|exception| exception == site) { return None; }
        let url = http_cache::key::spec_for_request(url)?;
        Some(self.engine.matches(RequestContext { url: &url, hostname: destination.host(), document_hostname: host,
            resource_type, method }))
    }
}

fn load_engine(root: &Path, settings: Option<&Value>) -> io::Result<Engine> {
    let catalog: Value = serde_json_lenient::from_str(&read_text(&root.join("assets/assets.json"))?).map_err(io::Error::other)?;
    let catalog = catalog.as_object().ok_or_else(|| io::Error::other("adblock catalog must be an object"))?;
    let overrides = settings.and_then(|value| value.get("source_overrides")).and_then(Value::as_object);
    let mut lists = Vec::new();
    for (id, entry) in catalog {
        if entry.get("content").and_then(Value::as_str) != Some("filters") { continue; }
        let enabled = overrides.and_then(|overrides| overrides.get(id)).and_then(Value::as_bool)
            .unwrap_or_else(|| entry.get("off").and_then(Value::as_bool) != Some(true));
        if !enabled { continue; }
        let paths = ["contentURL", "cdnURLs", "^cdnURLs"].into_iter().filter_map(|key| entry.get(key)).flat_map(|value| {
            let values = value.as_array().map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
            values.iter().filter_map(Value::as_str)
        });
        for path in paths {
            let path = Path::new(path);
            let Ok(name) = path.strip_prefix(FILTER_DIR) else { continue; };
            if name.as_os_str().is_empty() || !name.components().all(|component| matches!(component, Component::Normal(_))) { continue; }
            let list = match read_text(&root.join(path)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let contents = preprocess(&list).map_err(|line| io::Error::other(format!("adblock filter {id} has an invalid directive at line {line}")))?;
            let trusted = id.starts_with("helium-") || id.starts_with("ublock-");
            lists.push((contents, PermissionMask::from_bits(u8::from(trusted))));
            break;
        }
    }
    let mut engine = Engine::compile(lists.iter().map(|(text, mask)| (text.as_str(), *mask))).map_err(io::Error::other)?;
    let resources: Vec<Resource> = serde_json_lenient::from_str(&read_text(&root.join("resources.json"))?).map_err(io::Error::other)?;
    engine.use_resources(resources).map_err(|error| io::Error::other(format!("invalid adblock resource: {error:?}")))?;
    Ok(engine)
}

fn read_text(path: &Path) -> io::Result<String> {
    let mut content = String::new();
    std::fs::File::open(path)?.take(MAX_LIST_BYTES as u64 + 1).read_to_string(&mut content)?;
    if content.len() > MAX_LIST_BYTES { return Err(io::Error::other("adblock seed file exceeds the size limit")); }
    Ok(content)
}

struct Conditional {
    parent_enabled: bool,
    condition: bool,
    saw_else: bool,
}

fn preprocess(list: &str) -> Result<String, usize> {
    let mut output = String::with_capacity(list.len());
    let mut conditionals = Vec::<Conditional>::new();
    let mut enabled = true;
    for (index, line) in list.split('\n').enumerate() {
        let line_number = index + 1;
        let trimmed = line.trim_ascii();
        if trimmed.starts_with("!#if") {
            let expression = trimmed.strip_prefix("!#if ").ok_or(line_number)?;
            let mut parser = Condition(expression);
            let condition = parser.or(0).ok_or(line_number)?;
            if !parser.0.trim_ascii().is_empty() { return Err(line_number); }
            conditionals.push(Conditional { parent_enabled: enabled, condition, saw_else: false });
            enabled &= condition;
        } else if trimmed.starts_with("!#else") {
            let frame = conditionals.last_mut().ok_or(line_number)?;
            if trimmed != "!#else" || frame.saw_else { return Err(line_number); }
            frame.saw_else = true;
            enabled = frame.parent_enabled && !frame.condition;
        } else if trimmed.starts_with("!#endif") {
            if trimmed != "!#endif" { return Err(line_number); }
            enabled = conditionals.pop().ok_or(line_number)?.parent_enabled;
        } else if enabled && !trimmed.starts_with("!#include") && !unsupported_rule(trimmed) {
            output.push_str(line);
            output.push('\n');
            if output.len() > MAX_LIST_BYTES { return Err(line_number); }
        }
    }
    if !conditionals.is_empty() { return Err(list.lines().count().max(1)); }
    Ok(output)
}

fn unsupported_rule(line: &str) -> bool {
    if line.starts_with('!') { return false; }
    line.contains("##^") || line.rsplit_once('$').is_some_and(|(_, options)| options.split(',').any(|option| {
        let option = option.trim_ascii().trim_start_matches('~');
        let name = option.split_once('=').map_or(option, |(name, _)| name);
        matches!(name, "csp" | "header" | "ipaddress")
    }))
}

struct Condition<'a>(&'a str);

impl Condition<'_> {
    fn consume(&mut self, token: &str) -> bool {
        self.0 = self.0.trim_ascii_start();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn or(&mut self, depth: u8) -> Option<bool> {
        let mut value = self.and(depth)?;
        while self.consume("||") { value |= self.and(depth)?; }
        Some(value)
    }

    fn and(&mut self, depth: u8) -> Option<bool> {
        let mut value = self.unary(depth)?;
        while self.consume("&&") { value &= self.unary(depth)?; }
        Some(value)
    }

    fn unary(&mut self, depth: u8) -> Option<bool> {
        if depth >= MAX_CONDITION_DEPTH { return None; }
        if self.consume("!") { return Some(!self.unary(depth + 1)?); }
        if self.consume("(") {
            let value = self.or(depth + 1)?;
            return self.consume(")").then_some(value);
        }
        let end = self.0.bytes().take_while(|unit| unit.is_ascii_alphanumeric() || *unit == b'_').count();
        if end == 0 { return None; }
        let (name, rest) = self.0.split_at(end);
        self.0 = rest;
        Some(matches!(name, "env_chromium" | "ext_ublock"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{ProfileFilters, preprocess};

    #[test]
    #[ignore = "requires the extracted, verified Hydrogen filter bundle in MANGANESE_ADBLOCK_SEED"]
    fn hydrogen_seed_matches_a_document_rule_and_the_appliance_ad_url() {
        let seed = std::env::var_os("MANGANESE_ADBLOCK_SEED").expect("set the verified filter bundle directory");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/tmp").join(format!("empty-filter-profile-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let preferences = profile_preferences::Preferences::load(&root).unwrap();
        let filters = ProfileFilters::open(Path::new(&seed), &preferences).unwrap().expect("Hydrogen enables adblock by default");
        assert!(filters.document("http://fixture.test/page/bouncy.php?ad=1").unwrap().blocked);
        assert!(!filters.document("http://fixture.test/ordinary").unwrap().blocked);
        use manganese_adblock::{RequestContext, ResourceType};
        let result = filters.engine.matches(RequestContext {
            url: "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js", hostname: "pagead2.googlesyndication.com",
            document_hostname: "forms.test", resource_type: ResourceType::XmlHttpRequest, method: "GET",
        });
        assert!(result.blocked && !result.exception);
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn desktop_list_conditionals_preserve_order_and_skip_unsupported_rules() {
        let list = "!#if env_chromium || env_mobile && unknown\nfirst\n!#if !(ext_ublock && !env_mobile)\nwrong\n!#else\nsecond\n!#endif\n!#else\nwrong\n!#endif\n!#include ignored\n||bad.test^$script,~ipaddress\n||headers.test^$header=x\nexample.com##^html\nthird";
        assert_eq!(preprocess(list).unwrap(), "first\nsecond\nthird\n");
    }

    #[test]
    fn malformed_directives_fail_even_in_disabled_branches() {
        assert_eq!(preprocess("!#if env_mobile\n!#if env_chromium &&\n!#endif\n!#endif"), Err(2));
        assert_eq!(preprocess("!#if env_mobile\n!#else\n!#else\n!#endif"), Err(3));
        assert_eq!(preprocess("!#if env_mobile"), Err(1));
    }
}
