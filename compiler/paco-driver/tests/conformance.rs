use paco_driver::{BackendChoice, Cli, Commands, LinkChoice, run};
use paco_link::toolchain::{CCompiler, Toolchain};
use paco_test_harness::{GoldenStatus, GoldenTest, StderrMode, TestKind, discover_golden_tests, process};
use std::any::Any;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// How a paco without the `llvm` feature rejects code only LLVM compiles.
pub const LLVM_MISSING: &str = "the LLVM backend (`paco build --release`) is not built in";

/// How `paco-link` reports an `extern` library this host doesn't have.
pub const LIBRARY_MISSING: &str = "PACO-E0803";

const BUILD_LEGS: [(&str, bool, BackendChoice, LinkChoice); 8] = [
    ("cranelift-debug-static", false, BackendChoice::Cranelift, LinkChoice::Static),
    ("llvm-release-static", true, BackendChoice::Llvm, LinkChoice::Static),
    ("cranelift-release-static", true, BackendChoice::Cranelift, LinkChoice::Static),
    ("llvm-debug-static", false, BackendChoice::Llvm, LinkChoice::Static),
    ("cranelift-debug-dynamic", false, BackendChoice::Cranelift, LinkChoice::Dynamic),
    ("llvm-release-dynamic", true, BackendChoice::Llvm, LinkChoice::Dynamic),
    ("cranelift-release-dynamic", true, BackendChoice::Cranelift, LinkChoice::Dynamic),
    ("llvm-debug-dynamic", false, BackendChoice::Llvm, LinkChoice::Dynamic),
];

/// Every leg, or with `PACO_CONFORMANCE_LEGS=representative` only the
/// Cranelift debug and LLVM release builds; LLVM legs only when paco has
/// the LLVM backend.
fn build_legs() -> Vec<(&'static str, bool, BackendChoice, LinkChoice)> {
    let legs: &[_] = if std::env::var("PACO_CONFORMANCE_LEGS").as_deref() == Ok("representative") {
        &BUILD_LEGS[..2]
    } else {
        &BUILD_LEGS
    };
    legs.iter().copied().filter(|&(_, _, backend, _)| crate::llvm_backend() || backend != BackendChoice::Llvm).collect()
}

#[test]
fn conformance_tests() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let conformance_dir = manifest_dir
        .parent()
        .expect("failed to get parent of manifest dir")
        .parent()
        .expect("failed to get workspace root")
        .join("tests")
        .join("conformance");

    let mut tests = discover_golden_tests(&conformance_dir, 2).expect("failed to discover conformance tests");

    if let Ok(only) = std::env::var("PACO_CONFORMANCE_FILTER") {
        tests.retain(|test| test.path.display().to_string().contains(&only));
    }
    run_cases(tests);
}

/// Runs every case, and fails when one does or when the selection leaves only
/// skipped cases.
fn run_cases(tests: Vec<GoldenTest>) {
    let ran = for_each_case(&tests, run_case);
    assert!(tests.is_empty() || ran.contains(&true), "every conformance case was skipped");
}

/// What `check` gives for each case, a few cases at a time. A case that fails
/// doesn't stop the others: the panic at the end has the message of each.
pub fn for_each_case<T: Send>(tests: &[GoldenTest], check: impl Fn(&GoldenTest) -> T + Sync) -> Vec<T> {
    // A case builds its legs on threads of its own, so half the processors
    // are enough to keep all of them busy.
    let workers = std::thread::available_parallelism().map_or(1, |count| count.get().div_ceil(2));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(test) = tests.get(next.fetch_add(1, Ordering::Relaxed)) {
            done.push(
                catch_unwind(AssertUnwindSafe(|| check(test)))
                    .map_err(|payload| format!("{}: {}", test.path.display(), panic_message(payload.as_ref()))),
            );
        }
        done
    };
    let outcomes: Vec<Result<T, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        handles.into_iter().flat_map(|handle| handle.join().expect("a worker catches its cases' panics")).collect()
    });
    let total = outcomes.len();
    let (passed, failed): (Vec<_>, Vec<_>) = outcomes.into_iter().partition(Result::is_ok);
    let mut failed: Vec<String> = failed.into_iter().filter_map(Result::err).collect();
    failed.sort();
    assert!(failed.is_empty(), "{} of {total} cases failed:\n{}", failed.len(), failed.join("\n"));
    passed.into_iter().filter_map(Result::ok).collect()
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    let text = payload.downcast_ref::<&str>().map(ToString::to_string);
    text.or_else(|| payload.downcast_ref::<String>().cloned()).unwrap_or_default()
}

