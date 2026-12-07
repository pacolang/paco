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

pub(crate) struct TaskEntry {
    /// The coroutine and, while it is parked, the task's locals.
    coroutine: std::sync::Mutex<Option<(TaskCoroutine, Locals)>>,
    yielder: Arc<AtomicUsize>,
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
// addresses of heap slots and autodiff tapes, which any thread may use, the
// functions that release the tapes, and the message of a panic unwinding.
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

pub(crate) fn spawn_task<F>(body: F) -> TaskRef
where
    F: FnOnce() + Send + 'static,
{
    let yielder = Arc::new(AtomicUsize::new(0));
    let slot = yielder.clone();
    let coroutine = TaskCoroutine::new(move |yielder: &Yielder<(), ()>, ()| {
        let ptr = yielder as *const Yielder<(), ()> as *const ();
        slot.store(ptr as usize, Ordering::Release);
        CURRENT_YIELDER.with(|cell| cell.set(ptr));
        body();
    });
    Arc::new(TaskEntry { coroutine: std::sync::Mutex::new(Some((coroutine, Locals::new()))), yielder })
}

pub(crate) fn resume(task: &TaskRef, scheduler: &Arc<SchedulerShared>) -> TaskPoll {
    CURRENT_TASK.with(|cell| *cell.borrow_mut() = Some(task.clone()));
    let waker = new_waker_for_current(scheduler);
    CURRENT_WAKER.with(|cell| *cell.borrow_mut() = waker);

    let mut guard = task.coroutine.lock().expect("task lock is never held across a panic: the task's own is caught");
    let (coroutine, locals) = guard.as_mut().expect("resumed a finished task");
    CURRENT_YIELDER.with(|cell| cell.set(task.yielder.load(Ordering::Acquire) as *const ()));
    let outcome = crate::locals::run_with(locals, || catch_unwind(AssertUnwindSafe(|| coroutine.resume(()))));

    CURRENT_TASK.with(|cell| *cell.borrow_mut() = None);
    CURRENT_WAKER.with(|cell| *cell.borrow_mut() = None);
    CURRENT_YIELDER.with(|cell| cell.set(std::ptr::null()));

    match outcome {
        Ok(CoroutineResult::Yield(())) => TaskPoll::Suspended,
        Ok(CoroutineResult::Return(())) | Err(_) => {
            *guard = None;
            TaskPoll::Finished
        }
    }
}

pub(crate) enum TaskPoll {
    Suspended,
    Finished,
}
