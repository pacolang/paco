use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use polling::{Event, Events, Poller};

use crate::scheduler::SchedulerShared;
use crate::scope::{Cancelled, Scope, check_cancelled};
use crate::sync::Notify;

/// A timer's place in the driver's queue: the deadline, then the order of
/// creation, which tells apart timers with the same deadline.
pub(crate) type TimerKey = (Instant, usize);

/// Why a wait for a socket ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    Ready,
    TimedOut,
    Stopped,
    /// The task was cancelled, and is unwinding now.
    Cancelled,
}

enum Timer {
    Wake(Notify),
    Cancel(Weak<Scope>),
}

/// Something that happens once, and wakes every task waiting for it.
#[derive(Default)]
pub struct Signal {
    state: Mutex<SignalState>,
}

#[derive(Default)]
struct SignalState {
    fired: bool,
    waiters: Vec<(usize, Notify)>,
}

impl Signal {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SignalState> {
        self.state.lock().expect("signal lock is never held across a panic")
    }

    pub fn fire(&self) {
        let waiters = {
            let mut state = self.state();
            state.fired = true;
            std::mem::take(&mut state.waiters)
        };
        for (_, notify) in waiters {
            notify.notify();
        }
    }

    pub fn fired(&self) -> bool {
        self.state().fired
    }

    /// Adds a waiter, unless the signal has fired already.
    fn add(&self, key: usize, notify: Notify) -> bool {
        let mut state = self.state();
        if !state.fired {
            state.waiters.push((key, notify));
        }
        !state.fired
    }

    fn remove(&self, key: usize) {
        self.state().waiters.retain(|(waiter, _)| *waiter != key);
    }
}

/// A socket or file the OS poller can watch.
#[cfg(unix)]
pub trait Source: std::os::fd::AsRawFd + std::os::fd::AsFd {}
#[cfg(unix)]
impl<T: std::os::fd::AsRawFd + std::os::fd::AsFd> Source for T {}

/// A socket the OS poller can watch.
#[cfg(windows)]
pub trait Source: std::os::windows::io::AsRawSocket + std::os::windows::io::AsSocket {}
#[cfg(windows)]
impl<T: std::os::windows::io::AsRawSocket + std::os::windows::io::AsSocket> Source for T {}

/// Which readiness event `wait_fd` suspends for.
#[cfg(unix)]
#[derive(Clone, Copy)]
pub enum Interest {
    Readable,
    Writable,
}

pub(crate) struct IoDriver {
    poller: Poller,
    waiters: Mutex<HashMap<usize, Notify>>,
    timers: Mutex<BTreeMap<TimerKey, Timer>>,
    next_key: AtomicUsize,
    shutdown: AtomicBool,
}

impl IoDriver {
    pub(crate) fn start() -> Arc<Self> {
        let driver = Arc::new(Self {
            poller: Poller::new().expect("failed to create OS I/O poller"),
            waiters: Mutex::new(HashMap::new()),
            timers: Mutex::new(BTreeMap::new()),
            next_key: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });
        let background = driver.clone();
        std::thread::spawn(move || poll_loop(background));
        driver
    }

