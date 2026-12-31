use devtools_endpoint::endpoint::DesktopNavigation;
use input_xkb::Key;
use url_parser::Url;

use super::{EventPublisher, Tab, clipboard::{Clipboard, Paste}};
use ozone_wayland::Window;

pub(super) struct Address {
    upload: Option<Upload>,
    text: String,
    cursor: usize,
    selected: bool,
    rejected: bool,
    paste: Option<Paste>,
    pub(super) frame: Option<Vec<u8>>,
}

pub(super) struct Upload {
    loader: String,
    key: std::num::NonZeroU32,
    origin: String,
}

fn focused_file(tab: &mut Tab) -> Option<std::num::NonZeroU32> {
    let selector: Vec<_> = "input[type=file]:enabled:focus".encode_utf16().collect();
    let index = tab.page.query_selector(0, &selector).ok()??;
    Some(tab.page.snapshot().ok()?.get(index as usize)?.key)
}

impl Upload {
    pub(super) fn select(self, tab: &mut Tab, path: &str) -> bool {
        if tab.loader != self.loader || tab.document.is_closed() || tab.navigation.is_some()
            || focused_file(tab) != Some(self.key) { return false; }
        let Ok((name, data)) = crate::browser::Page::read_upload(std::path::Path::new(path)) else { return false; };
        tab.page.select_file(self.key, name, &data).is_ok()
    }
}

fn destination(text: &str) -> Option<String> {
    let url = Url::parse(text.trim()).ok()?;
    crate::network::policy(&url, None).ok()?;
    Some(url.as_str().to_owned())
}

impl Address {
    pub(super) fn new(url: &str) -> Self {
        let text = destination(url).filter(|s| s.bytes().all(|c| (b' '..=b'~').contains(&c))).unwrap_or_default();
        Self { cursor: text.len(), text, selected: true, rejected: false, paste: None, frame: None, upload: None }
    }

    pub(super) fn picker(tab: &mut Tab) -> Option<Self> {
        let url = Url::parse(tab.document.url()).ok()?;
        if !matches!(url.scheme(), "http" | "https") { return None; }
        let upload = Upload {
            loader: tab.loader.clone(), key: focused_file(tab)?, origin: url.origin().ascii_serialization(),
        };
        Some(Self { upload: Some(upload), selected: false, ..Self::new("") })
    }

    pub(super) fn picking(&self) -> bool { self.upload.is_some() }

    pub(super) fn review(&mut self, width: usize) -> Option<(String, String, Upload)> {
        let title = format!("Send to {}    Ctrl+Shift+U to send    Esc to cancel", self.upload.as_ref()?.origin);
        if self.rejected || !self.text.starts_with('/') || !fits(width, &title) || !fits(width, &self.text) {
            self.rejected = true;
            return None;
        }
        Some((title, std::mem::take(&mut self.text), self.upload.take()?))
    }

