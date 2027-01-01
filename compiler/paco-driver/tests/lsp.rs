//! `paco lsp` as an editor uses it: a process that answers JSON-RPC.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub(crate) struct Client {
    server: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    last_id: u64,
    /// The `publishDiagnostics` that came while waiting for an answer.
    published: Vec<Value>,
}

impl Client {
    pub(crate) fn start(dir: &Path) -> Self {
        Self::start_with(dir, &json!({}))
    }

    fn start_with(dir: &Path, capabilities: &Value) -> Self {
        let mut server = Command::new(env!("CARGO_BIN_EXE_paco"))
            .arg("lsp")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("paco should start");
        let input = server.stdin.take();
        let output = BufReader::new(server.stdout.take().expect("the server should answer"));
        let mut client = Self { server, input, output, last_id: 0, published: Vec::new() };
        client.ask("initialize", json!({"capabilities": capabilities}));
        client.notify("initialized", json!({}));
        client
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let input = self.input.as_mut().expect("the server should answer");
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("the server should answer");
        input.flush().expect("the server should answer");
    }

    fn receive(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).expect("the server should answer") > 0,
                "the server closed its output"
            );
            if line == "\r\n" {
                break;
            }
            length = line
                .strip_prefix("Content-Length: ")
                .expect("the server should answer")
                .trim()
                .parse()
                .expect("the server should answer");
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).expect("the server should answer");
        serde_json::from_slice(&body).expect("the server should answer")
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The whole response, a result or an error.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message;
            }
            self.published.push(message);
        }
    }

    pub(crate) fn ask(&mut self, method: &str, params: Value) -> Value {
        let response = self.request(method, params);
        assert!(response.get("error").is_none(), "{method}: {response}");
        response["result"].clone()
    }

    pub(crate) fn open(&mut self, file: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri(file), "languageId": "paco", "version": 1, "text": text}}),
        );
    }

    fn change(&mut self, file: &Path, text: &str) {
        self.notify(
            "textDocument/didChange",
            json!({"textDocument": {"uri": uri(file), "version": 2}, "contentChanges": [{"text": text}]}),
        );
    }

    /// The next diagnostics of `file`, waiting for them.
    fn diagnostics(&mut self, file: &Path) -> Vec<Value> {
        let uri = uri(file);
        loop {
            let message = if self.published.is_empty() { self.receive() } else { self.published.remove(0) };
            if message["method"] == "textDocument/publishDiagnostics" && message["params"]["uri"] == uri {
                return message["params"]["diagnostics"].as_array().expect("the server should answer").clone();
            }
        }
    }

    pub(crate) fn at(&mut self, method: &str, file: &Path, position: (u32, u32)) -> Value {
        self.ask(method, place(file, position))
    }

    pub(crate) fn finish(mut self) {
        assert_eq!(self.ask("shutdown", Value::Null), Value::Null);
        self.notify("exit", Value::Null);
        assert!(self.server.wait().expect("the server should answer").success());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Closing its input ends the server, also when the test failed.
        self.input = None;
        let _ = self.server.wait();
    }
}

/// The address the server gives a file: on Windows, a temporary directory also
/// has a short name, and a `:` is written `%3A`.
fn uri(file: &Path) -> String {
    let path = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path).replace(':', "%3A");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

fn place(file: &Path, (line, character): (u32, u32)) -> Value {
    json!({"textDocument": {"uri": uri(file)}, "position": {"line": line, "character": character}})
}

fn range(line: u32, from: u32, to: u32) -> Value {
    json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}})
}

/// A copy of `tests/query/geo`, to change.
pub(crate) struct Geo {
    pub(crate) root: tempfile::TempDir,
}

impl Geo {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().expect("the project should be writable");
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/query/geo");
        fs::create_dir(root.path().join("shape")).expect("the project should be writable");
        for file in ["paco.mod", "main.paco", "shape/shape.paco"] {
            fs::copy(from.join(file), root.path().join(file)).expect("the project should be writable");
        }
        Self { root }
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    pub(crate) fn write(&self, name: &str, text: &str) -> PathBuf {
        fs::write(self.file(name), text).expect("the project should be writable");
        self.file(name)
    }

    pub(crate) fn read(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).expect("the project should be writable")
    }
}

