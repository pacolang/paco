//! Suspending a task on a bare, FFI-provided file descriptor's readiness —
//! the primitive `std::net`'s socket wrappers need to avoid blocking a
//! worker while waiting for a connection or for data to arrive.

/// Suspends the calling task (or thread, outside the scheduler) until `fd`
/// is ready for `interest` (`0` for readable, any other value for
/// writable), without blocking a worker. Returns `0` on success, `1` if the
/// OS poller rejected the descriptor or `fd` is negative.
///
/// # Safety
/// `fd` must be an open file descriptor that stays open until this call
/// returns. `rt_wait_fd` requires `unsafe` in Paco, so the caller is the one
/// promising that. A negative `fd` is never open: it returns 1 without being
/// borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_wait_fd(fd: i32, interest: i32) -> i32 {
    if fd < 0 {
        return 1;
    }
    let interest = if interest == 0 { paco_runtime::Interest::Readable } else { paco_runtime::Interest::Writable };
    // SAFETY: the caller promises `fd` is open and stays open until this call
    // returns, which is what `borrow_raw` and `Poller::add` need for the
    // borrow. It is not negative, so not the -1 a `BorrowedFd` can't hold.
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    match crate::runtime().wait_fd(fd, interest) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
