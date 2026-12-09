//! The error-code vocabulary shared by `stdlib::io` and `stdlib::net`.
//!
//! A fallible operation returns `0` on success or an error code: a positive
//! code is the OS error number, and the negative ones below name conditions
//! the OS does not. `paco_rt_os_error_kind` and `paco_rt_os_error_message`
//! turn a code back into an `io::ErrorKind` index and a message.

use std::io::{self, ErrorKind};

use crate::helpers::{PacoStr, write_str};

pub(crate) const INVALID_PORT: i64 = -1;
pub(crate) const INVALID_UTF8: i64 = -2;
pub(crate) const NEGATIVE_LENGTH: i64 = -3;
pub(crate) const WRITE_ZERO: i64 = -4;
pub(crate) const INVALID_PATH: i64 = -5;
/// A host name that is empty.
pub(crate) const EMPTY_HOST: i64 = -6;
/// A connect port outside 1 to 65535.
pub(crate) const INVALID_CONNECT_PORT: i64 = -7;
/// A host name the system resolver could not turn into an address.
pub(crate) const NAME_NOT_RESOLVED: i64 = -8;
/// An error with no OS error number is `KIND_BASE - kind_index(kind)`.
const KIND_BASE: i64 = -100;

/// `stdlib::io::ErrorKind`'s variants, in order. Keep the two in step.
const KINDS: [ErrorKind; 16] = [
    ErrorKind::NotFound,
    ErrorKind::PermissionDenied,
    ErrorKind::AlreadyExists,
    ErrorKind::IsADirectory,
    ErrorKind::AddrInUse,
    ErrorKind::AddrNotAvailable,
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

pub(crate) fn code_of(error: &io::Error) -> i64 {
    error.raw_os_error().map_or_else(|| KIND_BASE - kind_index(error.kind()), i64::from)
}

/// The index of the code's kind in `stdlib::io::ErrorKind`.
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_os_error_kind(code: i64) -> i64 {
    match code {
        INVALID_PORT | NEGATIVE_LENGTH | INVALID_PATH | EMPTY_HOST | INVALID_CONNECT_PORT => {
            kind_index(ErrorKind::InvalidInput)
        }
        NAME_NOT_RESOLVED => kind_index(ErrorKind::NotFound),
        INVALID_UTF8 => kind_index(ErrorKind::InvalidData),
        WRITE_ZERO => kind_index(ErrorKind::Other),
        _ if code <= KIND_BASE => (KIND_BASE - code).min(KINDS.len() as i64 - 1),
        _ => i32::try_from(code)
            .map_or(kind_index(ErrorKind::Other), |os| kind_index(io::Error::from_raw_os_error(os).kind())),
    }
}

/// The code's message, such as `No such file or directory (os error 2)`.
///
/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_os_error_message(code: i64, out: *mut PacoStr) {
    let message = match code {
        INVALID_PORT => "the port is not between 0 and 65535".to_string(),
        INVALID_UTF8 => "the data is not valid UTF-8".to_string(),
        NEGATIVE_LENGTH => "the read length is negative".to_string(),
        WRITE_ZERO => "the connection took no more data".to_string(),
        INVALID_PATH => "the path is not valid".to_string(),
        EMPTY_HOST => "the host is empty".to_string(),
        INVALID_CONNECT_PORT => "the port is not between 1 and 65535".to_string(),
        NAME_NOT_RESOLVED => "the host name could not be resolved".to_string(),
        _ if code <= KIND_BASE => format!("{:?}", KINDS[paco_rt_os_error_kind(code) as usize]),
        _ => i32::try_from(code)
            .map_or_else(|_| format!("error {code}"), |os| io::Error::from_raw_os_error(os).to_string()),
    };
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, message.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_negative_codes_map_to_their_kinds() {
        assert_eq!(paco_rt_os_error_kind(INVALID_PATH), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(INVALID_UTF8), kind_index(ErrorKind::InvalidData));
        assert_eq!(paco_rt_os_error_kind(INVALID_PORT), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(EMPTY_HOST), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(INVALID_CONNECT_PORT), kind_index(ErrorKind::InvalidInput));
        assert_eq!(paco_rt_os_error_kind(NAME_NOT_RESOLVED), kind_index(ErrorKind::NotFound));
        assert_eq!(paco_rt_os_error_kind(WRITE_ZERO), kind_index(ErrorKind::Other));
    }

    #[test]
    fn every_kind_index_is_in_the_kinds_table() {
        for index in 0..KINDS.len() as i64 {
            assert_eq!(paco_rt_os_error_kind(KIND_BASE - index), index);
        }
        assert_eq!(paco_rt_os_error_kind(KIND_BASE - KINDS.len() as i64), KINDS.len() as i64 - 1);
    }
}
