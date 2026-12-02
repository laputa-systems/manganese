use std::io::{self, Write};
use std::sync::atomic::Ordering;

use super::{NodeLinkMemory, block_pool::BlockPool};

fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "invalid primary parcel fragment") }

/// Owns a primary-buffer data block until its descriptor has been sent.
#[derive(Debug)]
#[must_use]
pub struct DataFragment<'a> {
    link: &'a NodeLinkMemory,
    pool: BlockPool,
    offset: usize,
    pub(crate) payload_len: usize,
    sent: bool,
}

impl NodeLinkMemory {
    /// Copies a payload into a primary data block, returning None when inline transport is needed.
    ///
    /// # Errors
    /// Rejects an empty payload or an inconsistent allocator.
    pub fn allocate_data(&self, bytes: &[u8]) -> io::Result<Option<DataFragment<'_>>> {
        if bytes.is_empty() { return Err(io::ErrorKind::InvalidInput.into()); }
        let Some(pool) = bytes.len().checked_add(8).and_then(BlockPool::data) else { return Ok(None); };
        let offset = match pool.allocate(&self.mapping) {
            Ok(offset) => offset,
            Err(error) if error.kind() == io::ErrorKind::OutOfMemory => return Ok(None),
            Err(error) => return Err(error),
        };
        for (i, chunk) in bytes.chunks(4).enumerate() {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.mapping.word(offset + 8 + i * 4).store(u32::from_le_bytes(word), Ordering::Relaxed);
        }
        self.mapping.word(offset + 4).store(0, Ordering::Relaxed);
        self.mapping.word(offset).store(bytes.len() as u32, Ordering::Release);
        Ok(Some(DataFragment { link: self, pool, offset, payload_len: bytes.len(), sent: false }))
    }

    /// Consumes one received data-block transfer, snapshots its published bytes and frees the block.
    ///
    /// # Errors
    /// Rejects an unknown size, misaligned offset, free block or invalid published length.
    pub(crate) fn take_data(&self, offset: u32, size: u32) -> io::Result<Vec<u8>> {
        let offset = offset as usize;
        let pool = BlockPool::data(size as usize).filter(|p| p.stride == size as usize && p.contains(offset)).ok_or_else(invalid)?;
        // A free ipcz block's first word has a zero low halfword. A published
        // primary data length is positive and fits in the low halfword.
        let length = self.mapping.word(offset).try_update(Ordering::AcqRel, Ordering::Acquire, |length|
            (1..=pool.stride - 8).contains(&(length as usize)).then_some(u32::MAX)).map_err(|_| invalid())? as usize;
        let mut bytes = Vec::with_capacity(length.next_multiple_of(4));
        for at in (0..length).step_by(4) {
            bytes.extend_from_slice(&self.mapping.word(offset + 8 + at).load(Ordering::Relaxed).to_le_bytes());
        }
        bytes.truncate(length);
        pool.release(&self.mapping, offset)?;
        Ok(bytes)
    }
}

impl DataFragment<'_> {
    /// Primary-buffer offset and block size for the parcel descriptor.
    pub(crate) fn descriptor(&self) -> (u32, u32) { (self.offset as u32, self.pool.stride as u32) }

    /// Transfers ownership after successfully writing the complete descriptor.
    pub fn sent(mut self) { self.sent = true; }
}