/// Whether the case ran: one that this host can't run is skipped.
fn run_case(test: &GoldenTest) -> bool {
    let place = test.path.display();
    if let GoldenStatus::Skipped { feature_min } = test.status {
        println!("Skipping test: {place} (requires feature level {feature_min})");
        return false;
    }
    if let Some(reason) = test.platform_skip() {
        println!("skipped: {place}: {reason}");
        return false;
    }
    if !test.c_sources.is_empty() {
        match c_source_support(&test.c_sources, Toolchain::locate().c_compiler(), ci()) {
            CSourceSupport::Available => {}
            CSourceSupport::Skip(reason) => {
                println!("skipped: {place}: {reason}");
                return false;
            }
            CSourceSupport::Fail(reason) => panic!("{reason}"),
        }
    }

    println!("Running test: {place}");
    match test.kind {
        TestKind::Run => return check_run(test),
        TestKind::Fail => check_fail(test),
        TestKind::Check => check_check(test),
    }
    true
}

fn ci() -> bool {
    std::env::var_os("CI").is_some_and(|value| !value.is_empty())
}

/// Whether a `c_sources` case can run: with no compiler and `CI` set it fails,
/// so CI can never pass by skipping; on a developer's machine it is skipped.
#[derive(Clone, Debug, Eq, PartialEq)]
enum CSourceSupport {
    Available,
    Skip(String),
    Fail(String),
}

fn c_source_support(sources: &[PathBuf], compiler: Option<CCompiler>, ci: bool) -> CSourceSupport {
    if sources.is_empty() || compiler.is_some() {
        return CSourceSupport::Available;
    }
    if ci {
        CSourceSupport::Fail("`c_sources` needs a C compiler and CI is set".to_string())
    } else {
        CSourceSupport::Skip("no C compiler found".to_string())
    }
}

