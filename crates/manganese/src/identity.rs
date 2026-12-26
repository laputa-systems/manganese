use devtools_endpoint::cdp::UserAgentOverride;
use devtools_endpoint::endpoint::NavigationCommand;
use web_protocol::Identity;

use crate::network::AgentHeaders;

fn languages(value: &str) -> Result<(String, Vec<String>), &'static str> {
    if value.is_empty() { return Ok((String::new(), vec!["en-US".into(), "en".into()])); }
    let mut preferences = Vec::new();
    let mut header = String::new();
    for (i, input) in value.split(',').enumerate() {
        let language = input.trim_ascii();
        if i == 32 || language.is_empty() || input.len() > 128 || input.contains(char::is_control) {
            return Err("Invalid language preference");
        }
        if i != 0 { header.push(','); }
        header.push_str(input);
        if i != 0 {
            header.push_str(";q=0.");
            header.push(char::from(b'0' + (10 - i.min(9)) as u8));
        }
        preferences.push(language.replace('_', "-"));
    }
    Ok((header, preferences))
}

#[derive(Debug)]
pub struct PageIdentity {
    pub headers: AgentHeaders,
    pub navigator: Identity,
}

impl PageIdentity {
    pub fn navigation(command: &NavigationCommand) -> Result<Self, &'static str> {
        let change = command.user_agent_override();
        let change = change.as_deref();
        let supported = |(name, value): &(Vec<u8>, Vec<u8>)| {
            let Some(change) = change else { return false; };
            let expected = if name.eq_ignore_ascii_case(b"User-Agent") {
                Some(change.agent.as_str())
            } else if name.eq_ignore_ascii_case(b"Accept-Language") {
                change.language.as_deref()
            } else {
                None
            };
            !value.is_empty() && expected.map(str::as_bytes) == Some(value.as_slice())
        };
        if command.referrer().is_some() || !command.extra_headers().iter().all(supported) {
            return Err("Unsupported custom navigation headers");
        }
        Self::resolve(change)
    }

    pub fn resolve(change: Option<&UserAgentOverride>) -> Result<Self, &'static str> {
        if change.is_some_and(|v| v.has_metadata) { return Err("Unsupported user agent metadata"); }
        let agent = change.map_or("", |v| v.agent.as_str());
        let platform = change.and_then(|v| v.platform.as_deref()).filter(|s| !s.is_empty()).unwrap_or("Linux x86_64");
        let (language, languages) = languages(change.and_then(|v| v.language.as_deref()).unwrap_or(""))?;
        let headers = AgentHeaders::new(agent, &language).map_err(|_| "Invalid user agent or language")?;
        let navigator = Identity::new(headers.agent().to_owned(), platform.into(), languages)
            .map_err(|_| "Invalid navigator identity")?;
        Ok(Self { headers, navigator })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_quality_drops_to_a_tenth_and_navigator_uses_plain_tags() {
        let (header, list) = languages("fr_CA, fr, en-US,de,es,it,no,ja,ko,sk,el").unwrap();
        assert_eq!(header, "fr_CA, fr;q=0.9, en-US;q=0.8,de;q=0.7,es;q=0.6,it;q=0.5,no;q=0.4,ja;q=0.3,ko;q=0.2,sk;q=0.1,el;q=0.1");
        assert_eq!(list, ["fr-CA", "fr", "en-US", "de", "es", "it", "no", "ja", "ko", "sk", "el"]);
        assert!(languages("en,   ,fr").is_err());
        assert!(languages("de,fr\n").is_err());
        assert!(languages(&vec!["en"; 33].join(",")).is_err());
    }
}
