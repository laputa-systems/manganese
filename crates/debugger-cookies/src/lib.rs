//! Browser-side DevTools cookie policy and the bounded store message types.

mod row;

#[doc(inline)]
pub use row::CookieRow;

use std::fmt;
use std::io;
use std::time::SystemTime;

use devtools_endpoint::cookie_access::{CookieDetails, CookieError, CookieMethod, CookieReply, CookieTarget, MAX_COOKIE_MANAGEMENT_REQUEST};
use profile_cookies::{CanonicalCookie, ChromeTime, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
use serde::{Deserialize, Serialize};
use serde_json_lenient::Value;
use url::Url;

const UNIX_EPOCH_MICROS: i64 = 11_644_473_600_000_000;

/// One validated cookie command or intercepted document response.
#[derive(Serialize, Deserialize)]
pub enum Operation {
    All,
    Set { cookies: Vec<CookieRow>, single: bool },
    Delete(Option<DeleteFilter>),
    /// The `Set-Cookie` fields of a response the debugger supplied for a navigation.
    Receive { url: String, values: Vec<String> },
}

impl fmt::Debug for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("All"),
            Self::Set { cookies, single } => f.debug_struct("Set")
                .field("count", &cookies.len()).field("single", single).finish_non_exhaustive(),
            Self::Receive { values, .. } => f.debug_struct("Receive")
                .field("count", &values.len()).finish_non_exhaustive(),
            Self::Delete(filter) => f.debug_tuple("Delete").field(filter).finish(),
        }
    }
}

/// The result of a cookie operation, before DevTools encoding.
#[derive(Serialize, Deserialize)]
pub enum Reply { All(Vec<CookieRow>), Success(bool), Done }

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All(cookies) => f.debug_struct("All").field("count", &cookies.len()).finish_non_exhaustive(),
            Self::Success(value) => f.debug_tuple("Success").field(value).finish(),
            Self::Done => f.write_str("Done"),
        }
    }
}

/// The domain, name, path and partition selected for deletion.
#[derive(Serialize, Deserialize)]
pub struct DeleteFilter {
    name: String,
    domain: String,
    path: String,
    partition_key: Option<Partition>,
}

impl fmt::Debug for DeleteFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeleteFilter").field("partitioned", &self.partition_key.is_some()).finish_non_exhaustive()
    }
}

