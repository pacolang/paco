//! A numeric literal takes its type from the context it appears in, and is
//! `i64`/`f64` when nothing constrains it (#182).
use paco_diag::Reporter;
use paco_span::SourceMap;
use paco_syntax::{lex::lex, parse::parse_module};
use paco_types::check_module;

fn check_source(source: &str) -> Option<String> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", source);
    let mut reporter = Reporter::new();
    let tokens = lex(sources.source(file).expect("source map should hold the file just added"), file, &mut reporter);
    let module = parse_module(&tokens, &mut reporter).expect("source should parse");
    check_module(&module, &mut reporter).is_err().then(|| reporter.emit_to_string(&sources))
}

fn accepted(source: &str) {
    let error = check_source(source);
    assert!(error.is_none(), "{error:?}");
}

fn rejected(source: &str, code: &str) {
    let error = check_source(source).expect("expected an error");
    assert!(error.contains(code), "expected {code}, got {error}");
}

#[test]
fn an_argument_takes_its_parameter_type() {
    accepted(
        "
        fn take(x: i32) -> i32 { x }
        fn byte(b: u8) -> u8 { b }
        fn half(x: f32) -> f32 { x }
        fn main() { take(4); byte(7); half(3.0); take(-4); }
        ",
    );
}

#[test]
fn an_operand_takes_the_type_of_the_other_operand() {
    accepted(
        "
        fn add(x: i32) -> i32 { x + 1 }
        fn add_left(x: i32) -> i32 { 1 + x }
        fn scale(x: f32) -> f32 { x * 2.0 }
        fn scale_left(x: f32) -> f32 { 2.0 * x }
        fn chain(x: i32) -> i32 { x + 1 + 2 }
        fn grouped(x: i32) -> i32 { x * (2 + 3) }
        fn negated(x: f32) -> f32 { x * -2.0 }
        fn compare(x: u8) -> bool { x < 10 }
        fn equal(x: i32) -> bool { 0 == x }
        fn bits(x: u8) -> u8 { x & 15 }
        fn shifted(x: u8) -> u8 { x << 1 }
        fn main() {}
        ",
    );
}

#[test]
fn an_argument_to_a_primitive_method_takes_the_receiver_type() {
    accepted(
        "
        fn main() {
            let x: f32 = 4.0;
            let y: f32 = x.max(0.0);
            let n: u8 = 200;
            let m: u8 = n.wrapping_add(100);
        }
        ",
    );
}

#[test]
fn a_return_value_takes_the_return_type() {
    accepted(
        "
        fn tail() -> u8 { 7 }
        fn early(c: bool) -> f32 { if c { return 1.5; } 2.5 }
        fn branches(c: bool) -> u8 { if c { 1 } else { 2 } }
        fn arms(c: bool) -> u8 { match c { true => 1, false => 2 } }
        fn main() {}
        ",
    );
}

#[test]
fn a_field_and_an_assignment_take_the_place_type() {
    accepted(
        "
        struct P { x: u8, y: f32 }
        fn main() {
            let mut p = P { x: 1, y: 2.5 };
            p.x = 3;
            let mut n: u8 = 1;
            n = 2;
            let t: (u8, i32) = (1, 2);
        }
        ",
    );
}

#[test]
fn a_literal_waits_for_the_typed_argument_of_a_generic_parameter() {
    accepted(
        "
        fn pick<T>(a: T, b: T) -> T { a }
        fn main() {
            let x: u8 = 3;
            pick(x, 0);
            pick(0, x);
        }
        ",
    );
}

#[test]
fn a_literal_with_no_context_is_i64_or_f64() {
    accepted(
        "
        fn wide(x: i64) -> i64 { x }
        fn main() {
            let n = 5;
            wide(n);
            let f = 2.5;
            let g: f64 = f;
        }
        ",
    );
    rejected("fn take(x: i32) -> i32 { x } fn main() { let n = 5; take(n); }", "PACO-E0302");
}

#[test]
fn a_literal_that_does_not_fit_is_an_error() {
    rejected("fn byte(b: u8) -> u8 { b } fn main() { byte(300); }", "PACO-E0329");
    rejected("fn take(x: i32) -> i32 { x } fn main() { take(2147483648); }", "PACO-E0329");
    rejected("fn byte(b: i8) -> i8 { b } fn main() { byte(-129); }", "PACO-E0329");
    rejected("fn add(x: u8) -> u8 { x + 256 }", "PACO-E0329");
    rejected("fn tail() -> u8 { 300 }", "PACO-E0329");
    rejected("struct P { x: u8 } fn main() { let p = P { x: 256 }; }", "PACO-E0329");
}

#[test]
fn the_most_negative_literal_of_a_width_fits() {
    accepted("fn byte(b: i8) -> i8 { b } fn main() { byte(-128); }");
}

#[test]
fn a_float_literal_is_not_an_integer() {
    rejected("fn take(x: i32) -> i32 { x } fn main() { take(1.5); }", "PACO-E0302");
    rejected("fn add(x: i32) -> i32 { x + 1.5 }", "PACO-E0301");
    rejected("fn equal(x: i32) -> bool { x == 1.5 }", "PACO-E0301");
    rejected("fn tail() -> u8 { 1.5 }", "PACO-E0302");
}

#[test]
fn an_integer_literal_is_not_a_float() {
    rejected("fn scale(x: f32) -> f32 { x * 2 }", "PACO-E0301");
    rejected("fn half(x: f32) -> f32 { x } fn main() { half(3); }", "PACO-E0302");
}

#[test]
fn a_typed_value_still_needs_an_explicit_conversion() {
    rejected("fn half(x: f32) -> f32 { x } fn main() { let y: f64 = 1.0; half(y); }", "PACO-E0302");
    rejected("fn take(x: i32) -> i32 { x } fn main() { let n: i64 = 1; take(n); }", "PACO-E0302");
    rejected("fn add(x: i32, y: i64) -> i32 { x + y }", "PACO-E0301");
}

#[test]
fn a_negative_literal_does_not_become_unsigned() {
    rejected("fn byte(b: u8) -> u8 { b } fn main() { byte(-1); }", "PACO-E0302");
}

#[test]
fn literal_arguments_of_a_generic_call_take_the_type_the_context_expects() {
    accepted(
        "
        fn id<T>(x: T) -> T { x }
        struct Pair<T> {
            first: T,
            second: T,

            fn new(first: T, second: T) -> Pair<T> { Pair { first: first, second: second } }
        }
        fn take(p: Pair<i32>) -> i32 { p.first }
        fn main() {
            let a: u8 = id(200);
            let b: Pair<u8> = Pair::new(1, 2);
            take(Pair::new(3, 4));
        }
        ",
    );
    rejected("fn id<T>(x: T) -> T { x } fn main() { let a: u8 = id(300); }", "PACO-E0329");
}
