//! HTTP response content decoding with Hydrogen's truncation and raw-deflate behavior.

use std::io::{self, BufRead, Read, Write};

use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, HeapAlloc};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use zlib_rs::{Inflate, InflateFlush, Status};

mod stream;
#[doc(inline)]
pub use stream::decode_stream;

/// Why a buffered response could not be decoded.
#[derive(Debug)]
pub enum DecodeError {
    UnsupportedCoding,
    TooManyLayers,
    Limit,
    Malformed,
    Inflate(zlib_rs::InflateError),
    Zstd(FrameDecoderError),
    Io(io::Error),
    Allocation(std::collections::TryReserveError),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedCoding => f.write_str("unsupported HTTP content coding"),
            Self::TooManyLayers => f.write_str("too many HTTP content codings"),
            Self::Limit => f.write_str("HTTP content decoding limit exceeded"),
            Self::Malformed => f.write_str("malformed HTTP content coding"),
            Self::Inflate(error) => write!(f, "inflate failed: {error:?}"),
            Self::Zstd(error) => write!(f, "zstd decoding failed: {error}"),
            Self::Io(error) => error.fmt(f),
            Self::Allocation(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Zstd(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::Allocation(error) => Some(error),
            _ => None,
        }
    }
}

/// A single supported Content-Encoding token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coding { Gzip, Deflate, Brotli, Zstd }

/// Parse all Content-Encoding fields in wire order. An absent field
/// or a single identity token leaves the body unchanged.
///
/// # Errors
/// Reject unknown, empty and mixed identity tokens, and more than
/// `max_layers` actual codings.
pub fn codings(headers: &[(&[u8], &[u8])], max_layers: usize) -> Result<Vec<Coding>, DecodeError> {
    let mut identity = false;
    let mut codings = Vec::new();
    for (_, value) in headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding")) {
        for token in value.split(|byte| *byte == b',') {
            let token = token.trim_ascii();
            if identity { return Err(DecodeError::UnsupportedCoding); }
            if token.eq_ignore_ascii_case(b"identity") && codings.is_empty() {
                identity = true;
                continue;
            }
            let coding = if token.eq_ignore_ascii_case(b"gzip") || token.eq_ignore_ascii_case(b"x-gzip") {
                Coding::Gzip
            } else if token.eq_ignore_ascii_case(b"deflate") {
                Coding::Deflate
            } else if token.eq_ignore_ascii_case(b"br") {
                Coding::Brotli
            } else if token.eq_ignore_ascii_case(b"zstd") {
                Coding::Zstd
            } else {
                return Err(DecodeError::UnsupportedCoding);
            };
            if codings.len() >= max_layers { return Err(DecodeError::TooManyLayers); }
            codings.push(coding);
        }
    }
    Ok(codings)
}

impl Coding {
    /// Decode one coding to the caller's writer, which controls its own limit.
    ///
    /// # Errors
    /// Reports input, output and stream decoding failures.
    pub fn write_decoded(self, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<u64> {
        match self {
            Self::Brotli => io::copy(&mut brotli::Decompressor::new(input, 32768), output),
            Self::Zstd => {
                let mut written = 0;
                while !input.fill_buf()?.is_empty() {
                    let mut frame = match ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&mut *input, 1 << 23) {
                        Ok(frame) => frame,
                        Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                            if io::copy(&mut input.take(u64::from(length)), &mut io::sink())? != u64::from(length) {
                                return Err(io::ErrorKind::UnexpectedEof.into());
                            }
                            continue;
                        }
                        Err(error) => return Err(io::Error::other(error)),
                    };
                    written += io::copy(&mut frame, output)?;
                    if frame.decoder.get_checksum_from_data().is_some_and(|check| frame.decoder.get_calculated_checksum() != Some(check)) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                }
                Ok(written)
            }
            Self::Gzip | Self::Deflate => {
                let mut stream = Inflate::new(true, if matches!(self, Self::Gzip) { 31 } else { 15 });
                let mut raw_fallback = matches!(self, Self::Deflate);
                let mut chunk = vec![0u8; 32768];
                loop {
                    let bytes = input.fill_buf()?;
                    let before = (stream.total_in(), stream.total_out());
                    let status = match stream.decompress(bytes, &mut chunk, InflateFlush::NoFlush) {
                        Ok(status) => status,
                        Err(_) if raw_fallback => {
                            stream = Inflate::new(false, 15);
                            raw_fallback = false;
                            continue;
                        }
                        Err(_) => return Err(io::ErrorKind::InvalidData.into()),
                    };
                    raw_fallback = false;
                    let consumed = (stream.total_in() - before.0) as usize;
                    let produced = (stream.total_out() - before.1) as usize;
                    input.consume(consumed);
                    output.write_all(&chunk[..produced])?;
                    if status == Status::StreamEnd { return Ok(stream.total_out()); }
                    if consumed == 0 && produced == 0 { return Err(io::ErrorKind::UnexpectedEof.into()); }
                }
            }
        }
    }
}

