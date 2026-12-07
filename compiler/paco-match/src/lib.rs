//! Pattern usefulness and exhaustiveness analysis (Maranget's algorithm).
//!
//! The arms of a `match` form a matrix with one row per unguarded arm. An arm
//! is unreachable when it is not *useful* against the rows above it, and the
//! match is non-exhaustive when a row of wildcards would still be useful
//! against all of them; the witness is the value that row stands for. The
//! analysis recurses into constructor payloads, so a pattern nested at any
//! depth (`Err(E::B(_))`) is split the same way as the outermost one.
//!
//! What a type looks like -- its constructors and the types of their fields --
//! is for the caller to say through [`Signature`]; this crate knows no type
//! checker.

use paco_syntax::ast::{Literal, MatchArm, Pat};

/// What the analysis needs to know about the types a `match` is over.
pub trait Signature {
    /// A handle for a type, cheap to clone.
    type Ty: Clone;

    /// The shape of `ty`.
    fn shape(&self, ty: &Self::Ty) -> Shape<Self::Ty>;
}

/// How the values of a type are told apart.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Shape<T> {
    /// Every value is built by exactly one of these constructors, listed in
    /// declaration order.
    Closed(Vec<Constructor<T>>),
    /// Values are told apart by literals and ranges alone (integers, strings,
    /// ...), so no finite set of arms covers them all.
    Open,
    /// Not analysed: a refutable pattern of this type covers nothing and is
    /// never reported.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Constructor<T> {
    /// What a diagnostic calls it (`Shape::Circle`, `true`); empty for the one
    /// constructor of a tuple.
    pub name: String,
    /// The types of its fields, in order.
    pub fields: Vec<T>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsefulnessReport {
    pub unreachable_arms: Vec<UnreachableArm>,
    pub missing_witness: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnreachableArm {
    pub index: usize,
    pub witness: Option<String>,
}

pub fn analyze_match<S: Signature>(arms: &[MatchArm], scrutinee: &S::Ty, signature: &S) -> UsefulnessReport {
    let check = Check { signature };
    let types = [scrutinee.clone()];
    let mut rows: Vec<Row> = Vec::new();
    let mut unreachable_arms = Vec::new();

    for (index, arm) in arms.iter().enumerate() {
        let lowered = lower(&arm.pattern, scrutinee, signature);
        let reachable = match &lowered {
            Some(pattern) => check.useful(&rows, std::slice::from_ref(pattern), &types),
            // A pattern the analysis cannot read is only known to be dead once
            // the arms above leave nothing to match.
            None => check.missing(&rows, &types).is_some(),
        };
        if !reachable {
            let witness = check.already_covered(&rows, lowered.as_ref(), &types);
            unreachable_arms.push(UnreachableArm { index, witness: Some(witness) });
            continue;
        }
        if let (Some(pattern), None) = (lowered, &arm.guard) {
            rows.push(vec![pattern]);
        }
    }

    let missing_witness = check.missing(&rows, &types).and_then(|witness| witness.first().map(render));
    UsefulnessReport { unreachable_arms, missing_witness }
}

/// A pattern lowered against the type it is matched with.
#[derive(Clone, Debug)]
enum Pt {
    Wild,
    /// A constructor of a closed type: a variant, `true`/`false`, a tuple.
    Con {
        name: String,
        fields: Vec<Pt>,
    },
    /// A literal of an open type, by its key.
    Value(String),
    Range(IntRange),
    Or(Vec<Pt>),
}

type Row = Vec<Pt>;

struct Check<'a, S> {
    signature: &'a S,
}

