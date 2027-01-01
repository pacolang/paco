use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paco_runtime::{Runtime, spawn};

#[test]
fn a_task_blocked_on_a_socket_read_resumes_when_data_arrives() {
    let runtime = Arc::new(Runtime::new(2));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let runtime_for_task = runtime.clone();
    let server = spawn(&runtime, move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut buf = [0u8; 5];
        loop {
            match (&stream).read(&mut buf) {
                Ok(n) => return (buf, n),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    runtime_for_task.wait_readable(&stream).unwrap();
                }
                Err(e) => panic!("read failed: {e}"),
            }
        }
    });

    std::thread::sleep(Duration::from_millis(50));
    let mut client = TcpStream::connect(addr).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let sent_at = Instant::now();
    client.write_all(b"hello").unwrap();

    let (buf, n) = server.join().unwrap();
    let elapsed = sent_at.elapsed();
    assert_eq!(&buf[..n], b"hello");
    // resumed promptly on arrival, not via a slow poll loop
    assert!(elapsed < Duration::from_millis(100), "{elapsed:?}");
}

/// Each wait is asked for while the poll thread, woken by the one before, goes
/// back to sleep, and no timer or other socket wakes it again.
#[test]
fn a_wait_asked_for_as_the_poller_goes_to_sleep_still_ends() {
    const ROUNDS: usize = 20_000;
    let runtime = Arc::new(Runtime::new(2));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (far, _) = listener.accept().unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    for (stream, opens) in [(near, true), (far, false)] {
        stream.set_nonblocking(true).unwrap();
        stream.set_nodelay(true).unwrap();
        let (task_runtime, done) = (runtime.clone(), done.clone());
        spawn(&runtime, move || {
            let mut byte = [0u8];
            for round in 0..ROUNDS {
                if opens || round > 0 {
                    (&stream).write_all(&byte).unwrap();
                }
                // From nothing to a few microseconds, so the wait is asked
                // for at each step of the poll thread.
                for _ in 0..round % 64 * 16 {
                    std::hint::spin_loop();
                }
                while let Err(error) = (&stream).read(&mut byte) {
                    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock, "read failed: {error}");
                    task_runtime.wait_readable(&stream).unwrap();
                }
            }
            // The other side still waits for the last byte.
            if !opens {
                (&stream).write_all(&byte).unwrap();
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..2 {
        finished.recv_timeout(Duration::from_secs(45)).expect("a wait for a socket never ended");
    }
}
