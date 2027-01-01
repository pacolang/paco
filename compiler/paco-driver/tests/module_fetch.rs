use std::{fs, process::Command};

use clap::Parser;
use paco_driver::{
    Cli, git, manifest,
    pkg_cache::{self, RefKind},
    run,
};

use crate::scratch;

fn git(dir: &std::path::Path, args: &[&str]) {
    let output =
        Command::new("git").arg("-C").arg(dir).args(args).output().expect("git should be installed for this test");
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
}

/// A throwaway local git repository (standing in for a remote one, no
/// network needed) with `src/<name>.paco` for each of `files`, tagged
/// `tag`.
fn throwaway_dependency_repo(name: &str, tag: &str, files: &[(&str, &str)]) -> scratch::Scratch {
    let dir = scratch::dir(name);
    git(&dir, &["init", "--quiet"]);
    git(&dir, &["config", "user.email", "test@example.com"]);
    git(&dir, &["config", "user.name", "Test"]);
    fs::create_dir_all(dir.join("src")).expect("src dir should be creatable");
    for (file_name, content) in files {
        fs::write(dir.join("src").join(file_name), content).expect("dependency source should be writable");
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "--quiet", "-m", "init"]);
    git(&dir, &["tag", tag]);
    dir
}

#[test]
fn get_with_no_manifest_present_is_a_clear_error_not_a_panic() {
    let dir = scratch::dir("no_manifest");
    let manifest_path = dir.join("paco.mod");

    let cli = Cli::try_parse_from(["paco", "get", manifest_path.to_str().unwrap()]).unwrap();
    let error = run(cli).unwrap_err();

    assert!(error.contains("paco.mod"), "{error}");
}

#[test]
fn get_with_a_malformed_manifest_is_a_named_error_not_a_panic() {
    let dir = scratch::dir("malformed_manifest");
    let manifest_path = dir.join("paco.mod");
    fs::write(&manifest_path, "this is not valid toml =\n").unwrap();

    let cli = Cli::try_parse_from(["paco", "get", manifest_path.to_str().unwrap()]).unwrap();
    let error = run(cli).unwrap_err();

    assert!(!error.is_empty());
}

#[test]
fn get_with_a_malformed_lockfile_fails_and_leaves_it_untouched() {
    let dir = scratch::dir("malformed_lock");
    let manifest_path = dir.join("paco.mod");
    let lock_path = dir.join("paco.lock");
    fs::write(&manifest_path, "module = \"example.com/myproject\"\n").unwrap();
    let broken_lock = "[[package]\npath = \"example.com/team/json\"\n";
    fs::write(&lock_path, broken_lock).unwrap();

    let cli = Cli::try_parse_from(["paco", "get", manifest_path.to_str().unwrap()]).unwrap();
    let error = run(cli).unwrap_err();

    assert!(error.contains("paco.lock"), "{error}");
    assert!(error.contains("TOML"), "{error}");
    assert!(lock_path.is_file(), "a failed `paco get` must leave paco.lock in place");
    assert_eq!(fs::read(&lock_path).unwrap(), broken_lock.as_bytes());
}

#[test]
fn get_with_no_dependencies_writes_an_empty_lock_file() {
    let dir = scratch::dir("empty_deps");
    let manifest_path = dir.join("paco.mod");
    fs::write(&manifest_path, "module = \"example.com/myproject\"\n").unwrap();

    let cli = Cli::try_parse_from(["paco", "get", manifest_path.to_str().unwrap()]).unwrap();
    run(cli).unwrap_or_else(|error| panic!("`paco get` failed: {error}"));

    let lock = fs::read_to_string(dir.join("paco.lock")).unwrap();
    assert!(lock.is_empty());
}

#[test]
fn mod_tidy_with_no_manifest_present_is_a_clear_error_not_a_panic() {
    let dir = scratch::dir("tidy_no_manifest");
    let manifest_path = dir.join("paco.mod");

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", manifest_path.to_str().unwrap()]).unwrap();
    let error = run(cli).unwrap_err();

    assert!(error.contains("paco.mod"), "{error}");
}

