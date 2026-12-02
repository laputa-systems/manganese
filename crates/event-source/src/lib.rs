//! Incremental event-stream parsing and reconnection state.

const DEFAULT_RETRY_MILLIS: u64 = 3000;

const MAX_EVENT_RECORD_BYTES: usize = 2 * 1024 * 1024;

/// An event-stream line or pending event exceeded the parser's byte limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordTooLarge;

impl std::fmt::Display for RecordTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "event stream record exceeds {MAX_EVENT_RECORD_BYTES} bytes")
    }
}

impl std::error::Error for RecordTooLarge {}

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
    /// Consume response bytes as the returned iterator is advanced.
    ///
    /// # Errors
    /// Yields an error and ends iteration when an unfinished record exceeds the byte limit.
    /// Call [Self::end_response] before starting another response after an error.
    pub fn push<'a>(&'a mut self, bytes: &'a [u8]) -> impl Iterator<Item = Result<Event, RecordTooLarge>> + 'a {
        let mut remaining = bytes.iter();
        std::iter::from_fn(move || {
            for &byte in remaining.by_ref() {
                if self.after_cr {
                    self.after_cr = false;
                    if byte == b'\n' { continue; }
                }
                if matches!(byte, b'\r' | b'\n') {
                    self.after_cr = byte == b'\r';
                    if let Some(event) = self.parse_line() { return Some(Ok(event)); }
                } else {
                    if self.line.len() + self.data.len() >= MAX_EVENT_RECORD_BYTES {
                        remaining = [].iter();
                        return Some(Err(RecordTooLarge));
                    }
                    self.line.push(byte);
                }
            }
            None
        })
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

    fn parse_line(&mut self) -> Option<Event> {
        let mut line = std::mem::take(&mut self.line);
        if self.first_line {
            self.first_line = false;
            if line.starts_with(&[0xef, 0xbb, 0xbf]) { line.drain(..3); }
        }
        if line.is_empty() {
            self.last_event_id.clone_from(&self.pending_id);
            let event_type = std::mem::take(&mut self.event_type);
            return if self.data.is_empty() { None } else {
                self.data.pop();
                let event = Event {
                    event_type: if event_type.is_empty() { "message".into() } else { event_type },
                    data: String::from_utf8_lossy(&self.data).into_owned(),
                    last_event_id: self.last_event_id.clone(),
                };
                self.data.clear();
                Some(event)
            };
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
        None
    }
}
