//! Incremental event-stream parsing and reconnection state.

const DEFAULT_RETRY_MILLIS: u64 = 3000;

/// An event dispatched from a complete event-stream record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub event_type: String,
    pub data: String,
    pub last_event_id: String,
}

/// A stream parser that keeps the last committed ID and retry delay across responses.
pub struct EventSource {
    line: Vec<u8>,
    data: Vec<u8>,
    event_type: String,
    pending_id: String,
    last_event_id: String,
    retry_millis: u64,
    first_line: bool,
    after_cr: bool,
}

impl Default for EventSource {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            event_type: String::new(),
            pending_id: String::new(),
            last_event_id: String::new(),
            retry_millis: DEFAULT_RETRY_MILLIS,
            first_line: true,
            after_cr: false,
        }
    }
}

impl EventSource {
    /// Consume response bytes and return events completed by blank lines.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        for &byte in bytes {
            if self.after_cr {
                self.after_cr = false;
                if byte == b'\n' { continue; }
            }
            if matches!(byte, b'\r' | b'\n') {
                self.parse_line(&mut events);
                self.after_cr = byte == b'\r';
            } else {
                self.line.push(byte);
            }
        }
        events
    }

    /// Discard an incomplete response and prepare to parse the next response.
    pub fn end_response(&mut self) {
        self.line.clear();
        self.data.clear();
        self.event_type.clear();
        self.pending_id.clone_from(&self.last_event_id);
        self.first_line = true;
        self.after_cr = false;
    }

    /// The last committed event ID, used for the reconnect request.
    pub fn last_event_id(&self) -> &str { &self.last_event_id }

    /// The current reconnect delay in milliseconds; an empty retry field restores 3,000 ms.
    pub fn retry_millis(&self) -> u64 { self.retry_millis }

    fn parse_line(&mut self, events: &mut Vec<Event>) {
        let mut line = std::mem::take(&mut self.line);
        if self.first_line {
            self.first_line = false;
            if line.starts_with(&[0xef, 0xbb, 0xbf]) { line.drain(..3); }
        }
        if line.is_empty() {
            self.last_event_id.clone_from(&self.pending_id);
            if !self.data.is_empty() {
                self.data.pop();
                events.push(Event {
                    event_type: if self.event_type.is_empty() { "message".into() } else { self.event_type.clone() },
                    data: String::from_utf8_lossy(&self.data).into_owned(),
                    last_event_id: self.last_event_id.clone(),
                });
                self.data.clear();
            }
            self.event_type.clear();
            return;
        }
        let split = line.iter().position(|byte| *byte == b':').unwrap_or(line.len());
        let field = &line[..split];
        let mut value = if split == line.len() { &[][..] } else { &line[split + 1..] };
        if value.first() == Some(&b' ') { value = &value[1..]; }
        match field {
            b"data" => { self.data.extend_from_slice(value); self.data.push(b'\n'); }
            b"event" => self.event_type = String::from_utf8_lossy(value).into_owned(),
            b"id" if !value.contains(&0) => self.pending_id = String::from_utf8_lossy(value).into_owned(),
            b"retry" if value.is_empty() => self.retry_millis = DEFAULT_RETRY_MILLIS,
            b"retry" if value.iter().all(u8::is_ascii_digit) => {
                if let Ok(value) = std::str::from_utf8(value).expect("ASCII digits").parse() { self.retry_millis = value; }
            }
            _ => {}
        }
    }
}