#[test]
fn a_name_leads_to_its_definition_its_uses_and_its_documentation() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());

    // `area` in `shape::area(2, 3)`.
    let definition = client.at("textDocument/definition", &main, (5, 20));
    assert_eq!(definition, json!([{"uri": uri(&shape), "range": range(3, 7, 11)}]));

    let hover = client.at("textDocument/hover", &main, (5, 20));
    assert_eq!(hover["range"], range(5, 19, 23));
    let shown = hover["contents"]["value"].as_str().unwrap();
    assert_eq!(shown, "```paco\npub fn area(w: i64, h: i64) -> i64\n```\n\n---\n\nArea of a rectangle.");

    let local = client.at("textDocument/hover", &main, (5, 8));
    assert_eq!(local["contents"]["value"], "```paco\nlet a: i64\n```");

    // Asked from the definition, in a file the client never opened.
    let mut params = place(&shape, (3, 9));
    params["context"] = json!({"includeDeclaration": false});
    let references = client.ask("textDocument/references", params.clone());
    assert_eq!(references, json!([{"uri": uri(&main), "range": range(5, 19, 23)}]));
    params["context"] = json!({"includeDeclaration": true});
    assert_eq!(client.ask("textDocument/references", params).as_array().unwrap().len(), 2);
    client.finish();
}

#[test]
fn an_error_in_unsaved_text_appears_and_goes_away() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let saved = geo.read("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, &saved);
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());

    client.change(&main, &saved.replace("print(a)", "print(b)"));
    let shown = client.diagnostics(&main);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0]["range"], range(6, 10, 11));
    assert_eq!(shown[0]["severity"], 1);
    assert_eq!(shown[0]["code"], "PACO-E0201");

    client.change(&main, &saved);
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    assert_eq!(geo.read("main.paco"), saved);
    client.finish();
}

#[test]
fn an_open_document_wins_over_its_file_for_the_modules_that_import_it() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());
    client.open(&main, &geo.read("main.paco"));
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    client.open(&shape, "module shape;\n\npub fn area(w: i64) -> i64 { w }\n");
    assert_eq!(client.diagnostics(&main).len(), 1);

    // Closing it without saving goes back to the text on disk.
    client.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(&shape)}}));
    assert_eq!(client.diagnostics(&main), Vec::<Value>::new());
    client.finish();
}

#[test]
fn the_rest_of_a_program_with_a_syntax_error_still_answers() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let text = "module geo;\n\nuse geo/shape;\n\nfn main() {\n    let a = shape::area(2, 3);\n    let b = a.;\n    print(a);\n}\n";
    let mut client = Client::start(geo.root.path());
    client.open(&main, text);
    assert!(!client.diagnostics(&main).is_empty());
    let hover = client.at("textDocument/hover", &main, (5, 8));
    assert_eq!(hover["contents"]["value"], "```paco\nlet a: i64\n```");
    let definition = client.at("textDocument/definition", &main, (5, 20));
    assert_eq!(definition[0]["uri"], uri(&geo.file("shape/shape.paco")));
    // It can't be formatted, which isn't an error.
    let formatted = client.ask("textDocument/formatting", json!({"textDocument": {"uri": uri(&main)}}));
    assert_eq!(formatted, Value::Null);
    client.finish();
}

#[test]
fn a_column_after_an_emoji_counts_the_units_the_client_asked_for() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let text = "module geo;\n\nfn main() {\n    let n = 1; print(\"😀\"); print(n);\n}\n";
    for (encoding, column) in [("utf-16", 34), ("utf-8", 36)] {
        let capabilities = json!({"general": {"positionEncodings": [encoding]}});
        let mut client = Client::start_with(geo.root.path(), &capabilities);
        client.open(&main, text);
        let definition = client.at("textDocument/definition", &main, (3, column));
        assert_eq!(definition, json!([{"uri": uri(&main), "range": range(3, 8, 9)}]), "{encoding}");
        let hover = client.at("textDocument/hover", &main, (3, column));
        assert_eq!(hover["range"], range(3, column, column + 1), "{encoding}");
        client.finish();
    }
}

#[test]
fn a_type_of_another_module_is_not_mistaken_for_the_module() {
    let geo = Geo::new();
    let shape = geo.write(
        "shape/shape.paco",
        "module shape;\n\npub struct Rect { pub w: i64 }\n\npub fn area(w: i64, h: i64) -> Rect { Rect { w: w * h } }\n",
    );
    let main = geo.write(
        "main.paco",
        "module geo;\n\nuse geo/shape;\n\nfn wide(r: shape::Rect) -> i64 { r.w }\n\nfn main() { print(wide(shape::area(2, 3))); }\n",
    );
    let mut client = Client::start(geo.root.path());
    let module = client.at("textDocument/definition", &main, (4, 13));
    assert_eq!(module, json!([{"uri": uri(&shape), "range": range(0, 7, 12)}]));
    let rect = client.at("textDocument/definition", &main, (4, 20));
    assert_eq!(rect, json!([{"uri": uri(&shape), "range": range(2, 11, 15)}]));
    client.finish();
}