impl<S: Signature> Check<'_, S> {
    /// Whether some value matches `pattern` (one pattern per column of `types`)
    /// that no row matches.
    fn useful(&self, rows: &[Row], pattern: &[Pt], types: &[S::Ty]) -> bool {
        let (Some((head, pattern_rest)), Some((ty, types_rest))) = (pattern.split_first(), types.split_first()) else {
            return rows.is_empty();
        };
        let rows = expand_or(rows);
        match head {
            Pt::Or(alternatives) => alternatives.iter().any(|alternative| {
                let pattern = [std::slice::from_ref(alternative), pattern_rest].concat();
                self.useful(&rows, &pattern, types)
            }),
            Pt::Con { name, fields } => {
                let Shape::Closed(constructors) = self.signature.shape(ty) else {
                    return true;
                };
                let Some(constructor) = constructors.iter().find(|constructor| constructor.name == *name) else {
                    return true;
                };
                self.useful(
                    &specialize(&rows, name, constructor.fields.len()),
                    &[fields.as_slice(), pattern_rest].concat(),
                    &[constructor.fields.as_slice(), types_rest].concat(),
                )
            }
            Pt::Value(_) | Pt::Range(_) => {
                let rows: Vec<Row> =
                    rows.iter().filter(|row| covers(&row[0], head)).map(|row| row[1..].to_vec()).collect();
                self.useful(&rows, pattern_rest, types_rest)
            }
            Pt::Wild => match self.signature.shape(ty) {
                Shape::Closed(constructors)
                    if constructors.iter().all(|constructor| is_present(&rows, constructor)) =>
                {
                    constructors.iter().any(|constructor| {
                        let arity = constructor.fields.len();
                        self.useful(
                            &specialize(&rows, &constructor.name, arity),
                            &[vec![Pt::Wild; arity].as_slice(), pattern_rest].concat(),
                            &[constructor.fields.as_slice(), types_rest].concat(),
                        )
                    })
                }
                _ => self.useful(&default_rows(&rows), pattern_rest, types_rest),
            },
        }
    }

    /// A value, one pattern per column of `types`, that no row matches.
    fn missing(&self, rows: &[Row], types: &[S::Ty]) -> Option<Vec<Pt>> {
        let Some((ty, types_rest)) = types.split_first() else {
            return rows.is_empty().then(Vec::new);
        };
        let rows = expand_or(rows);
        let Shape::Closed(constructors) = self.signature.shape(ty) else {
            return self.missing(&default_rows(&rows), types_rest).map(|rest| [vec![Pt::Wild], rest].concat());
        };
        for constructor in &constructors {
            let arity = constructor.fields.len();
            let witness = if is_present(&rows, constructor) {
                let specialized = specialize(&rows, &constructor.name, arity);
                self.missing(&specialized, &[constructor.fields.as_slice(), types_rest].concat()).map(|mut witness| {
                    let rest = witness.split_off(arity);
                    let head = Pt::Con { name: constructor.name.clone(), fields: witness };
                    [vec![head], rest].concat()
                })
            } else {
                // No row names it, so only the wildcard rows can match it;
                // its fields are not looked at, which is what keeps a
                // recursive type finite.
                self.missing(&default_rows(&rows), types_rest).map(|rest| {
                    let head = Pt::Con { name: constructor.name.clone(), fields: vec![Pt::Wild; arity] };
                    [vec![head], rest].concat()
                })
            };
            if witness.is_some() {
                return witness;
            }
        }
        None
    }

    /// What a diagnostic says covers an unreachable arm.
    fn already_covered(&self, rows: &[Row], pattern: Option<&Pt>, types: &[S::Ty]) -> String {
        if rows.iter().any(|row| matches!(row[0], Pt::Wild)) {
            "_".to_string()
        } else if self.missing(rows, types).is_none() {
            "all constructors".to_string()
        } else {
            pattern.map_or_else(|| "_".to_string(), render)
        }
    }
}

fn is_present<T>(rows: &[Row], constructor: &Constructor<T>) -> bool {
    rows.iter().any(|row| matches!(&row[0], Pt::Con { name, .. } if *name == constructor.name))
}

