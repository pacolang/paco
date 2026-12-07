//! The tape a gradient records into. Compiled augmented primals push the
//! branches they take and the values they overwrite; pullbacks pop them in
//! reverse. While a tape records, `paco_free` defers every free to the
//! tape's end, so a pullback can still read memory its primal dropped. The
//! recording stack is the running task's (see `paco_runtime::start_recording`),
//! so a task that suspends mid-gradient keeps its frees in its own tape.
//! Adjoints of heap elements live in shadow buffers keyed by the primal
//! buffer's address.

use std::collections::HashMap;
use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slice {
    ptr: *mut u8,
    len: i64,
}

#[derive(Default)]
pub struct Tape {
    values: Vec<u8>,
    adjoints: Vec<u8>,
    shadows: HashMap<usize, Vec<u64>>,
    deferred: Vec<*mut c_void>,
    /// Boxed: a tape's handle is its address, still used after it retires.
    #[allow(clippy::vec_box)]
    retired: Vec<Box<Tape>>,
    /// Largest size the value stack reached, in bytes.
    peak: usize,
}

/// Hands `ptr` to the running task's innermost recording tape instead of
/// freeing it.
pub(crate) fn defer_free(ptr: *mut c_void) -> bool {
    match paco_runtime::innermost_recording() {
        Some(tape) if !ptr.is_null() => {
            // SAFETY: a recording tape is a live `Box<Tape>`: `paco_ad_tape_new`
            // starts recording it on the running task's (or thread's) locals,
            // which the scheduler carries across the task's suspensions, and
            // the gradient stops recording it on the same task before freeing
            // or retiring it. No `&mut Tape` is alive here: this module's own
            // code never frees through `paco_free`.
            unsafe { (*tape.cast::<Tape>()).deferred.push(ptr) };
            true
        }
        _ => false,
    }
}

/// # Safety
/// `tape` must be a live `Box<Tape>` that nothing will use again.
unsafe fn release_unfinished(tape: *mut ()) {
    // SAFETY: the caller guarantees `tape` is a live box nothing else uses.
    release(*unsafe { Box::from_raw(tape.cast::<Tape>()) });
}

/// # Safety
/// `handle` must come from [`paco_ad_tape_new`] and not be freed yet (a
/// retired tape lives until its outer tape is freed), and no other
/// reference into the tape may be alive while the returned one is.
unsafe fn tape<'a>(handle: i64) -> &'a mut Tape {
    // SAFETY: the caller guarantees `handle` is the address of a live
    // `Box<Tape>` that nothing else is borrowing.
    unsafe { &mut *(handle as *mut Tape) }
}

fn push(stack: &mut Vec<u8>, bytes: &[u8]) {
    stack.extend_from_slice(bytes);
}

fn pop_value<const N: usize>(tape: &mut Tape) -> [u8; N] {
    tape.peak = tape.peak.max(tape.values.len());
    pop(&mut tape.values)
}

