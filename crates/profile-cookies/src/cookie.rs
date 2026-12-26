use crate::chrome_time::ChromeTime;

pub const PORT_UNSPECIFIED: i32 = -1;
pub const PORT_INVALID: i32 = -2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SameSite {
    Unspecified,
    NoRestriction,
    Lax,
    Strict,
}

impl SameSite {
    pub const fn to_db(self) -> i64 {
        match self {
            Self::Unspecified => -1,
            Self::NoRestriction => 0,
            Self::Lax => 1,
            Self::Strict => 2,
        }
    }

    pub const fn from_db(value: i64) -> Self {
        match value {
            0 => Self::NoRestriction,
            1 => Self::Lax,
            2 => Self::Strict,
            _ => Self::Unspecified,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Low,
    Medium,
    High,
}

impl Priority {
    pub const fn to_db(self) -> i64 {
        match self {
            Self::Low => 0,
            Self::Medium => 1,
            Self::High => 2,
        }
    }

    pub const fn from_db(value: i64) -> Option<Self> {
        match value {
            0 => Some(Self::Low),
            1 => Some(Self::Medium),
            2 => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceScheme {
    Unset,
    NonSecure,
    Secure,
}

impl SourceScheme {
    pub const fn to_db(self) -> i64 {
        match self {
            Self::Unset => 0,
            Self::NonSecure => 1,
            Self::Secure => 2,
        }
    }

    pub const fn from_db(value: i64) -> Self {
        match value {
            1 => Self::NonSecure,
            2 => Self::Secure,
            _ => Self::Unset,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceType {
    Http,
    Script,
    Other,
}

impl SourceType {
    pub const fn to_db(self) -> i64 {
        match self {
            Self::Http => 1,
            Self::Script => 2,
            Self::Other => 3,
        }
    }

    pub const fn from_db(value: i64) -> Self {
        match value {
            1 => Self::Http,
            2 => Self::Script,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartitionKey {
    pub top_level_site: String,
    pub has_cross_site_ancestor: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CanonicalCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub creation: ChromeTime,
    pub expiry: ChromeTime,
    pub last_access: ChromeTime,
    pub last_update: ChromeTime,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    pub priority: Priority,
    pub partition_key: Option<PartitionKey>,
    pub source_scheme: SourceScheme,
    pub source_port: i32,
    pub source_type: SourceType,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UniqueKey {
    pub partition_key: Option<PartitionKey>,
    pub name: String,
    pub domain: String,
    pub path: String,
    pub source_scheme: SourceScheme,
    pub source_port: i32,
}

impl CanonicalCookie {
    pub const fn is_persistent(&self) -> bool {
        !self.expiry.is_null()
    }

    pub fn strictly_unique_key(&self) -> UniqueKey {
        UniqueKey {
            partition_key: self.partition_key.clone(),
            name: self.name.clone(),
            domain: self.domain.clone(),
            path: self.path.clone(),
            source_scheme: self.source_scheme,
            source_port: self.source_port,
        }
    }
}

#[cfg(feature = "storage")]
pub const fn validate_source_port(port: i64) -> i32 {
    if (port >= 0 && port <= 65535) || port == PORT_UNSPECIFIED as i64 { port as i32 } else { PORT_INVALID }
}
