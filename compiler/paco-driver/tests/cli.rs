use clap::CommandFactory;
use clap::Parser;
use paco_driver::{Cli, Commands, run};

#[test]
fn cli_exposes_core_subcommands() {
    let command = Cli::command();
    let names: Vec<_> = command.get_subcommands().map(|subcommand| subcommand.get_name().to_string()).collect();

    assert_eq!(
        names,
        vec![
            "new", "build", "check", "run", "test", "fmt", "clean", "explain", "guide", "lsp", "query", "rename",
            "shapes", "get", "mod", "update", "fix"
        ]
    );
}

#[test]
fn usage_names_paco_whatever_binary_parses_the_arguments() {
    let error = Cli::try_parse_from(["paco-compile", "frobnicate"]).unwrap_err().to_string();
    assert!(error.contains("Usage: paco [OPTIONS] <COMMAND>"), "{error}");
}

#[test]
fn version_prints_the_workspace_version_through_the_launcher() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_paco")).arg("--version").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("paco {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn run_subcommand_accepts_project_default_without_file_argument() {
    let cli = Cli::try_parse_from(["paco", "run"]).unwrap();

    assert!(matches!(cli.command, Commands::Run { file: None, .. }));
}

#[test]
fn clean_takes_an_optional_path_and_a_cache_flag() {
    let cli = Cli::try_parse_from(["paco", "clean", "--cache"]).unwrap();
    assert!(matches!(cli.command, Commands::Clean { path: None, cache: true }));
    let cli = Cli::try_parse_from(["paco", "clean", "app.paco"]).unwrap();
    assert!(matches!(cli.command, Commands::Clean { path: Some(_), cache: false }));
}

const GRID: &str = "use stdlib::dims;

struct Grid<T: Numeric + Add, const D: int...> {
    data: []T,
    dims: []i64,

    pub fn extent(&self, axis: i64) -> i64 {
        self.dims[axis]
    }

    pub fn add(&self, other: &Grid<T, D...>) -> Grid<T, D...> {
        Grid { data: slice_of_zeros<T>(self.data.len()), dims: slice_of_zeros<i64>(0) }
    }

    pub fn checked_add<const E: int...>(&self, other: &Grid<T, E...>) -> Result<Grid<T, D...>, dims::DimError> {
        Result::Ok(Grid { data: slice_of_zeros<T>(self.data.len()), dims: slice_of_zeros<i64>(0) })
    }
}
";

fn json_string(text: &str, at: usize) -> (String, usize) {
    let mut out = String::new();
    let mut chars = text[at + 1..].char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => return (out, at + 1 + index + 1),
            '\\' => match chars.next().map(|(_, c)| c) {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            },
            c => out.push(c),
        }
    }
    panic!("unterminated JSON string");
}

fn number_after(text: &str, key: &str) -> usize {
    let at = text.find(key).unwrap_or_else(|| panic!("no {key} in {text}")) + key.len();
    text[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("number in the JSON should parse")
}

/// The edits of the first fix of the first diagnostic with `code`.
fn first_fix(json: &str, code: &str) -> Vec<(usize, usize, String)> {
    let line = json
        .lines()
        .find(|line| line.contains(&format!("\"code\":\"{code}\"")))
        .unwrap_or_else(|| panic!("no {code} in {json}"));
    let fix = &line[line.find("\"rank\":1").expect("a rank-1 fix")..];
    let edits = &fix[..fix.find("]}").expect("end of the edits")];
    let mut out = Vec::new();
    for edit in edits.split("{\"file\"").skip(1) {
        let start = number_after(edit, "\"start\":");
        let end = number_after(edit, "\"end\":");
        let at = edit.find("\"replacement\":").expect("edit should have a replacement") + "\"replacement\":".len();
        out.push((start, end, json_string(edit, at).0));
    }
    out
}

#[test]
fn applying_the_first_json_fix_makes_the_program_check() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("step.paco");
    let source = format!(
        "{GRID}
fn step(a: Grid<f32, Dyn, 784>, b: Grid<f32, Dyn, 784>) -> Result<i64, dims::DimError> {{
    let c = a + &b;
    Result::Ok(c.data.len())
}}

fn main() {{
    print(0);
}}
"
    );
    std::fs::write(&path, &source).unwrap();
    let file = path.to_str().unwrap();
    let human = run(Cli::try_parse_from(["paco", "check", file]).unwrap()).unwrap_err();
    assert!(human.starts_with("error[PACO-E0342] "), "{human}");
    let json = run(Cli::try_parse_from(["paco", "check", "--json", file]).unwrap()).unwrap_err();
    assert!(json.contains("\"rank\":2") && json.contains("checked_add"), "{json}");
    let mut edits = first_fix(&json, "PACO-E0342");
    edits.sort_by_key(|(start, ..)| std::cmp::Reverse(*start));
    let mut fixed = source.clone();
    for (start, end, replacement) in edits {
        fixed.replace_range(start..end, &replacement);
    }
    std::fs::write(&path, &fixed).unwrap();
    run(Cli::try_parse_from(["paco", "check", file]).unwrap()).unwrap_or_else(|error| panic!("{fixed}\n{error}"));
}

