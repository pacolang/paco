//! A Paco panic unwinds by returning. Its entry point reports it and records it
//! on the running task, then returns to the compiled code that panicked. Every
//! compiled frame checks after each call whether its task is unwinding, and if
//! so runs the drops it owes and returns, up to the task's entry, which turns
//! the panic into the task's `Err(TaskPanic)`, or to `main`'s, which ends the
//! process with status 101.

use std::ffi::{CStr, c_char};
use std::io::Write;

use crate::helpers::{PacoStr, flush_stdout};

/// Compiled code reads it after every call; see `paco_rt_unwinding`.
pub use paco_runtime::paco_rt_unwinding_count;

/// Where a panic happened: the source position, and in debug builds the
/// panicking function's frame pointer and address (0 otherwise).
struct PanicSite {
    file: *const c_char,
    line: u32,
    column: u32,
    frame: usize,
    function: usize,
}

fn report(message: &str, site: &PanicSite) {
    flush_stdout();
    let file = if site.file.is_null() {
        "<unknown>".into()
    } else {
        // SAFETY: a non-null `file` comes from `paco_rt_panic*`, whose callers
        // guarantee it is a NUL-terminated string.
        unsafe { CStr::from_ptr(site.file) }.to_string_lossy()
    };
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "panic at {file}:{}:{}: {message}", site.line, site.column);
    if site.frame != 0 {
        crate::trace::write(&mut stderr, site.frame, site.function, (&file, site.line, site.column));
    }
}

/// Starts unwinding the running task. A panic in a drop run while it already
/// unwinds one ends the process instead.
fn raise(message: String) {
    if !paco_runtime::start_unwinding(message) {
        flush_stdout();
        std::process::exit(101)
    }
}

fn panic_with(message: String, site: PanicSite) {
    report(&message, &site);
    raise(message)
}

/// # Safety
/// `message` must point to a valid string; `file` must be null or a
/// NUL-terminated string; `frame` and `function` are 0 or the panicking
/// function's frame pointer and address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_panic(
    message: *const PacoStr,
    file: *const c_char,
    line: u32,
    column: u32,
    frame: usize,
    function: usize,
) {
    // SAFETY: the caller guarantees `message` points to a valid `PacoStr`.
    let message = String::from_utf8_lossy(unsafe { (*message).bytes() }).into_owned();
    panic_with(message, PanicSite { file, line, column, frame, function })
}

/// # Safety
/// As [`paco_rt_panic`], with `message` a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_panic_str(
    message: *const c_char,
    file: *const c_char,
    line: u32,
    column: u32,
    frame: usize,
    function: usize,
) {
    // SAFETY: the caller guarantees `message` is a NUL-terminated string.
    let message = unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned();
    panic_with(message, PanicSite { file, line, column, frame, function })
}

/// # Safety
/// As [`paco_rt_panic`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_panic_bounds(
    index: i64,
    len: i64,
    file: *const c_char,
    line: u32,
    column: u32,
    frame: usize,
    function: usize,
) {
    let message = format!("index {index} out of bounds for length {len}");
    panic_with(message, PanicSite { file, line, column, frame, function })
}

/// Whether the running task is unwinding a panic, so the compiled frame that
/// asks must run its drops and return. Compiled code asks only when
/// `paco_rt_unwinding_count` isn't zero.
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_unwinding() -> i32 {
    i32::from(paco_runtime::unwinding())
}

/// Brackets the drops a compiled frame runs on its way out of a panic, which
/// run as ordinary code: a panic among them ends the process.
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_cleanup_begin() {
    paco_runtime::enter_cleanup();
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_cleanup_end() {
    paco_runtime::leave_cleanup();
}