/// Undo the supplied content codings from last to first. A caller
/// limits wire bytes separately. The limit here applies to each output
/// layer, including intermediate compressed representations.
///
/// # Errors
/// Reports decoder failures or an exceeded allocation or output limit.
pub async fn decode_codings(codings: &[Coding], mut body: Vec<u8>, limit: usize) -> Result<Vec<u8>, DecodeError> {
    for coding in codings.iter().rev() {
        body = match coding {
            Coding::Gzip | Coding::Deflate => {
                let mut decoder = if *coding == Coding::Gzip { InflateDecoder::gzip() } else { InflateDecoder::deflate() };
                let mut bytes = body.as_slice();
                let mut output = Vec::new();
                let mut chunk = vec![0; 32768];
                loop {
                    let count = decoder.read(&mut bytes, &mut chunk)?;
                    append(&mut output, &chunk[..count], limit)?;
                    if bytes.is_empty() && count < chunk.len() { break; }
                    smol::future::yield_now().await;
                }
                output
            }
            Coding::Brotli => Box::pin(decode_brotli(&body, limit)).await?,
            Coding::Zstd => Box::pin(decode_zstd(&body, limit)).await?,
        };
        if limit != usize::MAX { smol::future::yield_now().await; }
    }
    Ok(body)
}

fn append(output: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<(), DecodeError> {
    if bytes.len() > limit.saturating_sub(output.len()) { return Err(DecodeError::Limit); }
    output.try_reserve(bytes.len()).map_err(DecodeError::Allocation)?;
    output.extend_from_slice(bytes);
    Ok(())
}

#[derive(Default)]
struct GzipHeader {
    fixed: usize,
    flags: u8,
    extra_length: [u8; 2],
    length_bytes: usize,
    extra_remaining: usize,
    crc_bytes: usize,
}

impl GzipHeader {
    fn consume<'a>(&mut self, mut input: &'a [u8]) -> Result<Option<&'a [u8]>, DecodeError> {
        while self.fixed < 10 {
            let Some((&byte, rest)) = input.split_first() else { return Ok(None); };
            if [0x1f, 0x8b, 8].get(self.fixed).is_some_and(|&expected| expected != byte) { return Err(DecodeError::Malformed); }
            if self.fixed == 3 { self.flags = byte; }
            self.fixed += 1;
            input = rest;
        }
        if self.flags & 4 != 0 {
            while self.length_bytes < 2 {
                let Some((&byte, rest)) = input.split_first() else { return Ok(None); };
                self.extra_length[self.length_bytes] = byte;
                self.length_bytes += 1;
                if self.length_bytes == 2 { self.extra_remaining = usize::from(u16::from_le_bytes(self.extra_length)); }
                input = rest;
            }
            let skip = self.extra_remaining.min(input.len());
            self.extra_remaining -= skip;
            input = &input[skip..];
            if self.extra_remaining != 0 { return Ok(None); }
            self.flags &= !4;
        }
        for flag in [8, 16] {
            if self.flags & flag == 0 { continue; }
            let Some(end) = input.iter().position(|&b| b == 0) else { return Ok(None); };
            input = &input[end + 1..];
            self.flags &= !flag;
        }
        if self.flags & 2 != 0 {
            let skip = (2 - self.crc_bytes).min(input.len());
            self.crc_bytes += skip;
            input = &input[skip..];
            if self.crc_bytes != 2 { return Ok(None); }
            self.flags &= !2;
        }
        Ok(Some(input))
    }
}

enum InflateState {
    GzipHeader(GzipHeader),
    Sniff(Vec<u8>),
    Replay { prefix: Vec<u8>, offset: usize },
    Body,
    End,
}

