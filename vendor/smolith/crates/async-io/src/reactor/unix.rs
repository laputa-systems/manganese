// SPDX-License-Identifier: MIT OR Apache-2.0

use polling::{Event, Poller};

use std::fmt;
use std::io::Result;
use std::os::unix::io::{AsRawFd, BorrowedFd, RawFd};

#[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
use rustix::event::epoll;

#[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamInterest {
    Read,
    Write,
    ReadWrite,
}

#[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
impl StreamInterest {
    fn flags(self) -> epoll::EventFlags {
        match self {
            Self::Read => epoll::EventFlags::IN,
            Self::Write => epoll::EventFlags::OUT,
            Self::ReadWrite => epoll::EventFlags::IN | epoll::EventFlags::OUT,
        }
    }
}

/// The raw registration into the reactor.
#[doc(hidden)]
pub struct Registration {
    /// Raw file descriptor on Unix.
    ///
    /// # Invariant
    ///
    /// This describes a valid file descriptor that has not been `close`d. It will not be
    /// closed while this object is alive.
    raw: RawFd,
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.raw, f)
    }
}

impl Registration {
    /// Add this file descriptor into the reactor.
    ///
    /// # Safety
    ///
    /// The provided file descriptor must be valid and not be closed while this object is alive.
    pub(crate) unsafe fn new(f: BorrowedFd<'_>) -> Self {
        Self { raw: f.as_raw_fd() }
    }

    /// Registers the object into the reactor.
    #[inline]
    pub(crate) fn add(&self, poller: &Poller, token: usize) -> Result<()> {
        // SAFETY: This object's existence validates the invariants of Poller::add
        unsafe { poller.add(self.raw, Event::none(token)) }
    }

    /// Re-registers the object into the reactor.
    #[inline]
    pub(crate) fn modify(&self, poller: &Poller, interest: Event) -> Result<()> {
        // SAFETY: self.raw is a valid file descriptor
        let fd = unsafe { BorrowedFd::borrow_raw(self.raw) };
        poller.modify(fd, interest)
    }

    /// Deregisters the object from the reactor.
    #[inline]
    pub(crate) fn delete(&self, poller: &Poller) -> Result<()> {
        // SAFETY: self.raw is a valid file descriptor
        let fd = unsafe { BorrowedFd::borrow_raw(self.raw) };
        poller.delete(fd)
    }

    #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
    pub(super) fn set_stream_interest(
        &self,
        poller: &Poller,
        registered: &mut Option<StreamInterest>,
        event: Event,
    ) -> Result<()> {
        use StreamInterest::{Read, ReadWrite, Write};

        let requested = match (event.readable, event.writable) {
            (true, true) => Some(ReadWrite),
            (true, false) => Some(Read),
            (false, true) => Some(Write),
            (false, false) => None,
        };
        if *registered == requested {
            return Ok(());
        }

        // SAFETY: the owning Async keeps the registered descriptor open.
        let fd = unsafe { BorrowedFd::borrow_raw(self.raw) };
        let key = epoll::EventData::new_u64(event.key as u64);

        // The restricted Linux ABI permits write-only level interest on ADD.
        if registered.is_some() && matches!(requested, None | Some(Write)) {
            epoll::delete(poller, fd)?;
            *registered = None;
        }
        let Some(requested) = requested else {
            return Ok(());
        };
        if registered.is_none() {
            // Combined level interest is permitted on MOD after a one-direction ADD.
            let initial = if requested == ReadWrite { Read } else { requested };
            epoll::add(poller, fd, key, initial.flags())?;
            *registered = Some(initial);
        }
        if *registered != Some(requested) {
            epoll::modify(poller, fd, key, requested.flags())?;
            *registered = Some(requested);
        }
        Ok(())
    }
}
