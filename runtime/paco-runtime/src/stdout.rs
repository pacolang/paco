//! The program's buffered stdout. It is written out whenever the runtime is
//! about to wait (see [`flush_before_wait`]), so output never sits in the
//! buffer while the program waits, and a busy loop still prints in batches.

use std::io::{BufWriter, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

static STDOUT: LazyLock<Mutex<BufWriter<Stdout>>> = LazyLock::new(|| Mutex::new(BufWriter::new(std::io::stdout())));

/// Set by every write and cleared, under the lock, by every flush, so a wait
/// with nothing printed costs one atomic load instead of a global lock.
static PENDING: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, BufWriter<Stdout>> {
    STDOUT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Buffers `bytes` and a newline as one line of output.
pub fn write_line(bytes: &[u8]) {
    let mut out = lock();
    let _ = out.write_all(bytes);
    let _ = out.write_all(b"\n");
    PENDING.store(true, Ordering::Relaxed);
}

/// Writes out everything buffered so far. A concurrent flush holds the lock
/// until its write is done, so this returns only once the output is out.
pub fn flush_stdout() {
    let mut out = lock();
    PENDING.store(false, Ordering::Relaxed);
    let _ = out.flush();
}

/// Called before a task or a thread suspends and when a worker runs out of tasks.
pub(crate) fn flush_before_wait() {
    if PENDING.load(Ordering::Relaxed) {
        flush_stdout();
    }
}
