use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// `paco <args>` run in `dir`, with the build cache under `cache`.
fn paco(dir: &Path, cache: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_paco"))
        .args(args)
        .current_dir(dir)
        .env("PACO_CACHE", cache)
        .output()
        .expect("paco should start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn new_creates_a_project_that_paco_run_runs() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let created = paco(root.path(), &cache, &["new", "hello"]);
    assert!(created.status.success(), "{}", text(&created.stderr));

    let project = root.path().join("hello");
    assert_eq!(fs::read_to_string(project.join("paco.mod")).unwrap(), "module = \"hello\"\n");
    let source = fs::read_to_string(project.join("main.paco")).unwrap();
    assert!(source.starts_with("module hello;\n"), "{source}");
    let formatted = paco(&project, &cache, &["fmt", "main.paco"]);
    assert_eq!(text(&formatted.stdout), source, "main.paco should already be in `paco fmt` form");

    let ran = paco(&project, &cache, &["run"]);
    assert!(ran.status.success(), "{}", text(&ran.stderr));
    assert_eq!(text(&ran.stdout), "Hello, world!\n");
}

#[test]
fn new_refuses_a_directory_that_already_exists() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let existing = root.path().join("hello");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("main.paco"), "mine\n").unwrap();

    let output = paco(root.path(), &root.path().join("cache"), &["new", "hello"]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("`hello` already exists"), "{}", text(&output.stderr));
    assert_eq!(fs::read_to_string(existing.join("main.paco")).unwrap(), "mine\n");
    assert!(!existing.join("paco.mod").exists());
}

#[test]
fn new_rejects_a_name_that_is_not_a_module_name() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    for name in ["my-app", "1st", "fn", "a/b", ""] {
        let output = paco(root.path(), &root.path().join("cache"), &["new", name]);
        assert!(!output.status.success(), "`paco new {name}` should fail");
        assert!(text(&output.stderr).contains("is not a valid module name"), "{name}: {}", text(&output.stderr));
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0, "nothing should have been created");
}

#[test]
fn mod_init_writes_a_manifest_mod_tidy_accepts() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let init = paco(root.path(), &cache, &["mod", "init", "example.com/team/hello"]);
    assert!(init.status.success(), "{}", text(&init.stderr));
    assert_eq!(fs::read_to_string(root.path().join("paco.mod")).unwrap(), "module = \"example.com/team/hello\"\n");

    let tidy = paco(root.path(), &cache, &["mod", "tidy"]);
    assert!(tidy.status.success(), "{}", text(&tidy.stderr));
    assert_eq!(text(&tidy.stdout), "");
}

#[test]
fn mod_init_does_not_overwrite_an_existing_manifest() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let manifest = root.path().join("paco.mod");
    fs::write(&manifest, "module = \"mine\"\n").unwrap();

    let output = paco(root.path(), &root.path().join("cache"), &["mod", "init", "other"]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("already exists"), "{}", text(&output.stderr));
    assert_eq!(fs::read_to_string(&manifest).unwrap(), "module = \"mine\"\n");
}

#[test]
fn mod_init_rejects_a_path_that_is_not_a_module_path() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    for path in ["", "example.com//hello", "my lib", "github.com/me/my-lib"] {
        let output = paco(root.path(), &root.path().join("cache"), &["mod", "init", path]);
        assert!(!output.status.success(), "`paco mod init {path}` should fail");
        assert!(text(&output.stderr).contains("is not a valid module path"), "{path}: {}", text(&output.stderr));
    }
    assert!(!root.path().join("paco.mod").exists());
}