#[test]
fn mod_tidy_reports_an_unused_manifest_entry() {
    let dir = scratch::dir("tidy_unused");
    let manifest_path = dir.join("paco.mod");
    fs::write(
        &manifest_path,
        "module = \"example.com/myproject\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.2.0\"\n",
    )
    .unwrap();
    fs::write(dir.join("main.paco"), "fn main() {}\n").unwrap();

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", manifest_path.to_str().unwrap()]).unwrap();
    let output = run(cli).unwrap_or_else(|error| panic!("`paco mod tidy` failed: {error}"));

    assert!(output.stdout.contains("unused dependency"), "{}", output.stdout);
    assert!(output.stdout.contains("example.com/team/json"), "{}", output.stdout);
}

#[test]
fn mod_tidy_reports_a_used_dependency_missing_from_the_manifest() {
    let dir = scratch::dir("tidy_undeclared");
    let manifest_path = dir.join("paco.mod");
    fs::write(&manifest_path, "module = \"example.com/myproject\"\n").unwrap();
    fs::write(dir.join("main.paco"), "use example.com/team/json;\n\nfn main() {}\n").unwrap();

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", manifest_path.to_str().unwrap()]).unwrap();
    let output = run(cli).unwrap_or_else(|error| panic!("`paco mod tidy` failed: {error}"));

    assert!(output.stdout.contains("undeclared dependency"), "{}", output.stdout);
}

#[test]
fn mod_tidy_knows_the_projects_own_modules() {
    let dir = scratch::dir("tidy_own_modules");
    let manifest_path = dir.join("paco.mod");
    fs::write(&manifest_path, "module = \"example.com/hello\"\n").unwrap();
    fs::write(
        dir.join("main.paco"),
        "module hello;\n\nuse example.com/hello/util;\nuse example.com/helloer;\n\nfn main() {}\n",
    )
    .unwrap();

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", manifest_path.to_str().unwrap()]).unwrap();
    let output = run(cli).unwrap_or_else(|error| panic!("`paco mod tidy` failed: {error}"));

    assert_eq!(output.stdout, "undeclared dependency: `use example.com/helloer` has no matching paco.mod entry\n");
}

#[test]
fn mod_tidy_reports_nothing_when_every_dependency_is_used() {
    let dir = scratch::dir("tidy_clean");
    let manifest_path = dir.join("paco.mod");
    fs::write(
        &manifest_path,
        "module = \"example.com/myproject\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.2.0\"\n",
    )
    .unwrap();
    fs::write(dir.join("main.paco"), "use example.com/team/json;\n\nfn main() {}\n").unwrap();

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", manifest_path.to_str().unwrap()]).unwrap();
    let output = run(cli).unwrap_or_else(|error| panic!("`paco mod tidy` failed: {error}"));

    assert!(output.stdout.is_empty(), "{}", output.stdout);
}

// --- End-to-end domain-shaped `use` resolution (git-module-fetch 6.2) ---
//
// `paco get`'s own network step (paco.mod key -> `https://<key>`) can't be
// exercised offline, and task 4 already covers it via
// `pkg_cache::fetch_into_cache` with an explicit local `url`. These tests
// populate the package cache the same way (functionally identical to what
// a successful `paco get` against a throwaway repo would leave behind:
// same cache layout, same lock file shape) and then run the *real*
// compiled `paco` binary — matching the codebase's existing
// `CARGO_BIN_EXE_paco` + scoped `.env(..)` convention (e.g.
// `run_cache.rs`) — to actually exercise task 6.1's resolution end to end.

fn paco() -> Command {
    Command::new(env!("CARGO_BIN_EXE_paco"))
}

#[test]
fn a_fetched_dependencys_item_is_usable_after_use() {
    let repo =
        throwaway_dependency_repo("e2e_single_repo", "v1.0.0", &[("json.paco", "pub fn value() -> i64 { 42 }\n")]);
    let cache_root = scratch::dir("e2e_single_cache");
    let program_dir = scratch::dir("e2e_single_program");

    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/json",
        "v1.0.0",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.0.0\"\n",
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/json".to_string(),
            tag: Some("v1.0.0".to_string()),
            commit: fetched.commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/json;\n\nfn main() {\n    print(json::value())\n}\n",
    )
    .unwrap();

    let output =
        paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
}