#[test]
fn explain_accepts_case_insensitive_codes_with_optional_prefix() {
    for code in ["E0342", "e0342", "PACO-E0342", "paco-e0342"] {
        let output = run(Cli::try_parse_from(["paco", "explain", code]).unwrap()).unwrap();
        assert!(output.stdout.starts_with("PACO-E0342: cannot prove these dimensions are equal"), "{}", output.stdout);
        assert!(output.stdout.contains("polynomial normal forms"), "{}", output.stdout);
        assert!(output.stdout.contains("Fix: "), "{}", output.stdout);
        assert!(output.stdout.contains("0020-shape-generics.md"), "{}", output.stdout);
    }
    let error = run(Cli::try_parse_from(["paco", "explain", "e9999"]).unwrap()).unwrap_err();
    assert!(error.contains("unknown diagnostic code `PACO-E9999`"), "{error}");
}

#[test]
fn a_retired_code_names_its_successor() {
    let registry = "[E0100]\nmessage_template = \"old\"\nexplanation = \"gone\"\nstatus = \"retired\"\nsuperseded_by = \"E0342\"\n";
    let error = paco_driver::explain_in(registry, "E0100").unwrap_err();
    assert!(error.contains("PACO-E0100 is retired") && error.contains("PACO-E0342"), "{error}");
}

#[test]
fn a_retired_code_without_successor_says_why() {
    let registry = "[E0100]\nmessage_template = \"old\"\nexplanation = \"Retired: the check no longer exists.\"\nstatus = \"retired\"\n";
    let error = paco_driver::explain_in(registry, "E0100").unwrap_err();
    assert_eq!(error, "PACO-E0100 is retired: Retired: the check no longer exists.");
}

#[test]
fn ownership_and_borrow_codes_are_explained() {
    for code in
        ["E0501", "E0502", "E0503", "E0504", "E0505", "E0601", "E0602", "E0603", "E0604", "E0605", "E0606", "E0607"]
    {
        let output = run(Cli::try_parse_from(["paco", "explain", code]).unwrap()).unwrap();
        assert!(output.stdout.starts_with(&format!("PACO-{code}: ")), "{}", output.stdout);
        assert!(
            output.stdout.contains("ownership-borrowing-and-lifetimes")
                || output.stdout.contains("concurrency-tasks-generators-and-channels"),
            "{code}: {}",
            output.stdout
        );
    }
}

#[test]
fn retired_lint_names_point_at_their_replacement_codes() {
    for (old, new) in [("L0001", "E0501"), ("L0002", "E0505")] {
        let error = run(Cli::try_parse_from(["paco", "explain", old]).unwrap()).unwrap_err();
        assert!(error.contains(&format!("PACO-{old} is retired")) && error.contains(&format!("PACO-{new}")), "{error}");
    }
}