    pub(crate) fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = self.poller.notify();
    }

    /// Suspends the caller until `source` can be read, `deadline` passes or
    /// `stop` fires.
    pub(crate) fn wait_readable(
        &self,
        source: &impl Source,
        deadline: Option<Instant>,
        stop: Option<&Signal>,
        scheduler: &Arc<SchedulerShared>,
    ) -> io::Result<Wake> {
        self.wait_for(source, Event::readable, deadline, stop, scheduler)
    }

    /// As `wait_readable`, for writing.
    pub(crate) fn wait_writable(
        &self,
        source: &impl Source,
        deadline: Option<Instant>,
        stop: Option<&Signal>,
        scheduler: &Arc<SchedulerShared>,
    ) -> io::Result<Wake> {
        self.wait_for(source, Event::writable, deadline, stop, scheduler)
    }

    fn wait_for(
        &self,
        source: &impl Source,
        event_for: fn(usize) -> Event,
        deadline: Option<Instant>,
        stop: Option<&Signal>,
        scheduler: &Arc<SchedulerShared>,
    ) -> io::Result<Wake> {
        let key = self.next_key();
        let notify = Notify::current(scheduler);
        if stop.is_some_and(|stop| !stop.add(key, notify.clone())) {
            return Ok(Wake::Stopped);
        }
        self.waiters().insert(key, notify.clone());
        // SAFETY: `add` requires `source` to be deleted from the poller before
        // it is dropped. It is borrowed for this whole call, and the `delete`
        // below runs before the call returns; if `add` fails, nothing was
        // registered.
        let added = unsafe { self.poller.add(source, event_for(key)) };
        // On Windows `polling` queues a registration made while the poller isn't
        // waiting, for the next wait to submit. A wait that starts between that
        // check and the queueing misses it, and sleeps until something else
        // wakes it, which may be never.
        #[cfg(windows)]
        let _ = self.poller.notify();
        let wake = added.map(|()| {
            let timer = deadline.map(|at| self.add_timer(at, notify.clone()));
            let wake = if let Err(Cancelled) = notify.park() {
                Wake::Cancelled
            } else if !self.waiters().contains_key(&key) {
                // The poll loop takes the waiter out when it reports an event.
                Wake::Ready
            } else if stop.is_some_and(Signal::fired) {
                Wake::Stopped
            } else {
                Wake::TimedOut
            };
            if let Some(timer) = timer {
                self.cancel_timer(&timer);
            }
            let _ = self.poller.delete(source);
            wake
        });
        self.waiters().remove(&key);
        if let Some(stop) = stop {
            stop.remove(key);
        }
        if let Ok(Wake::Cancelled) = wake {
            Cancelled.unwind();
        }
        wake
    }

    /// Suspends the caller until `signal` fires, or until `deadline` passes.
    /// Returns whether it fired.
    pub(crate) fn wait_signal(
        &self,
        signal: &Signal,
        deadline: Option<Instant>,
        scheduler: &Arc<SchedulerShared>,
    ) -> Wake {
        let key = self.next_key();
        let notify = Notify::current(scheduler);
        if !signal.add(key, notify.clone()) {
            return Wake::Ready;
        }
        let timer = deadline.map(|at| self.add_timer(at, notify.clone()));
        let wake = if let Err(Cancelled) = notify.park() {
            Wake::Cancelled
        } else if signal.fired() {
            Wake::Ready
        } else {
            Wake::TimedOut
        };
        if let Some(timer) = timer {
            self.cancel_timer(&timer);
        }
        signal.remove(key);
        if wake == Wake::Cancelled {
            Cancelled.unwind();
        }
        wake
    }

    /// Suspends the caller until `deadline`, without blocking its worker.
    pub(crate) fn sleep_until(&self, deadline: Instant, scheduler: &Arc<SchedulerShared>) {
        if check_cancelled() {
            return;
        }
        let notify = Notify::current(scheduler);
        let key = self.add_timer(deadline, notify.clone());
        if let Err(cancelled) = notify.park() {
            self.cancel_timer(&key);
            cancelled.unwind();
        }
    }

    fn next_key(&self) -> usize {
        self.next_key.fetch_add(1, Ordering::AcqRel)
    }

    fn waiters(&self) -> std::sync::MutexGuard<'_, HashMap<usize, Notify>> {
        self.waiters.lock().expect("I/O waiter lock is never held across a panic")
    }

    fn timers(&self) -> std::sync::MutexGuard<'_, BTreeMap<TimerKey, Timer>> {
        self.timers.lock().expect("timer lock is never held across a panic")
    }

    /// Notifies `notify` once `deadline` has passed, unless the timer is
    /// cancelled first.
    pub(crate) fn add_timer(&self, deadline: Instant, notify: Notify) -> TimerKey {
        self.schedule(deadline, Timer::Wake(notify))
    }

    pub(crate) fn add_cancellation(&self, deadline: Instant, scope: Weak<Scope>) -> TimerKey {
        self.schedule(deadline, Timer::Cancel(scope))
    }

    fn schedule(&self, deadline: Instant, timer: Timer) -> TimerKey {
        let key = (deadline, self.next_key());
        let is_first = {
            let mut timers = self.timers();
            timers.insert(key, timer);
            timers.first_key_value().is_some_and(|(first, _)| *first == key)
        };
        // The poll loop may already be waiting on a later deadline (or
        // none); wake it so it recomputes its timeout against this one.
        if is_first {
            let _ = self.poller.notify();
        }
        key
    }

    /// Removes a timer. Once this returns, the timer has either notified
    /// already or never will.
    pub(crate) fn cancel_timer(&self, key: &TimerKey) {
        self.timers().remove(key);
    }

    /// Wakes and removes every timer whose deadline has passed.
    fn fire_expired_timers(&self) {
        let now = Instant::now();
        let mut timers = self.timers();
        // Cancelling takes locks under which others add timers.
        let mut cancelled = Vec::new();
        while let Some(timer) = timers.first_entry().filter(|timer| timer.key().0 <= now) {
            match timer.remove() {
                Timer::Wake(notify) => notify.notify(),
                Timer::Cancel(scope) => cancelled.extend(scope.upgrade()),
            }
        }
        drop(timers);
        cancelled.iter().for_each(|scope| scope.cancel());
    }

    /// The next timer's deadline, if any, for the poll loop's timeout.
    fn next_deadline(&self) -> Option<Instant> {
        self.timers().first_key_value().map(|((deadline, _), _)| *deadline)
    }
}

/// How long the poller waits at most before it looks at the timers again. macOS
/// rejects a wait of more than about three years, and no event would arrive.
const LONGEST_WAIT: Duration = Duration::from_secs(3600);

fn poll_loop(driver: Arc<IoDriver>) {
    let mut events = Events::new();
    loop {
        if driver.shutdown.load(Ordering::Acquire) {
            return;
        }
        events.clear();
        let wait_result = match driver.next_deadline() {
            Some(deadline) => driver.poller.wait_deadline(&mut events, deadline.min(Instant::now() + LONGEST_WAIT)),
            None => driver.poller.wait(&mut events, None),
        };
        if wait_result.is_err() {
            continue;
        }
        for event in events.iter() {
            let waiter = driver.waiters().remove(&event.key);
            if let Some(notify) = waiter {
                notify.notify();
            }
        }
        driver.fire_expired_timers();
    }
}
