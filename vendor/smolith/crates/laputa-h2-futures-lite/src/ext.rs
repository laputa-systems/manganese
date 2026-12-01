//! Extensions specific to the HTTP/2 protocol.

use crate::hpack::BytesStr;
use crate::StreamId;

use bytes::Bytes;
use std::fmt;

/// Represents the `:protocol` pseudo-header used by
/// the [Extended CONNECT Protocol].
///
/// [Extended CONNECT Protocol]: https://datatracker.ietf.org/doc/html/rfc8441#section-4
#[derive(Clone, Eq, PartialEq)]
pub struct Protocol {
    value: BytesStr,
}

impl Protocol {
    /// Converts a static string to a protocol name.
    pub const fn from_static(value: &'static str) -> Self {
        Self {
            value: BytesStr::from_static(value),
        }
    }

    /// Returns a str representation of the header.
    pub fn as_str(&self) -> &str {
        self.value.as_str()
    }

    pub(crate) fn try_from(bytes: Bytes) -> Result<Self, std::str::Utf8Error> {
        Ok(Self {
            value: BytesStr::try_from(bytes)?,
        })
    }
}

impl<'a> From<&'a str> for Protocol {
    fn from(value: &'a str) -> Self {
        Self {
            value: BytesStr::from(value),
        }
    }
}

impl AsRef<[u8]> for Protocol {
    fn as_ref(&self) -> &[u8] {
        self.value.as_ref()
    }
}

impl fmt::Debug for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.value.fmt(f)
    }
}

/// Priority carried in a request's first HEADERS frame.
///
/// The values are the RFC 7540 section 6.3 payload: a stream dependency, an
/// exclusive flag and the weight in its wire form, where 0 stands for a weight
/// of 1 and 255 for a weight of 256.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Priority {
    dependency: StreamId,
    weight: u8,
    exclusive: bool,
}

impl Priority {
    /// Builds a priority from its wire values.
    pub const fn new(dependency: StreamId, weight: u8, exclusive: bool) -> Self {
        Self { dependency, weight, exclusive }
    }

    /// The stream this one depends on.
    pub fn dependency(self) -> StreamId {
        self.dependency
    }

    /// The weight in wire form.
    pub fn weight(self) -> u8 {
        self.weight
    }

    /// Whether the dependency is exclusive.
    pub fn is_exclusive(self) -> bool {
        self.exclusive
    }
}