#[test]
fn autodiff_codes_are_explained() {
    for code in ["E0810", "E0811", "E0812", "E0813", "E0814", "E0815"] {
        let output = run(Cli::try_parse_from(["paco", "explain", code]).unwrap()).unwrap();
        assert!(output.stdout.starts_with(&format!("PACO-{code}: ")), "{}", output.stdout);
        assert!(output.stdout.contains("0021-automatic-differentiation.md"), "{}", output.stdout);
    }
}

#[test]
fn shapes_prints_every_dimensioned_let_with_its_origins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("step.paco");
    let source = format!(
        "{GRID}
fn step(x: Grid<f32, Dyn, 784>) -> Result<i64, dims::DimError> {{
    let n = x.dim(0);
    let x: Grid<f32, n, 784> = x.with_dims()?;
    let y = x + &x;
    Result::Ok(n)
}}

fn main() {{
    print(0);
}}
"
    );
    std::fs::write(&path, &source).unwrap();
    let file = path.to_str().unwrap();
    let line = |needle: &str| source.lines().position(|line| line.contains(needle)).unwrap() + 1;
    let (witness, refined, sum) = (line("let n = "), line("let x: "), line("let y = "));
    let output = run(Cli::try_parse_from(["paco", "shapes", file]).unwrap()).unwrap();
    let expected = format!(
        "{file}:{refined} x: Grid<f32, n, 784>\n  n bound at {file}:{witness}\n{file}:{sum} y: Grid<f32, n, 784>\n  n bound at {file}:{witness}\n"
    );
    assert_eq!(output.stdout, expected);
    let json = run(Cli::try_parse_from(["paco", "shapes", "--json", file]).unwrap()).unwrap();
    let rows: Vec<_> = json_lines(&json.stdout).into_iter().filter(|row| row["type"] == "shape").collect();
    assert_eq!(rows.len(), 2, "{}", json.stdout);
    let names = serde_json::json!([{"name": "n", "file": file, "line": witness}]);
    assert_eq!(
        rows[0],
        serde_json::json!({"type": "shape", "file": file, "line": refined, "name": "x", "ty": "Grid<f32, n, 784>", "names": names})
    );
    std::fs::write(&path, "fn main() {\n    let x: i64 = true;\n}\n").unwrap();
    let error = run(Cli::try_parse_from(["paco", "shapes", file]).unwrap()).unwrap_err();
    assert!(error.contains("PACO-E0302"), "{error}");
}

#[test]
fn every_named_dimension_code_is_explained() {
    for code in ["E0336", "E0342", "E0343", "E0344", "E0345", "E0346", "E0347", "E0348"] {
        let output = run(Cli::try_parse_from(["paco", "explain", code]).unwrap()).unwrap();
        assert!(output.stdout.starts_with(&format!("PACO-{code}: ")), "{}", output.stdout);
        assert!(
            output.stdout.contains("RFC: https://github.com/pacolang/rfcs/blob/main/text/0020-shape-generics.md"),
            "{code}: {}",
            output.stdout
        );
    }
}

/// Every line of `--json` output, checked against the rules every command
/// follows: a header first, a result last, and a `type` in each object.
fn json_lines(stdout: &str) -> Vec<serde_json::Value> {
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}\n{stdout}")))
        .collect();
    assert!(lines.iter().all(|line| line["type"].is_string()), "{stdout}");
    assert_eq!(lines[0]["type"], "paco", "{stdout}");
    assert_eq!((&lines[0]["version"], &lines[0]["schema"]), (&env!("CARGO_PKG_VERSION").into(), &1.into()), "{stdout}");
    assert!(lines.last().is_some_and(|line| line["type"] == "result" && line["ok"].is_boolean()), "{stdout}");
    assert_eq!(lines.iter().filter(|line| line["type"] == "result").count(), 1, "{stdout}");
    lines
}

