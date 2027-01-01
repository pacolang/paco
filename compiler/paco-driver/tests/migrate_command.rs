//! `extract-domain-libraries` task 4.3: `paco mod migrate` end to end, against the
//! real `paco` binary (`module_fetch.rs`'s own conventions: a throwaway
//! local git repository standing in for one of `github.com/pacolang/tensor`,
//! `github.com/pacolang/math` or `github.com/pacolang/blas`, pre-fetched
//! into the package cache the way a prior `paco get` would have left it —
//! `paco mod migrate` itself only edits `paco.mod`/sources; it does not fetch).

use std::{fs, process::Command};

use paco_driver::{
    manifest,
    pkg_cache::{self, RefKind},
};

use crate::scratch;

fn git(dir: &std::path::Path, args: &[&str]) {
    let output =
        Command::new("git").arg("-C").arg(dir).args(args).output().expect("git should be installed for this test");
    assert!(output.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
}

/// The version `paco mod migrate` writes into `paco.mod` for any of the three moved
/// libraries, tagged on each throwaway repo below.
const LIBRARY_TAG: &str = "v0.1.0-rc.2";

const FAKE_TENSOR_MODULE: &str = r#"
pub struct ShapeError {
    pub axis: i64,
    pub expected: i64,
    pub found: i64,
}

pub fn element_count(shape: &[]i64) -> i64 {
    let mut count = 1;
    for i in 0..shape.len() {
        count = count * shape[i]
    }
    count
}

pub struct Tensor<T: Numeric, const D: int...> {
    data: []T,

    pub fn zeros() -> Self {
        let dims = D;
        Tensor { data: slice_of_zeros<T>(element_count(&dims)) }
    }

    pub fn len(&self) -> i64 {
        self.data.len()
    }
}

methods<T: Numeric + Add, const D: int...> Tensor<T, D...> {
    pub fn checked_add(&self, other: &Self) -> Result<Self, ShapeError> {
        let mut out = slice_of_zeros<T>(self.data.len());
        for i in 0..self.data.len() {
            out[i] = self.data[i] + other.data[i]
        }
        Result::Ok(Tensor { data: out })
    }

    // Still present, matching the old library's semantics
    // (`checked_add`'s own alias) -- so `paco mod migrate` can type-check the
    // pre-migration source, which still calls `.add`, before rewriting it.
    pub fn add(&self, other: &Self) -> Result<Self, ShapeError> {
        self.checked_add(other)
    }
}
"#;

const FAKE_MATH_MODULE: &str = "pub fn value() -> i64 { 9 }\n";

fn throwaway_repo(name: &str, module_file_name: &str, module_source: &str) -> scratch::Scratch {
    let dir = scratch::dir(name);
    git(&dir, &["init", "--quiet"]);
    git(&dir, &["config", "user.email", "test@example.com"]);
    git(&dir, &["config", "user.name", "Test"]);
    fs::create_dir_all(dir.join("src")).expect("src dir should be creatable");
    fs::write(dir.join("src").join(module_file_name), module_source).expect("dependency source should be writable");
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "--quiet", "-m", "init"]);
    git(&dir, &["tag", LIBRARY_TAG]);
    dir
}

/// A throwaway local git repository standing in for `github.com/pacolang/tensor`.
fn throwaway_tensor_repo(name: &str) -> scratch::Scratch {
    throwaway_repo(name, "tensor.paco", FAKE_TENSOR_MODULE)
}

/// A throwaway local git repository standing in for `github.com/pacolang/math`.
fn throwaway_math_repo(name: &str) -> scratch::Scratch {
    throwaway_repo(name, "math.paco", FAKE_MATH_MODULE)
}

fn paco() -> Command {
    Command::new(env!("CARGO_BIN_EXE_paco"))
}

/// Pre-fetches `repo` into `cache_root` at `module_path` under
/// `LIBRARY_TAG` and writes a matching (but not-yet-declared-in-
/// `paco.mod`) lock entry — `resolve_domain_use_path` looks lock entries
/// up by dependency path and tag alone, so this is harmless until `paco
/// fix` adds the same entry to `paco.mod`, exactly matching what a real
/// prior `paco get` followed by `paco mod migrate` would leave behind.
fn prefetch_library(
    module_path: &str,
    repo: &std::path::Path,
    cache_root: &std::path::Path,
    program_dir: &std::path::Path,
) {
    let fetched = pkg_cache::fetch_into_cache(
        cache_root,
        module_path,
        LIBRARY_TAG,
        RefKind::TagOrBranch,
        repo.to_str().expect("temp path should be UTF-8"),
        None,
    )
    .expect("library should fetch from the local repo");
    let mut lockfile =
        manifest::Lockfile::read(&program_dir.join("paco.lock")).unwrap_or(manifest::Lockfile { packages: Vec::new() });
    lockfile.packages.push(manifest::LockedPackage {
        path: module_path.to_string(),
        tag: Some(LIBRARY_TAG.to_string()),
        commit: fetched.commit,
        ..Default::default()
    });
    lockfile.write(&program_dir.join("paco.lock")).expect("lock file should be writable");
}

