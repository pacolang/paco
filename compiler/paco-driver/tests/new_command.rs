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
    for args in [&["check", "main.paco"][..], &["test"]] {
        let output = paco(&project, &cache, args);
        assert!(output.status.success(), "{args:?}: {}", text(&output.stderr));
    }

    let ignored = fs::read_to_string(project.join(".gitignore")).expect("paco new should write .gitignore");
    for line in ["/hello", "!/hello/", "/hello.exe", "*.o", "/hello.dwarf", "/hello.exe.dwarf"] {
        assert!(ignored.lines().any(|ignored| ignored == line), "no `{line}` in {ignored}");
    }

    let git = |args: &[&str]| {
        let git = Command::new("git").args(["-c", "core.excludesFile="]).args(args).current_dir(&project).output();
        git.expect("git should start").status.code()
    };
    assert_eq!(git(&["init", "--quiet"]), Some(0));
    assert_eq!(git(&["check-ignore", "--quiet", "--no-index", "hello"]), Some(0), "the executable is kept out");
    // `paco run` built into the cache, so nothing here is named `hello` yet.
    fs::create_dir(project.join("hello")).unwrap();
    fs::write(project.join("hello").join("shapes.paco"), "module hello;\n").unwrap();
    assert_eq!(git(&["check-ignore", "--quiet", "--no-index", "hello/shapes.paco"]), Some(1), "a module is not");

    let agents = fs::read_to_string(project.join("AGENTS.md")).expect("paco new should write AGENTS.md");
    assert!(agents.contains("paco guide"), "{agents}");
    assert!(agents.lines().count() <= 40, "AGENTS.md should stay short: {} lines", agents.lines().count());
}

/// The name of the executable `stem` on this system.
fn exe(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// The names in `dir`, in order.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("the directory should be readable")
        .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn succeeds(dir: &Path, cache: &Path, args: &[&str]) {
    let output = paco(dir, cache, args);
    assert!(output.status.success(), "{args:?}: {}", text(&output.stderr));
}

fn fails_with(dir: &Path, cache: &Path, args: &[&str], expected: &str) {
    let output = paco(dir, cache, args);
    assert!(!output.status.success(), "{args:?} should fail");
    assert!(text(&output.stderr).contains(expected), "{args:?}: {}", text(&output.stderr));
}

fn says(program: &Path) -> String {
    text(&Command::new(program).output().expect("the program should start").stdout)
}

#[test]
fn a_build_of_a_project_is_named_after_its_module() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    succeeds(root.path(), &cache, &["new", "todo"]);
    let project = root.path().join("todo");
    let sources = names(&project);

    succeeds(&project, &cache, &["build"]);
    assert_eq!(says(&project.join(exe("todo"))), "Hello, world!\n");
    assert!(!project.join(exe("main")).exists(), "{:?}", names(&project));

    succeeds(&project, &cache, &["clean"]);
    assert_eq!(names(&project), sources);

    // The last segment of a module path, also when the command runs elsewhere.
    fs::write(project.join("paco.mod"), "module = \"example.com/team/list\"\n").unwrap();
    succeeds(root.path(), &cache, &["build", "todo/main.paco"]);
    assert!(project.join(exe("list")).is_file(), "{:?}", names(&project));
    succeeds(root.path(), &cache, &["clean", "todo/main.paco"]);
    assert_eq!(names(&project), sources);

    // `paco mod init` takes a dot in the last segment too.
    fs::write(project.join("paco.mod"), "module = \"example.com/team/list.v2\"\n").unwrap();
    succeeds(&project, &cache, &["build"]);
    assert_eq!(says(&project.join(exe("list.v2"))), "Hello, world!\n");
}

#[test]
fn a_program_outside_the_root_module_keeps_the_name_of_its_file() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    succeeds(root.path(), &cache, &["new", "todo"]);
    let tool = root.path().join("todo").join("tool");
    fs::create_dir(&tool).unwrap();
    fs::write(tool.join("gen.paco"), "module tool;\n\nfn main() {\n    print(1)\n}\n").unwrap();

    succeeds(&root.path().join("todo"), &cache, &["build", "tool/gen.paco"]);
    assert_eq!(says(&tool.join(exe("gen"))), "1\n");

    fs::write(root.path().join("lone.paco"), "fn main() {\n    print(2)\n}\n").unwrap();
    succeeds(root.path(), &cache, &["build", "lone.paco"]);
    assert_eq!(says(&root.path().join(exe("lone"))), "2\n");
}

