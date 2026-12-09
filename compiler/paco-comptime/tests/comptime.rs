use clap::Parser;
use paco_driver::{Cli, run as drive};

/// Checks and builds `source`, then runs the binary: the result is what the
/// compiler printed while evaluating `comptime` code followed by what the
/// program printed, or the compiler's diagnostics.
fn run(source: &str) -> Result<String, String> {
    let dir = tempfile::tempdir().expect("temp dir should be creatable");
    let file = dir.path().join("main.paco");
    std::fs::write(&file, source).expect("test source should be writable");
    let path = file.to_str().expect("temp path should be UTF-8");
    let checked = drive(Cli::try_parse_from(["paco", "check", path]).expect("command line should parse"))?;
    if checked.stderr.contains("error") {
        return Err(checked.stderr);
    }
    let built = drive(Cli::try_parse_from(["paco", "build", path]).expect("command line should parse"))?;
    let binary = std::process::Command::new(file.with_extension(std::env::consts::EXE_EXTENSION))
        .output()
        .expect("compiled binary should run");
    assert!(binary.status.success(), "{}", String::from_utf8_lossy(&binary.stderr));
    Ok(built.stdout + &String::from_utf8_lossy(&binary.stdout))
}

#[test]
fn comptime_block_evaluates_its_inner_expression() {
    let output = run("fn main() { print(comptime { 1 + 2 }) }").expect("should evaluate");
    assert_eq!(output, "3\n");
}

#[test]
fn mutex_update_runs_its_closure_on_the_value_inside_comptime() {
    let source = "fn main() {\n    print(comptime {\n        let m = Mutex::new(1);\n        m.update(|v| *v += 41);\n        m.lock()\n    })\n}\n";
    assert_eq!(run(source).expect("should evaluate"), "42\n");
}

