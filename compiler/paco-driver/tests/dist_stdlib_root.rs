//! `stdlib_root()` resolves `PACO_STD`, then the distribution's
//! `lib/paco/stdlib` next to the running executable (`paco-link`'s
//! `Toolchain::locate()`), then a development checkout. This builds a
//! minimal "unpacked distribution" (`bin/paco` + `lib/paco/stdlib/`) in a
//! temporary directory, runs that distribution's `paco` with `PACO_STD` unset and no
//! other environment, and proves it found *that* std — not the real
//! checkout's, which is still on disk but must not be reachable through the
//! distribution lookup — by importing a module that exists only in the fake
//! distribution.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn real_std_core() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../stdlib/core")
}

/// `paco` (the launcher, `src/launcher.rs`) shells out to `paco-compile`
/// (`src/main.rs`) for every non-cached command, so a fake distribution
/// needs both binaries side by side, as `scripts/dist.sh` ships them.
/// Returns the path to the linked launcher.
///
/// The binaries are hard links, not copies. A copy holds a write fd that any
/// process another test thread forks meanwhile inherits until it execs, and
/// running the copy then fails with `ETXTBSY` (#234). The fake distribution
/// lives in `CARGO_TARGET_TMPDIR`, on the same filesystem as the binaries, so
/// the link can always be made.
fn link_bins(bin_dir: &Path) -> PathBuf {
    let mut launcher = None;
    for (name, source) in [("paco", env!("CARGO_BIN_EXE_paco")), ("paco-compile", env!("CARGO_BIN_EXE_paco-compile"))] {
        let dest = bin_dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::hard_link(source, &dest).expect("binary should be linkable into the fake distribution");
        if name == "paco" {
            launcher = Some(dest);
        }
    }
    launcher.expect("the `paco` launcher should be among the linked binaries")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("copy destination should be creatable");
    for entry in fs::read_dir(from).expect("copy source should be a readable directory") {
        let entry = entry.expect("directory entry should be readable");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type should be readable").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("file should be copyable");
        }
    }
}

#[test]
fn resolves_std_from_an_unpacked_distribution_with_no_checkout_and_no_env() {
    let dist = tempfile::Builder::new().prefix("paco-dist-stdlib").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let bin_dir = dist.path().join("bin");
    let std_dir = dist.path().join("lib/paco/stdlib");
    fs::create_dir_all(&bin_dir).unwrap();

    // The real prelude, so ordinary programs still type-check, plus a
    // module that exists ONLY in this fake distribution.
    copy_dir(&real_std_core(), &std_dir.join("core"));
    fs::write(std_dir.join("marker.paco"), "module marker;\n\npub const FOUND: i64 = 1;\n").unwrap();

    let launcher = link_bins(&bin_dir);

    let workdir = tempfile::Builder::new().prefix("paco-dist-stdlib-work").tempdir().unwrap();
    let input = workdir.path().join("input.paco");
    fs::write(&input, "use stdlib::marker;\n\nfn main() {\n    print(1)\n}\n").unwrap();

    let output = Command::new(&launcher)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(workdir.path())
        .arg("check")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The same fake distribution, but without `stdlib::marker` — proves a program
/// that only needs the prelude has no reason to fall through to a checkout
/// either.
#[test]
fn a_prelude_only_program_needs_nothing_but_the_distribution_core() {
    let dist =
        tempfile::Builder::new().prefix("paco-dist-stdlib-core-only").tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let bin_dir = dist.path().join("bin");
    let std_dir = dist.path().join("lib/paco/stdlib");
    fs::create_dir_all(&bin_dir).unwrap();
    copy_dir(&real_std_core(), &std_dir.join("core"));

    let launcher = link_bins(&bin_dir);

    let workdir = tempfile::Builder::new().prefix("paco-dist-stdlib-core-only-work").tempdir().unwrap();
    let input = workdir.path().join("input.paco");
    fs::write(&input, "fn main() {\n    print(1)\n}\n").unwrap();

    let output = Command::new(&launcher)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir(workdir.path())
        .arg("check")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