fn rename(client: &mut Client, file: &Path, position: (u32, u32), name: &str) -> Value {
    let mut params = place(file, position);
    params["newName"] = json!(name);
    client.request("textDocument/rename", params)
}

#[test]
fn a_rename_changes_every_use_and_no_file() {
    let geo = Geo::new();
    let (main, shape) = (geo.file("main.paco"), geo.file("shape/shape.paco"));
    let before = (geo.read("main.paco"), geo.read("shape/shape.paco"));
    let mut client = Client::start(geo.root.path());
    let renamed = rename(&mut client, &main, (5, 20), "surface");
    let edit = |range: Value| json!([{"range": range, "newText": "surface"}]);
    assert_eq!(
        renamed["result"],
        json!({"changes": {uri(&main): edit(range(5, 19, 23)), uri(&shape): edit(range(3, 7, 11))}})
    );
    assert_eq!((geo.read("main.paco"), geo.read("shape/shape.paco")), before);
    client.finish();
}

#[test]
fn a_rename_that_would_change_the_program_is_refused() {
    let geo = Geo::new();
    let main = geo.write(
        "main.paco",
        "module geo;\n\nfn twice(n: i64) -> i64 { n * 2 }\n\nfn main() {\n    let a = 1;\n    let b = twice(a);\n    print(b);\n}\n",
    );
    let mut client = Client::start(geo.root.path());
    for (position, name, why) in [
        ((6, 8), "a", "already names"),
        ((5, 8), "twice", "already names"),
        ((2, 3), "main", "already names"),
        ((2, 3), "print", "already names"),
        ((5, 8), "let", "not a valid name"),
        ((7, 4), "show", "of this project"),
    ] {
        let response = rename(&mut client, &main, position, name);
        assert!(response.get("result").is_none(), "{name}: {response}");
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains(why), "{name}: {message}");
    }
    client.finish();
}

#[test]
fn a_rename_keeps_the_other_half_of_a_shorthand_field() {
    let geo = Geo::new();
    let source = "module geo;\n\nstruct Point { x: i64 }\n\nfn main() {\n    let x = 1;\n    let p = Point { x };\n    print(p.x);\n}\n";
    let main = geo.write("main.paco", source);
    let mut client = Client::start(geo.root.path());
    let edits = |response: &Value| -> Vec<(u64, String)> {
        let edits = response["result"]["changes"][uri(&main)].as_array().unwrap_or_else(|| panic!("{response}"));
        let edit = |edit: &Value| {
            (edit["range"]["start"]["line"].as_u64().unwrap(), edit["newText"].as_str().unwrap().to_string())
        };
        edits.iter().map(edit).collect()
    };
    let field = rename(&mut client, &main, (2, 15), "left");
    assert_eq!(edits(&field), [(2, "left".into()), (6, "left: x".into()), (7, "left".into())]);
    let variable = rename(&mut client, &main, (5, 8), "start");
    assert_eq!(edits(&variable), [(5, "start".into()), (6, "x: start".into())]);
    client.finish();
}

#[test]
fn a_document_is_formatted_and_outlined_from_its_open_text() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, "module geo;\n\nstruct  P{x:i64}\n\nmethods P { fn get(&self)->i64{self.x} }\n\nfn main(){print(P{x:1}.get());}\n");
    let document = json!({"textDocument": {"uri": uri(&main)}});
    let edits = client.ask("textDocument/formatting", document.clone());
    assert_eq!(edits[0]["range"]["start"], json!({"line": 0, "character": 0}));
    let formatted = edits[0]["newText"].as_str().unwrap().to_string();
    assert!(formatted.contains("struct P {"), "{formatted}");
    client.change(&main, &formatted);
    assert_eq!(client.ask("textDocument/formatting", document.clone()), json!([]));

    let symbols = client.ask("textDocument/documentSymbol", document);
    let names: Vec<_> = symbols.as_array().unwrap().iter().map(|symbol| symbol["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["P", "get", "main"]);
    assert_eq!(symbols[0]["children"][0]["name"], "x");
    client.finish();
}

#[test]
fn a_diagnostic_with_a_fix_offers_it() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(
        &main,
        "module geo;\n\nfn half(n: i64) -> Result<i64, string> { Ok(n / 2) }\n\nfn main() {\n    half(4);\n}\n",
    );
    let actions = client.ask(
        "textDocument/codeAction",
        json!({"textDocument": {"uri": uri(&main)}, "range": range(5, 6, 6), "context": {"diagnostics": []}}),
    );
    let edit = &actions[0]["edit"]["changes"][uri(&main)][0];
    assert_eq!(edit, &json!({"range": range(5, 4, 4), "newText": "let _ = "}), "{actions}");
    client.finish();
}

