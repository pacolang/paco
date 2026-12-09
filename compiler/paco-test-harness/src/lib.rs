//! Golden test discovery for Paco compiler conformance tests.

use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use walkdir::WalkDir;

pub mod process;

pub type HarnessResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TestKind {
    Fail,
    Run,
    /// `paco check` must accept the input and print no error; `expected.stderr`
    /// is compared, so a case can pin a warning.
    Check,
}

/// How much of the compiler's or program's standard error a case pins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StderrMode {
    /// The whole stream equals `expected.stderr`.
    Exact,
    /// Every line of `expected.stderr` appears in order, other lines between.
    Contains,
}

/// The systems a case runs on, by the names `std::env::consts::OS` uses.
pub const PLATFORMS: [&str; 3] = ["linux", "macos", "windows"];

/// The signals a `signal` case may expect.
pub const SIGNALS: [&str; 9] =
    ["SIGABRT", "SIGBUS", "SIGFPE", "SIGILL", "SIGKILL", "SIGPIPE", "SIGSEGV", "SIGTERM", "SIGTRAP"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoldenStatus {
    Active,
    Skipped { feature_min: u32 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoldenTest {
    pub path: PathBuf,
    pub input: PathBuf,
    pub expected: PathBuf,
    pub kind: TestKind,
    pub feature_min: u32,
    pub build: bool,
    /// The exit status a `run` case's compiled program ends with.
    pub exit: i32,
    /// `exit` for release builds, when it differs.
    pub release_exit: i32,
    /// Also run the program with every `print(e)` in `main` evaluated at
    /// compile time, as `print(comptime { e })`, expecting the same output.
    pub comptime_differential: bool,
    /// How long the compiler or the compiled program may run.
    pub timeout: Duration,
    pub stderr_mode: StderrMode,
    /// The systems the case runs on; empty means every system.
    pub platforms: Vec<String>,
    /// Variables added to the compiled program's environment.
    pub env: BTreeMap<String, String>,
    /// The signal the program must end with instead of an exit status.
    pub signal: Option<String>,
    /// C files compiled and linked into the program.
    pub c_sources: Vec<PathBuf>,
    pub status: GoldenStatus,
}

impl GoldenTest {
    /// Why the case does not run on this host, or `None` when it does.
    pub fn platform_skip(&self) -> Option<String> {
        if self.platforms.is_empty() || self.platforms.iter().any(|platform| platform == std::env::consts::OS) {
            None
        } else {
            Some(format!("not on {}", std::env::consts::OS))
        }
    }
}

/// What a compiled `run` case must produce in one profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpectedRun {
    pub stdout: String,
    pub stderr: Option<String>,
    pub exit: i32,
}

impl GoldenTest {
    /// `expected.stdout`/`expected.stderr`, overridden for release builds by
    /// `expected.release.stdout`/`expected.release.stderr` when present.
    pub fn expected_run(&self, release: bool) -> ExpectedRun {
        let read = |name: &str| fs::read_to_string(self.path.join(name)).ok().map(|text| text.replace("\r\n", "\n"));
        let (release_stdout, release_stderr) =
            if release { (read("expected.release.stdout"), read("expected.release.stderr")) } else { (None, None) };
        ExpectedRun {
            stdout: release_stdout.or_else(|| read("expected.stdout")).unwrap_or_default(),
            stderr: release_stderr.or_else(|| read("expected.stderr")),
            exit: if release { self.release_exit } else { self.exit },
        }
    }
}

pub fn discover_golden_tests(root: impl AsRef<Path>, current_feature_level: u32) -> HarnessResult<Vec<GoldenTest>> {
    let root = root.as_ref();
    if !root.exists() {
        return Ok(Vec::new());
    }

    let mut tests = Vec::new();
    for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() || entry.file_name() != "flags.toml" {
            continue;
        }
        tests.push(read_golden_test(entry.path(), current_feature_level)?);
    }

    tests.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(tests)
}

fn read_golden_test(flags_path: &Path, current_feature_level: u32) -> HarnessResult<GoldenTest> {
    let dir = flags_path.parent().ok_or_else(|| format!("flags file has no parent: {}", flags_path.display()))?;
    let flags = fs::read_to_string(flags_path)?;
    let flags: toml::Value = flags.parse()?;
    let table = flags.as_table().ok_or_else(|| format!("{}: `flags.toml` must be a table", flags_path.display()))?;
    const KNOWN: [&str; 12] = [
        "kind",
        "feature_min",
        "build",
        "exit",
        "release_exit",
        "comptime_differential",
        "timeout_s",
        "stderr",
        "platforms",
        "env",
        "signal",
        "c_sources",
    ];
    for key in table.keys() {
        if !KNOWN.contains(&key.as_str()) {
            return Err(format!("{}: unknown key `{key}` in flags.toml", flags_path.display()).into());
        }
    }

    let kind = match flags.get("kind").and_then(toml::Value::as_str) {
        Some("fail") => TestKind::Fail,
        Some("run") => TestKind::Run,
        Some("check") => TestKind::Check,
        Some(other) => return Err(format!("unknown golden test kind `{other}`").into()),
        None => return Err("golden test flags.toml is missing `kind`".into()),
    };
    let feature_min = flags.get("feature_min").and_then(toml::Value::as_integer).unwrap_or(0).try_into()?;

    let build = flags.get("build").and_then(toml::Value::as_bool).unwrap_or(false);
    let exit: i32 = flags.get("exit").and_then(toml::Value::as_integer).unwrap_or(0).try_into()?;
    let release_exit: i32 =
        flags.get("release_exit").and_then(toml::Value::as_integer).map_or(Ok(exit), i32::try_from)?;
    let expected = match kind {
        TestKind::Fail | TestKind::Check => dir.join("expected.stderr"),
        TestKind::Run => dir.join("expected.stdout"),
    };

    let timeout_s = flags.get("timeout_s").and_then(toml::Value::as_integer).unwrap_or(60);
    let timeout_s = u64::try_from(timeout_s)
        .ok()
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| format!("{}: `timeout_s` must be a positive number of seconds", flags_path.display()))?;
    let timeout = Duration::from_secs(timeout_s);

    let stderr_mode = match flags.get("stderr").and_then(toml::Value::as_str) {
        None | Some("exact") => StderrMode::Exact,
        Some("contains") => StderrMode::Contains,
        Some(other) => {
            return Err(format!(
                "{}: unknown `stderr` mode `{other}` (expected `exact` or `contains`)",
                flags_path.display()
            )
            .into());
        }
    };

    let platforms = read_platforms(flags.get("platforms"), flags_path)?;
    let env = read_env(flags.get("env"), flags_path)?;
    let signal = read_signal(flags.get("signal"), flags_path, &platforms)?;
    let c_sources = read_c_sources(flags.get("c_sources"), flags_path)?;

    let status =
        if feature_min > current_feature_level { GoldenStatus::Skipped { feature_min } } else { GoldenStatus::Active };

    Ok(GoldenTest {
        path: dir.to_path_buf(),
        input: dir.join("input.paco"),
        expected,
        kind,
        feature_min,
        build,
        exit,
        release_exit,
        comptime_differential: flags.get("comptime_differential").and_then(toml::Value::as_bool).unwrap_or(false),
        timeout,
        stderr_mode,
        platforms,
        env,
        signal,
        c_sources,
        status,
    })
}

