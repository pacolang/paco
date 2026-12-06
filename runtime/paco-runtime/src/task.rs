use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use corosensei::{Coroutine, CoroutineResult, Yielder};

use crate::locals::Locals;
use crate::scheduler::SchedulerShared;

// Thread-local accessors stay out of line: a task can resume on another
// worker, and an inlined access could reuse the previous thread's slot.
#[inline(never)]
pub(crate) fn suspend_current() {
    let ptr = CURRENT_YIELDER.with(Cell::get);
    assert!(!ptr.is_null(), "suspend called outside a running task");
    // SAFETY: a non-null `CURRENT_YIELDER` is the `Yielder` of the task this
    // thread is resuming right now: the task's body stores it on its first
    // run, and `resume` restores it before every later run and clears it
    // after each. The `Yielder` lives in the coroutine's initial frame until
    // the coroutine returns.
    let yielder = unsafe { &*(ptr as *const Yielder<(), ()>) };
    yielder.suspend(());
}

#[inline(never)]
pub(crate) fn current_waker() -> Option<Waker> {
    CURRENT_WAKER.with(|cell| cell.borrow().clone())
}

pub fn yield_now() {
    if let Some(waker) = current_waker() {
        waker.wake();
    }
    suspend_current();
}

thread_local! {
    static CURRENT_YIELDER: Cell<*const ()> = const { Cell::new(std::ptr::null()) };
    static CURRENT_WAKER: std::cell::RefCell<Option<Waker>> = const { std::cell::RefCell::new(None) };
}

pub(crate) type TaskCoroutine = Coroutine<(), (), (), corosensei::stack::DefaultStack>;

pub(crate) type OnAbandon = Box<dyn FnOnce(String) + Send>;

pub(crate) struct TaskEntry {
    /// The coroutine and, while it is parked, the task's locals.
    coroutine: std::sync::Mutex<Option<(TaskCoroutine, Locals)>>,
    yielder: Arc<AtomicUsize>,
    on_abandon: std::sync::Mutex<Option<OnAbandon>>,
}

/// # Safety
/// `slot` points at the live `AtomicUsize` holding the `Yielder<(), ()>`
/// address of the coroutine running on this thread, and the caller runs on
/// that coroutine.
unsafe fn suspend_through_slot(slot: *const ()) {
    // SAFETY: the caller guarantees `slot` points at a live `AtomicUsize`.
    let yielder = unsafe { &*slot.cast::<AtomicUsize>() }.load(Ordering::Acquire) as *const Yielder<(), ()>;
    // SAFETY: the coroutine stores its `Yielder`'s address in the slot before
    // running any code that can get here, and the `Yielder` lives in its
    // initial frame until it returns; the caller runs on that coroutine.
    unsafe { &*yielder }.suspend(());
}

// SAFETY: the coroutine is the only field that isn't `Send`. Its stack holds
// what the task owns. `Rc`, `Cell` and `RefCell` share `Arc`'s and `Mutex`'s
// representation (an atomic count, a lock around every access), so they may
// cross threads; a borrow may not, and paco-borrow rejects only a captured
// local of reference type, not every borrow a spawn passes (#142). The
// scheduler's thread-locals are reset around every resumption, and the
// task's `Locals` swapped in and out with it, all read through
// `#[inline(never)]` accessors, so no thread-local address is cached on the
// stack when the task resumes on another worker. The `Locals` hold only
// addresses of heap slots, which any thread may read. The autodiff recording
// stack is still per thread (#141).
unsafe impl Send for TaskEntry {}
// SAFETY: a shared `TaskEntry` reaches its coroutine only through the
// `coroutine` mutex, so at most one worker resumes it at a time.
unsafe impl Sync for TaskEntry {}

pub(crate) type TaskRef = Arc<TaskEntry>;

#[derive(Clone)]
pub(crate) struct Waker {
    task: TaskRef,
    scheduler: Arc<SchedulerShared>,
    fired: Arc<AtomicBool>,
}

impl Waker {
    pub(crate) fn wake(&self) {
        if !self.fired.swap(true, Ordering::AcqRel) {
            self.scheduler.enqueue(self.task.clone());
        }
    }
}

#[inline(never)]
pub(crate) fn new_waker_for_current(scheduler: &Arc<SchedulerShared>) -> Option<Waker> {
    CURRENT_TASK.with(|cell| {
        cell.borrow().clone().map(|task| Waker {
            task,
            scheduler: scheduler.clone(),
            fired: Arc::new(AtomicBool::new(false)),
        })
    })
}

