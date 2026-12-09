use std::path::{Path, PathBuf};
use std::process::Command;

pub const RUNTIME_ARCHIVE: &str = "libpaco_runtime.a";

/// Which command line a C compiler takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CCompilerFamily {
    Gnu,
    Msvc,
}

/// A C compiler found on the host, for conformance cases that link a C file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CCompiler {
    pub path: PathBuf,
    pub family: CCompilerFamily,
}

impl CCompiler {
    /// Compiles `source` into `object`, with the warnings the conformance
    /// harness treats as errors.
    pub fn compile(&self, source: &Path, object: &Path) -> Result<(), String> {
        let mut command = Command::new(&self.path);
        match self.family {
            CCompilerFamily::Gnu => {
                command.args(["-O1", "-Wall", "-Werror", "-c"]).arg(source).arg("-o").arg(object);
            }
            CCompilerFamily::Msvc => {
                command.args(["/nologo", "/O1", "/W3", "/WX", "/c"]).arg(source);
                command.arg(format!("/Fo{}", object.display()));
            }
        }
        let output = command
            .output()
            .map_err(|error| format!("failed to invoke the C compiler `{}`: {error}", self.path.display()))?;
        if !output.status.success() {
            let mut details = String::from_utf8_lossy(&output.stdout).into_owned();
            details.push_str(&String::from_utf8_lossy(&output.stderr));
            return Err(format!(
                "`{}` failed to compile `{}`: {}",
                self.path.display(),
                source.display(),
                details.trim()
            ));
        }
        Ok(())
    }
}

/// Where the linker and each target's link inputs come from: a
/// distribution's `lib/paco`, or in a development checkout the rustup
/// sysroot and `runtime/target`.
pub struct Toolchain {
    pub distribution: Option<PathBuf>,
    pub rust_sysroot: PathBuf,
    pub runtime_dir: PathBuf,
}

impl Toolchain {
    pub fn locate() -> Self {
        let distribution = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/paco")))
            .filter(|dir| dir.is_dir());
        Self {
            distribution,
            rust_sysroot: PathBuf::from(env!("PACO_RUST_SYSROOT")),
            runtime_dir: PathBuf::from(env!("PACO_RUNTIME_DIR")),
        }
    }

    pub fn linker(&self) -> Result<PathBuf, String> {
        let name = format!("rust-lld{}", std::env::consts::EXE_SUFFIX);
        let mut candidates: Vec<PathBuf> = self.distribution.iter().map(|dir| dir.join("bin").join(&name)).collect();
        candidates.push(self.rust_sysroot.join("lib/rustlib").join(env!("PACO_HOST_TRIPLE")).join("bin").join(&name));
        if let Some(found) = candidates.iter().find(|path| path.is_file()) {
            return Ok(found.clone());
        }
        std::env::var_os("PATH")
            .and_then(|paths| std::env::split_paths(&paths).map(|dir| dir.join("ld.lld")).find(|path| path.is_file()))
            .ok_or_else(|| {
                let searched: Vec<String> = candidates.iter().map(|path| path.display().to_string()).collect();
                format!("no linker found: looked for {} and `ld.lld` on PATH", searched.join(", "))
            })
    }

    /// `file` for `target`: a musl startup object or archive, or
    /// [`RUNTIME_ARCHIVE`].
    pub fn component(&self, target: &str, file: &str) -> Result<PathBuf, String> {
        let path = match &self.distribution {
            Some(dir) => dir.join(target).join(file),
            None if file == RUNTIME_ARCHIVE => {
                self.runtime_dir.join("target").join(target).join("release").join(built_archive(target))
            }
            None => self.rust_sysroot.join("lib/rustlib").join(target).join("lib/self-contained").join(file),
        };
        if path.is_file() { Ok(path) } else { Err(missing_component(file, target, &path)) }
    }

