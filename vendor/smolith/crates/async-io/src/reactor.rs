use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::marker::PhantomData;
use std::panic;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{ready, Context, Poll, Waker};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use concurrent_queue::ConcurrentQueue;
use polling::{Event, Events, Poller};
use slab::Slab;

// Choose the proper implementation of `Registration` based on the target platform.
cfg_if::cfg_if! {
    if #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
    ))] {
        mod kqueue;
        pub use kqueue::Registration;
    } else if #[cfg(unix)] {
        mod unix;
        pub use unix::Registration;
    } else {
        compile_error!("unsupported platform");
    }
}

#[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
use unix::StreamInterest;

#[derive(Clone, Copy)]
enum Readiness {
    Oneshot,
    #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
    LevelStreams,
}

#[cfg(not(target_os = "espidf"))]
const TIMER_QUEUE_SIZE: usize = 1000;

/// ESP-IDF - being an embedded OS - does not need so many timers
/// and this saves ~ 20K RAM which is a lot for an MCU with RAM < 400K
#[cfg(target_os = "espidf")]
const TIMER_QUEUE_SIZE: usize = 100;

const READ: usize = 0;
const WRITE: usize = 1;

static REACTOR: OnceLock<Reactor> = OnceLock::new();

/// The reactor.
///
/// There is only one global instance of this type, accessible by [`Reactor::get()`].
pub(crate) struct Reactor {
    /// Portable bindings to epoll/kqueue/event ports.
    ///
    /// This is where I/O is polled, producing I/O events.
    pub(crate) poller: Poller,
    readiness: Readiness,
    driving_thread: Option<ThreadId>,

    /// Ticker bumped before polling.
    ///
    /// This is useful for checking what is the current "round" of `ReactorLock::react()` when
    /// synchronizing things in `Source::readable()` and `Source::writable()`. Both of those
    /// methods must make sure they don't receive stale I/O events - they only accept events from a
    /// fresh "round" of `ReactorLock::react()`.
    ticker: AtomicUsize,

    /// Registered sources.
    sources: Mutex<Slab<Arc<Source>>>,

    /// Temporary storage for I/O events when polling the reactor.
    ///
    /// Holding a lock on this event list implies the exclusive right to poll I/O.
    events: Mutex<Events>,

    /// The registered timers, kept in the order in which they fire.
    ///
    /// The `usize` in the key is a timer ID used to distinguish timers that fire at the same time.
    /// The `Waker` represents the task awaiting the timer.
    timers: Mutex<Timers>,

    /// A queue of timer operations (insert and remove).
    ///
    /// When inserting or removing a timer, we don't process it immediately - we just push it into
    /// this queue. Timers actually get processed when the queue fills up or the reactor is polled.
    timer_ops: ConcurrentQueue<TimerOp>,
}

