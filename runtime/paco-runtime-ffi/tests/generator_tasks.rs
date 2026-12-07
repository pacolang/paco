//! Tasks that suspend inside a generator (#140), on a one-worker runtime so
//! the interleaving is fixed: task A parks inside generator GA, task B enters
//! generator GB, wakes A and parks inside GB, then A resumes inside GA, wakes
//! B and either returns or panics.

use std::sync::atomic::{AtomicBool, Ordering};

use paco_runtime::{JoinHandle, Receiver, Runtime, Sender, channel, spawn};
use paco_runtime_ffi::{
    PacoStr, paco_rt_generator_new, paco_rt_generator_next, paco_rt_generator_release, paco_rt_generator_yield,
    paco_rt_panic,
};

struct Captures {
    inbox: *const Receiver<i64>,
    /// Gets 10 before the generator waits on `inbox`, unless null.
    wake: *const Sender<i64>,
}

/// # Safety
/// `captures` points to a `Captures` whose channels outlive the generator.
unsafe fn wait(captures: *const u8) -> i64 {
    // SAFETY: the caller guarantees `captures` holds a live `Captures`.
    let captures = unsafe { &*captures.cast::<Captures>() };
    if !captures.wake.is_null() {
        // SAFETY: a non-null `wake` is live, as the caller guarantees.
        unsafe { &*captures.wake }.send(10).expect("the woken task holds its inbox");
    }
    // SAFETY: the caller guarantees `inbox` is live.
    unsafe { &*captures.inbox }.recv().expect("every inbox gets a value")
}

unsafe extern "C-unwind" fn recv_then_yield(captures: *const u8, cancelled: i64) {
    if cancelled == 0 {
        // SAFETY: every generator here is created with a live `Captures`.
        let value = unsafe { wait(captures) }.to_ne_bytes();
        // SAFETY: this runs under `paco_rt_generator_new`'s coroutine, and
        // `value` is 8 readable bytes.
        unsafe { paco_rt_generator_yield(value.as_ptr(), 8) };
    }
}

unsafe extern "C-unwind" fn recv_then_return(captures: *const u8, cancelled: i64) {
    if cancelled == 0 {
        // SAFETY: every generator here is created with a live `Captures`.
        unsafe { wait(captures) };
    }
}

/// Waits inside a generator of its own, then returns.
unsafe extern "C-unwind" fn nest_then_return(captures: *const u8, cancelled: i64) {
    if cancelled == 0 {
        // SAFETY: every generator here is created with a live `Captures`.
        first_value(recv_then_return, unsafe { &*captures.cast::<Captures>() });
    }
}

/// Runs `body` to its first value, which is `None` when it returns instead.
fn first_value(body: unsafe extern "C-unwind" fn(*const u8, i64), captures: &Captures) -> Option<i64> {
    let mut out = [0u8; 8];
    // SAFETY: `body` reads the `Captures` it is given, whose channels the
    // caller keeps alive past the release; `out` has room for its 8-byte value.
    let status = unsafe {
        let generator = paco_rt_generator_new(body, std::ptr::from_ref(captures).cast(), size_of::<Captures>());
        let status = paco_rt_generator_next(generator, out.as_mut_ptr(), 8);
        paco_rt_generator_release(generator);
        status
    };
    (status == 0).then(|| i64::from_ne_bytes(out))
}

/// Spawns A then B; A runs `a_body` in GA and then `a_after`.
fn interleave(
    runtime: &Runtime,
    a_body: unsafe extern "C-unwind" fn(*const u8, i64),
    a_after: fn(Option<i64>) -> Option<i64>,
) -> (JoinHandle<Option<i64>>, JoinHandle<Option<i64>>) {
    let (to_a, a_inbox) = channel::<i64>(runtime, 1);
    let (to_b, b_inbox) = channel::<i64>(runtime, 1);
    let a = spawn(runtime, move || {
        let value = first_value(a_body, &Captures { inbox: &a_inbox, wake: std::ptr::null() });
        to_b.send(20).expect("B holds its inbox");
        a_after(value)
    });
    let b = spawn(runtime, move || first_value(recv_then_yield, &Captures { inbox: &b_inbox, wake: &to_a }));
    (a, b)
}

#[test]
fn a_generator_yields_to_its_own_task_after_another_task_parks_in_a_generator() {
    let runtime = Runtime::new(1);
    let (a, b) = interleave(&runtime, recv_then_yield, |value| value);
    assert_eq!(a.join().expect("A finishes"), Some(10));
    assert_eq!(b.join().expect("B finishes"), Some(20));
}

/// Panics as compiled code does: the call returns with the task unwinding.
fn panic_with(message: &'static str) {
    let message = PacoStr { ptr: message.as_ptr(), len: message.len() as i64 };
    // SAFETY: `message` covers a live `&'static str`, and the file name is a
    // NUL-terminated literal.
    unsafe { paco_rt_panic(&message, c"input.paco".as_ptr(), 1, 1, 0, 0) }
}

fn panic_in_task(_: Option<i64>) -> Option<i64> {
    panic_with("A failed");
    None
}

/// A parks two generators deep, and B runs on the same worker in between.
#[test]
fn a_panic_after_nested_generators_return_ends_its_own_task() {
    let runtime = Runtime::new(1);
    let (a, b) = interleave(&runtime, nest_then_return, panic_in_task);
    assert_eq!(b.join().expect("B finishes"), Some(20));
    assert_eq!(a.join().expect_err("A panics").message, "A failed");
}

/// Parks, then panics, which ends the generator with its task unwinding.
unsafe extern "C-unwind" fn recv_then_panic(captures: *const u8, cancelled: i64) {
    if cancelled == 0 {
        // SAFETY: every generator here is created with a live `Captures`.
        unsafe { wait(captures) };
        panic_with("GA failed");
    }
}

static A_UNWOUND_OUT_OF_GA: AtomicBool = AtomicBool::new(false);

#[test]
fn a_panic_in_a_generator_unwinds_the_task_running_it() {
    let runtime = Runtime::new(1);
    let (a, b) = interleave(&runtime, recv_then_panic, |value| {
        A_UNWOUND_OUT_OF_GA.store(value.is_none() && paco_runtime::unwinding(), Ordering::SeqCst);
        value
    });
    assert_eq!(b.join().expect("B, which ran while A was parked in GA, doesn't unwind"), Some(20));
    assert_eq!(a.join().expect_err("A panics").message, "GA failed");
    assert!(A_UNWOUND_OUT_OF_GA.load(Ordering::SeqCst), "GA ended, and A was left unwinding");
}
