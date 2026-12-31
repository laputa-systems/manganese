//! Plain text exchange for the address editor and the focused page.

use std::fs::File;
use std::io::{self, PipeReader, Read, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use ozone_wayland::{Event, Window};
use rustix::fs::{OFlags, fcntl_setfl};
use web_protocol::MAX_PATH;

const _: () = assert!(MAX_PATH <= libc::PIPE_BUF);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TextFormat {
    PlainUtf8,
    Plain,
    Utf8String,
}

impl TextFormat {
    const PREFERENCE: [Self; 3] = [Self::PlainUtf8, Self::Plain, Self::Utf8String];

    fn mime(self) -> &'static str {
        match self {
            Self::PlainUtf8 => "text/plain;charset=utf-8",
            Self::Plain => "text/plain",
            Self::Utf8String => "UTF8_STRING",
        }
    }

    fn select(offers: &[String]) -> Option<Self> {
        Self::PREFERENCE.into_iter().find(|format| offers.iter().any(|value| value == format.mime()))
    }
}

#[derive(Default)]
pub(super) struct Clipboard {
    source: Option<(u64, String)>,
    offer: Option<(u64, Option<TextFormat>)>,
}

impl Clipboard {
    pub(super) fn handle(&mut self, event: &Event, window: &mut Window) -> io::Result<()> {
        match event {
            Event::Selection { offer, mime_types } => {
                if let Some((old, _)) = self.offer && Some(old) != *offer {
                    window.release_selection(old).map_err(super::wayland)?;
                }
                self.offer = offer.map(|token| (token, TextFormat::select(mime_types)));
            }
            Event::SelectionCancelled { source } => {
                if self.source.as_ref().is_some_and(|(id, _)| id == source) {
                    self.source = None;
                }
            }
            Event::SelectionSend { source, destination, .. } => {
                if let Some((id, text)) = &self.source && id == source {
                    // A receiver can close or stop reading. One write of at most
                    // Linux PIPE_BUF bytes either fits in the pipe or fails.
                    if fcntl_setfl(destination, OFlags::NONBLOCK).is_ok() {
                        let mut pipe = destination;
                        let _ = pipe.write(text.as_bytes());
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn copy(&mut self, window: &mut Window, serial: u32, text: &str) -> bool {
        if text.is_empty() || text.len() > MAX_PATH { return false; }
        let types = TextFormat::PREFERENCE.map(|format| format.mime().to_owned());
        let Ok(source) = window.set_selection(serial, types.into()) else { return false; };
        self.source = Some((source, text.to_owned()));
        true
    }

    pub(super) fn paste(&self, window: &mut Window) -> Option<Paste> {
        let (token, Some(format)) = self.offer? else { return None; };
        let (reader, writer) = io::pipe().ok()?;
        let paste = Paste::new(reader).ok()?;
        window.receive_selection(token, format.mime(), &File::from(OwnedFd::from(writer))).ok()?;
        Some(paste)
    }
}

pub(super) struct Paste {
    reader: PipeReader,
    bytes: Vec<u8>,
    deadline: Instant,
}

impl Paste {
    pub(super) fn new(reader: PipeReader) -> io::Result<Self> {
        fcntl_setfl(&reader, OFlags::NONBLOCK)?;
        Ok(Self { reader, bytes: Vec::new(), deadline: Instant::now() + Duration::from_secs(1) })
    }

    pub(super) fn poll(&mut self) -> io::Result<Option<&str>> {
        if Instant::now() >= self.deadline { return Err(io::ErrorKind::TimedOut.into()); }
        let left = MAX_PATH + 1 - self.bytes.len();
        match (&self.reader).take(left as u64).read_to_end(&mut self.bytes) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
            Ok(_) if self.bytes.is_empty() || self.bytes.len() > MAX_PATH => Err(io::ErrorKind::InvalidData.into()),
            Ok(_) => std::str::from_utf8(&self.bytes).map(Some).map_err(|_| io::ErrorKind::InvalidData.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefer_utf8_plain_text_regardless_of_offer_order() {
        let mut offered = vec!["text/html".to_owned()];
        assert_eq!(TextFormat::select(&offered), None);
        offered.push("UTF8_STRING".to_owned());
        assert_eq!(TextFormat::select(&offered), Some(TextFormat::Utf8String));
        offered.push("text/plain".to_owned());
        assert_eq!(TextFormat::select(&offered), Some(TextFormat::Plain));
        offered.push("text/plain;charset=utf-8".to_owned());
        assert_eq!(TextFormat::select(&offered), Some(TextFormat::PlainUtf8));
        offered.reverse();
        assert_eq!(TextFormat::select(&offered), Some(TextFormat::PlainUtf8));
    }

    #[test]
    fn paste_requires_the_complete_offer() {
        let (reader, mut writer) = io::pipe().unwrap();
        let mut paste = Paste::new(reader).unwrap();
        assert_eq!(paste.poll().unwrap(), None);
        writer.write_all(b"http://localhost/").unwrap();
        assert_eq!(paste.poll().unwrap(), None);
        writer.write_all(b"orders").unwrap();
        drop(writer);
        assert_eq!(paste.poll().unwrap(), Some("http://localhost/orders"));
    }

    #[test]
    fn paste_refuses_empty_and_incomplete_utf8() {
        for bytes in [b"".as_slice(), b"url\xc3"] {
            let (reader, mut writer) = io::pipe().unwrap();
            let mut paste = Paste::new(reader).unwrap();
            writer.write_all(bytes).unwrap();
            drop(writer);
            assert_eq!(paste.poll().unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn paste_limits_wait_and_size() {
        let (reader, mut writer) = io::pipe().unwrap();
        let mut paste = Paste::new(reader).unwrap();
        paste.deadline = Instant::now();
        writer.write_all(b"late").unwrap();
        assert_eq!(paste.poll().unwrap_err().kind(), io::ErrorKind::TimedOut);

        for tail in [b"".as_slice(), b"x"] {
            let (reader, mut writer) = io::pipe().unwrap();
            let mut paste = Paste::new(reader).unwrap();
            writer.write_all(&[b'x'; MAX_PATH]).unwrap();
            assert_eq!(paste.poll().unwrap(), None);
            writer.write_all(tail).unwrap();
            drop(writer);
            if tail.is_empty() {
                assert_eq!(paste.poll().unwrap().unwrap().len(), MAX_PATH);
            } else {
                assert_eq!(paste.poll().unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
    }
}