impl Drop for DataFragment<'_> {
    fn drop(&mut self) {
        if !self.sent {
            if let Err(error) = self.pool.release(&self.link.mapping, self.offset) {
                let _ = writeln!(io::stderr().lock(), "releasing unsent parcel fragment: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_link::{accept, offer};
    use crate::parcel::{HEADER_BYTES, SharedRouterParcel};
    use std::os::unix::net::UnixStream;

    #[test]
    fn exhausted_data_pools_recover_unsent_and_delivered_blocks() -> io::Result<()> {
        let (local, remote) = UnixStream::pair()?;
        let broker = offer(&local)?.connect_broker(8);
        let worker = accept(&remote)?;
        for length in [73, 249, 505, 1017, 2041] {
            let bytes = vec![19; length];
            let mut held = Vec::new();
            while let Some(fragment) = broker.allocate_data(&bytes)? { held.push(fragment); }
            let unsent = held.pop().unwrap();
            let descriptor = unsent.descriptor();
            drop(unsent);
            let next = broker.allocate_data(&bytes)?.unwrap();
            assert_eq!(next.descriptor(), descriptor);
            next.sent();
            assert_eq!(worker.take_data(descriptor.0, descriptor.1)?, bytes);
            assert_eq!(broker.allocate_data(&bytes)?.unwrap().descriptor(), descriptor);
        }
        assert!(broker.allocate_data(&[0; 4089])?.is_none());
        Ok(())
    }

    #[test]
    fn frozen_document_client_descriptor_consumes_one_complete_shared_payload() -> io::Result<()> {
        use crate::parcel::InlineParcel;
        let (local, remote) = UnixStream::pair()?;
        let broker = offer(&local)?.connect_broker(8);
        let worker = accept(&remote)?;
        let mut frame = *include_bytes!("../../tests/data/hydrogen-document-client-end.bin");
        let bytes = [27; 240];
        let fragment = worker.allocate_data(&bytes)?.unwrap();
        let (offset, size) = fragment.descriptor();
        assert_eq!(size.to_le_bytes(), frame[84..88]);
        frame[80..84].copy_from_slice(&offset.to_le_bytes());
        let route = InlineParcel { node_sequence: u64::from_le_bytes(frame[24..32].try_into().unwrap()),
            sublink: u64::from_le_bytes(frame[48..56].try_into().unwrap()), parcel_sequence: 1, payload_len: bytes.len() };
        let encoded = route.shared_frame(&fragment)?;
        assert_eq!(&encoded[..8], &frame[..8]);
        assert_eq!(&encoded[16..], &frame[16..]);
        fragment.sent();
        for at in [2, 4, 18, 40, 68, 72, 80, 84, 88, 92, 96, 108] {
            let mut invalid = frame;
            invalid[at] ^= 1;
            assert!(InlineParcel::receive_shared(&invalid, &broker).is_err(), "accepted invalid shared field {at}");
        }
        assert_eq!(InlineParcel::receive_shared(&frame, &broker)?, (route, bytes.to_vec()));
        assert!(InlineParcel::receive_shared(&frame, &broker).is_err());
        Ok(())
    }

    #[test]
    fn frozen_factory_transfer_reads_and_recycles_the_published_block() -> io::Result<()> {
        let (local, remote) = UnixStream::pair()?;
        let broker = offer(&local)?.connect_broker(8);
        let worker = accept(&remote)?;
        let frame = include_bytes!("../../tests/data/hydrogen-shared-factory-transfer.bin");
        let mut header: [u8; HEADER_BYTES] = frame[..HEADER_BYTES].try_into().unwrap();
        let payload: Vec<u8> = (0..529).map(|n| (n % 251) as u8).collect();
        let fragment = broker.allocate_data(&payload)?.unwrap();
        let (offset, size) = fragment.descriptor();
        assert_eq!(size.to_le_bytes(), header[84..88]);
        header[80..84].copy_from_slice(&offset.to_le_bytes());
        fragment.sent();
        for at in [4, 72, 80, 84, 88, 92, 96, 112, 116] {
            let mut invalid = header;
            invalid[at] ^= 1;
            assert!(SharedRouterParcel::from_header(&invalid).and_then(|p| p.receive(&worker, &frame[112..])).is_err());
        }
        assert!(SharedRouterParcel::from_header(&header)?.receive(&worker, &frame[112..frame.len() - 1]).is_err());
        let (_, bytes, routers) = SharedRouterParcel::from_header(&header)?.receive(&worker, &frame[112..])?;
        assert_eq!(bytes, payload);
        assert_eq!(routers.len(), 2);
        assert!(worker.take_data(offset, size).is_err());
        assert_eq!(broker.allocate_data(&payload)?.unwrap().descriptor(), (offset, size));
        Ok(())
    }
}