/// `paco run` against the golden output, then every `paco build` leg and,
/// for a `comptime_differential` case, its all-`comptime` variant. Returns
/// `false` when the case only links on a host library this machine lacks.
fn check_run(test: &GoldenTest) -> bool {
    let work = work_dir(&test.path, "run");
    let expected = test.expected_run(false);
    let place = test.path.display();
    let direct = !test.c_sources.is_empty() || test.signal.is_some();
    let (stdout, stderr, code, signal) = if !direct {
        let result = run_compiler(test, ["run", "input.paco"], &work, &stdin_of(&test.path));
        assert_not_timed_out(test, &result);
        let stderr = String::from_utf8_lossy(&result.stderr).replace("\r\n", "\n");
        if stderr.contains(LIBRARY_MISSING) {
            eprintln!("skipped {}: a linked library is missing on this host", test.path.display());
            return false;
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (text(&result.stdout), stderr, result.code(), result.signal())
    } else {
        let objects = compile_c_sources(test, &work);
        let build = build_native(&work, false, BackendChoice::Cranelift, None, &objects)
            .unwrap_or_else(|error| panic!("`paco build` failed for {place}: {error}"));
        let result = run_binary(&work.join("input.paco"), &work, test, &stdin_of(&test.path));
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (
            format!("{}{}", build.stdout, text(&result.stdout)),
            format!("{}{}", build.stderr, text(&result.stderr)),
            result.code(),
            result.signal(),
        )
    };

    let strip = |text: &str| paco_test_harness::strip_dir(text, &test.path);
    assert_eq!(strip(&stdout), expected.stdout, "`paco run` stdout mismatch for test at {place}");
    if let Some(expected_stderr) = &expected.stderr {
        assert_stderr(test, "paco run", &stderr, expected_stderr, &test.path);
    }
    assert_status(test, "paco run", code, signal, expected.exit, &place);

    if test.build {
        std::thread::scope(|scope| {
            let handles: Vec<_> = build_legs()
                .iter()
                .map(|&(leg, release, backend, link)| {
                    scope.spawn(move || (leg, release, build_and_run(test, leg, release, backend, link, None)))
                })
                .collect();
            for handle in handles {
                let (leg, release, output) = handle.join().expect("build leg panicked");
                let Some(output) = output else { continue };
                let expected = test.expected_run(release);
                let place = test.path.display();
                assert!(!output.timed_out, "`{leg}` timed out after {} s for test at {place}", test.timeout.as_secs());
                assert_eq!(output.stdout, expected.stdout, "`{leg}` stdout mismatch for test at {place}");
                if let Some(expected_stderr) = &expected.stderr {
                    assert_stderr(test, leg, &output.stderr, expected_stderr, &test.path);
                }
                assert_status(test, leg, output.code, output.signal, expected.exit, &place);
            }
        });
    }
    if test.comptime_differential {
        let variant = comptime_variant(&fs::read_to_string(&test.input).expect("conformance input should be readable"));
        for (leg, release, backend) in [
            ("comptime-cranelift-debug", false, BackendChoice::Cranelift),
            ("comptime-llvm-release", true, BackendChoice::Llvm),
        ]
        .into_iter()
        .filter(|&(_, _, backend)| crate::llvm_backend() || backend != BackendChoice::Llvm)
        {
            let output = build_and_run(test, leg, release, backend, LinkChoice::Static, Some(&variant))
                .expect("comptime cases link statically");
            assert_eq!(
                output.stdout,
                test.expected_run(release).stdout,
                "`{leg}` (every print evaluated at compile time) disagrees for test at {}",
                test.path.display()
            );
        }
    }
    true
}

fn assert_not_timed_out(test: &GoldenTest, result: &process::ProcessResult) {
    assert!(!result.timed_out, "timed out after {} s for test at {}", test.timeout.as_secs(), test.path.display());
}

fn assert_status(
    test: &GoldenTest,
    leg: &str,
    code: Option<i32>,
    signal: Option<i32>,
    expected_exit: i32,
    place: &dyn std::fmt::Display,
) {
    if let Some(expected) = &test.signal {
        let number =
            process::signal_number(expected).unwrap_or_else(|| panic!("`{expected}` has no number on this host"));
        assert_eq!(signal, Some(number), "`{leg}` signal for test at {place}");
    } else {
        assert_eq!(code, Some(expected_exit), "`{leg}` exit status for test at {place}");
    }
}

/// The `stderr` key decides whether the whole stream or an ordered
/// subsequence of its lines must match `expected`.
fn assert_stderr(test: &GoldenTest, leg: &str, actual: &str, expected: &str, place: &Path) {
    let actual = paco_test_harness::strip_dir(&actual.replace("\r\n", "\n"), place);
    match test.stderr_mode {
        StderrMode::Exact => assert_eq!(
            actual.trim_end_matches('\n'),
            expected.trim_end_matches('\n'),
            "`{leg}` stderr mismatch for test at {}",
            place.display()
        ),
        StderrMode::Contains => {
            if let Err(missing) = contains_in_order(&actual, expected) {
                panic!(
                    "`{leg}` stderr for test at {} is missing {missing:?} in order; got:\n{actual}",
                    place.display()
                );
            }
        }
    }
}

/// Every line of `expected` appears in `actual`, in order, with other lines
/// allowed between them.
fn contains_in_order(actual: &str, expected: &str) -> Result<(), String> {
    let mut actual = actual.lines();
    for line in expected.lines() {
        if !actual.any(|candidate| candidate == line) {
            return Err(line.to_string());
        }
    }
    Ok(())
}

/// `paco run`, and `paco build` for a `build` case, must fail with the
/// golden diagnostics.
fn check_fail(test: &GoldenTest) {
    let work = work_dir(&test.path, "fail");
    let expected = fs::read_to_string(&test.expected)
        .unwrap_or_else(|e| panic!("failed to read expected file {}: {e}", test.expected.display()));
    let expected = expected.replace("\r\n", "\n");
    let result = run_compiler(test, ["run", "input.paco"], &work, &stdin_of(&test.path));
    assert_not_timed_out(test, &result);
    if result.code() == Some(0) {
        panic!(
            "Test {} failed: expected failure, but successfully ran with stdout: {}",
            test.path.display(),
            String::from_utf8_lossy(&result.stdout)
        );
    }
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_stderr(test, "paco run", &stderr, &expected, &test.path);
    assert_registered_codes(&stderr);
    if test.build {
        let build =
            build_native(&work, false, BackendChoice::Cranelift, None, &[]).expect_err("expected `paco build` to fail");
        assert_stderr(test, "paco build", &build, &expected, &test.path);
        assert_registered_codes(&build);
    }
}

/// Every code a failing case emits must be a key of the diagnostics registry,
/// so no check can ship with an unregistered code.
fn assert_registered_codes(stderr: &str) {
    let registry_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join("docs").join("diagnostics").join("registry.toml");
    let registry: toml::Table = fs::read_to_string(&registry_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", registry_path.display()))
        .parse()
        .expect("the diagnostics registry should be valid TOML");
    for line in stderr.lines() {
        let Some((_, rest)) =
            ["error[", "warning["].iter().find_map(|prefix| line.strip_prefix(prefix).map(|rest| (prefix, rest)))
        else {
            continue;
        };
        let code = rest.split(']').next().unwrap_or_default();
        let code = code.strip_prefix("PACO-").unwrap_or(code);
        assert!(registry.contains_key(code), "diagnostic code `{code}` is not in registry.toml: {line}");
    }
}

/// `paco check` must accept the input and its standard error must match the
/// case, so a warning can be pinned with `kind = "check"`.
fn check_check(test: &GoldenTest) {
    let work = work_dir(&test.path, "check");
    let expected = fs::read_to_string(&test.expected)
        .unwrap_or_else(|e| panic!("failed to read expected file {}: {e}", test.expected.display()));
    let expected = expected.replace("\r\n", "\n");
    let result = run_compiler(test, ["check", "input.paco"], &work, &[]);
    assert_not_timed_out(test, &result);
    assert_eq!(
        result.code(),
        Some(0),
        "`paco check` failed for {}: exit status {:?}, stderr:\n{}",
        test.path.display(),
        result.code(),
        String::from_utf8_lossy(&result.stderr)
    );
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_stderr(test, "paco check", &stderr, &expected, &test.path);
}

/// The compiler binary itself, so the deadline covers compilation too.
fn run_compiler(test: &GoldenTest, args: [&str; 2], work: &Path, stdin: &[u8]) -> process::ProcessResult {
    let mut command = Command::new(env!("CARGO_BIN_EXE_paco-compile"));
    command.args(args).current_dir(work).envs(&test.env);
    process::run_with_timeout(&mut command, stdin, test.timeout)
        .unwrap_or_else(|error| panic!("failed to run `paco {}`: {error}", args[0]))
}

fn run_binary(input: &Path, work: &Path, test: &GoldenTest, stdin: &[u8]) -> process::ProcessResult {
    let mut command = Command::new(input.with_extension(std::env::consts::EXE_EXTENSION));
    command.current_dir(work).envs(&test.env);
    process::run_with_timeout(&mut command, stdin, test.timeout)
        .unwrap_or_else(|error| panic!("failed to run the program for {}: {error}", test.path.display()))
}

/// Compiles a case's `c_sources` into its scratch directory.
fn compile_c_sources(test: &GoldenTest, work: &Path) -> Vec<PathBuf> {
    if test.c_sources.is_empty() {
        return Vec::new();
    }
    let compiler = Toolchain::locate()
        .c_compiler()
        .unwrap_or_else(|| panic!("{} declares `c_sources` without a C compiler", test.path.display()));
    test.c_sources
        .iter()
        .map(|source| {
            let source = work.join(source);
            let stem = source
                .strip_prefix(work)
                .unwrap_or(&source)
                .to_string_lossy()
                .replace(['/', '\\'], "_")
                .trim_end_matches(".c")
                .to_string();
            let extension = if compiler.family == paco_link::toolchain::CCompilerFamily::Msvc { "obj" } else { "o" };
            let object = work.join(format!("{stem}.{extension}"));
            compiler.compile(&source, &object).unwrap_or_else(|error| panic!("{}: {error}", test.path.display()));
            object
        })
        .collect()
}

struct LegOutput {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    signal: Option<i32>,
    timed_out: bool,
}

/// `None` for a static leg of a program with `extern` blocks, which only
/// links dynamically.
fn build_and_run(
    test: &GoldenTest,
    leg: &str,
    release: bool,
    backend: BackendChoice,
    link: LinkChoice,
    source: Option<&str>,
) -> Option<LegOutput> {
    let work = work_dir(&test.path, leg);
    let input = work.join("input.paco");
    if let Some(source) = source {
        fs::write(&input, source).expect("test source should be writable");
    }
    let objects = compile_c_sources(test, &work);
    let build = build_native(&work, release, backend, Some(link), &objects);
    match build {
        Ok(_) => {}
        Err(err) if link == LinkChoice::Static && err.contains("PACO-E0804") => return None,
        Err(err) if err.contains(LIBRARY_MISSING) => {
            eprintln!("skipped {} ({leg}): a linked library is missing on this host: {err}", test.path.display());
            return None;
        }
        Err(err) => panic!("`paco build` ({leg}) failed for {}: {err}", test.path.display()),
    }
    let result = run_binary(&input, &work, test, &stdin_of(&test.path));
    let text =
        |bytes: &[u8]| paco_test_harness::strip_dir(&String::from_utf8_lossy(bytes).replace("\r\n", "\n"), &work);
    Some(LegOutput {
        stdout: text(&result.stdout),
        stderr: text(&result.stderr),
        code: result.code(),
        signal: result.signal(),
        timed_out: result.timed_out,
    })
}

/// `paco build` for one leg; `Ok` carries what it printed at compile time.
fn build_native(
    work: &Path,
    release: bool,
    backend: BackendChoice,
    link: Option<LinkChoice>,
    extra_objects: &[PathBuf],
) -> Result<paco_driver::DriverOutput, String> {
    let build = Cli {
        json: false,
        command: Commands::Build {
            path: Some(work.join("input.paco")),
            release,
            symbols: false,
            target: None,
            backend: Some(backend),
            link,
            sysroot: None,
            search_dir: Vec::new(),
            extra_objects: extra_objects.to_vec(),
            deny_warnings: false,
            no_cache: false,
            output: None,
        },
    };
    run(build).map_err(|error| paco_test_harness::strip_dir(&error, work).replace("\r\n", "\n"))
}

/// A fresh copy of the case directory for one run, which is also the
/// program's working directory: the program reads its fixture files by
/// their own names, and what it writes stays apart from the other runs.
pub fn work_dir(test_dir: &Path, leg: &str) -> crate::scratch::Scratch {
    let name = test_dir.file_name().expect("case directory should have a name").to_string_lossy();
    let work = crate::scratch::dir(&format!("conformance-{name}-{leg}"));
    copy_dir(test_dir, &work);
    work
}

/// The case's `input.stdin`, piped to every run of the program; empty when
/// there is none.
pub fn stdin_of(test_dir: &Path) -> Vec<u8> {
    fs::read(test_dir.join("input.stdin")).unwrap_or_default()
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("copy destination should be creatable");
    for entry in fs::read_dir(from).expect("copy source should be a readable directory") {
        let entry = entry.expect("directory entry should be readable");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type should be readable").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("file should be copyable");
        }
    }
}

/// `source` with every `print(e)` statement of `main` rewritten to
/// `print(comptime { e })`.
fn comptime_variant(source: &str) -> String {
    use paco_syntax::ast::{Expr, Item, Stmt};
    let mut sources = paco_span::SourceMap::new();
    let file = sources.add_file("input.paco", source);
    let mut reporter = paco_diag::Reporter::new();
    let tokens = paco_syntax::lex::lex(
        sources.source(file).expect("source map should hold the file just added"),
        file,
        &mut reporter,
    );
    let module = paco_syntax::parse::parse_unplaced(&tokens, &mut reporter).expect("conformance input parses");
    let mut arguments = Vec::new();
    for item in &module.items {
        let Item::Fn(function) = item else { continue };
        if function.name != "main" {
            continue;
        }
        let statements = function.body.stmts.iter().filter_map(|statement| match statement {
            Stmt::Expr(expr) => Some(expr),
            _ => None,
        });
        for expr in statements.chain(function.body.tail.as_deref()) {
            if let Expr::Call { callee, args, .. } = expr
                && matches!(callee.as_ref(), Expr::Ident(name, _) if name == "print")
                && let [arg] = args.as_slice()
            {
                arguments.push(paco_syntax::parse::expr_span(arg));
            }
        }
    }
    let mut variant = source.to_string();
    for span in arguments.iter().rev() {
        variant.insert_str(span.end(), " }");
        variant.insert_str(span.start(), "comptime { ");
    }
    variant
}

#[cfg(test)]
mod harness_self_tests {
    use super::*;

    fn case(flags: &str, input: &str, expected: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("flags.toml"), flags).unwrap();
        fs::write(dir.path().join("input.paco"), input).unwrap();
        if flags.contains("kind = \"run\"") {
            fs::write(dir.path().join("expected.stdout"), expected).unwrap();
        } else {
            fs::write(dir.path().join("expected.stderr"), expected).unwrap();
        }
        dir
    }

    fn discovered(dir: &tempfile::TempDir) -> Vec<GoldenTest> {
        discover_golden_tests(dir.path(), 2).unwrap()
    }

    /// Runs one case and returns the panic its failure produced, if any.
    fn run_failing(tests: Vec<GoldenTest>) -> String {
        match catch_unwind(AssertUnwindSafe(|| run_cases(tests))) {
            Ok(()) => panic!("the case was expected to fail"),
            Err(payload) => panic_message(payload.as_ref()),
        }
    }

    #[test]
    fn a_hanging_program_fails_with_the_timeout_message() {
        let dir = case("kind = \"run\"\ntimeout_s = 1\n", "fn main() { loop { } }\n", "");
        let message = run_failing(discovered(&dir));
        assert!(message.contains("timed out after 1 s"), "{message}");
    }

    #[test]
    fn a_failing_case_does_not_hide_the_ones_after_it() {
        let dir = tempfile::tempdir().unwrap();
        for (name, output) in [("a", "2\n"), ("b", "1\n"), ("c", "3\n")] {
            let case = dir.path().join(name);
            fs::create_dir(&case).unwrap();
            fs::write(case.join("flags.toml"), "kind = \"run\"\n").unwrap();
            fs::write(case.join("input.paco"), "fn main() { print(1) }\n").unwrap();
            fs::write(case.join("expected.stdout"), output).unwrap();
        }
        let message = run_failing(discovered(&dir));
        assert!(message.contains("2 of 3 cases failed"), "{message}");
        let named = |name: &str| message.contains(&format!("{}: ", dir.path().join(name).display()));
        assert!(named("a") && !named("b") && named("c"), "{message}");
    }

    #[test]
    fn a_check_case_with_an_error_fails_and_names_the_exit_status() {
        let dir = case("kind = \"check\"\n", "fn main() { let x: i64 = \"s\"; }\n", "");
        let message = run_failing(discovered(&dir));
        assert!(message.contains("exit status Some(1)"), "{message}");
    }

    #[test]
    fn contains_accepts_lines_with_extras_between_and_rejects_reordering() {
        assert!(contains_in_order("a\nnoise\nb\nmore\n", "a\nb\n").is_ok());
        assert!(contains_in_order("b\nnoise\na\n", "a\nb\n").is_err());
        assert!(contains_in_order("", "").is_ok());
    }

    #[test]
    fn a_selection_of_only_skipped_cases_fails_the_run() {
        let other = if std::env::consts::OS == "windows" { "linux" } else { "windows" };
        let dir = case(&format!("kind = \"run\"\nplatforms = [\"{other}\"]\n"), "fn main() {}\n", "");
        let message = run_failing(discovered(&dir));
        assert!(message.contains("every conformance case was skipped"), "{message}");
    }

    #[test]
    fn c_sources_need_a_compiler_and_never_skip_under_ci() {
        let sources = [PathBuf::from("helper.c")];
        assert_eq!(
            c_source_support(&sources, None, true),
            CSourceSupport::Fail("`c_sources` needs a C compiler and CI is set".to_string())
        );
        assert!(matches!(c_source_support(&sources, None, false), CSourceSupport::Skip(_)));
        let compiler = CCompiler { path: PathBuf::from("cc"), family: paco_link::toolchain::CCompilerFamily::Gnu };
        assert_eq!(c_source_support(&sources, Some(compiler), true), CSourceSupport::Available);
        assert_eq!(c_source_support(&[], None, true), CSourceSupport::Available);
    }

    #[test]
    fn a_c_file_with_a_warning_fails_at_the_c_compile_step() {
        if Toolchain::locate().c_compiler().is_none() {
            eprintln!("skipped: no host C compiler");
            return;
        }
        let dir = case("kind = \"run\"\nc_sources = [\"helper.c\"]\n", "fn main() {}\n", "");
        fs::write(dir.path().join("helper.c"), "int f(void) { int unused; return 0; }\n").unwrap();
        let tests = discovered(&dir);
        let work = work_dir(&tests[0].path, "c-warning");
        let message = match catch_unwind(AssertUnwindSafe(|| {
            compile_c_sources(&tests[0], &work);
        })) {
            Ok(_) => panic!("an unused variable must fail under -Werror"),
            Err(payload) => panic_message(payload.as_ref()),
        };
        assert!(message.contains("failed to compile"), "{message}");
    }
}