fn read_platforms(value: Option<&toml::Value>, flags_path: &Path) -> HarnessResult<Vec<String>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let list =
        value.as_array().ok_or_else(|| format!("{}: `platforms` must be an array of strings", flags_path.display()))?;
    list.iter()
        .map(|value| {
            let name = value
                .as_str()
                .ok_or_else(|| format!("{}: `platforms` must be an array of strings", flags_path.display()))?;
            if !PLATFORMS.contains(&name) {
                return Err(format!(
                    "{}: unknown platform `{name}` (expected one of {})",
                    flags_path.display(),
                    PLATFORMS.join(", ")
                )
                .into());
            }
            Ok(name.to_string())
        })
        .collect()
}

fn read_env(value: Option<&toml::Value>, flags_path: &Path) -> HarnessResult<BTreeMap<String, String>> {
    let Some(value) = value else { return Ok(BTreeMap::new()) };
    let table =
        value.as_table().ok_or_else(|| format!("{}: `env` must be a table of strings", flags_path.display()))?;
    table
        .iter()
        .map(|(name, value)| {
            let value =
                value.as_str().ok_or_else(|| format!("{}: `env.{name}` must be a string", flags_path.display()))?;
            Ok((name.clone(), value.to_string()))
        })
        .collect()
}

fn read_signal(value: Option<&toml::Value>, flags_path: &Path, platforms: &[String]) -> HarnessResult<Option<String>> {
    let Some(name) = value.and_then(toml::Value::as_str) else { return Ok(None) };
    if !SIGNALS.contains(&name) {
        return Err(format!(
            "{}: unknown signal `{name}` (expected one of {})",
            flags_path.display(),
            SIGNALS.join(", ")
        )
        .into());
    }
    if platforms.is_empty() || platforms.iter().any(|platform| platform == "windows") {
        return Err(
            format!("{}: `signal = \"{name}\"` needs `platforms` without `windows`", flags_path.display()).into()
        );
    }
    Ok(Some(name.to_string()))
}

