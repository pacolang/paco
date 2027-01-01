//! `selfhost/`, the compiler written in Paco (#293), prints what the Rust one
//! does for every Paco file of the repository, as far as it goes.

use std::path::{Path, PathBuf};
use std::process::Command;

use paco_syntax::ast::Module;

use crate::scratch::{Scratch, dir};

#[path = "../../paco-syntax/examples/dump.rs"]
mod dump;
#[path = "../../paco-match/examples/dump_matches.rs"]
mod dump_matches;
#[path = "../../paco-resolve/examples/dump_names.rs"]
mod dump_names;
#[path = "../../paco-types/examples/dump_types.rs"]
mod dump_types;

const COMMANDS: [&str; 6] = ["tokens", "ast", "resolve", "locals", "matches", "types"];

/// `stdlib/core`, which `types` also reads.
struct Prelude {
    files: Vec<PathBuf>,
    module: Module,
}

impl Prelude {
    fn load() -> Self {
        let files = paco_files(&repository().join("stdlib/core"));
        let sources: Vec<String> =
            files.iter().map(|file| std::fs::read_to_string(file).expect("source should be readable")).collect();
        Self { files, module: dump_types::parse_prelude(&sources) }
    }
}

/// What the Rust compiler prints for `pacoc <command> <path>`.
fn expected(command: &str, path: &str, source: &str, prelude: &Prelude) -> Result<String, String> {
    match command {
        "tokens" | "ast" => dump::run(command, path, source),
        "matches" => dump_matches::run(command, path, source),
        "types" => dump_types::run(command, path, source, &prelude.module),
        _ => dump_names::run(command, path, source),
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Holds the deepest tree the parser accepts in an unoptimised `pacoc`.
const STACK_SIZE: &str = "268435456";

/// Every `.paco` file under `root`, in path order.
fn paco_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).expect("directory should be readable") {
            let path = entry.expect("directory entry should be readable").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "paco") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// `selfhost/` built with `flags`, in a copy: the binary goes next to its source.
fn build(flags: &[&str]) -> Scratch {
    let source = repository().join("selfhost");
    let project = dir("selfhost");
    std::fs::copy(source.join("paco.mod"), project.join("paco.mod")).expect("paco.mod should be copyable");
    for file in paco_files(&source) {
        let target = project.join(file.strip_prefix(&source).expect("the file is under selfhost/"));
        std::fs::create_dir_all(target.parent().expect("the file has a directory")).expect("directory should be new");
        std::fs::copy(&file, target).expect("source should be copyable");
    }
    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg("build")
        .args(flags)
        .current_dir(&project)
        .output()
        .expect("paco binary should run");
    assert!(output.status.success(), "{flags:?}: {}", String::from_utf8_lossy(&output.stderr));
    project.child(&format!("pacoc{}", std::env::consts::EXE_SUFFIX))
}

/// How `pacoc <command> <file>` differs from the Rust front end, if it does.
fn difference(pacoc: &Path, command: &str, file: &Path, prelude: &Prelude) -> Option<String> {
    let path = file.to_str().expect("path should be UTF-8");
    let source = std::fs::read_to_string(file).expect("source should be readable");
    let (stdout, stderr, status) = match expected(command, path, &source, prelude) {
        Ok(text) => (text, String::new(), 0),
        Err(diagnostics) => (String::new(), diagnostics, 1),
    };
    let output = Command::new(pacoc)
        .args([command, path])
        .args(prelude.files.iter().filter(|_| command == "types"))
        .env("PACO_TASK_STACK", STACK_SIZE)
        .output()
        .expect("pacoc should run");
    let printed = [String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)];
    if output.status.code() != Some(status) {
        return Some(format!("{command} {path}: {}, expected exit status {status}\n{}", output.status, printed[1]));
    }
    for (printed, expected) in printed.iter().zip([stdout, stderr]) {
        if **printed != *expected {
            let mut lines = printed.lines().zip(expected.lines()).enumerate();
            let first = lines.find(|(_, (printed, expected))| printed != expected);
            return Some(match first {
                Some((line, (printed, expected))) => {
                    format!("{command} {path}, line {}:\n  pacoc: {printed}\n  Rust:  {expected}", line + 1)
                }
                None => format!("{command} {path}: one output ends before the other"),
            });
        }
    }
    None
}

#[test]
fn the_front_end_in_paco_prints_what_the_rust_one_does() {
    let root = repository();
    let files: Vec<PathBuf> = ["tests/conformance", "stdlib", "selfhost", "compiler/paco-driver/tests/selfhost"]
        .iter()
        .flat_map(|folder| paco_files(&root.join(folder)))
        .collect();
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    for flags in crate::backend_flag_sets() {
        let pacoc = build(flags);
        let differences: Vec<String> = std::thread::scope(|scope| {
            let threads: Vec<_> = files
                .chunks(files.len().div_ceil(workers))
                .map(|files| {
                    scope.spawn(|| {
                        paco_driver::with_deep_stack(|| {
                            let prelude = Prelude::load();
                            let runs = files.iter().flat_map(|file| COMMANDS.map(|command| (command, file)));
                            runs.filter_map(|(command, file)| difference(&pacoc, command, file, &prelude))
                                .collect::<Vec<_>>()
                        })
                        .expect("a deep stack")
                    })
                })
                .collect();
            threads.into_iter().flat_map(|thread| thread.join().expect("comparing should not panic")).collect()
        });
        assert!(differences.is_empty(), "{flags:?}: {} differ\n{}", differences.len(), differences.join("\n"));
    }
}

#[test]
fn the_front_end_in_paco_uses_no_unsafe_code() {
    for file in paco_files(&repository().join("selfhost")) {
        let path = file.to_str().expect("path should be UTF-8");
        let source = std::fs::read_to_string(&file).expect("source should be readable");
        let tokens = dump::run("tokens", path, &source).expect("selfhost/ should have no errors");
        let escape = tokens.lines().find(|line| line.starts_with("Unsafe ") || line.starts_with("Extern "));
        assert_eq!(escape, None, "{path}");
    }
}