    /// The host C compiler, if one is installed: `CC` when set, otherwise the
    /// first of `cc`, `clang`, `gcc` and `cl` on `PATH`.
    pub fn c_compiler(&self) -> Option<CCompiler> {
        c_compiler_from(std::env::var_os("CC").as_deref(), &std::env::var_os("PATH").unwrap_or_default())
    }

    /// The host runtime built with libc `malloc`, for sanitizer builds and
    /// allocator benchmarks (`PACO_SYSTEM_ALLOC`).
    pub fn system_alloc_runtime(&self) -> Result<PathBuf, String> {
        let host = env!("PACO_HOST_TRIPLE");
        let path = self.runtime_dir.join("target/system-alloc").join(host).join("release").join(built_archive(host));
        if path.is_file() { Ok(path) } else { Err(missing_component(RUNTIME_ARCHIVE, host, &path)) }
    }
}

fn c_compiler_from(cc: Option<&std::ffi::OsStr>, path: &std::ffi::OsStr) -> Option<CCompiler> {
    if let Some(cc) = cc.filter(|cc| !cc.is_empty()) {
        let cc = Path::new(cc);
        let found = if cc.components().count() > 1 || cc.is_absolute() {
            cc.is_file().then(|| cc.to_path_buf())
        } else {
            find_on_path(cc.as_os_str(), path)
        };
        return found.map(|path| CCompiler { family: family_of(&path), path });
    }
    ["cc", "clang", "gcc", "cl"]
        .iter()
        .find_map(|name| find_on_path(std::ffi::OsStr::new(name), path))
        .map(|path| CCompiler { family: family_of(&path), path })
}

/// `name`, with the platform's executable suffix when it has none, in the
/// first `path` directory that holds it.
fn find_on_path(name: &std::ffi::OsStr, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let mut file = PathBuf::from(name);
    if file.extension().is_none() {
        file.set_extension(std::env::consts::EXE_EXTENSION);
    }
    std::env::split_paths(path).map(|dir| dir.join(&file)).find(|candidate| candidate.is_file())
}

fn family_of(path: &Path) -> CCompilerFamily {
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    if stem.eq_ignore_ascii_case("cl") { CCompilerFamily::Msvc } else { CCompilerFamily::Gnu }
}

/// The file name Cargo gives the `paco-runtime-ffi` static library for
/// `target`.
fn built_archive(target: &str) -> &'static str {
    if target.ends_with("-msvc") { "paco_runtime_ffi.lib" } else { "libpaco_runtime_ffi.a" }
}

