//! Rust-only ABI tests: hand-constructed byte buffers, no Paco/Cranelift
//! involved. Proves the FFI design before any compiler integration.

use std::sync::Once;

use paco_runtime_ffi::{
    PacoStr, paco_print_int, paco_rt_channel, paco_rt_generator_new, paco_rt_generator_next, paco_rt_generator_release,
    paco_rt_generator_yield, paco_rt_init, paco_rt_join, paco_rt_join_handle_release, paco_rt_panic,
    paco_rt_panic_bounds, paco_rt_receiver_release, paco_rt_recv, paco_rt_send, paco_rt_sender_release,
    paco_rt_sender_retain, paco_rt_spawn, paco_rt_spawn_blocking, paco_rt_tcp_connect, paco_rt_tcp_read,
    paco_rt_tcp_stream_release, paco_rt_tcp_write,
};

fn make_channel(capacity: usize) -> (*mut paco_runtime_ffi::SenderOpaque, *mut paco_runtime_ffi::ReceiverOpaque) {
    let mut sender = std::ptr::null_mut();
    let mut receiver = std::ptr::null_mut();
    // SAFETY: both out-pointers are locals with room for a pointer.
    unsafe { paco_rt_channel(capacity, 8, 8, None, &mut sender, &mut receiver) };
    (sender, receiver)
}

static INIT: Once = Once::new();

fn ensure_init() {
    INIT.call_once(|| paco_rt_init());
}

unsafe extern "C-unwind" fn write_known_pattern(_captures: *const u8, result_out: *mut u8) {
    // SAFETY: this thunk is spawned with an 8-byte result, and the runtime's
    // result buffer is 16-byte aligned, so it holds an `i64`.
    unsafe { *result_out.cast::<i64>() = 42 };
}

#[test]
fn spawn_and_join_round_trips_a_known_result() {
    ensure_init();
    // SAFETY: `write_known_pattern` reads no captures and writes the 8-byte
    // result it is spawned with.
    let handle = unsafe { paco_rt_spawn(write_known_pattern, std::ptr::null(), 0, 8) };
    let mut result = [0u8; 8];
    // SAFETY: `handle` is live, and `result` has room for the 8 bytes the task
    // was spawned with.
    let status = unsafe { paco_rt_join(handle, result.as_mut_ptr(), 8, std::ptr::null_mut()) };
    assert_eq!(status, 0);
    assert_eq!(i64::from_ne_bytes(result), 42);
}

unsafe extern "C-unwind" fn double_capture(captures: *const u8, result_out: *mut u8) {
    // SAFETY: this thunk is spawned with 8 bytes of captures and an 8-byte
    // result, both in the runtime's 16-byte-aligned buffers.
    unsafe {
        let input = *captures.cast::<i64>();
        *result_out.cast::<i64>() = input * 2;
    }
}

#[test]
fn spawn_reads_its_captures_buffer() {
    ensure_init();
    let captures = 21i64.to_ne_bytes();
    // SAFETY: `captures` is 8 readable bytes, and `double_capture` reads those
    // 8 and writes the 8-byte result.
    let handle = unsafe { paco_rt_spawn(double_capture, captures.as_ptr(), 8, 8) };
    let mut result = [0u8; 8];
    // SAFETY: `handle` is live, and `result` has room for the 8 bytes the task
    // was spawned with.
    let status = unsafe { paco_rt_join(handle, result.as_mut_ptr(), 8, std::ptr::null_mut()) };
    assert_eq!(status, 0);
    assert_eq!(i64::from_ne_bytes(result), 42);
}

unsafe extern "C-unwind" fn panics(_captures: *const u8, _result_out: *mut u8) {
    panic!("intentional test panic");
}

#[test]
fn join_reports_a_panicking_task() {
    ensure_init();
    // SAFETY: `panics` reads no captures and has no result.
    let handle = unsafe { paco_rt_spawn(panics, std::ptr::null(), 0, 0) };
    // SAFETY: `handle` is live, and there is no result to write.
    let status = unsafe { paco_rt_join(handle, std::ptr::null_mut(), 0, std::ptr::null_mut()) };
    assert_eq!(status, 1);
}

