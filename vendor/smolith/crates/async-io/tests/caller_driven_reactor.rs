#![cfg(all(target_os = "linux", not(polling_test_poll_backend)))]

use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::task::{Poll, Waker};
use std::thread;
use std::time::Duration;

use async_io::{block_on, initialize_caller_driven_stream_reactor, Async, Timer};
use futures_lite::future::{or, poll_fn, poll_once};
use futures_lite::io::AsyncReadExt;
use rustix::event::epoll;

#[test]
fn the_owner_drives_timers_readiness_and_external_wakeups() -> io::Result<()> {
    let thread_count = std::fs::read_dir("/proc/self/task")?.count();
    initialize_caller_driven_stream_reactor(epoll::create(epoll::CreateFlags::CLOEXEC)?)?;
    let (local, mut peer) = UnixStream::pair()?;
    let mut local = Async::new(local)?;
    block_on(or(
        async {
            {
                let mut readable = std::pin::pin!(local.readable());
                assert!(poll_once(readable.as_mut()).await.is_none());
                block_on(Timer::after(Duration::from_millis(5)));
                peer.write_all(b"p")?;
                readable.await?;
            }
            let mut byte = [0];
            local.read_exact(&mut byte).await?;
            assert_eq!(byte, *b"p");
            Ok(())
        },
        timeout(),
    ))?;
    assert_eq!(std::fs::read_dir("/proc/self/task")?.count(), thread_count);

    let invoked = AtomicBool::new(false);
    thread::scope(|scope| {
        let (send_waker, receive_waker) = sync_channel::<Waker>(1);
        let invoked = &invoked;
        let worker = scope.spawn(move || {
            let waker = receive_waker.recv_timeout(Duration::from_secs(3)).unwrap();
            invoked.store(true, Ordering::Release);
            waker.wake();
        });
        let mut send_waker = Some(send_waker);
        let result = block_on(or(
            timeout(),
            poll_fn(|cx| {
                if invoked.load(Ordering::Acquire) {
                    return Poll::Ready(Ok(()));
                }
                if let Some(send_waker) = send_waker.take() {
                    send_waker.send(cx.waker().clone()).unwrap();
                }
                Poll::Pending
            }),
        ));
        worker.join().unwrap();
        result
    })
}

async fn timeout() -> io::Result<()> {
    Timer::after(Duration::from_secs(3)).await;
    Err(io::ErrorKind::TimedOut.into())
}