impl Reactor {
    /// Returns a reference to the reactor.
    pub(crate) fn get() -> &'static Reactor {
        REACTOR.get_or_init(|| {
            crate::driver::init();
            Self::new(
                Poller::new().expect("cannot initialize I/O event notification"),
                Readiness::Oneshot,
                None,
            )
        })
    }

    pub(crate) fn initialize_without_timerfd() -> io::Result<()> {
        Self::initialize(Readiness::Oneshot, None, Poller::new_without_timerfd)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn initialize_stream_reactor(
        driving_thread: Option<ThreadId>,
        create_poller: impl FnOnce() -> io::Result<Poller>,
    ) -> io::Result<()> {
        #[cfg(not(polling_test_poll_backend))]
        {
            Self::initialize(Readiness::LevelStreams, driving_thread, create_poller)
        }
        #[cfg(polling_test_poll_backend)]
        {
            let _ = driving_thread;
            drop(create_poller);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    fn initialize(
        readiness: Readiness,
        driving_thread: Option<ThreadId>,
        create_poller: impl FnOnce() -> io::Result<Poller>,
    ) -> io::Result<()> {
        if REACTOR.get().is_some() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let poller = create_poller()?;
        REACTOR
            .set(Self::new(poller, readiness, driving_thread))
            .map_err(|_| io::ErrorKind::AlreadyExists)?;
        if driving_thread.is_none() {
            crate::driver::init();
        }
        Ok(())
    }

    fn new(poller: Poller, readiness: Readiness, driving_thread: Option<ThreadId>) -> Self {
        Self {
            poller,
            readiness,
            driving_thread,
            ticker: AtomicUsize::new(0),
            sources: Mutex::new(Slab::new()),
            events: Mutex::new(Events::new()),
            timers: Mutex::new(Timers::new()),
            timer_ops: ConcurrentQueue::bounded(TIMER_QUEUE_SIZE),
        }
    }

    pub(crate) fn has_background_driver(&self) -> bool {
        self.driving_thread.is_none()
    }

    pub(crate) fn background_driver_selected() -> bool {
        REACTOR.get().is_some_and(Self::has_background_driver)
    }

    #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
    pub(crate) fn streams_selected() -> bool {
        REACTOR.get().is_some_and(|reactor| matches!(reactor.readiness, Readiness::LevelStreams))
    }

    pub(crate) fn assert_driver_thread() {
        if let Some(owner) = REACTOR.get().and_then(|reactor| reactor.driving_thread) {
            assert_eq!(thread::current().id(), owner, "block_on must run on the reactor owner");
        }
    }

    /// Returns the current ticker.
    pub(crate) fn ticker(&self) -> usize {
        self.ticker.load(Ordering::SeqCst)
    }

    /// Registers an I/O source in the reactor.
    pub(crate) fn insert_io(&self, raw: Registration) -> io::Result<Arc<Source>> {
        // Create an I/O source for this file descriptor.
        let source = {
            let mut sources = self.sources.lock().unwrap();
            let key = sources.vacant_entry().key();
            let source = Arc::new(Source {
                registration: raw,
                key,
                state: Default::default(),
            });
            sources.insert(source.clone());
            source
        };

        if matches!(self.readiness, Readiness::Oneshot) {
            if let Err(err) = source.registration.add(&self.poller, source.key) {
                let mut sources = self.sources.lock().unwrap();
                sources.remove(source.key);
                return Err(err);
            }
        }

        Ok(source)
    }

    /// Deregisters an I/O source from the reactor.
    pub(crate) fn remove_io(&self, source: &Source) -> io::Result<()> {
        let mut sources = self.sources.lock().unwrap();
        sources.remove(source.key);
        match self.readiness {
            Readiness::Oneshot => source.registration.delete(&self.poller),
            #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
            Readiness::LevelStreams => source.registration.set_stream_interest(
                &self.poller,
                &mut source.state.lock().unwrap().stream_interest,
                Event::none(source.key),
            ),
        }
    }

    /// Registers a timer in the reactor.
    ///
    /// Returns the inserted timer's ID.
    pub(crate) fn insert_timer(&self, when: Instant, waker: &Waker) -> usize {
        // Generate a new timer ID.
        static ID_GENERATOR: AtomicUsize = AtomicUsize::new(1);
        let id = ID_GENERATOR.fetch_add(1, Ordering::Relaxed);

        // Push an insert operation.
        while self
            .timer_ops
            .push(TimerOp::Insert(when, id, waker.clone()))
            .is_err()
        {
            // If the queue is full, drain it and try again.
            let mut timers = self.timers.lock().unwrap();
            self.process_timer_ops(&mut timers);
        }

        // Notify that a timer has been inserted.
        self.notify();

        id
    }

    /// Deregisters a timer from the reactor.
    pub(crate) fn remove_timer(&self, when: Instant, id: usize) {
        // Push a remove operation.
        while self.timer_ops.push(TimerOp::Remove(when, id)).is_err() {
            // If the queue is full, drain it and try again.
            let mut timers = self.timers.lock().unwrap();
            self.process_timer_ops(&mut timers);
        }
    }

    /// Notifies the thread blocked on the reactor.
    pub(crate) fn notify(&self) {
        self.poller.notify().expect("failed to notify reactor");
    }

    /// Locks the reactor, potentially blocking if the lock is held by another thread.
    pub(crate) fn lock(&self) -> ReactorLock<'_> {
        let reactor = self;
        let events = self.events.lock().unwrap();
        ReactorLock { reactor, events }
    }

    /// Attempts to lock the reactor.
    pub(crate) fn try_lock(&self) -> Option<ReactorLock<'_>> {
        self.events.try_lock().ok().map(|events| {
            let reactor = self;
            ReactorLock { reactor, events }
        })
    }

    /// Processes ready timers and extends the list of wakers to wake.
    ///
    /// Returns the duration until the next timer before this method was called.
    fn process_timers(&self, wakers: &mut Vec<Waker>) -> Option<Duration> {
        #[cfg(feature = "tracing")]
        let span = tracing::trace_span!("process_timers");
        #[cfg(feature = "tracing")]
        let _enter = span.enter();

        let mut timers = self.timers.lock().unwrap();
        self.process_timer_ops(&mut timers);

        let now = Instant::now();

        // Split timers into ready and pending timers.
        //
        // Careful to split just *after* `now`, so that a timer set for exactly `now` is considered
        // ready.
        let ready = timers.split_off(&(now + Duration::from_nanos(1), 0));

        // Calculate the duration until the next event.
        let dur = if ready.is_empty() {
            // Duration until the next timer.
            timers
                .next_deadline()
                .map(|when| when.saturating_duration_since(now))
        } else {
            // Timers are about to fire right now.
            Some(Duration::from_secs(0))
        };

        // Drop the lock before waking.
        drop(timers);

        // Add wakers to the list.
        #[cfg(feature = "tracing")]
        tracing::trace!("{} ready wakers", ready.len());

        for (_, waker) in ready {
            wakers.push(waker);
        }

        dur
    }

    /// Processes queued timer operations.
    fn process_timer_ops(&self, timers: &mut MutexGuard<'_, Timers>) {
        // Process only as much as fits into the queue, or else this loop could in theory run
        // forever.
        self.timer_ops
            .try_iter()
            .take(self.timer_ops.capacity().unwrap())
            .for_each(|op| match op {
                TimerOp::Insert(when, id, waker) => {
                    timers.insert((when, id), waker);
                }
                TimerOp::Remove(when, id) => {
                    timers.remove(&(when, id));
                }
            });
    }
}