thread_local! {
    static CURRENT_TASK: std::cell::RefCell<Option<TaskRef>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn spawn_task<F>(body: F, on_abandon: OnAbandon) -> TaskRef
where
    F: FnOnce() + Send + 'static,
{
    let yielder = Arc::new(AtomicUsize::new(0));
    // An address, not an `Arc`: an abandoned task's stack is discarded without
    // dropping what is on it.
    let slot = Arc::as_ptr(&yielder) as usize;
    let coroutine = TaskCoroutine::new(move |yielder: &Yielder<(), ()>, ()| {
        let ptr = yielder as *const Yielder<(), ()> as *const ();
        // SAFETY: `slot` is the `AtomicUsize` the `TaskEntry` below owns next
        // to this coroutine, so it is alive whenever the coroutine runs.
        unsafe { &*(slot as *const AtomicUsize) }.store(ptr as usize, Ordering::Release);
        CURRENT_YIELDER.with(|cell| cell.set(ptr));
        // SAFETY: held across the whole body, on the task's own locals; `slot`
        // outlives it and already holds this coroutine's `Yielder`.
        let _isolated = unsafe { crate::abandon::isolate(slot as *const (), suspend_through_slot) };
        body();
    });
    Arc::new(TaskEntry {
        coroutine: std::sync::Mutex::new(Some((coroutine, Locals::new()))),
        yielder,
        on_abandon: std::sync::Mutex::new(Some(on_abandon)),
    })
}

/// Runs `body` on a coroutine of the calling thread so a panic in it can
/// abandon it (see [`crate::abandon`]); `on_abandon` receives the message.
pub(crate) fn run_abandonable(body: impl FnOnce() + 'static, on_abandon: impl FnOnce(String)) {
    let slot = Arc::new(AtomicUsize::new(0));
    let inner = slot.clone();
    let mut coroutine = TaskCoroutine::new(move |yielder: &Yielder<(), ()>, ()| {
        inner.store(yielder as *const Yielder<(), ()> as usize, Ordering::Release);
        body();
    });
    loop {
        // SAFETY: `slot` outlives the guard, and `coroutine`, resumed next,
        // stores its `Yielder`'s address there before running anything else.
        let isolated = unsafe { crate::abandon::isolate(Arc::as_ptr(&slot).cast(), suspend_through_slot) };
        let outcome = coroutine.resume(());
        drop(isolated);
        match outcome {
            CoroutineResult::Return(()) => return,
            CoroutineResult::Yield(()) => {
                if let Some(message) = crate::abandon::take_abandoned() {
                    // SAFETY: see the same call in `resume`.
                    unsafe { coroutine.force_reset() };
                    on_abandon(message);
                    return;
                }
            }
        }
    }
}

pub(crate) fn resume(task: &TaskRef, scheduler: &Arc<SchedulerShared>) -> TaskPoll {
    CURRENT_TASK.with(|cell| *cell.borrow_mut() = Some(task.clone()));
    let waker = new_waker_for_current(scheduler);
    CURRENT_WAKER.with(|cell| *cell.borrow_mut() = waker);

    let mut guard = task.coroutine.lock().expect("task lock is never held across a panic: the task's own is caught");
    let (coroutine, locals) = guard.as_mut().expect("resumed a finished task");
    CURRENT_YIELDER.with(|cell| cell.set(task.yielder.load(Ordering::Acquire) as *const ()));
    crate::locals::with(|current| std::mem::swap(current, locals));
    let outcome = catch_unwind(AssertUnwindSafe(|| coroutine.resume(())));
    crate::locals::with(|current| std::mem::swap(current, locals));

    CURRENT_TASK.with(|cell| *cell.borrow_mut() = None);
    CURRENT_WAKER.with(|cell| *cell.borrow_mut() = None);
    CURRENT_YIELDER.with(|cell| cell.set(std::ptr::null()));

    match outcome {
        Ok(CoroutineResult::Yield(())) => match crate::abandon::take_abandoned() {
            Some(message) => {
                // SAFETY: `abandon` suspended the coroutine for good from
                // inside a Paco panic, and its stack is never resumed again.
                // Discarding it skips the destructors of what is on it: Paco
                // frames, whose values are then leaked, and this runtime's
                // frames, whose live values (`Arc`s, byte buffers, boxed
                // closures, at most a `MutexGuard`) are leaked too. None is
                // pinned or referenced by address from outside the stack, so
                // this is a `mem::forget` of each, which is sound; corosensei's
                // own contract is stricter (no `Drop` values at all; #144).
                unsafe { coroutine.force_reset() };
                *guard = None;
                drop(guard);
                if let Some(on_abandon) =
                    task.on_abandon.lock().expect("abandon lock is never held across a panic").take()
                {
                    on_abandon(message);
                }
                TaskPoll::Finished
            }
            None => TaskPoll::Suspended,
        },
        Ok(CoroutineResult::Return(())) => {
            *guard = None;
            TaskPoll::Finished
        }
        Err(_) => {
            *guard = None;
            TaskPoll::Finished
        }
    }
}

pub(crate) enum TaskPoll {
    Suspended,
    Finished,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::Runtime;

    #[test]
    fn an_abandoned_task_leaves_no_reference_to_its_yielder_slot() {
        let runtime = Runtime::new(1);
        let task = runtime.spawn_raw(
            || {
                crate::abandon("mid-task".to_string());
            },
            Box::new(|_| {}),
        );
        runtime.run_until_idle();
        assert_eq!(Arc::strong_count(&task.yielder), 1);
    }
}
