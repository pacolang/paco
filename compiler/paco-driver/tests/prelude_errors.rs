use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cross_file_modules::copy_dir;

const LEN: &str = "    pub fn len(&self) -> i64 {\n        self.len\n";

/// A copy of `stdlib` whose `Vec::len` returns `true` against its `-> i64`,
/// and the line of its `fn`, where the return type mismatch is reported.
fn broken_std() -> (tempfile::TempDir, usize) {
    let std = tempfile::tempdir().expect("temp dir should be creatable");
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../stdlib"), std.path());
    let collections = std.path().join("core/collections.paco");
    let source = fs::read_to_string(&collections).expect("the copied prelude should be readable").replace("\r\n", "\n");
    let at = source.find(LEN).expect("`Vec::len` reads `self.len`");
    let broken = source.replacen(LEN, "    pub fn len(&self) -> i64 {\n        true\n", 1);
    fs::write(&collections, broken).expect("the copied prelude should be writable");
    (std, source[..at].lines().count() + 1)
}

/// `paco <command> <program>` against the broken prelude: it fails with the
/// prelude's type error, at its place in `core/collections.paco`, and no
/// internal compiler error.
fn assert_reports_the_prelude_error(command: &str, program: &str) {
    let (std, line) = broken_std();
    let dir = tempfile::tempdir().expect("temp dir should be creatable");
    let entry = dir.path().join("main.paco");
    fs::write(&entry, program).expect("the program should be writable");

    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg(command)
        .arg(&entry)
        .env("PACO_STD", std.path())
        .output()
        .expect("paco should run");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success(), "`paco {command}` should fail: {stderr}");
    let place = format!("{}:{line}:", Path::new("core").join("collections.paco").display());
    assert!(stderr.contains("PACO-E0302") && stderr.contains(&place), "expected a type error at {place}: {stderr}");
    assert!(!stderr.contains("internal compiler error"), "{stderr}");
}

#[test]
fn a_prelude_type_error_is_reported_to_a_program_using_that_type() {
    let program = "fn main() {\n    let mut v: Vec<i64> = Vec::new();\n    v.push(5);\n    print(v.len());\n}\n";
    assert_reports_the_prelude_error("run", program);
}

#[test]
fn a_prelude_type_error_is_reported_to_a_program_not_using_that_type() {
    assert_reports_the_prelude_error("run", "fn main() {\n    print(1);\n}\n");
}

#[test]
fn paco_check_reports_a_prelude_type_error() {
    assert_reports_the_prelude_error("check", "fn main() {\n    print(1);\n}\n");
}
