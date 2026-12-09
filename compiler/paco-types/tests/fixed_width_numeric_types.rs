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

    if check_module(&module, &mut reporter).is_err() { Some(reporter.emit_to_string(&sources)) } else { None }
}

#[test]
fn byte_is_rejected_with_u8_as_the_replacement() {
    let error = check_source("fn main() { let b: byte = 1; }").expect("expected an error");
    assert!(error.contains("PACO-E0328"));
    assert!(error.contains("`byte` is not a Paco type; use `u8`"));
}

#[test]
fn int_is_rejected_with_a_dedicated_diagnostic() {
    let error = check_source("fn main() { let x: int = 5; }").expect("expected an error");
    assert!(error.contains("PACO-E0328"));
    assert!(error.contains("int"));
    assert!(error.contains("i64"));
}

#[test]
fn uint_is_rejected_with_a_dedicated_diagnostic() {
    let error = check_source("fn main() { let x: uint = 5; }").expect("expected an error");
    assert!(error.contains("PACO-E0328"));
    assert!(error.contains("uint"));
    assert!(error.contains("u64"));
}

#[test]
fn every_fixed_width_integer_type_checks_as_a_function_parameter() {
    for name in ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"] {
        let source = format!("fn f(x: {name}) -> {name} {{ x }}");
        let error = check_source(&source);
        assert!(error.is_none(), "`{name}` should type-check cleanly: {error:?}");
    }
}

#[test]
fn a_literal_within_range_is_accepted_for_a_narrow_target() {
    let error = check_source("fn main() { let x: u8 = 200; }");
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn an_out_of_range_literal_is_rejected_naming_value_and_range() {
    let error = check_source("fn main() { let x: u8 = 300; }").expect("expected an error");
    assert!(error.contains("PACO-E0329"));
    assert!(error.contains("300"));
    assert!(error.contains("u8"));
}
