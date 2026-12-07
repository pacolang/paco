use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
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

/// How long a client waits for the server before the test fails.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Task 5.2: build a bounded variant of the same `accept` → `spawn` →
/// `read`/`write` pattern, run it, and prove concurrent connections do not
/// block each other. A slow client connects first and sends nothing; a fast
/// client connects second, sends its request and must read its whole
/// response. Only then does the slow client send its own. A server blocked
/// on the slow socket read would never accept the fast connection, so the
/// fast read fails on its timeout: the M:N scheduler must suspend only the
/// task blocked on the slow socket, not the whole server. The program is
/// built before the server starts, so the port it prints is the only wait.
#[test]
fn run_http_server_handles_a_slow_and_a_fast_connection_concurrently() {
    let source = r#"
use stdlib::io;
use stdlib::net;

fn respond(stream: net::Stream) {
    match stream.read(4096) {
        Ok(_) => {},
        Err(e) => io::print_err(e.message),
    }
    match stream.write_string(&"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK") {
        Ok(_) => {},
        Err(e) => io::print_err(e.message),
    }
}

fn main() {
    let listener = net::listen(0).expect("port 0 should find a free port");
    print(listener.port());
    let first = listener.accept().expect("the first connection");
    let h1 = spawn respond(first);
    let second = listener.accept().expect("the second connection");
    let h2 = spawn respond(second);
    let _ = h1.join();
    let _ = h2.join();
}
"#;
    let binary = build("http_server_concurrency", source);
    let (server, port, rest) = start(&binary);

    let mut slow = connect(port);
    let mut fast = connect(port);

    fast.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!(read_exactly(&mut fast, RESPONSE.len()), RESPONSE);

    slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    assert_eq!(read_exactly(&mut slow, RESPONSE.len()), RESPONSE);

    let output = finish(server, rest);
    let _ = fs::remove_file(&binary);
    assert_eq!(output, "");
}

/// `read_string` finishes a character a read cut in two and reports bytes
/// that aren't UTF-8 as an error, `read` returns bytes, and writing to a
/// client that hung up is an error the server handles: nothing panics, and
/// the only output is what the program prints itself.
#[test]
fn run_stream_reads_text_and_bytes_and_reports_errors_as_values() {
    let source = r#"
use stdlib::net;

fn read_all(stream: &net::Stream) -> string {
    let mut text = "";
    loop {
        match stream.read_string(4096) {
            Ok(chunk) => {
                if chunk == "" {
                    return text;
                }
                text = text + chunk;
            }
            Err(e) => match e.kind {
                net::ErrorKind::InvalidData => return text + "<invalid data>",
                _ => return text + "<" + e.message + ">",
            },
        }
    }
}

fn main() {
    let listener = net::listen(0).expect("port 0 should find a free port");
    print(listener.port());

    let split = listener.accept().expect("the split-character connection");
    print(read_all(&split));

    let invalid = listener.accept().expect("the invalid-data connection");
    print(read_all(&invalid));

    let raw = listener.accept().expect("the bytes connection");
    match raw.read(2) {
        Ok(bytes) => print(bytes.len()),
        Err(e) => print(e.message),
    }
    match raw.write_string(&"bye") {
        Ok(_) => print("wrote"),
        Err(e) => print(e.message),
    }

    let gone = listener.accept().expect("the hung-up connection");
    let mut writes = 0;
    let mut failed = false;
    while !failed && writes < 100000 {
        match gone.write_string(&"x") {
            Ok(_) => writes = writes + 1,
            Err(_) => failed = true,
        }
    }
    print(failed);
}
"#;
    let binary = build("stream_text_bytes_errors", source);
    let (server, port, rest) = start(&binary);

    let mut split = connect(port);
    split.set_nodelay(true).unwrap();
    split.write_all(&[0xC3]).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    split.write_all(&[0xA9, b'x']).unwrap();
    drop(split);

    let mut invalid = connect(port);
    invalid.write_all(&[b'a', 0xFF, b'b']).unwrap();
    drop(invalid);

    let mut raw = connect(port);
    raw.write_all(b"hello").unwrap();
    assert_eq!(read_exactly(&mut raw, 3), "bye");

    drop(connect(port));

    let output = finish(server, rest);
    let _ = fs::remove_file(&binary);
    assert_eq!(output, "éx\na<invalid data>\n2\nwrote\ntrue\n");
}

/// Builds `source` into a binary, so a test's timeouts don't cover compiling.
fn build(name: &str, source: &str) -> PathBuf {
    let file = write_temp_paco(name, source);
    let cli =
        Cli::try_parse_from(["paco", "build", file.to_str().expect("a UTF-8 temp path")]).expect("valid arguments");
    run(cli).expect("the program should build");
    file.with_extension(std::env::consts::EXE_EXTENSION)
}

/// Starts the server and reads the port it prints first. The rest of its
/// stdout is collected on a thread, so the pipe stays open until it exits.
fn start(binary: &Path) -> (Child, u16, JoinHandle<String>) {
    let mut server = Command::new(binary).stdout(Stdio::piped()).spawn().expect("the built server should start");
    let stdout = server.stdout.take().expect("stdout is piped");
    let (first_line, port_line) = mpsc::channel();
    let rest = std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        let _ = stdout.read_line(&mut line);
        let _ = first_line.send(line);
        let mut rest = String::new();
        let _ = stdout.read_to_string(&mut rest);
        rest
    });
    let line = port_line.recv_timeout(READ_TIMEOUT).expect("the server should print its port");
    let port = line.trim().parse().unwrap_or_else(|_| panic!("the server's first line is not a port: {line:?}"));
    (server, port, rest)
}

/// Waits for the server to exit successfully and returns the rest of its
/// stdout.
fn finish(mut server: Child, rest: JoinHandle<String>) -> String {
    let status = server.wait().expect("the server should be waitable");
    assert!(status.success(), "the server exited with {status}");
    rest.join().expect("the stdout reader should not panic")
}

/// Reads `len` bytes as text. The server never closes a connection before
/// it exits, so the read stops at the length rather than at end of stream.
fn read_exactly(stream: &mut TcpStream, len: usize) -> String {
    stream.set_read_timeout(Some(READ_TIMEOUT)).expect("a non-zero read timeout should be accepted");
    let mut response = String::new();
    stream
        .take(len as u64)
        .read_to_string(&mut response)
        .unwrap_or_else(|error| panic!("no whole response within {READ_TIMEOUT:?}: {error}"));
    response
}

fn connect(port: u16) -> TcpStream {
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
