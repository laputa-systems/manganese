#![cfg(all(target_os = "linux", not(polling_test_poll_backend)))]

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::time::Duration;

use async_io::{block_on, initialize_stream_reactor_with_epoll, Async, Timer};
use futures_lite::future::{or, poll_once};
use futures_lite::io::AsyncReadExt;
use rustix::event::epoll;

#[test]
fn waits_for_both_directions_and_observes_peer_eof() -> io::Result<()> {
    let without_cloexec = epoll::create(epoll::CreateFlags::empty())?;
    let error = initialize_stream_reactor_with_epoll(without_cloexec).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

    let poller = epoll::create(epoll::CreateFlags::CLOEXEC)?;
    initialize_stream_reactor_with_epoll(poller)?;
    let (mut local, mut peer) = UnixStream::pair()?;
    local.set_nonblocking(true)?;
    let mut queued = 0;
    loop {
        match local.write(&[1; 4096]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => queued += n,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error),
        }
    }
    let mut local = Async::new_nonblocking(local)?;

    block_on(or(
        async {
            {
                let mut readable = pin!(local.readable());
                let mut writable = pin!(local.writable());
                assert!(poll_once(readable.as_mut()).await.is_none());
                assert!(poll_once(writable.as_mut()).await.is_none());

                peer.read_exact(&mut vec![0; queued])?;
                writable.await?;
                assert!(poll_once(readable.as_mut()).await.is_none());
                peer.write_all(b"p")?;
                readable.await?;
            }
            let mut byte = [0];
            local.read_exact(&mut byte).await?;
            assert_eq!(byte, *b"p");
            peer.shutdown(Shutdown::Write)?;
            assert_eq!(local.read(&mut byte).await?, 0);
            Ok(())
        },
        async {
            Timer::after(Duration::from_secs(5)).await;
            Err(io::ErrorKind::TimedOut.into())
        },
    ))
}
