//! A reader and writer for Chromium's `Default/Preferences` file.
//!
//! The file is one JSON object. [`Preferences::load`] reads it from a profile directory, exposes
//! the appliance's nested `adblock.enabled` flag as an explicit [`Adblock`] state without
//! coercing an absent or wrongly typed value, and keeps every other key and value in the
//! document, including keys this crate does not interpret. [`Preferences::save`] writes the
//! document to a temporary sibling, flushes it, renames it over the target and fsyncs the
//! directory, so a reader never observes a partly written file and the target keeps its
//! permissions.
//!
//! The target is replaced as a path: a symlink at `Default/Preferences` is replaced by the new
//! regular file rather than followed, while its permissions are taken from the file it currently
//! resolves to. The campaign target is `x86_64-unknown-linux-musl`.
//!
//! The accepted JSON stack keeps objects in a `BTreeMap` and its writer emits keys in sorted
//! order, the order Chromium's `base::Value::Dict` uses. Key order is therefore stable without
//! the stack's `preserve_order` feature, and every key and value is preserved semantically.
//!
//! ```no_run
//! use std::path::Path;
//!
//! use profile_preferences::{Adblock, Preferences};
//!
//! # fn main() -> Result<(), profile_preferences::Error> {
//! let mut preferences = Preferences::load(Path::new("/profile"))?;
//! assert!(matches!(preferences.adblock(), Adblock::Missing | Adblock::Enabled(_)));
//! preferences.set_adblock(true)?;
//! preferences.save()?;
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json_lenient::{Map, Value};

/// The path of the Preferences file inside a profile directory.
pub const PREFERENCES_PATH: &str = "Default/Preferences";

/// The Preferences file inside `profile`.
pub fn preferences_path(profile: &Path) -> PathBuf {
    profile.join(PREFERENCES_PATH)
}

/// The JSON type a value has, for reporting a value that is not the expected one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

impl ValueKind {
    pub fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Bool,
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(_) => Self::Array,
            Value::Object(_) => Self::Object,
        }
    }
}

impl fmt::Display for ValueKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Null => "null",
            Self::Bool => "boolean",
            Self::Number => "number",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
        })
    }
}

/// The appliance's nested `adblock.enabled` flag, without collapsing absence into `false`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adblock {
    /// The `adblock` object or its `enabled` key is absent.
    Missing,
    /// `adblock.enabled` is a JSON boolean.
    Enabled(bool),
    /// `adblock` or `adblock.enabled` is present with another JSON type.
    WrongType { field: &'static str, found: ValueKind },
}

impl fmt::Display for Adblock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => formatter.write_str("missing"),
            Self::Enabled(true) => formatter.write_str("enabled"),
            Self::Enabled(false) => formatter.write_str("disabled"),
            Self::WrongType { field, found } => write!(formatter, "{field} is a JSON {found}, not a boolean"),
        }
    }
}

/// A malformed, non-object or unreadable profile JSON document, or a failed save.
#[derive(Debug)]
pub enum Error {
    Io { path: PathBuf, source: io::Error },
    Json { path: PathBuf, source: serde_json_lenient::Error },
    NotObject { path: PathBuf, found: ValueKind },
    AdblockNotObject { found: ValueKind },
    HttpAllowanceNotObject { field: &'static str, found: ValueKind },
    InvalidHttpAllowance,
    Serialize(serde_json_lenient::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Json { path, source } => write!(formatter, "{} is not valid JSON: {source}", path.display()),
            Self::NotObject { path, found } => write!(formatter, "{} holds a JSON {found}, not an object", path.display()),
            Self::AdblockNotObject { found } => write!(formatter, "adblock holds a JSON {found}, not an object"),
            Self::HttpAllowanceNotObject { field, found } => write!(formatter, "{field} holds a JSON {found}, not an object"),
            Self::InvalidHttpAllowance => formatter.write_str("the HTTP allowance has an invalid host or time"),
            Self::Serialize(source) => write!(formatter, "the profile document does not serialize: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::Serialize(source) => Some(source),
            Self::NotObject { .. } | Self::AdblockNotObject { .. } | Self::HttpAllowanceNotObject { .. } | Self::InvalidHttpAllowance => None,
        }
    }
}

mod http_allowance;
mod local_state;

#[doc(inline)]
pub use local_state::LocalState;

/// A Preferences document loaded from one profile.
#[derive(Debug)]
pub struct Preferences {
    path: PathBuf,
    document: Map<String, Value>,
}

impl Preferences {
    /// Load `profile`'s `Default/Preferences`.
    ///
    /// An absent file is an empty object, as appliance contract 5.1 treats it. An existing but
    /// empty file is malformed JSON and is reported as [`Error::Json`], never replaced silently.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the file cannot be read, [`Error::Json`] when its bytes are not
    /// JSON, and [`Error::NotObject`] when the JSON document is not an object.
    pub fn load(profile: &Path) -> Result<Self, Error> {
        Self::load_file(preferences_path(profile))
    }

    /// Load a Preferences file at an explicit path.
    fn load_file(path: impl Into<PathBuf>) -> Result<Self, Error> {
        let path = path.into();
        let document = load_document(&path)?.unwrap_or_default();
        Ok(Self { path, document })
    }

