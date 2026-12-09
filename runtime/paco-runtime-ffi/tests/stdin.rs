//! Reading stdin needs the process's own stdin and an initialized runtime,
//! so each test re-runs this binary as a child (the pattern `exit.rs` uses)
//! with its input on stdin, through a pipe or from a regular file, and the
//! child reports what each read returned on stderr (stdout carries the test
//! harness's own lines).

use std::io::Write;
use std::process::{Command, Stdio};

use paco_runtime_ffi::{PacoStr, paco_free, paco_rt_init, paco_stdin_read_line, paco_stdin_read_to_string};

/// One read: its status, then the string it wrote, which is freed.
fn read(entry: unsafe extern "C" fn(*mut PacoStr) -> i32) -> String {
    let mut out = PacoStr { ptr: std::ptr::null(), len: 0 };
    // SAFETY: `out` is a writable local.
    if unsafe { entry(&mut out) } != 0 {
        return "failed".to_string();
    }
    // SAFETY: a successful read leaves `out` a live runtime string of `len`
    // bytes, freed once here.
    unsafe {
        let text = String::from_utf8_lossy(std::slice::from_raw_parts(out.ptr, out.len as usize)).into_owned();
        paco_free(out.ptr.cast_mut().cast());
        format!("{text:?}")
    }
}

/// A file under the temp directory, removed when dropped: when the test
/// returns and when a panic unwinds through it.
struct ScratchFile(std::path::PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Runs `test` as a child with `input` on stdin; returns what it printed.
fn run_child(test: &str, input: &[u8], from_file: bool) -> String {
    let mut command = Command::new(std::env::current_exe().expect("the test binary has a path"));
    command.args(["--exact", test, "--nocapture", "--test-threads=1"]).env("PACO_STDIN_CHILD", "1");
    let output = if from_file {
        let path = ScratchFile(std::env::temp_dir().join(format!("paco-stdin-{}-{test}", std::process::id())));
        std::fs::write(&path.0, input).expect("the input file is writable");
        let file = std::fs::File::open(&path.0).expect("the input file was just written");
        command.stdin(file).output().expect("the test binary runs again as a child")
    } else {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the test binary runs again as a child");
        child.stdin.take().expect("stdin was just piped").write_all(input).expect("the child takes its input");
        child.wait_with_output().expect("the child runs to the end")
    };
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stderr)
        .expect("the child reports in UTF-8")
        .lines()
        .filter(|line| line.starts_with("read "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn child() -> bool {
    let child = std::env::var_os("PACO_STDIN_CHILD").is_some();
    if child {
        paco_rt_init();
    }
    child
}

#[test]
fn lines_end_in_one_newline_until_the_empty_string_at_the_end_of_input() {
    let name = "lines_end_in_one_newline_until_the_empty_string_at_the_end_of_input";
    if child() {
        for _ in 0..6 {
            eprintln!("read {}", read(paco_stdin_read_line));
        }
        return;
    }
    let expected = r#"read "one\n"
read "\n"
read "olá\n"
read "last\r\n"
read ""
read """#;
    for from_file in [false, true] {
        assert_eq!(run_child(name, "one\r\n\nolá\nlast\r".as_bytes(), from_file), expected);
    }
}

#[test]
fn reading_the_rest_takes_what_reading_a_line_left() {
    let name = "reading_the_rest_takes_what_reading_a_line_left";
    if child() {
        eprintln!("read {}", read(paco_stdin_read_line));
        eprintln!("read {}", read(paco_stdin_read_to_string));
        eprintln!("read {}", read(paco_stdin_read_to_string));
        eprintln!("read {}", read(paco_stdin_read_line));
        return;
    }
    let expected = "read \"first\\n\"\nread \"second\\nthird\"\nread \"\"\nread \"\"";
    for from_file in [false, true] {
        assert_eq!(run_child(name, b"first\nsecond\nthird", from_file), expected);
    }
}

#[test]
fn input_that_is_not_utf8_fails_the_read() {
    let name = "input_that_is_not_utf8_fails_the_read";
    if child() {
        eprintln!("read {}", read(paco_stdin_read_line));
        eprintln!("read {}", read(paco_stdin_read_line));
        eprintln!("read {}", read(paco_stdin_read_line));
        return;
    }
    assert_eq!(run_child(name, b"ok\n\xFF\n", false), "read \"ok\\n\"\nread failed\nread \"\"");
}
