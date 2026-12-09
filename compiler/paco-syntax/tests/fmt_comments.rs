//! `paco fmt` keeps every comment, is idempotent, and only accepts `///`
//! directly above a documentable declaration (`PACO-E0116`).

use std::fs;
use std::path::{Path, PathBuf};

use paco_diag::Reporter;
use paco_syntax::ast::Module;
use paco_syntax::doc_comments::misplaced_doc_comments;
use paco_syntax::fmt::format_module_with_comments;
use paco_syntax::lex::lex_with_comments;
use paco_syntax::parse::parse_module;

fn parsed(source: &str) -> Option<(Module, Vec<paco_syntax::lex::Comment>)> {
    let mut reporter = Reporter::new();
    let (tokens, comments) = lex_with_comments(source, paco_span::FileId::ROOT, &mut reporter);
    if reporter.has_errors() {
        return None;
    }
    let module = parse_module(&tokens, &mut reporter).ok()?;
    if reporter.has_errors() { None } else { Some((module, comments)) }
}

fn texts(comments: &[paco_syntax::lex::Comment]) -> Vec<String> {
    comments.iter().map(|comment| comment.text.clone()).collect()
}

#[test]
fn the_acceptance_fixture_keeps_every_comment_and_normalises_the_module_line() {
    let source = r#"// file header
module  main;

/// Adds one.
/// Second line.
fn inc(x: i64) -> i64 {   // trailing
    // leading
    x + 1   /* inline */
    // last in block
}

fn main() {
    let v = make(
        1, // first
        2,
    );
}
"#;
    let (module, comments) = parsed(source).expect("fixture parses");
    let formatted = format_module_with_comments(&module, source, &comments);

    for comment in [
        "// file header",
        "/// Adds one.",
        "/// Second line.",
        "// trailing",
        "// leading",
        "/* inline */",
        "// last in block",
        "// first",
    ] {
        assert!(formatted.contains(comment), "missing {comment}:\n{formatted}");
    }
    assert!(formatted.contains("module main;\n"), "{formatted}");
    assert!(!formatted.contains("make(1, 2)"), "the commented call must break:\n{formatted}");

    let (module, comments) = parsed(&formatted).expect("formatted output parses");
    assert_eq!(format_module_with_comments(&module, &formatted, &comments), formatted);
}

#[test]
fn every_accepted_stdlib_and_conformance_file_keeps_its_comments_and_is_idempotent() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent).expect("workspace root");
    let files = paco_files(&[root.join("stdlib"), root.join("tests").join("conformance")]);
    assert!(!files.is_empty());
    let mut checked = 0;
    for file in files {
        let source = fs::read_to_string(&file).expect("a Paco source file is UTF-8");
        let Some((module, comments)) = parsed(&source) else { continue };
        let formatted = format_module_with_comments(&module, &source, &comments);
        let (_, output_comments) = parsed(&formatted).expect("formatter output parses");
        assert_eq!(texts(&comments), texts(&output_comments), "{}", file.display());

        let (module, comments) = parsed(&formatted).expect("formatter output parses");
        assert_eq!(
            format_module_with_comments(&module, &formatted, &comments),
            formatted,
            "formatting is not idempotent for {}",
            file.display()
        );
        checked += 1;
    }
    assert!(checked > 100, "only {checked} files checked");
}

#[test]
fn a_doc_comment_must_be_directly_above_a_documentable_declaration() {
    let bad = "fn main() {\n    let x = 1;\n    /// not a declaration\n    print(x);\n}\n";
    let (module, comments) = parsed(bad).expect("source parses");
    assert_eq!(misplaced_doc_comments(&module, bad, &comments).len(), 1);

    let good =
        "/// A struct.\npub struct Point {\n    /// Its x.\n    pub x: i64,\n}\n\n/// A function.\nfn main() {}\n";
    let (module, comments) = parsed(good).expect("source parses");
    assert!(misplaced_doc_comments(&module, good, &comments).is_empty());
}

fn paco_files(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for root in roots {
        collect(root, &mut files);
    }
    files
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "paco") {
            files.push(path);
        }
    }
}