/// Incremental HTTP gzip or deflate decoder retaining partial headers.
pub struct InflateDecoder {
    state: InflateState,
    stream: Inflate,
}

impl std::fmt::Debug for InflateDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InflateDecoder").field("output", &self.stream.total_out()).finish_non_exhaustive()
    }
}

impl InflateDecoder {
    /// Expect an HTTP gzip stream.
    pub fn gzip() -> Self {
        Self { state: InflateState::GzipHeader(GzipHeader::default()), stream: Inflate::new(false, 15) }
    }

    /// Try zlib first, with the browser's headerless fallback.
    pub fn deflate() -> Self {
        Self { state: InflateState::Sniff(Vec::new()), stream: Inflate::new(true, 15) }
    }

    /// Advance `bytes` past consumed input and return the number of output bytes.
    /// If output fills, call again even when the input slice is empty.
    ///
    /// # Errors
    /// Rejects empty output buffers, malformed headers and failed inflation.
    pub fn read(&mut self, bytes: &mut &[u8], output: &mut [u8]) -> Result<usize, DecodeError> {
        if output.is_empty() { return Err(DecodeError::Limit); }
        loop {
            let input = match &mut self.state {
                InflateState::End => { *bytes = &[]; return Ok(0); }
                InflateState::GzipHeader(header) => {
                    let Some(body) = header.consume(bytes)? else { *bytes = &[]; return Ok(0); };
                    *bytes = body;
                    self.state = InflateState::Body;
                    continue;
                }
                InflateState::Replay { prefix, offset } => &prefix[*offset..],
                InflateState::Sniff(_) | InflateState::Body => *bytes,
            };
            let before = (self.stream.total_in(), self.stream.total_out());
            let status = match self.stream.decompress(input, output, InflateFlush::NoFlush) {
                Ok(status) => status,
                Err(error) => {
                    let InflateState::Sniff(prefix) = &mut self.state else { return Err(DecodeError::Inflate(error)); };
                    // Chromium retries headerless HTTP deflate with a synthetic zlib header.
                    self.stream = Inflate::new(true, 15);
                    self.stream.decompress(&[0x78, 0x01], output, InflateFlush::NoFlush).map_err(DecodeError::Inflate)?;
                    self.state = if prefix.is_empty() { InflateState::Body } else {
                        InflateState::Replay { prefix: std::mem::take(prefix), offset: 0 }
                    };
                    continue;
                }
            };
            let consumed = (self.stream.total_in() - before.0) as usize;
            let produced = (self.stream.total_out() - before.1) as usize;
            if status == Status::StreamEnd {
                self.state = InflateState::End;
                *bytes = &[];
                return Ok(produced);
            }
            if !input.is_empty() && consumed == 0 && produced == 0 { return Err(DecodeError::Malformed); }
            match &mut self.state {
                InflateState::Replay { prefix, offset } => {
                    *offset += consumed;
                    if *offset == prefix.len() { self.state = InflateState::Body; }
                    if produced == 0 { continue; }
                }
                state => {
                    if let InflateState::Sniff(prefix) = state {
                        // The browser commits after first output or 1000 accepted input bytes.
                        if produced != 0 || prefix.len() + consumed >= 1000 { *state = InflateState::Body; }
                        else { prefix.extend_from_slice(&bytes[..consumed]); }
                    }
                    *bytes = &bytes[consumed..];
                }
            }
            return Ok(produced);
        }
    }
}

async fn decode_brotli(input: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let mut state = BrotliState::new_strict(HeapAlloc::default(), HeapAlloc::default(), HeapAlloc::default());
    let mut output = Vec::new();
    let mut chunk = vec![0u8; 32768];
    let mut offset = 0;
    let mut total = 0;
    loop {
        let before = offset;
        let mut available_in = input.len() - offset;
        let mut available_out = chunk.len();
        let mut written = 0;
        let status = BrotliDecompressStream(&mut available_in, &mut offset, input, &mut available_out, &mut written, &mut chunk, &mut total, &mut state);
        append(&mut output, &chunk[..written], limit)?;
        match status {
            BrotliResult::ResultFailure => return Err(DecodeError::Malformed),
            BrotliResult::ResultSuccess => return Ok(output),
            BrotliResult::NeedsMoreInput if available_in == 0 => return Ok(output),
            _ if written == 0 && available_in == 0 => return Ok(output),
            _ if written == 0 && offset == before => return Err(DecodeError::Malformed),
            _ => {}
        }
        smol::future::yield_now().await;
    }
}