#[test]
fn fix_rewrites_an_aliased_import_and_adds_the_dependency() {
    let repo = throwaway_math_repo("aliased_repo");
    let cache_root = scratch::dir("aliased_cache");
    let program_dir = scratch::dir("aliased_program");
    prefetch_library("github.com/pacolang/math", &repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"example.com/myprogram\"\n").unwrap();
    fs::write(program_dir.join("main.paco"), "use stdlib::math as m;\n\nfn main() {\n    print(m::value())\n}\n")
        .unwrap();

    let fix = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));

    let fixed = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    assert_eq!(fixed, "use github.com/pacolang/math as m;\n\nfn main() {\n    print(m::value())\n}\n");

    let manifest_text = fs::read_to_string(program_dir.join("paco.mod")).unwrap();
    let parsed = manifest::Manifest::parse(&manifest_text).unwrap();
    assert_eq!(
        parsed.dependencies,
        ["github.com/pacolang/math"]
            .map(|library| (library.to_string(), manifest::DependencySource::Tag(LIBRARY_TAG.to_string())))
    );

    // `paco check` (type-checking only, no codegen): an *aliased*
    // `Domain`-kind import (`as m`) hits a pre-existing codegen panic
    // (`paco-codegen-cranelift`, "undeclared function `j::value`") that
    // reproduces on plain `use a.b/c as j;` with no `extract-domain-
    // libraries` code involved at all -- confirmed independently and out
    // of this task's paths (`compiler/paco-driver`, not
    // `paco-codegen-cranelift`) to fix. `paco check` still proves the
    // rewritten import resolves and type-checks cleanly, which is what
    // this task owns; see the final report for the codegen finding.
    let check =
        paco().arg("check").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();
    assert!(
        check.status.success(),
        "paco check failed after `paco mod migrate`: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(
        check.stderr.is_empty(),
        "expected no warnings after `paco mod migrate`: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn fix_rewrites_a_numerics_import_the_qualifier_and_the_add_call() {
    let repo = throwaway_tensor_repo("numerics_repo");
    let cache_root = scratch::dir("numerics_cache");
    let program_dir = scratch::dir("numerics_program");
    prefetch_library("github.com/pacolang/tensor", &repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"example.com/myprogram\"\n").unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use stdlib::numerics;\n\nfn main() {\n    let a = numerics::Tensor<f32, 4>::zeros();\n    let b = numerics::Tensor<f32, 4>::zeros();\n    match a.add(&b) {\n        Result::Ok(c) => print(c.len()),\n        Result::Err(e) => print(e.axis),\n    }\n}\n",
    )
    .unwrap();

    let fix = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));

    let fixed = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    assert!(fixed.starts_with("use github.com/pacolang/tensor;\n"), "{fixed}");
    assert!(fixed.contains("tensor::Tensor<f32, 4>::zeros()"), "{fixed}");
    assert!(!fixed.contains("numerics::"), "{fixed}");
    assert!(fixed.contains("a.checked_add(&b)"), "{fixed}");
    assert!(!fixed.contains(".add(&b)"), "{fixed}");

    let run = paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();
    assert!(run.status.success(), "paco run failed after `paco mod migrate`: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "4\n");
    assert!(
        run.stderr.is_empty(),
        "expected no warnings after `paco mod migrate`: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn fix_adds_a_dependency_for_each_moved_module_a_file_actually_uses() {
    let tensor_repo = throwaway_tensor_repo("multi_tensor_repo");
    let math_repo = throwaway_math_repo("multi_math_repo");
    let cache_root = scratch::dir("multi_cache");
    let program_dir = scratch::dir("multi_program");
    prefetch_library("github.com/pacolang/tensor", &tensor_repo, &cache_root, &program_dir);
    prefetch_library("github.com/pacolang/math", &math_repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"example.com/myprogram\"\n").unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use stdlib::numerics;\nuse stdlib::math;\n\nfn main() {\n    let t = numerics::Tensor<f32, 2, 2>::zeros();\n    print(t.len() + math::value())\n}\n",
    )
    .unwrap();

    let fix = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));

    let manifest_text = fs::read_to_string(program_dir.join("paco.mod")).unwrap();
    let parsed = manifest::Manifest::parse(&manifest_text).unwrap();
    assert_eq!(parsed.dependencies.len(), 2, "{manifest_text}");
    assert!(
        parsed.dependencies.contains(&(
            "github.com/pacolang/tensor".to_string(),
            manifest::DependencySource::Tag(LIBRARY_TAG.to_string())
        )),
        "{manifest_text}"
    );
    assert!(
        parsed.dependencies.contains(&(
            "github.com/pacolang/math".to_string(),
            manifest::DependencySource::Tag(LIBRARY_TAG.to_string())
        )),
        "{manifest_text}"
    );

    let fixed = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    assert!(fixed.contains("use github.com/pacolang/tensor;"), "{fixed}");
    assert!(fixed.contains("use github.com/pacolang/math;"), "{fixed}");

    let run = paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();
    assert!(run.status.success(), "paco run failed after `paco mod migrate`: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "13\n");
}

