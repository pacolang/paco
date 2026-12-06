//! `rt_wait_fd` requires `unsafe` in Paco, but the descriptor is still a bare
//! integer, so its entry point turns away a negative one itself.
#![cfg(unix)]

#[test]
fn a_negative_descriptor_is_rejected_before_it_is_borrowed() {
    for fd in [-1, i32::MIN] {
        // SAFETY: a negative `fd` returns before anything uses it, which is
        // what this test checks.
        assert_eq!(unsafe { paco_runtime_ffi::paco_rt_wait_fd(fd, 0) }, 1);
    }
}
