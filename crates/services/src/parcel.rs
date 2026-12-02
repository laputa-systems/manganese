//! The ipcz AcceptParcel encoding for one inline payload without attached objects.

use std::io;

/// Bytes preceding the inline payload, including the array header.
pub const HEADER_BYTES: usize = 120;

/// Rejects incompatible or out-of-bounds channel frames before reading their node header.
///
/// # Errors
/// Returns `InvalidData` for an incompatible size or handle count.
pub fn validate_channel_prefix(prefix: &[u8; 8]) -> io::Result<()> {
    let length = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
    if prefix[..4] != [16, 0, 0, 0] || !(HEADER_BYTES + 8..=HEADER_BYTES + crate::MAX_FRAME_SIZE).contains(&length) || length % 8 != 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid inline parcel extent or handle count"));
    }
    Ok(())
}

/// Routing and sequencing fields for a single inline AcceptParcel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InlineParcel {
    pub sublink: u64,
    pub node_sequence: u64,
    pub parcel_sequence: u64,
    pub payload_len: usize,
}

impl InlineParcel {
    /// Number of trailing bytes needed for wire alignment.
    pub fn padding(self) -> usize { self.payload_len.wrapping_neg() & 7 }

    /// Encodes one nonempty inline byte array, bounded by the service channel limit.
    ///
    /// # Errors
    /// Returns `InvalidInput` for an empty or oversized payload.
    pub fn header(self) -> io::Result<[u8; HEADER_BYTES]> {
        self.encode(crate::network_greeting::ticks_us())
    }

    fn encode(self, ticks: i64) -> io::Result<[u8; HEADER_BYTES]> {
        if self.payload_len == 0 || self.payload_len > crate::MAX_FRAME_SIZE {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid inline parcel length"));
        }
        let extent = self.payload_len + self.padding();
        let mut data = [0; HEADER_BYTES];
        crate::network_greeting::write_channel_header(&mut data, ticks, 0);
        data[4..8].copy_from_slice(&((HEADER_BYTES + extent) as u32).to_le_bytes());
        data[16] = 24;
        data[18] = 20;
        data[24..32].copy_from_slice(&self.node_sequence.to_le_bytes());
        let params = &mut data[40..112];
        params[..4].copy_from_slice(&72u32.to_le_bytes());
        params[8..16].copy_from_slice(&self.sublink.to_le_bytes());
        params[16..24].copy_from_slice(&self.parcel_sequence.to_le_bytes());
        params[28..32].copy_from_slice(&1u32.to_le_bytes());
        params[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        params[48..52].copy_from_slice(&96u32.to_le_bytes());
        data[112..116].copy_from_slice(&((8 + extent) as u32).to_le_bytes());
        data[116..120].copy_from_slice(&(self.payload_len as u32).to_le_bytes());
        Ok(data)
    }

    /// Validates the fixed wire profile and both array and frame extents before payload allocation.
    ///
    /// # Errors
    /// Returns `InvalidData` for malformed or unsupported wire fields.
    pub fn decode(header: &[u8; HEADER_BYTES]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "unsupported inline parcel header");
        let parcel = Self {
            sublink: u64::from_le_bytes(header[48..56].try_into().unwrap()),
            node_sequence: u64::from_le_bytes(header[24..32].try_into().unwrap()),
            parcel_sequence: u64::from_le_bytes(header[56..64].try_into().unwrap()),
            payload_len: u32::from_le_bytes(header[116..120].try_into().unwrap()) as usize,
        };
        let ticks = i64::from_le_bytes(header[8..16].try_into().unwrap());
        if parcel.encode(ticks).map_err(|_| invalid())? != *header { return Err(invalid()); }
        Ok(parcel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_receiver_rejects_the_frozen_parcel_with_a_transferred_router() {
        let packet = include_bytes!("../tests/data/hydrogen-first-broker-parcel.bin");
        validate_channel_prefix(packet[..8].try_into().unwrap()).unwrap();
        let result = InlineParcel::decode(packet[..HEADER_BYTES].try_into().unwrap());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn network_parcel_header_matches_the_frozen_initial_portal() {
        let packet = include_bytes!("../tests/data/hydrogen-inline-parcel.bin");
        let header = packet[..HEADER_BYTES].try_into().unwrap();
        let parcel = InlineParcel::decode(header).unwrap();
        assert_eq!(parcel, InlineParcel { sublink: 2, node_sequence: 3, parcel_sequence: 0, payload_len: 64 });
        assert_eq!(HEADER_BYTES + parcel.payload_len + parcel.padding(), packet.len());
        let ticks = i64::from_le_bytes(packet[8..16].try_into().unwrap());
        assert_eq!(&parcel.encode(ticks).unwrap(), header);
        for index in [2, 4, 18, 72, 88, 92, 96, 104, 112, 116] {
            let mut invalid = *header;
            invalid[index] ^= 64;
            assert!(InlineParcel::decode(&invalid).is_err(), "field at {index}");
        }
    }
}
