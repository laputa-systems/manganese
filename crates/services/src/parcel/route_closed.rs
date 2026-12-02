use std::io;

/// A central ipcz route closure after the sender's last parcel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteClosed {
    pub node_sequence: u64,
    pub sublink: u64,
    pub sequence_length: u64,
}

impl RouteClosed {
    /// Encodes the channel frame with a current monotonic timestamp.
    pub fn frame(self) -> [u8; 64] {
        self.encode(crate::network_greeting::ticks_us())
    }

    fn encode(self, ticks: i64) -> [u8; 64] {
        let mut frame = [0; 64];
        crate::network_greeting::write_channel_header(&mut frame, ticks, 0);
        frame[16] = 24;
        frame[18] = 22;
        frame[24..32].copy_from_slice(&self.node_sequence.to_le_bytes());
        frame[40] = 24;
        frame[48..56].copy_from_slice(&self.sublink.to_le_bytes());
        frame[56..64].copy_from_slice(&self.sequence_length.to_le_bytes());
        frame
    }

    /// Decodes a complete handle-free route closure.
    ///
    /// # Errors
    /// Rejects incompatible channel, node and parameter headers.
    pub fn decode(frame: &[u8; 64]) -> io::Result<Self> {
        let wide = |at| u64::from_le_bytes(frame[at..at + 8].try_into().unwrap());
        let close = Self { node_sequence: wide(24), sublink: wide(48), sequence_length: wide(56) };
        if *frame != close.encode(wide(8) as i64) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid ipcz route closure"));
        }
        Ok(close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_factory_closes_after_its_document_start() {
        let start = include_bytes!("../../tests/data/hydrogen-document-start.bin");
        let frame = include_bytes!("../../tests/data/hydrogen-document-factory-close.bin");
        let close = RouteClosed::decode(frame).unwrap();
        let wide = |at| u64::from_le_bytes(start[at..at + 8].try_into().unwrap());
        assert_eq!(close.sublink, wide(48));
        assert_eq!(close.sequence_length, wide(56) + 1);
        assert!(close.node_sequence > wide(24));
        for byte in [0, 2, 4, 16, 18, 32, 40, 44] {
            let mut malformed = *frame;
            malformed[byte] ^= 1;
            assert!(RouteClosed::decode(&malformed).is_err());
        }
    }
}