async fn decode_zstd(input: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let mut source = std::io::Cursor::new(input);
    let mut output = Vec::new();
    let mut chunk = vec![0u8; 32768];
    while (source.position() as usize) < input.len() {
        let frame_start = source.position() as usize;
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(1 << 23);
        match decoder.init(&mut source) {
            Ok(_) => {}
            Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                let at = source.position() as usize;
                if length as usize > input.len() - at { return Ok(output); }
                source.set_position((at + length as usize) as u64);
                smol::future::yield_now().await;
                continue;
            }
            Err(error) => return if truncated_zstd(&error) { Ok(output) } else { Err(DecodeError::Zstd(error)) },
        }
        while !decoder.is_finished() {
            let at = source.position() as usize;
            let remaining = &input[at..];
            if remaining.len() >= 3 {
                let block = u32::from_le_bytes([remaining[0], remaining[1], remaining[2], 0]);
                let size = (block >> 3) as usize;
                if (block >> 1) & 3 == 0 && remaining.len() - 3 < size {
                    let descriptor = input[frame_start + 4];
                    let window = if descriptor & 0x20 != 0 { decoder.content_size() } else {
                        let descriptor = input[frame_start + 5];
                        let base = 1u64 << (10 + (descriptor >> 3));
                        base + base / 8 * u64::from(descriptor & 7)
                    };
                    if size as u64 > window.min(131072) { return Err(DecodeError::Malformed); }
                    decoder.append_raw_content(&remaining[3..]).map_err(DecodeError::Zstd)?;
                    let mut end = if descriptor & 4 != 0 { &[1u8, 0, 0, 0, 0, 0, 0][..] } else { &[1u8, 0, 0][..] };
                    decoder.decode_blocks(&mut end, BlockDecodingStrategy::UptoBlocks(1)).map_err(DecodeError::Zstd)?;
                    while decoder.can_collect() != 0 {
                        let count = decoder.read(&mut chunk).map_err(DecodeError::Io)?;
                        if count == 0 { return Err(DecodeError::Malformed); }
                        append(&mut output, &chunk[..count], limit)?;
                        smol::future::yield_now().await;
                    }
                    return Ok(output);
                }
            }
            let result = decoder.decode_blocks(&mut source, BlockDecodingStrategy::UptoBlocks(1));
            while decoder.can_collect() != 0 {
                let count = decoder.read(&mut chunk).map_err(DecodeError::Io)?;
                if count == 0 { return Err(DecodeError::Malformed); }
                append(&mut output, &chunk[..count], limit)?;
                smol::future::yield_now().await;
            }
            if let Err(error) = result {
                return if truncated_zstd(&error) { Ok(output) } else { Err(DecodeError::Zstd(error)) };
            }
        }
        if decoder.get_checksum_from_data().is_some_and(|expected| decoder.get_calculated_checksum() != Some(expected)) { return Err(DecodeError::Malformed); }
    }
    Ok(output)
}

fn truncated_zstd(error: &FrameDecoderError) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = source {
        if error.downcast_ref::<std::io::Error>().is_some_and(|error| error.kind() == std::io::ErrorKind::UnexpectedEof) { return true; }
        source = error.source();
    }
    false
}

#[test]
fn fields_preserve_application_order_and_reject_partial_decoding() {
    let key = b"Content-Encoding".as_slice();
    let fields: &[(&[u8], &[u8])] = &[
        (key, b"GZip, br"), (b"Content-Length", b"27"), (b"content-encoding", b"\tzStd "),
    ];
    assert_eq!(codings(fields, 3).unwrap(), [Coding::Gzip, Coding::Brotli, Coding::Zstd]);
    assert!(matches!(codings(fields, 2), Err(DecodeError::TooManyLayers)));
    assert!(codings(&[], 0).unwrap().is_empty());
    assert!(codings(&[(key, b"identity")], 0).unwrap().is_empty());
    for field in ["", ",gzip", "gzip,", "identity, gzip", "br, identity", "zstd, unknown"] {
        assert!(matches!(codings(&[(key, field.as_bytes())], 4), Err(DecodeError::UnsupportedCoding)), "{field}");
    }
}