#[test]
fn a_locked_commit_that_is_not_in_the_cache_is_reported_despite_the_cached_binary() {
    let repo =
        throwaway_dependency_repo("e2e_stale_lock_repo", "v1.0.0", &[("json.paco", "pub fn value() -> i64 { 42 }\n")]);
    let cache_root = scratch::dir("e2e_stale_lock_cache");
    let binaries = scratch::dir("e2e_stale_lock_binaries");
    let program_dir = scratch::dir("e2e_stale_lock_program");
    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/json",
        "v1.0.0",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.0.0\"\n",
    )
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/json;\n\nfn main() {\n    print(json::value())\n}\n",
    )
    .unwrap();
    let run_locked_at = |commit: &str| {
        manifest::Lockfile {
            packages: vec![manifest::LockedPackage {
                path: "example.com/team/json".to_string(),
                tag: Some("v1.0.0".to_string()),
                commit: commit.to_string(),
                ..Default::default()
            }],
        }
        .write(&program_dir.join("paco.lock"))
        .unwrap();
        paco()
            .arg("run")
            .arg(program_dir.join("main.paco"))
            .env("PACO_PKG_CACHE", &*cache_root)
            .env("PACO_CACHE", &*binaries)
            .output()
            .unwrap()
    };

    let output = run_locked_at(&fetched.commit);
    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));

    let other = "0".repeat(40);
    let output = run_locked_at(&other);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "ran the cached binary: {}", String::from_utf8_lossy(&output.stdout));
    assert!(stderr.contains("run `paco get` to fetch it"), "{stderr}");
}

// --- Compiler version range (git-module-fetch 6b.2) ---

#[test]
fn a_dependency_requiring_a_newer_compiler_fails_before_compiling() {
    let repo =
        throwaway_dependency_repo("e2e_version_repo", "v1.0.0", &[("json.paco", "pub fn value() -> i64 { 42 }\n")]);
    // The throwaway "dependency" declares its own paco.mod (committed
    // alongside src/), the way a real fetched dependency might.
    fs::write(repo.join("paco.mod"), "module = \"example.com/team/json\"\npaco = \">=0.4\"\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "add paco.mod"]);
    git(&repo, &["tag", "-f", "v1.0.0"]);

    let cache_root = scratch::dir("e2e_version_cache");
    let program_dir = scratch::dir("e2e_version_program");
    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/json",
        "v1.0.0",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.0.0\"\n",
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/json".to_string(),
            tag: Some("v1.0.0".to_string()),
            commit: fetched.commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/json;\n\nfn main() {\n    print(json::value())\n}\n",
    )
    .unwrap();

    let output = paco()
        .arg("run")
        .arg(program_dir.join("main.paco"))
        .env("PACO_PKG_CACHE", &cache_root)
        .env("PACO_VERSION_OVERRIDE", "0.3.2")
        .output()
        .unwrap();

    assert!(!output.status.success(), "expected `paco run` to fail on an incompatible compiler version");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("example.com/team/json"), "{stderr}");
    assert!(stderr.contains(">=0.4"), "{stderr}");
    assert!(stderr.contains("0.3.2"), "{stderr}");
}

#[test]
fn no_paco_field_anywhere_builds_with_no_version_check() {
    let repo =
        throwaway_dependency_repo("e2e_no_range_repo", "v1.0.0", &[("json.paco", "pub fn value() -> i64 { 7 }\n")]);
    let cache_root = scratch::dir("e2e_no_range_cache");
    let program_dir = scratch::dir("e2e_no_range_program");
    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/json",
        "v1.0.0",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.0.0\"\n",
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/json".to_string(),
            tag: Some("v1.0.0".to_string()),
            commit: fetched.commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/json;\n\nfn main() {\n    print(json::value())\n}\n",
    )
    .unwrap();

    let output = paco()
        .arg("run")
        .arg(program_dir.join("main.paco"))
        .env("PACO_PKG_CACHE", &cache_root)
        .env("PACO_VERSION_OVERRIDE", "0.0.1")
        .output()
        .unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "7\n");
}

