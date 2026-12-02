use std::io::{self, BufRead, Read, Write};

use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, HeapAlloc};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use zlib_rs::{Inflate, InflateFlush, Status};

mod stream;
pub(crate) use stream::decode_stream;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyMode { Raw, Document }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding { Gzip, Deflate, Brotli, Zstd }

pub(crate) fn codings(headers: &[(&[u8], &[u8])]) -> Vec<Coding> {
    let mut codings = Vec::new();
    for (_, value) in headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case(b"content-encoding")) {
        for token in value.split(|byte| *byte == b',') {
            let token = token.trim_ascii();
            let coding = if token.eq_ignore_ascii_case(b"gzip") || token.eq_ignore_ascii_case(b"x-gzip") {
                Coding::Gzip
            } else if token.eq_ignore_ascii_case(b"deflate") {
                Coding::Deflate
            } else if token.eq_ignore_ascii_case(b"br") {
                Coding::Brotli
            } else if token.eq_ignore_ascii_case(b"zstd") {
                Coding::Zstd
            } else {
                return Vec::new();
            };
            codings.push(coding);
        }
    }
    codings
}

impl Coding {
    pub(crate) fn write_decoded(self, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<u64> {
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

pub(crate) async fn decode(mode: BodyMode, status: i32, headers: &[(&[u8], &[u8])], body: Vec<u8>) -> Result<Vec<u8>, ()> {
    if mode == BodyMode::Raw || (300..400).contains(&status) || status == 204 || status == 205 { return Ok(body); }
    let mime = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case(b"content-type")).map_or_else(String::new, |(_, value)| crate::cdp::media_type(value));
    if crate::download::is_download(status, headers, &mime) { return Ok(body); }
    decode_codings(&codings(headers), body, usize::MAX).await
}

pub(crate) async fn decode_codings(codings: &[Coding], mut body: Vec<u8>, limit: usize) -> Result<Vec<u8>, ()> {
    for coding in codings.iter().rev() {
        body = match coding {
            Coding::Gzip => match gzip_body(&body)? {
                Some(input) => Box::pin(inflate(input, false, false, limit)).await?,
                None => Vec::new(),
            },
            Coding::Deflate => Box::pin(inflate(&body, true, true, limit)).await?,
            Coding::Brotli => Box::pin(decode_brotli(&body, limit)).await?,
            Coding::Zstd => Box::pin(decode_zstd(&body, limit)).await?,
        };
        if limit != usize::MAX { smol::future::yield_now().await; }
    }
    Ok(body)
}

fn append(output: &mut Vec<u8>, bytes: &[u8], limit: usize) -> Result<(), ()> {
    if bytes.len() > limit.saturating_sub(output.len()) { return Err(()); }
    output.try_reserve(bytes.len()).map_err(|_| ())?;
    output.extend_from_slice(bytes);
    Ok(())
}

fn gzip_body(input: &[u8]) -> Result<Option<&[u8]>, ()> {
    for (index, expected) in [0x1f, 0x8b, 8].into_iter().enumerate() {
        match input.get(index) {
            Some(actual) if *actual != expected => return Err(()),
            None => return Ok(None),
            _ => {}
        }
    }
    if input.len() < 10 { return Ok(None); }
    let flags = input[3];
    let mut offset = 10;
    if flags & 4 != 0 {
        let Some(bytes) = input.get(offset..offset + 2) else { return Ok(None); };
        offset += 2 + usize::from(u16::from_le_bytes([bytes[0], bytes[1]]));
        if offset > input.len() { return Ok(None); }
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            let Some(end) = input[offset..].iter().position(|byte| *byte == 0) else { return Ok(None); };
            offset += end + 1;
        }
    }
    if flags & 2 != 0 { offset += 2; }
    Ok(input.get(offset..))
}

async fn inflate(input: &[u8], header: bool, raw_fallback: bool, limit: usize) -> Result<Vec<u8>, ()> {
    let mut stream = Inflate::new(header, 15);
    let mut output = Vec::new();
    let mut offset = 0;
    let mut first = true;
    let mut pending = false;
    let mut chunk = vec![0u8; 32768];
    while offset < input.len() || pending {
        let before_in = stream.total_in();
        let before_out = stream.total_out();
        let status = match stream.decompress(&input[offset..], &mut chunk, InflateFlush::NoFlush) {
            Ok(status) => status,
            Err(_) if first && raw_fallback => {
                stream = Inflate::new(false, 15);
                first = false;
                continue;
            }
            Err(_) => return Err(()),
        };
        let consumed = usize::try_from(stream.total_in() - before_in).map_err(|_| ())?;
        let produced = usize::try_from(stream.total_out() - before_out).map_err(|_| ())?;
        offset += consumed;
        append(&mut output, &chunk[..produced], limit)?;
        if status == Status::StreamEnd { break; }
        if consumed == 0 && produced == 0 {
            return if offset == input.len() { Ok(output) } else { Err(()) };
        }
        pending = produced == chunk.len();
        first = false;
        smol::future::yield_now().await;
    }
    Ok(output)
}

async fn decode_brotli(input: &[u8], limit: usize) -> Result<Vec<u8>, ()> {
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
            BrotliResult::ResultFailure => return Err(()),
            BrotliResult::ResultSuccess => return Ok(output),
            BrotliResult::NeedsMoreInput if available_in == 0 => return Ok(output),
            _ if written == 0 && available_in == 0 => return Ok(output),
            _ if written == 0 && offset == before => return Err(()),
            _ => {}
        }
        smol::future::yield_now().await;
    }
}

