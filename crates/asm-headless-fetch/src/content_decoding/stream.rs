use std::io::{self, Cursor, Read};

use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, HeapAlloc};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use smol::channel::{Receiver, Sender};
use zlib_rs::{Inflate, InflateFlush, Status};

use super::{Coding, truncated_zstd};

const OUTPUT_BYTES: usize = 32 * 1024;
const ZSTD_WINDOW_BYTES: usize = 8 * 1024 * 1024;
const ZSTD_BLOCK_BYTES: usize = 128 * 1024;

pub(crate) async fn decode_stream(codings: &[Coding], source: Receiver<Vec<u8>>, output: Sender<Vec<u8>>) -> io::Result<()> {
    let close = source.clone();
    decode_layers(codings, source, output, &close).await
}

async fn decode_layers(codings: &[Coding], source: Receiver<Vec<u8>>, output: Sender<Vec<u8>>, close: &Receiver<Vec<u8>>) -> io::Result<()> {
    let Some((&coding, remaining)) = codings.split_last() else {
        while let Ok(bytes) = source.recv().await { output.send(bytes).await.map_err(|_| io::ErrorKind::BrokenPipe)?; }
        return Ok(());
    };
    if remaining.is_empty() { return decode_layer(coding, source, output, close).await; }
    let (send, receive) = smol::channel::bounded(1);
    let decode = decode_layer(coding, source, send, close);
    let rest = Box::pin(decode_layers(remaining, receive, output, close));
    let (result, downstream) = smol::future::zip(decode, rest).await;
    result.and(downstream)
}

async fn decode_layer(coding: Coding, source: Receiver<Vec<u8>>, output: Sender<Vec<u8>>, close: &Receiver<Vec<u8>>) -> io::Result<()> {
    let mut source = Input { source, bytes: Vec::new(), consumed: 0 };
    let result = match coding {
        Coding::Gzip | Coding::Deflate => inflate(&mut source, &output, coding).await,
        Coding::Brotli => decode_brotli(&mut source, &output).await,
        Coding::Zstd => decode_zstd(&mut source, &output).await,
    };
    if result.is_err() { close.close(); }
    result
}

struct Input {
    source: Receiver<Vec<u8>>,
    bytes: Vec<u8>,
    consumed: usize,
}

impl Input {
    async fn fill(&mut self) -> bool {
        while self.consumed == self.bytes.len() {
            let Ok(bytes) = self.source.recv().await else { return false; };
            self.bytes = bytes;
            self.consumed = 0;
        }
        true
    }

    fn remaining(&self) -> &[u8] { &self.bytes[self.consumed..] }

    async fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        let mut offset = 0;
        while offset < bytes.len() {
            if !self.fill().await { return Err(io::ErrorKind::UnexpectedEof.into()); }
            let copied = self.remaining().len().min(bytes.len() - offset);
            bytes[offset..offset + copied].copy_from_slice(&self.remaining()[..copied]);
            offset += copied;
            self.consumed += copied;
        }
        Ok(())
    }

    async fn skip(&mut self, mut length: usize) -> io::Result<()> {
        while length != 0 {
            if !self.fill().await { return Err(io::ErrorKind::UnexpectedEof.into()); }
            let consumed = self.remaining().len().min(length);
            self.consumed += consumed;
            length -= consumed;
        }
        Ok(())
    }
}

async fn deliver(output: &Sender<Vec<u8>>, bytes: &[u8]) -> io::Result<()> {
    if !bytes.is_empty() { output.send(bytes.to_vec()).await.map_err(|_| io::ErrorKind::BrokenPipe)?; }
    Ok(())
}

