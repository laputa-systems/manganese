use std::io::{self, Cursor, Read};
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use brotli::{BrotliDecompressStream, BrotliResult, BrotliState, HeapAlloc};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use smol::channel::{Receiver, Sender};
use zlib_rs::{Inflate, InflateFlush, Status};

use super::{Coding, InflateDecoder, truncated_zstd};

const OUTPUT_BYTES: usize = 32 * 1024;
const ZSTD_WINDOW_BYTES: usize = 8 * 1024 * 1024;
const ZSTD_BLOCK_BYTES: usize = 128 * 1024;

/// Stream one channel of encoded chunks to another in reverse coding
/// order. Stop every layer on the first error or receiver closure.
///
/// # Errors
/// Reports malformed streams and closed output channels.
pub async fn decode_stream(codings: &[Coding], source: Receiver<Vec<u8>>, output: Sender<Vec<u8>>) -> io::Result<()> {
    if codings.is_empty() {
        while let Ok(bytes) = source.recv().await { output.send(bytes).await.map_err(|_| io::ErrorKind::BrokenPipe)?; }
        return Ok(());
    }
    let close = source.clone();
    let mut input = source;
    let mut layers: Vec<Option<Pin<Box<dyn Future<Output = io::Result<()>> + '_>>>> = Vec::with_capacity(codings.len());
    for (index, &coding) in codings.iter().rev().enumerate() {
        let (send, next) = smol::channel::bounded(1);
        let destination = if index + 1 == codings.len() { output.clone() } else { send };
        layers.push(Some(Box::pin(decode_layer(coding, input, destination, &close))));
        input = next;
    }
    drop(input);
    drop(output);
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for layer in &mut layers {
            let Some(future) = layer else { continue; };
            match future.as_mut().poll(cx) {
                Poll::Ready(Ok(())) => *layer = None,
                Poll::Ready(Err(error)) => { close.close(); return Poll::Ready(Err(error)); }
                Poll::Pending => pending = true,
            }
        }
        if pending { Poll::Pending } else { Poll::Ready(Ok(())) }
    }).await
}

async fn decode_layer(coding: Coding, source: Receiver<Vec<u8>>, output: Sender<Vec<u8>>, close: &Receiver<Vec<u8>>) -> io::Result<()> {
    let mut source = Input { source, bytes: Vec::new(), consumed: 0 };
    let result = match coding {
        Coding::Gzip => inflate(&mut source, &output).await,
        Coding::Deflate => deflate(&mut source, &output).await,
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

async fn inflate(input: &mut Input, output: &Sender<Vec<u8>>) -> io::Result<()> {
    let mut decoder = Inflate::new(true, 31);
    let mut ended = false;
    let mut decoded = vec![0; OUTPUT_BYTES];
    while input.fill().await {
        let buffer = input.remaining();
        let mut offset = 0;
        loop {
            if ended {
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
        input.consumed += offset;
    }
    if ended { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}

async fn deflate(input: &mut Input, output: &Sender<Vec<u8>>) -> io::Result<()> {
    let mut decoder = InflateDecoder::deflate();
    let mut decoded = vec![0; OUTPUT_BYTES];
    while input.fill().await {
        let mut remaining = input.remaining();
        let length = remaining.len();
        loop {
            let before = remaining.len();
            let written = decoder.read(&mut remaining, &mut decoded).map_err(|_| io::ErrorKind::InvalidData)?;
            deliver(output, &decoded[..written]).await?;
            if remaining.is_empty() && written < decoded.len() { break; }
            if before == remaining.len() && written == 0 { return Err(io::ErrorKind::InvalidData.into()); }
        }
        input.consumed += length - remaining.len();
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stacked_gzip_streams_decode_in_reverse_order() {
        let encoded = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\x93\xef\xe6\x60\x00\x03\x66\x6f\x4f\x1d\xcf\x2d\x41\x27\x3c\xd7\xf8\xe8\x7a\xf9\x3e\x7c\xc4\xc4\x50\x9e\xb2\x41\x9e\x1f\x28\x09\x00\x66\x56\x44\xff\x23\x00\x00\x00";
        let (send, source) = smol::channel::bounded(1);
        send.try_send(encoded.to_vec()).unwrap();
        send.close();
        let (output, receive) = smol::channel::bounded(4);
        smol::block_on(decode_stream(&[Coding::Gzip, Coding::Gzip], source, output)).unwrap();
        assert_eq!(receive.try_recv().unwrap(), b"data: layered\n\n");
    }

    #[test]
    fn five_coding_layers_decode_without_a_recursive_stack() {
        let hex = b"1f8b080000000000000393efe6600003e6c9ef9f2530303f3bf97ebeaa8181bdf5cfba7dab1a0f7e5abedffffcee382b55abbcf05ffb6e2c5830cdddf7f9ff7d13ad0e5ffeaef3767b46b3d8e2177a9eaecc0bfc189eee7836db01681600076722bc52000000";
        let encoded = hex.chunks_exact(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect();
        let (send, source) = smol::channel::bounded(1);
        send.try_send(encoded).unwrap();
        send.close();
        let (output, receive) = smol::channel::bounded(4);
        smol::block_on(decode_stream(&[Coding::Gzip; 5], source, output)).unwrap();
        assert_eq!(receive.try_recv().unwrap(), b"data: five\n\n");
    }

    #[test]
    fn fragmented_ambiguous_deflate_replays_its_raw_prefix() {
        let encoded = b"\x78\x01\x00\xfe\xffA\x01\x01\x00\xfe\xffB";
        let (send, source) = smol::channel::bounded(encoded.len());
        for &byte in encoded { send.try_send(vec![byte]).unwrap(); }
        send.close();
        let (output, receive) = smol::channel::bounded(encoded.len());
        smol::block_on(decode_stream(&[Coding::Deflate], source, output)).unwrap();
        let mut decoded = Vec::new();
        while let Ok(bytes) = receive.try_recv() { decoded.extend(bytes); }
        assert_eq!(decoded, b"AB");
    }

    #[test]
    fn invalid_inner_coding_cancels_an_open_outer_stream() {
        let row = include_str!("../../../oracle/harness/event-source/compressed-fixtures.tsv").lines().next().unwrap();
        let hex = row.split_ascii_whitespace().nth(1).unwrap().as_bytes();
        let bytes = hex.chunks_exact(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect();
        let (send, source) = smol::channel::bounded(1);
        send.try_send(bytes).unwrap();
        let (output, _receive) = smol::channel::bounded(1);
        let result = smol::block_on(smol::future::or(async {
            Some(decode_stream(&[Coding::Gzip, Coding::Gzip], source, output).await)
        }, async {
            smol::Timer::after(Duration::from_secs(3)).await;
            None
        }));
        assert!(result.expect("invalid inner coding must cancel the open source").is_err());
        assert!(send.is_closed());
    }
}
