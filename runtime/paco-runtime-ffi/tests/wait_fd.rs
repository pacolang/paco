//! `rt_wait_fd` is a safe Paco builtin, so its entry point gets whatever
//! integer a program passes and must turn away a negative one itself.
#![cfg(unix)]

#[test]
fn a_negative_descriptor_is_rejected_before_it_is_borrowed() {
    for fd in [-1, i32::MIN] {
        // SAFETY: a negative `fd` returns before anything uses it, which is
        // what this test checks.
        assert_eq!(unsafe { paco_runtime_ffi::paco_rt_wait_fd(fd, 0) }, 1);
    }
}
