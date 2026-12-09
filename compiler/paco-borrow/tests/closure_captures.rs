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

#[test]
fn moving_a_captured_value_out_of_a_closure_is_rejected() {
    let source = r#"
    fn take(s: string) { print(s); }
    fn main() {
        let s = "x" + "y";
        let f = || take(s);
        f();
    }
    "#;
    let message = check_source(source).expect("a closure may run more than once");
    assert!(
        message.contains("cannot move out of `s`: it is captured by a closure; borrow it or `clone()` it"),
        "{message}"
    );
    assert!(message.contains("`clone()` `s` or pass it as an argument"), "{message}");
}

#[test]
fn a_spawn_blocking_closure_may_move_a_captured_value() {
    let source = r#"
    fn take(s: string) { print(s); }
    fn main() {
        let s = "x" + "y";
        spawn_blocking(|| take(s));
    }
    "#;
    assert_eq!(check_source(source), None);
}

#[test]
fn assigning_to_a_captured_value_is_rejected() {
    let source = r#"
    fn main() {
        let mut n = 0;
        let f = || n = n + 1;
        f();
    }
    "#;
    let message = check_source(source).expect("the closure holds a copy");
    assert!(message.contains("PACO-E0381"), "{message}");
    assert!(message.contains("cannot assign to `n` inside a closure"), "{message}");
}

#[test]
fn a_mutating_method_on_a_captured_value_is_rejected() {
    let source = r#"
    struct Log {
        n: i64,

        fn push(&mut self, x: i64) { self.n = self.n + x; }
    }
    fn main() {
        let mut log = Log { n: 0 };
        let f = |x: i64| log.push(x);
        f(1);
    }
    "#;
    let message = check_source(source).expect("the closure holds a copy");
    assert!(message.contains("PACO-E0381"), "{message}");
    assert!(message.contains("cannot assign to `log` inside a closure"), "{message}");
}

#[test]
fn a_mutable_borrow_of_a_captured_value_is_rejected() {
    let source = r#"
    fn push(v: &mut Vec<i64>) { v.push(1); }
    fn main() {
        let mut log: Vec<i64> = Vec::new();
        let f = || push(&mut log);
        f();
    }
    "#;
    let message = check_source(source).expect("the closure holds a copy");
    assert!(message.contains("PACO-E0381"), "{message}");
}