/// Runs the compiler's binary in `dir`: its exit status, stdout and stderr.
fn paco(dir: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_paco-compile"))
        .args(args)
        .current_dir(dir)
        .env("PACO_CACHE", dir.join("cache"))
        .output()
        .expect("run paco-compile");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

/// `paco` with `--json`, expecting `status`: the objects between the header
/// and the result, and the result.
fn paco_json(dir: &std::path::Path, args: &[&str], status: i32) -> (Vec<serde_json::Value>, serde_json::Value) {
    let (code, stdout, stderr) = paco(dir, &[args, &["--json"]].concat());
    assert_eq!(code, Some(status), "{args:?}\n{stdout}\n{stderr}");
    let mut lines = json_lines(&stdout);
    let result = lines.pop().expect("a result");
    assert_eq!(result["ok"], status == 0, "{args:?}: {stdout}");
    (lines.split_off(1), result)
}

const TESTS: &str = r#"module demo;

#[test]
fn passes() { print("noise") }

#[test]
fn fails() {
    print("seen");
    panic("two\nlines")
}

#[bench]
fn measures(b: &mut Bencher) { b.iter(|| 1 + 1) }
"#;

#[test]
fn every_command_but_run_follows_the_json_contract() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let root = scratch.path();
    assert!(paco_json(root, &["new", "demo"], 0).0.is_empty());
    let dir = &root.join("demo");

    let (objects, result) = paco_json(dir, &["check", "main.paco"], 0);
    assert!(objects.is_empty());
    assert_eq!((&result["errors"], &result["warnings"]), (&0.into(), &0.into()));

    let (_, result) = paco_json(dir, &["build"], 0);
    let artifact = std::path::Path::new(result["artifact"].as_str().expect("an artifact"));
    assert!(artifact.is_absolute() && artifact.is_file(), "{result}");

    std::fs::write(dir.join("main_test.paco"), TESTS).expect("write the tests");
    let (objects, result) = paco_json(dir, &["test"], 1);
    assert_eq!((&result["passed"], &result["failed"]), (&1.into(), &1.into()));
    assert_eq!(objects.len(), 2);
    assert_eq!((&objects[0]["name"], &objects[0]["status"]), (&"main_test.paco::passes".into(), &"pass".into()));
    assert!(objects.iter().all(|test| test["type"] == "test" && test["duration_ns"].as_u64() > Some(0)), "{objects:?}");
    assert!(objects[0].get("output").is_none(), "{objects:?}");
    assert_eq!((&objects[1]["status"], &objects[1]["output"]), (&"fail".into(), &"seen\n".into()));
    assert_eq!(objects[1]["message"], "two\nlines");
    let (objects, _) = paco_json(dir, &["test", "--bench"], 0);
    assert_eq!(objects[0]["status"], "bench");
    assert!(objects[0]["ns_per_iter"].is_u64() && objects[0]["iterations"].as_u64() > Some(0), "{objects:?}");

    let (objects, _) = paco_json(dir, &["fmt", "main.paco"], 0);
    let source = std::fs::read_to_string(dir.join("main.paco")).expect("read main.paco");
    assert_eq!(
        objects,
        [serde_json::json!({"type": "format", "file": "main.paco", "changed": false, "formatted": source})]
    );
    std::fs::write(dir.join("main.paco"), source.replace("    print", "  print")).expect("write main.paco");
    let (objects, _) = paco_json(dir, &["fmt", "--write", "main.paco"], 0);
    assert_eq!(objects, [serde_json::json!({"type": "format", "file": "main.paco", "changed": true})]);

    let (objects, _) = paco_json(dir, &["explain", "PACO-E0301"], 0);
    assert_eq!((&objects[0]["code"], &objects[0]["status"]), (&"PACO-E0301".into(), &"active".into()));
    assert!(paco_json(dir, &["shapes", "main.paco"], 0).0.is_empty());
    assert!(paco_json(dir, &["clean"], 0).0.is_empty());
    assert!(paco_json(dir, &["fix"], 0).0.is_empty());
    assert!(paco_json(dir, &["get"], 0).0.is_empty());

    std::fs::write(dir.join("paco.mod"), "module = \"demo\"\n\n[dependencies]\n\"example.com/old\" = \"v1.0.0\"\n")
        .expect("write paco.mod");
    std::fs::write(dir.join("uses.paco"), "module demo;\n\nuse example.com/team/new as n;\n").expect("write uses.paco");
    let (objects, _) = paco_json(dir, &["mod", "tidy"], 0);
    assert_eq!(
        objects,
        [
            serde_json::json!({"type": "dependency", "module": "example.com/old", "version": "v1.0.0", "action": "removed"}),
            serde_json::json!({"type": "dependency", "module": "example.com/team/new", "version": null, "action": "added"}),
        ]
    );
    let bare = root.join("bare");
    std::fs::create_dir(&bare).expect("create a directory");
    assert!(paco_json(&bare, &["mod", "init", "bare"], 0).0.is_empty());
    // A command that doesn't exist, such as the `doc` that was never written.
    assert_eq!(paco(dir, &["doc"]).0, Some(2));
}