    fn insert(&mut self, text: &str) {
        let retained = if self.selected { 0 } else { self.text.len() };
        if text.is_empty() || retained.saturating_add(text.len()) > web_protocol::MAX_PATH
            || !text.bytes().all(|c| (b' '..=b'~').contains(&c))
        {
            self.rejected = true;
            return;
        }
        if self.selected {
            self.cursor = 0;
            self.text.clear();
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.selected = false;
        self.rejected = false;
    }

    pub(super) fn poll_paste(&mut self) -> bool {
        let Some(mut paste) = self.paste.take() else { return false; };
        match paste.poll() {
            Ok(None) => {
                self.paste = Some(paste);
                return false;
            }
            Ok(Some(text)) => self.insert(text),
            Err(_) => self.rejected = true,
        }
        true
    }

    pub(super) fn cancel_paste(&mut self) -> bool {
        if self.paste.take().is_none() { return false; }
        self.rejected = true;
        true
    }

    pub(super) fn clipboard(&mut self, key: &Key, serial: u32, clipboard: &mut Clipboard, window: &mut Window) {
        if key.modifiers & !(2 | 16) != 4 { return; }
        match key.keysyms.as_slice() {
            [symbol @ (0x43 | 0x63 | 0x58 | 0x78)] if self.selected && !self.text.is_empty() => {
                if !clipboard.copy(window, serial, &self.text) {
                    self.rejected = true;
                } else if matches!(*symbol, 0x58 | 0x78) {
                    self.text.clear();
                    self.cursor = 0;
                    self.selected = false;
                    self.rejected = false;
                }
            }
            [0x56 | 0x76] => {
                self.paste = clipboard.paste(window);
                self.rejected = self.paste.is_none();
            }
            _ => {}
        }
    }

    fn edit(&mut self, key: &Key) {
        let modifiers = key.modifiers & !(2 | 16);
        if modifiers == 4 && matches!(key.keysyms.as_slice(), [0x41 | 0x61 | 0x4c | 0x6c]) {
            self.selected = true;
            self.cursor = self.text.len();
            return;
        }
        if modifiers & !1 != 0 { return; }
        match key.keysyms.as_slice() {
            [0xff50] => self.cursor = 0,
            [0xff57] => self.cursor = self.text.len(),
            [0xff51] => self.cursor = if self.selected { 0 } else { self.cursor.saturating_sub(1) },
            [0xff53] => self.cursor = (self.cursor + 1).min(self.text.len()),
            [0xff08 | 0xffff] if self.selected => {
                self.text.clear();
                self.cursor = 0;
            }
            [0xff08] if self.cursor > 0 => {
                self.cursor -= 1;
                self.text.remove(self.cursor);
            }
            [0xffff] if self.cursor < self.text.len() => { self.text.remove(self.cursor); }
            _ if !key.text.is_empty() => return self.insert(&key.text),
            _ => return,
        }
        self.selected = false;
        self.rejected = false;
    }

    pub(super) fn dismissed(&mut self, key: &Key, tab: &Tab, publisher: &EventPublisher) -> bool {
        match key.keysyms.as_slice() {
            [0xff1b] => true,
            [0xff0d | 0xff8d] if key.modifiers & !(2 | 16) == 0 => {
                if !self.rejected && let Some(url) = destination(&self.text)
                    && publisher.navigate_displayed(&tab.frame, &tab.document, DesktopNavigation::Address(url)) { return true; }
                self.rejected = true;
                false
            }
            _ => {
                self.edit(key);
                false
            }
        }
    }

    pub(super) fn paint(&self, pixels: &mut [u8], width: usize) {
        if self.picking() && pixels.len() >= 88 * width * 4 {
            let label = &mut pixels[44 * width * 4..88 * width * 4];
            label.fill(255);
            draw_text(label, width, 14, b"Upload file    Absolute path    Enter to review    Esc to cancel");
        }
        for (y, row) in pixels.chunks_exact_mut(width * 4).take(44).enumerate() {
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let color = if !(6..38).contains(&y) || x < 8 || x + 8 >= width {
                    if self.rejected { [48, 42, 170, 255] } else { [65, 47, 31, 255] }
                } else if self.selected { [248, 226, 199, 255] }
                else { [255; 4] };
                pixel.copy_from_slice(&color);
            }
        }
        let available = width.saturating_sub(34);
        let text = self.text.as_bytes();
        let mut start = 0;
        let mut offset = 0;
        if !self.selected {
            for (i, &c) in text[..self.cursor].iter().enumerate().rev() {
                let next = offset + usize::from(glyph(c)[0]);
                if next > available { start = i + 1; break; }
                offset = next;
            }
        }
        draw_text(pixels, width, 14, &text[start..]);
        if !self.selected && offset + 16 < width {
            let column = (offset + 16) * 4;
            for row in pixels.chunks_exact_mut(width * 4).skip(12).take(20) {
                row[column..column + 4].copy_from_slice(&[173, 89, 24, 255]);
            }
        }
    }
}

pub(super) fn unavailable(width: usize, height: usize) -> Vec<u8> {
    let mut pixels = [245, 241, 237, 255].repeat(width * height);
    draw_text(&mut pixels, width, 14, b"Cannot display this page. Try reloading or use Ctrl+L to navigate.");
    pixels
}

