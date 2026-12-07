//! Scratch space for a test: `src/scratch.rs`, which the unit tests use
//! too, plus a source file to build.

use std::fs;

#[path = "../src/scratch.rs"]
mod owned;

pub use owned::{Scratch, dir};

/// `source` written to `input.paco` in a directory of its own.
pub fn write_temp_paco(name: &str, source: &str) -> Scratch {
    let file = dir(name).child("input.paco");
    fs::write(&file, source).expect("test source should be writable");
    file
}

#[test]
fn a_panic_unwinding_through_the_owner_removes_its_directory() {
    let mut written = None;
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let file = write_temp_paco("unwind", "fn main() {}\n");
        written = Some(file.to_path_buf());
        panic!("a test failing while its scratch space is in use");
    }));
    assert!(unwound.is_err());
    let file = written.expect("the source was written before the panic");
    assert!(!file.parent().expect("the source has a directory").exists());
}
