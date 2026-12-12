use std::io;
use std::time::SystemTime;

use devtools_endpoint::cookie_access::{CookieDetails, CookieError, CookieMethod, CookieReply};
use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
use serde::{Deserialize, Serialize};
use serde_json_lenient::Value;
use url::Url;

use crate::network_role::cookie_persistence::CookieRow;

const UNIX_EPOCH_MICROS: i64 = 11_644_473_600_000_000;
pub(crate) const DELETE_BATCH: usize = 128;
pub(crate) const SET_BATCH: usize = 32;
const MAX_MANAGEMENT_REQUEST: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(crate) enum Operation {
    All,
    Set { cookies: Vec<(CookieRow, String)>, single: bool },
    Delete(Option<DeleteFilter>),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply { All(Vec<CookieRow>), Success(bool), Done }

#[derive(Serialize, Deserialize)]
pub(crate) struct DeleteFilter {
    name: String,
    domain: String,
    path: String,
    partition_key: Option<Partition>,
}

impl DeleteFilter {
    pub(crate) fn matches(&self, cookie: &CanonicalCookie) -> bool {
        cookie.name == self.name && cookie.domain == self.domain && (self.path.is_empty() || cookie.path == self.path)
            && match (&self.partition_key, &cookie.partition_key) {
                (None, None) => true,
                (Some(filter), Some(key)) => filter.top_level_site == key.top_level_site
                    && filter.has_cross_site_ancestor == key.has_cross_site_ancestor,
                _ => false,
            }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Partition {
    top_level_site: String,
    has_cross_site_ancestor: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CookieFields {
    url: String,
    domain: String,
    path: String,
    secure: bool,
    http_only: bool,
    same_site: String,
    expires: Option<f64>,
    priority: String,
    source_scheme: Option<String>,
    source_port: Option<i32>,
    partition_key: Option<Partition>,
}

#[derive(Deserialize)]
struct SetCookie {
    name: String,
    value: String,
    #[serde(flatten)]
    fields: CookieFields,
}

#[derive(Deserialize)]
struct SetCookies { cookies: Vec<SetCookie> }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteCookie {
    name: String,
    url: Option<String>,
    domain: Option<String>,
    path: Option<String>,
    partition_key: Option<Partition>,
}

fn invalid(message: impl Into<String>) -> CookieError {
    CookieError::InvalidParameters(message.into())
}

fn params<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, CookieError> {
    serde_json_lenient::from_value(value).map_err(|_| invalid("Invalid parameters"))
}

fn http_url(url: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

impl SetCookie {
    fn sanitize(self, now: ChromeTime) -> Result<(CookieRow, String), CookieError> {
        let CookieFields { url, mut domain, path, mut secure, http_only, same_site, expires, priority,
            source_scheme, source_port, partition_key } = self.fields;
        if url.is_empty() && domain.is_empty() { return Err(invalid("At least one of the url or domain needs to be specified")); }
        let source = if url.is_empty() { None } else {
            let url = http_url(&url).ok_or_else(|| invalid("URL must have scheme http or https"))?;
            secure |= url.scheme() == "https";
            if domain.is_empty() { domain = url.host_str().unwrap_or_default().to_owned(); }
            Some(url)
        };
        let host = domain.trim_start_matches('.');
        let scheme = if secure { "https" } else { "http" };
        let sanitized = || invalid("Sanitizing cookie failed");
        let origin = http_url(&format!("{scheme}://{host}/")).ok_or_else(sanitized)?;
        if !origin.username().is_empty() || origin.password().is_some() || origin.port().is_some()
            || origin.path() != "/" || origin.query().is_some() || origin.fragment().is_some() {
            return Err(sanitized());
        }
        let partition_key = partition_key.filter(|key| !key.top_level_site.is_empty()).map(|key| {
            let site = http_url(&key.top_level_site).and_then(|url| net_policy::site::SchemefulSite::of_url(&url))
                .ok_or_else(|| invalid("Deserializing cookie partition key failed"))?;
            Ok(PartitionKey { top_level_site: format!("{}://{}", site.scheme(), site.host()),
                has_cross_site_ancestor: key.has_cross_site_ancestor })
        }).transpose()?;
        let zero = ChromeTime::from_windows_epoch_micros(0);
        let expiry = expires.filter(|expiry| *expiry >= 0.0).map_or(zero, |expiry| {
            ChromeTime::from_windows_epoch_micros(((expiry * 1_000_000.0) as i64).saturating_add(UNIX_EPOCH_MICROS))
        });
        let input = CanonicalCookie {
            name: self.name, value: self.value, domain: if domain.starts_with('.') { domain } else { String::new() },
            path, creation: zero, expiry, last_access: zero, last_update: zero, secure, http_only,
            same_site: match same_site.as_str() { "Strict" => SameSite::Strict, "Lax" => SameSite::Lax, "None" => SameSite::NoRestriction, _ => SameSite::Unspecified },
            priority: match priority.as_str() { "Low" => Priority::Low, "High" => Priority::High, _ => Priority::Medium },
            partition_key, source_scheme: SourceScheme::Unset, source_port: -1, source_type: SourceType::Other,
        };
        let mut cookie = cookies::sanitize_debugger_cookie(&origin, input, now).ok_or_else(sanitized)?;
        if let Some(scheme) = source_scheme {
            cookie.source_scheme = match scheme.as_str() {
                "Unset" => SourceScheme::Unset,
                "Secure" => SourceScheme::Secure,
                "NonSecure" if secure => return Err(invalid("Secure attribute cannot be set for a cookie with an insecure source scheme")),
                "NonSecure" => SourceScheme::NonSecure,
                _ => return Err(invalid("Invalid cookie source scheme")),
            };
        }
        if let Some(port) = source_port {
            if port != -1 && !(1..=65535).contains(&port) { return Err(invalid("Invalid source port")); }
            if source.as_ref().and_then(Url::port).is_some_and(|url_port| i32::from(url_port) != port) {
                return Err(invalid("Source port does not match the url's specified port"));
            }
            cookie.source_port = port;
        }
        let mut simulated = origin;
        simulated.set_scheme("https").map_err(|()| sanitized())?;
        Ok(((&cookie).into(), simulated.into()))
    }
}

impl Operation {
    pub(crate) fn decode(method: CookieMethod, browser: bool, message: &[u8]) -> Result<Self, CookieError> {
        if message.len() > MAX_MANAGEMENT_REQUEST { return Err(invalid("Cookie command exceeds the request limit")); }
        let mut message: Value = serde_json_lenient::from_slice(message).map_err(|_| invalid("Invalid parameters"))?;
        let params_value = message.as_object_mut().and_then(|message| message.remove("params")).unwrap_or_else(|| Value::Object(Default::default()));
        if matches!(method, CookieMethod::StorageGet | CookieMethod::StorageSet | CookieMethod::StorageClear)
            && let Some(id) = params_value.get("browserContextId") {
            let id = id.as_str().ok_or_else(|| invalid("Invalid parameters"))?;
            return Err(if browser { invalid(format!("Failed to find browser context for id {id}")) }
                else { invalid("browserContextId is only allowed for Browser target") });
        }
        match method {
            CookieMethod::GetAll | CookieMethod::StorageGet => Ok(Self::All),
            CookieMethod::Clear | CookieMethod::StorageClear => Ok(Self::Delete(None)),
            CookieMethod::Set | CookieMethod::SetMany | CookieMethod::StorageSet => {
                let single = matches!(method, CookieMethod::Set);
                let cookies = if single { vec![params::<SetCookie>(params_value)?] } else { params::<SetCookies>(params_value)?.cookies };
                let now = ChromeTime::from_system_time(SystemTime::now());
                let cookies = cookies.into_iter().map(|cookie| cookie.sanitize(now)).collect::<Result<_, _>>()
                    .map_err(|error| if single { error } else { invalid("Invalid cookie fields") })?;
                let operation = Self::Set { cookies, single };
                if serde_json_lenient::to_vec(&operation).map_err(|_| CookieError::StoreUnavailable)?.len() > MAX_MANAGEMENT_REQUEST {
                    return Err(invalid("Cookie command exceeds the request limit"));
                }
                Ok(operation)
            }
            CookieMethod::Delete => {
                let DeleteCookie { name, url, domain, path, partition_key } = params(params_value)?;
                if url.is_none() && domain.is_none() { return Err(invalid("At least one of the url and domain needs to be specified")); }
                let mut domain = domain.unwrap_or_default();
                if domain.is_empty() {
                    domain = url.as_deref().and_then(http_url).and_then(|url| url.host_str().map(str::to_owned))
                        .ok_or_else(|| invalid("An http or https url URL must be specified"))?;
                }
                Ok(Self::Delete(Some(DeleteFilter { name, domain, path: path.unwrap_or_default(), partition_key })))
            }
        }
    }

    pub(crate) fn execute_local(self, jar: &mut cookies::CookieJar) -> io::Result<Reply> {
        Ok(match self {
            Self::All => Reply::All(jar.inspect().iter().map(CookieRow::from).collect()),
            Self::Set { cookies, single } => {
                let mut included = true;
                for (row, url) in cookies {
                    included &= jar.set_canonical(row.try_into()?, &Url::parse(&url).map_err(io::Error::other)?);
                }
                if single { Reply::Success(included) } else { Reply::Done }
            }
            Self::Delete(filter) => {
                jar.delete_matching(usize::MAX, |cookie| filter.as_ref().is_none_or(|filter| filter.matches(cookie)));
                Reply::Done
            }
        })
    }
}

impl Reply {
    pub(crate) fn into_protocol(self) -> Result<CookieReply, CookieError> {
        Ok(match self {
            Self::All(rows) => CookieReply::Cookies(rows.into_iter().map(|row| CanonicalCookie::try_from(row).map(details))
                .collect::<io::Result<_>>().map_err(|_| CookieError::StoreUnavailable)?),
            Self::Success(included) => CookieReply::Success(included),
            Self::Done => CookieReply::Done,
        })
    }
}

pub(crate) fn details(cookie: CanonicalCookie) -> CookieDetails {
    let expiry = cookie.expiry.windows_epoch_micros();
    CookieDetails {
        name: cookie.name, value: cookie.value, domain: cookie.domain, path: cookie.path,
        expires: if expiry == 0 { -1.0 } else { expiry.saturating_sub(UNIX_EPOCH_MICROS) as f64 / 1_000_000.0 },
        http_only: cookie.http_only, secure: cookie.secure, session: expiry == 0,
        same_site: match cookie.same_site { SameSite::Unspecified => None, SameSite::NoRestriction => Some("None"), SameSite::Lax => Some("Lax"), SameSite::Strict => Some("Strict") },
        priority: match cookie.priority { Priority::Low => "Low", Priority::Medium => "Medium", Priority::High => "High" },
        source_scheme: match cookie.source_scheme { SourceScheme::Unset => "Unset", SourceScheme::NonSecure => "NonSecure", SourceScheme::Secure => "Secure" },
        source_port: cookie.source_port,
        partition: cookie.partition_key.map(|key| (key.top_level_site, key.has_cross_site_ancestor)),
    }
}
