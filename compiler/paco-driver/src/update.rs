//! `paco update`, for a Paco that the install script installed. The script does
//! the work, the same one that installs: `scripts/install.sh`, or
//! `scripts/install.ps1` on Windows. This file decides which version.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use semver::Version;

use crate::{DriverOutput, json};

#[cfg(not(windows))]
const SCRIPT: &str = include_str!("../../../scripts/install.sh");
#[cfg(windows)]
const SCRIPT: &str = include_str!("../../../scripts/install.ps1");

/// The file the script leaves in each version's directory, holding its tag.
const MARKER: &str = ".paco-install";

struct Installation {
    /// The directory that holds one directory per version: `PACO_HOME`.
    root: PathBuf,
    version: Version,
}

pub(crate) fn update(check: bool) -> Result<DriverOutput, String> {
    let installation = installation()?;
    let current = &installation.version;
    let chosen = std::env::var("PACO_VERSION").ok().filter(|version| !version.is_empty());
    let target = match &chosen {
        Some(version) => version_of(version).map_err(|_| format!("PACO_VERSION is `{version}`, not a version"))?,
        None => latest(&installation)?,
    };
    json::result("installed", current.to_string());
    json::result("latest", target.to_string());
    json::result("update_available", chosen.as_ref().map_or(target > *current, |_| target != *current));
    let say = |line: String| Ok(DriverOutput { stdout: line + "\n", stderr: String::new() });
    if target == *current {
        let which = if chosen.is_some() { "the version asked for" } else { "the latest version" };
        return say(format!("paco {current} is {which}"));
    }
    if chosen.is_none() && target < *current {
        return say(format!("paco {current} is newer than the latest release, {target}"));
    }
    if check {
        return say(format!("paco {target} is available; this is paco {current}. `paco update` installs it."));
    }
    let output = run_script(&installation.root, &[], Some(&target), !json::active())?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr);
        return Err(format!("{details}paco {current} is still the version in use"));
    }
    Ok(DriverOutput { stdout: String::new(), stderr: String::new() })
}

fn installation() -> Result<Installation, String> {
    // `bin` is a link into the version's directory.
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|error| format!("cannot tell where paco is: {error}"))?;
    let exe = plain(&exe);
    let directory = exe.parent().and_then(Path::parent);
    let found = directory.and_then(|directory| {
        let tag = std::fs::read_to_string(directory.join(MARKER)).ok()?;
        Some((directory.parent()?.to_path_buf(), tag))
    });
    let Some((root, tag)) = found else {
        return Err(format!(
            "`paco update` only updates a paco that Paco's install script installed, and this one is `{}`.\n\
             Update it the way you installed it; nothing was changed.",
            exe.display()
        ));
    };
    let version =
        version_of(tag.trim()).map_err(|error| format!("`{MARKER}` does not hold a version: {tag:?}: {error}"))?;
    Ok(Installation { root, version })
}

fn version_of(tag: &str) -> Result<Version, semver::Error> {
    Version::parse(tag.strip_prefix('v').unwrap_or(tag))
}

/// Without the `\\?\` that `canonicalize` puts on Windows, which PowerShell does not take.
fn plain(path: &Path) -> PathBuf {
    match path.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

fn latest(installation: &Installation) -> Result<Version, String> {
    #[cfg(not(windows))]
    let flag = "--print-latest";
    #[cfg(windows)]
    let flag = "-PrintLatest";
    let output = run_script(&installation.root, &[flag], None, false)?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let tag = String::from_utf8_lossy(&output.stdout);
    version_of(tag.trim()).map_err(|error| format!("the latest release is `{}`, not a version: {error}", tag.trim()))
}

/// Runs the install script on `root`. Its output goes to the terminal when
/// `show`, and comes back otherwise.
fn run_script(root: &Path, args: &[&str], version: Option<&Version>, show: bool) -> Result<Output, String> {
    let script = ScriptFile::new()?;
    let mut command = interpreter(&script.0);
    command.args(args).env("PACO_HOME", root).stdin(Stdio::null());
    if let Some(version) = version {
        command.env("PACO_VERSION", format!("v{version}"));
    }
    let output = if show {
        command.status().map(|status| Output { status, stdout: Vec::new(), stderr: Vec::new() })
    } else {
        command.output()
    };
    output.map_err(|error| format!("failed to run `{}`: {error}", command.get_program().to_string_lossy()))
}

#[cfg(not(windows))]
fn interpreter(script: &Path) -> Command {
    let mut command = Command::new("sh");
    command.arg(script);
    command
}

#[cfg(windows)]
fn interpreter(script: &Path) -> Command {
    let mut command = Command::new("powershell.exe");
    command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(script);
    // A PowerShell 7 parent leaves its own module path, which Windows PowerShell cannot load from.
    command.env_remove("PSModulePath");
    command
}

/// The script in a file of its own, removed on drop.
struct ScriptFile(PathBuf);

impl ScriptFile {
    fn new() -> Result<Self, String> {
        let extension = if cfg!(windows) { "ps1" } else { "sh" };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let path =
            std::env::temp_dir().join(format!("paco-update-{}-{}.{extension}", std::process::id(), stamp.as_nanos()));
        // `create_new` refuses a file or link that someone else put there.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // A shell runs it: nobody else may write to it in the meantime.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path).map_err(|error| format!("cannot write `{}`: {error}", path.display()))?;
        let script = Self(path);
        std::io::Write::write_all(&mut file, SCRIPT.as_bytes())
            .map_err(|error| format!("cannot write `{}`: {error}", script.0.display()))?;
        Ok(script)
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