/// Replaces every row whose first pattern is an or-pattern by one row per
/// alternative.
fn expand_or(rows: &[Row]) -> Vec<Row> {
    fn push(row: Row, expanded: &mut Vec<Row>) {
        match &row[0] {
            Pt::Or(alternatives) => {
                for alternative in alternatives {
                    let mut row = row.clone();
                    row[0] = alternative.clone();
                    push(row, expanded);
                }
            }
            _ => expanded.push(row),
        }
    }
    let mut expanded = Vec::new();
    for row in rows {
        push(row.clone(), &mut expanded);
    }
    expanded
}

/// The rows that can match a value built by constructor `name`, with its
/// fields in place of their first column.
fn specialize(rows: &[Row], name: &str, arity: usize) -> Vec<Row> {
    rows.iter()
        .filter_map(|row| match &row[0] {
            Pt::Wild => Some([vec![Pt::Wild; arity], row[1..].to_vec()].concat()),
            Pt::Con { name: head, fields } if head == name => Some([fields.clone(), row[1..].to_vec()].concat()),
            _ => None,
        })
        .collect()
}

/// The rows that match whatever the first column holds, without it.
fn default_rows(rows: &[Row]) -> Vec<Row> {
    rows.iter().filter(|row| matches!(row[0], Pt::Wild)).map(|row| row[1..].to_vec()).collect()
}

/// Whether a row whose first pattern is `row_head` matches every value that
/// `pattern` does, for a literal or a range.
fn covers(row_head: &Pt, pattern: &Pt) -> bool {
    match (row_head, pattern) {
        (Pt::Wild, _) => true,
        (Pt::Value(covering), Pt::Value(covered)) => covering == covered,
        (Pt::Range(range), Pt::Value(value)) => value.parse::<i64>().is_ok_and(|value| range.contains(value)),
        (Pt::Range(range), Pt::Range(other)) => range.contains_range(other),
        _ => false,
    }
}

fn render(pattern: &Pt) -> String {
    let list = |patterns: &[Pt], separator: &str| patterns.iter().map(render).collect::<Vec<_>>().join(separator);
    match pattern {
        Pt::Wild => "_".to_string(),
        Pt::Con { name, fields } if fields.is_empty() && !name.is_empty() => name.clone(),
        Pt::Con { name, fields } => format!("{name}({})", list(fields, ", ")),
        Pt::Value(key) => key.clone(),
        Pt::Range(range) => range.display(),
        Pt::Or(alternatives) => list(alternatives, " | "),
    }
}

/// Reads `pattern` as a pattern for a value of type `ty`, or `None` when it is
/// refutable in a way the analysis cannot follow (it then covers nothing).
fn lower<S: Signature>(pattern: &Pat, ty: &S::Ty, signature: &S) -> Option<Pt> {
    let shape = signature.shape(ty);
    match pattern {
        Pat::Wildcard(_) => Some(Pt::Wild),
        // A bare name is a unit variant when the type has one by that name,
        // and a binding otherwise -- the same rule the type checker binds by.
        Pat::Ident(name, _) => Some(match &shape {
            Shape::Closed(constructors) => constructors
                .iter()
                .find(|constructor| constructor.fields.is_empty() && short_name(&constructor.name) == name)
                .map_or(Pt::Wild, |constructor| Pt::Con { name: constructor.name.clone(), fields: Vec::new() }),
            _ => Pt::Wild,
        }),
        Pat::Binding { pattern, .. } | Pat::Reference { pattern, .. } => lower(pattern, ty, signature),
        Pat::Literal(literal, _) => {
            let key = literal_key(literal);
            match shape {
                Shape::Closed(constructors) => constructors
                    .iter()
                    .any(|constructor| constructor.name == key && constructor.fields.is_empty())
                    .then(|| Pt::Con { name: key, fields: Vec::new() }),
                Shape::Open => Some(Pt::Value(key)),
                Shape::Unknown => None,
            }
        }
        // Only a `quote` template holds one, and substitution replaces it.
        Pat::Splice(..) => None,
        Pat::Range { start, end, inclusive, .. } => match shape {
            Shape::Open => int_range(start, end, *inclusive).map(Pt::Range),
            _ => None,
        },
        Pat::Enum { path, fields, .. } => {
            let Shape::Closed(constructors) = shape else {
                return None;
            };
            let name = path.last()?;
            let constructor = constructors.iter().find(|constructor| short_name(&constructor.name) == name)?;
            let fields = lower_fields(fields, &constructor.fields, signature)?;
            Some(Pt::Con { name: constructor.name.clone(), fields })
        }
        Pat::Tuple(elements, _) => {
            let Shape::Closed(constructors) = shape else {
                return None;
            };
            let [constructor] = constructors.as_slice() else {
                return None;
            };
            let fields = lower_fields(elements, &constructor.fields, signature)?;
            Some(Pt::Con { name: constructor.name.clone(), fields })
        }
        Pat::Or(alternatives, _) => {
            alternatives.iter().map(|alternative| lower(alternative, ty, signature)).collect::<Option<_>>().map(Pt::Or)
        }
        Pat::Struct { .. } => is_irrefutable_pattern(pattern).then_some(Pt::Wild),
    }
}