#[test]
fn only_a_mechanical_fix_is_preferred() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, "");
    let mut actions = |statements: &str, line, from, to| {
        client.change(&main, &format!("module geo;\n\nfn main() {{\n{statements}\n}}\n"));
        let asked = json!({
            "textDocument": {"uri": uri(&main)}, "range": range(line, from, to), "context": {"diagnostics": []},
        });
        client.ask("textDocument/codeAction", asked)
    };
    let import = actions("    let _ = io::write(\"a\");", 3, 12, 14);
    assert_eq!((&import[0]["title"], &import[0]["isPreferred"]), (&json!("import `stdlib::io`"), &json!(true)));
    let text = import[0]["edit"]["changes"][uri(&main)][0]["newText"].as_str().unwrap();
    assert!(text.contains("use stdlib::io;"), "{import}");
    let mutable = actions("    let n = 0;\n    n = 1;", 4, 4, 5);
    assert_eq!((&mutable[0]["title"], &mutable[0]["isPreferred"]), (&json!("declare `n` as `mut`"), &json!(false)));
    client.finish();
}

#[test]
fn a_manifest_that_is_wrong_fails_no_request() {
    let geo = Geo::new();
    std::fs::write(geo.file("paco.mod"), "module geo\n").unwrap();
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    client.open(&main, "module geo;\n\nfn main() {}\n");
    let asked = json!({"textDocument": {"uri": uri(&main)}, "position": {"line": 2, "character": 4}});
    for method in ["textDocument/documentHighlight", "textDocument/hover", "textDocument/definition"] {
        assert_eq!(client.ask(method, asked.clone()), Value::Null, "{method}");
    }
    client.finish();
}

#[test]
fn a_request_that_makes_no_sense_is_an_error_and_the_server_goes_on() {
    let geo = Geo::new();
    let mut client = Client::start(geo.root.path());
    let unknown = client.request("paco/unknown", Value::Null);
    assert_eq!(unknown["error"]["code"], -32601);
    let missing = client.request("textDocument/hover", place(&geo.file("missing.paco"), (0, 0)));
    assert_eq!(missing["error"]["code"], -32602);
    assert_ne!(client.at("textDocument/hover", &geo.file("main.paco"), (5, 20)), Value::Null);
    client.finish();
}

/// What is offered at the `|` of `source`, in the open document `file`.
fn offered(client: &mut Client, file: &Path, source: &str) -> Vec<Value> {
    let at = source.find('|').expect("the source has a cursor");
    let text = format!("{}{}", &source[..at], &source[at + 1..]);
    client.change(file, &text);
    let line = source[..at].matches('\n').count();
    let column = at - source[..at].rfind('\n').map_or(0, |end| end + 1);
    let position = json!({"line": line, "character": column});
    let params = json!({"textDocument": {"uri": uri(file)}, "position": position});
    client.ask("textDocument/completion", params).as_array().expect("a list of items").clone()
}

fn labels(items: &[Value]) -> Vec<&str> {
    items.iter().map(|item| item["label"].as_str().expect("a label")).collect()
}

/// The labels offered at the `|` of the body of a function, after `items`.
fn labels_in(items: &str, body: &str) -> Vec<String> {
    let geo = Geo::new();
    let mut client = Client::start(geo.root.path());
    let source = format!("module geo;\n\nuse geo/shape;\n\n{items}\n\nfn main() {{\n{body}\n}}\n");
    let found = offered(&mut client, &geo.file("main.paco"), &source);
    client.finish();
    labels(&found).into_iter().map(str::to_string).collect()
}

const POINT: &str = "struct Point {\n    x: i64,\n    y: i64,\n\n    fn sum(&self) -> i64 { self.x + self.y }\n    fn origin() -> Point { Point { x: 0, y: 0 } }\n}";
const SHAPE: &str = "enum Shape { Dot, Circle(f64), Pair(i64, i64), Box { w: f64, h: f64 } }";