fn missing_component(file: &str, target: &str, path: &Path) -> String {
    format!(
        "error[PACO-E0805]: component `{file}` for target `{target}` is missing from the Paco distribution at `{}`",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUSL_FILES: [&str; 8] =
        ["crt1.o", "crti.o", "crtn.o", "crtbegin.o", "crtend.o", "libc.a", "libunwind.a", RUNTIME_ARCHIVE];

    fn fake_distribution() -> (tempfile::TempDir, Toolchain) {
        let root = tempfile::tempdir().unwrap();
        let lib = root.path().join("lib/paco");
        std::fs::create_dir_all(lib.join("bin")).unwrap();
        std::fs::write(lib.join("bin").join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX)), "").unwrap();
        for target in ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"] {
            std::fs::create_dir_all(lib.join(target)).unwrap();
            for file in MUSL_FILES {
                std::fs::write(lib.join(target).join(file), "").unwrap();
            }
        }
        let toolchain = Toolchain {
            distribution: Some(lib),
            rust_sysroot: root.path().join("no-rustup"),
            runtime_dir: root.path().join("no-runtime"),
        };
        (root, toolchain)
    }

    #[test]
    fn resolves_every_component_from_a_distribution() {
        let (_root, toolchain) = fake_distribution();
        let linker = toolchain.linker().unwrap();
        assert!(
            linker.ends_with(format!("lib/paco/bin/rust-lld{}", std::env::consts::EXE_SUFFIX)),
            "{}",
            linker.display()
        );
        for file in MUSL_FILES {
            let path = toolchain.component("aarch64-unknown-linux-musl", file).unwrap();
            assert!(path.is_file() && path.ends_with(format!("aarch64-unknown-linux-musl/{file}")));
        }
    }

    #[test]
    fn a_missing_component_is_reported_with_file_target_and_path() {
        let (_root, toolchain) = fake_distribution();
        let lib = toolchain.distribution.clone().unwrap();
        std::fs::remove_file(lib.join("x86_64-unknown-linux-musl").join(RUNTIME_ARCHIVE)).unwrap();
        let error = toolchain.component("x86_64-unknown-linux-musl", RUNTIME_ARCHIVE).unwrap_err();
        assert!(error.contains("PACO-E0805"), "{error}");
        assert!(error.contains("`libpaco_runtime.a`") && error.contains("`x86_64-unknown-linux-musl`"), "{error}");
        assert!(error.contains(&lib.join("x86_64-unknown-linux-musl").display().to_string()), "{error}");
    }

    #[test]
    fn resolves_the_linker_and_musl_objects_from_the_rustup_sysroot() {
        let toolchain = Toolchain { distribution: None, ..Toolchain::locate() };
        assert!(toolchain.linker().unwrap().is_file());
        let host_arch_musl = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
        for file in MUSL_FILES.iter().filter(|file| cfg!(target_os = "linux") || **file != RUNTIME_ARCHIVE) {
            assert!(toolchain.component(&host_arch_musl, file).unwrap().is_file(), "{file}");
        }
        assert!(toolchain.component(env!("PACO_HOST_TRIPLE"), RUNTIME_ARCHIVE).unwrap().is_file());
    }

    #[test]
    fn cc_wins_over_path_and_a_missing_cc_is_not_found() {
        let root = tempfile::tempdir().unwrap();
        let cc = root.path().join(if cfg!(windows) { "mycc.exe" } else { "mycc" });
        std::fs::write(&cc, "").unwrap();
        let found = c_compiler_from(Some(cc.as_os_str()), root.path().as_os_str()).unwrap();
        assert_eq!(found.path, cc);
        assert_eq!(found.family, CCompilerFamily::Gnu);
        assert!(c_compiler_from(Some(root.path().join("missing").as_os_str()), root.path().as_os_str()).is_none());
    }

    #[test]
    fn the_family_follows_the_executable_name() {
        assert_eq!(family_of(Path::new("cl.exe")), CCompilerFamily::Msvc);
        assert_eq!(family_of(Path::new("C:/tools/cl")), CCompilerFamily::Msvc);
        assert_eq!(family_of(Path::new("clang")), CCompilerFamily::Gnu);
        assert_eq!(family_of(Path::new("gcc")), CCompilerFamily::Gnu);
    }

    #[test]
    fn finds_a_compiler_on_path_in_the_documented_order() {
        let root = tempfile::tempdir().unwrap();
        let gcc = root.path().join(if cfg!(windows) { "gcc.exe" } else { "gcc" });
        let clang = root.path().join(if cfg!(windows) { "clang.exe" } else { "clang" });
        std::fs::write(&gcc, "").unwrap();
        std::fs::write(&clang, "").unwrap();
        assert_eq!(c_compiler_from(None, root.path().as_os_str()).unwrap().path, clang);
    }

    #[test]
    fn compiles_a_c_file_when_the_host_has_a_compiler() {
        let Some(compiler) = Toolchain::locate().c_compiler() else {
            eprintln!("skipped: no host C compiler");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("helper.c");
        let object = dir.path().join(if compiler.family == CCompilerFamily::Msvc { "helper.obj" } else { "helper.o" });
        std::fs::write(&source, "int answer(void) { return 42; }\n").unwrap();
        compiler.compile(&source, &object).unwrap();
        assert!(object.is_file());
    }
}
