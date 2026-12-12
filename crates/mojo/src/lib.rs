//! Borrowed Mojo bindings messages carried in an ipcz parcel.
//!
//! Header layout adapted from Chromium's Rust mojom_value_parser. See
//! boxes/mojo/README.md for provenance.
//!
//! ```
//! # fn main() -> Result<(), mojo::Error> {
//! use mojo::{Message, OutgoingHeader};
//!
//! let header = OutgoingHeader {
//!     interface_id: 0, name: 7, flags: 0, trace_nonce: 0,
//!     request_id: 0, creation_ticks_us: 0,
//! };
//! let payload = [8, 0, 0, 0, 0, 0, 0, 0];
//! let wire = header.encode(&payload, &[])?;
//! assert_eq!(Message::decode(&wire)?.payload(), payload);
//! # Ok(())
//! # }
//! ```

use std::fmt::{self, Display, Formatter};
use std::ops::Range;

pub mod control;
pub mod viz;

const VERSION_SIZES: [usize; 4] = [24, 32, 48, 56];
const RESPONSE_FLAGS: u32 = 3;
const INVALID_ID: u32 = u32::MAX;

/// A rejected Mojo envelope, object or capability claim.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    Extent,
    Alignment,
    VersionSize,
    ResponseFlags,
    Pointer,
    InterfaceId,
    HandleIndex,
    Recursion,
    Method,
    UnionTag,
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Extent => "invalid Mojo wire extent",
            Self::Alignment => "misaligned Mojo object or payload",
            Self::VersionSize => "Mojo struct size disagrees with its version",
            Self::ResponseFlags => "invalid Mojo request or response flags",
            Self::Pointer => "invalid Mojo relative pointer",
            Self::InterfaceId => "reserved associated Mojo interface ID",
            Self::HandleIndex => "invalid or previously claimed Mojo handle index",
            Self::Recursion => "Mojo object recursion limit exceeded",
            Self::Method => "unsupported Mojo message ordinal for this endpoint",
            Self::UnionTag => "invalid Mojo union tag or null encoding",
        })
    }
}

impl std::error::Error for Error {}

fn read<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], Error> {
    let end = offset.checked_add(N).ok_or(Error::Extent)?;
    bytes.get(offset..end).ok_or(Error::Extent)?
        .try_into().map_err(|_| Error::Extent)
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(read(bytes, offset)?))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(read(bytes, offset)?))
}

fn pointer(bytes: &[u8], field: usize) -> Result<Option<usize>, Error> {
    let distance = u64_at(bytes, field)?;
    if distance == 0 {
        return Ok(None);
    }
    let distance = u32::try_from(distance).map_err(|_| Error::Pointer)?;
    Ok(Some(field.checked_add(distance as usize).ok_or(Error::Pointer)?))
}

fn extent(bytes: &[u8], start: usize, size: usize) -> Result<Range<usize>, Error> {
    let end = start.checked_add(size).ok_or(Error::Extent)?;
    if size == 0 || end > bytes.len() {
        return Err(Error::Extent);
    }
    Ok(start..end)
}

fn aligned(start: usize) -> Result<(), Error> {
    if start % 8 != 0 {
        return Err(Error::Alignment);
    }
    Ok(())
}

fn array(bytes: &[u8], start: usize, element_size: usize) -> Result<(Range<usize>, Range<usize>), Error> {
    extent(bytes, start, 8)?;
    let size = u32_at(bytes, start)? as usize;
    let count = u32_at(bytes, start + 4)? as usize;
    let storage = count.checked_mul(element_size).ok_or(Error::Extent)?;
    let whole = extent(bytes, start, size)?;
    let items = extent(bytes, start, storage.checked_add(8).ok_or(Error::Extent)?)?;
    if items.end > whole.end {
        return Err(Error::Extent);
    }
    Ok((whole, start + 8..items.end))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    pub version: u32,
    pub interface_id: u32,
    pub name: u32,
    pub flags: u32,
    pub trace_nonce: u32,
    pub request_id: Option<u64>,
    pub creation_ticks_us: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Message<'a> {
    bytes: &'a [u8],
    header: Header,
    payload: Range<usize>,
    interface_ids: &'a [u8],
}