#[test]
fn build_writes_where_o_says() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    succeeds(root.path(), &cache, &["new", "todo"]);
    let project = root.path().join("todo");

    // The second build changes no source, and still has to write its file.
    for output in ["bin/first.v1", "second.v2", "bin/first.v1"] {
        succeeds(&project, &cache, &["build", "-o", output]);
        assert_eq!(says(&project.join(output)), "Hello, world!\n", "{output}");
    }
    assert!(!project.join(exe("todo")).exists(), "{:?}", names(&project));
    // Only the executable and, on macOS, the lines of its backtraces.
    let left: Vec<String> = names(&project.join("bin")).into_iter().filter(|name| name != "first.v1.dwarf").collect();
    assert_eq!(left, ["first.v1"]);
    // A later build of `tool` would take an executable named as one of the files it writes
    // beside its own for that file. Some filesystems take `tool.O` for `tool.o`.
    for output in ["tool.o", "tool.O", "tool.dwarf", "tool.DWARF"] {
        fails_with(&project, &cache, &["build", "-o", output], "can't end in either");
        assert!(!project.join(output).exists(), "{:?}", names(&project));
    }

    // What a build leaves next to its executable replaces nothing of the user's.
    fs::write(project.join("second.o"), "mine").unwrap();
    succeeds(&project, &cache, &["build", "--output", "second.v3"]);
    assert_eq!(fs::read_to_string(project.join("second.o")).unwrap(), "mine");
}

#[test]
fn build_and_clean_leave_a_file_that_is_not_an_executable() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    succeeds(root.path(), &cache, &["new", "deploy"]);
    let project = root.path().join("deploy");
    let script = project.join(exe("deploy"));
    fs::write(&script, "#!/bin/sh\n").unwrap();

    fails_with(&project, &cache, &["build"], "is not an executable");
    // Text that begins as a Windows program does is still text.
    fs::write(&script, "MZ report\n").unwrap();
    fails_with(&project, &cache, &["build"], "is not an executable");
    succeeds(&project, &cache, &["clean"]);
    assert_eq!(fs::read_to_string(&script).unwrap(), "MZ report\n");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    // One that can't be read may be anything. Root reads it all the same.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o200)).unwrap();
        if fs::read(&script).is_err() {
            fails_with(&project, &cache, &["build"], "is not an executable");
            succeeds(&project, &cache, &["clean"]);
            assert!(script.is_file());
        }
        fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
    }
    for source in ["main.paco", "paco.mod"] {
        let before = fs::read_to_string(project.join(source)).unwrap();
        let output = paco(&project, &cache, &["build", "-o", source]);
        assert!(!output.status.success(), "-o {source} should fail");
        assert_eq!(fs::read_to_string(project.join(source)).unwrap(), before);
    }
    succeeds(&project, &cache, &["clean"]);
    assert_eq!(fs::read_to_string(&script).unwrap(), "#!/bin/sh\n");

    fs::remove_file(&script).unwrap();
    fs::create_dir(&script).unwrap();
    fails_with(&project, &cache, &["build"], "is a directory");
    succeeds(&project, &cache, &["clean"]);
    assert!(script.is_dir());

    // Opening a pipe waits for a writer, which never comes.
    #[cfg(unix)]
    {
        fs::remove_dir(&script).unwrap();
        assert!(Command::new("mkfifo").arg(&script).status().expect("mkfifo should start").success());
        fails_with(&project, &cache, &["build"], "is not an executable");
        succeeds(&project, &cache, &["clean"]);
        assert!(script.exists());
    }
}

// On Windows the executable of the module `app.o` is `app.o.exe`.
#[cfg(unix)]
#[test]
fn clean_leaves_an_object_that_has_the_name_of_the_module() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    fs::write(root.path().join("paco.mod"), "module = \"app.o\"\n").unwrap();
    // A build never writes an executable there, so this is another compiler's.
    let object = root.path().join("app.o");
    fs::write(&object, b"\x7fELF\x02\x01\x01\0").unwrap();

    succeeds(root.path(), &root.path().join("cache"), &["clean"]);
    assert!(object.exists(), "{:?}", names(root.path()));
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
    assert!(!existing.join("AGENTS.md").exists());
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

    assert!(!root.path().join("AGENTS.md").exists(), "only `paco new` writes an AGENTS.md");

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