fn read_c_sources(value: Option<&toml::Value>, flags_path: &Path) -> HarnessResult<Vec<PathBuf>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let list = value
        .as_array()
        .ok_or_else(|| format!("{}: `c_sources` must be an array of file names", flags_path.display()))?;
    list.iter()
        .map(|value| {
            let name = value
                .as_str()
                .ok_or_else(|| format!("{}: `c_sources` must be an array of file names", flags_path.display()))?;
            let path = Path::new(name);
            if path.is_absolute() || path.components().any(|part| part.as_os_str() == "..") {
                return Err(format!(
                    "{}: `c_sources` entry `{name}` must stay inside the case directory",
                    flags_path.display()
                )
                .into());
            }
            Ok(path.to_path_buf())
        })
        .collect()
}

/// Finite-difference checks of gradients in conformance programs: a central
/// difference `(f(x + h) - f(x - h)) / (2 h)` agrees with the gradient when
/// `|gradient - difference| <= tolerance * (1 + |difference|)`. Each entry is
/// `(width, h, tolerance)`; the reduced widths are compared after widening,
/// and a gradient in them is also checked against the rounded `f32` one to
/// within one unit in the last place.
pub const FINITE_DIFFERENCES: [(&str, f64, f64); 4] =
    [("f64", 0.000001, 0.000001), ("f32", 0.001, 0.001), ("f16", 0.1, 0.05), ("bf16", 0.25, 0.1)];

pub fn finite_difference_agrees(width: &str, gradient: f64, difference: f64) -> bool {
    let (_, _, tolerance) =
        FINITE_DIFFERENCES.iter().find(|(name, ..)| *name == width).copied().unwrap_or(FINITE_DIFFERENCES[0]);
    (gradient - difference).abs() <= tolerance * (1.0 + difference.abs())
}

/// `text` with every `dir` prefix of a path removed, whichever separator
/// follows it (`/`, or `\` on Windows).
pub fn strip_dir(text: &str, dir: &Path) -> String {
    let dir = dir.display();
    text.replace(&format!("{dir}/"), "").replace(&format!("{dir}\\"), "")
}

