use paco_diag::Reporter;
use paco_span::SourceMap;
use paco_syntax::{lex::lex, parse::parse_module};
use paco_types::{check_module, check_module_with_imports};

#[test]
fn type_checker_accepts_exhaustive_enum_match() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) => x,
        Maybe::None => 0,
    };
}
"#,
    );

    assert!(error.is_none(), "{error:?}");
}

#[test]
fn type_checker_rejects_non_exhaustive_enum_match_with_witness() {
    let error = check_source(
        r#"
enum Shape { Circle, Rectangle, Triangle }

fn main() {
    let shape: Shape = Shape::Circle();
    let sides: i64 = match shape {
        Shape::Circle => 0,
        Shape::Rectangle => 4,
    };
}
"#,
    )
    .expect("expected non-exhaustive match error");

    assert!(error.contains("PACO-E0401"));
    assert!(error.contains("non-exhaustive match"));
    assert!(error.contains("Shape::Triangle"));
}

#[test]
fn type_checker_rejects_unreachable_arm_after_wildcard() {
    let error = check_source(
        r#"
fn main() {
    let value: i64 = match 1 {
        _ => 0,
        1 => 1,
    };
}
"#,
    )
    .expect("expected unreachable arm error");

    assert!(error.contains("PACO-E0402"));
    assert!(error.contains("unreachable match arm"));
    assert!(error.contains("_"));
}

#[test]
fn type_checker_rejects_literal_arm_covered_by_range() {
    let error = check_source(
        r#"
fn main() {
    let value: i64 = match 3 {
        1..=9 => 1,
        3 => 2,
        _ => 0,
    };
}
"#,
    )
    .expect("expected unreachable range-covered arm error");

    assert!(error.contains("PACO-E0402"));
    assert!(error.contains("unreachable match arm"));
    assert!(error.contains("3"));
}

#[test]
fn type_checker_rejects_dynamic_range_pattern_bounds() {
    let error = check_source(
        r#"
fn main() {
    let value: i64 = match 3 {
        lo..=hi => 1,
        _ => 0,
    };
}
"#,
    )
    .expect("expected dynamic range pattern bound error");

    assert!(error.contains("PACO-E0306"));
    assert!(error.contains("range pattern bounds"));
}

#[test]
fn type_checker_rejects_wildcard_after_exhaustive_bool_match() {
    let error = check_source(
        r#"
fn main() {
    let value: i64 = match true {
        true => 1,
        false => 0,
        _ => 2,
    };
}
"#,
    )
    .expect("expected unreachable wildcard error");

    assert!(error.contains("PACO-E0402"));
    assert!(error.contains("unreachable match arm"));
    assert!(error.contains("all constructors"));
}

#[test]
fn type_checker_rejects_wildcard_after_exhaustive_enum_match() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) => x,
        Maybe::None => 0,
        _ => 1,
    };
}
"#,
    )
    .expect("expected unreachable wildcard error");

    assert!(error.contains("PACO-E0402"));
    assert!(error.contains("unreachable match arm"));
    assert!(error.contains("all constructors"));
}

#[test]
fn type_checker_requires_bool_match_guards() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) if x => x,
        Maybe::None => 0,
        _ => 0,
    };
}
"#,
    )
    .expect("expected guard type error");

    assert!(error.contains("PACO-E0303"));
    assert!(error.contains("guard"));
}

#[test]
fn type_checker_treats_guarded_arms_as_non_exhaustive() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) if x > 0 => x,
        Maybe::None => 0,
    };
}
"#,
    )
    .expect("expected guarded non-exhaustive match error");

    assert!(error.contains("PACO-E0401"));
    assert!(error.contains("Maybe::Some"));
}

#[test]
fn type_checker_treats_payload_literal_patterns_as_non_exhaustive() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(0) => 0,
        Maybe::None => 0,
    };
}
"#,
    )
    .expect("expected payload-specific non-exhaustive match error");

    assert!(error.contains("PACO-E0401"));
    assert!(error.contains("Maybe::Some"));
}

#[test]
fn type_checker_rejects_or_pattern_with_inconsistent_bindings() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) | Maybe::None => x,
    };
}
"#,
    )
    .expect("expected inconsistent or-pattern binding error");

    assert!(error.contains("PACO-E0306"));
    assert!(error.contains("or-pattern alternatives"));
}

#[test]
fn type_checker_uses_pattern_bound_variable_types() {
    let error = check_source(
        r#"
enum Maybe { Some(i64), None }

fn main() {
    let value: Maybe = Maybe::Some(1);
    let result: i64 = match value {
        Maybe::Some(x) => x + 1,
        Maybe::None => 0,
    };
}
"#,
    );

    assert!(error.is_none(), "{error:?}");
}