async fn decode_zstd(input: &[u8], limit: usize) -> Result<Vec<u8>, ()> {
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
            Err(error) => return if truncated_zstd(&error) { Ok(output) } else { Err(()) },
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
                    if size as u64 > window.min(131072) { return Err(()); }
                    decoder.append_raw_content(&remaining[3..]).map_err(|_| ())?;
                    let mut end = if descriptor & 4 != 0 { &[1u8, 0, 0, 0, 0, 0, 0][..] } else { &[1u8, 0, 0][..] };
                    decoder.decode_blocks(&mut end, BlockDecodingStrategy::UptoBlocks(1)).map_err(|_| ())?;
                    while decoder.can_collect() != 0 {
                        let count = decoder.read(&mut chunk).map_err(|_| ())?;
                        if count == 0 { return Err(()); }
                        append(&mut output, &chunk[..count], limit)?;
                        smol::future::yield_now().await;
                    }
                    return Ok(output);
                }
            }
            let result = decoder.decode_blocks(&mut source, BlockDecodingStrategy::UptoBlocks(1));
            while decoder.can_collect() != 0 {
                let count = decoder.read(&mut chunk).map_err(|_| ())?;
                if count == 0 { return Err(()); }
                append(&mut output, &chunk[..count], limit)?;
                smol::future::yield_now().await;
            }
            if let Err(error) = result {
                return if truncated_zstd(&error) { Ok(output) } else { Err(()) };
            }
        }
        if decoder.get_checksum_from_data().is_some_and(|expected| decoder.get_calculated_checksum() != Some(expected)) { return Err(()); }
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

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &[u8] = b"<!doctype html><title>decoded</title><p>body marker</p>";
    const GZIP: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\xb3\x51\x4c\xc9\x4f\x2e\xa9\x2c\x48\x55\xc8\x28\xc9\xcd\xb1\xb3\x29\xc9\x2c\xc9\x49\xb5\x4b\x49\x4d\xce\x4f\x49\x4d\xb1\xd1\x87\x70\x6d\x0a\xec\x92\xf2\x53\x2a\x15\x72\x13\x8b\xb2\x53\x8b\x6c\xf4\x0b\xec\x00\xca\x7c\xa1\xec\x37\x00\x00\x00";
    const BR: &[u8] = b"\x1f\x36\x00\x00\x14\xa1\xd2\x3d\x65\x31\x0a\xc5\xb4\x82\xec\x3b\x38\xe4\x48\x0f\xc4\x6d\x81\xa4\x65\x54\x61\x5e\x0b\x53\xe5\x79\xe2\x4c\xea\x2d\x04\xe5\xe9\x04\xe9\xe9\xa7\x04";
    const ZSTD: &[u8] = b"\x28\xb5\x2f\xfd\x04\x58\xb9\x01\x00<!doctype html><title>decoded</title><p>body marker</p>\x99\xac\x5d\x10";

    fn zlib_stored(data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(data.len()).unwrap();
        let mut bytes = vec![0x78, 0x01, 0x01];
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(&(!len).to_le_bytes());
        bytes.extend_from_slice(data);
        bytes.extend_from_slice(&zlib_rs::adler32::adler32(1, data).to_be_bytes());
        bytes
    }

    fn run(coding: &[u8], input: &[u8]) -> Result<Vec<u8>, ()> {
        smol::block_on(decode(BodyMode::Document, 200, &[(b"content-encoding", coding)], input.to_vec()))
    }

    #[test]
    fn frozen_browser_codings_and_unknown_passthrough() {
        for (coding, input) in [(b"gzip".as_slice(), GZIP), (b"x-gzip", GZIP), (b"br", BR), (b"zstd", ZSTD)] {
            assert_eq!(run(coding, input).unwrap(), HTML, "{}", String::from_utf8_lossy(coding));
        }
        let zlib = zlib_stored(HTML);
        assert_eq!(run(b"deflate", &zlib).unwrap(), HTML);
        assert_eq!(run(b"deflate", &GZIP[10..GZIP.len()-8]).unwrap(), HTML);
        assert_eq!(run(b"gzip, deflate", &zlib_stored(GZIP)).unwrap(), HTML);
        assert_eq!(run(b"unknown", GZIP).unwrap(), GZIP);
        assert_eq!(run(b"gzip, unknown", GZIP).unwrap(), GZIP);
        assert_eq!(run(b"identity", GZIP).unwrap(), GZIP);
        assert_eq!(smol::block_on(decode(BodyMode::Raw, 200, &[(b"content-encoding", b"gzip")], GZIP.to_vec())).unwrap(), GZIP);
    }

    #[test]
    fn all_persisted_codings_respect_the_decoded_byte_limit() {
        let zlib = zlib_stored(HTML);
        for (coding, input) in [(Coding::Gzip, GZIP), (Coding::Deflate, &zlib), (Coding::Brotli, BR), (Coding::Zstd, ZSTD)] {
            let decode = |limit| smol::block_on(decode_codings(&[coding], input.to_vec(), limit));
            assert!(decode(HTML.len() - 1).is_err());
            assert_eq!(decode(HTML.len()).unwrap(), HTML);
        }
    }

    #[test]
    fn a_started_decode_can_be_dropped_before_completion() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let input = zlib_stored(&vec![b'x'; 65535]);
        let headers = [(b"content-encoding".as_slice(), b"deflate".as_slice())];
        let mut future = Box::pin(decode(BodyMode::Document, 200, &headers, input));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(future.as_mut().poll(&mut context), Poll::Pending));
        drop(future);
    }

    #[test]
    fn zstd_truncated_compressed_block_returns_the_observed_empty_body() {
        let compressed = b"\x28\xb5\x2f\xfd\x04\x58\xed\x01\x00\x24\x03\x3c\x21\x64\x6f\x63\x74\x79\x70\x65\x20\x68\x74\x6d\x6c\x3e\x3c\x74\x69\x74\x6c\x65\x3e\x64\x65\x63\x6f\x64\x65\x64\x3c\x2f\x3c\x70\x3e\x62\x6f\x64\x79\x20\x6d\x61\x72\x6b\x65\x72\x20\x3c\x2f\x70\x3e\x02\x00\xd1\xee\x85\xd7\x05\x9b\x79\x7a\x82\x2f\xe2";
        for length in [40, 60, 69] {
            assert_eq!(run(b"zstd", &compressed[..length]).unwrap(), b"");
        }
    }

    #[test]
    fn zstd_truncated_second_block_keeps_the_first_block() {
        let compressed = b"\x28\xb5\x2f\xfd\x04\x58\xd4\x01\x00\xe4\x02\x3c\x21\x64\x6f\x63\x74\x79\x70\x65\x20\x68\x74\x6d\x6c\x3e\x3c\x74\x69\x74\x6c\x65\x3e\x64\x65\x63\x6f\x64\x65\x64\x3c\x2f\x3c\x70\x3e\x62\x6f\x64\x79\x20\x6d\x61\x72\x6b\x65\x72\x20\x02\x00\xc9\xff\x2f\xb9\x2e\xd8\xcc\x03\x6d\x00\x00\x28\x20\x3c\x2f\x70\x3e\x01\x00\xa4\xa9\x39\x10\x02\x7f\xa8\x8e\x63";
        let mut expected = b"<!doctype html><title>decoded</title><p>".to_vec();
        expected.extend_from_slice(&b"body marker ".repeat(20000));
        expected.extend_from_slice(b"</p>");
        for length in [68, 75] {
            assert_eq!(run(b"zstd", &compressed[..length]).unwrap(), &expected[..131072]);
        }
    }

    #[test]
    fn zstd_skippable_frames_preserve_following_document() {
        let skip = b"\x50\x2a\x4d\x18\x03\x00\x00\x00xyz";
        assert_eq!(run(b"zstd", &[skip.as_slice(), ZSTD].concat()).unwrap(), HTML);
        assert_eq!(run(b"zstd", &[ZSTD, skip].concat()).unwrap(), HTML);
        assert_eq!(run(b"zstd", &skip[..skip.len()-1]).unwrap(), b"");
    }

    #[test]
    fn frozen_browser_handles_truncation_checksums_and_bad_input() {
        assert!(run(b"gzip", b"not gzip").is_err());
        assert!(run(b"deflate", b"not deflate").is_err());
        assert!(run(b"br", b"not brotli").is_err());
        assert!(run(b"zstd", b"not zstd").is_err());
        assert_eq!(run(b"gzip", &GZIP[..GZIP.len()-5]).unwrap(), HTML);
        let mut bad_crc = GZIP.to_vec();
        let footer = bad_crc.len() - 8;
        bad_crc[footer..].fill(0);
        assert_eq!(run(b"gzip", &bad_crc).unwrap(), HTML);
        assert_eq!(run(b"gzip", &[GZIP, GZIP].concat()).unwrap(), HTML);
        assert_eq!(run(b"gzip", &[]).unwrap(), b"");
        assert_eq!(run(b"br", &BR[..BR.len()-4]).unwrap(), b"<!doctype html><title>decoded</title><p>body ");
        assert_eq!(run(b"zstd", &ZSTD[..ZSTD.len()-5]).unwrap(), &HTML[..HTML.len()-1]);
        assert_eq!(run(b"zstd", &[ZSTD, ZSTD].concat()).unwrap(), [HTML, HTML].concat());
    }
}