#[test]
fn fix_leaves_a_generic_receivers_same_named_method_untouched() {
    let program_dir = scratch::dir("generic_receiver");
    fs::write(program_dir.join("paco.mod"), "module = \"example.com/myprogram\"\n").unwrap();
    let source = "trait Addable {\n    fn add(&self, other: &Self) -> Self;\n}\n\nfn f<T: Addable>(a: T, b: T) -> T {\n    a.add(&b)\n}\n\nfn main() {}\n";
    fs::write(program_dir.join("main.paco"), source).unwrap();

    let fix = paco().args(["mod", "migrate"]).arg(program_dir.join("paco.mod")).output().unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));

    let fixed = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    assert_eq!(fixed, source, "a generic receiver's own `.add` must be left exactly as written");

    let manifest_text = fs::read_to_string(program_dir.join("paco.mod")).unwrap();
    assert_eq!(
        manifest_text, "module = \"example.com/myprogram\"\n",
        "no moved import means no dependency should be added"
    );
}

/// `blas` is an `extern` binding, so without `ffi` the fixed project would not
/// compile. `paco get` fetches the `math` and `tensor` that it imports.
#[test]
fn fix_trusts_the_blas_library_it_adds() {
    let program_dir = scratch::dir("fix_blas_program");
    fs::write(program_dir.join("paco.mod"), "module = \"app\"\n").unwrap();
    fs::write(program_dir.join("main.paco"), "use stdlib::blas;\n\nfn main() {}\n").unwrap();

    let fix = paco().args(["mod", "migrate"]).arg(program_dir.join("paco.mod")).output().unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));
    let manifest = manifest::Manifest::parse(&fs::read_to_string(program_dir.join("paco.mod")).unwrap()).unwrap();
    assert_eq!(manifest.ffi, ["github.com/pacolang/blas"]);
    let mut declared: Vec<_> = manifest.dependencies.iter().map(|(path, _)| path.as_str()).collect();
    declared.sort_unstable();
    assert_eq!(declared, ["github.com/pacolang/blas"]);
}

/// A file is type-checked for the calls to rewrite only after every file it
/// imports has lost its old imports too.
#[test]
fn fix_rewrites_a_call_in_a_file_that_imports_another_old_file() {
    let repo = throwaway_tensor_repo("two_files_repo");
    let cache_root = scratch::dir("two_files_cache");
    let program_dir = scratch::dir("two_files_program");
    prefetch_library("github.com/pacolang/tensor", &repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"app\"\n").unwrap();
    fs::write(
        program_dir.join("shapes.paco"),
        "use stdlib::numerics;\n\npub fn four() -> numerics::Tensor<f32, 4> {\n    numerics::Tensor<f32, 4>::zeros()\n}\n",
    )
    .unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use shapes;\n\nfn main() {\n    let a = shapes::four();\n    match a.add(&shapes::four()) {\n        Ok(c) => print(c.len()),\n        Err(e) => print(e.axis),\n    }\n}\n",
    )
    .unwrap();

    let fix = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));
    let fixed = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    assert!(fixed.contains("a.checked_add(&shapes::four())"), "{fixed}");

    let run = paco().arg("run").arg(program_dir.join("main.paco")).env("PACO_PKG_CACHE", &cache_root).output().unwrap();
    assert!(run.status.success(), "paco run failed after `paco mod migrate`: {}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "4\n");
}