#[test]
fn completion_after_a_dot_offers_the_fields_and_methods_of_the_value() {
    for body in [
        "    let p = Point::origin();\n    p.|\n    print(1);",
        "    let p = Point::origin();\n    print(p.|",
        "    let p = Point::origin();\n    if p.|\n    print(1);",
        "    let p = Point::origin();\n    let n = 1 + p.s|um();",
        "    let p = Point::origin();\n    print(\n        p.|\n    );",
    ] {
        assert_eq!(labels_in(POINT, body), ["sum", "x", "y"], "{body}");
    }
    let of_vec = labels_in("", "    let mut v = Vec::new();\n    v.push(1);\n    v.|");
    assert!(["push", "len", "sort"].iter().all(|name| of_vec.iter().any(|found| found == name)), "{of_vec:?}");
}

#[test]
fn completion_offers_the_methods_of_the_traits_a_value_satisfies() {
    let area = "trait Area {\n    fn area(&self) -> f64;\n    fn twice(&self) -> f64 { self.area() * 2.0 }\n}\nstruct Square {\n    side: f64,\n    fn area(&self) -> f64 { self.side }\n}\nfn show<T: Area>(t: &T) {}";
    assert_eq!(labels_in(area, "    let s = Square { side: 1.0 };\n    s.|"), ["area", "side", "twice"]);
    let generic = area.replace("{}", "{ t.| }");
    assert_eq!(labels_in(&generic, ""), ["area", "twice"]);
}

#[test]
fn completion_after_two_colons_offers_what_the_module_or_the_type_has() {
    let geo = Geo::new();
    geo.write(
        "shape/shape.paco",
        "module shape;\n\n/// Area of a rectangle.\npub fn area(w: i64, h: i64) -> i64 { hidden(w) * h }\n\nfn hidden(n: i64) -> i64 { n }\n",
    );
    let mut client = Client::start(geo.root.path());
    let source = "module geo;\n\nuse geo/shape;\n\nfn main() {\n    let a = shape::|\n    print(a);\n}\n";
    let items = offered(&mut client, &geo.file("main.paco"), source);
    assert_eq!(labels(&items), ["area"]);
    assert_eq!(items[0]["detail"], "pub fn area(w: i64, h: i64) -> i64");
    assert_eq!(items[0]["kind"], 3);

    // The documentation comes when the client asks for the item.
    assert_eq!(items[0].get("documentation"), None);
    let resolved = client.ask("completionItem/resolve", items[0].clone());
    assert_eq!(resolved["documentation"]["value"], "Area of a rectangle.");
    client.finish();

    assert_eq!(labels_in(SHAPE, "    let s = Shape::|"), ["Box", "Circle", "Dot", "Pair"]);
    assert_eq!(labels_in(POINT, "    let p = Point::|\n    print(1);"), ["origin"]);
}

#[test]
fn completion_in_an_expression_offers_what_is_in_scope() {
    let body = "    let before = 1;\n    { let inside = 2; }\n    let n = be|\n    let after = 3;";
    let found = labels_in(POINT, body);
    let has = |name: &str| found.iter().any(|found| found == name);
    for name in ["before", "main", "Point", "shape", "Vec", "print", "Some", "match"] {
        assert!(has(name), "{name} should be offered: {found:?}");
    }
    for name in ["inside", "after", "n", "let"] {
        assert!(!has(name), "{name} should not be offered");
    }
}

#[test]
fn completion_in_a_pattern_offers_the_variants_no_arm_covers() {
    let items = format!(
        "{SHAPE}\nfn show(s: &Shape) {{\n    match s {{\n        Shape::Circle(r) => print(r),\n        Shape::Pair(1, _) => print(1),\n        |\n    }}\n}}"
    );
    assert_eq!(labels_in(&items, ""), ["Shape::Dot", "Shape::Pair", "Shape::Box"]);
    assert_eq!(labels_in("", "    let found = Some(1);\n    match found { None => print(0), | }"), ["Some"]);
}

#[test]
fn completion_in_a_struct_literal_offers_the_missing_fields() {
    assert_eq!(labels_in(POINT, "    let p = Point { | };"), ["x", "y"]);
    assert_eq!(labels_in(POINT, "    let p = Point { y: 1, |"), ["x"]);
}

