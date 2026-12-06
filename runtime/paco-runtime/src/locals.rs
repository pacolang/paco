//! State that belongs to the running task rather than to its worker. The
//! scheduler swaps a task's [`Locals`] in for every resume and back out when
//! the task suspends, so a task parked inside a generator or mid-gradient takes
//! them along and finds them again on whichever worker resumes it. A
//! blocking-pool job gets its own too; the main thread uses the thread's.

use std::cell::RefCell;

use crate::abandon::Suspend;

/// Frees a value [`start_recording`] was given.
pub type Release = unsafe fn(*mut ());

pub(crate) struct Locals {
    /// The coroutines [`crate::abandon`] can leave, innermost last.
    pub(crate) isolated: Vec<(*const (), Suspend)>,
    /// Set by paco-runtime-ffi to the innermost generator it is resuming.
    pub(crate) generator: *const (),
    /// The autodiff tapes recording, innermost last.
    recording: Vec<(*mut (), Release)>,
}

impl Locals {
    pub(crate) const fn new() -> Self {
        Self { isolated: Vec::new(), generator: std::ptr::null(), recording: Vec::new() }
    }
}

impl Drop for Locals {
    /// Only a task or job a panic abandoned mid-gradient still records here.
    fn drop(&mut self) {
        for (tape, release) in self.recording.drain(..).rev() {
            // SAFETY: `start_recording`'s caller promised that `release(tape)`
            // is sound once for an entry still here when its locals end.
            unsafe { release(tape) };
        }
    }
}

thread_local! {
    static LOCALS: RefCell<Locals> = const { RefCell::new(Locals::new()) };
}

/// Runs `f` on the running task's locals (the thread's outside a task). Out
/// of line, so a caller that suspends never reuses another worker's address.
#[inline(never)]
pub(crate) fn with<R>(f: impl FnOnce(&mut Locals) -> R) -> R {
    LOCALS.with(|locals| f(&mut locals.borrow_mut()))
}

/// Runs `resume` with `locals` in place of this thread's.
pub(crate) fn run_with<R>(locals: &mut Locals, resume: impl FnOnce() -> R) -> R {
    with(|current| std::mem::swap(current, locals));
    let result = resume();
    with(|current| std::mem::swap(current, locals));
    result
}

/// Makes `generator` the running task's (or thread's) innermost generator and
/// returns the one it replaces.
pub fn replace_current_generator(generator: *const ()) -> *const () {
    with(|locals| std::mem::replace(&mut locals.generator, generator))
}

pub fn current_generator() -> *const () {
    with(|locals| locals.generator)
}

/// Makes `tape` the running task's (or thread's) innermost recording tape.
///
/// # Safety
/// `release(tape)` must be sound to call once if the entry is still there
/// when the task's locals end, so whoever frees `tape` or hands it to another
/// owner must [`stop_recording`] it first, on the same task.
pub unsafe fn start_recording(tape: *mut (), release: Release) {
    with(|locals| locals.recording.push((tape, release)));
}

pub fn stop_recording(tape: *mut ()) {
    with(|locals| {
        if let Some(index) = locals.recording.iter().rposition(|&(recording, _)| recording == tape) {
            locals.recording.remove(index);
        }
    });
}

pub fn innermost_recording() -> Option<*mut ()> {
    with(|locals| locals.recording.last().map(|&(tape, _)| tape))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RELEASED: AtomicUsize = AtomicUsize::new(0);

    /// # Safety
    /// Any pointer will do: it is only counted.
    unsafe fn count(_: *mut ()) {
        RELEASED.fetch_add(1, Ordering::SeqCst);
    }

    fn record_and_abandon() {
        // SAFETY: `count` is sound to call with any pointer, any number of times.
        unsafe { super::start_recording(std::ptr::null_mut(), count) };
        crate::abandon("mid-gradient".to_string());
        unreachable!("a task or blocking job is always isolated");
    }

    #[test]
    fn an_abandoned_task_or_blocking_job_releases_the_tapes_it_still_records() {
        let runtime = crate::Runtime::new(1);
        let task = crate::spawn(&runtime, record_and_abandon);
        let job = runtime.spawn_blocking(record_and_abandon);
        assert_eq!(task.join().expect_err("the task is abandoned").message, "mid-gradient");
        assert_eq!(job.join().expect_err("the job is abandoned").message, "mid-gradient");
        assert_eq!(RELEASED.load(Ordering::SeqCst), 2);
        assert_eq!(super::innermost_recording(), None, "the test thread records nothing");
    }
}