#[test]
fn each_module_in_a_multi_module_dependency_is_independently_importable() {
    let repo = throwaway_dependency_repo(
        "e2e_multi_repo",
        "v1.0.0",
        &[("a.paco", "pub fn value() -> i64 { 1 }\n"), ("b.paco", "pub fn value() -> i64 { 2 }\n")],
    );
    let cache_root = scratch::dir("e2e_multi_cache");
    let program_dir = scratch::dir("e2e_multi_program");

    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/toolkit",
        "v1.0.0",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/toolkit\" = \"v1.0.0\"\n",
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/toolkit".to_string(),
            tag: Some("v1.0.0".to_string()),
            commit: fetched.commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/toolkit/a;\nuse example.com/team/toolkit/b;\n\nfn main() {\n    print(a::value() + b::value())\n}\n",
    )
    .unwrap();

    let output =
        paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3\n");
}

// --- Extended dependency sources: local paths and untagged git refs
// (git-module-fetch task 8) ---
//
// paco.mod's own https:// URL construction (dependency key -> `https://
// <key>`, no separate url field) can't be exercised offline, same as task
// 4/6.2's own tests -- these populate the cache the same way a successful
// `paco get` would (pkg_cache::fetch_into_cache with an explicit local
// url) and then run the real `paco` binary to prove resolution/paco run
// works end to end for branch and rev dependencies too, not only tag.
// `paco get`'s own branch/rev resolution and reuse logic (choosing
// RefKind, matching an existing lock entry) is tested directly in
// pkg_cache.rs, the same boundary task 4.2's tests already use.

#[test]
fn a_path_dependency_produces_no_paco_lock_entry() {
    let program_dir = scratch::dir("path_no_lock");
    let local_dir = program_dir.join("local");
    fs::create_dir_all(local_dir.join("src")).unwrap();
    fs::write(local_dir.join("src").join("local.paco"), "pub fn value() -> i64 { 1 }\n").unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/local\" = { path = \"local\" }\n",
    )
    .unwrap();

    let cli = Cli::try_parse_from(["paco", "get", program_dir.join("paco.mod").to_str().unwrap()]).unwrap();
    run(cli).unwrap_or_else(|error| panic!("`paco get` failed: {error}"));

    let lock = fs::read_to_string(program_dir.join("paco.lock")).unwrap();
    assert!(lock.is_empty(), "a path dependency must produce no paco.lock entry: {lock}");
}

#[test]
fn a_path_dependency_resolves_and_runs_with_no_paco_get_and_no_cache() {
    let program_dir = scratch::dir("path_e2e");
    let local_dir = program_dir.join("local");
    fs::create_dir_all(local_dir.join("src")).unwrap();
    fs::write(local_dir.join("src").join("local.paco"), "pub fn value() -> i64 { 9 }\n").unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/local\" = { path = \"local\" }\n",
    )
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/local;\n\nfn main() {\n    print(local::value())\n}\n",
    )
    .unwrap();

    // No `paco get` run at all, and PACO_PKG_CACHE points at a directory
    // that does not exist -- a path dependency must never touch it.
    let unused_cache_dir = program_dir.join("this-directory-does-not-exist");
    let output =
        paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &unused_cache_dir).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "9\n");
    assert!(!unused_cache_dir.exists());
    assert!(!program_dir.join("paco.lock").exists());
}

#[test]
fn a_file_below_paco_mod_imports_its_dependencies_from_any_directory() {
    let root = scratch::dir("path_from_src");
    let program_dir = root.join("app");
    fs::create_dir_all(program_dir.join("src/deep")).unwrap();
    fs::create_dir_all(root.join("local/src")).unwrap();
    fs::write(root.join("local/src/local.paco"), "pub fn value() -> i64 { 9 }\n").unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/app\"\n\n[dependencies]\n\"example.com/team/local\" = { path = \"../local\" }\n",
    )
    .unwrap();
    let source = "use example.com/team/local;\n\nfn main() {\n    print(local::value())\n}\n";
    fs::write(program_dir.join("src/main.paco"), source).unwrap();
    fs::write(program_dir.join("src/deep/main.paco"), source).unwrap();

    for (directory, file) in [
        ("", "src/main.paco"),
        ("src", "main.paco"),
        ("src", "deep/main.paco"),
        ("src/deep", "main.paco"),
        ("src/deep", "../main.paco"),
        ("../local", "../app/src/main.paco"),
    ] {
        for command in ["check", "run"] {
            let output = paco().arg(command).arg(file).current_dir(program_dir.join(directory)).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "paco {command} {file} in `{directory}` failed: {stderr}");
            if command == "run" {
                assert_eq!(String::from_utf8_lossy(&output.stdout), "9\n");
            }
        }
    }
}

