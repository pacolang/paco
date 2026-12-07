//! Scratch space for a test under the system temp directory, shared by the
//! unit tests and `tests/scratch.rs`. Each one owns a `tempfile::TempDir`,
//! so it is removed when dropped: when the test returns, and when a panic
//! unwinds through it.

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// A directory, or a path in a directory of its own, removed with
/// everything in it (a binary built next to a file included) on drop.
pub struct Scratch {
    path: PathBuf,
    _dir: TempDir,
}

impl Scratch {
    /// `name` inside this directory, not created yet, owned the same way.
    pub fn child(self, name: &str) -> Scratch {
        Scratch { path: self.path.join(name), _dir: self._dir }
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<OsStr> for Scratch {
    fn as_ref(&self) -> &OsStr {
        self.path.as_os_str()
    }
}

/// A new empty directory.
pub fn dir(name: &str) -> Scratch {
    let dir = tempfile::Builder::new()
        .prefix(&format!("paco-{name}-"))
        .tempdir()
        .expect("a scratch directory should be creatable");
    Scratch { path: dir.path().to_path_buf(), _dir: dir }
}
