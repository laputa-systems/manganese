//! Chromium Mojo interface version query messages.

use crate::{Error, Message, Nullability, StructVersion, u32_at};

pub const RUN: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Run {
    QueryVersion,
    FlushForTesting,
    Version(u32),
    Unsupported,
}

impl Run {
    /// Decodes a Run request or its response on an interface-control endpoint.
    ///
    /// # Errors
    /// Rejects other methods, inconsistent flags and malformed control payloads.
    pub fn decode(message: &Message<'_>) -> Result<Self, Error> {
        let header = message.header();
        if header.name != RUN {
            return Err(Error::Method);
        }
        let mut payload = message.validator(0);
        let params = payload.claim_struct(0, &[StructVersion { version: 0, size: 24 }])?;
        let size = u32_at(params, 8)?;
        let tag = u32_at(params, 12)?;
        match (header.flags & 3, size, tag) {
            (1, 0, _) => Err(Error::UnionTag),
            (1, _, 0 | 1) => {
                let query = payload.pointer(16, Nullability::Required)?.ok_or(Error::Pointer)?;
                payload.claim_struct(query, &[StructVersion { version: 0, size: 8 }])?;
                if tag == 0 { Ok(Self::QueryVersion) } else { Ok(Self::FlushForTesting) }
            }
            (2, 0, _) => Ok(Self::Unsupported),
            (2, _, 0) => {
                let result = payload.pointer(16, Nullability::Required)?.ok_or(Error::Pointer)?;
                let result = payload.claim_struct(result, &[StructVersion { version: 0, size: 16 }])?;
                Ok(Self::Version(u32_at(result, 8)?))
            }
            (1 | 2, _, _) => Err(Error::UnionTag),
            _ => Err(Error::ResponseFlags),
        }
    }
}