#[test]
fn completion_adds_the_use_of_a_module_that_is_not_imported() {
    let geo = Geo::new();
    let mut client = Client::start(geo.root.path());
    let main = geo.file("main.paco");
    let items = offered(&mut client, &main, "module geo;\n\nuse stdlib::io;\n\nfn main() {\n    let a = sh|\n}\n");
    let find = |name: &str| items.iter().find(|item| item["label"] == name).expect("it is offered");
    let place = range(2, 15, 15);
    assert_eq!(find("shape")["additionalTextEdits"], json!([{"range": place, "newText": "\nuse geo/shape;"}]));
    assert_eq!(find("string")["additionalTextEdits"], json!([{"range": place, "newText": "\nuse stdlib::string;"}]));
    assert_eq!(find("io").get("additionalTextEdits"), None);
    client.finish();
}

#[test]
fn completion_never_offers_a_private_name_of_another_module() {
    let geo = Geo::new();
    geo.write(
        "shape/shape.paco",
        "module shape;\n\npub struct Rect {\n    pub w: i64,\n    h: i64,\n\n    pub fn new() -> Rect { Rect { w: 1, h: 1 } }\n    pub fn area(&self) -> i64 { self.w * self.h }\n    fn grow(&self) -> i64 { self.w }\n    fn secret() -> i64 { 1 }\n}\n",
    );
    let main = geo.file("main.paco");
    let mut client = Client::start(geo.root.path());
    let mut at = |body: &str| {
        let source = format!("module geo;\n\nuse geo/shape;\n\nfn main() {{\n    {body}\n}}\n");
        labels(&offered(&mut client, &main, &source)).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(at("let r = shape::Rect::new();\n    r.|"), ["area", "w"]);
    assert_eq!(at("let r = shape::Rect::|"), ["new"]);
    assert_eq!(at("let r = shape::Rect { | };"), ["w"]);
    client.finish();
}

#[test]
fn completion_survives_an_error_somewhere_else() {
    let broken = format!("{POINT}\nfn broken(n: Missing) -> i64 {{ let x = ; n + }}\nfn wrong() -> i64 {{ \"text\" }}");
    assert_eq!(labels_in(&broken, "    let p = Point::origin();\n    p.|\n    let q = (1;"), ["sum", "x", "y"]);
}

#[test]
fn completion_offers_nothing_in_a_comment_a_string_or_a_new_name() {
    for body in ["    // a.|", "    print(\"a.|\");", "    let na|"] {
        assert_eq!(labels_in(POINT, body), [""; 0], "{body}");
    }
}

/// The target is 100 ms with a release build, and the limit is three times that.
/// A build without optimizations, on a machine that runs other tests at the
/// same time, is compared with the analysis of the whole file instead: a
/// completion leaves out the bodies of the other functions.
#[test]
fn completion_in_a_program_of_4000_functions_is_fast() {
    let geo = Geo::new();
    let main = geo.file("main.paco");
    let mut source = format!("module geo;\n\n{POINT}\n");
    for n in 0..4000 {
        source.push_str(&format!(
            "fn f{n}(n: i64) -> i64 {{\n    let twice = n * 2;\n    if twice > {n} {{ twice }} else {{ n }}\n}}\n"
        ));
    }
    source.push_str("fn main() {\n    let p = Point::origin();\n    p.|\n}\n");
    let mut client = Client::start(geo.root.path());
    let (mut completion, mut whole) = (Duration::MAX, Duration::MAX);
    // The shortest of each is the one that other tests disturbed the least, so
    // a machine under load gets more rounds.
    let mut is_fast = false;
    for round in 1..=20 {
        // The analysis of a file that opens starts at once. The one after an edit
        // may start before this thread knows that the completion is done.
        let start = Instant::now();
        client.open(&main, &source.replace('|', ""));
        client.diagnostics(&main);
        whole = whole.min(start.elapsed());
        let start = Instant::now();
        assert_eq!(labels(&offered(&mut client, &main, &source)), ["sum", "x", "y"]);
        completion = completion.min(start.elapsed());
        client.diagnostics(&main);
        is_fast =
            if cfg!(debug_assertions) { completion * 3 < whole * 2 } else { completion < Duration::from_millis(300) };
        if round >= 3 && is_fast {
            break;
        }
    }
    println!("completion in 4,000 functions: {completion:?}, and the whole analysis: {whole:?}");
    assert!(is_fast, "{completion:?} against {whole:?}");
    client.finish();
}