/// A lock on the reactor.
pub(crate) struct ReactorLock<'a> {
    reactor: &'a Reactor,
    events: MutexGuard<'a, Events>,
}

impl ReactorLock<'_> {
    /// Processes new events, blocking until the first event or the timeout.
    pub(crate) fn react(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        #[cfg(feature = "tracing")]
        let span = tracing::trace_span!("react");
        #[cfg(feature = "tracing")]
        let _enter = span.enter();

        let mut wakers = Vec::new();

        // Process ready timers.
        let next_timer = self.reactor.process_timers(&mut wakers);

        // compute the timeout for blocking on I/O events.
        let timeout = match (next_timer, timeout) {
            (None, None) => None,
            (Some(t), None) | (None, Some(t)) => Some(t),
            (Some(a), Some(b)) => Some(a.min(b)),
        };

        // Bump the ticker before polling I/O.
        let tick = self
            .reactor
            .ticker
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);

        self.events.clear();

        // Block on I/O events.
        let res = match self.reactor.poller.wait(&mut self.events, timeout) {
            // No I/O events occurred.
            Ok(0) => {
                if timeout != Some(Duration::from_secs(0)) {
                    // The non-zero timeout was hit so fire ready timers.
                    self.reactor.process_timers(&mut wakers);
                }
                Ok(())
            }

            // At least one I/O event occurred.
            Ok(_) => {
                // Iterate over sources in the event list.
                let sources = self.reactor.sources.lock().unwrap();
                let mut registration_error = None;

                for ev in self.events.iter() {
                    // Check if there is a source in the table with this key.
                    if let Some(source) = sources.get(ev.key) {
                        let mut state = source.state.lock().unwrap();

                        // Collect wakers if any event was emitted.
                        for &(dir, emitted) in &[(WRITE, ev.writable), (READ, ev.readable)] {
                            if emitted {
                                state.directions[dir].tick = tick;
                                state.directions[dir].drain_into(&mut wakers);
                            }
                        }

                        // Re-register if there are still writers or readers. This can happen if
                        // e.g. we were previously interested in both readability and writability,
                        // but only one of them was emitted.
                        let event = state.event(source.key);
                        if event.readable
                            || event.writable
                            || !matches!(self.reactor.readiness, Readiness::Oneshot)
                        {
                            if let Err(error) = source.update_interest(self.reactor, &mut state, event) {
                                registration_error.get_or_insert(error);
                                for direction in &mut state.directions {
                                    direction.drain_into(&mut wakers);
                                }
                            }
                        }
                    }
                }

                registration_error.map_or(Ok(()), Err)
            }

            // The syscall was interrupted.
            Err(err) if err.kind() == io::ErrorKind::Interrupted => Ok(()),

            // An actual error occureed.
            Err(err) => Err(err),
        };

        // Wake up ready tasks.
        #[cfg(feature = "tracing")]
        tracing::trace!("{} ready wakers", wakers.len());
        for waker in wakers {
            // Don't let a panicking waker blow everything up.
            panic::catch_unwind(|| waker.wake()).ok();
        }

        res
    }
}