impl DeleteFilter {
    /// Test whether this deletion selects a stored cookie.
    pub fn matches(&self, cookie: &CanonicalCookie) -> bool {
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

impl Partition {
    fn site(&self) -> Option<String> {
        let mut url = Url::parse(&self.top_level_site).ok()?;
        url = match url.scheme() {
            "filesystem" => Url::parse(&manganese_url::filesystem_url::parse(&self.top_level_site)?.origin).ok()?,
            "blob" => Url::parse(&url.origin().ascii_serialization()).ok()?,
            _ => url,
        };
        let site = net_policy::site::SchemefulSite::of_url(&url)?;
        matches!(site.scheme(), "http" | "https" | "file" | "ftp" | "ws" | "wss")
            .then(|| format!("{}://{}", site.scheme(), site.host()))
    }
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

fn debugger_origin(domain: &str, secure: bool) -> Option<Url> {
    let host = domain.trim_start_matches('.');
    let scheme = if secure { "https" } else { "http" };
    if let Some(url) = http_url(&format!("{scheme}://{host}")) {
        return Some(url);
    }
    let mut url = Url::parse(&format!("cookie://{}", host.replace(' ', "%20"))).ok()?;
    // Chromium accepts escaped spaces in debugger cookie hosts. The URL
    // parser only preserves them in opaque hosts, which are never requested.
    let host = url.host_str()?.to_ascii_lowercase();
    if !host.contains("%20") {
        return None;
    }
    url.set_host(Some(&host)).ok()?;
    Some(url)
}

impl SetCookie {
    fn sanitize(self, now: ChromeTime) -> Result<CookieRow, CookieError> {
        let CookieFields { url, mut domain, path, mut secure, http_only, same_site, expires, priority,
            source_scheme, source_port, partition_key } = self.fields;
        if url.is_empty() && domain.is_empty() { return Err(invalid("At least one of the url or domain needs to be specified")); }
        let source = if url.is_empty() { None } else {
            let source = http_url(&url);
            let scheme = source.as_ref().map(Url::scheme)
                .or_else(|| url.trim_ascii().split_once(':').map(|(scheme, _)| scheme));
            match scheme {
                Some(scheme) if scheme.eq_ignore_ascii_case("https") => secure = true,
                Some(scheme) if scheme.eq_ignore_ascii_case("http") => {}
                _ => return Err(invalid("URL must have scheme http or https")),
            }
            if domain.is_empty() {
                domain = source.as_ref().and_then(Url::host_str).ok_or_else(|| invalid("Sanitizing cookie failed"))?.to_owned();
            }
            source
        };
        let sanitized = || invalid("Sanitizing cookie failed");
        let origin = debugger_origin(&domain, secure).ok_or_else(sanitized)?;
        let partition_key = partition_key.filter(|key| !key.top_level_site.is_empty()).map(|key| {
            let top_level_site = key.site()
                .ok_or_else(|| invalid("Deserializing cookie partition key failed"))?;
            Ok(PartitionKey { top_level_site, has_cross_site_ancestor: key.has_cross_site_ancestor })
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
        Ok((&cookie).into())
    }
}

impl Operation {
    /// Validate all cookie parameters before allowing any mutation.
    ///
    /// # Errors
    /// Reject invalid fields, unsupported browser contexts and oversized commands.
    pub fn decode(method: CookieMethod, target: CookieTarget, message: &[u8]) -> Result<Self, CookieError> {
        if message.len() > MAX_COOKIE_MANAGEMENT_REQUEST { return Err(invalid("Cookie command exceeds the request limit")); }
        let mut message: Value = serde_json_lenient::from_slice(message).map_err(|_| invalid("Invalid parameters"))?;
        let params_value = message.as_object_mut().and_then(|message| message.remove("params")).unwrap_or_else(|| Value::Object(Default::default()));
        if matches!(method, CookieMethod::StorageGet | CookieMethod::StorageSet | CookieMethod::StorageClear)
            && let Some(id) = params_value.get("browserContextId") {
            let id = id.as_str().ok_or_else(|| invalid("Invalid parameters"))?;
            return Err(if target == CookieTarget::Browser { invalid(format!("Failed to find browser context for id {id}")) }
                else { invalid("browserContextId is only allowed for Browser target") });
        }
        match method {
            CookieMethod::GetAll | CookieMethod::StorageGet => Ok(Self::All),
            CookieMethod::Clear | CookieMethod::StorageClear => Ok(Self::Delete(None)),
            CookieMethod::Set | CookieMethod::SetMany | CookieMethod::StorageSet => {
                let single = matches!(method, CookieMethod::Set);
                let cookies = if single { vec![params::<SetCookie>(params_value)?] } else { params::<SetCookies>(params_value)?.cookies };
                let cookies = cookies.into_iter().map(|cookie| cookie.sanitize(ChromeTime::from_system_time(SystemTime::now())))
                    .collect::<Result<_, _>>()
                    .map_err(|error| if single { error } else { invalid("Invalid cookie fields") })?;
                let operation = Self::Set { cookies, single };
                if serde_json_lenient::to_vec(&operation).map_err(|_| CookieError::StoreUnavailable)?.len() > MAX_COOKIE_MANAGEMENT_REQUEST {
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

    /// Execute an operation on the browser's cookie jar.
    ///
    /// # Errors
    /// Reject invalid serialized cookie fields.
    pub fn execute_local(self, jar: &mut cookies::CookieJar) -> io::Result<Reply> {
        Ok(match self {
            Self::All => Reply::All(jar.inspect().iter().map(CookieRow::from).collect()),
            Self::Set { cookies, single } => {
                let mut included = true;
                for row in cookies {
                    included &= jar.set_debugger_cookie(row.try_into()?);
                }
                if single { Reply::Success(included) } else { Reply::Done }
            }
            Self::Receive { url, values } => {
                for value in values { jar.set_from_navigation(&url, &value); }
                Reply::Done
            }
            Self::Delete(filter) => {
                jar.delete_matching(usize::MAX, |cookie| filter.as_ref().is_none_or(|filter| filter.matches(cookie)));
                Reply::Done
            }
        })
    }
}

impl Reply {
    /// Convert a completed operation to a DevTools reply.
    ///
    /// # Errors
    /// Reject an invalid cookie row from the store.
    pub fn into_protocol(self) -> Result<CookieReply, CookieError> {
        Ok(match self {
            Self::All(rows) => CookieReply::Cookies(rows.into_iter().map(|row| CanonicalCookie::try_from(row).map(details))
                .collect::<io::Result<_>>().map_err(|_| CookieError::StoreUnavailable)?),
            Self::Success(included) => CookieReply::Success(included),
            Self::Done => CookieReply::Done,
        })
    }
}

fn details(cookie: CanonicalCookie) -> CookieDetails {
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

/// Collect cookies for the requested URLs under the currently inspected page's partition.
///
/// # Errors
/// Propagates errors from the cookie owner.
pub async fn get(
    page_url: &str, urls: &[String],
    mut lookup: impl AsyncFnMut(&Url, Option<PartitionKey>) -> io::Result<Vec<CanonicalCookie>>,
) -> io::Result<Vec<CookieDetails>> {
    let page_site = Url::parse(page_url).ok().and_then(|url| net_policy::site::SchemefulSite::of_url(&url));
    let mut unique = std::collections::BTreeMap::new();
    for url in urls {
        let Ok(parsed) = Url::parse(url) else { continue; };
        let destination = net_policy::site::SchemefulSite::of_url(&parsed);
        let partition = page_site.as_ref().map(|top| PartitionKey {
            top_level_site: format!("{}://{}", top.scheme(), top.host()), has_cross_site_ancestor: destination.as_ref() != Some(top),
        });
        for cookie in lookup(&parsed, partition).await? {
            let key = (cookie.name.clone(), cookie.domain.clone(), cookie.path.clone(), cookie.secure, cookie.partition_key.clone());
            unique.insert(key, cookie);
        }
    }
    Ok(unique.into_values().map(details).collect())
}

/// Read an inspected URL's cookies without updating their last access.
pub fn lookup(jar: &mut cookies::CookieJar, url: &Url, partition: Option<PartitionKey>) -> Vec<CanonicalCookie> {
    use cookies::{ContextType, CookieOptions, PartitionCollection};

    let options = CookieOptions {
        exclude_httponly: false, return_excluded_cookies: false, update_access_time: false, context: ContextType::SameSiteStrict,
    };
    let collection = partition.map_or(PartitionCollection::Empty, |key| PartitionCollection::One(Some(key)));
    jar.cookie_list(url, &options, collection).0.into_iter().map(|(cookie, _)| cookie).collect()
}
