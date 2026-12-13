//! Offline handoff of the appliance's Chromium device password store.
//!
//! ```no_run
//! use std::path::Path;
//! use profile_login_data::LoginData;
//!
//! # fn main() -> Result<(), profile_login_data::Error> {
//! let store = LoginData::open(Path::new("/profile"))?;
//! let has_login = store.password("https://example.test/", "example-user")?.is_some();
//! # let _ = has_login;
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::path::Path;

use profile_cookies::{ChromeTime, CookieCrypto};
use sqlite::engine::{Engine, EngineStatement};
use sqlite::sql_value::SqlValue;

const LOGIN_BY_REALM_AND_USER: &str = "SELECT id, password_value, date_password_modified FROM logins \
    WHERE signon_realm=?1 AND username_value=?2 AND scheme=0 AND blacklisted_by_user=0 \
    AND coalesce(federation_url, '')='' LIMIT 2";

/// A device password, kept out of diagnostic formatting.
pub struct Password(String);

impl fmt::Debug for Password {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Password([redacted])")
    }
}

impl Password {
    /// Access the decoded UTF-8 password.
    pub fn as_str(&self) -> &str { &self.0 }
}

#[derive(Debug)]
/// A failure accessing the existing device password store or one of its logins.
pub enum Error {
    MissingDatabase,
    Io(std::io::Error),
    UnsupportedSchema,
    Database(i32),
    AmbiguousLogin,
    MissingLogin,
    UnsupportedPassword,
    EmptyReplacement,
    InvalidModificationTime,
    ConcurrentChange,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingDatabase => formatter.write_str("the profile has no device Login Data database"),
            Self::Io(error) => write!(formatter, "cannot access device Login Data: {error}"),
            Self::UnsupportedSchema => formatter.write_str("unsupported device Login Data schema"),
            Self::Database(code) => write!(formatter, "device Login Data failed with SQLite code {code}"),
            Self::AmbiguousLogin => formatter.write_str("the realm and username match multiple logins"),
            Self::MissingLogin => formatter.write_str("the realm and username do not match a device login"),
            Self::UnsupportedPassword => formatter.write_str("the device login has an unsupported password value"),
            Self::EmptyReplacement => formatter.write_str("the replacement password is empty"),
            Self::InvalidModificationTime => formatter.write_str("the password modification time precedes the stored time"),
            Self::ConcurrentChange => formatter.write_str("the stored login changed during replacement"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

struct LoginRow {
    id: i64,
    ciphertext: Vec<u8>,
    modified: i64,
}

impl LoginRow {
    fn password(&self) -> Result<Password, Error> {
        CookieCrypto::posix().decrypt(&self.ciphertext).filter(|bytes| !bytes.is_empty())
            .and_then(|bytes| String::from_utf8(bytes).ok()).map(Password).ok_or(Error::UnsupportedPassword)
    }
}

/// An existing `Default/Login Data` database from Linux Hydrogen's basic device store.
/// The caller must own the profile exclusively for the duration of the handoff.
pub struct LoginData(Engine);

impl fmt::Debug for LoginData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("LoginData").finish_non_exhaustive()
    }
}

impl LoginData {
    /// Open schema version 43 of an existing device database without initializing or migrating it.
    ///
    /// # Errors
    /// Returns an error if the file is absent, inaccessible, a symlink or has unsupported metadata.
    pub fn open(profile: &Path) -> Result<Self, Error> {
        let path = profile.join("Default/Login Data");
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_file() => (),
            Ok(_) => return Err(Error::UnsupportedSchema),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(Error::MissingDatabase),
            Err(error) => return Err(Error::Io(error)),
        }
        let path = path.to_str().ok_or_else(|| Error::Io(std::io::Error::from(std::io::ErrorKind::InvalidInput)))?;
        let store = Self(Engine::open(path, false, false, false).map_err(Error::Database)?);
        let mut statement = store.prepare("SELECT value FROM meta WHERE key IN ('last_compatible_version', 'version') ORDER BY key", &[])?;
        for version in [b"40".as_slice(), b"43".as_slice()] {
            if !store.step(&mut statement)? || !matches!(statement.row.as_slice(), [SqlValue::Text(value)] if value == version) {
                return Err(Error::UnsupportedSchema);
            }
        }
        if store.step(&mut statement)? { return Err(Error::UnsupportedSchema); }
        Ok(store)
    }

    /// Look up one HTML password by exact sign-on realm and username.
    ///
    /// # Errors
    /// Returns an error if the lookup fails, is ambiguous or the matched password cannot be decoded.
    pub fn password(&self, signon_realm: &str, username: &str) -> Result<Option<Password>, Error> {
        self.login(signon_realm, username)?.map(|row| row.password()).transpose()
    }

    /// Replace a single existing basic-store password while retaining the rest of its record.
    ///
    /// # Errors
    /// Returns an error for an unreadable, missing, changed or ambiguous login, an empty replacement,
    /// an invalid modification time or a database write failure.
    pub fn replace_password(&self, signon_realm: &str, username: &str, password: &str, modified: ChromeTime) -> Result<(), Error> {
        if password.is_empty() { return Err(Error::EmptyReplacement); }
        let row = self.login(signon_realm, username)?.ok_or(Error::MissingLogin)?;
        let _ = row.password()?;
        let modified = modified.windows_epoch_micros();
        if modified <= 0 || modified < row.modified { return Err(Error::InvalidModificationTime); }
        let mut statement = self.prepare(
            "UPDATE logins SET password_value=?1, date_password_modified=?2 \
             WHERE id=?3 AND signon_realm=?4 AND username_value=?5 AND password_value=?6 AND date_password_modified=?7 \
             AND scheme=0 AND blacklisted_by_user=0 AND coalesce(federation_url, '')='' RETURNING id",
            &[
                SqlValue::Blob(CookieCrypto::posix().encrypt(password.as_bytes())), SqlValue::Integer(modified),
                SqlValue::Integer(row.id), text(signon_realm), text(username), SqlValue::Blob(row.ciphertext),
                SqlValue::Integer(row.modified),
            ],
        )?;
        if !self.step(&mut statement)? { return Err(Error::ConcurrentChange); }
        self.step(&mut statement)?;
        Ok(())
    }

    fn login(&self, signon_realm: &str, username: &str) -> Result<Option<LoginRow>, Error> {
        let mut statement = self.prepare(LOGIN_BY_REALM_AND_USER, &[text(signon_realm), text(username)])?;
        if !self.step(&mut statement)? { return Ok(None); }
        let [SqlValue::Integer(id), SqlValue::Blob(ciphertext), SqlValue::Integer(modified)] = statement.row.as_mut_slice() else {
            return Err(Error::UnsupportedPassword);
        };
        let row = LoginRow { id: *id, ciphertext: std::mem::take(ciphertext), modified: *modified };
        if self.step(&mut statement)? { return Err(Error::AmbiguousLogin); }
        Ok(Some(row))
    }

    fn prepare(&self, sql: &str, params: &[SqlValue]) -> Result<EngineStatement, Error> {
        let (mut statement, _) = self.0.prepare(sql).map_err(Error::Database)?;
        for (index, param) in params.iter().enumerate() {
            self.0.bind(&mut statement, index + 1, param);
        }
        Ok(statement)
    }

    fn step(&self, statement: &mut EngineStatement) -> Result<bool, Error> {
        self.0.step(statement).map_err(Error::Database)
    }
}

fn text(value: &str) -> SqlValue { SqlValue::Text(value.as_bytes().to_vec()) }