pub(super) fn fits(width: usize, text: &str) -> bool {
    text.bytes().all(|c| c == b' ' || c.is_ascii_graphic())
        && 34 + text.bytes().map(|c| usize::from(glyph(c)[0])).sum::<usize>() < width
}

pub(super) fn draw_text(pixels: &mut [u8], width: usize, mut x: usize, text: &[u8]) {
    for &c in text {
        if x + 20 >= width { break; }
        let glyph = glyph(c);
        for (mask, row) in glyph[1..].chunks_exact(20).zip(pixels.chunks_exact_mut(width * 4).skip(10)) {
            for (&alpha, pixel) in mask.iter().zip(row[x * 4..].chunks_exact_mut(4)) {
                for (component, ink) in pixel[..3].iter_mut().zip([62u16, 45, 24]) {
                    let a = u16::from(alpha);
                    *component = ((u16::from(*component) * (255 - a) + ink * a) / 255) as u8;
                }
            }
        }
        x += usize::from(glyph[0]);
    }
}

fn glyph(ch: u8) -> &'static [u8] {
    const CELL: usize = 1 + 20 * 24;
    const ATLAS: &[u8; 95 * CELL] = include_bytes!(concat!(env!("OUT_DIR"), "/address.gray"));
    let start = usize::from(ch - b' ') * CELL;
    &ATLAS[start..start + CELL]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_use_the_browser_network_policy() {
        assert_eq!(destination("https://example.org").as_deref(), Some("https://example.org/"));
        for address in ["file:///data", "javascript:1", "http://x@localhost/", "http://localhost:25/", "words"] {
            assert!(destination(address).is_none(), "{address}");
        }
    }

    #[test]
    fn cancelling_a_partial_paste_preserves_the_address_and_closes_the_reader() {
        use std::io::{self, Write};

        let original = "https://example.org/orders";
        let mut bar = Address::new(original);
        let (reader, mut writer) = io::pipe().unwrap();
        bar.paste = Some(Paste::new(reader).unwrap());
        writer.write_all(b"https://example.org/").unwrap();
        assert!(!bar.poll_paste());
        assert!(bar.cancel_paste());
        assert_eq!(writer.write(b"late").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(!bar.poll_paste());
        assert!(bar.rejected && bar.selected);
        assert_eq!(bar.text, original);
        bar.insert("new");
        assert!(!bar.rejected && !bar.selected);
        assert_eq!(bar.text, "new");
    }

    #[test]
    fn pasted_text_is_validated_before_it_replaces_a_selection() {
        let url = "http://localhost/orders";
        let mut bar = Address::new(url);
        for invalid in ["", "\n", "a\r\nb", "x\0y", "\u{202e}", &"x".repeat(web_protocol::MAX_PATH + 1)] {
            bar.insert(invalid);
            assert!(bar.rejected && bar.selected);
            assert_eq!(bar.text, url);
        }
        bar.insert("test");
        assert!(!bar.rejected && !bar.selected);
        bar.cursor = 2;
        bar.insert("a");
        assert_eq!(bar.text, "teast");
        assert_eq!(bar.cursor, 3);
        bar.insert(&"b".repeat(web_protocol::MAX_PATH));
        assert!(bar.rejected);
        assert_eq!(bar.text, "teast");
    }

    #[test]
    fn prompts_must_fit_without_losing_the_end_of_a_file_name() {
        assert!(fits(600, "Download receipt.txt"));
        assert!(!fits(600, &"W".repeat(94)));
        assert!(!fits(600, "receipt\n.txt"));
        assert!(!fits(600, "π.txt"));
    }

    #[test]
    fn the_overlay_clips_to_the_allocated_buffer() {
        let mut bar = Address::new("http://localhost/orders");
        for width in [1, 16, 32, 35, 64, 1280] {
            for height in [1, 20, 44, 45] {
                let mut pixels = vec![0; width * height * 4];
                for selected in [false, true] {
                    bar.selected = selected;
                    bar.paint(&mut pixels, width);
                    assert_eq!(pixels[3], 255);
                    assert!(pixels.iter().skip(width * 44 * 4).all(|&p| p == 0));
                }
            }
        }
    }
}