async fn inflate(input: &mut Input, output: &Sender<Vec<u8>>, coding: Coding) -> io::Result<()> {
    let gzip = matches!(coding, Coding::Gzip);
    let mut prefix = [0u8; 2];
    let mut encoded_prefix = &[][..];
    let mut decoder = if gzip {
        Inflate::new(true, 31)
    } else {
        input.read_exact(&mut prefix).await?;
        encoded_prefix = &prefix;
        let zlib = prefix[0] & 0x0f == 8 && prefix[0] >> 4 <= 7 && u16::from_be_bytes(prefix) % 31 == 0;
        Inflate::new(zlib, 15)
    };
    let mut ended = false;
    let mut decoded = vec![0; OUTPUT_BYTES];
    while !encoded_prefix.is_empty() || input.fill().await {
        let is_prefix = !encoded_prefix.is_empty();
        let buffer = if is_prefix { encoded_prefix } else { input.remaining() };
        let mut offset = 0;
        loop {
            if ended {
                if !gzip { return Err(io::ErrorKind::InvalidData.into()); }
                decoder = Inflate::new(true, 31);
            }
            let before = (decoder.total_in(), decoder.total_out());
            let status = decoder.decompress(&buffer[offset..], &mut decoded, InflateFlush::NoFlush);
            let read = usize::try_from(decoder.total_in() - before.0).map_err(io::Error::other)?;
            let written = usize::try_from(decoder.total_out() - before.1).map_err(io::Error::other)?;
            offset += read;
            deliver(output, &decoded[..written]).await?;
            ended = status.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.as_str()))? == Status::StreamEnd;
            if offset == buffer.len() && (ended || written < decoded.len()) { break; }
            if read == 0 && written == 0 { return Err(io::ErrorKind::InvalidData.into()); }
        }
        if is_prefix { encoded_prefix = &[]; } else { input.consumed += offset; }
    }
    if ended { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}

async fn decode_brotli(input: &mut Input, output: &Sender<Vec<u8>>) -> io::Result<()> {
    let mut decoder = BrotliState::new_strict(HeapAlloc::default(), HeapAlloc::default(), HeapAlloc::default());
    let mut decoded = vec![0; OUTPUT_BYTES];
    let mut total = 0;
    while input.fill().await {
        let bytes = input.remaining();
        let mut available = bytes.len();
        let mut consumed = 0;
        loop {
            let mut free = decoded.len();
            let mut written = 0;
            let status = BrotliDecompressStream(&mut available, &mut consumed, bytes, &mut free, &mut written, &mut decoded, &mut total, &mut decoder);
            deliver(output, &decoded[..written]).await?;
            match status {
                BrotliResult::ResultSuccess => {
                    if available != 0 { return Err(io::ErrorKind::InvalidData.into()); }
                    input.consumed += consumed;
                    return if input.fill().await { Err(io::ErrorKind::InvalidData.into()) } else { Ok(()) };
                }
                BrotliResult::NeedsMoreInput if available == 0 => break,
                BrotliResult::NeedsMoreOutput if written != 0 => {}
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        input.consumed += consumed;
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}

async fn decode_zstd(input: &mut Input, output: &Sender<Vec<u8>>) -> io::Result<()> {
    let mut block = Vec::new();
    let mut decoded = vec![0; OUTPUT_BYTES];
    while input.fill().await {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(ZSTD_WINDOW_BYTES as u64);
        let mut header = [0; 18];
        let mut size = 0;
        let checksum = loop {
            input.read_exact(&mut header[size..size + 1]).await?;
            size += 1;
            match decoder.init(&header[..size]) {
                Ok(()) => break Some(header[4] & 0x04 != 0),
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                    input.skip(length as usize).await?;
                    break None;
                }
                Err(error) if size < header.len() && truncated_zstd(&error) => {}
                Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
            }
        };
        let Some(checksum) = checksum else { continue; };
        while !decoder.is_finished() {
            block.resize(3, 0);
            input.read_exact(&mut block).await?;
            let prefix = u32::from_le_bytes([block[0], block[1], block[2], 0]);
            let size = (prefix >> 3) as usize;
            let last = prefix & 1 != 0;
            let coding = (prefix >> 1) & 3;
            if size > ZSTD_BLOCK_BYTES || coding == 3 { return Err(io::ErrorKind::InvalidData.into()); }
            let body = if coding == 1 { 1 } else { size };
            let trailer = if last && checksum { 4 } else { 0 };
            block.resize(3 + body + trailer, 0);
            input.read_exact(&mut block[3..]).await?;
            decoder.decode_blocks(Cursor::new(&block), BlockDecodingStrategy::UptoBlocks(1))
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if decoder.is_finished() && decoder.get_checksum_from_data().is_some_and(|expected| decoder.get_calculated_checksum() != Some(expected)) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            while decoder.can_collect() != 0 {
                let written = decoder.read(&mut decoded)?;
                if written == 0 { return Err(io::ErrorKind::InvalidData.into()); }
                deliver(output, &decoded[..written]).await?;
            }
        }
    }
    Ok(())
}