fn check_source(source: &str) -> Option<String> {
    let mut sources = SourceMap::new();
    let file = sources.add_file("main.paco", source);
    let mut reporter = Reporter::new();
    let tokens = lex(sources.source(file).expect("source map should hold the file just added"), file, &mut reporter);
    let module = match parse_module(&tokens, &mut reporter) {
        Ok(module) if !reporter.has_errors() => module,
        _ => return Some(reporter.emit_to_string(&sources)),
    };
    match check_module(&module, &mut reporter) {
        Ok(()) if !reporter.has_errors() => None,
        _ => Some(reporter.emit_to_string(&sources)),
    }
}

#[test]
fn type_checker_checks_struct_pattern_fields() {
    let program = |pattern: &str| {
        format!(
            "struct Point {{ x: i64, y: i64 }}\n\nfn main() {{\n    let p = Point {{ x: 1, y: 2 }};\n    let n: i64 = match p {{\n        {pattern} => x,\n    }};\n}}\n"
        )
    };

    assert!(check_source(&program("Point { x, .. }")).is_none());
    assert!(check_source(&program("Point { x, y: _ }")).is_none());
    let missing = check_source(&program("Point { x }")).expect("missing field without `..` is rejected");
    assert!(missing.contains("does not mention field `y`"), "{missing}");
    let unknown = check_source(&program("Point { x, z: 1, .. }")).expect("unknown field is rejected");
    assert!(unknown.contains("unknown field `z`"), "{unknown}");
}

/// `check_source` with the prelude's `Option` and `Result` in scope, the way
/// the driver provides them.
fn check_source_with_prelude(source: &str) -> Option<String> {
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let mut parse = |name: &str, text: &str| {
        let file = sources.add_file(name, text);
        let tokens =
            lex(sources.source(file).expect("source map should hold the file just added"), file, &mut reporter);
        parse_module(&tokens, &mut reporter).expect("the prelude and the test source should parse")
    };
    let option = parse("option.paco", include_str!("../../../stdlib/core/option.paco"));
    let result = parse("result.paco", include_str!("../../../stdlib/core/result.paco"));
    let module = parse("main.paco", source);
    if reporter.has_errors() {
        return Some(reporter.emit_to_string(&sources));
    }
    let imports = [(String::new(), &option), (String::new(), &result)];
    match check_module_with_imports(&module, &imports, &mut reporter) {
        Ok(()) if !reporter.has_errors() => None,
        _ => Some(reporter.emit_to_string(&sources)),
    }
}

const NESTED_ENUMS: &str = "enum E { A, B(i64) }\nenum W { One(E), Two }\n\n";

fn nested(function: &str) -> String {
    format!("{NESTED_ENUMS}{function}\n\nfn main() {{}}\n")
}

#[test]
fn a_match_covering_every_variant_nested_in_err_is_exhaustive() {
    let error = check_source_with_prelude(&nested(
        "fn show(r: Result<i64, E>) {
    match r {
        Ok(n) => print(n),
        Err(E::A) => print(1),
        Err(E::B(c)) => print(c),
    }
}",
    ));

    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_match_covering_every_variant_nested_in_a_user_enum_is_exhaustive() {
    let error = check_source(&nested(
        "fn show(w: W) {
    match w {
        W::One(E::A) => print(1),
        W::One(E::B(n)) => print(n),
        W::Two => print(0),
    }
}",
    ));

    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_match_covering_every_variant_nested_in_some_is_exhaustive() {
    let error = check_source_with_prelude(&nested(
        "fn show(o: Option<E>) {
    match o {
        Some(E::A) => print(1),
        Some(E::B(n)) => print(n),
        None => print(0),
    }
}",
    ));

    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_missing_variant_nested_in_err_is_reported_whole() {
    let error = check_source_with_prelude(&nested(
        "fn show(r: Result<i64, E>) {
    match r {
        Ok(n) => print(n),
        Err(E::A) => print(1),
    }
}",
    ))
    .expect("expected a non-exhaustive match error");

    assert_eq!(
        error.trim_end(),
        "error[PACO-E0401] main.paco:5:5: non-exhaustive match: missing `Result::Err(E::B(_))`"
    );
}

#[test]
fn a_missing_variant_nested_in_a_user_enum_is_reported_whole() {
    let error = check_source(&nested(
        "fn show(w: W) {
    match w {
        W::One(E::A) => print(1),
        W::Two => print(0),
    }
}",
    ))
    .expect("expected a non-exhaustive match error");

    assert_eq!(error.trim_end(), "error[PACO-E0401] main.paco:5:5: non-exhaustive match: missing `W::One(E::B(_))`");
}