#[test]
fn channel_sends_and_receives_a_fixed_size_blob() {
    ensure_init();
    let (sender, receiver) = make_channel(4);

    let value = 7i64.to_ne_bytes();
    // SAFETY: `sender` is live, and `value` is 8 readable bytes.
    let send_status = unsafe { paco_rt_send(sender, value.as_ptr()) };
    assert_eq!(send_status, 0);

    let mut received = [0u8; 8];
    // SAFETY: `receiver` is live, and `received` has room for 8 bytes.
    let recv_status = unsafe { paco_rt_recv(receiver, received.as_mut_ptr()) };
    assert_eq!(recv_status, 0);
    assert_eq!(i64::from_ne_bytes(received), 7);
}

#[test]
fn channel_send_and_recv_hand_off_between_a_spawned_task_and_the_caller() {
    ensure_init();
    let (sender, receiver) = make_channel(1);

    struct Captures {
        sender: *mut paco_runtime_ffi::SenderOpaque,
    }
    unsafe extern "C-unwind" fn producer(captures: *const u8, _result_out: *mut u8) {
        // SAFETY: the task is spawned with a byte copy of a `Captures`, in the
        // runtime's 16-byte-aligned captures buffer.
        let captures = unsafe { &*captures.cast::<Captures>() };
        let value = 99i64.to_ne_bytes();
        // SAFETY: the sender is never released, so it stays live; `value` is
        // 8 readable bytes.
        unsafe { paco_rt_send(captures.sender, value.as_ptr()) };
    }

    let captures = Captures { sender };
    // SAFETY: `captures` is `size_of::<Captures>()` readable bytes, all that
    // `producer` reads; it has no result.
    let handle =
        unsafe { paco_rt_spawn(producer, std::ptr::from_ref(&captures).cast(), std::mem::size_of::<Captures>(), 0) };

    let mut received = [0u8; 8];
    // SAFETY: `receiver` is live, and `received` has room for 8 bytes.
    let recv_status = unsafe { paco_rt_recv(receiver, received.as_mut_ptr()) };
    assert_eq!(recv_status, 0);
    assert_eq!(i64::from_ne_bytes(received), 99);

    // SAFETY: `handle` is live, and there is no result to write.
    unsafe { paco_rt_join(handle, std::ptr::null_mut(), 0, std::ptr::null_mut()) };
}

static CANCELLED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C-unwind" fn yields_three_values(_captures: *const u8, cancelled: i64) {
    if cancelled != 0 {
        CANCELLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    for value in [1i64, 2, 3] {
        let bytes = value.to_ne_bytes();
        // SAFETY: this thunk only ever runs under `paco_rt_generator_new`'s
        // coroutine, and `bytes` is 8 readable bytes.
        if unsafe { paco_rt_generator_yield(bytes.as_ptr(), 8) } != 0 {
            CANCELLED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return;
        }
    }
}

#[test]
fn generator_yields_the_expected_sequence_across_repeated_next_calls() {
    // SAFETY: `yields_three_values` reads no captures and hands its values
    // back through `paco_rt_generator_yield`.
    let handle = unsafe { paco_rt_generator_new(yields_three_values, std::ptr::null(), 0) };

    let mut values = Vec::new();
    loop {
        let mut out = [0u8; 8];
        // SAFETY: `handle` is live, and `out` has room for the 8-byte values.
        let status = unsafe { paco_rt_generator_next(handle, out.as_mut_ptr(), 8) };
        if status != 0 {
            break;
        }
        values.push(i64::from_ne_bytes(out));
    }

    assert_eq!(values, vec![1, 2, 3]);

    // Exhausted: every later call keeps returning 1, not panicking or
    // resuming a finished coroutine.
    let mut out = [0u8; 8];
    // SAFETY: as in the loop above.
    let status = unsafe { paco_rt_generator_next(handle, out.as_mut_ptr(), 8) };
    assert_eq!(status, 1);
}

#[test]
fn releasing_the_last_sender_closes_the_channel() {
    ensure_init();
    let (sender, receiver) = make_channel(2);
    let value = 5i64.to_ne_bytes();
    // SAFETY: `sender` is live, and one reference is added before each of the
    // two releases, so it stays live until the last one; `value` is 8
    // readable bytes.
    unsafe {
        paco_rt_sender_retain(sender);
        paco_rt_sender_release(sender);
        assert_eq!(paco_rt_send(sender, value.as_ptr()), 0);
        paco_rt_sender_release(sender);
    }

    let mut out = [0u8; 8];
    // SAFETY: `receiver` is live until it is released last, and `out` has
    // room for 8 bytes.
    unsafe {
        assert_eq!(paco_rt_recv(receiver, out.as_mut_ptr()), 0);
        assert_eq!(i64::from_ne_bytes(out), 5);
        assert_eq!(paco_rt_recv(receiver, out.as_mut_ptr()), 1);
        paco_rt_receiver_release(receiver);
    }
}