/// Checks that every `(leg, output)` pair produced the same output as the
/// first one, naming the first leg that disagrees.
pub fn differential(legs: &[(&str, String)]) -> Result<(), String> {
    let Some((reference, expected)) = legs.first() else {
        return Ok(());
    };
    match legs.iter().find(|(_, output)| output != expected) {
        Some((leg, output)) => {
            Err(format!("`{leg}` disagrees with `{reference}`:\n{reference}: {expected:?}\n{leg}: {output:?}"))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{differential, finite_difference_agrees};

    #[test]
    fn finite_differences_accept_within_the_tolerance_of_their_width() {
        let f = |x: f64| x * x * x;
        let h = 0.000001;
        let difference = (f(2.0 + h) - f(2.0 - h)) / (2.0 * h);
        assert!(finite_difference_agrees("f64", 12.0, difference));
        assert!(!finite_difference_agrees("f64", 12.1, difference));
        assert!(finite_difference_agrees("bf16", 12.5, 12.0));
    }

    #[test]
    fn differential_names_the_disagreeing_leg() {
        let agree = [("run", "1\n".to_string()), ("llvm", "1\n".to_string())];
        assert!(differential(&agree).is_ok());
        let mismatched = [("run", "1\n".to_string()), ("cranelift", "1\n".to_string()), ("llvm", "2\n".to_string())];
        let error = differential(&mismatched).unwrap_err();
        assert!(error.starts_with("`llvm` disagrees with `run`"), "{error}");
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    fn case(flags: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("flags.toml"), flags).unwrap();
        std::fs::write(dir.path().join("input.paco"), "fn main() {}\n").unwrap();
        dir
    }

    fn read(dir: &tempfile::TempDir) -> HarnessResult<GoldenTest> {
        read_golden_test(&dir.path().join("flags.toml"), 2)
    }

    #[test]
    fn the_existing_keys_keep_their_defaults() {
        let dir = case("kind = \"run\"\nbuild = true\n");
        let test = read(&dir).unwrap();
        assert_eq!(test.kind, TestKind::Run);
        assert_eq!(test.timeout, Duration::from_secs(60));
        assert_eq!(test.stderr_mode, StderrMode::Exact);
        assert!(test.platforms.is_empty());
        assert!(test.env.is_empty());
        assert_eq!(test.signal, None);
        assert!(test.c_sources.is_empty());
        assert_eq!(test.expected, dir.path().join("expected.stdout"));
    }

    #[test]
    fn check_kind_reads_expected_stderr() {
        let dir = case("kind = \"check\"\n");
        let test = read(&dir).unwrap();
        assert_eq!(test.kind, TestKind::Check);
        assert_eq!(test.expected, dir.path().join("expected.stderr"));
    }

    #[test]
    fn the_seven_new_keys_are_read() {
        let dir = case(
            "kind = \"run\"\ntimeout_s = 3\nstderr = \"contains\"\nplatforms = [\"linux\", \"macos\"]\n\
             env = { NAME = \"value\" }\nsignal = \"SIGABRT\"\nc_sources = [\"helper.c\"]\n",
        );
        let test = read(&dir).unwrap();
        assert_eq!(test.timeout, Duration::from_secs(3));
        assert_eq!(test.stderr_mode, StderrMode::Contains);
        assert_eq!(test.platforms, vec!["linux".to_string(), "macos".to_string()]);
        assert_eq!(test.env.get("NAME").map(String::as_str), Some("value"));
        assert_eq!(test.signal.as_deref(), Some("SIGABRT"));
        assert_eq!(test.c_sources, [PathBuf::from("helper.c")]);
    }

    #[test]
    fn an_unknown_key_fails_the_case_and_is_named() {
        let dir = case("kind = \"run\"\nkindd = \"run\"\n");
        let error = read(&dir).unwrap_err().to_string();
        assert!(error.contains("unknown key `kindd`"), "{error}");
    }

    #[test]
    fn an_unknown_platform_fails_the_case_and_is_named() {
        let dir = case("kind = \"run\"\nplatforms = [\"windwos\"]\n");
        let error = read(&dir).unwrap_err().to_string();
        assert!(error.contains("unknown platform `windwos`"), "{error}");
    }

    #[test]
    fn a_signal_needs_platforms_without_windows() {
        let dir = case("kind = \"run\"\nsignal = \"SIGABRT\"\n");
        assert!(read(&dir).unwrap_err().to_string().contains("needs `platforms` without `windows`"));

        let dir = case("kind = \"run\"\nplatforms = [\"linux\", \"windows\"]\nsignal = \"SIGABRT\"\n");
        assert!(read(&dir).unwrap_err().to_string().contains("needs `platforms` without `windows`"));
    }

    #[test]
    fn a_timeout_of_zero_is_rejected() {
        let dir = case("kind = \"run\"\ntimeout_s = 0\n");
        assert!(read(&dir).unwrap_err().to_string().contains("positive"));
    }

    #[test]
    fn a_c_source_must_stay_inside_the_case_directory() {
        let dir = case("kind = \"run\"\nc_sources = [\"../helper.c\"]\n");
        assert!(read(&dir).unwrap_err().to_string().contains("must stay inside"));
    }

    #[test]
    fn a_platform_list_without_the_host_skips_the_case() {
        let other = if std::env::consts::OS == "windows" { "linux" } else { "windows" };
        let dir = case(&format!("kind = \"run\"\nplatforms = [\"{other}\"]\n"));
        let test = read(&dir).unwrap();
        let expected = format!("not on {}", std::env::consts::OS);
        assert_eq!(test.platform_skip().as_deref(), Some(expected.as_str()));

        let dir = case(&format!("kind = \"run\"\nplatforms = [\"{}\"]\n", std::env::consts::OS));
        assert_eq!(read(&dir).unwrap().platform_skip(), None);
    }
}

#[derive(Debug)]
pub enum TargetRun {
    Ran(std::process::Output),
    Skipped(String),
}

/// Runs `binary`, built for `target`, natively when it targets the host's
/// OS and architecture, else, on a Linux host, a Linux binary under
/// `qemu-<arch>` from `PATH` (with `sysroot` as the dynamic loader prefix).
/// `run` runs the command built for it (`Command::output`, or one that also
/// sets its working directory and stdin).
pub fn run_for_target(
    binary: &Path,
    target: &str,
    sysroot: Option<&Path>,
    run: impl FnMut(&mut std::process::Command) -> std::io::Result<std::process::Output>,
) -> TargetRun {
    run_for_target_with_path(binary, target, sysroot, &std::env::var_os("PATH").unwrap_or_default(), run)
}

fn run_for_target_with_path(
    binary: &Path,
    target: &str,
    sysroot: Option<&Path>,
    path: &std::ffi::OsStr,
    mut run: impl FnMut(&mut std::process::Command) -> std::io::Result<std::process::Output>,
) -> TargetRun {
    let arch = target.split('-').next().unwrap_or(target);
    let target_os = if target.contains("-linux") {
        "linux"
    } else if target.contains("-apple-") {
        "macos"
    } else if target.contains("-windows") {
        "windows"
    } else {
        std::env::consts::OS
    };
    if target_os != std::env::consts::OS && !(target_os == "linux" && cfg!(target_os = "linux")) {
        return TargetRun::Skipped(format!("skipped: a {target} binary cannot run on a {} host", std::env::consts::OS));
    }
    let mut command = if arch == std::env::consts::ARCH {
        std::process::Command::new(binary)
    } else {
        let qemu = format!("qemu-{arch}");
        let Some(found) = std::env::split_paths(path).map(|dir| dir.join(&qemu)).find(|file| file.is_file()) else {
            return TargetRun::Skipped(format!("skipped: {qemu} not installed"));
        };
        let mut command = std::process::Command::new(found);
        command.arg(binary);
        if let Some(root) = sysroot {
            command.env("QEMU_LD_PREFIX", root);
        }
        command
    };
    let mut attempts = 0;
    loop {
        match run(&mut command) {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => {
                return TargetRun::Ran(
                    result.unwrap_or_else(|error| panic!("failed to run {}: {error}", binary.display())),
                );
            }
        }
    }
}

#[cfg(test)]
mod target_run_tests {
    use super::*;

    fn host_target() -> String {
        match std::env::consts::OS {
            "linux" => format!("{}-unknown-linux-musl", std::env::consts::ARCH),
            "macos" => format!("{}-apple-darwin", std::env::consts::ARCH),
            _ => format!("{}-pc-windows-msvc", std::env::consts::ARCH),
        }
    }

    #[test]
    fn runs_host_binaries_natively() {
        let program = if cfg!(windows) { "C:/Windows/System32/hostname.exe" } else { "/usr/bin/true" };
        let TargetRun::Ran(output) = run_for_target_with_path(
            Path::new(program),
            &host_target(),
            None,
            "".as_ref(),
            std::process::Command::output,
        ) else {
            panic!("a host binary must run natively");
        };
        assert!(output.status.success());
    }

    #[cfg(target_os = "linux")]
    fn foreign_arch() -> &'static str {
        if std::env::consts::ARCH == "aarch64" { "x86_64" } else { "aarch64" }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn skips_linux_binaries_on_other_hosts() {
        let target = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
        let run =
            run_for_target_with_path(Path::new("/prog"), &target, None, "".as_ref(), std::process::Command::output);
        let TargetRun::Skipped(message) = run else {
            panic!("a Linux binary must not run on {}", std::env::consts::OS)
        };
        assert!(message.contains(&target), "{message}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn runs_foreign_binaries_under_qemu_from_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let qemu = dir.path().join(format!("qemu-{}", foreign_arch()));
        let script = dir.path().join("qemu.sh");
        fs::write(&script, "#!/bin/sh\necho \"$QEMU_LD_PREFIX $1 $(pwd -P)\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        // `cp` writes the stub, not this process: a write fd held here would
        // pass to any process another test thread forks meanwhile, and running
        // the stub could then fail with ETXTBSY (#234).
        assert!(std::process::Command::new("cp").arg(&script).arg(&qemu).status().unwrap().success());
        let target = format!("{}-unknown-linux-gnu", foreign_arch());
        let cwd = dir.path().canonicalize().unwrap();
        let run = run_for_target_with_path(
            Path::new("/prog"),
            &target,
            Some(Path::new("/root")),
            dir.path().as_os_str(),
            |command| command.current_dir(&cwd).output(),
        );
        let TargetRun::Ran(output) = run else { panic!("qemu on PATH must be used") };
        assert_eq!(String::from_utf8_lossy(&output.stdout), format!("/root /prog {}\n", cwd.display()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn skips_foreign_binaries_without_qemu() {
        let dir = tempfile::tempdir().unwrap();
        let target = format!("{}-unknown-linux-musl", foreign_arch());
        let run = run_for_target_with_path(
            Path::new("/prog"),
            &target,
            None,
            dir.path().as_os_str(),
            std::process::Command::output,
        );
        let TargetRun::Skipped(message) = run else { panic!("no qemu must skip") };
        assert_eq!(message, format!("skipped: qemu-{} not installed", foreign_arch()));
    }
}
