use std::cell::RefCell;

pub type Suspend = unsafe fn(*const ());

thread_local! {
    static CONTEXTS: RefCell<Vec<(*const (), Suspend)>> = const { RefCell::new(Vec::new()) };
    static ABANDONED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Makes the coroutine about to be resumed on this thread the one
/// [`abandon`] leaves, until the guard drops.
pub struct Isolated(());

impl Drop for Isolated {
    fn drop(&mut self) {
        CONTEXTS.with(|contexts| contexts.borrow_mut().pop());
    }
}

/// # Safety
/// Until the guard drops, `suspend(context)` must be sound to call from the
/// coroutine resumed next on this thread, and must suspend it.
pub unsafe fn isolate(context: *const (), suspend: Suspend) -> Isolated {
    CONTEXTS.with(|contexts| contexts.borrow_mut().push((context, suspend)));
    Isolated(())
}

/// Suspends the innermost isolated coroutine for good, leaving `message` for
/// its resumer ([`take_abandoned`]), which must discard its stack. Returns the
/// message when no coroutine is isolated on this thread.
#[inline(never)]
pub fn abandon(message: String) -> String {
    let Some((context, suspend)) = CONTEXTS.with(|contexts| contexts.borrow().last().copied()) else {
        return message;
    };
    ABANDONED.with(|abandoned| *abandoned.borrow_mut() = Some(message));
    // SAFETY: `isolate`'s caller promised that, while its guard lives,
    // `suspend(context)` is sound to call from the coroutine it resumes next
    // and suspends it. The top entry is the coroutine running this code only
    // if no task suspends, on any worker, inside an isolated resume that is
    // still open: `Isolated::drop` pops the top entry, not its own, so a task
    // that suspends inside a generator leaves the stack out of step. Paco
    // doesn't prevent that suspension yet (#140).
    unsafe { suspend(context) };
    unreachable!("an abandoned coroutine was resumed")
}

#[inline(never)]
pub fn take_abandoned() -> Option<String> {
    ABANDONED.with(|abandoned| abandoned.borrow_mut().take())
}