#[test]
fn releasing_a_join_handle_detaches_the_task_without_cancelling_it() {
    ensure_init();
    let (sender, receiver) = make_channel(1);

    unsafe extern "C-unwind" fn producer(captures: *const u8, _result_out: *mut u8) {
        // SAFETY: the task is spawned with a byte copy of the sender pointer,
        // in the runtime's 16-byte-aligned captures buffer, and it takes over
        // the test's only reference: the sender is live until released here.
        unsafe {
            let sender = *captures.cast::<*mut paco_runtime_ffi::SenderOpaque>();
            let value = 11i64.to_ne_bytes();
            paco_rt_send(sender, value.as_ptr());
            paco_rt_sender_release(sender);
        }
    }

    // SAFETY: `sender` is 8 readable bytes, all that `producer` reads; it has
    // no result, and `handle` is released once.
    unsafe {
        let handle = paco_rt_spawn(producer, std::ptr::from_ref(&sender).cast(), 8, 0);
        paco_rt_join_handle_release(handle);
    }

    let mut out = [0u8; 8];
    // SAFETY: `receiver` is live until it is released last, and `out` has
    // room for 8 bytes.
    unsafe {
        assert_eq!(paco_rt_recv(receiver, out.as_mut_ptr()), 0);
        assert_eq!(i64::from_ne_bytes(out), 11);
        assert_eq!(paco_rt_recv(receiver, out.as_mut_ptr()), 1);
        paco_rt_receiver_release(receiver);
    }
}

#[test]
fn releasing_an_unfinished_generator_resumes_it_cancelled() {
    let before = CANCELLED.load(std::sync::atomic::Ordering::SeqCst);
    let mut out = [0u8; 8];
    // SAFETY: `yields_three_values` reads no captures and yields through
    // `paco_rt_generator_yield`; `out` has room for its 8-byte values, and
    // each handle is released once, after its last use.
    unsafe {
        let suspended = paco_rt_generator_new(yields_three_values, std::ptr::null(), 0);
        assert_eq!(paco_rt_generator_next(suspended, out.as_mut_ptr(), 8), 0);
        paco_rt_generator_release(suspended);
        let unstarted = paco_rt_generator_new(yields_three_values, std::ptr::null(), 0);
        paco_rt_generator_release(unstarted);
    }
    assert_eq!(CANCELLED.load(std::sync::atomic::Ordering::SeqCst) - before, 2);
}

fn paco_str(text: &'static str) -> PacoStr {
    PacoStr { ptr: text.as_ptr(), len: text.len() as i64 }
}

fn run_child(test: &str) -> std::process::Output {
    std::process::Command::new(std::env::current_exe().expect("the test binary has a path"))
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PACO_PANIC_CHILD", "1")
        .output()
        .expect("the test binary runs again as a child")
}

/// Ends a child as `paco_rt_main` does once a compiled `main` returns
/// unwinding: with 101, if the panic was recorded with `message`.
fn exit_unwinding(message: &str) -> ! {
    let recorded = paco_runtime::take_unwinding();
    std::process::exit(if recorded.as_deref() == Some(message) { 101 } else { 1 })
}

#[test]
fn panic_flushes_stdout_reports_the_location_and_records_the_panic() {
    if std::env::var_os("PACO_PANIC_CHILD").is_some() {
        paco_print_int(7);
        let message = paco_str("boom");
        // SAFETY: `message` covers a live `&'static str`, and the file name is
        // a NUL-terminated literal.
        unsafe { paco_rt_panic(&message, c"input.paco".as_ptr(), 3, 5, 0, 0) };
        exit_unwinding("boom");
    }
    let output = run_child("panic_flushes_stdout_reports_the_location_and_records_the_panic");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(101), "{stderr}");
    assert!(stderr.contains("panic at input.paco:3:5: boom\n"), "{stderr}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("7\n"));
}

#[test]
fn bounds_panics_name_the_index_and_length() {
    if std::env::var_os("PACO_PANIC_CHILD").is_some() {
        // SAFETY: the file name is a NUL-terminated literal.
        unsafe { paco_rt_panic_bounds(5, 3, c"input.paco".as_ptr(), 4, 7, 0, 0) };
        exit_unwinding("index 5 out of bounds for length 3");
    }
    let output = run_child("bounds_panics_name_the_index_and_length");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(101), "{stderr}");
    assert!(stderr.contains("panic at input.paco:4:7: index 5 out of bounds for length 3\n"), "{stderr}");
}

