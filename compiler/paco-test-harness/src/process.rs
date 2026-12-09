//! Running a compiler or a compiled program under a deadline.
//!
//! A case that hangs must fail the run instead of blocking it, and a program
//! that spawns helpers must not leave them behind. The child therefore runs in
//! its own process group (Unix) or is killed as a tree (`taskkill /T` on
//! Windows), and its standard output and error are drained by two threads
//! while this thread waits: a child that fills a pipe must not block and then
//! be reported as a hang.

use std::io::{self, Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// What a child produced, and whether the deadline ended it.
#[derive(Debug)]
pub struct ProcessResult {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub status: ExitStatus,
    pub timed_out: bool,
}

impl ProcessResult {
    /// The exit status, or `None` when a signal ended the program.
    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }

    /// The signal that ended the program, on Unix; `None` elsewhere or on a
    /// normal exit.
    pub fn signal(&self) -> Option<i32> {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            self.status.signal()
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

/// The number of a POSIX signal by name, or `None` on a host without POSIX
/// signals.
pub fn signal_number(name: &str) -> Option<i32> {
    #[cfg(unix)]
    {
        Some(match name {
            "SIGABRT" => libc::SIGABRT,
            "SIGBUS" => libc::SIGBUS,
            "SIGFPE" => libc::SIGFPE,
            "SIGILL" => libc::SIGILL,
            "SIGKILL" => libc::SIGKILL,
            "SIGPIPE" => libc::SIGPIPE,
            "SIGSEGV" => libc::SIGSEGV,
            "SIGTERM" => libc::SIGTERM,
            "SIGTRAP" => libc::SIGTRAP,
            _ => return None,
        })
    }
    #[cfg(not(unix))]
    {
        let _ = name;
        None
    }
}

/// Runs `command` with `stdin` piped in, killing it after `timeout`.
///
/// `command`'s stdin, stdout and stderr are redirected; anything else (the
/// working directory, the environment, program arguments) is left to the
/// caller.
pub fn run_with_timeout(command: &mut Command, stdin: &[u8], timeout: Duration) -> io::Result<ProcessResult> {
    // A separate process group is what makes the deadline cover everything the
    // child started, not only the child itself.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let pid = child.id();
    let mut pipe = child.stdin.take().expect("stdin was just piped");
    let input = stdin.to_vec();
    let writer = std::thread::spawn(move || {
        // A program may exit without reading all of its input: the write
        // failing then is not an error.
        let _ = pipe.write_all(&input);
    });
    let mut stdout = child.stdout.take().expect("stdout was just piped");
    let mut stderr = child.stderr.take().expect("stderr was just piped");
    let stdout_reader = std::thread::spawn(move || read_all(&mut stdout));
    let stderr_reader = std::thread::spawn(move || read_all(&mut stderr));

    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        match child.try_wait()? {
            Some(status) => break (status, false),
            None if Instant::now() >= deadline => {
                kill_tree(pid);
                let _ = child.kill();
                break (child.wait()?, true);
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    // The writers finish when the pipes close; a child tree that ignored the
    // kill is the only way these joins can wait, and the group kill above
    // already covered that tree.
    let _ = writer.join();
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(ProcessResult { stdout, stderr, status, timed_out })
}

fn read_all(reader: &mut impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = reader.read_to_end(&mut bytes);
    bytes
}

#[cfg(unix)]
fn kill_tree(pid: u32) {
    // A negative pid names the process group `process_group(0)` created.
    // SAFETY: `pid` is the child this process just spawned, a negative pid
    // addresses its process group, and SIGKILL cannot be blocked.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_quick_program_returns_its_output_and_status() {
        let mut command = shell("printf hello; printf world >&2; exit 3");
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(10)).unwrap();
        assert_eq!(result.stdout, b"hello");
        assert_eq!(result.stderr, b"world");
        assert_eq!(result.code(), Some(3));
        assert!(!result.timed_out);
    }

    #[cfg(windows)]
    #[test]
    fn a_quick_program_returns_its_output_and_status() {
        let mut command = Command::new("cmd");
        command.args(["/C", "echo hello& exit /b 3"]);
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(10)).unwrap();
        assert_eq!(result.stdout, b"hello\r\n");
        assert_eq!(result.code(), Some(3));
        assert!(!result.timed_out);
    }

    #[cfg(unix)]
    #[test]
    fn output_larger_than_a_pipe_does_not_block() {
        let mut command = shell("head -c 1048576 /dev/zero | tr '\\0' x; exit 0");
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(10)).unwrap();
        assert_eq!(result.stdout.len(), 1_048_576);
        assert_eq!(result.code(), Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn stderr_larger_than_a_pipe_does_not_block() {
        let mut command = shell("head -c 1048576 /dev/zero | tr '\\0' x >&2; exit 0");
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(10)).unwrap();
        assert_eq!(result.stderr.len(), 1_048_576);
        assert_eq!(result.code(), Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_hanging_program_is_killed_at_the_deadline() {
        let mut command = shell("sleep 30");
        let started = Instant::now();
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(1)).unwrap();
        assert!(result.timed_out, "the deadline must end the program");
        assert!(started.elapsed() < Duration::from_secs(5), "the deadline must be enforced promptly");
    }

    #[cfg(windows)]
    #[test]
    fn a_hanging_program_is_killed_at_the_deadline() {
        let mut command = Command::new("cmd");
        command.args(["/C", "ping -n 30 127.0.0.1 >nul"]);
        let started = Instant::now();
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(1)).unwrap();
        assert!(result.timed_out, "the deadline must end the program");
        assert!(started.elapsed() < Duration::from_secs(5), "the deadline must be enforced promptly");
    }

    #[cfg(unix)]
    #[test]
    fn stdin_is_delivered() {
        let mut command = shell("cat");
        let result = run_with_timeout(&mut command, b"line\n", Duration::from_secs(10)).unwrap();
        assert_eq!(result.stdout, b"line\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_ends_the_program() {
        let mut command = shell("kill -ABRT $$");
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(10)).unwrap();
        assert_eq!(result.signal(), Some(libc::SIGABRT));
        assert_eq!(result.code(), None);
        assert_eq!(signal_number("SIGABRT"), Some(libc::SIGABRT));
        assert_eq!(signal_number("SIGNOPE"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_deadline_kills_a_child_the_program_started() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let mut command = shell(&format!("sleep 30 & echo $! > '{}'; wait", pid_file.display()));
        let result = run_with_timeout(&mut command, b"", Duration::from_secs(1)).unwrap();
        assert!(result.timed_out);
        let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        // The kill is asynchronous for a grandchild: its parent (the shell)
        // is gone, so init reaps it. A zombie is already dead, but `kill(0)`
        // still sees it; wait for the process to leave the process table.
        let deadline = Instant::now() + Duration::from_secs(2);
        while process_is_running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_is_running(pid), "the program's child {pid} outlived the deadline");
    }

    /// Whether `pid` is a running process rather than absent or a zombie.
    #[cfg(unix)]
    fn process_is_running(pid: i32) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
            // `pid (name) state ...`: the state follows the parenthesised name.
            stat.rsplit_once(") ").and_then(|(_, rest)| rest.chars().next()).is_some_and(|state| state != 'Z')
        }
        #[cfg(not(target_os = "linux"))]
        {
            std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().ok().is_some_and(
                |output| {
                    let state = String::from_utf8_lossy(&output.stdout);
                    !state.trim().is_empty() && !state.trim_start().starts_with('Z')
                },
            )
        }
    }

    /// A `sh` command; the Windows tests above use `cmd` directly.
    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }
}
