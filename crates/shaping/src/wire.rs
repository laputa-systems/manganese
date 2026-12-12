use std::io::{self, BufRead, Read, Write};

use harfrust::{Direction, Feature, Language, Script, Tag, Variation};

pub struct Request<'a> {
    pub font: &'a [u8],
    pub index: u32,
    pub text: &'a str,
    pub direction: Direction,
    pub script: Option<Script>,
    pub language: Option<Language>,
    pub features: Vec<Feature>,
    pub variations: Vec<Variation>,
}

fn take<'a>(input: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (field, rest) = input.split_at_checked(len)?;
    *input = rest;
    Some(field)
}

fn word(input: &mut &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(take(input, 4)?.try_into().ok()?))
}

fn tag(input: &mut &[u8]) -> Option<Tag> {
    Some(Tag::from_be_bytes(take(input, 4)?.try_into().ok()?))
}

fn field<'a>(input: &mut &'a [u8], limit: usize) -> Option<&'a [u8]> {
    let len = word(input)? as usize;
    if len > limit {
        return None;
    }
    take(input, len)
}

impl<'a> Request<'a> {
    pub fn parse(mut input: &'a [u8]) -> Option<Self> {
        let index = word(&mut input)?;
        let direction = match take(&mut input, 1)?[0] {
            0 => Direction::LeftToRight,
            1 => Direction::RightToLeft,
            2 => Direction::TopToBottom,
            3 => Direction::BottomToTop,
            _ => return None,
        };
        let script = Script::from_iso15924_tag(tag(&mut input)?);
        let locale = field(&mut input, 128)?;
        let language = if locale.is_empty() { None } else { Some(Language::new(locale)?) };
        let text = std::str::from_utf8(field(&mut input, 65536)?).ok()?;
        let mut features = Vec::new();
        for _ in 0..take(&mut input, 1)?[0] {
            features.push(Feature {
                tag: tag(&mut input)?,
                value: word(&mut input)?,
                start: word(&mut input)?,
                end: word(&mut input)?,
            });
        }
        let mut variations = Vec::new();
        for _ in 0..take(&mut input, 1)?[0] {
            let tag = tag(&mut input)?;
            let value = f32::from_bits(word(&mut input)?);
            variations.push(Variation { tag, value });
        }
        let font = field(&mut input, 16 * 1024 * 1024)?;
        input.is_empty().then_some(Self { font, index, text, direction, script, language, features, variations })
    }
}

pub fn metric_bits(metric: Option<f32>) -> u32 {
    metric.map_or(u32::MAX, f32::to_bits)
}

pub fn reply(upem: u16, glyphs: impl ExactSizeIterator<Item = [u32; 10]>) -> Vec<u8> {
    let mut output = Vec::with_capacity(7 + glyphs.len() * 40);
    output.push(0);
    output.extend_from_slice(&upem.to_be_bytes());
    output.extend_from_slice(&(glyphs.len() as u32).to_be_bytes());
    for glyph in glyphs {
        for field in glyph {
            output.extend_from_slice(&field.to_be_bytes());
        }
    }
    output
}

pub fn serve(mut input: impl BufRead, mut output: impl Write, respond: impl Fn(Request<'_>) -> Vec<u8>) -> io::Result<()> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"MGB1" {
        return Err(io::Error::other("missing MGB1 preamble"));
    }
    output.write_all(&header)?;
    output.flush()?;
    let mut record = Vec::new();
    while !input.fill_buf()?.is_empty() {
        input.read_exact(&mut header)?;
        let len = u32::from_be_bytes(header);
        let result = if len > 17 * 1024 * 1024 {
            if io::copy(&mut (&mut input).take(u64::from(len)), &mut io::sink())? != u64::from(len) {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            vec![1]
        } else {
            record.resize(len as usize, 0);
            input.read_exact(&mut record)?;
            Request::parse(&record).map_or_else(|| vec![1], &respond)
        };
        output.write_all(&(result.len() as u32).to_be_bytes())?;
        output.write_all(&result)?;
        output.flush()?;
    }
    Ok(())
}