/// The registered timers, keyed by the instant at which they fire.
///
/// Timers are looked up by key, but they must also be visited in the order in which they fire.
/// `entries` holds the wakers, while `order` holds the same keys sorted by deadline, so that
/// "the next timer" is `order.first()` and "every timer up to now" is a prefix of `order`. Both
/// are updated together and always describe the same key set.
struct Timers {
    /// Wakers keyed by `(deadline, timer ID)`, ordered by that key.
    entries: BTreeMap<(Instant, usize), Waker>,
}

impl Timers {
    /// Creates an empty timer set.
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Inserts a timer, replacing the waker if the key is already registered.
    fn insert(&mut self, key: (Instant, usize), waker: Waker) {
        self.entries.insert(key, waker);
    }

    /// Removes the timer with the given key, if it is registered.
    fn remove(&mut self, key: &(Instant, usize)) {
        self.entries.remove(key);
    }

    /// Returns the deadline of the earliest registered timer.
    fn next_deadline(&self) -> Option<Instant> {
        self.entries.keys().next().map(|(when, _)| *when)
    }

    /// Removes every timer whose key sorts before `cutoff` and returns them in deadline order.
    fn split_off(&mut self, cutoff: &(Instant, usize)) -> Vec<((Instant, usize), Waker)> {
        let pending = self.entries.split_off(cutoff);
        let ready = core::mem::replace(&mut self.entries, pending);
        ready.into_iter().collect()
    }
}

/// A single timer operation.
enum TimerOp {
    Insert(Instant, usize, Waker),
    Remove(Instant, usize),
}

/// A registered source of I/O events.
#[derive(Debug)]
pub(crate) struct Source {
    /// This source's registration into the reactor.
    registration: Registration,

    /// The key of this source obtained during registration.
    key: usize,

    /// Inner state with registered wakers.
    state: Mutex<SourceState>,
}

#[derive(Debug, Default)]
struct SourceState {
    directions: [Direction; 2],
    #[cfg(target_os = "linux")]
    connect_in_progress: bool,
    #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
    stream_interest: Option<StreamInterest>,
}

impl SourceState {
    fn event(&self, key: usize) -> Event {
        let writable = !self.directions[WRITE].is_empty();
        let readable = !self.directions[READ].is_empty();
        #[cfg(target_os = "linux")]
        let readable = readable || (writable && self.connect_in_progress);
        Event::new(key, readable, writable)
    }
}

/// A read or write direction.
#[derive(Debug, Default)]
struct Direction {
    /// Last reactor tick that delivered an event.
    tick: usize,

    /// Ticks remembered by `Async::poll_readable()` or `Async::poll_writable()`.
    ticks: Option<(usize, usize)>,

    /// Waker stored by `Async::poll_readable()` or `Async::poll_writable()`.
    waker: Option<Waker>,

    /// Wakers of tasks waiting for the next event.
    ///
    /// Registered by `Async::readable()` and `Async::writable()`.
    wakers: Slab<Option<Waker>>,
}

impl Direction {
    /// Returns `true` if there are no wakers interested in this direction.
    fn is_empty(&self) -> bool {
        self.waker.is_none() && self.wakers.iter().all(|(_, opt)| opt.is_none())
    }

    /// Moves all wakers into a `Vec`.
    fn drain_into(&mut self, dst: &mut Vec<Waker>) {
        if let Some(w) = self.waker.take() {
            dst.push(w);
        }
        for (_, opt) in self.wakers.iter_mut() {
            if let Some(w) = opt.take() {
                dst.push(w);
            }
        }
    }
}

