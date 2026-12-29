//! Static request rules for same-origin Fetch and XHR.

use super::{begin, invalid, read, string, strings};
use super::{File, Token, Tokenizer, Url, io, to_cbor};

fn fields(tokens: &mut Tokenizer<'_>, mut consume: impl FnMut(&str, &mut Tokenizer<'_>) -> io::Result<()>) -> io::Result<()> {
    begin(tokens, Token::MapStart)?;
    let mut seen = std::collections::HashSet::new();
    while tokens.token() != Token::Stop {
        let field = string(tokens)?;
        consume(&field, tokens)?;
        if !seen.insert(field) { return Err(invalid()); }
    }
    tokens.next();
    Ok(())
}

fn end(tokens: &mut Tokenizer<'_>) -> io::Result<()> {
    if tokens.token() != Token::Stop { return Err(invalid()); }
    tokens.next();
    Ok(())
}

pub(super) fn resource(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    let mut path = None;
    let mut named = false;
    let mut enabled = false;
    fields(tokens, |name, tokens| {
        if name != "rule_resources" { return Err(invalid()); }
        begin(tokens, Token::ArrayStart)?;
        fields(tokens, |name, tokens| {
            match name {
                "id" => named = !string(tokens)?.is_empty(),
                "enabled" if tokens.token() == Token::True => {
                    enabled = true;
                    tokens.next();
                }
                "path" => path = Some(string(tokens)?),
                _ => return Err(invalid()),
            }
            Ok(())
        })?;
        end(tokens)
    })?;
    if !named || !enabled { return Err(invalid()); }
    path.filter(|p| p.ends_with(".json")).ok_or_else(invalid)
}

// Only accept a paired Origin and Referer that identify the destination
// itself. The network process derives Origin from the verified request URL.
#[derive(Clone, Debug)]
pub(crate) struct HeaderRule {
    prefix: String,
}

impl HeaderRule {
    pub(super) fn read(dir: &File, path: &str, hosts: &[Url]) -> io::Result<Self> {
        let data = read(dir, path, 64 << 10)?;
        Self::parse(&data, hosts)
    }

    fn parse(text: &str, hosts: &[Url]) -> io::Result<Self> {
        let bytes = to_cbor(text.as_bytes()).map_err(|_| invalid())?;
        let mut tokens = Tokenizer::new(&bytes);
        let mut id = false;
        let mut origin = None;
        let mut filter = None;
        begin(&mut tokens, Token::ArrayStart)?;
        fields(&mut tokens, |name, tokens| {
            match name {
                "id" | "priority" if matches!(tokens.token(), Token::Int32(1..)) => {
                    id |= name == "id";
                    tokens.next();
                }
                "condition" => filter = Some(condition(tokens)?),
                "action" => origin = Some(modify_headers(tokens)?),
                _ => return Err(invalid()),
            }
            Ok(())
        })?;
        end(&mut tokens)?;
        let origin = origin.ok_or_else(invalid)?;
        let url = Url::parse(&origin).map_err(|_| invalid())?;
        if !id || url.origin().ascii_serialization() != origin
            || !hosts.iter().any(|host| host.scheme() == url.scheme() && host.host() == url.host())
        {
            return Err(invalid());
        }
        let (_, authority) = origin.split_once("://").ok_or_else(invalid)?;
        let pattern = filter.ok_or_else(invalid)?;
        let path = pattern.strip_prefix("||").and_then(|s| s.strip_prefix(authority)).ok_or_else(invalid)?;
        if !path.starts_with('/') || path.contains(['*', '|', '^', '#', '?']) { return Err(invalid()); }
        Ok(Self { prefix: origin + path })
    }

    pub(crate) fn matches(&self, url: &Url) -> bool {
        url.as_str().get(..self.prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(&self.prefix))
    }
}

fn condition(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    let mut filter = None;
    let mut xhr = false;
    fields(tokens, |key, tokens| {
        match key {
            "urlFilter" => filter = Some(string(tokens)?),
            "resourceTypes" => xhr = strings(tokens)? == ["xmlhttprequest"],
            _ => return Err(invalid()),
        }
        Ok(())
    })?;
    filter.filter(|_| xhr).ok_or_else(invalid)
}

fn modify_headers(tokens: &mut Tokenizer<'_>) -> io::Result<String> {
    let mut modify = false;
    let mut origin = None;
    let mut referer = None;
    fields(tokens, |key, tokens| {
        match key {
            "type" => modify = string(tokens)? == "modifyHeaders",
            "requestHeaders" => {
                begin(tokens, Token::ArrayStart)?;
                while tokens.token() != Token::Stop {
                    let (name, value) = set_header(tokens)?;
                    match name.to_ascii_lowercase().as_str() {
                        "origin" if origin.is_none() => origin = Some(value),
                        "referer" if referer.is_none() => referer = Some(value),
                        _ => return Err(invalid()),
                    }
                }
                tokens.next();
            }
            _ => return Err(invalid()),
        }
        Ok(())
    })?;
    let origin = origin.ok_or_else(invalid)?;
    if !modify || referer.ok_or_else(invalid)? != format!("{origin}/") { return Err(invalid()); }
    Ok(origin)
}

fn set_header(tokens: &mut Tokenizer<'_>) -> io::Result<(String, String)> {
    let mut name = None;
    let mut value = None;
    let mut set = false;
    fields(tokens, |key, tokens| {
        match key {
            "header" => name = Some(string(tokens)?),
            "operation" => set = string(tokens)? == "set",
            "value" => value = Some(string(tokens)?),
            _ => return Err(invalid()),
        }
        Ok(())
    })?;
    if !set { return Err(invalid()); }
    name.zip(value).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = r#"[{
        "id":1,"priority":1,
        "action":{"type":"modifyHeaders","requestHeaders":[
            {"header":"Origin","operation":"set","value":"https://shop.example"},
            {"header":"Referer","operation":"set","value":"https://shop.example/"}]},
        "condition":{"urlFilter":"||shop.example/api/","resourceTypes":["xmlhttprequest"]}
    }]"#;

    #[test]
    fn header_pairs_stay_on_one_authorized_origin_and_path() {
        let grants = [Url::parse("https://shop.example/*").unwrap()];
        let parsed = HeaderRule::parse(RULE, &grants).unwrap();
        assert!(parsed.matches(&Url::parse("https://shop.example/api/tea?q=hot").unwrap()));
        assert!(parsed.matches(&Url::parse("https://shop.example/API/tea").unwrap()));
        for url in ["https://shop.example/api-test/", "http://shop.example/api/tea",
            "https://other.example/api/", "https://shop.example:1234/api/"]
        {
            assert!(!parsed.matches(&Url::parse(url).unwrap()), "{url}");
        }
        assert!(HeaderRule::parse(RULE, &[]).is_err());
        for invalid in [
            RULE.replace("Origin", "X-Unknown"), RULE.replace("Referer", "Origin"),
            RULE.replace("https://shop.example/", "https://other.example/"),
            RULE.replace("||shop.example/", "||other.example/"),
            RULE.replace("||shop.example/", "||shop.example.invalid/"),
            RULE.replace("xmlhttprequest", "main_frame"), RULE.replace("set", "remove"),
            RULE.replace("\"id\":1", "\"id\":1,\"id\":2"),
            RULE.replace("api/", "api/*"), RULE.replace("modifyHeaders", "block"),
        ] {
            assert!(HeaderRule::parse(&invalid, &grants).is_err(), "{invalid}");
        }
    }
}
