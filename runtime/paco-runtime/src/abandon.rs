use std::cell::RefCell;

pub type Suspend = unsafe fn(*const ());

thread_local! {
    static ABANDONED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Keeps a coroutine on the isolation stack [`abandon`] reads, until the
/// guard drops.
pub struct Isolated(*const ());

impl Drop for Isolated {
    fn drop(&mut self) {
        crate::locals::with(|locals| {
            let index = locals
                .isolated
                .iter()
                .rposition(|&(context, _)| context == self.0)
                .expect("an isolated coroutine's entry stays on its task's stack until its guard drops");
            locals.isolated.remove(index);
        });
    }
}

/// Pushes `context` on the isolation stack of the running task (of this
/// thread outside a task).
///
/// # Safety
/// While the guard lives and its entry is the innermost, the code running
/// must be on the coroutine `context` stands for, and `suspend(context)` must
/// be sound to call from it and suspend it. Taking the guard right before
/// resuming that coroutine and dropping it once the resume returns, or holding
/// it across the coroutine's whole body, meets the first part.
pub unsafe fn isolate(context: *const (), suspend: Suspend) -> Isolated {
    crate::locals::with(|locals| locals.isolated.push((context, suspend)));
    Isolated(context)
}

/// Suspends the running task's (or thread's) innermost isolated coroutine
/// for good, leaving `message` for its resumer ([`take_abandoned`]), which
/// must discard its stack. Returns the message when none is isolated.
#[inline(never)]
pub fn abandon(message: String) -> String {
    let Some((context, suspend)) = crate::locals::with(|locals| locals.isolated.last().copied()) else {
        return message;
    };
    ABANDONED.with(|abandoned| *abandoned.borrow_mut() = Some(message));
    // SAFETY: the innermost entry stands for the coroutine running this code,
    // so `isolate`'s caller promised that `suspend(context)` is sound here and
    // suspends it. An entry lives on the stack of the task (or thread) that
    // runs its coroutine, which the scheduler swaps in for every resume and
    // out when the task suspends, so a task parked inside a generator takes
    // the generator's entry along; every guard removes its own entry; and an
    // entry above the running coroutine's would be for a coroutine whose
    // resume is still open, which leaves the running one blocked in it.
    unsafe { suspend(context) };
    unreachable!("an abandoned coroutine was resumed")
}

#[inline(never)]
pub fn take_abandoned() -> Option<String> {
    ABANDONED.with(|abandoned| abandoned.borrow_mut().take())
}
