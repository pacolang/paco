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
fn spawning_a_call_whose_argument_only_borrows_a_local_does_not_move_it() {
    let source = r#"
    struct Counter {
        value: i64,

        fn clone(&self) -> Self { Counter { value: self.value } }
    }
    fn bump(c: Counter) { }
    fn main() {
        let c = Counter { value: 0 };
        spawn bump(c.clone());
        print(c.value);
    }
    "#;
    assert_eq!(check_source(source), None);
}

#[test]
fn spawning_a_call_passing_a_local_by_value_still_moves_it() {
    let source = r#"
    fn show(s: string) { print(s); }
    fn main() {
        let s = "x";
        spawn show(s);
        print(s);
    }
    "#;
    let error = check_source(source).expect("expected a PACO-E0501 error");
    assert!(error.contains("PACO-E0501"), "{error}");
    assert!(error.contains("`s`"), "{error}");
}

#[test]
fn spawning_a_closure_still_moves_its_owned_captures() {
    let source = r#"
    fn main() {
        let s = "x";
        spawn (|| print(s))();
        print(s);
    }
    "#;
    let error = check_source(source).expect("expected a PACO-E0501 error");
    assert!(error.contains("PACO-E0501"), "{error}");
    assert!(error.contains("`s`"), "{error}");
}

#[test]
fn spawning_a_local_closure_by_name_still_moves_its_captures() {
    let source = r#"
    fn main() {
        let s = "x";
        let shout = || print(s);
        spawn shout();
        print(s);
    }
    "#;
    let error = check_source(source).expect("expected a PACO-E0501 error");
    assert!(error.contains("PACO-E0501"), "{error}");
    assert!(error.contains("`s`"), "{error}");
}

fn assert_shared_without_sync(source: &str, expected: &str) {
    let error = check_source(source).expect("expected a PACO-E0505 error");
    assert!(error.contains("PACO-E0505"), "{error}");
    assert!(error.contains(expected), "{error}");
}

#[test]
fn spawning_a_call_with_a_borrowed_argument_is_rejected() {
    let source = r#"
    fn work(r: &i64) -> i64 { *r }
    fn main() {
        let x = 41;
        let h = spawn work(&x);
    }
    "#;
    assert_shared_without_sync(source, "`&x` cannot cross into another task: it is a bare reference");
}

#[test]
fn spawning_a_call_with_a_borrow_inside_a_tuple_argument_is_rejected() {
    let source = r#"
    fn work(pair: (&i64, i64)) -> i64 { 0 }
    fn main() {
        let x = 41;
        let h = spawn work((&x, 1));
    }
    "#;
    assert_shared_without_sync(source, "`(&x, 1)` cannot cross into another task: it holds a bare reference");
}

#[test]
fn spawning_a_call_with_a_struct_holding_a_borrow_is_rejected() {
    let source = r#"
    struct Holder { r: &i64 }
    fn work(h: Holder) -> i64 { *h.r }
    fn main() {
        let x = 41;
        let h = spawn work(Holder { r: &x });
    }
    "#;
    assert_shared_without_sync(source, "holds a bare reference");
}

#[test]
fn spawning_a_closure_that_captures_a_borrow_is_rejected() {
    let source = r#"
    fn work(r: &i64) -> i64 { *r }
    fn main() {
        let x = 41;
        let r = &x;
        let h = spawn (|| work(r))();
    }
    "#;
    assert_shared_without_sync(source, "`r` cannot cross into another task: it is a bare reference");
}

#[test]
fn spawn_blocking_capturing_a_tuple_that_holds_a_borrow_is_rejected() {
    let source = r#"
    fn work(pair: (&i64, i64)) -> i64 { 0 }
    fn main() {
        let x = 41;
        let p = (&x, 1);
        let h = spawn_blocking(|| work(p));
    }
    "#;
    assert_shared_without_sync(source, "`p` cannot cross into another task: it holds a bare reference");
}

#[test]
fn sending_a_tuple_that_holds_a_borrow_is_rejected() {
    let source = r#"
    fn main() {
        let (tx, rx) = channel<(&i64, i64)>(capacity: 1);
        let x = 41;
        tx.send((&x, 1));
    }
    "#;
    assert_shared_without_sync(source, "`(&x, 1)` cannot cross into another task: it holds a bare reference");
}

#[test]
fn spawning_with_owned_and_shared_ownership_values_is_accepted() {
    let source = r#"
    struct Point { x: i64, y: i64 }
    fn sum(p: Point) -> i64 { p.x + p.y }
    fn read(a: Arc<Mutex<i64>>) -> i64 { a.get().lock() }
    fn bump(c: Rc<RefCell<i64>>) { }
    fn tick(c: Rc<Cell<i64>>) { }
    fn main() {
        let p = Point { x: 1, y: 2 };
        let a = Arc::new(Mutex::new(0));
        let c = Rc::new(RefCell::new(0));
        let t = Rc::new(Cell::new(0));
        let h1 = spawn sum(p);
        let h2 = spawn read(a.clone());
        let h3 = spawn bump(c.clone());
        let h4 = spawn tick(t.clone());
        let h5 = spawn_blocking(|| read(a));
    }
    "#;
    assert_eq!(check_source(source), None);
}