#[test]
fn a_branch_dependencys_item_is_usable_after_use() {
    let repo = throwaway_dependency_repo("branch_e2e_repo", "v1.0.0", &[("dev.paco", "pub fn value() -> i64 { 5 }\n")]);
    git(&repo, &["branch", "dev"]);
    let cache_root = scratch::dir("branch_e2e_cache");
    let program_dir = scratch::dir("branch_e2e_program");

    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/dev",
        "dev",
        RefKind::TagOrBranch,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/dev\" = { branch = \"dev\" }\n",
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/dev".to_string(),
            branch: Some("dev".to_string()),
            commit: fetched.commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(program_dir.join("main.paco"), "use example.com/team/dev;\n\nfn main() {\n    print(dev::value())\n}\n")
        .unwrap();

    let output =
        paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "5\n");
}

#[test]
fn a_rev_dependencys_item_is_usable_after_use() {
    let repo = throwaway_dependency_repo("rev_e2e_repo", "v1.0.0", &[("pinned.paco", "pub fn value() -> i64 { 6 }\n")]);
    let commit = git::resolve_ref(&repo, "HEAD").unwrap();
    let cache_root = scratch::dir("rev_e2e_cache");
    let program_dir = scratch::dir("rev_e2e_program");

    let fetched = pkg_cache::fetch_into_cache(
        &cache_root,
        "example.com/team/pinned",
        &commit,
        RefKind::Commit,
        repo.to_str().unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(fetched.commit, commit);
    fs::write(
        program_dir.join("paco.mod"),
        format!("module = \"example.com/myprogram\"\n\n[dependencies]\n\"example.com/team/pinned\" = {{ rev = \"{commit}\" }}\n"),
    )
    .unwrap();
    manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/pinned".to_string(),
            rev: Some(commit.clone()),
            commit,
            ..Default::default()
        }],
    }
    .write(&program_dir.join("paco.lock"))
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/pinned;\n\nfn main() {\n    print(pinned::value())\n}\n",
    )
    .unwrap();

    let output =
        paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "6\n");
}

#[test]
fn mod_tidy_recognizes_every_dependency_kind_as_declared_and_satisfied() {
    let program_dir = scratch::dir("tidy_all_kinds");
    fs::create_dir_all(program_dir.join("local").join("src")).unwrap();
    fs::write(
        program_dir.join("paco.mod"),
        "module = \"example.com/myprogram\"\n\n\
         [dependencies]\n\
         \"example.com/team/json\" = \"v1.2.0\"\n\
         \"example.com/team/dev\" = { branch = \"main\" }\n\
         \"example.com/team/pinned\" = { rev = \"a1b2c3d\" }\n\
         \"example.com/team/local\" = { path = \"local\" }\n",
    )
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use example.com/team/json;\n\
         use example.com/team/dev;\n\
         use example.com/team/pinned;\n\
         use example.com/team/local;\n\n\
         fn main() {}\n",
    )
    .unwrap();

    let cli = Cli::try_parse_from(["paco", "mod", "tidy", program_dir.join("paco.mod").to_str().unwrap()]).unwrap();
    let output = run(cli).unwrap_or_else(|error| panic!("`paco mod tidy` failed: {error}"));

    assert!(output.stdout.is_empty(), "{}", output.stdout);
}

#[test]
fn a_tag_only_manifest_and_lockfile_round_trip_unchanged() {
    // git-module-fetch task 8.6: the pre-task-8 shape (a bare-string tag,
    // no branch/rev/path table) is completely unaffected.
    let manifest_source =
        "module = \"example.com/myproject\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.2.0\"\n";
    let manifest = manifest::Manifest::parse(manifest_source).unwrap();
    assert_eq!(
        manifest.dependencies,
        vec![("example.com/team/json".to_string(), manifest::DependencySource::Tag("v1.2.0".to_string()))]
    );

    let lockfile = manifest::Lockfile {
        packages: vec![manifest::LockedPackage {
            path: "example.com/team/json".to_string(),
            tag: Some("v1.2.0".to_string()),
            commit: "a1b2c3d4e5f6".to_string(),
            ..Default::default()
        }],
    };
    let lock_toml = lockfile.to_toml();
    assert!(!lock_toml.contains("branch"), "{lock_toml}");
    assert!(!lock_toml.contains("rev ="), "{lock_toml}");
    assert_eq!(manifest::Lockfile::parse(&lock_toml).unwrap(), lockfile);
}