    /// Every key and value in the document, as Chromium keeps it.
    pub fn document(&self) -> &Map<String, Value> {
        &self.document
    }

    /// Chromium's cookie controls mode 1 blocks third-party cookies in an ordinary profile.
    pub fn blocks_third_party_cookies(&self) -> bool {
        self.document.get("profile").and_then(|profile| profile.get("cookie_controls_mode"))
            .and_then(Value::as_i64) == Some(1)
    }

    /// The nested `adblock.enabled` flag, or the reason it is not a boolean.
    pub fn adblock(&self) -> Adblock {
        match self.document.get("adblock") {
            None => Adblock::Missing,
            Some(Value::Object(adblock)) => match adblock.get("enabled") {
                None => Adblock::Missing,
                Some(Value::Bool(enabled)) => Adblock::Enabled(*enabled),
                Some(value) => Adblock::WrongType { field: "adblock.enabled", found: ValueKind::of(value) },
            },
            Some(value) => Adblock::WrongType { field: "adblock", found: ValueKind::of(value) },
        }
    }

    /// Set `adblock.enabled`, keeping every other key and the other keys of `adblock`.
    ///
    /// A non-object `adblock` value is reported instead of discarded.
    ///
    /// # Errors
    ///
    /// Returns [`Error::AdblockNotObject`] and changes nothing when `adblock` is not an object.
    pub fn set_adblock(&mut self, enabled: bool) -> Result<(), Error> {
        match self.document.get_mut("adblock") {
            None => {
                let mut adblock = Map::new();
                adblock.insert("enabled".to_string(), Value::Bool(enabled));
                self.document.insert("adblock".to_string(), Value::Object(adblock));
            }
            Some(Value::Object(adblock)) => {
                adblock.insert("enabled".to_string(), Value::Bool(enabled));
            }
            Some(value) => return Err(Error::AdblockNotObject { found: ValueKind::of(value) }),
        }
        Ok(())
    }

    /// Write the document by staging a temporary sibling and committing it over the target.
    ///
    /// # Errors
    ///
    /// Returns an error from [`Preferences::stage`] or [`StagedPreferences::commit`].
    pub fn save(&self) -> Result<(), Error> {
        self.stage()?.commit()
    }

    /// Write and fsync a temporary sibling of the target without renaming it.
    ///
    /// The original file stays untouched until [`StagedPreferences::commit`], so a process that
    /// stops here leaves the profile readable by both Hydrogen and Manganese.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Serialize`] if the document cannot be written as JSON and [`Error::Io`]
    /// if the temporary file cannot be created, written or fsynced.
    pub fn stage(&self) -> Result<StagedPreferences, Error> {
        stage_document(&self.path, &self.document)
    }
}

fn load_document(path: &Path) -> Result<Option<Map<String, Value>>, Error> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(Error::Io { path: path.to_owned(), source }),
    };
    match serde_json_lenient::from_slice(&bytes).map_err(|source| Error::Json { path: path.to_owned(), source })? {
        Value::Object(document) => Ok(Some(document)),
        value => Err(Error::NotObject { path: path.to_owned(), found: ValueKind::of(&value) }),
    }
}

fn stage_document(path: &Path, document: &Map<String, Value>) -> Result<StagedPreferences, Error> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let bytes = serde_json_lenient::to_vec(document).map_err(Error::Serialize)?;
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("Preferences");
    let temporary = directory.join(format!(".{name}.tmp.{}.{}", std::process::id(), TEMPORARY.fetch_add(1, Ordering::Relaxed)));
    let permissions = fs::metadata(path).ok().filter(|metadata| metadata.is_file()).map(|metadata| metadata.permissions());
    let mut file = OpenOptions::new().write(true).create_new(true)
        .mode(permissions.as_ref().map_or(0o600, |permissions| permissions.mode() & 0o777))
        .open(&temporary).map_err(|source| Error::Io { path: temporary.clone(), source })?;
    let staged = (|| -> io::Result<()> {
        file.write_all(&bytes)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.flush()?;
        file.sync_all()
    })();
    if let Err(source) = staged {
        let _ = fs::remove_file(&temporary);
        return Err(Error::Io { path: temporary, source });
    }
    Ok(StagedPreferences { temporary, target: path.to_owned(), directory })
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// A temporary Preferences file that becomes the target when committed.
#[must_use = "a staged Preferences file leaks its temporary file unless committed"]
#[derive(Debug)]
pub struct StagedPreferences {
    temporary: PathBuf,
    target: PathBuf,
    directory: PathBuf,
}

impl StagedPreferences {
    /// The temporary sibling that holds the new document.
    pub fn temporary_path(&self) -> &Path {
        &self.temporary
    }

    /// Rename the temporary file over the target and fsync the directory.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] if the rename or the directory fsync fails. A failed rename removes
    /// the temporary file; a failed fsync leaves the renamed target in place.
    pub fn commit(self) -> Result<(), Error> {
        if let Err(source) = fs::rename(&self.temporary, &self.target) {
            let _ = fs::remove_file(&self.temporary);
            return Err(Error::Io { path: self.target, source });
        }
        File::open(&self.directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|source| Error::Io { path: self.directory, source })
    }
}