/// `patterns` lowered against `types`, if there is one pattern per type.
fn lower_fields<S: Signature>(patterns: &[Pat], types: &[S::Ty], signature: &S) -> Option<Vec<Pt>> {
    if patterns.len() != types.len() {
        return None;
    }
    patterns.iter().zip(types).map(|(pattern, ty)| lower(pattern, ty, signature)).collect()
}

fn short_name(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct IntRange {
    start: i64,
    end: i64,
    inclusive: bool,
}

impl IntRange {
    fn contains(self, value: i64) -> bool {
        let Some(end) = self.inclusive_end() else {
            return false;
        };
        self.start <= value && value <= end
    }

    fn contains_range(self, other: &Self) -> bool {
        let Some(self_end) = self.inclusive_end() else {
            return false;
        };
        let Some(other_end) = other.inclusive_end() else {
            return true;
        };
        self.start <= other.start && other_end <= self_end
    }

    fn inclusive_end(self) -> Option<i64> {
        if self.inclusive { Some(self.end) } else { self.end.checked_sub(1) }
    }

    fn display(&self) -> String {
        if self.inclusive { format!("{}..={}", self.start, self.end) } else { format!("{}..{}", self.start, self.end) }
    }
}

fn int_range(start: &Pat, end: &Pat, inclusive: bool) -> Option<IntRange> {
    Some(IntRange { start: int_literal(start)?, end: int_literal(end)?, inclusive })
}

fn int_literal(pattern: &Pat) -> Option<i64> {
    match pattern {
        Pat::Literal(Literal::Int(value), _) => Some(*value),
        _ => None,
    }
}

fn is_irrefutable_pattern(pattern: &Pat) -> bool {
    match pattern {
        Pat::Wildcard(_) | Pat::Ident(_, _) => true,
        Pat::Binding { pattern, .. } | Pat::Reference { pattern, .. } => is_irrefutable_pattern(pattern),
        Pat::Or(patterns, _) => patterns.iter().any(is_irrefutable_pattern),
        Pat::Struct { fields, .. } => fields.iter().all(|(_, pattern)| is_irrefutable_pattern(pattern)),
        Pat::Literal(_, _) | Pat::Tuple(_, _) | Pat::Enum { .. } | Pat::Range { .. } | Pat::Splice(..) => false,
    }
}

fn literal_key(literal: &Literal) -> String {
    match literal {
        Literal::Bool(value) => value.to_string(),
        Literal::Int(value) => value.to_string(),
        Literal::Float(value) => value.to_string(),
        Literal::String(value) => format!("{value:?}"),
        Literal::Char(value) => value.to_string(),
    }
}
