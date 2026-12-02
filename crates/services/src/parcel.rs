//! The ipcz AcceptParcel encoding for inline payloads, shared blocks and transferred handles.

mod route_closed;
#[doc(inline)]
pub use route_closed::RouteClosed;

mod body_pipe;
#[doc(inline)]
pub use body_pipe::{BodyPipe, BodyPipeGrant, BodyPipeParcel, BodyPipeProducer};

use std::io;

/// Bytes preceding the inline payload, including the array header.
pub const HEADER_BYTES: usize = 120;

/// Complete channel frame length for a shared payload without attached handles.
pub const SHARED_FRAME_BYTES: usize = 112;

/// Rejects incompatible or out-of-bounds channel frames before reading their node header.
///
/// # Errors
/// Returns `InvalidData` for an incompatible size or handle count.
pub fn validate_channel_prefix(prefix: &[u8; 8]) -> io::Result<()> {
    let length = u32::from_le_bytes(prefix[4..8].try_into().unwrap()) as usize;
    if prefix[..4] != [16, 0, 0, 0] || (length != SHARED_FRAME_BYTES && !(HEADER_BYTES + 8..=HEADER_BYTES + crate::MAX_FRAME_SIZE).contains(&length)) || length % 8 != 0 {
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
        let mut data = self.channel_header(HEADER_BYTES + extent, ticks);
        let params = &mut data[40..112];
        params[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
        params[48..52].copy_from_slice(&96u32.to_le_bytes());
        data[112..116].copy_from_slice(&((8 + extent) as u32).to_le_bytes());
        data[116..120].copy_from_slice(&(self.payload_len as u32).to_le_bytes());
        Ok(data)
    }

    fn channel_header(self, length: usize, ticks: i64) -> [u8; HEADER_BYTES] {
        let mut data = [0; HEADER_BYTES];
        crate::network_greeting::write_channel_header(&mut data, ticks, 0);
        data[4..8].copy_from_slice(&(length as u32).to_le_bytes());
        data[16] = 24;
        data[18] = 20;
        data[24..32].copy_from_slice(&self.node_sequence.to_le_bytes());
        let params = &mut data[40..112];
        params[..4].copy_from_slice(&72u32.to_le_bytes());
        params[8..16].copy_from_slice(&self.sublink.to_le_bytes());
        params[16..24].copy_from_slice(&self.parcel_sequence.to_le_bytes());
        params[28..32].copy_from_slice(&1u32.to_le_bytes());
        data
    }

    fn shared_descriptor(self, fragment: (u32, u32), ticks: i64) -> [u8; SHARED_FRAME_BYTES] {
        let mut data = self.channel_header(SHARED_FRAME_BYTES, ticks);
        data[80..84].copy_from_slice(&fragment.0.to_le_bytes());
        data[84..88].copy_from_slice(&fragment.1.to_le_bytes());
        data[..SHARED_FRAME_BYTES].try_into().expect("the channel header contains the complete shared descriptor")
    }

    /// Publishes routing information for a payload in an allocated primary block.
    /// The sender calls DataFragment::sent after writing the complete frame.
    ///
    /// # Errors
    /// Rejects a fragment that does not hold the specified number of bytes.
    pub fn shared_frame(self, fragment: &crate::DataFragment<'_>) -> io::Result<[u8; SHARED_FRAME_BYTES]> {
        if fragment.payload_len != self.payload_len { return Err(io::ErrorKind::InvalidInput.into()); }
        Ok(self.shared_descriptor(fragment.descriptor(), crate::network_greeting::ticks_us()))
    }

    /// Validates a handle-free shared descriptor and claims its published bytes.
    ///
    /// # Errors
    /// Rejects unsupported headers, invalid blocks and unpublished payloads.
    pub fn receive_shared(frame: &[u8; SHARED_FRAME_BYTES], link: &crate::NodeLinkMemory) -> io::Result<(Self, Vec<u8>)> {
        let wide = |at: usize| u64::from_le_bytes(frame[at..at + 8].try_into().unwrap());
        let word = |at: usize| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        let parcel = Self { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len: 0 };
        let fragment = (word(80), word(84));
        if parcel.shared_descriptor(fragment, wide(8) as i64) != *frame {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported shared parcel descriptor"));
        }
        let bytes = link.take_data(fragment.0, fragment.1)?;
        Ok((Self { payload_len: bytes.len(), ..parcel }, bytes))
    }

    /// Decodes an inline payload followed by a handle-type array and one router descriptor.
    ///
    /// # Errors
    /// Returns `InvalidData` for unsupported headers, object offsets or frame extents.
    pub fn decode_with_router(header: &[u8; HEADER_BYTES]) -> io::Result<Self> {
        let (parcel, table) = RouterTable::from_header(header)?;
        if table.count != 1 { return Err(invalid_table()); }
        Ok(parcel)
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

/// A single platform handle wrapped as a Mojo platform file.
#[derive(Debug)]
pub struct FileTransfer {
    data_offset: u32,
}

impl FileTransfer {
    /// Validates the channel extent and all array locations before allocation.
    ///
    /// # Errors
    /// Returns InvalidData for unexpected handle counts, object layouts or extents.
    pub fn from_header(header: &[u8; HEADER_BYTES]) -> io::Result<(InlineParcel, Self)> {
        let field = |at| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let frame = field(4);
        let end = frame.checked_sub(56).ok_or_else(invalid_file)?;
        if end < HEADER_BYTES as u32 || header[2..4] != 1u16.to_le_bytes()
            || field(32) != end || field(92) != end - 16 || field(108) != 1 {
            return Err(invalid_file());
        }
        let mut inline = *header;
        inline[2..4].fill(0);
        inline[4..8].copy_from_slice(&end.to_le_bytes());
        inline[32..36].fill(0);
        inline[92..96].fill(0);
        inline[108..112].fill(0);
        Ok((InlineParcel::decode(&inline)?, Self { data_offset: end + 16 }))
    }

    /// Checks the handle index, driver-object metadata and platform file type.
    ///
    /// # Errors
    /// Returns InvalidData for an unsupported object or descriptor index.
    pub fn validate(&self, trailer: &[u8; 56]) -> io::Result<()> {
        let fields = [16, 1, 1, 0, 16, 1, self.data_offset, 1 << 16, 24, 16, 8, 4, 8, 0];
        if !trailer.chunks_exact(4).zip(fields).all(|(field, value)| field == value.to_le_bytes()) {
            return Err(invalid_file());
        }
        Ok(())
    }
}

fn invalid_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid transferred platform file")
}

fn invalid_table() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid transferred router table")
}

/// Validated extents for the inline handle-type and router arrays.
#[derive(Clone, Copy, Debug)]
pub struct RouterTable {
    count: usize,
    handles: usize,
}

/// A shared payload descriptor and its router table awaiting the rest of the channel frame.
#[derive(Debug)]
pub struct SharedRouterParcel {
    routing: InlineParcel,
    table: RouterTable,
    fragment: (u32, u32),
}

impl SharedRouterParcel {
    /// Validates the header without claiming the sender's block.
    ///
    /// # Errors
    /// Rejects incompatible channel, fragment-buffer and router-table fields.
    pub fn from_header(header: &[u8; HEADER_BYTES]) -> io::Result<Self> {
        validate_channel_prefix(header[..8].try_into().unwrap())?;
        let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let wide = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
        let frame = word(4) as usize;
        let routers = word(96) as usize + 16;
        let table = RouterTable::extents(frame, 112, routers)?;
        let parcel = InlineParcel { sublink: wide(48), node_sequence: wide(24), parcel_sequence: wide(56), payload_len: 0 };
        let expected = table.shared_header(parcel, (word(80), word(84)), wide(8) as i64);
        if *header != expected { return Err(invalid_table()); }
        Ok(Self { routing: parcel, table, fragment: (word(80), word(84)) })
    }

    /// Total handle and router bytes starting at offset 112 of the channel frame.
    pub fn trailer_len(&self) -> usize { self.table.trailer_len() }

    /// Claims the payload after the complete router table arrives.
    ///
    /// # Errors
    /// Rejects invalid router descriptors, offsets, block sizes and published lengths.
    pub fn receive(self, link: &crate::NodeLinkMemory, trailer: &[u8]) -> io::Result<(InlineParcel, Vec<u8>, Vec<RouterTransfer>)> {
        let routers = self.table.decode(trailer, self.routing.sublink)?;
        let bytes = link.take_data(self.fragment.0, self.fragment.1)?;
        let routing = InlineParcel { payload_len: bytes.len(), ..self.routing };
        Ok((routing, bytes, routers))
    }
}

impl RouterTable {
    /// Checks the frame and both array offsets before reading any descriptors.
    ///
    /// # Errors
    /// Returns `InvalidData` for inconsistent offsets, unsupported objects or excessive extents.
    pub fn from_header(header: &[u8; HEADER_BYTES]) -> io::Result<(InlineParcel, Self)> {
        validate_channel_prefix(header[..8].try_into().unwrap())?;
        let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap()) as usize;
        let frame = word(4);
        let handles = word(92) + 16;
        let routers = word(96) + 16;
        let table = Self::extents(frame, handles, routers)?;
        if handles < HEADER_BYTES { return Err(invalid_table()); }
        let mut inline = *header;
        inline[4..8].copy_from_slice(&(handles as u32).to_le_bytes());
        inline[92..100].fill(0);
        Ok((InlineParcel::decode(&inline)?, table))
    }

    fn extents(frame: usize, handles: usize, routers: usize) -> io::Result<Self> {
        let descriptor_bytes = frame.checked_sub(routers + 8).ok_or_else(invalid_table)?;
        let count = descriptor_bytes / 96;
        let handle_bytes = (8 + count * 4).next_multiple_of(8);
        if count == 0 || descriptor_bytes % 96 != 0 || handles + handle_bytes != routers {
            return Err(invalid_table());
        }
        Ok(Self { count, handles: handle_bytes })
    }

    fn shared_header(self, parcel: InlineParcel, fragment: (u32, u32), ticks: i64) -> [u8; HEADER_BYTES] {
        let mut header = parcel.channel_header(112 + self.trailer_len(), ticks);
        for (at, value) in [(80, fragment.0), (84, fragment.1), (92, 96), (96, 96 + self.handles as u32),
            (112, self.handles as u32), (116, self.count as u32)] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        header
    }

    /// Total bytes following the padded inline payload.
    pub fn trailer_len(self) -> usize { self.handles + 8 + self.count * 96 }

    /// Decodes all transferred portals in handle order, rejecting duplicate routes and shared blocks.
    ///
    /// # Errors
    /// Returns `InvalidData` if either array is malformed or contains unsupported descriptors.
    pub fn decode(self, trailer: &[u8], receiving: u64) -> io::Result<Vec<RouterTransfer>> {
        use std::collections::HashSet;
        if trailer.len() != self.trailer_len() { return Err(invalid_table()); }
        let word = |at: usize| u32::from_le_bytes(trailer[at..at + 4].try_into().unwrap()) as usize;
        if word(0) != self.handles || word(4) != self.count || trailer[8..self.handles].iter().any(|b| *b != 0)
            || word(self.handles) != 8 + self.count * 96 || word(self.handles + 4) != self.count {
            return Err(invalid_table());
        }
        let mut routes = HashSet::new();
        let mut blocks = HashSet::new();
        trailer[self.handles + 8..].chunks_exact(96).map(|bytes| {
            let router = RouterTransfer::descriptor(bytes.try_into().unwrap(), receiving)?;
            let sublink = match router {
                RouterTransfer::Closing { sublink, .. } => sublink,
                RouterTransfer::Bypassed { sublink, decaying, state_offset, .. } => {
                    if !routes.insert(decaying) || !blocks.insert(state_offset) { return Err(invalid_table()); }
                    sublink
                }
            };
            if !routes.insert(sublink) { return Err(invalid_table()); }
            Ok(router)
        }).collect()
    }
}

