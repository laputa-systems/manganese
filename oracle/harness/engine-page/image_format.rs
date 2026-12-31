//! The network validates the declared type. The page selects the same decoder from the bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageFormat { Png, Jpeg, Webp, Gif, Bmp, Icon, Jxl, Svg }

impl ImageFormat {
    pub(crate) fn detect(data: &[u8]) -> Option<Self> {
        match data {
            [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => Some(Self::Png),
            [0xff, 0xd8, 0xff, ..] => Some(Self::Jpeg),
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(Self::Webp),
            [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some(Self::Gif),
            [b'B', b'M', ..] => Some(Self::Bmp),
            [0, 0, 1, 0, ..] => Some(Self::Icon),
            [0xff, 0x0a, ..] | [0, 0, 0, 12, b'J', b'X', b'L', b' ', 13, 10, 0x87, 10, ..] => Some(Self::Jxl),
            _ => {
                let whitespace = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
                let xml = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
                let xml = &xml[xml.iter().position(|c| !whitespace(c))?..];
                let mut root = if xml.starts_with(b"<?xml") && xml.get(5).is_some_and(whitespace) {
                    let end = xml.windows(2).position(|pair| pair == b"?>")?;
                    let tail = &xml[end + 2..];
                    &tail[tail.iter().position(|c| !whitespace(c))?..]
                } else { xml };
                while let Some(comment) = root.strip_prefix(b"<!--") {
                    let end = comment.windows(2).position(|pair| pair == b"--")?;
                    let tail = comment[end..].strip_prefix(b"-->")?;
                    root = &tail[tail.iter().position(|c| !whitespace(c))?..];
                }
                matches!(root, [b'<', b's', b'v', b'g', b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>', ..])
                    .then_some(Self::Svg)
            }
        }
    }

    pub(crate) fn accepts(mime: &[u8], data: &[u8]) -> bool {
        let Some(format) = Self::detect(data) else { return false; };
        let expected: &[u8] = match format {
            Self::Png => b"image/png",
            Self::Jpeg => b"image/jpeg",
            Self::Webp => b"image/webp",
            Self::Gif => b"image/gif",
            Self::Bmp => b"image/bmp",
            Self::Icon if mime.eq_ignore_ascii_case(b"image/vnd.microsoft.icon") => return true,
            Self::Icon => b"image/x-icon",
            Self::Jxl => b"image/jxl",
            Self::Svg => b"image/svg+xml",
        };
        mime.eq_ignore_ascii_case(expected)
    }
}
