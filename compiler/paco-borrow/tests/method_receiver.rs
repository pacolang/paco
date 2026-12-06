use paco_borrow::check_module;
use paco_diag::Reporter;
use paco_span::SourceMap;
use paco_syntax::{lex::lex, parse::parse_module};

fn check_source(source: &str) -> Option<String> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", source);
    let mut reporter = Reporter::new();
    let tokens = lex(sources.source(file).expect("source map should hold the file just added"), file, &mut reporter);
    let module = parse_module(&tokens, &mut reporter).expect("source should parse");
    check_module(&module, &mut reporter).is_err().then(|| reporter.emit_to_string(&sources))
}

/// `Wrap::take` returns `T`, so only the type checker knows `c` is a `Counter`.
const COUNTER: &str = r#"
    struct Counter {
        value: i64,

        fn get(&self) -> i64 { self.value }
        fn bump(&mut self) { self.value = self.value + 1; }
    }
    struct Wrap<T> {
        value: T,

        fn take(self) -> T { self.value }
    }
"#;

#[test]
fn a_shared_method_call_on_a_local_typed_only_by_the_checker_borrows_it() {
    let source = format!(
        "{COUNTER}
    fn main() {{
        let c = Wrap {{ value: Counter {{ value: 1 }} }}.take();
        print(c.get());
        print(c.get());
    }}
    "
    );
    assert_eq!(check_source(&source), None);
}

#[test]
fn a_mutable_method_call_on_such_a_local_is_still_a_mutable_borrow() {
    let source = format!(
        "{COUNTER}
    fn main() {{
        let mut c = Wrap {{ value: Counter {{ value: 1 }} }}.take();
        let r = &c;
        c.bump();
        print(r.value);
    }}
    "
    );
    let error = check_source(&source).expect("expected a borrow conflict");
    assert!(!error.contains("use-after-move"), "{error}");
    assert!(error.contains("`c`"), "{error}");
}
