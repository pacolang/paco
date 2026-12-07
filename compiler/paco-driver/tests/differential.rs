use std::process::Command;

use clap::Parser;
use paco_driver::{Cli, run};

use crate::scratch::write_temp_paco;

/// Runs `source` with `paco run` (Cranelift, debug) and as a `paco build
/// --release --backend llvm` binary, and asserts identical stdout: the two
/// code generators and profiles check each other. Panics with both outputs
/// on any mismatch, or if either path itself fails.
fn assert_run_matches_release_llvm(source: &str) {
    let file = write_temp_paco("differential", source);

    let run_cli = Cli::try_parse_from(["paco", "run", file.to_str().expect("temp path should be UTF-8")])
        .expect("command line should parse");
    let run_output = run(run_cli).unwrap_or_else(|error| panic!("`paco run` failed: {error}"));

    let build_cli = Cli::try_parse_from([
        "paco",
        "build",
        "--release",
        "--backend",
        "llvm",
        file.to_str().expect("temp path should be UTF-8"),
    ])
    .expect("command line should parse");
    run(build_cli).unwrap_or_else(|error| panic!("`paco build` failed: {error}"));

    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    let compiled = Command::new(&binary_path).output().expect("compiled binary should run");
    let compiled_stdout = String::from_utf8_lossy(&compiled.stdout).to_string();

    assert_eq!(compiled_stdout, run_output.stdout, "`paco run` and the release LLVM build diverged for:\n{source}");
    assert!(compiled.status.success(), "compiled binary exited with {:?} for:\n{source}", compiled.status);
}

#[cfg_attr(not(feature = "llvm"), ignore = "needs the LLVM backend (the `llvm` feature)")]
#[test]
fn differential_helper_passes_on_a_trivial_program() {
    assert_run_matches_release_llvm("fn main() { print(1) }");
}