fn pop<const N: usize>(stack: &mut Vec<u8>) -> [u8; N] {
    let start = stack.len().checked_sub(N).expect("autodiff tape underflow");
    let bytes = stack[start..].try_into().expect("N bytes");
    stack.truncate(start);
    bytes
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_ad_tape_new() -> i64 {
    let tape = Box::into_raw(Box::<Tape>::default());
    // SAFETY: the box is live and its handle the only other owner;
    // `paco_ad_tape_free` and `paco_ad_tape_retire` stop recording it before
    // freeing it or moving it into its outer tape, so an entry still recording
    // when the task's locals end belongs to a gradient a panic unwound out of,
    // which nothing uses again.
    unsafe { paco_runtime::start_recording(tape.cast(), release_unfinished) };
    tape as i64
}

fn stop_recording(handle: i64) {
    paco_runtime::stop_recording(handle as *mut ());
}

fn release(tape: Tape) {
    let Tape { deferred, retired, .. } = tape;
    for inner in retired {
        release(*inner);
    }
    for ptr in deferred {
        // SAFETY: `ptr` reached the tape through `paco_free`, whose caller
        // guaranteed it is a live `paco_*` block; deferring it is the only
        // thing that happened to it since.
        unsafe { crate::helpers::raw_free_now(ptr) };
    }
}

fn flag(name: &'static str, cell: &'static std::sync::OnceLock<bool>) -> bool {
    *cell.get_or_init(|| std::env::var_os(name).is_some_and(|value| value == "1"))
}

/// Test-only: `PACO_AD_LEAK_TAPE=1` leaks every tape, so the leak checks can
/// show they would catch a tape that is never freed.
fn leak_tapes() -> bool {
    static LEAK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    flag("PACO_AD_LEAK_TAPE", &LEAK)
}

/// `PACO_AD_STATS=1` prints each tape's peak size when it is freed.
fn print_stats() -> bool {
    static STATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    flag("PACO_AD_STATS", &STATS)
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires, that was never retired;
/// it is freed here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_tape_free(handle: i64) {
    stop_recording(handle);
    if print_stats() {
        // SAFETY: the caller guarantees `handle` is a live tape.
        let tape = unsafe { tape(handle) };
        let shadows: usize = tape.shadows.values().map(|shadow| shadow.len() * 8).sum();
        eprintln!(
            "autodiff tape: {} bytes peak, {shadows} bytes of shadows, {} deferred frees",
            tape.peak,
            tape.deferred.len()
        );
    }
    if !leak_tapes() {
        // SAFETY: a live tape that was never retired is a `Box<Tape>` owned by
        // its handle alone, and `stop_recording` just took it off the running
        // task's recording stack; the borrow above has ended.
        release(*unsafe { Box::from_raw(handle as *mut Tape) });
    }
}

/// A tape freed inside a pullback being differentiated: kept until `outer`
/// ends, because the outer pullback reads its adjoints and shadows.
///
/// # Safety
/// `outer` and `inner` must be distinct live tapes, as `tape` requires, and
/// `inner` must never have been retired.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_tape_retire(outer: i64, inner: i64) {
    stop_recording(inner);
    // SAFETY: the caller guarantees both tapes are live and distinct, and
    // `inner`'s handle still owns its box, which moves into `outer` here.
    unsafe { tape(outer).retired.push(Box::from_raw(inner as *mut Tape)) };
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_push_f64(handle: i64, value: f64) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    push(unsafe { &mut tape(handle).values }, &value.to_le_bytes());
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_pop_f64(handle: i64) -> f64 {
    // SAFETY: the caller guarantees `handle` is a live tape.
    f64::from_le_bytes(pop_value(unsafe { tape(handle) }))
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_push_f32(handle: i64, value: f32) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    push(unsafe { &mut tape(handle).values }, &value.to_le_bytes());
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_pop_f32(handle: i64) -> f32 {
    // SAFETY: the caller guarantees `handle` is a live tape.
    f32::from_le_bytes(pop_value(unsafe { tape(handle) }))
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_push_i64(handle: i64, value: i64) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    push(unsafe { &mut tape(handle).values }, &value.to_le_bytes());
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_pop_i64(handle: i64) -> i64 {
    // SAFETY: the caller guarantees `handle` is a live tape.
    i64::from_le_bytes(pop_value(unsafe { tape(handle) }))
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires, and `source` point to
/// `size` readable bytes outside it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_push_bytes(handle: i64, source: *const u8, size: i64) {
    // SAFETY: the caller guarantees `source` points to `size` readable bytes.
    let bytes = unsafe { std::slice::from_raw_parts(source, size as usize) };
    // SAFETY: the caller guarantees `handle` is a live tape, and `bytes` lies
    // outside it.
    push(unsafe { &mut tape(handle).values }, bytes);
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires, and `target` point to
/// `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_pop_bytes(handle: i64, target: *mut u8, size: i64) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    let tape = unsafe { tape(handle) };
    tape.peak = tape.peak.max(tape.values.len());
    let values = &mut tape.values;
    let start = values.len().checked_sub(size as usize).expect("autodiff tape underflow");
    // SAFETY: `values[start..]` is exactly `size` bytes, and the caller
    // guarantees `target` has room for them; the tape's own buffer is not the
    // caller's memory, so the two don't overlap.
    unsafe { std::ptr::copy_nonoverlapping(values[start..].as_ptr(), target, size as usize) };
    values.truncate(start);
}

/// Copies `size` bytes without running any ownership logic: how generated
/// code hands a value over without a clone or a drop.
///
/// # Safety
/// Both pointers reach `size` bytes; the ranges do not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_copy(target: *mut u8, source: *const u8, size: i64) {
    // SAFETY: the caller guarantees both pointers reach `size` bytes and that
    // the ranges don't overlap.
    unsafe { std::ptr::copy_nonoverlapping(source, target, size as usize) };
}

/// Zeroed scratch memory for a value generated code must hold without
/// owning it: moving a value into it clears the source's drop flag, and
/// `paco_ad_unhold` releases the memory without dropping what it holds.
#[unsafe(no_mangle)]
pub extern "C" fn paco_ad_hold(size: i64) -> *mut c_void {
    crate::helpers::paco_calloc(1, size.max(1) as usize)
}

/// # Safety
/// `ptr` comes from `paco_ad_hold` and has not been released yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_unhold(ptr: *mut c_void) {
    // SAFETY: `paco_ad_hold` allocates with `paco_calloc`, and the caller
    // guarantees this block hasn't been released yet.
    unsafe { crate::helpers::paco_free(ptr) }
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_adj_push_f64(handle: i64, value: f64) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    push(unsafe { &mut tape(handle).adjoints }, &value.to_le_bytes());
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_adj_pop_f64(handle: i64) -> f64 {
    // SAFETY: the caller guarantees `handle` is a live tape.
    f64::from_le_bytes(pop(unsafe { &mut tape(handle).adjoints }))
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_adj_push_f32(handle: i64, value: f32) {
    // SAFETY: the caller guarantees `handle` is a live tape.
    push(unsafe { &mut tape(handle).adjoints }, &value.to_le_bytes());
}

/// # Safety
/// `handle` must be a live tape, as `tape` requires.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_adj_pop_f32(handle: i64) -> f32 {
    // SAFETY: the caller guarantees `handle` is a live tape.
    f32::from_le_bytes(pop(unsafe { &mut tape(handle).adjoints }))
}

/// Writes to `out` a slice over the zero-initialised adjoints of the
/// elements of `primal`, created on first use.
///
/// # Safety
/// `handle` must be a live tape, as `tape` requires; `primal` and `out`
/// point to slice descriptors, `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_ad_shadow(handle: i64, primal: *const Slice, elem_size: i64, out: *mut Slice) {
    // SAFETY: the caller guarantees `primal` points to a slice descriptor.
    let primal = unsafe { *primal };
    let words = ((primal.len.max(0) * elem_size) as usize).div_ceil(8);
    // SAFETY: the caller guarantees `handle` is a live tape.
    let shadow = unsafe { tape(handle) }.shadows.entry(primal.ptr as usize).or_insert_with(|| vec![0; words]);
    if shadow.len() < words {
        shadow.resize(words, 0);
    }
    // SAFETY: the caller guarantees `out` is a writable slice descriptor.
    unsafe { *out = Slice { ptr: shadow.as_mut_ptr().cast(), len: primal.len } };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_back_last_in_first_out() {
        let handle = paco_ad_tape_new();
        let bytes = [1u8, 2, 3];
        let mut back = [0u8; 3];
        // SAFETY: `handle` is the tape created above, live until it is freed
        // last; `bytes` and `back` are 3-byte locals.
        unsafe {
            paco_ad_push_f64(handle, 1.5);
            paco_ad_push_i64(handle, 7);
            paco_ad_push_bytes(handle, bytes.as_ptr(), 3);
            paco_ad_push_f32(handle, 2.5);
            assert_eq!(paco_ad_pop_f32(handle), 2.5);
            paco_ad_pop_bytes(handle, back.as_mut_ptr(), 3);
            assert_eq!(back, bytes);
            assert_eq!(paco_ad_pop_i64(handle), 7);
            assert_eq!(paco_ad_pop_f64(handle), 1.5);
            assert_eq!(tape(handle).peak, 8 + 8 + 3 + 4);
            paco_ad_tape_free(handle);
        }
    }

    #[test]
    fn a_shadow_starts_at_zero_and_is_found_again_by_address() {
        let handle = paco_ad_tape_new();
        let mut data = [1.0f64, 2.0, 3.0];
        let primal = Slice { ptr: data.as_mut_ptr().cast(), len: 3 };
        let mut first = Slice { ptr: std::ptr::null_mut(), len: 0 };
        // SAFETY: `handle` is the tape created above, and the descriptors are
        // locals.
        unsafe { paco_ad_shadow(handle, &primal, 8, &mut first) };
        assert_eq!(first.len, 3);
        // SAFETY: `first` points at the tape's 3-element `f64` shadow, which
        // nothing else touches until the next `paco_ad_shadow`.
        let values = unsafe { std::slice::from_raw_parts_mut(first.ptr.cast::<f64>(), 3) };
        assert_eq!(values, [0.0; 3]);
        values[1] = 4.0;
        let mut again = Slice { ptr: std::ptr::null_mut(), len: 0 };
        // SAFETY: as for the first call.
        unsafe { paco_ad_shadow(handle, &primal, 8, &mut again) };
        assert_eq!(again.ptr, first.ptr);
        // SAFETY: `again` points at the same 3-element shadow, still alive.
        assert_eq!(unsafe { *again.ptr.cast::<f64>().add(1) }, 4.0);
        // SAFETY: `handle` is live and was never retired.
        unsafe { paco_ad_tape_free(handle) };
    }

    #[test]
    fn frees_wait_for_the_recording_tape_and_retired_tapes_for_the_outer_one() {
        let outer = paco_ad_tape_new();
        let inner = paco_ad_tape_new();
        let buffer = crate::helpers::paco_alloc(16);
        let other = crate::helpers::paco_alloc(16);
        // SAFETY: both tapes were created above and are distinct; `inner` is
        // retired once and `outer` freed last; each buffer is freed once.
        unsafe {
            crate::helpers::paco_free(buffer);
            assert_eq!(tape(inner).deferred, [buffer]);
            paco_ad_tape_retire(outer, inner);
            crate::helpers::paco_free(other);
            assert_eq!(tape(outer).deferred, [other]);
            assert_eq!(tape(outer).retired.len(), 1);
            paco_ad_tape_free(outer);
        }
        assert!(!defer_free(other), "no tape records after the outermost one is freed");
    }

    /// d(x²)/dx, reading `x` back from a block the primal freed mid-gradient,
    /// as a compiled pullback does. Runs `park` before the free and `then`
    /// after it.
    fn square_gradient(x: f64, park: impl FnOnce(), then: impl FnOnce()) -> f64 {
        let handle = paco_ad_tape_new();
        let block = crate::helpers::paco_alloc(8).cast::<f64>();
        // SAFETY: `block` is a fresh 8-byte block, freed once, into the
        // recording tape, so it stays readable until `handle` is freed last.
        unsafe {
            block.write(x);
            park();
            crate::helpers::paco_free(block.cast());
            then();
            let gradient = 2.0 * block.read();
            paco_ad_tape_free(handle);
            gradient
        }
    }

    /// On one worker, task A parks mid-gradient while task B records, frees a
    /// block its pullback reads, and reads it after B's gradient ends.
    #[test]
    fn a_task_parked_mid_gradient_defers_its_frees_to_its_own_tape() {
        use paco_runtime::{Runtime, channel, spawn};

        let runtime = Runtime::new(1);
        let (to_a, a_inbox) = channel::<()>(&runtime, 1);
        let (to_b, b_inbox) = channel::<()>(&runtime, 1);
        let a = spawn(&runtime, move || {
            let wait = || a_inbox.recv().expect("B wakes A");
            square_gradient(3.0, wait, || {
                to_b.send(()).expect("B waits");
                wait();
            })
        });
        let b = spawn(&runtime, move || {
            let wake_a = || to_a.send(()).expect("A waits");
            let gradient = square_gradient(
                5.0,
                || {
                    wake_a();
                    b_inbox.recv().expect("A wakes B");
                },
                || {},
            );
            wake_a();
            gradient
        });
        assert_eq!(a.join().expect("A finishes"), 6.0);
        assert_eq!(b.join().expect("B finishes"), 10.0);
    }

    #[test]
    fn adjoints_have_a_stack_of_their_own() {
        let handle = paco_ad_tape_new();
        // SAFETY: `handle` is the tape created above, live until it is freed
        // last.
        unsafe {
            paco_ad_push_f64(handle, 1.0);
            paco_ad_adj_push_f64(handle, 2.0);
            assert_eq!(paco_ad_adj_pop_f64(handle), 2.0);
            assert_eq!(paco_ad_pop_f64(handle), 1.0);
            paco_ad_tape_free(handle);
        }
    }
}
