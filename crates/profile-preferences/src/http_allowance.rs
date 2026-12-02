use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json_lenient::{Map, Value};

use crate::{Error, Preferences, ValueKind};

const HTTP_ALLOWED: [&str; 4] = ["profile", "content_settings", "exceptions", "http_allowed"];
const CHROMIUM_EPOCH_OFFSET_MICROS: i64 = 11_644_473_600_000_000;
const EXPIRATION: &str = "decision_expiration_time";

impl Preferences {
    /// Lists the exact hosts with encodable Chromium HTTP fallback allowances.
    pub fn http_allowances(&self) -> impl Iterator<Item = (String, SystemTime)> + '_ {
        HTTP_ALLOWED.iter().try_fold(&self.document, |object, key| object.get(*key)?.as_object())
            .into_iter().flatten().filter_map(|(pattern, rule)| {
                let host = pattern.strip_prefix("https://")?.strip_suffix(":443,*")?;
                if !valid_host(host) { return None; }
                let expires = chromium_time(rule.get("setting")?.get(EXPIRATION)?.as_str()?)?;
                Some((host.into(), expires))
            })
    }

    /// Stores the exact-host allowance while retaining other preferences and rule metadata.
    ///
    /// # Errors
    /// Returns an error if a required object, hostname or time cannot be represented safely.
    pub fn set_http_allowance(&mut self, host: &str, observed: SystemTime, expires: SystemTime) -> Result<(), Error> {
        if !valid_host(host) || expires <= observed { return Err(Error::InvalidHttpAllowance); }
        let observed = chromium_micros(observed).ok_or(Error::InvalidHttpAllowance)?;
        let expires = chromium_micros(expires).ok_or(Error::InvalidHttpAllowance)?;
        let table = HTTP_ALLOWED.into_iter().try_fold(&mut self.document, |object, key| child(object, key, key))?;
        let rule = child(table, &format!("https://{host}:443,*"), "http_allowed rule")?;
        child(rule, "setting", "http_allowed setting")?.insert(EXPIRATION.into(), Value::String(expires.to_string()));
        rule.insert("last_modified".into(), Value::String(observed.to_string()));
        Ok(())
    }
}

fn child<'a>(object: &'a mut Map<String, Value>, key: &str, field: &'static str) -> Result<&'a mut Map<String, Value>, Error> {
    match object.entry(key.to_owned()).or_insert_with(|| Value::Object(Map::new())) {
        Value::Object(value) => Ok(value),
        value => Err(Error::HttpAllowanceNotObject { field, found: ValueKind::of(value) }),
    }
}

fn valid_host(host: &str) -> bool {
    if let Some(literal) = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')) {
        return literal.parse::<std::net::Ipv6Addr>().is_ok();
    }
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
}

fn chromium_time(encoded: &str) -> Option<SystemTime> {
    let delta = encoded.parse::<i64>().ok()?.checked_sub(CHROMIUM_EPOCH_OFFSET_MICROS)?;
    let distance = Duration::from_micros(delta.unsigned_abs());
    if delta >= 0 { UNIX_EPOCH.checked_add(distance) } else { UNIX_EPOCH.checked_sub(distance) }
}

fn chromium_micros(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => CHROMIUM_EPOCH_OFFSET_MICROS.checked_add(elapsed.as_micros().try_into().ok()?),
        Err(before) => CHROMIUM_EPOCH_OFFSET_MICROS.checked_sub(before.duration().as_micros().try_into().ok()?),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    use serde_json_lenient::{Value, json};

    use crate::{Error, Preferences};

    #[test]
    fn updates_only_the_owned_http_allowance_fields() {
        let mut doc = json!({"other": [false, 2], "profile": {"content_settings": {"exceptions": {"http_allowed": {
            "https://example.com:443,*": {"last_modified":"13440668540124066", "extra":false, "setting": {
                "decision_expiration_time":"13441964540124065", "other":true}},
            "https://wildcard.invalid,https://other.invalid": {"setting": "preserved"}
        }}}}});
        let Value::Object(document) = doc.take() else { unreachable!() };
        let mut prefs = Preferences { path: PathBuf::new(), document };
        let observed = UNIX_EPOCH + Duration::from_secs(1_796_195_400);
        let expires = observed + Duration::from_secs(15 * 86400);
        prefs.set_http_allowance("example.com", observed, expires).unwrap();
        assert_eq!(prefs.http_allowances().collect::<Vec<_>>(), [("example.com".to_owned(), expires)]);
        let exceptions = &prefs.document()["profile"]["content_settings"]["exceptions"]["http_allowed"];
        let rule = &exceptions["https://example.com:443,*"];
        assert_eq!(rule["extra"], false);
        assert_eq!(rule["setting"]["other"], true);
        assert_eq!(rule["last_modified"], "13440669000000000");
        assert_eq!(exceptions["https://wildcard.invalid,https://other.invalid"]["setting"], "preserved");
        assert_eq!(prefs.document()["other"], json!([false, 2]));
    }

    #[test]
    fn preserves_malformed_ancestors_when_an_allowance_cannot_be_added() {
        let mut doc = json!({"profile": {"content_settings": {"exceptions": {"http_allowed": true}}}});
        let Value::Object(document) = doc.take() else { unreachable!() };
        let mut prefs = Preferences { path: PathBuf::new(), document };
        let result = prefs.set_http_allowance("example.com", UNIX_EPOCH, UNIX_EPOCH + Duration::from_secs(1));
        assert!(matches!(result, Err(Error::HttpAllowanceNotObject { field: "http_allowed", .. })));
        assert_eq!(prefs.document()["profile"]["content_settings"]["exceptions"]["http_allowed"], true);
    }
}