unsafe extern "C-unwind" fn paco_panics(_captures: *const u8, _result_out: *mut u8) {
    let message = paco_str("task failed");
    // SAFETY: `message` covers a live `&'static str`, and the file name is a
    // NUL-terminated literal.
    unsafe { paco_rt_panic(&message, c"input.paco".as_ptr(), 1, 1, 0, 0) };
}

/// # Safety
/// `handle` must be a live handle of a task spawned with no result.
unsafe fn join_message(handle: *mut paco_runtime_ffi::JoinHandleOpaque) -> (i32, String) {
    let mut message = PacoStr { ptr: std::ptr::null(), len: 0 };
    // SAFETY: the caller guarantees `handle` is live and has no result to
    // write; `message` is a writable local.
    let status = unsafe { paco_rt_join(handle, std::ptr::null_mut(), 0, &mut message) };
    let text = if message.len > 0 {
        // SAFETY: a non-empty `message` is the string `paco_rt_join` just
        // wrote: `len` readable bytes at `ptr`.
        String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(message.ptr, message.len as usize) }).into_owned()
    } else {
        String::new()
    };
    (status, text)
}

#[test]
fn a_paco_panic_in_a_task_is_joined_as_an_error_with_its_message() {
    ensure_init();
    // SAFETY: `paco_panics` reads no captures and has no result, and each
    // handle goes straight to `join_message`.
    unsafe {
        let handle = paco_rt_spawn(paco_panics, std::ptr::null(), 0, 0);
        assert_eq!(join_message(handle), (1, "task failed".to_string()));
        let handle = paco_rt_spawn_blocking(paco_panics, std::ptr::null(), 0, 0);
        assert_eq!(join_message(handle), (1, "task failed".to_string()));
    }
}

#[test]
fn tcp_connect_round_trips_ipv6_loopback() {
    ensure_init();
    let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else {
        eprintln!("skipped: no IPv6 loopback on this host");
        return;
    };
    let port = listener.local_addr().expect("a bound listener has an address").port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the Paco side should connect");
        let mut request = [0u8; 4];
        std::io::Read::read_exact(&mut stream, &mut request).expect("read the request");
        assert_eq!(&request, b"ping");
        std::io::Write::write_all(&mut stream, b"pong").expect("write the reply");
    });

    let host_text = b"::1";
    let host = PacoStr { ptr: host_text.as_ptr(), len: host_text.len() as i64 };
    let mut connected = [0u64; 2];
    // SAFETY: `host` points to live bytes, and `connected` is the 16-byte
    // payload slot of a `Result<TcpStream, i64>`.
    let status = unsafe { paco_rt_tcp_connect(&host, i64::from(port), connected.as_mut_ptr().cast()) };
    assert_eq!(status, 1, "connect should succeed");
    // SAFETY: a success payload holds the `Arc` pointer `connect` wrote.
    let handle = unsafe { *connected.as_ptr().cast::<*const paco_runtime_ffi::StreamOpaque>() };

    let request = PacoStr { ptr: b"ping".as_ptr(), len: 4 };
    let mut written = [0u64; 2];
    // SAFETY: `handle` is live, `request` is valid, and `written` is a
    // writable `Result<(), i64>` payload.
    let status = unsafe { paco_rt_tcp_write(&handle, &request, written.as_mut_ptr().cast()) };
    assert_eq!(status, 1, "write should succeed");

    let mut reply = Vec::new();
    while reply.len() < 4 {
        let mut read = [0u64; 2];
        // SAFETY: `handle` is live, and `read` is a writable
        // `Result<[]byte, i64>` payload.
        let status = unsafe { paco_rt_tcp_read(&handle, 4, read.as_mut_ptr().cast()) };
        assert_eq!(status, 1, "read should succeed");
        // SAFETY: a success payload holds the `PacoStr` `read` wrote.
        let bytes = unsafe { *read.as_ptr().cast::<PacoStr>() };
        assert!(bytes.len > 0, "the peer should not close before replying");
        // SAFETY: `len` readable bytes at `ptr` belong to the `[]byte` the
        // runtime just returned.
        reply.extend_from_slice(unsafe { std::slice::from_raw_parts(bytes.ptr, bytes.len as usize) });
    }
    assert_eq!(&reply, b"pong");

    // SAFETY: the handle came from `connect` and is released exactly once.
    unsafe { paco_rt_tcp_stream_release(handle.cast_mut()) };
    server.join().expect("the server thread should finish");
}
