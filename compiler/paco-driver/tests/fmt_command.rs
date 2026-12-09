use std::fs;
use std::path::Path;
use std::process::{Command, Output};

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
fn fmt_write_keeps_every_comment_and_is_idempotent() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let source = "// file header\nmodule  main;\n\n/// Adds one.\nfn inc(x: i64) -> i64 {\n    // leading\n    x + 1 // trailing\n}\n\nfn main() {\n    print(inc(1));\n}\n";
    fs::write(root.path().join("main.paco"), source).unwrap();

    let first = paco(root.path(), &cache, &["fmt", "--write", "main.paco"]);
    assert!(first.status.success(), "{}", text(&first.stderr));
    let formatted = fs::read_to_string(root.path().join("main.paco")).unwrap();
    for comment in ["// file header", "/// Adds one.", "// leading", "// trailing"] {
        assert!(formatted.contains(comment), "lost {comment}:\n{formatted}");
    }
    assert!(formatted.contains("module main;"), "{formatted}");

    let second = paco(root.path(), &cache, &["fmt", "main.paco"]);
    assert!(second.status.success(), "{}", text(&second.stderr));
    assert_eq!(text(&second.stdout), formatted, "formatting is not idempotent");
}

#[test]
fn fmt_write_leaves_an_unparseable_file_byte_for_byte_and_reports_the_error() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let source = b"fn main( {\n";
    fs::write(root.path().join("broken.paco"), source).unwrap();

    let output = paco(root.path(), &cache, &["fmt", "--write", "broken.paco"]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("PACO-E0112"), "{}", text(&output.stderr));
    assert_eq!(fs::read(root.path().join("broken.paco")).unwrap(), source);
}

#[test]
fn fmt_write_on_collections_keeps_every_comment() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib/core/collections.paco"))
        .expect("collections.paco is readable");
    fs::write(root.path().join("collections.paco"), &source).unwrap();

    let output = paco(root.path(), &cache, &["fmt", "--write", "collections.paco"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let formatted = fs::read_to_string(root.path().join("collections.paco")).unwrap();
    assert_eq!(comments(&source), comments(&formatted), "`fmt --write` changed collections.paco's comments");
}

fn comments(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim_start();
            (trimmed.starts_with("//") || trimmed.starts_with("/*")).then_some(trimmed)
        })
        .collect()
}

#[test]
fn a_doc_comment_between_statements_is_paco_e0116() {
    let root = tempfile::tempdir().expect("temp dir should be creatable");
    let cache = root.path().join("cache");
    let source = "fn main() {\n    let x = 1;\n    /// not a declaration\n    print(x);\n}\n";
    fs::write(root.path().join("main.paco"), source).unwrap();

    let output = paco(root.path(), &cache, &["fmt", "main.paco"]);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("PACO-E0116"), "{}", text(&output.stderr));
}
