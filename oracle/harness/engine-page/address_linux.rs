use devtools_endpoint::endpoint::DesktopNavigation;
use input_xkb::Key;
use url_parser::Url;

use super::{EventPublisher, Tab};

pub(super) struct Address {
    text: String,
    cursor: usize,
    selected: bool,
    rejected: bool,
    pub(super) frame: Option<Vec<u8>>,
}

fn destination(text: &str) -> Option<String> {
    let url = Url::parse(text.trim()).ok()?;
    crate::network::policy(&url, None).ok()?;
    Some(url.as_str().to_owned())
}

impl Address {
    pub(super) fn new(url: &str) -> Self {
        let text = destination(url).filter(|s| s.bytes().all(|c| (b' '..=b'~').contains(&c))).unwrap_or_default();
        Self { cursor: text.len(), text, selected: true, rejected: false, frame: None }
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
            _ if !key.text.is_empty() => {
                let retained = if self.selected { 0 } else { self.text.len() };
                if key.text.len() > web_protocol::MAX_PATH - retained
                    || !key.text.bytes().all(|c| (b' '..=b'~').contains(&c))
                {
                    self.rejected = true;
                    return;
                }
                if self.selected {
                    self.cursor = 0;
                    self.text.clear();
                }
                self.text.insert_str(self.cursor, &key.text);
                self.cursor += key.text.len();
            }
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
        draw_text(pixels, width, &text[start..]);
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
    draw_text(&mut pixels, width, b"Cannot display this page. Try reloading or use Ctrl+L to navigate.");
    pixels
}

fn draw_text(pixels: &mut [u8], width: usize, text: &[u8]) {
    let mut x = 14;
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