/// Initial routing state of the two single-portal transfers supported on the network link.
#[derive(Debug, PartialEq, Eq)]
pub enum RouterTransfer {
    Closing { sublink: u64, incoming_length: u64 },
    Bypassed { sublink: u64, state_offset: u32, decaying: u64, decaying_length: u64, outgoing: u64 },
}

impl RouterTransfer {
    /// Appends bypassed portal descriptors for the supplied central and decaying sublinks.
    /// The caller owns and reserves each shared state before publishing the returned frame.
    ///
    /// # Errors
    /// Rejects empty transfers, oversized frames and invalid route allocations.
    pub fn frame(parcel: InlineParcel, payload: &[u8], routes: &[(u64, u64, &crate::RouterState)]) -> io::Result<Vec<u8>> {
        let table = Self::table(routes.len())?;
        if payload.len() != parcel.payload_len { return Err(io::ErrorKind::InvalidInput.into()); }
        let handles = HEADER_BYTES + payload.len() + parcel.padding();
        let length = handles + table.trailer_len();
        if length > HEADER_BYTES + crate::MAX_FRAME_SIZE { return Err(io::ErrorKind::InvalidInput.into()); }
        let mut frame = parcel.header()?.to_vec();
        frame.extend_from_slice(payload);
        frame.resize(handles, 0);
        for (at, value) in [(4, length), (92, handles - 16), (96, handles + table.handles - 16)] {
            frame[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        }
        Self::append_routes(&mut frame, table, routes, parcel.sublink)?;
        Ok(frame)
    }

    fn table(count: usize) -> io::Result<RouterTable> {
        if count == 0 || count > crate::MAX_FRAME_SIZE / 100 { return Err(io::ErrorKind::InvalidInput.into()); }
        Ok(RouterTable { count, handles: (8 + count * 4).next_multiple_of(8) })
    }

    fn append_routes(frame: &mut Vec<u8>, table: RouterTable, routes: &[(u64, u64, &crate::RouterState)], sublink: u64) -> io::Result<()> {
        let handles = frame.len();
        let routers = handles + table.handles;
        frame.resize(handles + table.trailer_len(), 0);
        for (at, value) in [(handles, table.handles), (handles + 4, table.count), (routers, 8 + table.count * 96), (routers + 4, table.count)] {
            frame[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        }
        for (i, &(central, decaying, state)) in routes.iter().enumerate() {
            let at = routers + 8 + i * 96;
            frame[at + 8..at + 16].copy_from_slice(&central.to_le_bytes());
            frame[at + 24..at + 28].copy_from_slice(&state.offset().to_le_bytes());
            frame[at + 28..at + 32].copy_from_slice(&64u32.to_le_bytes());
            frame[at + 32..at + 40].copy_from_slice(&decaying.to_le_bytes());
            frame[at + 64] = 2;
        }
        table.decode(&frame[handles..], sublink)?;
        Ok(())
    }

    /// Encodes the same router transfer with the payload carried in a reserved shared block.
    ///
    /// # Errors
    /// Returns an error if any route or its handle table cannot be represented.
    pub fn shared_frame(parcel: InlineParcel, fragment: &crate::DataFragment<'_>, routes: &[(u64, u64, &crate::RouterState)])
        -> io::Result<Vec<u8>> {
        let table = Self::table(routes.len())?;
        if parcel.payload_len != fragment.payload_len || 112 + table.trailer_len() > HEADER_BYTES + crate::MAX_FRAME_SIZE {
            return Err(invalid_table());
        }
        let header = table.shared_header(parcel, fragment.descriptor(), crate::network_greeting::ticks_us());
        let mut frame = header[..112].to_vec();
        Self::append_routes(&mut frame, table, routes, parcel.sublink)?;
        Ok(frame)
    }

    /// Reads the single portal handle and its router descriptor after the parcel payload.
    ///
    /// # Errors
    /// Returns `InvalidData` for an unsupported route, fragment, handle type or initial sequence.
    pub fn decode(trailer: &[u8; 120], receiving: u64) -> io::Result<Self> {
        let table = RouterTable { count: 1, handles: 16 };
        Ok(table.decode(trailer, receiving)?.pop().unwrap())
    }

    fn descriptor(bytes: &[u8; 96], receiving: u64) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "unsupported transferred router");
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let wide = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let sublink = wide(8);
        let decaying = wide(32);
        if sublink < 12 || sublink == receiving || wide(48) != 0 || bytes[65..] != [0; 31] {
            return Err(invalid());
        }
        match bytes[64] {
            1 if wide(40) == 0 && wide(16) == u64::MAX && wide(24) == 0 && decaying == 0 && wide(56) == 0 =>
                Ok(Self::Closing { sublink, incoming_length: wide(0) }),
            2 if wide(0) == 0 && wide(16) == 0 && word(28) == 64 && crate::node_link::router_block_offset(word(24))
                && decaying >= 12 && decaying != receiving && decaying != sublink =>
                Ok(Self::Bypassed { sublink, state_offset: word(24), decaying, decaying_length: wide(56), outgoing: wide(40) }),
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_grant_checks_every_object_offset_and_handle_index() {
        let packet = include_bytes!("../tests/data/hydrogen-start-netlog.bin");
        let header: &[u8; HEADER_BYTES] = packet[..HEADER_BYTES].try_into().unwrap();
        let (parcel, file) = FileTransfer::from_header(header).unwrap();
        let trailer: &[u8; 56] = packet[HEADER_BYTES + parcel.payload_len + parcel.padding()..].try_into().unwrap();
        file.validate(trailer).unwrap();
        for at in [2, 4, 32, 36, 88, 92, 96, 100, 104, 108, 112, 116] {
            let mut invalid = *header;
            invalid[at] ^= 8;
            assert!(FileTransfer::from_header(&invalid).is_err(), "header field {at}");
        }
        for at in (0..56).step_by(4) {
            let mut invalid = *trailer;
            invalid[at] ^= 1;
            assert!(file.validate(&invalid).is_err(), "file object field {at}");
        }
    }

    #[test]
    fn inline_receiver_rejects_the_frozen_parcel_with_a_transferred_router() {
        let packet = include_bytes!("../tests/data/hydrogen-first-broker-parcel.bin");
        validate_channel_prefix(packet[..8].try_into().unwrap()).unwrap();
        let result = InlineParcel::decode(packet[..HEADER_BYTES].try_into().unwrap());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn both_set_params_remotes_have_distinct_routes_and_primary_states() {
        let frame = include_bytes!("../tests/data/hydrogen-network-set-params.bin");
        let mut header: [u8; HEADER_BYTES] = frame[..HEADER_BYTES].try_into().unwrap();
        let (parcel, table) = RouterTable::from_header(&header).unwrap();
        let trailer = &frame[HEADER_BYTES + parcel.payload_len + parcel.padding()..];
        assert_eq!(table.trailer_len(), trailer.len());
        assert_eq!(table.decode(trailer, 16).unwrap(), [
            RouterTransfer::Bypassed { sublink: 17, state_offset: 1216, decaying: 18, decaying_length: 0, outgoing: 0 },
            RouterTransfer::Bypassed { sublink: 19, state_offset: 1280, decaying: 20, decaying_length: 0, outgoing: 0 },
        ]);
        for (index, value) in [(4, 1), (12, 1), (20, 1), (128, 18), (152, 17)] {
            let mut corrupt = trailer.to_vec();
            corrupt[index] = value;
            assert!(table.decode(&corrupt, 16).is_err());
        }
        let mut alias = trailer.to_vec();
        alias[144..148].copy_from_slice(&1216u32.to_le_bytes());
        assert!(table.decode(&alias, 16).is_err());
        assert!(table.decode(&trailer[..trailer.len()-1], 16).is_err());
        header[96] ^= 8;
        assert!(RouterTable::from_header(&header).is_err());
    }

    #[test]
    fn document_start_adopts_all_endpoints_with_their_outgoing_sequences() {
        let frame = include_bytes!("../tests/data/hydrogen-document-start.bin");
        let header = frame[..HEADER_BYTES].try_into().unwrap();
        let (parcel, table) = RouterTable::from_header(header).unwrap();
        let message = &frame[HEADER_BYTES..HEADER_BYTES + parcel.payload_len];
        let loader = u32::from_le_bytes(message[64..68].try_into().unwrap()) as usize;
        let client = u32::from_le_bytes(message[88..92].try_into().unwrap()) as usize;
        assert_eq!(message[12..16], 0x042bc559u32.to_le_bytes());
        let endpoints = table.decode(&frame[HEADER_BYTES + parcel.payload_len + parcel.padding()..], parcel.sublink).unwrap();
        assert_eq!(endpoints.len(), 9);
        assert_eq!((loader, client), (0, 8));
        for (index, endpoint) in endpoints.iter().enumerate() {
            let RouterTransfer::Bypassed { outgoing, .. } = endpoint else { panic!("unexpected closed endpoint {index}") };
            assert_eq!(*outgoing, u64::from(index != loader && index != client), "endpoint {index}");
        }
    }

    #[test]
    fn transferred_fetcher_rejects_aliases_and_invalid_primary_fragments() {
        let frame = include_bytes!("../tests/data/hydrogen-factory-create-fetcher.bin");
        let mut header: [u8; HEADER_BYTES] = frame[..HEADER_BYTES].try_into().unwrap();
        let parcel = InlineParcel::decode_with_router(&header).unwrap();
        let trailer: [u8; 120] = frame[HEADER_BYTES + parcel.payload_len + parcel.padding()..].try_into().unwrap();
        assert_eq!(RouterTransfer::decode(&trailer, 12).unwrap(),
            RouterTransfer::Bypassed { sublink: 13, state_offset: 1088, decaying: 14, decaying_length: 1, outgoing: 0 });
        header[92] ^= 8;
        assert!(InlineParcel::decode_with_router(&header).is_err());
        for (index, value) in [(32, 12), (56, 13), (56, 12), (48, 1), (52, 32), (40, 1)] {
            let mut invalid = trailer;
            invalid[index] = value;
            assert!(RouterTransfer::decode(&invalid, 12).is_err());
        }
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
