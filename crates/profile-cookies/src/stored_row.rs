use std::fmt;

use crate::chrome_time::ChromeTime;
use crate::cookie::{CanonicalCookie, PartitionKey, Priority, SameSite, SourceScheme, SourceType};
use crate::cookie;
use crate::cookie_crypto::CookieCrypto;
use crate::cookie_crypto;

pub type RegistrableDomain = fn(&str) -> &str;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRow {
    pub creation_utc: i64,
    pub host_key: Vec<u8>,
    pub top_frame_site_key: Vec<u8>,
    pub name: Vec<u8>,
    pub value: Vec<u8>,
    pub encrypted_value: Vec<u8>,
    pub path: Vec<u8>,
    pub expires_utc: i64,
    pub is_secure: i64,
    pub is_httponly: i64,
    pub last_access_utc: i64,
    pub has_expires: i64,
    pub is_persistent: i64,
    pub priority: i64,
    pub samesite: i64,
    pub source_scheme: i64,
    pub source_port: i64,
    pub last_update_utc: i64,
    pub source_type: i64,
    pub has_cross_site_ancestor: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowProblem {
    ValuesInBothFields,
    NoCrypto,
    DecryptFailed,
    HashFailed,
    InvalidPartitionKey,
    InvalidPriority,
    NotUtf8,
}

impl fmt::Display for RowProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::ValuesInBothFields => "the row has both a plaintext and an encrypted value",
            Self::NoCrypto => "the row is encrypted but the store has no crypto",
            Self::DecryptFailed => "the encrypted value does not decrypt",
            Self::HashFailed => "the decrypted value does not start with the SHA-256 of its host key",
            Self::InvalidPartitionKey => "the top-frame site key is not a serialized schemeful site",
            Self::InvalidPriority => "the priority is not low, medium or high",
            Self::NotUtf8 => "a text column is not UTF-8",
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for RowProblem {}

const fn int_column(value: i64) -> i64 {
    value as i32 as i64
}

fn text(bytes: &[u8]) -> Result<String, RowProblem> {
    String::from_utf8(bytes.to_vec()).map_err(|_| RowProblem::NotUtf8)
}

fn is_schemeful_site(site: &[u8], registrable_domain: RegistrableDomain) -> bool {
    let Ok(site) = std::str::from_utf8(site) else { return false };
    let Some((scheme, host)) = site.split_once("://") else { return false };
    if scheme == "file" && host.is_empty() {
        return true;
    }
    if !matches!(scheme, "http" | "https" | "file" | "ftp" | "ws" | "wss") || host.is_empty() || host != host.to_ascii_lowercase() {
        return false;
    }
    if let Some(literal) = host.strip_prefix('[') {
        return literal.strip_suffix(']').is_some_and(|inner| !inner.is_empty() && !inner.contains(']'));
    }
    if host.contains([':', '/', '?', '#', '@', '\\']) || host.starts_with('.') {
        return false;
    }
    let registrable = registrable_domain(host);
    registrable.is_empty() || registrable == host
}

impl StoredRow {
    pub fn from_cookie(cookie: &CanonicalCookie, crypto: Option<&CookieCrypto>) -> Self {
        let (value, encrypted_value) = match crypto {
            Some(crypto) => {
                let mut plaintext = cookie_crypto::domain_hash(cookie.domain.as_bytes()).to_vec();
                plaintext.extend_from_slice(cookie.value.as_bytes());
                (Vec::new(), crypto.encrypt(&plaintext))
            }
            None => (cookie.value.as_bytes().to_vec(), Vec::new()),
        };
        let persistent = i64::from(cookie.is_persistent());
        Self {
            creation_utc: cookie.creation.windows_epoch_micros(),
            host_key: cookie.domain.as_bytes().to_vec(),
            top_frame_site_key: cookie.partition_key.as_ref().map_or_else(Vec::new, |key| key.top_level_site.as_bytes().to_vec()),
            name: cookie.name.as_bytes().to_vec(),
            value,
            encrypted_value,
            path: cookie.path.as_bytes().to_vec(),
            expires_utc: cookie.expiry.windows_epoch_micros(),
            is_secure: i64::from(cookie.secure),
            is_httponly: i64::from(cookie.http_only),
            last_access_utc: cookie.last_access.windows_epoch_micros(),
            has_expires: persistent,
            is_persistent: persistent,
            priority: cookie.priority.to_db(),
            samesite: cookie.same_site.to_db(),
            source_scheme: cookie.source_scheme.to_db(),
            source_port: i64::from(cookie.source_port),
            last_update_utc: cookie.last_update.windows_epoch_micros(),
            source_type: cookie.source_type.to_db(),
            has_cross_site_ancestor: i64::from(cookie.partition_key.as_ref().is_none_or(|key| key.has_cross_site_ancestor)),
        }
    }

    pub fn to_cookie(&self, crypto: Option<&CookieCrypto>, registrable_domain: RegistrableDomain) -> Result<CanonicalCookie, RowProblem> {
        if !self.value.is_empty() && !self.encrypted_value.is_empty() {
            return Err(RowProblem::ValuesInBothFields);
        }
        let value = if self.encrypted_value.is_empty() {
            self.value.clone()
        } else {
            let crypto = crypto.ok_or(RowProblem::NoCrypto)?;
            let plaintext = crypto.decrypt(&self.encrypted_value).ok_or(RowProblem::DecryptFailed)?;
            let hash = cookie_crypto::domain_hash(&self.host_key);
            plaintext.strip_prefix(hash.as_slice()).ok_or(RowProblem::HashFailed)?.to_vec()
        };
        let partition_key = if self.top_frame_site_key.is_empty() {
            None
        } else if is_schemeful_site(&self.top_frame_site_key, registrable_domain) {
            Some(PartitionKey { top_level_site: text(&self.top_frame_site_key)?, has_cross_site_ancestor: self.has_cross_site_ancestor != 0 })
        } else {
            return Err(RowProblem::InvalidPartitionKey);
        };
        Ok(CanonicalCookie {
            name: text(&self.name)?,
            value: text(&value)?,
            domain: text(&self.host_key)?,
            path: text(&self.path)?,
            creation: ChromeTime::from_windows_epoch_micros(self.creation_utc),
            expiry: ChromeTime::from_windows_epoch_micros(self.expires_utc),
            last_access: ChromeTime::from_windows_epoch_micros(self.last_access_utc),
            last_update: ChromeTime::from_windows_epoch_micros(self.last_update_utc),
            secure: self.is_secure != 0,
            http_only: self.is_httponly != 0,
            same_site: SameSite::from_db(int_column(self.samesite)),
            priority: Priority::from_db(int_column(self.priority)).ok_or(RowProblem::InvalidPriority)?,
            partition_key,
            source_scheme: SourceScheme::from_db(int_column(self.source_scheme)),
            source_port: cookie::validate_source_port(int_column(self.source_port)),
            source_type: SourceType::from_db(int_column(self.source_type)),
        })
    }
}
