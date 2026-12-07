//! The TCP intrinsics behind `stdlib::net`. A fallible one returns 1 and
//! writes its value where the caller's `Result<T, i64>` keeps its payload,
//! or returns 0 and writes an error code there: both variants put their one
//! field at the same offset. A positive code is the OS error number; the
//! negative ones are listed below. `paco_rt_net_error_kind` and
//! `paco_rt_net_error_message` turn a code back into a kind and a message.

use std::ffi::c_void;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use crate::helpers::{PacoStr, write_str};

pub struct ListenerOpaque {
    listener: TcpListener,
    port: u16,
}

pub struct StreamOpaque {
    stream: TcpStream,
    /// The start of a character a `read_string` read only part of.
    pending: Mutex<Vec<u8>>,
}

const INVALID_PORT: i64 = -1;
const INVALID_UTF8: i64 = -2;
const NEGATIVE_LENGTH: i64 = -3;
const WRITE_ZERO: i64 = -4;
/// An error with no OS error number is `KIND_BASE - kind_index(kind)`.
const KIND_BASE: i64 = -100;

/// `stdlib::net::ErrorKind`'s variants, in order. Keep the two in step.
const KINDS: [ErrorKind; 13] = [
    ErrorKind::AddrInUse,
    ErrorKind::AddrNotAvailable,
    ErrorKind::PermissionDenied,
    ErrorKind::ConnectionRefused,
    ErrorKind::ConnectionReset,
    ErrorKind::ConnectionAborted,
    ErrorKind::NotConnected,
    ErrorKind::BrokenPipe,
    ErrorKind::TimedOut,
    ErrorKind::InvalidInput,
    ErrorKind::InvalidData,
    ErrorKind::UnexpectedEof,
    ErrorKind::Other,
];

fn kind_index(kind: ErrorKind) -> i64 {
    KINDS.iter().position(|known| *known == kind).unwrap_or(KINDS.len() - 1) as i64
}

fn code_of(error: &io::Error) -> i64 {
    error.raw_os_error().map_or_else(|| KIND_BASE - kind_index(error.kind()), i64::from)
}

/// Runs `attempt` until it stops failing with `WouldBlock`, suspending only
/// the calling task while `wait` says the socket isn't ready.
fn retry<T>(mut attempt: impl FnMut() -> io::Result<T>, wait: impl Fn() -> io::Result<()>) -> Result<T, i64> {
    loop {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => wait().map_err(|error| code_of(&error))?,
            Err(error) => return Err(code_of(&error)),
        }
    }
}

/// # Safety
/// `out` must point to the payload of a writable `Result<T, i64>`.
unsafe fn finish<T>(result: Result<T, i64>, out: *mut c_void) -> i32 {
    match result {
        Ok(value) => {
            // SAFETY: the caller guarantees `out` is the payload of a
            // writable `Result<T, i64>`, which has room for a `T`.
            unsafe { out.cast::<T>().write(value) };
            1
        }
        Err(code) => {
            // SAFETY: as above; the payload also has room for the `i64`.
            unsafe { out.cast::<i64>().write(code) };
            0
        }
    }
}

fn paco_bytes(bytes: &[u8]) -> PacoStr {
    let mut out = PacoStr { ptr: std::ptr::null(), len: 0 };
    write_str(&mut out, bytes);
    out
}

/// Listens on every interface at `port`; 0 lets the OS pick a free port.
///
/// # Safety
/// `out` must point to the payload of a writable `Result<TcpListener, i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_listen(port: i64, out: *mut c_void) -> i32 {
    let listen = || -> Result<*const ListenerOpaque, i64> {
        let port = u16::try_from(port).map_err(|_| INVALID_PORT)?;
        let bind = || -> io::Result<*const ListenerOpaque> {
            let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))?;
            listener.set_nonblocking(true)?;
            let port = listener.local_addr()?.port();
            Ok(Arc::into_raw(Arc::new(ListenerOpaque { listener, port })))
        };
        bind().map_err(|error| code_of(&error))
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(listen(), out) }
}

/// The port the listener is bound to.
///
/// # Safety
/// `listener` must point to a live listener handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_port(listener: *const *const ListenerOpaque) -> i64 {
    // SAFETY: the caller guarantees `listener` points to a live handle.
    i64::from(unsafe { &**listener }.port)
}

/// Waits for the next connection, suspending only the calling task.
///
/// # Safety
/// `listener` must point to a live listener handle, and `out` to the
/// payload of a writable `Result<TcpStream, i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_accept(listener: *const *const ListenerOpaque, out: *mut c_void) -> i32 {
    // SAFETY: the caller guarantees `listener` points to a live handle,
    // whose `Arc` keeps it alive for this call.
    let listener = &unsafe { &**listener }.listener;
    let accept = || -> Result<*const StreamOpaque, i64> {
        let (stream, _) = retry(|| listener.accept(), || crate::runtime().wait_readable(listener))?;
        stream.set_nonblocking(true).map_err(|error| code_of(&error))?;
        Ok(Arc::into_raw(Arc::new(StreamOpaque { stream, pending: Mutex::new(Vec::new()) })))
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(accept(), out) }
}

