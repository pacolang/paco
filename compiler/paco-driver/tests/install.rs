//! The install scripts, `scripts/install.sh` and `scripts/install.ps1`, and
//! `paco update`, against releases served from this process.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, OnceLock};

const TARGET: &str = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "x86_64-unknown-linux-gnu"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "aarch64-unknown-linux-gnu"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "aarch64-apple-darwin"
} else if cfg!(target_os = "macos") {
    "x86_64-apple-darwin"
} else {
    "x86_64-pc-windows-msvc"
};
const EXTENSION: &str = if cfg!(windows) { "zip" } else { "tar.gz" };
const EXE: &str = std::env::consts::EXE_SUFFIX;

#[derive(Default)]
struct Served {
    files: BTreeMap<String, Vec<u8>>,
    /// Paths whose download stops halfway.
    cut: Vec<String>,
}

/// GitHub's releases: the list of them, and each one's files.
struct Releases {
    url: String,
    served: Arc<Mutex<Served>>,
}

impl Releases {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port should be free");
        let url = format!("http://{}", listener.local_addr().expect("the listener should have an address"));
        let served = Arc::new(Mutex::new(Served::default()));
        let shared = Arc::clone(&served);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().expect("the stream should clone"));
                let mut request = String::new();
                if reader.read_line(&mut request).is_err() {
                    continue;
                }
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                    header.clear();
                }
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let path = path.split('?').next().unwrap_or_default().to_string();
                let served = shared.lock().expect("the files should not be poisoned");
                let (status, body) = match served.files.get(&path) {
                    Some(body) => ("200 OK", body.as_slice()),
                    None => ("404 Not Found", &[][..]),
                };
                let sent = if served.cut.contains(&path) { &body[..body.len() / 2] } else { body };
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(sent));
                let _ = stream.shutdown(Shutdown::Write);
            }
        });
        Self { url, served }
    }

    /// Lists `tags`, newest first, and serves an archive of each.
    fn publish(&self, tags: &[&str]) {
        let listed: Vec<String> = tags.iter().map(|tag| format!("{{\"tag_name\": \"{tag}\"}}")).collect();
        let mut served = self.served.lock().expect("the files should not be poisoned");
        served.files.insert("/releases".to_string(), format!("[{}]", listed.join(",")).into_bytes());
        for tag in tags {
            let (name, archive, sum) = archive_of(tag.trim_start_matches('v'));
            served.files.insert(format!("/download/{tag}/SHA256SUMS"), format!("{sum}  {name}\n").into_bytes());
            served.files.insert(format!("/download/{tag}/{name}"), archive);
        }
    }

    fn replace(&self, tag: &str, file: &str, content: &[u8]) {
        let mut served = self.served.lock().expect("the files should not be poisoned");
        served.files.insert(format!("/download/{tag}/{file}"), content.to_vec());
    }

    fn cut(&self, tag: &str) {
        let name = format!("paco-{}-{TARGET}.{EXTENSION}", tag.trim_start_matches('v'));
        self.served.lock().expect("the files should not be poisoned").cut.push(format!("/download/{tag}/{name}"));
    }

    /// `command`, told to take the releases from here.
    fn point(&self, command: &mut Command, home: &Path) {
        command
            .env("PACO_RELEASES_URL", format!("{}/releases", self.url))
            .env("PACO_DOWNLOAD_URL", format!("{}/download", self.url))
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("no_proxy", "127.0.0.1")
            .env_remove("PACO_VERSION")
            .env_remove("PACO_HOME");
    }

    fn install(&self, home: &Path, args: &[&str], environment: &[(&str, &str)]) -> Output {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts");
        let mut command = if cfg!(windows) {
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(scripts.join("install.ps1"));
            command.env_remove("PSModulePath");
            command
        } else {
            let mut command = Command::new("sh");
            command.arg(scripts.join("install.sh"));
            command
        };
        self.point(&mut command, home);
        command.args(args).envs(environment.iter().copied()).output().expect("the script should run")
    }
}

/// The bytes of an executable that prints a version, in place of `paco`.
fn stand_in() -> &'static [u8] {
    static BUILT: OnceLock<Vec<u8>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let directory = tempfile::tempdir().expect("temp dir should be creatable");
        let source = directory.path().join("stand_in.rs");
        fs::write(&source, "fn main() {\n    println!(\"paco stand-in\");\n}\n").expect("source should be writable");
        let binary = directory.path().join(format!("stand_in{EXE}"));
        let status = Command::new("rustc").arg(&source).arg("-o").arg(&binary).status().expect("rustc should run");
        assert!(status.success(), "the stand-in should compile");
        fs::read(&binary).expect("the stand-in should be readable")
    })
}