#[test]
fn json_diagnostics_give_the_span_of_the_error_and_of_each_label() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let source = "module main;\n\nfn take(s: string) {}\n\nfn main() {\n    let s = \"é\"; take(s); take(s)\n}\n";
    std::fs::write(dir.path().join("main.paco"), source).expect("write main.paco");
    let (objects, result) = paco_json(dir.path(), &["build"], 1);
    assert_eq!((&result["errors"], result.get("artifact")), (&1.into(), None));
    let [found] = objects.as_slice() else { panic!("one diagnostic: {objects:?}") };
    assert_eq!((&found["type"], &found["code"]), (&"diagnostic".into(), &"PACO-E0501".into()));
    let at = source.rfind("s)").expect("the second use");
    assert_eq!((&found["start"], &found["end"]), (&at.into(), &(at + 1).into()));
    // Columns count bytes, so `é` takes two.
    let column = at - source[..at].rfind('\n').expect("a line before");
    assert_eq!(
        (&found["line"], &found["column"], &found["end_column"]),
        (&6.into(), &column.into(), &(column + 1).into())
    );
    assert!(found["labels"].as_array().expect("labels").iter().all(|label| label["end"].is_u64()), "{found}");
    assert!(found["notes"].as_array().expect("notes").iter().all(serde_json::Value::is_string), "{found}");
}

#[test]
fn json_reports_failures_of_the_command_itself() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    let (objects, _) = paco_json(dir.path(), &["check", "missing.paco"], 1);
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0]["type"], "error");
    assert!(objects[0]["message"].as_str().is_some_and(|message| message.contains("missing.paco")), "{objects:?}");
    let (objects, _) = paco_json(dir.path(), &["check"], 2);
    assert_eq!(objects[0]["type"], "error");
    let (code, stdout, stderr) = paco(dir.path(), &["check", "--format", "json", "x.paco"]);
    assert_eq!((code, stdout.as_str()), (Some(2), ""));
    assert!(stderr.contains("unexpected argument '--format'"), "{stderr}");
}

/// The limit is below the stack of a compiler with debug assertions.
#[cfg(all(target_os = "linux", target_pointer_width = "64", debug_assertions))]
#[test]
fn a_limit_on_address_space_is_not_an_internal_error() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    std::fs::write(dir.path().join("one.paco"), "fn main() { print(1); }").expect("write the program");
    let limited = |json: &str| {
        let output = std::process::Command::new("sh")
            .args(["-c", &format!("ulimit -v 1000000; exec \"$0\" check one.paco {json}")])
            .arg(env!("CARGO_BIN_EXE_paco-compile"))
            .current_dir(dir.path())
            .env("PACO_CACHE", dir.path().join("cache"))
            .output()
            .expect("run sh");
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        (String::from_utf8(output.stdout).expect("UTF-8"), String::from_utf8(output.stderr).expect("UTF-8"))
    };
    let (_, stderr) = limited("");
    assert!(stderr.starts_with("error: the system did not give the compiler the 1024 MiB"), "{stderr}");
    assert!(stderr.contains("ulimit -v") && !stderr.contains("internal compiler error"), "{stderr}");
    let (stdout, _) = limited("--json");
    let lines = json_lines(&stdout);
    assert_eq!(lines[1]["type"], "error", "{stdout}");
    assert!(lines[1]["message"].as_str().is_some_and(|message| message.contains("1024 MiB")), "{stdout}");
}

