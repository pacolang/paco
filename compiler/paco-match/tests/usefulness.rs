use paco_match::{Constructor, Shape, Signature, analyze_match};
use paco_span::{FileId, Span};
use paco_syntax::ast::{Expr, Literal, MatchArm, Pat};

/// The types the tests match over, named by what they are.
struct Types;

impl Signature for Types {
    type Ty = &'static str;

    fn shape(&self, ty: &Self::Ty) -> Shape<Self::Ty> {
        match *ty {
            "bool" => closed(&[("true", &[]), ("false", &[])]),
            "int" => Shape::Open,
            "Maybe" => closed(&[("Maybe::Some", &["int"]), ("Maybe::None", &[])]),
            "Shape" => closed(&[("Shape::Rect", &["int"])]),
            "E" => closed(&[("E::A", &[]), ("E::B", &["int"])]),
            "Outcome" => closed(&[("Outcome::Ok", &["int"]), ("Outcome::Err", &["E"])]),
            "Wrapper" => closed(&[("Wrapper::One", &["Outcome"]), ("Wrapper::Two", &[])]),
            "List" => closed(&[("List::Cons", &["int", "List"]), ("List::Nil", &[])]),
            "Boxed" => closed(&[("Boxed::Of", &["(bool, bool)"])]),
            "(bool, bool)" => closed(&[("", &["bool", "bool"])]),
            _ => Shape::Unknown,
        }
    }
}

