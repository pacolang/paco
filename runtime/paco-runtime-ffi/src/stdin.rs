//! Reading the process's standard input. On Unix a read from a pipe, socket
//! or terminal first waits for it to be readable, which suspends the calling
//! task instead of blocking its worker; elsewhere the read blocks.

use std::io::Read;
use std::sync::Mutex;

use crate::helpers::{PacoStr, write_owned_str};
use crate::os_error::{INVALID_UTF8, code_of};

/// Bytes read from stdin past the last line `paco_stdin_read_line` returned.
/// It is never locked across a read, which may suspend the task.
static PENDING: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// Above `Stdin`'s own 8 KiB buffer, so every read bypasses it: bytes held
/// there would be invisible to the poller.
const CHUNK: usize = 64 * 1024;

fn pending() -> std::sync::MutexGuard<'static, Vec<u8>> {
    PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether stdin is a pipe, socket or terminal, the inputs a read can wait
/// on. A regular file or `/dev/null` never blocks, epoll rejects them, and
/// kqueue would never report a file read to its end as readable.
#[cfg(unix)]
fn stdin_can_block(stdin: &std::io::Stdin) -> bool {
    use std::io::IsTerminal;
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;
    static CAN_BLOCK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN_BLOCK.get_or_init(|| {
        let metadata = stdin.as_fd().try_clone_to_owned().map(std::fs::File::from).and_then(|file| file.metadata());
        stdin.is_terminal()
            || metadata.is_ok_and(|metadata| metadata.file_type().is_fifo() || metadata.file_type().is_socket())
    })
}

/// Reads what stdin has next into `buf`; 0 at the end of input.
fn read_stdin(buf: &mut [u8]) -> std::io::Result<usize> {
    let stdin = std::io::stdin();
    #[cfg(unix)]
    if stdin_can_block(&stdin) {
        use std::os::fd::AsFd;
        // A failed wait (the descriptor already registered by another
        // reader) just reads.
        let _ = crate::runtime().wait_fd(stdin.as_fd(), paco_runtime::Interest::Readable);
    }
    loop {
        match stdin.lock().read(buf) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

/// The rest of stdin.
fn read_all() -> std::io::Result<Vec<u8>> {
    let mut all = std::mem::take(&mut *pending());
    let mut chunk = vec![0; CHUNK];
    loop {
        match read_stdin(&mut chunk)? {
            0 => return Ok(all),
            read => all.extend_from_slice(&chunk[..read]),
        }
    }
}

/// The next line of stdin with its `\n`, the last one also when the input
/// doesn't end in `\n`; empty at the end of input.
fn read_line() -> std::io::Result<Vec<u8>> {
    let mut line = {
        let mut pending = pending();
        if let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
            return Ok(pending.drain(..=end).collect());
        }
        std::mem::take(&mut *pending)
    };
    let mut chunk = vec![0; CHUNK];
    loop {
        let read = read_stdin(&mut chunk)?;
        if read == 0 {
            return Ok(line);
        }
        let chunk = &chunk[..read];
        match chunk.iter().position(|&byte| byte == b'\n') {
            Some(end) => {
                line.extend_from_slice(&chunk[..=end]);
                pending().extend_from_slice(&chunk[end + 1..]);
                return Ok(line);
            }
            None => line.extend_from_slice(chunk),
        }
    }
}

/// Reads the rest of stdin into `out`. Returns 0, or `INVALID_UTF8` when the
/// input isn't UTF-8, or the OS error when reading fails.
///
/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_stdin_read_to_string(out: *mut PacoStr) -> i32 {
    match read_all() {
        Ok(bytes) if std::str::from_utf8(&bytes).is_ok() => {
            // SAFETY: the caller guarantees `out` points to writable `PacoStr`
            // storage, which nothing else refers to during this call.
            write_owned_str(unsafe { &mut *out }, &bytes);
            0
        }
        Ok(_) => INVALID_UTF8 as i32,
        Err(error) => code_of(&error) as i32,
    }
}

/// Reads the next line of stdin into `out`, ending in exactly one `\n`: a
/// `\r\n` becomes `\n`, and a last line without one gets it. At the end of
/// input `out` is the empty string. Returns 0, or `INVALID_UTF8` when the
/// line isn't UTF-8, or the OS error when reading fails.
///
/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_stdin_read_line(out: *mut PacoStr) -> i32 {
    let mut line = match read_line() {
        Ok(line) => line,
        Err(error) => return code_of(&error) as i32,
    };
    if !line.is_empty() {
        let terminator = if line.ends_with(b"\r\n") { 2 } else { usize::from(line.ends_with(b"\n")) };
        line.truncate(line.len() - terminator);
        line.push(b'\n');
    }
    if std::str::from_utf8(&line).is_err() {
        return INVALID_UTF8 as i32;
    }
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_owned_str(unsafe { &mut *out }, &line);
    0
}