#[test]
fn run_leaves_stdout_to_the_program() {
    let dir = tempfile::tempdir().expect("a scratch directory");
    for args in [&["run", "--json", "x.paco"][..], &["--json", "run"], &["run", "--json", "--nope"]] {
        let (code, stdout, stderr) = paco(dir.path(), args);
        assert_eq!((code, stdout.as_str()), (Some(2), ""), "{args:?}: {stderr}");
    }
    let (_, _, stderr) = paco(dir.path(), &["run", "--json", "x.paco"]);
    assert!(stderr.starts_with("paco run has no --json: its stdout is the program's."), "{stderr}");
}

#[test]
fn every_wrong_import_is_a_json_diagnostic() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let dir = scratch.path();
    // `u` is also a letter of `use`: the column is still the path's.
    let source = "module main;\nuse stdlib::strng;\nuse helprs;\nuse u;\nfn main() { print(\"a\") }\n";
    std::fs::write(dir.join("main.paco"), source).expect("write the program");
    let (objects, result) = paco_json(dir, &["check", "main.paco"], 1);
    assert_eq!(result["errors"], 3);
    let found: Vec<_> =
        objects.iter().map(|object| (&object["code"], &object["file"], &object["line"], &object["column"])).collect();
    let (code, file) = (serde_json::json!("PACO-E1012"), serde_json::json!("main.paco"));
    let (second, third, fourth) = (serde_json::json!(2), serde_json::json!(3), serde_json::json!(4));
    let fifth = serde_json::json!(5);
    assert_eq!(found, [second, third, fourth].each_ref().map(|line| (&code, &file, line, &fifth)));
    let standard = objects[0]["message"].as_str().expect("a message");
    assert_eq!(standard, "cannot find module `stdlib::strng`: the standard library has no such module");
    let own = objects[1]["message"].as_str().expect("a message");
    assert_eq!(own, "cannot find module `helprs`: expected a file at `helprs.paco`");
}

#[test]
fn a_cycle_through_the_entry_is_reported_at_the_use_of_it() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let dir = scratch.path();
    std::fs::write(dir.join("main.paco"), "module main;\nuse absent;\nuse other;\nfn main() {}\n").expect("main");
    std::fs::write(dir.join("other.paco"), "module other;\nuse main;\n").expect("other");
    let (objects, result) = paco_json(dir, &["check", "main.paco"], 1);
    assert_eq!(result["errors"], 2);
    let found: Vec<_> = objects.iter().map(|object| (&object["code"], &object["file"], &object["line"])).collect();
    let (missing, cycle) = (serde_json::json!("PACO-E1012"), serde_json::json!("PACO-E1013"));
    let (main, other, second) = (serde_json::json!("main.paco"), serde_json::json!("other.paco"), serde_json::json!(2));
    assert_eq!(found, [(&missing, &main, &second), (&cycle, &other, &second)]);
}

#[test]
fn a_circular_import_keeps_the_wrong_import_before_it() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let dir = scratch.path();
    std::fs::write(dir.join("main.paco"), "module main;\nuse absent;\nuse cycle;\nfn main() {}\n").expect("main");
    std::fs::write(dir.join("cycle.paco"), "module cycle;\nuse cycle;\n").expect("cycle");
    let (objects, result) = paco_json(dir, &["check", "main.paco"], 1);
    assert_eq!(result["errors"], 2);
    let found: Vec<_> = objects.iter().map(|object| (&object["code"], &object["file"], &object["line"])).collect();
    let (missing, cycle) = (serde_json::json!("PACO-E1012"), serde_json::json!("PACO-E1013"));
    let (main, looped, second) =
        (serde_json::json!("main.paco"), serde_json::json!("cycle.paco"), serde_json::json!(2));
    assert_eq!(found, [(&missing, &main, &second), (&cycle, &looped, &second)]);
}
