use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, path::PathBuf};

use clap::Parser;
use paco_driver::{Cli, DriverOutput, run};

const EXAMPLE_PATH: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/conformance/programs/http_server/input.paco");

/// Task 5.1: the checked-in example parses and type-checks with `paco check`.
#[test]
fn check_accepts_the_http_server_example() {
    let cli = Cli::try_parse_from(["paco", "check", EXAMPLE_PATH]).unwrap();

    let output = run(cli).unwrap();

    assert_eq!(output, DriverOutput { stdout: String::new(), stderr: String::new() });
}

const RESPONSE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";

/// How long a client waits for the server's response before the test fails.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Task 5.2: build a bounded variant of the same `accept` → `spawn` →
/// `read`/`write` pattern, run it, and prove concurrent connections do not
/// block each other. A slow client connects first and sends nothing; a fast
/// client connects second, sends its request and must read its whole
/// response. Only then does the slow client send its own. A server blocked
/// on the slow socket read would never accept the fast connection, so the
/// fast read fails on its timeout: the M:N scheduler must suspend only the
/// task blocked on the slow socket, not the whole server. The program is
/// built before the server starts, so `connect_with_retry`'s deadline covers
/// start-up and not compiling and linking. Uses a fixed port, chosen to be
/// unlikely to collide: the program's stdout is read only once it exits, so
/// the test cannot learn an OS-assigned port while the server runs.
#[test]
fn run_http_server_handles_a_slow_and_a_fast_connection_concurrently() {
    let source = r#"
fn respond(stream: TcpStream) {
    let request = stream.read(4096);
    stream.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
}

fn main() {
    let listener = tcp_listen(58417);
    let first = listener.accept();
    let h1 = spawn respond(first);
    let second = listener.accept();
    let h2 = spawn respond(second);
    h1.join();
    h2.join();
}
"#;
    let file = write_temp_paco("http_server_concurrency", source);
    let cli = Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap();
    run(cli).unwrap();
    let binary = file.with_extension(std::env::consts::EXE_EXTENSION);
    let server = Command::new(&binary).stdout(Stdio::piped()).spawn().expect("the built server should start");

    let mut slow = connect_with_retry(58417);
    let mut fast = connect_with_retry(58417);

    fast.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!(read_response(&mut fast), RESPONSE);

    slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!(read_response(&mut slow), RESPONSE);

    let output = server.wait_with_output().unwrap();
    let _ = fs::remove_file(&binary);
    assert!(output.status.success(), "the server exited with {}", output.status);
    assert!(String::from_utf8_lossy(&output.stdout).contains("LISTENING 58417"));
}

/// Reads one whole `RESPONSE` from `stream`. The server never closes a
/// connection before it exits, so the read stops at the response's length
/// rather than at end of stream.
fn read_response(stream: &mut TcpStream) -> String {
    stream.set_read_timeout(Some(READ_TIMEOUT)).expect("a non-zero read timeout should be accepted");
    let mut response = String::new();
    stream
        .take(RESPONSE.len() as u64)
        .read_to_string(&mut response)
        .unwrap_or_else(|error| panic!("no whole response within {READ_TIMEOUT:?}: {error}"));
    response
}

fn connect_with_retry(port: u16) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => return stream,
            Err(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("could not connect to the test server: {error}"),
        }
    }
}

fn write_temp_paco(name: &str, source: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("paco_http_server_{}_{}_{}.paco", name, std::process::id(), monotonic_suffix()));
    fs::write(&path, source).expect("test source should be writable");
    path
}

fn monotonic_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock should be after the Unix epoch")
        .as_nanos()
}