// --- Backward compatibility (git-module-fetch 7.2) ---

/// proposal.md's own compatibility claim: "a program with no `paco.mod` or
/// no domain-shaped `use` paths is entirely unaffected". This program has
/// neither -- a multi-file, plain-`use` program (`cross-file-modules`' own
/// entry-file-relative resolution) with no `paco.mod` anywhere near it --
/// and must build and run exactly as it would have before this change,
/// including `PACO_PKG_CACHE` pointed at a directory that does not even
/// exist: nothing about it should ever be consulted.
#[test]
fn a_program_with_no_paco_mod_and_no_domain_shaped_use_paths_is_entirely_unaffected() {
    let dir = scratch::dir("no_impact");
    fs::write(dir.join("a.paco"), "pub fn double(x: i64) -> i64 { x * 2 }\n").unwrap();
    fs::write(dir.join("b.paco"), "use a;\n\nfn main() {\n    print(a::double(21))\n}\n").unwrap();
    let unused_cache_dir = dir.join("this-directory-does-not-exist").join("pkg-cache");

    let output = paco().arg("run").arg(dir.join("b.paco")).env("PACO_PKG_CACHE", &unused_cache_dir).output().unwrap();

    assert!(output.status.success(), "paco run failed: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n");
    assert!(!unused_cache_dir.exists(), "an unaffected program must never touch the package cache");
    assert!(!dir.join("paco.lock").exists(), "an unaffected program must never write a lock file");
}

// `stdlib::numerics`, `stdlib::math` and `stdlib::blas` are libraries now: the
// old import is an error that names the new one.

fn run_old_import(name: &str, old_module: &str, manifest: Option<&str>) -> String {
    let program_dir = scratch::dir(name);
    if let Some(manifest) = manifest {
        fs::write(program_dir.join("paco.mod"), manifest).expect("paco.mod should be writable");
    }
    fs::write(program_dir.join("main.paco"), format!("use stdlib::{old_module};\n\nfn main() {{}}\n"))
        .expect("main.paco should be writable");

    let output = paco().arg("run").arg(program_dir.join("main.paco")).output().expect("paco should run");

    assert!(!output.status.success(), "`use stdlib::{old_module}` must not build");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn an_old_import_names_the_library_it_moved_to() {
    for (old_module, library) in [("numerics", "tensor"), ("math", "math"), ("blas", "blas")] {
        let manifest = format!(
            "module = \"example.com/myprogram\"\n\n[dependencies]\n\"github.com/pacolang/{library}\" = \"v0.1.0-rc.2\"\n"
        );
        let stderr = run_old_import(&format!("moved_declared_{old_module}"), old_module, Some(&manifest));
        assert!(stderr.contains("PACO-E0901"), "{stderr}");
        assert!(stderr.contains(&format!("use github.com/pacolang/{library};")), "{stderr}");
        assert!(stderr.contains(&format!("`{library}::` qualifier")), "{stderr}");
        assert!(stderr.contains("run `paco mod migrate` to rewrite it"), "{stderr}");
    }
}

#[test]
fn an_old_import_without_the_dependency_names_paco_fix() {
    let stderr = run_old_import("moved_undeclared", "blas", Some("module = \"example.com/myprogram\"\n"));
    assert!(stderr.contains("PACO-E0902"), "{stderr}");
    assert!(stderr.contains("`github.com/pacolang/blas`, which `paco.mod` does not declare"), "{stderr}");
    assert!(stderr.contains("run `paco mod migrate`"), "{stderr}");
}

#[test]
fn an_old_import_without_a_manifest_says_how_to_create_one() {
    let stderr = run_old_import("moved_no_manifest", "numerics", None);
    assert!(stderr.contains("PACO-E0901"), "{stderr}");
    assert!(stderr.contains("use github.com/pacolang/tensor;"), "{stderr}");
    assert!(stderr.contains("paco mod init"), "{stderr}");
}