#[test]
fn fix_prints_nothing_when_there_is_nothing_to_change() {
    let program_dir = scratch::dir("quiet_fix_program");
    fs::write(program_dir.join("paco.mod"), "module = \"app\"\n").unwrap();
    let source = "module app;\n\nstruct Counter {\n    n: i64,\n\n    fn add(&self, by: i64) -> i64 { self.n + by }\n}\n\nfn main() {\n    let c = Counter { n: 1 };\n    print(c.add(2));\n}\n";
    fs::write(program_dir.join("main.paco"), source).unwrap();

    let fix = paco().args(["mod", "migrate"]).arg(program_dir.join("paco.mod")).output().unwrap();
    assert!(fix.status.success());
    assert_eq!((String::from_utf8_lossy(&fix.stdout), String::from_utf8_lossy(&fix.stderr)), ("".into(), "".into()));
    assert_eq!(fs::read_to_string(program_dir.join("main.paco")).unwrap(), source);
}

#[test]
fn fix_is_idempotent() {
    let repo = throwaway_tensor_repo("idempotent_repo");
    let cache_root = scratch::dir("idempotent_cache");
    let program_dir = scratch::dir("idempotent_program");
    prefetch_library("github.com/pacolang/tensor", &repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"example.com/myprogram\"\n").unwrap();
    fs::write(
        program_dir.join("main.paco"),
        "use stdlib::numerics;\n\nfn main() {\n    let a = numerics::Tensor<f32, 4>::zeros();\n    let b = numerics::Tensor<f32, 4>::zeros();\n    match a.add(&b) {\n        Result::Ok(c) => print(c.len()),\n        Result::Err(e) => print(e.axis),\n    }\n}\n",
    )
    .unwrap();

    let first = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(first.status.success(), "first `paco mod migrate` failed: {}", String::from_utf8_lossy(&first.stderr));
    let fixed_once = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    let manifest_once = fs::read_to_string(program_dir.join("paco.mod")).unwrap();

    let second = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(second.status.success(), "second `paco mod migrate` failed: {}", String::from_utf8_lossy(&second.stderr));
    assert!(
        second.stdout.is_empty(),
        "a second `paco mod migrate` should have nothing left to fix: {}",
        String::from_utf8_lossy(&second.stdout)
    );

    let fixed_twice = fs::read_to_string(program_dir.join("main.paco")).unwrap();
    let manifest_twice = fs::read_to_string(program_dir.join("paco.mod")).unwrap();
    assert_eq!(fixed_once, fixed_twice);
    assert_eq!(manifest_once, manifest_twice);
}

#[test]
fn what_migrate_reads_to_type_check_is_not_reported() {
    let project = tempfile::tempdir().expect("a scratch directory");
    let write = |name: &str, text: &str| fs::write(project.path().join(name), text).expect("written");
    write("paco.mod", "module = \"app\"\n");
    write("main.paco", "module main;\nuse absent;\nuse cycle;\nfn main() {}\n");
    write("cycle.paco", "module cycle;\nuse cycle;\n");
    let output = Command::new(env!("CARGO_BIN_EXE_paco"))
        .args(["mod", "migrate", "--json"])
        .current_dir(project.path())
        .output()
        .expect("paco should run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(!stdout.contains("PACO-E1012"), "{stdout}");
}

#[test]
fn a_nested_file_that_uses_the_module_of_its_name_is_not_a_cycle() {
    let repo = throwaway_tensor_repo("nested_repo");
    let cache_root = scratch::dir("nested_cache");
    let program_dir = scratch::dir("nested_program");
    prefetch_library("github.com/pacolang/tensor", &repo, &cache_root, &program_dir);
    fs::write(program_dir.join("paco.mod"), "module = \"app\"\n").unwrap();
    fs::write(
        program_dir.join("shapes.paco"),
        "use stdlib::numerics;\n\npub fn four() -> numerics::Tensor<f32, 4> {\n    numerics::Tensor<f32, 4>::zeros()\n}\n",
    )
    .unwrap();
    fs::create_dir_all(program_dir.join("tools")).unwrap();
    fs::write(
        program_dir.join("tools").join("shapes.paco"),
        "use shapes;\n\nfn main() {\n    let a = shapes::four();\n    match a.add(&shapes::four()) {\n        Ok(c) => print(c.len()),\n        Err(e) => print(e.axis),\n    }\n}\n",
    )
    .unwrap();

    let fix = paco()
        .args(["mod", "migrate"])
        .arg(program_dir.join("paco.mod"))
        .env("PACO_PKG_CACHE", &cache_root)
        .output()
        .unwrap();
    assert!(fix.status.success(), "paco mod migrate failed: {}", String::from_utf8_lossy(&fix.stderr));
    let fixed = fs::read_to_string(program_dir.join("tools").join("shapes.paco")).unwrap();
    assert!(fixed.contains("a.checked_add(&shapes::four())"), "{fixed}");
}