#[test]
fn file_io_inside_comptime_is_rejected() {
    let error =
        run(r#"fn main() { comptime { let mut out: string = ""; fs_read_to_string(&"x", &mut out); }; }"#).unwrap_err();
    assert!(error.contains("file I/O"), "{error}");
    assert!(error.contains("not allowed inside `comptime`"), "{error}");
}

#[test]
fn writing_a_file_or_reading_stdin_inside_comptime_is_rejected() {
    for (call, what) in [
        (r#"fs_write_string(&"x", &"y")"#, "file I/O"),
        (r#"let mut out: string = ""; stdin_read_to_string(&mut out)"#, "reading stdin"),
        (r#"let mut out: string = ""; stdin_read_line(&mut out)"#, "reading stdin"),
    ] {
        let error = run(&format!("fn main() {{ comptime {{ {call} }}; }}")).unwrap_err();
        assert!(error.contains(what), "{error}");
        assert!(error.contains("not allowed inside `comptime`"), "{error}");
    }
}

#[test]
fn ffi_inside_comptime_is_rejected() {
    let error = run(r#"
extern "C" {
    fn abs(n: i64) -> i64;
}

fn main() {
    comptime { unsafe { abs(0 - 1) } };
}
"#)
    .unwrap_err();
    assert!(error.contains("extern"), "{error}");
    assert!(error.contains("not allowed inside `comptime`"), "{error}");
}

#[test]
fn spawn_inside_comptime_is_rejected() {
    let error = run(r#"
fn worker() -> i64 { 1 }

fn main() {
    comptime { spawn worker() };
}
"#)
    .unwrap_err();
    assert!(error.contains("spawning a task"), "{error}");
    assert!(error.contains("not allowed inside `comptime`"), "{error}");
}

#[test]
fn a_runaway_comptime_loop_is_stopped_rather_than_hanging() {
    let error = run(r#"
fn main() {
    comptime {
        let mut i: i64 = 0;
        while i >= 0 {
            i = i + 1
        }
        i
    };
}
"#)
    .unwrap_err();
    assert!(error.contains("instruction budget"), "{error}");
}

#[test]
fn unbounded_recursion_inside_comptime_is_stopped_by_the_instruction_budget() {
    let error = run(r#"
fn count_up(n: i64) -> i64 {
    count_up(n + 1)
}

fn main() {
    comptime { count_up(0) };
}
"#)
    .unwrap_err();
    assert!(error.contains("call-depth limit"), "{error}");
    assert!(error.contains("unbounded recursion"), "{error}");
}

#[test]
fn a_type_typed_parameter_binds_to_a_type_value() {
    let output = run(r#"
struct Foo { x: i64 }

fn f(t: type) {
    print(t)
}

fn main() {
    f(Foo)
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "Foo\n");
}

#[test]
fn fields_of_yields_fields_in_declaration_order_inside_comptime() {
    let output = run(r#"
struct User { name: string, age: i64 }

fn main() {
    comptime {
        for field in fields_of(User) {
            print(field.name)
        }
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "name\nage\n");
}

#[test]
fn fields_of_outside_comptime_is_rejected() {
    let error = run(r#"
struct User { name: string, age: i64 }

fn main() {
    fields_of(User);
}
"#)
    .unwrap_err();
    assert!(error.contains("fields_of"), "{error}");
    assert!(error.contains("comptime"), "{error}");
}

#[test]
fn type_name_returns_the_captured_types_own_name() {
    let output = run(r#"
struct User { name: string, age: i64 }

fn main() {
    comptime {
        print(type_name(User))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "User\n");
}

#[test]
fn fields_of_returns_a_fresh_independent_snapshot_each_call() {
    // `phase-9-comptime` task 4.7: introspection is read-only by
    // construction, not by an enforced runtime check — `FieldInfo` has no
    // methods at all (so no setter exists to call), and `fields_of`
    // builds a fresh `Vec<FieldInfo>` from the struct decl on every call
    // rather than handing out a live view into it. Calling it twice on
    // the same type yields two independent, identically-shaped results.
    let output = run(r#"
struct User { name: string, age: i64 }

fn main() {
    comptime {
        let a = fields_of(User);
        let b = fields_of(User);
        print(type_name(User))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "User\n");
}

#[test]
fn quote_substitutes_a_type_position_splice() {
    let output = run(r#"
struct User { name: string, age: i64 }

fn make(t: type) -> string {
    let c = quote { methods #(t) { fn hello(&self) -> i64 { 1 } } };
    code_to_string(c)
}

fn main() {
    print(comptime { make(User) })
}
"#)
    .expect("should evaluate");
    assert!(output.contains("methods User {"), "{output}");
}

#[test]
fn quote_substitutes_an_expression_position_splice() {
    let output = run(r#"
fn main() {
    comptime {
        let c = quote { #(41) };
        print(code_to_string(c))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "41\n");
}

#[test]
fn quote_substitutes_an_identifier_position_splice() {
    let output = run(r#"
fn main() {
    comptime {
        let c = quote { self.#("age") };
        print(code_to_string(c))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "self.age\n");
}

#[test]
fn quote_substitutes_all_three_splice_positions_in_one_template() {
    let output = run(r#"
struct User { name: string, age: i64 }

fn make(t: type, field: string) -> string {
    let c = quote {
        methods #(t) {
            fn describe(&self) -> i64 {
                let bonus = #(41);
                self.#(field)
            }
        }
    };
    code_to_string(c)
}

fn main() {
    print(comptime { make(User, "age") })
}
"#)
    .expect("should evaluate");
    assert!(output.contains("methods User {"), "{output}");
    assert!(output.contains("41"), "{output}");
    assert!(output.contains("self.age"), "{output}");
}

#[test]
fn code_join_concatenates_fragments_with_the_separator_as_raw_code() {
    let output = run(r#"
fn main() {
    comptime {
        let mut pieces: Vec<Code> = Vec::new();
        pieces.push(quote { "a" });
        pieces.push(quote { "b" });
        pieces.push(quote { "c" });
        let joined = Code::join(pieces, " + \", \" + ");
        print(code_to_string(joined))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "\"a\" + \", \" + \"b\" + \", \" + \"c\"\n");
}

#[test]
fn a_type_typed_parameter_can_be_passed_to_fields_of_or_type_name_on_itself() {
    // Bug found implementing `phase-9-comptime` task 7.1 (`derive_display`
    // calling `type_name(t)`/`fields_of(t)` on its own `t: type`
    // parameter): `eval_args_for_call`'s `type`-argument special-casing
    // always resolved a bare identifier as a literal struct/enum name,
    // even when it was already a bound `type`-typed parameter — treating
    // `t` as a struct literally named "t" instead of reusing its already-
    // bound `Value::Type`.
    let output = run(r#"
struct User { name: string, age: i64 }

fn inner(t: type) -> string {
    type_name(t)
}

fn main() {
    comptime {
        print(inner(User))
    }
}
"#)
    .expect("should evaluate");
    assert_eq!(output, "User\n");
}

#[test]
fn quote_builds_one_match_arm_per_variant_from_variants_of() {
    let output = run(r#"
enum Shape { Circle(i64), Rect(i64, string), Empty }

fn make(t: type) -> string {
    let mut arms: Vec<Code> = Vec::new();
    for v in variants_of(t) {
        let mut binds: Vec<Code> = Vec::new();
        for f in v.fields {
            binds.push(Code::ident(string_concat(&"a", &f.name)));
        }
        let pat = quote { #(t)::#(&v.name)(#(&binds)) };
        arms.push(quote { #(pat) => #(t)::#(&v.name)(#(&binds)) });
    }
    code_to_string(quote { match self { #(&arms) } })
}

fn main() {
    print(comptime { make(Shape) })
}
"#)
    .expect("should evaluate");
    assert!(output.contains("Shape::Circle(a0) => Shape::Circle(a0)"), "{output}");
    assert!(output.contains("Shape::Rect(a0, a1) => Shape::Rect(a0, a1)"), "{output}");
    assert!(output.contains("Shape::Empty => Shape::Empty"), "{output}");
}

#[test]
fn quote_splices_field_names_and_a_field_list_into_a_struct_literal() {
    let output = run(r#"
struct P { name: string, n: i64 }

fn make(t: type) -> string {
    let mut fields: Vec<Code> = Vec::new();
    for f in fields_of(t) {
        fields.push(quote { #(&f.name): self.#(&f.name).clone() });
    }
    code_to_string(quote { #(t) { #(&fields) } })
}

fn main() {
    print(comptime { make(P) })
}
"#)
    .expect("should evaluate");
    assert!(output.contains("P { name: self.name.clone(), n: self.n.clone() }"), "{output}");
}

#[test]
fn a_derive_built_from_variants_of_and_fields_of_runs_on_an_enum_and_a_struct() {
    // Every arm binds `a0` from the same `Code::ident`, at the same span,
    // to a payload of a different type.
    let output = run(r#"
#[derivable(derive_dup)]
trait Dup { fn dup(&self) -> Self; }

comptime fn derive_dup(t: type) -> Code {
    if is_enum(t) {
        let mut arms: Vec<Code> = Vec::new();
        for v in variants_of(t) {
            let mut binds: Vec<Code> = Vec::new();
            let mut copies: Vec<Code> = Vec::new();
            for f in v.fields {
                let name = string_concat(&"a", &f.name);
                binds.push(Code::ident(name.clone()));
                copies.push(quote { #(Code::ident(name)).clone() });
            }
            let pattern = quote { #(t)::#(&v.name)(#(&binds)) };
            arms.push(quote { #(pattern) => #(t)::#(&v.name)(#(&copies)) });
        }
        quote { methods #(t) { pub fn dup(&self) -> #(t) { match self { #(&arms) } } } }
    } else {
        let mut fields: Vec<Code> = Vec::new();
        for f in fields_of(t) {
            fields.push(quote { #(&f.name): self.#(&f.name).clone() });
        }
        quote { methods #(t) { pub fn dup(&self) -> #(t) { #(t) { #(&fields) } } } }
    }
}

#[derive(Dup)]
enum Shape { Circle(i64), Label(string), Pair(i64, string), Empty }

#[derive(Dup)]
struct P { name: string, n: i64 }

fn main() {
    match Shape::Label("hi").dup() {
        Shape::Label(text) => print(text),
        _ => print("wrong"),
    }
    match Shape::Pair(3, "three").dup() {
        Shape::Pair(n, text) => print(string_concat(&int_to_string(n), &text)),
        _ => print("wrong"),
    }
    match Shape::Empty.dup() {
        Shape::Empty => print("empty"),
        _ => print("wrong"),
    }
    let p = P { name: "ann", n: 7 };
    let q = p.dup();
    print(q.name);
    print(q.n);
}
"#)
    .expect("should build and run");
    assert_eq!(output, "hi\n3three\nempty\nann\n7\n");
}

#[test]
fn code_ident_rejects_a_string_that_is_not_one_identifier() {
    let error = run(r#"
fn main() {
    comptime { print(code_to_string(Code::ident("a b"))) }
}
"#)
    .expect_err("should be rejected");
    assert!(error.contains("Code::ident expects an identifier"), "{error}");
}

#[test]
fn a_pattern_splice_outside_a_quote_is_rejected() {
    let error = run(r#"
fn main() {
    match 1 {
        #(1) => print(0),
        _ => print(1),
    }
}
"#)
    .expect_err("should be rejected");
    assert!(error.contains("PACO-E0365"), "{error}");
}
