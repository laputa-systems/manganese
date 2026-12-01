use zlib_rs::{Deflate, DeflateConfig, DeflateFlush, Inflate, InflateFlush, Status, Strategy};

const OUTPUT_BUFFER: usize = 32 * 1024;
const DEFLATE_BUFFER: usize = 4096;
const WINDOW_BITS: u8 = 15;
const EMPTY_MESSAGE: [u8; 1] = [0x00];
const TAIL: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

pub struct Deflater {
    stream: Deflate,
    take_over_context: bool,
    added_bytes: bool,
    pending: Vec<u8>,
}

impl Deflater {
    pub fn new(window_bits: u8, take_over_context: bool) -> Self {
        let config = DeflateConfig {
            level: -1,
            window_bits: -i32::from(window_bits.max(9)),
            mem_level: 8,
            strategy: Strategy::Default,
            ..DeflateConfig::default()
        };
        Deflater { stream: Deflate::new_with_config(config), take_over_context, added_bytes: false, pending: Vec::new() }
    }

    pub fn add(&mut self, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        self.added_bytes = true;
        self.deflate(data, DeflateFlush::NoFlush)
    }

    pub fn finish(&mut self) -> bool {
        if !self.added_bytes {
            self.pending.extend_from_slice(&EMPTY_MESSAGE);
            self.reset_context();
            return true;
        }
        if !self.deflate(&[], DeflateFlush::SyncFlush) {
            return false;
        }
        if self.pending.len() < TAIL.len() {
            self.reset_context();
            return false;
        }
        self.pending.truncate(self.pending.len() - TAIL.len());
        self.reset_context();
        true
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    fn deflate(&mut self, data: &[u8], flush: DeflateFlush) -> bool {
        let mut offset = 0;
        loop {
            let mut buffer = [0u8; DEFLATE_BUFFER];
            let before_in = self.stream.total_in();
            let before_out = self.stream.total_out();
            let status = match self.stream.compress(&data[offset..], &mut buffer, flush) {
                Ok(status) => status,
                Err(_) => return false,
            };
            let consumed = (self.stream.total_in() - before_in) as usize;
            let produced = (self.stream.total_out() - before_out) as usize;
            offset += consumed;
            self.pending.extend_from_slice(&buffer[..produced]);
            match status {
                Status::Ok => {}
                Status::BufError => return true,
                Status::StreamEnd => return false,
            }
        }
    }

    fn reset_context(&mut self) {
        if !self.take_over_context {
            self.stream.reset();
        }
        self.added_bytes = false;
    }
}

pub struct Inflater {
    stream: Inflate,
    output: Vec<u8>,
}

impl Inflater {
    pub fn new() -> Self {
        Inflater { stream: Inflate::new(false, WINDOW_BITS), output: Vec::new() }
    }

    pub fn add(&mut self, data: &[u8]) -> bool {
        self.add_bounded(data, usize::MAX)
    }

    pub fn add_bounded(&mut self, data: &[u8], limit: usize) -> bool {
        if data.is_empty() {
            return true;
        }
        let before = self.output.len();
        if !self.inflate(data, InflateFlush::NoFlush, limit) {
            return false;
        }
        if self.output.len() == before {
            return self.inflate(&[], InflateFlush::SyncFlush, limit);
        }
        true
    }

    pub fn finish(&mut self) -> bool {
        self.add(&TAIL)
    }

    pub fn finish_bounded(&mut self, limit: usize) -> bool {
        self.add_bounded(&TAIL, limit)
    }

    pub fn output_len(&self) -> usize {
        self.output.len()
    }

    pub fn take_output(&mut self, size: usize) -> Vec<u8> {
        let size = size.min(self.output.len());
        self.output.drain(..size).collect()
    }

    fn inflate(&mut self, data: &[u8], flush: InflateFlush, limit: usize) -> bool {
        let mut offset = 0;
        loop {
            let mut buffer = [0u8; OUTPUT_BUFFER];
            let before_in = self.stream.total_in();
            let before_out = self.stream.total_out();
            let status = match self.stream.decompress(&data[offset..], &mut buffer, flush) {
                Ok(status) => status,
                Err(_) => return false,
            };
            let consumed = (self.stream.total_in() - before_in) as usize;
            let produced = (self.stream.total_out() - before_out) as usize;
            offset += consumed;
            if produced > limit.saturating_sub(self.output.len()) { return false; }
            self.output.extend_from_slice(&buffer[..produced]);
            match status {
                Status::Ok => {}
                Status::BufError => return true,
                Status::StreamEnd => {
                    self.stream.reset(false);
                    if offset >= data.len() {
                        return true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_message_is_one_stored_block() {
        let mut deflater = Deflater::new(15, true);
        assert!(deflater.finish());
        assert_eq!(deflater.take_output(), vec![0x00]);
        let mut inflater = Inflater::new();
        assert!(inflater.add(&[0x00]));
        assert!(inflater.finish());
        assert!(inflater.take_output(usize::MAX).is_empty());
    }

    #[test]
    fn context_takeover_reuses_the_window_and_a_reset_does_not() {
        let payload = b"the quick brown fox jumps over the lazy dog";
        let mut takeover = Deflater::new(15, true);
        assert!(takeover.add(payload) && takeover.finish());
        let first = takeover.take_output();
        assert!(takeover.add(payload) && takeover.finish());
        let second = takeover.take_output();
        assert!(second.len() < first.len());

        let mut reset = Deflater::new(15, false);
        assert!(reset.add(payload) && reset.finish());
        let first = reset.take_output();
        assert!(reset.add(payload) && reset.finish());
        assert_eq!(reset.take_output(), first);
    }

    #[test]
    fn invalid_deflate_is_rejected() {
        let mut inflater = Inflater::new();
        assert!(!inflater.add(b"\xde\xad\xbe"));
    }
}
