use std::future::Future;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_io::AsyncRead;
use smol::channel::{Receiver, Sender};

type Chunk = Result<Vec<u8>, String>;
type Pending = Pin<Box<dyn Future<Output = io::Result<Chunk>> + Send>>;

pub(super) struct UploadReader {
    demand: Sender<()>,
    chunks: Pin<Box<Receiver<Chunk>>>,
    pending: Option<Pending>,
    remaining: Vec<u8>,
    offset: usize,
    ended: bool,
}

impl UploadReader {
    pub(super) fn new() -> (Self, Receiver<()>, Sender<Chunk>) {
        let (demand, requests) = smol::channel::bounded(1);
        let (supply, chunks) = smol::channel::bounded(1);
        (Self { demand, chunks: Box::pin(chunks), pending: None, remaining: Vec::new(), offset: 0, ended: false }, requests, supply)
    }
}

impl AsyncRead for UploadReader {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut [u8]) -> Poll<io::Result<usize>> {
        if buffer.is_empty() || self.ended { return Poll::Ready(Ok(0)); }
        if self.offset == self.remaining.len() {
            if self.pending.is_none() {
                let (demand, chunks) = (self.demand.clone(), self.chunks.as_ref().get_ref().clone());
                self.pending = Some(Box::pin(async move {
                    demand.send(()).await.map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "upload demand closed"))?;
                    chunks.recv().await.map_err(|_| io::Error::new(io::ErrorKind::UnexpectedEof, "upload source closed"))
                }));
            }
            let chunk = match self.pending.as_mut().expect("upload demand exists").as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(result) => result?,
            };
            self.pending = None;
            self.remaining = chunk.map_err(io::Error::other)?;
            self.offset = 0;
            if self.remaining.is_empty() { self.ended = true; return Poll::Ready(Ok(0)); }
        }
        let count = buffer.len().min(self.remaining.len() - self.offset);
        buffer[..count].copy_from_slice(&self.remaining[self.offset..self.offset + count]);
        self.offset += count;
        Poll::Ready(Ok(count))
    }
}

#[cfg(test)]
mod tests {
    use smol::io::AsyncReadExt;

    #[test]
    fn next_chunk_is_requested_only_after_the_previous_chunk_is_consumed() {
        smol::block_on(async {
            let (mut reader, requests, supply) = super::UploadReader::new();
            let mut bytes = [0; 2];
            assert!(smol::future::poll_once(reader.read(&mut bytes)).await.is_none());
            requests.try_recv().unwrap();
            supply.send(Ok(b"abcd".to_vec())).await.unwrap();
            assert_eq!(reader.read(&mut bytes).await.unwrap(), 2);
            assert_eq!(&bytes, b"ab");
            assert!(requests.try_recv().is_err());
            assert_eq!(reader.read(&mut bytes).await.unwrap(), 2);
            assert_eq!(&bytes, b"cd");
            assert!(requests.try_recv().is_err());
            assert!(smol::future::poll_once(reader.read(&mut bytes)).await.is_none());
            requests.try_recv().unwrap();
            supply.send(Ok(Vec::new())).await.unwrap();
            assert_eq!(reader.read(&mut bytes).await.unwrap(), 0);
            assert_eq!(reader.read(&mut bytes).await.unwrap(), 0);
            assert!(requests.try_recv().is_err());
        });
    }
}