#[test]
fn a_missing_variant_nested_two_levels_down_is_reported_whole() {
    let error = check_source_with_prelude(&format!(
        "{NESTED_ENUMS}enum Outer {{ In(Result<i64, E>), Out }}

fn show(o: Outer) {{
    match o {{
        Outer::In(Ok(n)) => print(n),
        Outer::In(Err(E::A)) => print(1),
        Outer::Out => print(0),
    }}
}}

fn main() {{}}
"
    ))
    .expect("expected a non-exhaustive match error");

    assert!(error.contains("missing `Outer::In(Result::Err(E::B(_)))`"), "{error}");
}

#[test]
fn a_match_on_option_is_checked_for_exhaustiveness() {
    let none_only =
        check_source_with_prelude("fn show(o: Option<i64>) { match o { None => print(0), } }\n\nfn main() {}\n")
            .expect("a match without a `Some` arm is not exhaustive");
    assert!(none_only.contains("missing `Option::Some(_)`"), "{none_only}");

    let some_only =
        check_source_with_prelude("fn show(o: Option<i64>) { match o { Some(n) => print(n), } }\n\nfn main() {}\n")
            .expect("a match without a `None` arm is not exhaustive");
    assert!(some_only.contains("missing `Option::None`"), "{some_only}");

    let partial = check_source_with_prelude(&nested(
        "fn show(o: Option<E>) { match o { Some(E::A) => print(1), None => print(0), } }",
    ))
    .expect("a match without `Some(E::B(_))` is not exhaustive");
    assert!(partial.contains("missing `Option::Some(E::B(_))`"), "{partial}");
}

#[test]
fn a_none_arm_before_a_some_arm_is_not_a_catch_all() {
    let error = check_source_with_prelude(
        "fn show(o: Option<i64>) { match o { None => print(0), Some(n) => print(n), } }\n\nfn main() {}\n",
    );

    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_nested_arm_already_covered_is_unreachable() {
    let error = check_source_with_prelude(&nested(
        "fn show(r: Result<i64, E>) {
    match r {
        Ok(n) => print(n),
        Err(E::A) => print(1),
        Err(E::B(c)) => print(c),
        Err(E::A) => print(2),
    }
}",
    ))
    .expect("expected an unreachable arm error");

    assert!(error.contains("PACO-E0402"), "{error}");
    assert!(error.contains("main.paco:9:9"), "{error}");
}

#[test]
fn a_tuple_payload_is_matched_element_by_element() {
    let exhaustive = check_source_with_prelude(
        "fn show(r: Result<(i64, bool), string>) {
    match r {
        Ok((n, true)) => print(n),
        Ok((_, false)) => print(0),
        Err(e) => print(e),
    }
}

fn main() {}
",
    );
    assert!(exhaustive.is_none(), "{exhaustive:?}");

    let partial = check_source_with_prelude(
        "fn show(r: Result<(i64, bool), string>) {
    match r {
        Ok((n, true)) => print(n),
        Err(e) => print(e),
    }
}

fn main() {}
",
    )
    .expect("expected a non-exhaustive match error");
    assert!(partial.contains("missing `Result::Ok((_, false))`"), "{partial}");
}

#[test]
fn a_reference_pattern_binds_what_the_borrow_points_to() {
    let result = check_source(
        "fn sum(pair: &(i64, i64)) -> i64 {
    match pair {
        &(a, b) => a + b,
    }
}

fn product(pair: &(i64, i64)) -> i64 {
    let &(a, b) = pair;
    a * b
}

fn bump(n: &mut i64) -> i64 {
    let &mut m = n;
    m + 1
}

fn main() {}
",
    );
    assert!(result.is_none(), "{result:?}");
}

#[test]
fn a_reference_pattern_against_a_value_of_the_wrong_kind_reports_once() {
    let error = check_source(
        "fn plain(v: i64) -> i64 {
    match v {
        &x => x,
    }
}

fn shared(m: &mut i64) -> i64 {
    let &x = m;
    x
}

fn main() {}
",
    )
    .expect("expected reference pattern errors");
    assert!(error.contains("main.paco:3:9: `&` pattern requires a shared borrow `&T`, found i64"), "{error}");
    assert!(error.contains("main.paco:8:9: `&` pattern requires a shared borrow `&T`, found &mut i64"), "{error}");
    assert_eq!(error.matches("error[").count(), 2, "{error}");
}

#[test]
fn a_match_through_reference_patterns_is_checked_for_exhaustiveness() {
    let error = check_source_with_prelude(
        "fn first(o: &Option<i64>) -> i64 {
    match o {
        &Some(x) => x,
    }
}

fn main() {}
",
    )
    .expect("expected a non-exhaustive match error");
    assert!(error.contains("missing `Option::None`"), "{error}");
}