fn closed(constructors: &[(&str, &[&'static str])]) -> Shape<&'static str> {
    Shape::Closed(
        constructors
            .iter()
            .map(|(name, fields)| Constructor { name: (*name).to_string(), fields: fields.to_vec() })
            .collect(),
    )
}

#[test]
fn reports_unreachable_arm_after_wildcard() {
    let arms = vec![arm(Pat::Wildcard(span())), arm(Pat::Literal(Literal::Int(1), span()))];

    let report = analyze_match(&arms, &"int", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.unreachable_arms[0].index, 1);
    assert_eq!(report.unreachable_arms[0].witness.as_deref(), Some("_"));
    assert_eq!(report.missing_witness, None);
}

#[test]
fn reports_missing_enum_constructor_witness() {
    let arms = vec![arm(variant("Maybe", "Some", vec![Pat::Ident("value".to_string(), span())]))];

    let report = analyze_match(&arms, &"Maybe", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness.as_deref(), Some("Maybe::None"));
}

#[test]
fn payload_specific_enum_pattern_does_not_cover_constructor() {
    let arms = vec![arm(variant("Maybe", "Some", vec![Pat::Literal(Literal::Int(0), span())]))];

    let report = analyze_match(&arms, &"Maybe", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness.as_deref(), Some("Maybe::Some(_)"));
}

#[test]
fn or_pattern_covers_each_literal_alternative() {
    let arms = vec![arm(Pat::Or(
        vec![Pat::Literal(Literal::Bool(true), span()), Pat::Literal(Literal::Bool(false), span())],
        span(),
    ))];

    let report = analyze_match(&arms, &"bool", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness, None);
}

#[test]
fn range_pattern_makes_contained_literal_arm_unreachable() {
    let arms = vec![
        arm(Pat::Range {
            start: Box::new(Pat::Literal(Literal::Int(1), span())),
            end: Box::new(Pat::Literal(Literal::Int(9), span())),
            inclusive: true,
            span: span(),
        }),
        arm(Pat::Literal(Literal::Int(3), span())),
    ];

    let report = analyze_match(&arms, &"int", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.unreachable_arms[0].index, 1);
    assert_eq!(report.unreachable_arms[0].witness.as_deref(), Some("3"));
    assert_eq!(report.missing_witness.as_deref(), Some("_"));
}

#[test]
fn closed_constructor_coverage_makes_following_wildcard_unreachable() {
    let arms = vec![
        arm(Pat::Literal(Literal::Bool(true), span())),
        arm(Pat::Literal(Literal::Bool(false), span())),
        arm(Pat::Wildcard(span())),
    ];

    let report = analyze_match(&arms, &"bool", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.unreachable_arms[0].index, 2);
    assert_eq!(report.unreachable_arms[0].witness.as_deref(), Some("all constructors"));
    assert_eq!(report.missing_witness, None);
}

#[test]
fn guarded_arm_does_not_prove_exhaustiveness() {
    let arms = vec![MatchArm {
        pattern: Pat::Literal(Literal::Bool(true), span()),
        guard: Some(Expr::Literal(Literal::Bool(true), span())),
        body: Expr::Literal(Literal::Int(1), span()),
        span: span(),
    }];

    let report = analyze_match(&arms, &"bool", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness.as_deref(), Some("true"));
}

#[test]
fn irrefutable_struct_payload_covers_its_variant() {
    let arms = vec![
        arm(variant(
            "Shape",
            "Rect",
            vec![Pat::Struct {
                path: vec!["Point".to_string()],
                fields: vec![("x".to_string(), Pat::Ident("x".to_string(), span()))],
                rest: true,
                span: span(),
            }],
        )),
        arm(variant("Shape", "Rect", vec![Pat::Wildcard(span())])),
    ];

    let report = analyze_match(&arms, &"Shape", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.missing_witness, None);
}

#[test]
fn nested_variants_covering_the_payload_cover_the_variant() {
    let arms = vec![
        arm(variant("Outcome", "Ok", vec![Pat::Ident("n".to_string(), span())])),
        arm(variant("Outcome", "Err", vec![variant("E", "A", vec![])])),
        arm(variant("Outcome", "Err", vec![variant("E", "B", vec![Pat::Ident("c".to_string(), span())])])),
    ];

    let report = analyze_match(&arms, &"Outcome", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness, None);
}

#[test]
fn a_missing_nested_variant_is_reported_with_its_whole_path() {
    let arms = vec![
        arm(variant("Outcome", "Ok", vec![Pat::Wildcard(span())])),
        arm(variant("Outcome", "Err", vec![variant("E", "A", vec![])])),
    ];

    let report = analyze_match(&arms, &"Outcome", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness.as_deref(), Some("Outcome::Err(E::B(_))"));
}

#[test]
fn a_missing_variant_two_levels_down_is_reported_with_its_whole_path() {
    let arms = vec![
        arm(variant("Wrapper", "Two", vec![])),
        arm(variant("Wrapper", "One", vec![variant("Outcome", "Ok", vec![Pat::Wildcard(span())])])),
        arm(variant("Wrapper", "One", vec![variant("Outcome", "Err", vec![variant("E", "A", vec![])])])),
    ];

    let report = analyze_match(&arms, &"Wrapper", &Types);

    assert_eq!(report.missing_witness.as_deref(), Some("Wrapper::One(Outcome::Err(E::B(_)))"));
}

#[test]
fn a_nested_arm_already_covered_is_unreachable() {
    let arms = vec![
        arm(variant("Outcome", "Err", vec![variant("E", "A", vec![])])),
        arm(variant("Outcome", "Err", vec![variant("E", "A", vec![])])),
    ];

    let report = analyze_match(&arms, &"Outcome", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.unreachable_arms[0].index, 1);
    assert_eq!(report.unreachable_arms[0].witness.as_deref(), Some("Outcome::Err(E::A)"));
}

#[test]
fn a_wildcard_after_a_nested_split_is_only_reachable_for_what_is_left() {
    let arms = vec![
        arm(variant("Outcome", "Err", vec![variant("E", "A", vec![])])),
        arm(variant("Outcome", "Err", vec![variant("E", "B", vec![Pat::Wildcard(span())])])),
        arm(Pat::Wildcard(span())),
    ];

    let report = analyze_match(&arms, &"Outcome", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness, None);
}

#[test]
fn a_nested_or_pattern_covers_each_alternative() {
    let arms = vec![
        arm(variant("Outcome", "Ok", vec![Pat::Wildcard(span())])),
        arm(variant(
            "Outcome",
            "Err",
            vec![Pat::Or(vec![variant("E", "A", vec![]), variant("E", "B", vec![Pat::Wildcard(span())])], span())],
        )),
    ];

    let report = analyze_match(&arms, &"Outcome", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness, None);
}

#[test]
fn a_bare_unit_variant_name_is_the_variant_not_a_catch_all() {
    let only_none = vec![arm(Pat::Ident("None".to_string(), span()))];
    let only_some = vec![arm(variant("Maybe", "Some", vec![Pat::Ident("n".to_string(), span())]))];
    let none_first = vec![
        arm(Pat::Ident("None".to_string(), span())),
        arm(variant("Maybe", "Some", vec![Pat::Ident("n".to_string(), span())])),
    ];

    let report = analyze_match(&only_none, &"Maybe", &Types);
    assert_eq!(report.missing_witness.as_deref(), Some("Maybe::Some(_)"));

    let report = analyze_match(&only_some, &"Maybe", &Types);
    assert_eq!(report.missing_witness.as_deref(), Some("Maybe::None"));

    let report = analyze_match(&none_first, &"Maybe", &Types);
    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness, None);
}

#[test]
fn a_bare_name_that_is_no_variant_binds() {
    let arms = vec![arm(Pat::Ident("anything".to_string(), span())), arm(Pat::Ident("None".to_string(), span()))];

    let report = analyze_match(&arms, &"Maybe", &Types);

    assert_eq!(report.unreachable_arms.len(), 1);
    assert_eq!(report.unreachable_arms[0].index, 1);
    assert_eq!(report.missing_witness, None);
}

#[test]
fn a_recursive_type_is_split_only_as_deep_as_the_patterns() {
    let arms = vec![
        arm(variant("List", "Nil", vec![])),
        arm(variant("List", "Cons", vec![Pat::Wildcard(span()), variant("List", "Nil", vec![])])),
    ];

    let report = analyze_match(&arms, &"List", &Types);

    assert_eq!(report.missing_witness.as_deref(), Some("List::Cons(_, List::Cons(_, _))"));
}

#[test]
fn a_tuple_payload_is_split_per_element() {
    let tuple = |first: bool, second: Pat| Pat::Tuple(vec![Pat::Literal(Literal::Bool(first), span()), second], span());
    let arms = vec![
        arm(variant("Boxed", "Of", vec![tuple(true, Pat::Wildcard(span()))])),
        arm(variant("Boxed", "Of", vec![tuple(false, Pat::Literal(Literal::Bool(true), span()))])),
    ];

    let report = analyze_match(&arms, &"Boxed", &Types);

    assert_eq!(report.missing_witness.as_deref(), Some("Boxed::Of((false, false))"));
}

#[test]
fn a_pattern_of_an_unanalysed_type_covers_nothing_and_is_not_reported() {
    let arms = vec![
        arm(Pat::Tuple(vec![Pat::Wildcard(span())], span())),
        arm(Pat::Tuple(vec![Pat::Wildcard(span())], span())),
    ];

    let report = analyze_match(&arms, &"unanalysed", &Types);

    assert!(report.unreachable_arms.is_empty());
    assert_eq!(report.missing_witness.as_deref(), Some("_"));
}

fn variant(enum_name: &str, variant: &str, fields: Vec<Pat>) -> Pat {
    Pat::Enum { path: vec![enum_name.to_string(), variant.to_string()], fields, span: span() }
}

fn arm(pattern: Pat) -> MatchArm {
    MatchArm { pattern, guard: None, body: Expr::Literal(Literal::Int(1), span()), span: span() }
}

fn span() -> Span {
    Span::new(FileId::new(0), 0, 0)
}
