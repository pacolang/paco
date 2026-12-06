//! State that belongs to the running task rather than to its worker. The
//! scheduler swaps a task's [`Locals`] in for every resume and back out when
//! the task suspends, so a task parked inside a generator takes them along and
//! finds them again on whichever worker resumes it. A thread that runs no task
//! (the main thread, a blocking-pool thread) uses its own.

use std::cell::RefCell;

use crate::abandon::Suspend;

pub(crate) struct Locals {
    /// The coroutines [`crate::abandon`] can leave, innermost last.
    pub(crate) isolated: Vec<(*const (), Suspend)>,
    /// Set by paco-runtime-ffi to the innermost generator it is resuming.
    pub(crate) generator: *const (),
}

impl Locals {
    pub(crate) const fn new() -> Self {
        Self { isolated: Vec::new(), generator: std::ptr::null() }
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

/// Makes `generator` the running task's (or thread's) innermost generator and
/// returns the one it replaces.
pub fn replace_current_generator(generator: *const ()) -> *const () {
    with(|locals| std::mem::replace(&mut locals.generator, generator))
}

pub fn current_generator() -> *const () {
    with(|locals| locals.generator)
}