impl<'a> Message<'a> {
    /// Validates the message envelope. Use the receiving method's schema to validate its payload.
    ///
    /// # Errors
    /// Rejects inconsistent version sizes, incompatible flags and invalid envelope pointers or IDs.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, Error> {
        let size = u32_at(bytes, 0)? as usize;
        let version = u32_at(bytes, 4)?;
        extent(bytes, 0, size)?;
        let version_size = VERSION_SIZES.get(version as usize);
        if match version_size {
            Some(expected) => size != *expected,
            None => size < VERSION_SIZES[3],
        } {
            return Err(Error::VersionSize);
        }
        let flags = u32_at(bytes, 16)?;
        let response = flags & RESPONSE_FLAGS;
        if (version == 0 && response != 0) || response == RESPONSE_FLAGS {
            return Err(Error::ResponseFlags);
        }
        let header = Header {
            version,
            interface_id: u32_at(bytes, 8)?,
            name: u32_at(bytes, 12)?,
            flags,
            trace_nonce: u32_at(bytes, 20)?,
            request_id: (version >= 1).then(|| u64_at(bytes, 24)).transpose()?,
            creation_ticks_us: (version >= 3)
                .then(|| read(bytes, 48).map(i64::from_le_bytes)).transpose()?,
        };
        let (payload, interface_ids) = if version >= 2 {
            let start = pointer(bytes, 32)?.ok_or(Error::Pointer)?;
            if start < size || start >= bytes.len() {
                return Err(Error::Pointer);
            }
            match pointer(bytes, 40)? {
                Some(ids) if ids > start => {
                    aligned(ids)?;
                    let (_, items) = array(bytes, ids, 4)?;
                    let list = &bytes[items];
                    if ids_from_bytes(list).any(|id| id == 0 || id == INVALID_ID) {
                        return Err(Error::InterfaceId);
                    }
                    (start..ids, list)
                }
                Some(_) => return Err(Error::Pointer),
                None => (start..bytes.len(), &bytes[..0]),
            }
        } else {
            (size..bytes.len(), &bytes[..0])
        };
        Ok(Self { bytes, header, payload, interface_ids })
    }

    pub fn header(&self) -> Header {
        self.header
    }

    pub fn wire_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn payload(&self) -> &'a [u8] {
        &self.bytes[self.payload.clone()]
    }

    pub fn interface_ids(&self) -> impl ExactSizeIterator<Item = u32> + use<'a> {
        ids_from_bytes(self.interface_ids)
    }

    /// Starts schema-directed validation with the number of handles received beside the parcel.
    pub fn validator(&self, attached_handles: u32) -> PayloadValidator<'a> {
        PayloadValidator {
            data: self.payload(),
            origin: self.payload.start,
            claimed: 0,
            handles: HandleClaims::new(attached_handles, (self.interface_ids.len() / 4) as u32),
            depth: 0,
        }
    }
}

fn ids_from_bytes(bytes: &[u8]) -> impl ExactSizeIterator<Item = u32> + '_ {
    bytes.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutgoingHeader {
    pub interface_id: u32,
    pub name: u32,
    pub flags: u32,
    pub trace_nonce: u32,
    pub request_id: u64,
    pub creation_ticks_us: i64,
}

impl OutgoingHeader {
    /// Serializes a version 3 header, a caller-encoded Mojom payload and its associated IDs.
    ///
    /// # Errors
    /// Rejects incompatible flags, invalid IDs, empty or unaligned payloads and
    /// messages that cannot fit in a 32-bit wire extent or be allocated.
    pub fn encode(self, payload: &[u8], interface_ids: &[u32]) -> Result<Vec<u8>, Error> {
        if self.flags & RESPONSE_FLAGS == RESPONSE_FLAGS {
            return Err(Error::ResponseFlags);
        }
        if payload.is_empty() {
            return Err(Error::Extent);
        }
        aligned(payload.len())?;
        if interface_ids.iter().any(|&id| id == 0 || id == INVALID_ID) {
            return Err(Error::InterfaceId);
        }
        let header_size = VERSION_SIZES[3];
        let payload_end = header_size.checked_add(payload.len()).ok_or(Error::Extent)?;
        let ids_size = if interface_ids.is_empty() {
            0
        } else {
            interface_ids.len().checked_mul(4).and_then(|size| size.checked_add(8))
                .ok_or(Error::Extent)?
        };
        let padded_ids_size = ids_size.checked_next_multiple_of(8).ok_or(Error::Extent)?;
        let total = payload_end.checked_add(padded_ids_size).ok_or(Error::Extent)?;
        u32::try_from(total).map_err(|_| Error::Extent)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(total).map_err(|_| Error::Extent)?;
        for word in [header_size as u32, 3, self.interface_id, self.name, self.flags, self.trace_nonce] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(&self.request_id.to_le_bytes());
        bytes.extend_from_slice(&((header_size - 32) as u64).to_le_bytes());
        let ids_distance = if interface_ids.is_empty() { 0 } else { (payload_end - 40) as u64 };
        bytes.extend_from_slice(&ids_distance.to_le_bytes());
        bytes.extend_from_slice(&self.creation_ticks_us.to_le_bytes());
        bytes.extend_from_slice(payload);
        if !interface_ids.is_empty() {
            bytes.extend_from_slice(&(ids_size as u32).to_le_bytes());
            bytes.extend_from_slice(&(interface_ids.len() as u32).to_le_bytes());
            for &id in interface_ids {
                bytes.extend_from_slice(&id.to_le_bytes());
            }
            bytes.resize(total, 0);
        }
        Ok(bytes)
    }
}