impl Source {
    #[cfg(target_os = "linux")]
    pub(crate) async fn wait_for_connect(
        stream: crate::Async<std::net::TcpStream>,
    ) -> io::Result<crate::Async<std::net::TcpStream>> {
        stream.source.state.lock().unwrap().connect_in_progress = true;
        stream.writable().await?;
        stream.source.state.lock().unwrap().connect_in_progress = false;
        Ok(stream)
    }

    fn update_interest(
        &self,
        reactor: &Reactor,
        state: &mut SourceState,
        event: Event,
    ) -> io::Result<()> {
        #[cfg(not(all(target_os = "linux", not(polling_test_poll_backend))))]
        let _ = state;
        match reactor.readiness {
            Readiness::Oneshot => self.registration.modify(&reactor.poller, event),
            #[cfg(all(target_os = "linux", not(polling_test_poll_backend)))]
            Readiness::LevelStreams => self.registration.set_stream_interest(
                &reactor.poller,
                &mut state.stream_interest,
                event,
            ),
        }
    }

    /// Polls the I/O source for readability.
    pub(crate) fn poll_readable(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(READ, cx)
    }

    /// Polls the I/O source for writability.
    pub(crate) fn poll_writable(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(WRITE, cx)
    }

    /// Registers a waker from `poll_readable()` or `poll_writable()`.
    ///
    /// If a different waker is already registered, it gets replaced and woken.
    fn poll_ready(&self, dir: usize, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let incoming = cx.waker().clone();
        let mut displaced = None;
        let mut registration_failed = None;
        let result = {
            let mut state = self.state.lock().unwrap();

            // Check if the reactor has delivered an event.
            if let Some((a, b)) = state.directions[dir].ticks {
                if state.directions[dir].tick != a && state.directions[dir].tick != b {
                    state.directions[dir].ticks = None;
                    return Poll::Ready(Ok(()));
                }
            }

            let was_empty = state.directions[dir].is_empty();

            // Register the current task's waker.
            if let Some(w) = state.directions[dir].waker.take() {
                if w.will_wake(&incoming) {
                    state.directions[dir].waker = Some(w);
                    return Poll::Pending;
                }
                displaced = Some(w);
            }
            state.directions[dir].waker = Some(incoming);
            state.directions[dir].ticks = Some((state.directions[dir].tick, state.directions[dir].tick));

            // Update interest in this I/O handle.
            if was_empty {
                let event = state.event(self.key);
                if let Err(err) = self.update_interest(Reactor::get(), &mut state, event) {
                    registration_failed = state.directions[dir].waker.take();
                    Poll::Ready(Err(err))
                } else {
                    Poll::Pending
                }
            } else {
                Poll::Pending
            }
        };

        if let Some(w) = displaced {
            panic::catch_unwind(|| w.wake()).ok();
        }
        drop(registration_failed);
        result
    }

    /// Waits until the I/O source is readable.
    pub(crate) fn readable<T>(handle: &crate::Async<T>) -> Readable<'_, T> {
        Readable(Self::ready(handle, READ))
    }

    /// Waits until the I/O source is readable.
    pub(crate) fn readable_owned<T>(handle: Arc<crate::Async<T>>) -> ReadableOwned<T> {
        ReadableOwned(Self::ready(handle, READ))
    }

    /// Waits until the I/O source is writable.
    pub(crate) fn writable<T>(handle: &crate::Async<T>) -> Writable<'_, T> {
        Writable(Self::ready(handle, WRITE))
    }

    /// Waits until the I/O source is writable.
    pub(crate) fn writable_owned<T>(handle: Arc<crate::Async<T>>) -> WritableOwned<T> {
        WritableOwned(Self::ready(handle, WRITE))
    }

    /// Waits until the I/O source is readable or writable.
    fn ready<H: Borrow<crate::Async<T>> + Clone, T>(handle: H, dir: usize) -> Ready<H, T> {
        Ready {
            handle,
            dir,
            ticks: None,
            index: None,
            _capture: PhantomData,
        }
    }
}

/// Future for [`Async::readable`](crate::Async::readable).
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct Readable<'a, T>(Ready<&'a crate::Async<T>, T>);

