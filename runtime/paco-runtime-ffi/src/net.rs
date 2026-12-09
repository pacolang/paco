//! The TCP intrinsics behind `stdlib::net`. A fallible one returns 1 and
//! writes its value where the caller's `Result<T, i64>` keeps its payload,
//! or returns 0 and writes an error code there: both variants put their one
//! field at the same offset. A positive code is the OS error number; the
//! negative ones are shared with `stdlib::io` and described by
//! `paco_rt_os_error_kind` and `paco_rt_os_error_message`.

use std::ffi::c_void;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};

use socket2::{Domain, Protocol, Socket, Type};

use crate::helpers::{PacoStr, write_str};
use crate::os_error::{
    EMPTY_HOST, INVALID_CONNECT_PORT, INVALID_PORT, INVALID_UTF8, NAME_NOT_RESOLVED, NEGATIVE_LENGTH, WRITE_ZERO,
    code_of,
};

pub struct ListenerOpaque {
    listener: TcpListener,
    port: u16,
}

pub struct StreamOpaque {
    stream: TcpStream,
    /// The start of a character a `read_string` read only part of.
    pending: Mutex<Vec<u8>>,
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

/// Resolves `host` to addresses, in the order the system returns them. A
/// literal is parsed without touching the system resolver; a name is resolved
/// `getaddrinfo` on the blocking pool, so a slow DNS server never holds a
/// worker.
fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, i64> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let host = host.to_string();
    let resolved = crate::runtime()
        .spawn_blocking(move || (host.as_str(), port).to_socket_addrs().map(|addresses| addresses.collect::<Vec<_>>()))
        .join();
    match resolved {
        Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
        _ => Err(NAME_NOT_RESOLVED),
    }
}

/// Whether a non-blocking `connect` is still in progress: `EINPROGRESS` (115
/// on Linux, 36 on macOS) or `WSAEWOULDBLOCK` (10035).
fn connect_in_progress(error: &io::Error) -> bool {
    error.kind() == ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(36 | 115 | 10035))
}

/// Connects one address without holding a worker: the socket is non-blocking,
/// and the task suspends until the poller says the connect finished. The
/// result of a failed connect is read back from `SO_ERROR`.
fn connect_addr(addr: SocketAddr) -> Result<TcpStream, i64> {
    let domain = if addr.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
    let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)).map_err(|error| code_of(&error))?;
    socket.set_nonblocking(true).map_err(|error| code_of(&error))?;
    match socket.connect(&addr.into()) {
        Ok(()) => {}
        Err(error) if connect_in_progress(&error) => {
            crate::runtime().wait_writable(&socket).map_err(|error| code_of(&error))?;
        }
        Err(error) => return Err(code_of(&error)),
    }
    if let Some(error) = socket.take_error().map_err(|error| code_of(&error))? {
        return Err(code_of(&error));
    }
    Ok(socket.into())
}

/// Opens a TCP connection to `host`, a literal or a DNS name, trying every
/// resolved address in order; the error is the last attempt's.
///
/// # Safety
/// `host` must point to a valid `PacoStr`, and `out` to the payload of a
/// writable `Result<TcpStream, i64>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_tcp_connect(host: *const PacoStr, port: i64, out: *mut c_void) -> i32 {
    let connect = || -> Result<*const StreamOpaque, i64> {
        let port = u16::try_from(port).map_err(|_| INVALID_CONNECT_PORT)?;
        if port == 0 {
            return Err(INVALID_CONNECT_PORT);
        }
        // SAFETY: the caller guarantees `host` points to a valid `PacoStr`.
        let host = unsafe { (*host).bytes() };
        let host = std::str::from_utf8(host).map_err(|_| NAME_NOT_RESOLVED)?;
        if host.is_empty() {
            return Err(EMPTY_HOST);
        }
        let mut last = NAME_NOT_RESOLVED;
        for addr in resolve(host, port)? {
            match connect_addr(addr) {
                Ok(stream) => {
                    return Ok(Arc::into_raw(Arc::new(StreamOpaque { stream, pending: Mutex::new(Vec::new()) })));
                }
                Err(code) => last = code,
            }
        }
        Err(last)
    };
    // SAFETY: the caller guarantees `out` is the payload of a writable result.
    unsafe { finish(connect(), out) }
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

// The code's kind and message live in `paco_rt_os_error_kind` and
// `paco_rt_os_error_message`, shared with `stdlib::io`.
// `net` only uses the shared error vocabulary; the two exported functions are
// in `os_error.rs`.
