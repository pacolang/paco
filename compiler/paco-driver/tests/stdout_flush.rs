use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use clap::Parser;
use paco_driver::{Cli, run};

/// `tx` is used after `recv`, so it stays open and `main` blocks for good.
const SOURCE: &str = r#"
fn main() {
    let (tx, rx) = channel<i64>(capacity: 1);
    print("ready");
    let received = rx.recv();
    tx.close();
}
"#;

/// A program that prints and then waits has its output on the pipe while it
/// waits: the runtime flushes stdout before blocking, not only when `main`
/// returns (#188).
#[test]
fn a_program_blocked_on_a_channel_has_already_written_its_output() {
    let dir = tempfile::tempdir().expect("temp dir should be creatable");
    let file = dir.path().join("main.paco");
    std::fs::write(&file, SOURCE).expect("test source should be writable");
    run(Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap()).unwrap();

    let mut child = Command::new(file.with_extension(std::env::consts::EXE_EXTENSION))
        .stdout(Stdio::piped())
        .spawn()
        .expect("compiled binary should start");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let line = rx.recv_timeout(Duration::from_secs(10));
    let still_running = child.try_wait().expect("child status should be readable").is_none();
    child.kill().expect("child should be killable");
    let _ = child.wait();

    assert_eq!(line.as_deref(), Ok("ready\n"));
    assert!(still_running, "the program should still be blocked on its channel");
}
