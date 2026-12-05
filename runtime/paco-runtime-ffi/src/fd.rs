//! Suspending a task on a bare, FFI-provided file descriptor's readiness —
//! the primitive `std::net`'s socket wrappers need to avoid blocking a
//! worker while waiting for a connection or for data to arrive.

/// Suspends the calling task (or thread, outside the scheduler) until `fd`
/// is ready for `interest` (`0` for readable, any other value for
/// writable), without blocking a worker. Returns `0` on success, `1` if the
/// OS poller rejected the descriptor or `fd` is negative.
///
/// # Safety
/// `fd` should stay open for as long as this call takes to return. It is a
/// bare integer from `rt_wait_fd`, a safe Paco builtin, so nothing enforces
/// that: a negative `fd` returns 1, and so does one the poller rejects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_wait_fd(fd: i32, interest: i32) -> i32 {
    if fd < 0 {
        return 1;
    }
    let interest = if interest == 0 { paco_runtime::Interest::Readable } else { paco_runtime::Interest::Writable };
    // SAFETY: `fd` is not negative, so not the -1 a `BorrowedFd` can't hold.
    // Nothing guarantees it is open, since safe Paco code chooses it: the
    // borrow only goes to the poller, which never reads or writes through it
    // and rejects a closed descriptor with an error, returned as 1.
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    match crate::runtime().wait_fd(fd, interest) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