/// At most `max` bytes, fewer if fewer have arrived, none at end of stream.
fn read_bytes(stream: &TcpStream, max: usize) -> Result<Vec<u8>, i64> {
    let mut buf = vec![0u8; max];
    let n = retry(|| (&*stream).read(&mut buf), || crate::runtime().wait_readable(stream))?;
    buf.truncate(n);
    Ok(buf)
}

fn take_pending(stream: &StreamOpaque) -> Vec<u8> {
    std::mem::take(&mut *stream.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Reads at most `max` bytes; an empty result means end of stream.
///
/// # Safety
/// `stream` must point to a live stream handle, and `out` to the payload
/// of a writable `Result<[]byte, i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_read(stream: *const *const StreamOpaque, max: i64, out: *mut c_void) -> i32 {
    // SAFETY: the caller guarantees `stream` points to a live handle.
    let stream = unsafe { &**stream };
    let read = || -> Result<Vec<u8>, i64> {
        let max = usize::try_from(max).map_err(|_| NEGATIVE_LENGTH)?;
        let mut pending = take_pending(stream);
        if pending.is_empty() {
            return read_bytes(&stream.stream, max);
        }
        let rest = pending.split_off(pending.len().min(max));
        *stream.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = rest;
        Ok(pending)
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(read().map(|bytes| paco_bytes(&bytes)), out) }
}

/// Reads at most `max` bytes as UTF-8 text; an empty result means end of
/// stream. A character the read cuts short is kept for the next call, so
/// the text can run up to three bytes past `max` to finish one. Bytes that
/// aren't UTF-8 are an error once the text before them has been returned.
///
/// # Safety
/// `stream` must point to a live stream handle, and `out` to the payload
/// of a writable `Result<string, i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_read_string(
    stream: *const *const StreamOpaque,
    max: i64,
    out: *mut c_void,
) -> i32 {
    // SAFETY: the caller guarantees `stream` points to a live handle.
    let stream = unsafe { &**stream };
    let read = || -> Result<Vec<u8>, i64> {
        let max = usize::try_from(max).map_err(|_| NEGATIVE_LENGTH)?;
        if max == 0 {
            return Ok(Vec::new());
        }
        let mut text = take_pending(stream);
        let mut at_end = false;
        loop {
            match std::str::from_utf8(&text) {
                Ok(_) if !text.is_empty() || at_end => return Ok(text),
                Ok(_) => {}
                // Return the whole text before an unfinished or invalid
                // character, and keep the rest for the next call.
                Err(error) if error.valid_up_to() > 0 => {
                    let rest = text.split_off(error.valid_up_to());
                    *stream.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = rest;
                    return Ok(text);
                }
                Err(error) if error.error_len().is_some() || at_end => return Err(INVALID_UTF8),
                // The first character is unfinished: read on.
                Err(_) => {}
            }
            let fresh = read_bytes(&stream.stream, max)?;
            at_end = fresh.is_empty();
            text.extend_from_slice(&fresh);
        }
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(read().map(|bytes| paco_bytes(&bytes)), out) }
}

/// Writes all of `data`, suspending only the calling task.
///
/// # Safety
/// `stream` must point to a live stream handle, `data` to a valid `[]byte`,
/// and `out` to the payload of a writable `Result<(), i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_write(
    stream: *const *const StreamOpaque,
    data: *const PacoStr,
    out: *mut c_void,
) -> i32 {
    // SAFETY: the caller guarantees `stream` points to a live handle.
    let stream = &unsafe { &**stream }.stream;
    // SAFETY: the caller guarantees `data` points to a valid `[]byte`.
    let bytes = unsafe { (*data).bytes() };
    let write = || -> Result<(), i64> {
        let mut offset = 0;
        while offset < bytes.len() {
            match retry(|| (&*stream).write(&bytes[offset..]), || crate::runtime().wait_writable(stream))? {
                0 => return Err(WRITE_ZERO),
                n => offset += n,
            }
        }
        Ok(())
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(write(), out) }
}

/// The index of the code's kind in `stdlib::net::ErrorKind`.
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_net_error_kind(code: i64) -> i64 {
    match code {
        INVALID_PORT | NEGATIVE_LENGTH => kind_index(ErrorKind::InvalidInput),
        INVALID_UTF8 => kind_index(ErrorKind::InvalidData),
        WRITE_ZERO => kind_index(ErrorKind::Other),
        _ if code <= KIND_BASE => (KIND_BASE - code).min(KINDS.len() as i64 - 1),
        _ => i32::try_from(code)
            .map_or(kind_index(ErrorKind::Other), |os| kind_index(io::Error::from_raw_os_error(os).kind())),
    }
}

/// The code's message, such as `Address in use (os error 98)`.
///
/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_net_error_message(code: i64, out: *mut PacoStr) {
    let message = match code {
        INVALID_PORT => "the port is not between 0 and 65535".to_string(),
        INVALID_UTF8 => "the stream's data is not valid UTF-8".to_string(),
        NEGATIVE_LENGTH => "the read length is negative".to_string(),
        WRITE_ZERO => "the connection took no more data".to_string(),
        _ if code <= KIND_BASE => KINDS[paco_rt_net_error_kind(code) as usize].to_string(),
        _ => i32::try_from(code)
            .map_or_else(|_| format!("error {code}"), |os| io::Error::from_raw_os_error(os).to_string()),
    };
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, message.as_bytes());
}