/// The name, bytes and SHA-256 of the archive of `version`, laid out as `scripts/dist.sh` does.
fn archive_of(version: &str) -> (String, Vec<u8>, String) {
    let directory = tempfile::tempdir().expect("temp dir should be creatable");
    let root = format!("paco-{version}-{TARGET}");
    for (path, content) in [("bin", None), ("lib/paco", Some(version))] {
        let path = directory.path().join(&root).join(path);
        fs::create_dir_all(&path).expect("the layout should be creatable");
        match content {
            Some(content) => fs::write(path.join("version"), content).expect("a file should be writable"),
            None => {
                let paco = path.join(format!("paco{EXE}"));
                fs::write(&paco, stand_in()).expect("the stand-in should be writable");
                #[cfg(unix)]
                fs::set_permissions(&paco, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                    .expect("the stand-in should be executable");
            }
        }
    }
    let name = format!("{root}.{EXTENSION}");
    let mut tar = if cfg!(windows) {
        let system = std::env::var_os("SystemRoot").expect("Windows sets SystemRoot");
        let mut tar = Command::new(Path::new(&system).join("System32/tar.exe"));
        tar.args(["-a", "-c", "-f"]);
        tar
    } else {
        let mut tar = Command::new("tar");
        tar.arg("-czf");
        tar
    };
    let status = tar.arg(&name).arg(&root).current_dir(directory.path()).status().expect("tar should run");
    assert!(status.success(), "the archive should be written");
    let archive = fs::read(directory.path().join(&name)).expect("the archive should be readable");
    let sum = sha256(&directory.path().join(&name));
    (name, archive, sum)
}

fn sha256(file: &Path) -> String {
    let output = if cfg!(windows) {
        Command::new("certutil").arg("-hashfile").arg(file).arg("SHA256").output()
    } else if cfg!(target_os = "macos") {
        Command::new("shasum").args(["-a", "256"]).arg(file).output()
    } else {
        Command::new("sha256sum").arg(file).output()
    }
    .expect("a checksum tool should run");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // `certutil` prints a line before the sum.
    let line = text.lines().nth(usize::from(cfg!(windows))).expect("the sum should be printed");
    line.split_whitespace().next().expect("the sum should be printed").to_string()
}

fn text(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

fn assert_ok(output: &Output) {
    assert!(output.status.success(), "{}", text(output));
}

/// The version in use: `bin` and `lib` both lead to it, and its `paco` runs.
fn in_use(root: &Path) -> String {
    let output = Command::new(root.join(format!("bin/paco{EXE}"))).arg("--version").output();
    assert_ok(&output.expect("the installed paco should run"));
    let version = fs::read_to_string(root.join("lib/paco/version")).expect("lib should lead to the version in use");
    let directory = fs::canonicalize(root.join(&version)).expect("the version in use should be installed");
    for name in ["bin", "lib"] {
        let leads = fs::canonicalize(root.join(name)).expect("the link should lead somewhere");
        assert_eq!(leads, directory.join(name), "{name} should lead to the version in use");
    }
    version
}

fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .expect("the installation should be a directory")
        .map(|entry| entry.expect("an entry should be readable").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn installs_the_latest_release_and_replaces_the_one_before() {
    let releases = Releases::start();
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    let root = home.path().join(".paco");

    releases.publish(&["v0.0.2-beta.1", "v0.0.1-rc.2", "v0.0.1-rc.1"]);
    let first = releases.install(home.path(), &[], &[]);
    assert_ok(&first);
    assert_eq!(in_use(&root), "0.0.1-rc.2", "with no final release, the latest candidate");
    assert!(text(&first).contains("add it to your PATH"), "{}", text(&first));

    // A final release wins over a newer candidate.
    releases.publish(&["v0.0.3-rc.1", "v0.0.2", "v0.0.1-rc.2"]);
    let second = releases.install(home.path(), &[], &[]);
    assert_ok(&second);
    assert_eq!(in_use(&root), "0.0.2");
    assert_eq!(entries(&root), ["0.0.2", "bin", "current", "lib"]);

    let chosen = releases.install(home.path(), &[], &[("PACO_VERSION", "0.0.1-rc.2")]);
    assert_ok(&chosen);
    assert_eq!(in_use(&root), "0.0.1-rc.2");

    let again = releases.install(home.path(), &[], &[("PACO_VERSION", "v0.0.1-rc.2")]);
    assert_ok(&again);
    assert!(text(&again).contains("already downloaded"), "{}", text(&again));

    // One that does not run is downloaded again.
    fs::remove_file(root.join(format!("0.0.1-rc.2/bin/paco{EXE}"))).expect("the binary should be removable");
    let repaired = releases.install(home.path(), &[], &[("PACO_VERSION", "v0.0.1-rc.2")]);
    assert_ok(&repaired);
    assert_eq!(in_use(&root), "0.0.1-rc.2");
}

#[test]
fn a_wrong_checksum_or_a_download_that_stops_leaves_the_version_in_use() {
    let releases = Releases::start();
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    let root = home.path().join(".paco");
    releases.publish(&["v0.0.1"]);
    assert_ok(&releases.install(home.path(), &[], &[]));

    releases.publish(&["v0.0.3", "v0.0.2", "v0.0.1"]);
    let name = format!("paco-0.0.3-{TARGET}.{EXTENSION}");
    releases.replace("v0.0.3", "SHA256SUMS", format!("{}  {name}\n", "0".repeat(64)).as_bytes());
    let wrong = releases.install(home.path(), &[], &[]);
    assert!(!wrong.status.success());
    assert!(text(&wrong).contains("checksum"), "{}", text(&wrong));

    releases.cut("v0.0.2");
    let cut = releases.install(home.path(), &[], &[("PACO_VERSION", "v0.0.2")]);
    assert!(!cut.status.success());
    assert!(text(&cut).contains("could not download"), "{}", text(&cut));

    let missing = releases.install(home.path(), &[], &[("PACO_VERSION", "v9.9.9")]);
    assert!(!missing.status.success());
    assert!(text(&missing).contains("is v9.9.9 a release?"), "{}", text(&missing));

    assert_eq!(in_use(&root), "0.0.1");
    assert_eq!(entries(&root), ["0.0.1", "bin", "current", "lib"], "nothing should be left behind");
}

#[test]
fn a_directory_the_script_did_not_make_is_left_alone() {
    let releases = Releases::start();
    releases.publish(&["v0.0.1"]);
    for taken in ["bin", "0.0.1"] {
        let home = tempfile::tempdir().expect("temp dir should be creatable");
        let mine = home.path().join(".paco").join(taken);
        fs::create_dir_all(&mine).expect("the directory should be creatable");
        fs::write(mine.join("mine"), "mine").expect("the file should be writable");

        let output = releases.install(home.path(), &[], &[]);
        assert!(!output.status.success(), "{taken}: {}", text(&output));
        assert!(text(&output).contains("move it away"), "{}", text(&output));
        assert_eq!(entries(&mine), ["mine"]);
        assert_eq!(entries(&home.path().join(".paco")), [taken]);
    }
}

#[cfg(unix)]
#[test]
fn modify_path_writes_the_profile_once() {
    let releases = Releases::start();
    releases.publish(&["v0.0.1"]);
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    for _ in 0..2 {
        assert_ok(&releases.install(home.path(), &["--modify-path"], &[("SHELL", "/bin/zsh"), ("ZDOTDIR", "")]));
    }
    let profile = fs::read_to_string(home.path().join(".zshrc")).expect("the profile should be written");
    assert_eq!(profile.matches("export PATH=\"$HOME/.paco/bin:$PATH\"").count(), 1, "{profile}");
}

#[cfg(unix)]
#[test]
fn modify_path_writes_a_directory_of_any_name_literally() {
    let releases = Releases::start();
    releases.publish(&["v0.0.1"]);
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    let root = home.path().join("it's $paco \"here\"");
    let directory = root.to_str().expect("the temp dir should be UTF-8");
    assert_ok(&releases.install(home.path(), &["--modify-path"], &[("SHELL", "/bin/sh"), ("PACO_HOME", directory)]));

    let mut shell = Command::new("sh");
    shell.args(["-c", ". \"$1\" && command -v paco", "sh"]).arg(home.path().join(".profile"));
    let found = shell.output().expect("sh should run");
    assert_ok(&found);
    assert_eq!(String::from_utf8_lossy(&found.stdout).trim_end(), format!("{directory}/bin/paco"));
}

#[cfg(unix)]
#[test]
fn a_profile_that_cannot_be_written_leaves_the_version_in_use() {
    let releases = Releases::start();
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    let root = home.path().join(".paco");
    releases.publish(&["v0.0.1"]);
    assert_ok(&releases.install(home.path(), &[], &[]));
    fs::create_dir(home.path().join(".profile")).expect("the directory should be creatable");

    releases.publish(&["v0.0.2", "v0.0.1"]);
    let output = releases.install(home.path(), &["--modify-path"], &[("SHELL", "/bin/sh")]);
    assert!(!output.status.success(), "{}", text(&output));
    assert_eq!(in_use(&root), "0.0.1");
}

#[cfg(unix)]
#[test]
fn a_second_install_waits_its_turn_and_a_dead_one_does_not_count() {
    let releases = Releases::start();
    let home = tempfile::tempdir().expect("temp dir should be creatable");
    let lock = home.path().join(".paco/.lock");
    fs::create_dir_all(&lock).expect("the lock should be creatable");
    releases.publish(&["v0.0.1"]);

    // This process is alive, so its install is still running.
    fs::write(lock.join("pid"), std::process::id().to_string()).expect("the file should be writable");
    let refused = releases.install(home.path(), &[], &[]);
    assert!(!refused.status.success());
    assert!(text(&refused).contains("another install"), "{}", text(&refused));

    let mut ended = Command::new("true").spawn().expect("true should run");
    ended.wait().expect("true should end");
    fs::write(lock.join("pid"), ended.id().to_string()).expect("the file should be writable");
    assert_ok(&releases.install(home.path(), &[], &[]));
    assert!(!lock.exists(), "the lock should be released");
}

/// An installation of this build of `paco`, laid out as the script lays one out.
fn installed_paco(root: &Path) {
    let version = env!("CARGO_PKG_VERSION");
    let bin = root.join(version).join("bin");
    fs::create_dir_all(&bin).expect("the layout should be creatable");
    fs::create_dir_all(root.join(version).join("lib/paco")).expect("the layout should be creatable");
    fs::write(root.join(version).join("lib/paco/version"), version).expect("a file should be writable");
    fs::write(root.join(version).join(".paco-install"), format!("v{version}\n")).expect("the marker should be written");
    // Hard links, not copies: running a copy another test thread forked over fails with `ETXTBSY` (#234).
    for (name, binary) in [("paco", env!("CARGO_BIN_EXE_paco")), ("paco-compile", env!("CARGO_BIN_EXE_paco-compile"))] {
        fs::hard_link(binary, bin.join(format!("{name}{EXE}"))).expect("the binary should be linkable");
    }
    link(Path::new(version), &root.join("current"), &root.join(version));
    for name in ["bin", "lib"] {
        link(&Path::new("current").join(name), &root.join(name), &root.join("current").join(name));
    }
}

#[cfg(unix)]
fn link(relative: &Path, at: &Path, _: &Path) {
    std::os::unix::fs::symlink(relative, at).expect("the link should be creatable");
}

/// A junction, which needs no privilege, as the script makes.
#[cfg(windows)]
fn link(_: &Path, at: &Path, target: &Path) {
    let status = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(at).arg(target).status();
    assert!(status.expect("mklink should run").success(), "the junction should be creatable");
}

#[test]
fn update_installs_the_latest_release_and_check_only_says_so() {
    let releases = Releases::start();
    // The same file system as the binaries, for the hard links.
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir should be creatable");
    let root = home.path().join(".paco");
    installed_paco(&root);
    let version = env!("CARGO_PKG_VERSION");
    let paco = |args: &[&str]| {
        let mut command = Command::new(root.join(format!("bin/paco{EXE}")));
        releases.point(&mut command, home.path());
        command.args(args).output().expect("paco should run")
    };

    releases.publish(&[&format!("v{version}")]);
    let same = paco(&["update"]);
    assert_ok(&same);
    assert!(text(&same).contains(&format!("paco {version} is the latest version")), "{}", text(&same));

    releases.publish(&["v999.0.0"]);
    let check = paco(&["update", "--check"]);
    assert_ok(&check);
    assert!(text(&check).contains("paco 999.0.0 is available"), "{}", text(&check));
    assert_eq!(in_use(&root), version);

    let json = paco(&["update", "--check", "--json"]);
    assert_ok(&json);
    assert!(text(&json).contains("\"latest\":\"999.0.0\""), "{}", text(&json));
    assert!(text(&json).contains("\"update_available\":true"), "{}", text(&json));
    assert_eq!(in_use(&root), version);

    let updated = paco(&["update"]);
    assert_ok(&updated);
    assert_eq!(in_use(&root), "999.0.0");
    // Windows keeps the directory of a program that is running.
    if cfg!(unix) {
        assert_eq!(entries(&root), ["999.0.0", "bin", "current", "lib"]);
    }
}

#[test]
fn update_changes_nothing_in_another_installation() {
    let output = Command::new(env!("CARGO_BIN_EXE_paco")).arg("update").output().expect("paco should run");
    assert!(!output.status.success());
    assert!(text(&output).contains("only updates a paco that Paco's install script installed"), "{}", text(&output));
}