impl<T> Future for Readable<'_, T> {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        ready!(Pin::new(&mut self.0).poll(cx))?;
        #[cfg(feature = "tracing")]
        tracing::trace!(fd = ?self.0.handle.source.registration, "readable");
        Poll::Ready(Ok(()))
    }
}

impl<T> fmt::Debug for Readable<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Readable").finish()
    }
}

/// Future for [`Async::readable_owned`](crate::Async::readable_owned).
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct ReadableOwned<T>(Ready<Arc<crate::Async<T>>, T>);

impl<T> Future for ReadableOwned<T> {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        ready!(Pin::new(&mut self.0).poll(cx))?;
        #[cfg(feature = "tracing")]
        tracing::trace!(fd = ?self.0.handle.source.registration, "readable_owned");
        Poll::Ready(Ok(()))
    }
}

impl<T> fmt::Debug for ReadableOwned<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadableOwned").finish()
    }
}

/// Future for [`Async::writable`](crate::Async::writable).
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct Writable<'a, T>(Ready<&'a crate::Async<T>, T>);

impl<T> Future for Writable<'_, T> {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        ready!(Pin::new(&mut self.0).poll(cx))?;
        #[cfg(feature = "tracing")]
        tracing::trace!(fd = ?self.0.handle.source.registration, "writable");
        Poll::Ready(Ok(()))
    }
}

impl<T> fmt::Debug for Writable<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Writable").finish()
    }
}

/// Future for [`Async::writable_owned`](crate::Async::writable_owned).
#[must_use = "futures do nothing unless you `.await` or poll them"]
pub struct WritableOwned<T>(Ready<Arc<crate::Async<T>>, T>);

impl<T> Future for WritableOwned<T> {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        ready!(Pin::new(&mut self.0).poll(cx))?;
        #[cfg(feature = "tracing")]
        tracing::trace!(fd = ?self.0.handle.source.registration, "writable_owned");
        Poll::Ready(Ok(()))
    }
}

impl<T> fmt::Debug for WritableOwned<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WritableOwned").finish()
    }
}

struct Ready<H: Borrow<crate::Async<T>>, T> {
    handle: H,
    dir: usize,
    ticks: Option<(usize, usize)>,
    index: Option<usize>,
    _capture: PhantomData<fn() -> T>,
}

impl<H: Borrow<crate::Async<T>>, T> Unpin for Ready<H, T> {}

impl<H: Borrow<crate::Async<T>> + Clone, T> Future for Ready<H, T> {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Self {
            ref handle,
            dir,
            ticks,
            index,
            ..
        } = &mut *self;

        let incoming = cx.waker().clone();
        let (retired, result) = {
            let mut state = handle.borrow().source.state.lock().unwrap();

            // Check if the reactor has delivered an event.
            if let Some((a, b)) = *ticks {
                if state.directions[*dir].tick != a && state.directions[*dir].tick != b {
                    return Poll::Ready(Ok(()));
                }
            }

            let was_empty = state.directions[*dir].is_empty();

            // Register the current task's waker.
            let i = match *index {
                Some(i) => i,
                None => {
                    let i = state.directions[*dir].wakers.insert(None);
                    *index = Some(i);
                    *ticks = Some((state.directions[*dir].tick, state.directions[*dir].tick));
                    i
                }
            };
            let retired = state.directions[*dir].wakers[i].replace(incoming);

            // Update interest in this I/O handle.
            let result = if was_empty {
                let source = &handle.borrow().source;
                let event = state.event(source.key);
                if let Err(err) = source.update_interest(Reactor::get(), &mut state, event) {
                    Poll::Ready(Err(err))
                } else {
                    Poll::Pending
                }
            } else {
                Poll::Pending
            };
            (retired, result)
        };
        drop(retired);
        result
    }
}

impl<H: Borrow<crate::Async<T>>, T> Drop for Ready<H, T> {
    fn drop(&mut self) {
        // Remove our waker when dropped.
        let retired = if let Some(key) = self.index {
            let mut state = self.handle.borrow().source.state.lock().unwrap();
            let wakers = &mut state.directions[self.dir].wakers;
            if wakers.contains(key) {
                Some(wakers.remove(key))
            } else {
                None
            }
        } else {
            None
        };
        drop(retired);
    }
}