#[derive(Debug)]
struct HandleRange {
    next: u32,
    count: u32,
}

impl HandleRange {
    fn new(count: u32) -> Self {
        Self { next: 0, count }
    }

    fn claim(&mut self, index: u32, nullable: bool) -> Result<Option<u32>, Error> {
        if index == INVALID_ID {
            return if nullable { Ok(None) } else { Err(Error::HandleIndex) };
        }
        if index < self.next || index >= self.count {
            return Err(Error::HandleIndex);
        }
        self.next = index + 1;
        Ok(Some(index))
    }
}

/// The two independent handle tables carried by an incoming message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandleKind {
    Attached,
    Associated,
}

/// Whether a schema accepts the null encoding for an object or handle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Nullability {
    Required,
    Nullable,
}

/// Tracks encoded indices without taking ownership of the caller's capabilities.
#[derive(Debug)]
pub struct HandleClaims {
    attached: HandleRange,
    associated: HandleRange,
}

impl HandleClaims {
    pub fn new(attached: u32, associated: u32) -> Self {
        Self { attached: HandleRange::new(attached), associated: HandleRange::new(associated) }
    }

    /// Claims one index in the specified table.
    ///
    /// # Errors
    /// Rejects out-of-range indices, earlier indices, and null at a required field.
    pub fn claim(&mut self, kind: HandleKind, index: u32, nullability: Nullability) -> Result<Option<u32>, Error> {
        let range = match kind {
            HandleKind::Attached => &mut self.attached,
            HandleKind::Associated => &mut self.associated,
        };
        range.claim(index, nullability == Nullability::Nullable)
    }
}

/// Tracks schema-directed Mojo object traversal and encoded handle claims.
#[derive(Debug)]
pub struct PayloadValidator<'a> {
    data: &'a [u8],
    origin: usize,
    claimed: usize,
    handles: HandleClaims,
    depth: u32,
}

/// A struct header's expected wire extent at a particular version, in ascending version order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StructVersion {
    pub version: u32,
    pub size: u32,
}

impl<'a> PayloadValidator<'a> {
    fn claim(&mut self, range: Range<usize>) -> Result<(), Error> {
        if range.start < self.claimed {
            return Err(Error::Extent);
        }
        self.claimed = range.end;
        Ok(())
    }

    /// Resolves a pointer field at the given payload-relative offset.
    ///
    /// # Errors
    /// Rejects an invalid field or target offset and null at a required field.
    pub fn pointer(&self, field: usize, nullability: Nullability) -> Result<Option<usize>, Error> {
        match pointer(self.data, field)? {
            Some(target) if target < self.data.len() => Ok(Some(target)),
            None if nullability == Nullability::Nullable => Ok(None),
            _ => Err(Error::Pointer),
        }
    }

    /// Claims one object in traversal order. The returned bytes include the struct header.
    ///
    /// # Errors
    /// Rejects an out-of-bounds or misaligned object, an incompatible size and version,
    /// or an object before the end of the last claim.
    pub fn claim_struct(&mut self, start: usize, versions: &[StructVersion]) -> Result<&'a [u8], Error> {
        self.check_alignment(start)?;
        extent(self.data, start, 8)?;
        let size = u32_at(self.data, start)?;
        let version = u32_at(self.data, start + 4)?;
        let latest = versions.last().ok_or(Error::VersionSize)?;
        let expected = versions.iter().rev().find(|entry| entry.version <= version)
            .ok_or(Error::VersionSize)?;
        if size < 8 || if version > latest.version { size < latest.size } else { size != expected.size } {
            return Err(Error::VersionSize);
        }
        let range = extent(self.data, start, size as usize)?;
        self.claim(range.clone())?;
        Ok(&self.data[range])
    }

    fn check_alignment(&self, start: usize) -> Result<(), Error> {
        let absolute = self.origin.checked_add(start).ok_or(Error::Extent)?;
        aligned(absolute)
    }

    /// Claims one packed array of fixed-width wire elements and returns its element bytes.
    ///
    /// # Errors
    /// Rejects invalid sizes, misalignment, out-of-bounds or out-of-order arrays.
    pub fn claim_array(&mut self, start: usize, element_size: usize) -> Result<&'a [u8], Error> {
        self.check_alignment(start)?;
        if element_size == 0 {
            return Err(Error::Extent);
        }
        let (whole, items) = array(self.data, start, element_size)?;
        self.claim(whole)?;
        Ok(&self.data[items])
    }

    pub fn handles(&mut self) -> &mut HandleClaims {
        &mut self.handles
    }

    /// Limits nested schema validation to Chromium's 200-level recursion bound.
    ///
    /// # Errors
    /// Rejects excessive nesting or propagates a validator failure.
    pub fn descend<T>(&mut self, validate: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        if self.depth >= 200 {
            return Err(Error::Recursion);
        }
        self.depth += 1;
        let result = validate(self);
        self.depth -= 1;
        result
    }
}
