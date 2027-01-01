//! Paco driver command-line interface.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Read,
    path::{Component, PathBuf},
};

mod analysis;
mod bodies;
pub mod cache;
mod deep_stack;
mod fixes;
pub mod git;
mod guide;
mod json;
mod lowering;
mod lsp;
pub mod manifest;
mod module_names;
mod part;
pub mod pkg_cache;
mod plan;
mod query;
mod resolve;
pub mod safetensors;
#[cfg(test)]
mod scratch;
mod type_names;
mod unstable;
mod update;

pub use deep_stack::with_deep_stack;
pub use json::{RUN_HAS_NO_JSON, run_json, usage_error};
pub use query::QueryCommands;

use clap::{Parser, Subcommand};
use paco_diag::{Applicability, Diagnostic, Edit, Reporter, Severity};
use paco_span::{SourceMap, Span};
use paco_syntax::{
    ast::{AttributeArg, Expr, FnDecl, GenericParam, GenericParamKind, Item, Literal, Module, Ty, UsePathKind},
    lex::{Token, TokenKind, lex, lex_with_comments},
    parse::{expr_span, parse_module_recovering, parse_unplaced, parse_written_module},
    place::{number_generated, place_module},
};
use serde_json::json;

#[derive(Debug, Parser)]
// The launcher `paco` execs `paco-compile`; without `bin_name` clap names argv[0] in usage lines.
#[command(name = "paco", bin_name = "paco", version)]
#[command(about = "Paco compiler driver")]
pub struct Cli {
    /// Prints JSON Lines for tools instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Creates `<name>/` holding a `paco.mod` for module `<name>` and a
    /// `main.paco` that `paco run` builds and runs.
    New { name: String },
    Build {
        path: Option<PathBuf>,
        #[arg(long)]
        release: bool,
        /// Keeps the symbol table in a release binary, for profilers and debuggers.
        #[arg(long, requires = "release")]
        symbols: bool,
        #[arg(long)]
        target: Option<String>,
        /// Overrides the backend `--release` implies.
        #[arg(long, value_enum)]
        backend: Option<BackendChoice>,
        /// `static` (musl) by default; `dynamic` (glibc) when the program has `extern` blocks.
        #[arg(long, value_enum)]
        link: Option<LinkChoice>,
        /// The target system's root for dynamic cross builds; defaults to `PACO_SYSROOT`.
        #[arg(long)]
        sysroot: Option<PathBuf>,
        /// A library search directory for `#[link]` resolution; repeatable.
        #[arg(short = 'L', long = "search-dir")]
        search_dir: Vec<PathBuf>,
        /// Objects to link into the program, in addition to the compiler's
        /// own: the conformance harness supplies the compiled C files here.
        #[arg(skip)]
        extra_objects: Vec<PathBuf>,
        /// Fails, and makes nothing, when the program has a warning.
        #[arg(long)]
        deny_warnings: bool,
        /// Does the work again even when the build cache has the result.
        #[arg(long)]
        no_cache: bool,
        /// Where to write the executable. In a project its name is the last
        /// part of the module path in `paco.mod`; elsewhere it is the file's.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    Check {
        file: PathBuf,
        /// Fails, and makes nothing, when the program has a warning.
        #[arg(long)]
        deny_warnings: bool,
        /// Does the work again even when the build cache has the result.
        #[arg(long)]
        no_cache: bool,
    },
    /// Builds the program like `paco build` (through the build cache) and
    /// runs it with the arguments after `--`.
    Run {
        file: Option<PathBuf>,
        /// Fails, and makes nothing, when the program has a warning.
        #[arg(long)]
        deny_warnings: bool,
        #[arg(last = true)]
        args: Vec<String>,
    },
    Test {
        /// The project directory (or a file within it) to discover
        /// `_test.paco` files under; defaults to the current directory.
        path: Option<PathBuf>,
        /// Only run test functions whose name contains this substring.
        filter: Option<String>,
        /// Overrides `paco build`'s default backend (Cranelift) for the
        /// synthesized test binaries.
        #[arg(long, value_enum)]
        backend: Option<BackendChoice>,
        /// Runs the `#[bench]` functions instead of the `#[test]` ones.
        #[arg(long)]
        bench: bool,
        /// Fails, and makes nothing, when the program has a warning.
        #[arg(long)]
        deny_warnings: bool,
    },
    Fmt {
        file: PathBuf,
        #[arg(long)]
        write: bool,
    },
    /// Removes what `paco build` wrote for `path`; `--cache` empties the
    /// build cache instead.
    Clean {
        path: Option<PathBuf>,
        #[arg(long)]
        cache: bool,
    },
    /// Prints what a diagnostic code means, its cause and its fix.
    Explain { code: String },
    /// Prints the guide to writing Paco: an overview, or one of its topics.
    Guide {
        /// A topic the overview lists, such as `ownership`.
        topic: Option<String>,
    },
    /// Answers an editor over stdin and stdout, with the Language Server
    /// Protocol. An editor's extension starts it.
    Lsp {
        /// What some editors add to every server they start; it changes nothing.
        #[arg(long, hide = true)]
        stdio: bool,
    },
    /// Answers one question about a program, always in the JSON of `--json`.
    Query {
        #[command(subcommand)]
        command: QueryCommands,
    },
    /// Prints the edits that rename a definition in the whole project, in the
    /// JSON of `--json`. It refuses when the program would mean something else.
    Rename {
        /// `<file>:<line>:<column>`, or a path such as `geo/shape::area`.
        symbol: String,
        new_name: String,
        /// Makes the edits.
        #[arg(long)]
        write: bool,
    },
    /// Prints the type of every `let` that has dimensions, and where each
    /// dimension name was bound.
    Shapes { file: PathBuf },
    /// Reads `paco.mod` and fetches (or reuses an already-cached copy of)
    /// every dependency it declares, writing `paco.lock`.
    Get {
        /// The `paco.mod` file to read; defaults to `paco.mod` in the
        /// current directory.
        path: Option<PathBuf>,
    },
    /// `paco.mod`-related subcommands.
    Mod {
        #[command(subcommand)]
        command: ModCommands,
    },
    /// Installs the latest release of Paco over one that Paco's install
    /// script installed.
    Update {
        /// Only says whether there is a newer version.
        #[arg(long)]
        check: bool,
    },
    /// Makes the fixes that `paco check` calls mechanical, until none is left.
    Fix {
        /// The file or directory to fix.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Print the same lines and change no file.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ModCommands {
    /// Writes `paco.mod` for `module_path` in the current directory.
    Init { module_path: String },
    /// Reports every `paco.mod` dependency no source file `use`s, and every
    /// domain-shaped `use` path with no matching `paco.mod` entry.
    Tidy {
        /// The `paco.mod` file to read; defaults to `paco.mod` in the
        /// current directory.
        path: Option<PathBuf>,
    },
    /// Rewrites `use stdlib::numerics`, `stdlib::math` and `stdlib::blas`, which
    /// are libraries now, and the calls their move affects, and adds each
    /// library to `paco.mod`.
    Migrate {
        /// The `paco.mod` file to read; defaults to `paco.mod` in the
        /// current directory.
        path: Option<PathBuf>,
    },
}

/// The diagnostics as text, or nothing after reporting them with `--json`.
fn emit(reporter: &Reporter, sources: &SourceMap) -> String {
    let settled = fixes::settled(reporter, sources);
    let reporter = settled.as_ref().unwrap_or(reporter);
    if json::active() {
        json::diagnostics(reporter, sources);
        return String::new();
    }
    reporter.emit_to_string(sources)
}

thread_local! {
    static EXPECTS_PANICS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a panic on this thread now is one the compiler recovers from.
pub fn expects_panics() -> bool {
    EXPECTS_PANICS.get()
}

/// Runs `work` on a program with errors, where a pass may meet what it never
/// does in a correct one. It must not let a panic through.
fn expecting_panics<T>(work: impl FnOnce() -> T) -> T {
    let before = EXPECTS_PANICS.replace(true);
    let done = work();
    EXPECTS_PANICS.set(before);
    done
}

impl Commands {
    /// Whether it prints what `--json` does also without the flag.
    pub fn is_for_tools(&self) -> bool {
        matches!(self, Commands::Query { .. } | Commands::Rename { .. })
    }

    pub fn denies_warnings(&self) -> bool {
        match self {
            Commands::Build { deny_warnings, .. }
            | Commands::Check { deny_warnings, .. }
            | Commands::Run { deny_warnings, .. }
            | Commands::Test { deny_warnings, .. } => *deny_warnings,
            _ => false,
        }
    }
}

thread_local! {
    static DENY_WARNINGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a warning fails what this thread compiles from now on.
pub fn deny_warnings(deny: bool) {
    DENY_WARNINGS.set(deny);
}

thread_local! {
    static NO_CACHE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// What the check on this thread read, once its result depends on nothing else.
    static CHECKED_INPUTS: std::cell::RefCell<Vec<cache::Input>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The build cache, for a command that works without one.
fn build_cache() -> Option<cache::Cache> {
    if NO_CACHE.get() {
        return None;
    }
    cache::Cache::open_existing(cache::cache_dir(|name| std::env::var_os(name)), cache::Policy::default())
}

/// Whether to do the work again and compare it with what the cache has.
fn verifies_cache() -> bool {
    std::env::var_os("PACO_CACHE_VERIFY").is_some_and(|value| value == "1")
}

fn wrong_cache(file: &std::path::Path) -> String {
    format!(
        "the build cache has another result for `{}`\n\
         this is a bug in paco; `paco clean --cache` removes the wrong result",
        file.display()
    )
}

/// Everything a command said that ended with `result`.
fn report_of(result: &Result<DriverOutput, String>) -> cache::Report {
    let mut report = cache::Report { ok: result.is_ok(), ..Default::default() };
    match result {
        Ok(output) => (report.stdout, report.stderr) = (output.stdout.clone(), output.stderr.clone()),
        Err(error) => report.stderr.clone_from(error),
    }
    json::save(&mut report);
    report
}

/// What `work` says about `file`, from the cache when no file it read or wrote
/// changed. `work` gives the files too, and none when its result can't be kept.
fn reported(
    file: &std::path::Path,
    key: impl FnOnce() -> cache::Key,
    work: impl FnOnce() -> (Result<DriverOutput, String>, Vec<cache::Input>),
) -> Result<DriverOutput, String> {
    let Some(cache) = build_cache() else { return work().0 };
    let key = key();
    let kept = cache.report(file, &key);
    if let Some(report) = &kept
        && !verifies_cache()
    {
        json::restore(report);
        let output = DriverOutput { stdout: report.stdout.clone(), stderr: report.stderr.clone() };
        return if report.ok { Ok(output) } else { Err(output.stderr) };
    }
    let (result, inputs) = work();
    if inputs.is_empty() {
        return result;
    }
    let report = report_of(&result);
    if kept.is_some_and(|kept| kept != report) {
        return Err(wrong_cache(file));
    }
    if cache.store_report(file, &key, &inputs, &report).is_ok() {
        cache.prune_if_due();
    }
    result
}

/// The diagnostics as an error when there is a warning and `--deny-warnings`.
fn reject_warnings(reporter: &Reporter, sources: &SourceMap) -> Result<(), String> {
    if !DENY_WARNINGS.get() || !reporter.has_warnings() {
        return Ok(());
    }
    let prefix = if json::active() { "" } else { "error: " };
    Err(format!("{}{prefix}`--deny-warnings` makes the warnings errors", emit(reporter, sources)))
}

fn require_main(module: &Module, reporter: &mut Reporter, sources: &SourceMap) -> Result<(), String> {
    if lowering::entry_function(module).is_some() {
        return Ok(());
    }
    reporter.push(Diagnostic::error("PACO-E0001", module.span, "main function was not found"));
    Err(emit(reporter, sources))
}

/// Makes each `todo()` an error, for a release build.
fn refuse_todos(reporter: &mut Reporter, sources: &SourceMap) -> Result<(), String> {
    let mut found = false;
    for diagnostic in reporter.diagnostics_mut().iter_mut().filter(|it| it.code() == "PACO-L0004") {
        diagnostic.refuse("PACO-E1011", "`todo()` cannot be compiled in a release build");
        found = true;
    }
    if found { Err(emit(reporter, sources)) } else { Ok(()) }
}

/// `emit` after the hints that need to see past the failing file (`apply_stdlib_method_hint`).
fn emit_with_hints(reporter: &mut Reporter, sources: &SourceMap) -> String {
    apply_stdlib_method_hint(reporter);
    emit(reporter, sources)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum BackendChoice {
    Cranelift,
    Llvm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum LinkChoice {
    Static,
    Dynamic,
}

#[derive(Clone)]
pub struct BuildOptions {
    pub release: bool,
    /// Keeps the symbol table, which a release build drops.
    pub symbols: bool,
    pub target: Option<String>,
    pub backend: BackendChoice,
    pub link: Option<LinkChoice>,
    pub sysroot: Option<PathBuf>,
    /// Library search directories for `#[link]` resolution, from `-L`.
    pub search_dirs: Vec<PathBuf>,
    /// Objects to link after the program's own, such as compiled C files.
    pub extra_objects: Vec<PathBuf>,
}

/// The link mode and complete triple for a build: an explicit `--link`
/// wins, then a `-musl`/`-gnu` suffix, then whether the program has
/// `extern` blocks. `<arch>-unknown-linux` (or no `--target`, meaning the
/// host's architecture) is completed with the mode's C library.
pub fn resolve_target(
    requested: Option<&str>,
    link: Option<LinkChoice>,
    has_extern: bool,
) -> (paco_link::LinkMode, String) {
    let host = paco_link::host_triple();
    let mode = match (link, requested) {
        (Some(LinkChoice::Static), _) => paco_link::LinkMode::Static,
        (Some(LinkChoice::Dynamic), _) => paco_link::LinkMode::Dynamic,
        (None, Some(triple)) if triple.ends_with("-musl") => paco_link::LinkMode::Static,
        (None, Some(triple)) if triple.ends_with("-gnu") => paco_link::LinkMode::Dynamic,
        _ if has_extern => paco_link::LinkMode::Dynamic,
        _ => paco_link::LinkMode::Static,
    };
    let Some(requested) = requested.or_else(|| host.contains("-linux-").then_some(host)) else {
        return (mode, host.to_string());
    };
    let base = requested.strip_suffix("-gnu").or_else(|| requested.strip_suffix("-musl")).unwrap_or(requested);
    if !base.ends_with("-unknown-linux") {
        return (mode, requested.to_string());
    }
    let env = match mode {
        paco_link::LinkMode::Static => "musl",
        paco_link::LinkMode::Dynamic => "gnu",
    };
    (mode, format!("{base}-{env}"))
}

/// The foreign libraries and search directories `#[link]` attributes and
/// `-L` collect for `paco_link::LinkRequest`.
struct LinkRequest {
    libraries: Vec<paco_link::LinkLibrary>,
    search_dirs: Vec<PathBuf>,
}

/// One `paco_link::LinkLibrary` per `#[link(name = "...", kind = "...")]`
/// attribute on an `extern` block, in source order, across `modules` —
/// replacing the old heuristic of linking `-l<module-name>` for any module
/// with an `extern` block, which made a libc-only binding module pull in a
/// bogus library. An attribute's `kind`, if a recognized value, selects
/// which form of the library the linker must find; an unrecognized `kind`
/// (already rejected by `check_link_attributes`) is treated as absent.
fn collect_link_request(modules: &[&Module], search_dirs: Vec<PathBuf>) -> LinkRequest {
    let libraries = modules
        .iter()
        .flat_map(|module| &module.items)
        .filter_map(|item| match item {
            Item::Extern(block) => Some(block),
            _ => None,
        })
        .flat_map(|block| &block.attrs)
        .filter(|attr| attr.name == "link")
        .filter_map(|attr| {
            let mut name = None;
            let mut kind = None;
            for arg in &attr.args {
                let AttributeArg::AssignLiteral(key, Literal::String(value), _) = arg else { continue };
                match key.as_str() {
                    "name" => name = Some(value.clone()),
                    "kind" => {
                        kind = match value.as_str() {
                            "static" => Some(paco_link::LinkKind::Static),
                            "dylib" => Some(paco_link::LinkKind::Dylib),
                            _ => None,
                        }
                    }
                    _ => {}
                }
            }
            name.map(|name| paco_link::LinkLibrary { name, kind })
        })
        .collect();
    LinkRequest { libraries, search_dirs }
}

#[cfg(test)]
mod link_request_tests {
    use super::*;
    use paco_diag::Reporter;

    fn parse(source: &str) -> Module {
        let mut reporter = Reporter::new();
        let tokens = lex(source, paco_span::FileId::new(0), &mut reporter);
        parse_unplaced(&tokens, &mut reporter).expect("source should parse")
    }

    fn library(name: &str, kind: Option<paco_link::LinkKind>) -> paco_link::LinkLibrary {
        paco_link::LinkLibrary { name: name.to_string(), kind }
    }

    #[test]
    fn a_libc_only_extern_block_without_link_asks_for_no_libraries() {
        let module = parse(r#"extern "C" { fn getpid() -> i32; }"#);
        let request = collect_link_request(&[&module], Vec::new());
        assert_eq!(request.libraries, Vec::new());
    }

    #[test]
    fn a_link_attribute_names_its_library_regardless_of_module_name() {
        let module = parse(r#"#[link(name = "m")] extern "C" { fn cbrt(x: f64) -> f64; }"#);
        let request = collect_link_request(&[&module], Vec::new());
        assert_eq!(request.libraries, vec![library("m", None)]);
    }

    #[test]
    fn a_link_attribute_with_a_kind_carries_it_through() {
        let module = parse(r#"#[link(name = "SDL2", kind = "static")] extern "C" { fn f() -> i32; }"#);
        let request = collect_link_request(&[&module], Vec::new());
        assert_eq!(request.libraries, vec![library("SDL2", Some(paco_link::LinkKind::Static))]);
    }

    #[test]
    fn several_link_attributes_collect_every_library_in_source_order() {
        let module = parse(
            r#"#[link(name = "a")] extern "C" { fn f() -> i32; }
               #[link(name = "b", kind = "dylib")] extern "C" { fn g() -> i32; }"#,
        );
        let request = collect_link_request(&[&module], Vec::new());
        assert_eq!(request.libraries, vec![library("a", None), library("b", Some(paco_link::LinkKind::Dylib))]);
    }

    #[test]
    fn search_dirs_pass_through_untouched() {
        let module = parse(r#"extern "C" { fn getpid() -> i32; }"#);
        let dirs = vec![PathBuf::from("native")];
        let request = collect_link_request(&[&module], dirs.clone());
        assert_eq!(request.search_dirs, dirs);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriverOutput {
    pub stdout: String,
    pub stderr: String,
}

pub fn run(cli: Cli) -> Result<DriverOutput, String> {
    if !cli.json && !cli.command.is_for_tools() {
        return deep_stack::with_deep_stack(|| run_command(cli))?;
    }
    if matches!(cli.command, Commands::Run { .. }) {
        return Err(RUN_HAS_NO_JSON.to_string());
    }
    let (output, status) = run_json(cli);
    if status == 0 { Ok(output) } else { Err(output.stdout) }
}

fn run_command(cli: Cli) -> Result<DriverOutput, String> {
    deny_warnings(cli.command.denies_warnings());
    NO_CACHE
        .set(matches!(cli.command, Commands::Build { no_cache: true, .. } | Commands::Check { no_cache: true, .. }));
    match cli.command {
        Commands::Run { file, args, .. } => {
            let (output, status) = run_program(&file.unwrap_or_else(|| PathBuf::from("main.paco")), &args)?;
            match status {
                Some(0) => Ok(output),
                status => Err(format!(
                    "{}program exited with {}",
                    output.stderr,
                    status.map_or("a signal".to_string(), |code| format!("status {code}"))
                )),
            }
        }
        Commands::Build {
            path,
            release,
            symbols,
            target,
            backend,
            link,
            sysroot,
            search_dir,
            extra_objects,
            output,
            ..
        } => {
            // Without the LLVM backend a plain `--release` builds with Cranelift; an explicit `--backend llvm` fails.
            let cranelift_release = release && backend.is_none() && !cfg!(feature = "llvm");
            let backend = backend.unwrap_or(if release && !cranelift_release {
                BackendChoice::Llvm
            } else {
                BackendChoice::Cranelift
            });
            let sysroot = sysroot.or_else(|| std::env::var_os("PACO_SYSROOT").map(PathBuf::from));
            let mut built = build_file(
                path.unwrap_or_else(|| PathBuf::from("main.paco")),
                output,
                BuildOptions {
                    release,
                    symbols,
                    target,
                    backend,
                    link,
                    sysroot,
                    search_dirs: search_dir,
                    extra_objects,
                },
            )?;
            if cranelift_release {
                built.stderr.insert_str(0, CRANELIFT_RELEASE_NOTE);
            }
            Ok(built)
        }
        Commands::Check { file, .. } => check_file(file),
        Commands::Explain { code } => {
            explain_in(REGISTRY, &code).map(|stdout| DriverOutput { stdout, stderr: String::new() })
        }
        Commands::Guide { topic } => {
            guide::guide(topic.as_deref()).map(|stdout| DriverOutput { stdout, stderr: String::new() })
        }
        Commands::Query { command } => query::query(&command),
        Commands::Rename { symbol, new_name, write } => query::rename(&symbol, &new_name, write),
        Commands::Shapes { file } => shapes_file(file),
        Commands::Lsp { .. } if json::active() => {
            Err("`paco lsp` always speaks JSON-RPC and takes no --json".to_string())
        }
        Commands::Lsp { .. } => match lsp::serve(std::io::stdin(), std::io::stdout().lock()) {
            0 => Ok(DriverOutput { stdout: String::new(), stderr: String::new() }),
            _ => Err("the editor closed `paco lsp` without a `shutdown` request".to_string()),
        },
        Commands::Test { path, filter, backend, bench, .. } => {
            test_command(path, filter, backend.unwrap_or(BackendChoice::Cranelift), bench)
        }
        Commands::Fmt { file, write } => format_file(file, write),
        Commands::Clean { path, cache } => clean(path, cache),
        Commands::Get { path } => run_get(path),
        Commands::New { name } => run_new(&name),
        Commands::Mod { command: ModCommands::Init { module_path } } => run_mod_init(&module_path),
        Commands::Mod { command: ModCommands::Tidy { path } } => run_mod_tidy(path),
        Commands::Mod { command: ModCommands::Migrate { path } } => run_migrate(path),
        Commands::Fix { path, dry_run } => fixes::run(&path, dry_run),
        Commands::Update { check } => update::update(check),
    }
}

const REGISTRY: &str = include_str!("../../../docs/diagnostics/registry.toml");

/// `paco explain` against a registry's text: the code's message, what it
/// means, its cause, its fix and the rules it enforces.
pub fn explain_in(registry: &str, code: &str) -> Result<String, String> {
    let code = code.to_ascii_uppercase();
    let code = code.strip_prefix("PACO-").unwrap_or(&code);
    let table: toml::Table =
        registry.parse().map_err(|error| format!("the diagnostics registry is malformed: {error}"))?;
    let Some(entry) = table.get(code).and_then(toml::Value::as_table) else {
        return Err(format!("unknown diagnostic code `PACO-{code}`"));
    };
    let field = |name: &str| entry.get(name).and_then(toml::Value::as_str).unwrap_or("").trim().to_string();
    if json::active() {
        json::push(&json!({
            "type": "explain",
            "code": format!("PACO-{code}"),
            "message_template": field("message_template"),
            "severity": field("severity"),
            "explanation": field("explanation"),
            "cause": field("cause"),
            "fix": field("fix"),
            "spec_ref": field("spec_ref"),
            "status": field("status"),
        }));
    }
    if field("status") == "retired" {
        let successor = field("superseded_by");
        let successor = successor.strip_prefix("PACO-").unwrap_or(&successor);
        if successor.is_empty() {
            return Err(format!("PACO-{code} is retired: {}", field("explanation")));
        }
        return Err(format!("PACO-{code} is retired; its successor is PACO-{successor} (`paco explain {successor}`)"));
    }
    let mut out = format!(
        "PACO-{code}: {}\n\n{}\n\nCause: {}\nFix: {}\n",
        field("message_template"),
        field("explanation"),
        field("cause"),
        field("fix")
    );
    for (label, name) in [("Spec", "spec_ref"), ("RFC", "adr_ref")] {
        let value = field(name);
        if !value.is_empty() {
            out.push_str(&format!("{label}: {value}\n"));
        }
    }
    Ok(out)
}

/// `paco shapes`: the type of every `let` with dimensions in `file`, and
/// where each dimension name in it was bound.
fn shapes_file(file: PathBuf) -> Result<DriverOutput, String> {
    let CheckedProgram { sources, module, mut reporter, discovered, prelude, .. } =
        check_program(file, Through::Types)?;
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }
    let mut imports = visible_imports(&module, &discovered);
    imports.extend(prelude.as_ref().map(|prelude| (String::new(), prelude)));
    paco_types::record_shapes(true);
    let typed = paco_types::infer_module_with_imports(&module, &imports, &mut reporter);
    paco_types::record_shapes(false);
    let typed = typed.map_err(|_| emit(&reporter, &sources))?;
    let place = |span: Span| sources.location(span).map(|location| (location.file_name, location.start.line)).ok();
    let mut stdout = String::new();
    for row in typed.shapes() {
        let Some((file, line)) = place(row.span) else { continue };
        let mut names = Vec::new();
        collect_dimension_names(&row.ty, &mut names);
        let origins: Vec<(String, String, usize)> = names
            .iter()
            .filter_map(|name| {
                let (origin_file, origin_line) = place(typed.atom(name)?.origin)?;
                Some((paco_types::display_name(name), origin_file, origin_line))
            })
            .collect();
        let bound: Vec<_> =
            origins.iter().map(|(name, file, line)| json!({"name": name, "file": file, "line": line})).collect();
        let ty = paco_syntax::ast::written_name(&row.ty.name());
        json::push(&json!({
            "type": "shape", "file": file, "line": line, "name": row.name, "ty": ty, "names": bound,
        }));
        stdout.push_str(&format!("{file}:{line} {}: {ty}\n", row.name));
        for (name, origin_file, origin_line) in &origins {
            stdout.push_str(&format!("  {name} bound at {origin_file}:{origin_line}\n"));
        }
    }
    Ok(DriverOutput { stdout, stderr: String::new() })
}

fn collect_dimension_names(ty: &paco_types::Type, out: &mut Vec<String>) {
    use paco_types::{Dim, Type};
    match ty {
        Type::Generic(name) if paco_types::is_atom(name) && !out.contains(name) => out.push(name.clone()),
        Type::Dim(Dim::Const(expr)) => {
            for name in expr.names() {
                if paco_types::is_atom(name) && !out.iter().any(|known| known == name) {
                    out.push(name.to_string());
                }
            }
        }
        Type::Struct(_, items) | Type::Enum(_, items) | Type::Tuple(items) | Type::Array(items) | Type::Pack(items) => {
            items.iter().for_each(|item| collect_dimension_names(item, out))
        }
        Type::Borrow { ty, .. } | Type::Slice(ty) => collect_dimension_names(ty, out),
        _ => {}
    }
}

fn run_cache() -> cache::Cache {
    cache::Cache::open(cache::cache_dir(|name| std::env::var_os(name)), cache::Policy::default())
}

/// Builds and runs `file` with `args`, capturing what it prints: the
/// compile-time output, then the program's, and its exit status (`None`
/// when a signal ended it).
pub fn run_program(file: &std::path::Path, args: &[String]) -> Result<(DriverOutput, Option<i32>), String> {
    run_program_in(file, args, std::path::Path::new("."), &[])
}

/// [`run_program`] with `dir` as the program's working directory and
/// `stdin` piped to it.
pub fn run_program_in(
    file: &std::path::Path,
    args: &[String],
    dir: &std::path::Path,
    stdin: &[u8],
) -> Result<(DriverOutput, Option<i32>), String> {
    let cache = run_cache();
    let entry = build_cached(file, &cache, &compiler_identity())?;
    let output = output_with_stdin(std::process::Command::new(&entry.binary).args(args).current_dir(dir), stdin)
        .map_err(|error| format!("failed to run `{}`: {error}", entry.binary.display()))?;
    let stdout = entry.stdout + &String::from_utf8_lossy(&output.stdout);
    let stderr = entry.stderr + &String::from_utf8_lossy(&output.stderr);
    Ok((DriverOutput { stdout, stderr }, output.status.code()))
}

/// Runs `command` to completion with `stdin` written to its standard input
/// through a pipe, capturing its standard output and error.
pub fn output_with_stdin(command: &mut std::process::Command, stdin: &[u8]) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut pipe = child.stdin.take().expect("stdin was just piped");
    std::thread::scope(|scope| {
        // A program may exit without reading all of its input: the write
        // failing then is not an error.
        scope.spawn(move || {
            let _ = pipe.write_all(stdin);
        });
        child.wait_with_output()
    })
}

/// `paco run` from the command line: builds `file`, then becomes the
/// program (on Unix) so its output, signals and exit status are its own.
/// Returns the exit status when it could not do that.
pub fn exec_program(file: &std::path::Path, args: &[String]) -> i32 {
    let cache = run_cache();
    match build_unlisted(file, &cache, &compiler_identity()) {
        Ok((entry, unlisted)) => exec_entry(&cache, entry, unlisted, args),
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// `exec_program` when `file` is already built and nothing it was built
/// from changed; `None` without running anything otherwise.
pub fn exec_cached(file: &std::path::Path, args: &[String]) -> Option<i32> {
    let cache = run_cache();
    let entry = cache.lookup(file, &debug_key(&compiler_identity(), BackendChoice::Cranelift))?;
    Some(exec_entry(&cache, entry, None, args))
}

/// Runs the program of `entry`. When it is `unlisted`, its manifest is written
/// while it runs; if that fails, the next `paco run` builds it again.
fn exec_entry(cache: &cache::Cache, entry: cache::Entry, unlisted: Option<cache::Unlisted>, args: &[String]) -> i32 {
    use std::io::Write;
    print!("{}", entry.stdout);
    eprint!("{}", entry.stderr);
    let _ = std::io::stdout().flush();
    let mut command = std::process::Command::new(&entry.binary);
    command.args(args);
    #[cfg(not(unix))]
    let _ = cache;
    #[cfg(unix)]
    if !cache.is_temporary() {
        use std::os::unix::process::CommandExt;
        let _ = unlisted.map(|unlisted| unlisted.list_apart());
        let error = command.exec();
        eprintln!("failed to run `{}`: {error}", entry.binary.display());
        return 1;
    }
    let status = std::thread::scope(|scope| {
        if let Some(unlisted) = unlisted {
            scope.spawn(move || unlisted.list());
        }
        command.status()
    });
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("failed to run `{}`: {error}", entry.binary.display());
            1
        }
    }
}

/// One module's own `(TypedModule, TypeRegistry, DropPlan)` triple,
/// together with what `build_file`'s lowering passes need to know about
/// it: which AST it came from (for `qualified_module_functions` and, for
/// `generic-function-codegen`'s worklist, `TypeRegistry::find_method_decl`
/// — pointer-identity-matched against `typed`, so only the module that
/// actually owns a given `FnDecl` can successfully re-lower its body),
/// its own qualifier prefix, and whether every one of its own functions
/// should be lowered (the entry module) or only its `pub` ones (every
/// other module, imported/prelude).
struct ModuleContext<'a> {
    module: &'a Module,
    qualifier: String,
    /// The prefix for this module's linker symbols. Unlike `qualifier`, which
    /// stays empty for the entry module because its own names are written
    /// bare, this is the module's own name there: every Paco function gets a
    /// module-qualified symbol, so `fn read` cannot replace libc's `read`.
    symbol_prefix: String,
    typed: paco_types::TypedModule<'a>,
    registry: paco_mir::TypeRegistry<'a>,
    drops: paco_borrow::DropPlan<'a>,
    /// Whether the module is part of the standard library.
    is_std: bool,
}

/// Type- and borrow-checks the prelude. Its errors go to `reporter`, at
/// their place in `stdlib/core`, and stop the build: a prelude left out of
/// lowering would instead fail later, as an internal error naming whichever
/// prelude method the program needed first. Its warnings are the standard
/// library's, not the program's to act on, and stay unreported.
fn check_prelude_module<'a>(prelude_module: &'a Module, reporter: &mut Reporter) -> Result<CheckedModule<'a>, ()> {
    let mut prelude_reporter = Reporter::new();
    let checked = check_module(prelude_module, &[], &mut prelude_reporter);
    for diagnostic in prelude_reporter.diagnostics() {
        if diagnostic.severity() == Severity::Error {
            reporter.push(diagnostic.clone());
        }
    }
    checked.map_err(|_| ())
}

/// A function/method is "generic" (needs `generic-function-codegen`'s
/// per-instantiation worklist, not eager lowering) if any of its own
/// param types or its return type, per the module's own `TypedModule`,
/// still contains an unresolved `Type::Generic` anywhere — including
/// through `self`/`&self`'s own type, so every method of a generic
/// struct/enum counts, even one whose own body never touches the type
/// parameter (e.g. `Vec::len`) — simpler and safe, at the cost of
/// compiling such a method once per instantiation instead of once ever.
fn function_is_generic(typed: &paco_types::TypedModule<'_>, function: &FnDecl) -> bool {
    if !paco_syntax::ast::generic_names(&function.generics).is_empty()
        || typed.self_type_of(function).is_some_and(type_contains_generic)
    {
        return true;
    }
    let return_is_generic = typed.type_of_fn_return(function).is_some_and(type_contains_generic);
    return_is_generic
        || function.params.iter().any(|param| typed.type_of_param(param).is_some_and(type_contains_generic))
}

/// Whether `function` is a method of a qualified block with parameters of its
/// own, which its signature need not mention (`methods<T> Any: Accepts<T>`).
fn in_generic_block(module: &Module, function: &FnDecl) -> bool {
    paco_mir::impls::is_qualified(function)
        && module.items.iter().any(|item| match item {
            Item::Methods(block) => {
                !paco_syntax::ast::generic_names(&block.generics).is_empty()
                    && block.methods.iter().any(|method| std::ptr::eq(method, function))
            }
            _ => false,
        })
}

fn type_contains_generic(ty: &paco_types::Type) -> bool {
    use paco_types::Type;
    match ty {
        Type::Generic(name) => !paco_types::is_existential(name) && !paco_types::is_atom(name),
        Type::Spread(_) => true,
        Type::Dim(paco_types::Dim::Const(expr)) => {
            let names = expr.names();
            expr.as_lit().is_none()
                && (names.is_empty()
                    || !names.iter().all(|name| paco_types::is_existential(name) || paco_types::is_atom(name)))
        }
        Type::Struct(_, args) | Type::Enum(_, args) | Type::Pack(args) => args.iter().any(type_contains_generic),
        Type::Borrow { ty, .. } | Type::RawPointer { ty, .. } | Type::Slice(ty) => type_contains_generic(ty),
        Type::Tuple(items) | Type::Array(items) => items.iter().any(type_contains_generic),
        _ => false,
    }
}

/// A struct/enum's own method, found by walking `module`'s own items
/// directly — deliberately bypassing `TypeRegistry`, whose `structs`/
/// `enums` maps also include imported (e.g. prelude) declarations, which
/// would let this match a module that merely imports the type instead of
/// the one that owns it. The worklist drain needs the *owning* module
/// specifically, since only its own `ModuleContext::typed` has cached
/// types for that method body's own expressions (keyed by AST pointer
/// identity).
fn module_owns_method<'a>(module: &'a Module, type_name: &str, method_name: &str) -> Option<(&'a FnDecl, Vec<String>)> {
    for item in &module.items {
        let (name, methods, generics) = match item {
            Item::Struct(decl) => (&decl.name, &decl.methods, &decl.generics),
            Item::Enum(decl) => (&decl.name, &decl.methods, &decl.generics),
            _ => continue,
        };
        if name == type_name
            && let Some(method) = methods.iter().find(|method| method.name == method_name)
        {
            return Some((method, paco_syntax::ast::generic_names(generics)));
        }
    }
    let generics = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Struct(decl) if decl.name == type_name => Some(paco_syntax::ast::generic_names(&decl.generics)),
            Item::Enum(decl) if decl.name == type_name => Some(paco_syntax::ast::generic_names(&decl.generics)),
            _ => None,
        })
        .unwrap_or_default();
    module.items.iter().find_map(|item| match item {
        Item::Methods(block) if paco_mir::impls::block_owner(&block.target).as_deref() == Some(type_name) => {
            block.methods.iter().find(|method| method.name == method_name).map(|method| {
                let generics = if matches!(block.target, Ty::Slice(..) | Ty::Array(..)) {
                    paco_syntax::ast::generic_names(&block.generics)
                } else {
                    generics.clone()
                };
                (method, generics)
            })
        }
        _ => None,
    })
}

fn qualified_module_functions<'a>(module: &'a Module, qualifier: &str) -> Vec<(String, &'a FnDecl)> {
    let prefix = |name: &str| if qualifier.is_empty() { name.to_string() } else { format!("{qualifier}::{name}") };
    let mut functions = Vec::new();
    for item in &module.items {
        match item {
            Item::Fn(function) => {
                let name = if function.is_pub && function.extern_abi.is_some() {
                    function.name.clone()
                } else {
                    prefix(&function.name)
                };
                functions.push((name, function));
            }
            Item::Struct(decl) => {
                for method in &decl.methods {
                    functions.push((prefix(&format!("{}::{}", decl.name, method.name)), method));
                }
            }
            Item::Enum(decl) => {
                for method in &decl.methods {
                    functions.push((prefix(&format!("{}::{}", decl.name, method.name)), method));
                }
            }
            Item::Methods(block) => {
                for method in &block.methods {
                    let name = paco_mir::impls::method_symbol(qualifier, block, method)
                        .unwrap_or_else(|| panic!("`methods` on a type without a name: {:?}", block.target));
                    functions.push((name, method));
                }
            }
            Item::Trait(_) | Item::Use(_) | Item::Const(_) | Item::Extern(_) => {}
        }
    }
    functions
}

type ExternSignature = (String, Vec<paco_types::Type>, paco_types::Type);

/// The signatures of every foreign function `module` and its files declare.
fn program_extern_signatures(
    module: &Module,
    discovered: &[DiscoveredFile],
    layouts: &paco_mir::TypeLayouts<'_>,
) -> Vec<ExternSignature> {
    let mut externs = extern_signatures(module, "", layouts);
    for file in discovered {
        externs.extend(extern_signatures(&file.module, &file.qualifier, layouts));
    }
    externs
}

fn extern_signatures(module: &Module, qualifier: &str, layouts: &paco_mir::TypeLayouts<'_>) -> Vec<ExternSignature> {
    let blocks = module.items.iter().filter_map(|item| match item {
        Item::Extern(block) => Some(block),
        _ => None,
    });
    blocks
        .flat_map(|block| &block.functions)
        .map(|function| {
            let params = function.params.iter().map(|param| layouts.resolve_in(qualifier, &param.ty)).collect();
            let return_ty =
                function.return_ty.as_ref().map_or(paco_types::Type::Unit, |ty| layouts.resolve_in(qualifier, ty));
            (function.name.clone(), params, return_ty)
        })
        .collect()
}

struct DiscoveredFile {
    /// The file or directory the module was read from.
    path: PathBuf,
    /// The path of the module each `use` in it names, in order.
    uses: Vec<PathBuf>,
    /// The module as the first `use` of it names it: `stdlib::io`.
    use_path: String,
    qualifier: String,
    /// Whether the module is part of the standard library.
    is_std: bool,
    /// The key in `[dependencies]` of the dependency it belongs to.
    dependency: Option<String>,
    module: Module,
    qualified_heads: Vec<(String, Span)>,
}

/// The `.paco` file a `use` path's segments name, every segment but the
/// last a subdirectory of `base_dir` and the last `{seg}.paco`
/// (`cross-file-modules`). Rooted at the entry file's directory for a
/// `Plain`-kind path; at `<cache_dir>/src/` for a `Domain`-kind path once
/// `resolve_domain_use_path` has located that dependency's cache directory
/// (`git-module-fetch`'s own generalization — the function itself already
/// took a root parameter, only its callers needed to vary it).
fn use_path_to_file(path: &[String], base_dir: &std::path::Path) -> PathBuf {
    let is_std = path.first().is_some_and(|segment| segment == "stdlib");
    let mut result = if is_std { stdlib_root() } else { base_dir.to_path_buf() };
    let segments = if is_std { &path[1..] } else { path };
    for segment in &segments[..segments.len() - 1] {
        result.push(segment);
    }
    result.push(format!("{}.paco", segments.last().expect("use path is never empty")));
    result
}

/// The modules that left `stdlib` for a library of their own, as `(old
/// `stdlib` name, library name)`. The old path is an error that names the new
/// one, and `paco mod migrate` rewrites it.
const MOVED_STD_MODULES: &[(&str, &str)] = &[("numerics", "tensor"), ("math", "math"), ("blas", "blas")];

/// `new_module`'s own repository's domain-path segments
/// (`git-module-fetch`'s `longest_prefix_match` form) — each moved
/// module lives in its own single-module repository,
/// `github.com/pacolang/<new_module>`, so the repository path and the
/// module path are the same thing.
fn library_domain_segments(new_module: &str) -> Vec<String> {
    ["github", "com", "pacolang", new_module].iter().map(|segment| segment.to_string()).collect()
}

fn library_module_path(new_module: &str) -> String {
    format!("github.com/pacolang/{new_module}")
}

/// `Some((old, new))` when `path` is exactly `stdlib::<old>` for one of
/// `MOVED_STD_MODULES`.
fn moved_std_module(path: &[String]) -> Option<(&'static str, &'static str)> {
    if path.len() != 2 || path[0] != "stdlib" {
        return None;
    }
    MOVED_STD_MODULES.iter().find(|(old, _)| path[1] == *old).copied()
}

/// Whether `paco.mod` declares `new_module`'s own repository (or a
/// shorter prefix covering it) — the same longest-prefix-match
/// `resolve_domain_use_path` itself uses.
fn declares_library_module(project: Option<&Result<ProjectManifest, String>>, new_module: &str) -> bool {
    project.and_then(|result| result.as_ref().ok()).is_some_and(|project| {
        manifest::longest_prefix_match(&project.manifest.dependencies, &library_domain_segments(new_module)).is_some()
    })
}

/// The error for a `use stdlib::<old_module>` of a module that is now a library:
/// `PACO-E0902` when a `paco.mod` exists and doesn't declare the library, and
/// `PACO-E0901` otherwise.
fn moved_std_module_error(
    old_module: &str,
    new_module: &str,
    use_span: Span,
    project: Option<&Result<ProjectManifest, String>>,
) -> Diagnostic {
    let library_path = library_module_path(new_module);
    let moved = format!("`use stdlib::{old_module}` has moved to `{library_path}`");
    if project.is_some() && !declares_library_module(project, new_module) {
        return Diagnostic::error("PACO-E0902", use_span, format!("{moved}, which `paco.mod` does not declare"))
            .with_note("run `paco mod migrate` to declare it and rewrite this line, then `paco get` to fetch it");
    }
    let note = if project.is_some() {
        "run `paco mod migrate` to rewrite it"
    } else {
        "a library needs a `paco.mod`: run `paco mod init <name>`, then `paco mod migrate` and `paco get`"
    };
    Diagnostic::error(
        "PACO-E0901",
        use_span,
        format!("{moved}; replace it with `use {library_path};` (the `{new_module}::` qualifier)"),
    )
    .with_note(note)
}

/// `PACO-E0306` ("type is not supported yet: {path}") whose unresolved
/// path's last segment is exactly `Tensor` — bare or through a `tensor::`/
/// `numerics::` path — means the caller most likely meant the extracted
/// `github.com/pacolang/tensor` library's `Tensor`, since `paco-types`
/// has no knowledge of `paco.mod` or git dependencies to say so itself
/// (`extract-domain-libraries` task 4.2). The compiler cannot tell this
/// apart from an unrelated user type that also happens to be named
/// `Tensor` and does not exist yet — that ambiguity is inherent to a hint
/// named after the library's exact type name, so this matches on the name
/// alone, same as design.md accepts.
fn apply_tensor_missing_library_hint(reporter: &mut Reporter, project: Option<&Result<ProjectManifest, String>>) {
    let declared = declares_library_module(project, "tensor");
    let library_path = library_module_path("tensor");
    for diagnostic in reporter.diagnostics_mut() {
        if diagnostic.code() != "PACO-E0306" {
            continue;
        }
        let Some(name) = diagnostic.primary().message.strip_prefix("type is not supported yet: ") else { continue };
        if name.rsplit("::").next() != Some("Tensor") {
            continue;
        }
        let span = diagnostic.primary().span;
        let mut hint =
            Diagnostic::error("PACO-E0903", span, format!("cannot find `Tensor`; add `use {library_path};`"));
        if !declared {
            hint = hint.with_note(format!(
                "add `\"{library_path}\" = \"{LIBRARY_DEFAULT_VERSION}\"` to `[dependencies]` in `paco.mod` and run `paco get`"
            ));
        }
        *diagnostic = hint;
    }
}

/// A method E0314 reports missing may be defined by a `stdlib` module the
/// file does not import (`string`'s `len` lives in `stdlib::string`); the
/// note names the `use` that brings it into scope.
fn apply_stdlib_method_hint(reporter: &mut Reporter) {
    let mut defined_in: Option<HashMap<(String, String), String>> = None;
    for diagnostic in reporter.diagnostics_mut() {
        if diagnostic.code() != "PACO-E0314" {
            continue;
        }
        let Some((method, type_name)) = diagnostic
            .primary()
            .message
            .strip_prefix("method `")
            .and_then(|rest| rest.strip_suffix('`'))
            .and_then(|rest| rest.split_once("` not found for `"))
        else {
            continue;
        };
        let key = (type_name.rsplit("::").next().unwrap_or(type_name).to_string(), method.to_string());
        let Some(module) = defined_in.get_or_insert_with(stdlib_methods).get(&key) else { continue };
        let note =
            format!("`{method}` for `{type_name}` is defined in `stdlib::{module}`; add `use stdlib::{module};`");
        *diagnostic = diagnostic.clone().with_note(note);
    }
}

/// `(type, method)` for every `pub` method of a `methods` block in a
/// `stdlib` module, mapped to that module. The prelude (`core/`) is always
/// in scope, so it is not listed.
fn stdlib_methods() -> HashMap<(String, String), String> {
    let mut defined_in = HashMap::new();
    let Ok(entries) = fs::read_dir(stdlib_root()) else { return defined_in };
    let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    files.sort();
    for file in files {
        let Some(name) = file.file_stem().and_then(|stem| stem.to_str()) else { continue };
        if file.extension().and_then(|extension| extension.to_str()) != Some("paco") {
            continue;
        }
        let Some(module) = parse_file_quietly(&file) else { continue };
        for item in &module.items {
            let Item::Methods(block) = item else { continue };
            let (Ty::Path(path, _) | Ty::Generic { path, .. }) = &block.target else { continue };
            let Some(type_name) = path.last() else { continue };
            for method in block.methods.iter().filter(|method| method.is_pub) {
                defined_in.entry((type_name.clone(), method.name.clone())).or_insert_with(|| name.to_string());
            }
        }
    }
    defined_in
}

/// A parsed file, before it joins the rest of its module.
struct ParsedFile {
    module: Module,
    qualified_heads: Vec<(String, Span)>,
    /// The first `extern` or `unsafe` in it.
    native_code: Option<Span>,
}

fn parse_file(path: &std::path::Path, sources: &mut SourceMap, reporter: &mut Reporter) -> Result<ParsedFile, String> {
    let source =
        analysis::read_source(path).map_err(|error| format!("failed to read `{}`: {error}", path.display()))?;
    parse_source(path, source, sources, reporter)
}

/// Every `.paco` file in `dir` except `_test.paco` files and `skip`, merged
/// into one module (spec §13: a directory is a module). A file declaring a
/// `module` other than `expected` is `PACO-E1005`.
fn parse_module_dir(
    dir: &std::path::Path,
    skip: Option<&std::ffi::OsStr>,
    expected: Option<&str>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<(Module, Vec<(String, Span)>), String> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "paco") && !is_test_file(path))
        .filter(|path| skip.is_none_or(|skip| path.file_name() != Some(skip)))
        .collect();
    paths.sort();
    let mut merged = Module { name: None, items: Vec::new(), span: Span::new_root(0, 0) };
    let mut heads = Vec::new();
    for path in paths {
        let ParsedFile { module, qualified_heads: file_heads, .. } = parse_file(&path, sources, reporter)?;
        if let (Some(decl), Some(expected)) = (&module.name, expected)
            && decl.name != expected
        {
            reporter.push(Diagnostic::error(
                "PACO-E1005",
                decl.span,
                format!("this file declares `module {}`, but it is part of module `{expected}`", decl.name),
            ));
        }
        merged.name = merged.name.or(module.name);
        merged.items.extend(module.items);
        heads.extend(file_heads);
    }
    if stops_reading(reporter) && !analysis::is_running() {
        return Err(emit(reporter, sources));
    }
    Ok((merged, heads))
}

/// In a project (a directory holding `paco.mod`), the entry file's module is
/// every `.paco` file next to it; a lone file is a module of its own.
fn merge_project_siblings(
    file: &std::path::Path,
    mut module: Module,
    mut heads: Vec<(String, Span)>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<(Module, Vec<(String, Span)>), String> {
    let dir = file.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    if !dir.join("paco.mod").is_file() {
        return Ok((module, heads));
    }
    let expected = module.name.as_ref().map(|decl| decl.name.clone());
    let (siblings, sibling_heads) = parse_module_dir(dir, file.file_name(), expected.as_deref(), sources, reporter)?;
    module.items.extend(siblings.items);
    heads.extend(sibling_heads);
    Ok((module, heads))
}

/// `use <project module path>/<dir>/...` names a subdirectory of the project,
/// loaded as one module; `None` for any other path.
fn project_module_dir(project: Option<&Result<ProjectManifest, String>>, path: &[String]) -> Option<PathBuf> {
    let project = project?.as_ref().ok()?;
    let rest = path.strip_prefix(manifest::key_segments(&project.manifest.module).as_slice())?;
    (!rest.is_empty()).then(|| rest.iter().fold(project.project_dir.clone(), |dir, segment| dir.join(segment)))
}

/// The first segment of every `a::b` path in a file, outside its `use` lines.
fn qualified_heads(tokens: &[Token], module: &Module) -> Vec<(String, Span)> {
    let use_spans: Vec<Span> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Use(decl) => Some(decl.span),
            _ => None,
        })
        .collect();
    tokens
        .windows(2)
        .enumerate()
        .filter(|(index, pair)| {
            pair[0].kind == TokenKind::Identifier
                && pair[1].kind == TokenKind::ColonColon
                && (*index == 0 || tokens[index - 1].kind != TokenKind::ColonColon)
        })
        .map(|(_, pair)| &pair[0])
        .filter(|token| {
            !use_spans.iter().any(|span| span.start() <= token.span.start() && token.span.end() <= span.end())
        })
        .map(|token| (token.lexeme.clone(), token.span))
        .collect()
}

/// Whether `use stdlib::name;` would import a module that isn't also the name
/// of a type every file sees.
fn is_std_module(name: &str) -> bool {
    let is_type = matches!(name, "string" | "core");
    !is_type && stdlib_root().join(name).with_extension("paco").is_file()
}

/// A module reached only through another module's imports lends its types to
/// the signatures that mention them, but its name is not bound here.
fn report_unimported_modules(
    heads: &[(String, Span)],
    module: &Module,
    discovered: &[DiscoveredFile],
    sources: &SourceMap,
    reporter: &mut Reporter,
) {
    let bound: HashSet<&str> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Use(decl) => decl.alias.as_deref().or(decl.path.last().map(String::as_str)),
            Item::Struct(decl) => Some(decl.name.as_str()),
            Item::Enum(decl) => Some(decl.name.as_str()),
            Item::Trait(decl) => Some(decl.name.as_str()),
            _ => None,
        })
        .chain(module.name.as_ref().map(|decl| decl.name.as_str()))
        .collect();
    for (head, span) in heads {
        if bound.contains(head.as_str()) {
            continue;
        }
        let known = discovered.iter().find(|file| &file.qualifier == head);
        let is_std = known.map_or_else(|| is_std_module(head), |file| file.is_std);
        if known.is_none() && !is_std {
            continue;
        }
        let message = format!("module `{head}` is not imported in this file; add a `use` declaration for it");
        let mut error = Diagnostic::error("PACO-E1001", *span, message);
        if let Some(source) = sources.source(span.file_id()).filter(|_| is_std) {
            let import = format!("stdlib::{head}");
            let (at, text) = analysis::complete::import_edit(source, &import);
            let edit = Edit::new(Span::new(span.file_id(), at, at), text);
            error = error.with_fix(Applicability::Mechanical, format!("import `{import}`"), vec![edit]);
        }
        reporter.push(error);
    }
}

fn parse_source(
    path: &std::path::Path,
    source: String,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<ParsedFile, String> {
    let file_id = sources.add_file(path.display().to_string(), source);
    let source_ref = sources.source(file_id).unwrap_or("");
    let errors_before = reporter.diagnostics().len();
    let (tokens, comments, bodies) = bodies::lex(path, source_ref, file_id, reporter);
    let is_unreadable = reporter.diagnostics().len() > errors_before;
    let recovers = analysis::is_running();
    if stops_reading(reporter) && !recovers {
        return Err(emit(reporter, sources));
    }
    let mut module = if recovers {
        // What a character that isn't Paco does to the parser says nothing new.
        let mut unread = Reporter::new();
        parse_module_recovering(&tokens, if is_unreadable { &mut unread } else { reporter })
    } else {
        parse_unplaced(&tokens, reporter).map_err(|_| emit(reporter, sources))?
    };
    for span in paco_syntax::doc_comments::misplaced_doc_comments(&module, source_ref, &comments) {
        reporter.push(Diagnostic::error(
            "PACO-E0116",
            span,
            "a `///` comment must document an item, field, variant or method",
        ));
    }
    if stops_reading(reporter) && !recovers {
        return Err(emit(reporter, sources));
    }
    let heads = qualified_heads(&tokens, &module);
    bodies::note(path, source_ref, &tokens, &bodies, &module);
    sources.place(place_module(&mut module));
    add_bencher(&mut module, sources, reporter)?;
    let native_code =
        tokens.iter().find(|token| matches!(token.kind, TokenKind::Extern | TokenKind::Unsafe)).map(|token| token.span);
    Ok(ParsedFile { module, qualified_heads: heads, native_code })
}

/// Adds `Bencher` to a module that has a `#[bench]` function.
fn add_bencher(module: &mut Module, sources: &mut SourceMap, reporter: &mut Reporter) -> Result<(), String> {
    if module.items.iter().any(|item| matches!(item, Item::Fn(function) if has_attribute(function, "bench"))) {
        let bencher = parse_source(std::path::Path::new(BENCHER_FILE), BENCHER_SOURCE.to_string(), sources, reporter)?;
        module.items.extend(bencher.module.items);
    }
    Ok(())
}

/// What every recursive step of `use`-discovery needs but never mutates:
/// the entry file's directory (a `Plain`-kind path's root) and the
/// project's `paco.mod`/`paco.lock`/cache (a `Domain`-kind path's, once
/// resolved) — bundled so `discover_one` stays under clippy's argument
/// count, not for any deeper reason.
struct DiscoveryContext<'a> {
    entry_dir: &'a std::path::Path,
    project: Option<&'a Result<ProjectManifest, String>>,
    /// The first `extern` or `unsafe` found in each dependency that `ffi` in
    /// `paco.mod` doesn't list. Reported once every module is read.
    untrusted: std::cell::RefCell<Vec<(String, Span)>>,
}

impl DiscoveryContext<'_> {
    fn check_native_code(&self, dependency: &str, native_code: Option<Span>) {
        let trusted = self
            .project
            .and_then(|project| project.as_ref().ok())
            .is_some_and(|project| project.manifest.ffi.iter().any(|entry| entry == dependency));
        let mut untrusted = self.untrusted.borrow_mut();
        if let Some(span) = native_code
            && !trusted
            && !untrusted.iter().any(|(reported, _)| reported == dependency)
        {
            untrusted.push((dependency.to_string(), span));
        }
    }
}

/// A module whose `use` lines are being read, and the dependency it belongs to.
struct OpenFile {
    path: PathBuf,
    dependency: Option<String>,
}

fn discover_used_files(
    entry_dir: &std::path::Path,
    entry_module: &Module,
    project: Option<&Result<ProjectManifest, String>>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<(Vec<DiscoveredFile>, Vec<PathBuf>), String> {
    let mut discovered: Vec<DiscoveredFile> = Vec::new();
    let mut resolved: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut on_stack: Vec<OpenFile> = Vec::new();
    let ctx = DiscoveryContext { entry_dir, project, untrusted: Default::default() };
    // The entry is being read too: a `use` of it closes a cycle. Only a file of
    // the directory that `use` looks in can be named by one, and `paco mod
    // migrate` reads the files below it as well.
    let entry = sources.file_name(entry_module.span.file_id()).map(std::path::Path::new);
    if let Some(entry) = entry
        && let Some(name) = entry.file_name()
        && is_same_directory(entry.parent().unwrap_or(entry_dir), entry_dir)
    {
        on_stack.push(OpenFile { path: entry_dir.join(name), dependency: None });
    }

    let uses = discover_uses(entry_module, &ctx, &mut discovered, &mut resolved, &mut on_stack, sources, reporter)?;
    for (dependency, span) in ctx.untrusted.into_inner() {
        reporter.push(
            Diagnostic::error(
                "PACO-E1010",
                span,
                format!("`{dependency}` uses `extern` or `unsafe`, and this project does not allow it"),
            )
            .with_note(format!("add \"{dependency}\" to `ffi` in paco.mod if you trust it to run native code")),
        );
    }
    check_unstable(entry_module, &discovered, project, sources, reporter);
    Ok((discovered, uses))
}

fn is_same_directory(left: &std::path::Path, right: &std::path::Path) -> bool {
    let real = |path: &std::path::Path| {
        fs::canonicalize(if path.as_os_str().is_empty() { std::path::Path::new(".") } else { path }).ok()
    };
    real(left).is_some_and(|left| Some(left) == real(right))
}

/// `discover_used_files`, and what can be wrong in the files before any name
/// is resolved.
fn discover_program(
    entry_dir: &std::path::Path,
    module: &Module,
    qualified_heads: &[(String, Span)],
    project: Option<&Result<ProjectManifest, String>>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<(Vec<DiscoveredFile>, Vec<PathBuf>), String> {
    let (discovered, uses) = discover_used_files(entry_dir, module, project, sources, reporter)?;
    report_unimported_modules(qualified_heads, module, &discovered, sources, reporter);
    validate_test_attribute_placement(module, sources, reporter);
    for file in &discovered {
        report_unimported_modules(&file.qualified_heads, &file.module, &discovered, sources, reporter);
        validate_test_attribute_placement(&file.module, sources, reporter);
    }
    if reporter.has_errors() { Err(emit(reporter, sources)) } else { Ok((discovered, uses)) }
}

/// The standard library ships with the compiler, so it may use any feature.
fn check_unstable(
    entry: &Module,
    discovered: &[DiscoveredFile],
    project: Option<&Result<ProjectManifest, String>>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) {
    let project = project.and_then(|project| project.as_ref().ok());
    if let Some(project) = project {
        unstable::check_names(project, sources, reporter);
    }
    unstable::check_uses(entry, None, project, reporter);
    for file in discovered.iter().filter(|file| !file.is_std) {
        unstable::check_uses(&file.module, file.dependency.as_deref(), project, reporter);
    }
}

/// Discovers what each `use` in `module` names, and returns their paths.
fn discover_uses(
    module: &Module,
    ctx: &DiscoveryContext<'_>,
    discovered: &mut Vec<DiscoveredFile>,
    resolved: &mut std::collections::HashSet<PathBuf>,
    on_stack: &mut Vec<OpenFile>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<Vec<PathBuf>, String> {
    let mut uses = Vec::new();
    let mut bound: HashMap<&str, PathBuf> = HashMap::new();
    for item in &module.items {
        let Item::Use(decl) = item else { continue };
        let (depth, errors) = (on_stack.len(), reporter.diagnostics().len());
        let path = match discover_one(decl, ctx, discovered, resolved, on_stack, sources, reporter) {
            Ok(path) => path,
            Err(message) if analysis::is_running() => {
                on_stack.truncate(depth);
                if reporter.diagnostics().len() == errors {
                    reporter.push(Diagnostic::error("", decl.span, message));
                }
                uses.push(PathBuf::new());
                continue;
            }
            Err(message) => return Err(message),
        };
        // An import that names no module binds nothing.
        if path.as_os_str().is_empty() {
            uses.push(path);
            continue;
        }
        let name = module_names::bound_name(decl);
        if bound.insert(name, path.clone()).is_some_and(|other| other != path) {
            reporter.push(
                Diagnostic::error("PACO-E1006", decl.span, format!("`{name}` already names another imported module"))
                    .with_note(format!("give one of them another name: `use {} as ..`", suggested_use_path(decl, ctx))),
            );
        }
        uses.push(path);
    }
    Ok(uses)
}

/// The error for a `use` of `file`, which `cycle` starts with and is reading.
fn circular_use(cycle: &[OpenFile], file: &std::path::Path, span: Span) -> Diagnostic {
    let name = |path: &std::path::Path| format!("`{}`", path.display());
    let uses: Vec<String> = cycle.iter().skip(1).map(|open| name(&open.path)).chain([name(file)]).collect();
    let chain = match uses.as_slice() {
        [only] if cycle.len() == 1 => format!("{only} uses itself"),
        _ => format!("{} uses {}", name(file), uses.join(", which uses ")),
    };
    Diagnostic::error("PACO-E1013", span, format!("circular `use` involving {}", name(file))).with_note(chain)
}

/// The path of a `use` line as its file writes it, such as `github.com/pacolang/tensor`.
fn written_use_path(decl: &paco_syntax::ast::UseDecl, sources: &SourceMap) -> String {
    use_path_tokens(decl, sources).into_iter().map(|token| token.lexeme).collect()
}

/// The tokens of the path that `decl` writes, between `use` and `as` or `;`,
/// placed from the start of the declaration. Comments are not among them.
fn use_path_tokens(decl: &paco_syntax::ast::UseDecl, sources: &SourceMap) -> Vec<paco_syntax::lex::Token> {
    let text = sources.source(decl.span.file_id()).and_then(|text| text.get(decl.span.start()..decl.span.end()));
    let tokens = paco_syntax::lex::lex(text.unwrap_or(""), decl.span.file_id(), &mut Reporter::new());
    tokens.into_iter().skip(1).take_while(|token| !matches!(token.lexeme.as_str(), "as" | ";" | "")).collect()
}

/// The `use` path to print in a fix suggestion, written the way the user must
/// write it: `::` for plain paths and `/` for domain-shaped paths such as a
/// project's own subdirectory (`use dup/b/util as ..`), per spec §13.
fn suggested_use_path(decl: &paco_syntax::ast::UseDecl, ctx: &DiscoveryContext<'_>) -> String {
    if decl.kind == UsePathKind::Plain {
        return decl.path.join("::");
    }
    if let Some(project) = ctx.project.and_then(|project| project.as_ref().ok()) {
        let own = manifest::key_segments(&project.manifest.module);
        if let Some(rest) = decl.path.strip_prefix(own.as_slice())
            && !own.is_empty()
        {
            return if rest.is_empty() {
                project.manifest.module.clone()
            } else {
                format!("{}/{}", project.manifest.module, rest.join("/"))
            };
        }
        if let Some(((key, _), rest)) = manifest::longest_prefix_match(&project.modules(), &decl.path) {
            return if rest.is_empty() { key.clone() } else { format!("{key}/{}", rest.join("/")) };
        }
    }
    decl.path.join("/")
}

/// The code of an import that names no module.
const NO_MODULE: &str = "PACO-E1012";

/// Whether what was found so far ends the reading of the program's files. An
/// import that names no module doesn't: the ones after it are read too.
fn stops_reading(reporter: &Reporter) -> bool {
    let is_fatal = |found: &Diagnostic| found.severity() == Severity::Error && found.code() != NO_MODULE;
    reporter.diagnostics().iter().any(is_fatal)
}

/// The span of the path that `decl` writes, or of the whole of it.
fn written_path_span(decl: &paco_syntax::ast::UseDecl, sources: &SourceMap) -> Span {
    let (file, start) = (decl.span.file_id(), decl.span.start());
    let tokens = use_path_tokens(decl, sources);
    let ends = tokens.first().zip(tokens.last());
    ends.map_or(decl.span, |(first, last)| Span::new(file, start + first.span.start(), start + last.span.end()))
}

/// Reports that `decl` names no module, at the path it writes, and returns the
/// path that stands for none.
fn no_such_module(
    decl: &paco_syntax::ast::UseDecl,
    sources: &SourceMap,
    reporter: &mut Reporter,
    message: String,
) -> PathBuf {
    reporter.push(Diagnostic::error(NO_MODULE, written_path_span(decl, sources), message));
    PathBuf::new()
}

fn discover_one(
    decl: &paco_syntax::ast::UseDecl,
    ctx: &DiscoveryContext<'_>,
    discovered: &mut Vec<DiscoveredFile>,
    resolved: &mut std::collections::HashSet<PathBuf>,
    on_stack: &mut Vec<OpenFile>,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<PathBuf, String> {
    let use_path = &decl.path;
    if use_path.len() == 2 && use_path[0] == "stdlib" && use_path[1] == "core" {
        let core_dir = stdlib_root().join("core");
        if resolved.contains(&core_dir) {
            return Ok(core_dir);
        }
        let module = load_prelude_from(&stdlib_root(), sources)?.ok_or_else(|| {
            format!("cannot find module `stdlib::core`: expected a directory at `{}`", core_dir.display())
        })?;
        resolved.insert(core_dir.clone());
        discovered.push(DiscoveredFile {
            path: core_dir.clone(),
            uses: Vec::new(),
            use_path: use_path.join("::"),
            qualifier: "core".to_string(),
            is_std: true,
            dependency: None,
            module,
            qualified_heads: Vec::new(),
        });
        return Ok(core_dir);
    }
    let is_std = decl.kind == UsePathKind::Plain && use_path[0] == "stdlib";
    if is_std && use_path.len() == 1 {
        let message = "cannot find module `stdlib`: name a module of the standard library, such as `stdlib::io`";
        return Ok(no_such_module(decl, sources, reporter, message.to_string()));
    }

    let module_dir = match decl.kind {
        UsePathKind::Domain => project_module_dir(ctx.project, use_path),
        UsePathKind::Plain => None,
    };
    let (file_path, dependency) = match (&module_dir, decl.kind) {
        (Some(dir), _) => (dir.clone(), None),
        (None, UsePathKind::Plain) => match moved_std_module(use_path) {
            Some((old, new)) => {
                reporter.push(moved_std_module_error(old, new, decl.span, ctx.project));
                return Err(emit(reporter, sources));
            }
            None => (use_path_to_file(use_path, ctx.entry_dir), None),
        },
        (None, UsePathKind::Domain) => {
            let importer = on_stack.last().and_then(|open| open.dependency.as_deref());
            let written = written_use_path(decl, sources);
            match resolve_domain_use_path(ctx.project, importer, use_path, &written) {
                Ok((file, dependency)) => (file, Some(dependency)),
                Err(message) => return Ok(no_such_module(decl, sources, reporter, message)),
            }
        }
    };
    if resolved.contains(&file_path) {
        return Ok(file_path);
    }
    if let Some(start) = on_stack.iter().position(|open| open.path == file_path) {
        reporter.push(circular_use(&on_stack[start..], &file_path, written_path_span(decl, sources)));
        // A running analysis reads the reporter itself.
        return Err(if analysis::is_running() { String::new() } else { emit(reporter, sources) });
    }
    if !(if module_dir.is_some() { file_path.is_dir() } else { file_path.exists() }) {
        let name = suggested_use_path(decl, ctx);
        let expected = if is_std {
            "the standard library has no such module".to_string()
        } else {
            let kind = if module_dir.is_some() { "a directory" } else { "a file" };
            format!("expected {kind} at `{}`", file_path.display())
        };
        return Ok(no_such_module(decl, sources, reporter, format!("cannot find module `{name}`: {expected}")));
    }

    on_stack.push(OpenFile { path: file_path.clone(), dependency: dependency.clone() });
    let (module, qualified_heads) = match &module_dir {
        Some(dir) => parse_module_dir(dir, None, use_path.last().map(String::as_str), sources, reporter)?,
        None => {
            let mut file = parse_file(&file_path, sources, reporter)?;
            if let Some(dependency) = &dependency {
                add_dependency_files(&mut file, &file_path, sources, reporter)?;
                ctx.check_native_code(dependency, file.native_code);
            }
            (file.module, file.qualified_heads)
        }
    };
    let uses = discover_uses(&module, ctx, discovered, resolved, on_stack, sources, reporter)?;
    on_stack.pop();

    resolved.insert(file_path.clone());
    let qualifier = use_path.last().expect("use path is never empty").clone();
    if is_std || dependency.is_some() {
        reporter.ignore_lints_in(module.span.file_id());
    }
    discovered.push(DiscoveredFile {
        path: file_path.clone(),
        uses,
        use_path: use_path.join("::"),
        qualifier,
        is_std,
        dependency,
        module,
        qualified_heads,
    });
    Ok(file_path)
}

/// A project's `paco.mod`/`paco.lock`/package cache, loaded once per
/// compile so a `Domain`-kind `use` path can be resolved without
/// re-reading them per path (`git-module-fetch` task 6.1). `project_dir`
/// (the directory containing `paco.mod`) is what a `path`-kind
/// dependency's own relative path resolves against (task 8.4).
struct ProjectManifest {
    manifest: manifest::Manifest,
    lock: manifest::Lockfile,
    cache_root: PathBuf,
    project_dir: PathBuf,
}

impl ProjectManifest {
    /// `[dependencies]`, then what only a dependency needs, from `paco.lock`.
    fn modules(&self) -> Vec<(String, manifest::DependencySource)> {
        let own = &self.manifest.dependencies;
        let others = self.lock.packages.iter().filter(|package| !own.iter().any(|(path, _)| *path == package.path));
        own.iter().cloned().chain(others.map(|package| (package.path.clone(), package.source()))).collect()
    }

    /// Where the module `path` is on this machine, whether or not it is there.
    /// `None` when `paco.lock` doesn't say which commit of it to use.
    fn module_dir(&self, path: &str, source: &manifest::DependencySource) -> Option<PathBuf> {
        if let manifest::DependencySource::Path(local) = source {
            return Some(self.project_dir.join(local));
        }
        let locked = self.lock.find(path).filter(|locked| locked.matches_source(source))?;
        Some(pkg_cache::cache_dir_for(&self.cache_root, path, &locked.commit))
    }

    /// Every module the project needs that is on this machine, with its
    /// directory and its `paco.mod`, if it has one.
    fn fetched_modules(&self) -> Result<Vec<(String, PathBuf, Option<manifest::Manifest>)>, String> {
        let known: HashMap<_, _> = self.modules().into_iter().collect();
        let mut fetched = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut pending: Vec<String> = self.manifest.dependencies.iter().rev().map(|(path, _)| path.clone()).collect();
        while let Some(path) = pending.pop() {
            let Some(source) = known.get(&path) else { continue };
            if !seen.insert(path.clone()) {
                continue;
            }
            let Some(dir) = self.module_dir(&path, source) else { continue };
            let manifest = read_module_manifest(&path, &dir)?;
            pending.extend(manifest.iter().flat_map(|manifest| &manifest.dependencies).map(|(path, _)| path.clone()));
            fetched.push((path, dir, manifest));
        }
        Ok(fetched)
    }
}

/// The `paco.mod` in `dir`, where the module `path` is.
fn read_module_manifest(path: &str, dir: &std::path::Path) -> Result<Option<manifest::Manifest>, String> {
    let file = dir.join("paco.mod");
    if !file.is_file() {
        return Ok(None);
    }
    manifest::Manifest::read(&file).map(Some).map_err(|error| format!("in the dependency `{path}`: {error}"))
}

/// The closest directory with a `paco.mod`: `dir` or one above it, written
/// relative to the current directory when `dir` is.
fn project_root(dir: &std::path::Path) -> Option<PathBuf> {
    let mut root = dir.to_path_buf();
    while !root.join("paco.mod").is_file() {
        // The filesystem root is its own `..`, however `root` is written.
        fs::canonicalize(or_current(&root)).ok()?.parent()?;
        if matches!(root.components().next_back(), Some(Component::Normal(_))) {
            root.pop();
        } else {
            root.push("..");
        }
    }
    Some(root)
}

/// `Some(Err(..))` only if the project `entry_dir` is in has a broken
/// `paco.mod`; `None` if it is in no project (a `Domain`-kind `use` path is
/// then always an error, but a program with no domain-shaped `use` paths at
/// all is unaffected either way).
fn load_project_manifest(entry_dir: &std::path::Path) -> Option<Result<ProjectManifest, String>> {
    let project_dir = project_root(entry_dir)?;
    Some((|| {
        let manifest = manifest::Manifest::read(&project_dir.join("paco.mod"))?;
        let lock_path = project_dir.join("paco.lock");
        let lock =
            if lock_path.is_file() { manifest::Lockfile::read(&lock_path)? } else { manifest::Lockfile::default() };
        manifest.check_ffi(&lock)?;
        let cache_root = pkg_cache::pkg_cache_root(|name| std::env::var_os(name))
            .ok_or_else(|| "cannot determine a package cache directory: set PACO_PKG_CACHE or HOME".to_string())?;
        Ok(ProjectManifest { manifest, lock, cache_root, project_dir })
    })())
}

/// The project of `entry_dir`, with every project file that says which modules
/// it needs, down to the `paco.mod` of the last dependency.
fn load_project(entry_dir: &std::path::Path) -> (Option<Result<ProjectManifest, String>>, Vec<cache::Input>) {
    let mut inputs = cache::project_inputs(entry_dir);
    let project = load_project_manifest(entry_dir);
    if let Some(Ok(project)) = &project {
        let dirs = project.modules().into_iter().filter_map(|(path, source)| project.module_dir(&path, &source));
        inputs.extend(dirs.map(|dir| cache::Input::optional_file(dir.join("paco.mod"))));
    }
    (project, inputs)
}

/// The running compiler's version: `PACO_VERSION_OVERRIDE` (so a test can
/// exercise a version-range mismatch without bumping this crate's own
/// `Cargo.toml` version), else `CARGO_PKG_VERSION`.
fn running_version() -> (u64, u64, u64) {
    version_triple(&std::env::var("PACO_VERSION_OVERRIDE").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string()))
}

/// `major.minor.patch` of a version string. A `paco` range compares only
/// those three, so a pre-release or build suffix (`0.1.0-beta.1`) is dropped.
fn version_triple(text: &str) -> (u64, u64, u64) {
    let core = text.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.').map(|part| part.parse::<u64>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

#[cfg(test)]
mod version_tests {
    use super::version_triple;

    #[test]
    fn version_triple_drops_pre_release_and_build_suffixes() {
        assert_eq!(version_triple("0.3.2"), (0, 3, 2));
        assert_eq!(version_triple("0.3.2-beta.1"), (0, 3, 2));
        assert_eq!(version_triple("1.2.3+build.5"), (1, 2, 3));
        assert_eq!(version_triple("1.2.3-rc.1+build.5"), (1, 2, 3));
    }
}

/// Checks `paco.mod`'s optional `paco` field — for the root project and
/// every already-fetched module it needs, if that has a `paco.mod` —
/// against the running compiler's version, before any compilation happens
/// (spec: "`paco.mod` may declare the compiler versions a module
/// supports"). A dependency that has not been fetched yet is skipped here;
/// resolving an actual `use` of it already reports its own clear error.
fn check_compiler_version(project: Option<&Result<ProjectManifest, String>>) -> Result<(), String> {
    let Some(project) = project else { return Ok(()) };
    let project = project.as_ref().map_err(String::clone)?;
    let running = running_version();
    let show = |version: (u64, u64, u64)| format!("{}.{}.{}", version.0, version.1, version.2);
    if let Some(range) = &project.manifest.paco
        && !range.contains(running)
    {
        return Err(format!(
            "`{}` requires paco `{}`, but the running compiler is `{}`; run a compatible paco version",
            project.manifest.module,
            range.as_str(),
            show(running)
        ));
    }
    for (dependency_path, _, dependency_manifest) in project.fetched_modules()? {
        if let Some(range) = dependency_manifest.and_then(|manifest| manifest.paco)
            && !range.contains(running)
        {
            return Err(format!(
                "`{dependency_path}` requires paco `{}`, but the running compiler is `{}`; run a compatible paco version",
                range.as_str(),
                show(running)
            ));
        }
    }
    Ok(())
}

/// Adds to `file`, the main file of a dependency's module, the others of that
/// module: those next to it that declare the same name. A file that declares
/// another is a module of its own.
fn add_dependency_files(
    file: &mut ParsedFile,
    path: &std::path::Path,
    sources: &mut SourceMap,
    reporter: &mut Reporter,
) -> Result<(), String> {
    let Some(name) = file.module.name.as_ref().map(|decl| decl.name.clone()) else { return Ok(()) };
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|other| other != path && other.extension().is_some_and(|ext| ext == "paco") && !is_test_file(other))
        .collect();
    paths.sort();
    for other in paths {
        let source =
            fs::read_to_string(&other).map_err(|error| format!("failed to read `{}`: {error}", other.display()))?;
        if declared_module(&source).as_deref() != Some(name.as_str()) {
            continue;
        }
        let part = parse_source(&other, source, sources, reporter)?;
        reporter.ignore_lints_in(part.module.span.file_id());
        file.module.items.extend(part.module.items);
        file.qualified_heads.extend(part.qualified_heads);
        file.native_code = file.native_code.or(part.native_code);
    }
    Ok(())
}

/// The name in the `module` line of `source`, which is its first line of code.
fn declared_module(source: &str) -> Option<String> {
    let (tokens, _) = lex_with_comments(source, paco_span::FileId::new(0), &mut Reporter::default());
    match tokens.as_slice() {
        [first, second, ..] if first.kind == TokenKind::Module && second.kind == TokenKind::Identifier => {
            source.get(second.span.start()..second.span.end()).map(str::to_string)
        }
        _ => None,
    }
}

/// Resolves a `Domain`-kind `use` path's segments to a local file, per
/// design.md's "longest-prefix match, then a rooted `use_path_to_file`"
/// decision: matches `path` against `paco.mod`'s declared dependencies by
/// longest segment-prefix, then — for a `path` dependency (task 8.4), the
/// unmatched remainder resolves directly under that local directory, no
/// cache or lock involved at all; for a tag/branch/rev dependency, first
/// verifies the matched dependency's cache directory is checked out at
/// exactly `paco.lock`'s recorded commit (a mismatch — stale cache, edited
/// lock file, moved tag — is a clear error naming the fix, not a silent
/// build against the wrong code) — then resolves the unmatched remainder
/// (or, if empty, the dependency's own last declared segment) via
/// `use_path_to_file` rooted at `<cache_dir>/src/` or `<local_dir>/src/`.
/// Returns the matched dependency's `paco.mod` key with the file.
///
/// `importer` is the dependency whose file has the `use`, which may also name
/// what only `paco.lock` lists. The project's own files name what its
/// `paco.mod` declares.
fn resolve_domain_use_path(
    project: Option<&Result<ProjectManifest, String>>,
    importer: Option<&str>,
    path: &[String],
    written: &str,
) -> Result<(PathBuf, String), String> {
    let undeclared = || match importer {
        None => format!(
            "cannot find `{written}`, which this program imports: \
             add it to `[dependencies]` in `paco.mod` and run `paco get`"
        ),
        Some(importer) => format!(
            "cannot find `{written}`, which the dependency `{importer}` imports: run `paco get`, \
             and if that is not enough, add it to `[dependencies]` in `paco.mod`"
        ),
    };
    let not_fetched = || match importer {
        None => format!("cannot find `{written}`: `paco.mod` declares it, so run `paco get` to fetch it"),
        Some(importer) => {
            format!("cannot find `{written}`, which the dependency `{importer}` imports: run `paco get` to fetch it")
        }
    };
    let project = match project {
        None => return Err(undeclared()),
        Some(Err(error)) => return Err(format!("cannot find `{written}`: {error}")),
        Some(Ok(project)) => project,
    };
    let modules = if importer.is_some() { project.modules() } else { project.manifest.dependencies.clone() };
    let Some((dependency, remainder)) = manifest::longest_prefix_match(&modules, path) else {
        return Err(undeclared());
    };
    let (dependency_path, source) = dependency;
    let last_declared_segment =
        || manifest::key_segments(dependency_path).pop().expect("dependency path is never empty");
    let effective_path =
        |remainder: Vec<String>| if remainder.is_empty() { vec![last_declared_segment()] } else { remainder };

    let is_path = matches!(source, manifest::DependencySource::Path(_));
    let Some(dir) = project.module_dir(dependency_path, source).filter(|dir| is_path || dir.is_dir()) else {
        return Err(not_fetched());
    };
    Ok((use_path_to_file(&effective_path(remainder), &dir.join("src")), dependency_path.clone()))
}

/// Gives every module, then every type, of the program a name no other has,
/// and returns each new name with the written one.
fn unique_names(
    entry: &mut Module,
    uses: &[PathBuf],
    discovered: &mut [DiscoveredFile],
    prelude: Option<&Module>,
) -> Vec<(String, String)> {
    let mut written = module_names::resolve_imports(entry, uses, discovered);
    written.extend(type_names::make_unique(entry, discovered, prelude));
    written
}

fn direct_imports<'a>(module: &Module, discovered: &'a [DiscoveredFile]) -> Vec<(String, &'a Module)> {
    let mut imports = Vec::new();
    for item in &module.items {
        let Item::Use(decl) = item else { continue };
        let bound_name = module_names::bound_name(decl).clone();
        let target_qualifier = decl.path.last().expect("use path is never empty");
        if let Some(found) = discovered.iter().find(|file| &file.qualifier == target_qualifier) {
            imports.push((bound_name, &found.module));
        }
    }
    imports
}

/// Direct imports plus the modules those import in turn, whose types can
/// reach this module through the signatures it imports.
fn visible_imports<'a>(module: &Module, discovered: &'a [DiscoveredFile]) -> Vec<(String, &'a Module)> {
    let mut imports = direct_imports(module, discovered);
    let mut reached: HashSet<*const Module> = HashSet::new();
    let mut pending: Vec<&Module> = imports.iter().map(|(_, imported)| *imported).collect();
    while let Some(imported) = pending.pop() {
        if reached.insert(imported) {
            pending.extend(direct_imports(imported, discovered).into_iter().map(|(_, module)| module));
        }
    }
    for (_, direct) in &imports {
        reached.remove(&std::ptr::from_ref(*direct));
    }
    let indirect = discovered
        .iter()
        .filter(|file| file.qualifier != "core" && reached.contains(&std::ptr::from_ref(&file.module)));
    imports.extend(indirect.map(|file| (file.qualifier.clone(), &file.module)));
    imports
}

/// `PACO_STD`, then the distribution's `lib/paco/stdlib` next to the running
/// executable (`paco-link`'s `Toolchain::locate()`, the same lookup that
/// finds `lib/paco/<target>/`), then the standard library next to the
/// compiler's own sources (a development checkout).
fn stdlib_root() -> PathBuf {
    if let Some(path) = std::env::var_os("PACO_STD") {
        return PathBuf::from(path);
    }
    if let Some(distribution) = paco_link::toolchain::Toolchain::locate().distribution {
        let stdlib_dir = distribution.join("stdlib");
        if stdlib_dir.is_dir() {
            return stdlib_dir;
        }
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib")
}

/// A file whose name ends in `_test.paco` is a test file (`src/foo_test.paco`,
/// `tests/foo_test.paco`) — the one place this suffix check lives; every other
/// task in this change calls this helper rather than inlining the suffix
/// check itself.
fn is_test_file(path: &std::path::Path) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with("_test.paco"))
}

/// `#[test]` and `#[bench]` only make sense inside a `_test.paco` file
/// (`is_test_file`); tagging a function anywhere else is `PACO-E1002` or
/// `PACO-E1003`. `#[should_panic]` changes how a `#[test]` case passes, so
/// on a function without `#[test]` it is `PACO-E1004`. `DiscoveredFile`
/// carries no path of its own, so a function's file is recovered from its
/// own span the same way `shapes_file` recovers a span's file.
fn validate_test_attribute_placement(module: &Module, sources: &SourceMap, reporter: &mut Reporter) {
    for item in &module.items {
        let Item::Fn(function) = item else { continue };
        if has_attribute(function, "should_panic") && !has_attribute(function, "test") {
            reporter.push(Diagnostic::error(
                "PACO-E1004",
                function.span,
                format!("function `{}` is tagged `#[should_panic]` but not `#[test]`", function.name),
            ));
        }
        let Some((attribute, code)) = [("test", "PACO-E1002"), ("bench", "PACO-E1003")]
            .into_iter()
            .find(|(name, _)| has_attribute(function, name))
        else {
            continue;
        };
        let Ok(location) = sources.location(function.span) else { continue };
        if is_test_file(std::path::Path::new(&location.file_name)) {
            continue;
        }
        reporter.push(Diagnostic::error(
            code,
            function.span,
            format!(
                "function `{}` is tagged `#[{attribute}]` but `{}` is not a `_test.paco` file",
                function.name, location.file_name
            ),
        ));
    }
}

/// A `stdlib/core` file is part of the prelude, so it is checked as the merged
/// prelude module rather than alongside a second copy of itself.
fn is_prelude_file(file: &std::path::Path) -> bool {
    let (Ok(file), Ok(core_dir)) = (file.canonicalize(), stdlib_root().join("core").canonicalize()) else {
        return false;
    };
    file.parent() == Some(core_dir.as_path())
}

/// Writes the value of each constant that an array length names.
fn resolve_array_lengths(module: &mut Module, discovered: &mut [DiscoveredFile]) {
    paco_syntax::lengths::resolve(module);
    discovered.iter_mut().for_each(|file| paco_syntax::lengths::resolve(&mut file.module));
}

fn load_prelude(sources: &mut SourceMap) -> Result<Option<Module>, String> {
    load_prelude_from(&stdlib_root(), sources)
}

fn load_prelude_from(std_root: &std::path::Path, sources: &mut SourceMap) -> Result<Option<Module>, String> {
    let core_dir = std_root.join("core");
    if !core_dir.is_dir() {
        return Ok(None);
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(&core_dir)
        .map_err(|error| format!("failed to read `{}`: {error}", core_dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "paco"))
        .filter(|path| !is_test_file(path))
        .collect();
    entries.sort();

    let mut merged_items = Vec::new();
    let mut reporter = Reporter::new();
    for path in entries {
        let source = match analysis::read_source(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("failed to read `{}`: {error}", path.display())),
        };
        let ParsedFile { module, .. } = parse_source(&path, source, sources, &mut reporter)?;
        merged_items.extend(module.items);
    }

    Ok(Some(Module { name: None, items: merged_items, span: paco_span::Span::new_root(0, 0) }))
}

/// `binary` with `.<suffix>` after its whole name, so that no file a build
/// writes next to it is the executable or a file that only shares its stem.
fn beside(binary: &std::path::Path, suffix: &str) -> PathBuf {
    let mut path = binary.as_os_str().to_owned();
    path.push(".");
    path.push(suffix);
    PathBuf::from(path)
}

/// Every path `paco build` writes for the executable `binary`, the last of them.
fn build_outputs(binary: &std::path::Path) -> [PathBuf; 4] {
    [beside(binary, "o"), beside(binary, "llvm.o"), cache::debug_file(binary), binary.to_path_buf()]
}

/// Whether `path` ends as the files that a build writes beside an executable do,
/// so that a build could take it for one of them. Some filesystems take `tool.O`
/// for `tool.o`.
fn ends_as_a_sidecar(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|extension| ["o", "dwarf"].iter().any(|ending| extension.eq_ignore_ascii_case(ending)))
}

/// The executable of `file` when `-o` names none. The files next to a
/// `paco.mod` are one program, which its module names; any other program is
/// named by its file.
fn default_executable(file: &std::path::Path) -> PathBuf {
    let manifest = file.parent().unwrap_or(std::path::Path::new("")).join("paco.mod");
    // A broken `paco.mod` is the build's to report.
    let name = manifest::Manifest::read(&manifest)
        .ok()
        .and_then(|manifest| manifest.module.rsplit('/').next().map(str::to_string))
        // What `paco mod init` takes, so a name can't leave the directory.
        .filter(|name| name.split('.').all(is_identifier));
    match name {
        Some(name) => file.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        None => file.with_extension(std::env::consts::EXE_EXTENSION),
    }
}

/// Whether `path` is there and is not something a build made, so `paco build`
/// must not replace it and `paco clean` must not delete it.
fn is_not_an_executable(path: &std::path::Path) -> bool {
    // ELF, the two Mach-O forms a target of ours has, a universal binary and PE.
    const STARTS: [&[u8]; 5] =
        [b"\x7fELF", &[0xcf, 0xfa, 0xed, 0xfe], &[0xce, 0xfa, 0xed, 0xfe], &[0xca, 0xfe, 0xba, 0xbe], b"MZ"];
    let Ok(metadata) = fs::metadata(path) else { return false };
    // A directory, a pipe or a device is no program, and opening a pipe waits for a writer.
    if !metadata.is_file() {
        return true;
    }
    let mut start = Vec::new();
    // A file that can't be read may be anything, and an empty one has nothing to lose.
    match fs::File::open(path).and_then(|file| file.take(64).read_to_end(&mut start)) {
        Ok(_) => {
            // The header of a program has zero bytes, which text that begins the same way doesn't.
            let program = start.contains(&0) && STARTS.iter().any(|magic| start.starts_with(magic));
            !start.is_empty() && !program
        }
        Err(_) => true,
    }
}

/// Whether both paths reach one existing file, whatever they are spelled like.
fn is_same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn build_file(file: PathBuf, output: Option<PathBuf>, options: BuildOptions) -> Result<DriverOutput, String> {
    let output = output.unwrap_or_else(|| default_executable(&file));
    // The objects of a build end in `.o`, and how many there are is only known later.
    if file.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("o")) {
        return Err(format!(
            "`paco build` writes objects ending in `.o`, and could write over the source `{}`; \
             rename it to end in `.paco`",
            file.display()
        ));
    }
    // Before the checks below: `new/../main.paco` names the source only once `new` exists.
    if let Some(dir) = output.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|error| format!("failed to create `{}`: {error}", dir.display()))?;
    }
    if build_outputs(&output).iter().any(|path| is_same_file(path, &file)) {
        return Err(format!(
            "`paco build` would write over the source `{}`; rename it to end in `.paco`, \
             or choose another executable with `-o`",
            file.display()
        ));
    }
    // A later build of another name would replace or delete an executable named like that.
    if ends_as_a_sidecar(&output) {
        return Err(format!(
            "`paco build` writes files ending in `.o` and `.dwarf` beside an executable, so the executable \
             can't end in either: `{}`; choose another name with `-o`",
            output.display()
        ));
    }
    if is_not_an_executable(&output) {
        let what = if output.is_dir() { "is a directory" } else { "is not an executable" };
        return Err(format!(
            "`{}` {what}, so `paco build` does not write over it; choose another executable with `-o`",
            output.display()
        ));
    }
    let key = build_key(&options);
    let plan_key = key.clone();
    let built = reported(
        &file,
        || {
            // The same build to another file still has that file to write.
            let mut key = key;
            key.settings.push(format!("output {:?}", absolute(&output)));
            key
        },
        || {
            let compiled = compile_again(&file, &options, &output, build_cache().as_ref(), &plan_key);
            let Compilation { stdout, stderr, mut inputs, links_more } = match compiled {
                Ok(compilation) => compilation,
                Err(error) => return (Err(error), Vec::new()),
            };
            match fs::read(&output) {
                Ok(binary) if !links_more => inputs.push(cache::Input::file(absolute(&output), &binary)),
                _ => inputs.clear(),
            }
            let debug = cache::debug_file(&output);
            if !inputs.is_empty()
                && let Ok(contents) = fs::read(&debug)
            {
                inputs.push(cache::Input::file(absolute(&debug), &contents));
            }
            (Ok(DriverOutput { stdout, stderr }), inputs)
        },
    )?;
    json::result("artifact", absolute(&output).display().to_string());
    Ok(built)
}

fn absolute(path: &std::path::Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Everything besides source files that decides what `paco build` makes and says.
fn build_key(options: &BuildOptions) -> cache::Key {
    let BuildOptions { release, symbols, target, backend, link, sysroot, search_dirs, extra_objects } = options;
    let mut key = debug_key(&compiler_identity(), *backend);
    key.settings
        .push(format!("build {release} {symbols} {target:?} {link:?} {sysroot:?} {search_dirs:?} {extra_objects:?}"));
    if let Some(target) = target {
        ["", "-musl", "-gnu"].iter().for_each(|libc| key.settings.push(runtime_stamp(&format!("{target}{libc}"))));
    }
    key.settings.extend(["CC", "LIBRARY_PATH", "SDKROOT", "DEVELOPER_DIR", "LIB"].map(environment));
    key.settings.extend(front_end_settings());
    key
}

fn environment(name: &str) -> String {
    format!("{name}={:?}", std::env::var_os(name))
}

/// Where the files of a program are looked for, and as which version.
fn source_settings() -> Vec<String> {
    vec![
        format!("stdlib={}", stdlib_root().display()),
        format!("packages={:?}", pkg_cache::pkg_cache_root(|name| std::env::var_os(name))),
        environment("PACO_VERSION_OVERRIDE"),
    ]
}

/// What the front end's result depends on besides the files it reads.
fn front_end_settings() -> Vec<String> {
    let mut settings = source_settings();
    settings.push(format!("json={} deny-warnings={}", json::active(), DENY_WARNINGS.get()));
    settings
}

/// The runtime archive a build for `target` links, and which version of it.
fn runtime_stamp(target: &str) -> String {
    let archive =
        paco_link::toolchain::Toolchain::locate().component(target, paco_link::toolchain::RUNTIME_ARCHIVE).ok();
    let stamp = archive.as_ref().and_then(|path| fs::metadata(path).ok()).map(|metadata| {
        (metadata.len(), metadata.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()))
    });
    format!("{target}={archive:?}:{stamp:?}")
}

/// The executable that compiles: `paco-compile`, next to the `paco`
/// launcher.
pub const COMPILER_EXE: &str = "paco-compile";

/// What identifies this compiler build in cache keys: its version and the
/// compiling executable's path, size and modification time.
pub fn compiler_identity() -> String {
    let exe = std::env::current_exe().ok().map(|exe| {
        let compiler = exe.with_file_name(COMPILER_EXE);
        if compiler.is_file() { compiler } else { exe }
    });
    let stamp = exe.as_ref().and_then(|exe| fs::metadata(exe).ok()).map(|metadata| {
        let modified = metadata.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
        format!("{}:{}", metadata.len(), modified.map_or(0, |time| time.as_nanos()))
    });
    format!(
        "{} {} {}",
        env!("CARGO_PKG_VERSION"),
        exe.map(|exe| exe.display().to_string()).unwrap_or_default(),
        stamp.unwrap_or_default()
    )
}

/// Everything besides source files that decides what a debug build for the
/// host by `backend` makes.
fn debug_key(compiler: &str, backend: BackendChoice) -> cache::Key {
    let host = paco_link::host_triple();
    let mut settings = vec![
        format!("debug {backend:?}"),
        host.to_string(),
        format!("sysroot={:?}", std::env::var_os("PACO_SYSROOT")),
        format!("sanitize={:?}", std::env::var_os("PACO_SANITIZE")),
        format!("system-alloc={:?}", std::env::var_os("PACO_SYSTEM_ALLOC")),
        format!("stdlib={}", stdlib_root().display()),
    ];
    for target in [host.replace("-gnu", "-musl"), host.replace("-musl", "-gnu")] {
        settings.push(runtime_stamp(&target));
    }
    if DENY_WARNINGS.get() {
        settings.push("deny-warnings".to_string());
    }
    cache::Key { compiler: compiler.to_string(), settings }
}

/// The binary `paco run` executes for `file`: from `cache` when nothing it
/// was built from changed, otherwise built (Cranelift, debug) and cached.
pub fn build_cached(file: &std::path::Path, cache: &cache::Cache, compiler: &str) -> Result<cache::Entry, String> {
    listed(build_unlisted(file, cache, compiler)?)
}

fn listed((entry, unlisted): (cache::Entry, Option<cache::Unlisted>)) -> Result<cache::Entry, String> {
    unlisted.map_or(Ok(()), |unlisted| unlisted.list())?;
    Ok(entry)
}

/// [`build_cached`], with what is left to do for other commands to find a
/// program built now.
fn build_unlisted(
    file: &std::path::Path,
    cache: &cache::Cache,
    compiler: &str,
) -> Result<(cache::Entry, Option<cache::Unlisted>), String> {
    let backend = BackendChoice::Cranelift;
    cached(file, cache, &debug_key(compiler, backend), |output| {
        deep_stack::with_deep_stack(|| {
            compile_again(file, &debug_options(backend), output, Some(cache), &debug_key(compiler, backend))
        })?
    })
}

fn debug_options(backend: BackendChoice) -> BuildOptions {
    BuildOptions {
        release: false,
        symbols: false,
        target: None,
        backend,
        link: None,
        sysroot: std::env::var_os("PACO_SYSROOT").map(PathBuf::from),
        search_dirs: Vec::new(),
        extra_objects: Vec::new(),
    }
}

/// The binary of `file` under `key`, made by `build` at the path it is
/// given when `cache` has none that is up to date.
fn cached(
    file: &std::path::Path,
    cache: &cache::Cache,
    key: &cache::Key,
    build: impl FnOnce(&std::path::Path) -> Result<Compilation, String>,
) -> Result<(cache::Entry, Option<cache::Unlisted>), String> {
    if let Some(entry) = cache.lookup(file, key) {
        return Ok((entry, None));
    }
    let scratch = cache.scratch()?;
    let output = scratch.join("program").with_extension(std::env::consts::EXE_EXTENSION);
    let entry = build(&output).and_then(|compilation| {
        cache.place(file, key, &output, compilation.inputs, &compilation.stdout, &compilation.stderr)
    });
    let _ = fs::remove_dir_all(&scratch);
    entry.map(|(entry, unlisted)| (entry, Some(unlisted)))
}

/// What a successful build printed at compile time and every source and
/// project file it read.
pub(crate) struct Compilation {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) inputs: Vec<cache::Input>,
    /// Whether it linked libraries or objects that aren't in `inputs`.
    pub(crate) links_more: bool,
}

thread_local! {
    static LINKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static GENERATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many programs this thread has linked.
pub fn link_count() -> usize {
    LINKS.with(std::cell::Cell::get)
}

/// How many groups of functions the last development build on this thread
/// generated code for, instead of taking it from the cache.
pub fn last_generated_groups() -> usize {
    GENERATED.with(std::cell::Cell::get)
}

/// [`compile`], which goes past the bodies that didn't change since the last
/// build of `file` with `key`.
fn compile_again(
    file: &std::path::Path,
    options: &BuildOptions,
    output: &std::path::Path,
    cache: Option<&cache::Cache>,
    key: &cache::Key,
) -> Result<Compilation, String> {
    let work = || compile(file, options.clone(), output);
    // Another backend makes one object of the whole program.
    let has_groups = options.backend == BackendChoice::Cranelift && !options.release;
    let Some(cache) = cache.filter(|_| has_groups) else { return work() };
    let mut key = key.clone();
    key.settings.push("plan".to_string());
    key.settings.extend(source_settings());
    bodies::building(cache, file, &key, output, work)
}

/// Builds `file` into the executable `output`; object files go next to it.
fn compile(file: &std::path::Path, options: BuildOptions, output: &std::path::Path) -> Result<Compilation, String> {
    let file = file.to_path_buf();
    let source = fs::read_to_string(&file).map_err(|error| format!("failed to read `{}`: {error}", file.display()))?;
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(file.display().to_string(), source);
    let source_ref = sources.source(file_id).unwrap_or("");
    let mut reporter = Reporter::new();

    let (tokens, _, bodies) = bodies::lex(&file, source_ref, file_id, &mut reporter);
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }
    let mut module = parse_unplaced(&tokens, &mut reporter).map_err(|_| emit(&reporter, &sources))?;
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }
    let heads = qualified_heads(&tokens, &module);
    bodies::note(&file, source_ref, &tokens, &bodies, &module);
    sources.place(place_module(&mut module));
    let (module, heads) = merge_project_siblings(&file, module, heads, &mut sources, &mut reporter)?;

    compile_parsed_module(module, heads, &file, sources, reporter, None, options, output)
}

/// Adds every file the build read to the inputs of its cache entry.
fn add_source_inputs(inputs: &mut Vec<cache::Input>, sources: &SourceMap) {
    for index in 0.. {
        let id = paco_span::FileId::new(index);
        let (Some(name), Some(text)) = (sources.file_name(id), sources.source(id)) else { break };
        if name == TEST_MAIN_FILE || name == BENCHER_FILE {
            continue;
        }
        let path = fs::canonicalize(name).unwrap_or_else(|_| PathBuf::from(name));
        // A file added next to it can join its module (spec §13), so its directory's listing is an input too.
        if let Some(dir) = path.parent().filter(|dir| dir.is_dir())
            && !inputs.iter().any(|input| input.path == dir)
        {
            inputs.push(cache::Input::directory(dir.to_path_buf()));
        }
        if !inputs.iter().any(|input| input.path == path) {
            inputs.push(cache::Input::file(path, text.as_bytes()));
        }
    }
}

fn shape_for_codegen(bodies: &mut [(String, paco_mir::Body)], layouts: &paco_mir::TypeLayouts<'_>) {
    paco_mir::share_exits(bodies, layouts);
    paco_mir::forward_moves(bodies);
}

/// Runs the resolve → prelude → lower → codegen → link pipeline `compile`
/// runs, against an already-built `module` instead of one read fresh from
/// a single file on disk — `compile`'s own analogue of how
/// `check_program_at` splits into `check_parsed_module` (mirrored closely,
/// per `paco test`'s dispatch: this is the piece that lets a
/// driver-synthesized module, e.g. a colocated `_test.paco` file's items
/// merged into its production module via `merge_test_items` plus a
/// synthesized `main`, go all the way through codegen and linking, not
/// just the check pipeline). `file` still anchors error locations and,
/// absent `use_resolution_dir`, `use` resolution; `paco test` passes the
/// project's directory for a file under `tests/`.
#[allow(clippy::too_many_arguments)]
fn compile_parsed_module(
    mut module: Module,
    qualified_heads: Vec<(String, Span)>,
    file: &std::path::Path,
    mut sources: SourceMap,
    mut reporter: Reporter,
    use_resolution_dir: Option<PathBuf>,
    options: BuildOptions,
    output: &std::path::Path,
) -> Result<Compilation, String> {
    let BuildOptions { release, symbols, target: requested_target, backend, link, sysroot, search_dirs, extra_objects } =
        options;
    let profile = if release { paco_mir::Profile::Release } else { paco_mir::Profile::Debug };

    let entry_dir =
        use_resolution_dir.unwrap_or_else(|| file.parent().unwrap_or(std::path::Path::new(".")).to_path_buf());
    // Hashed before they are read, so an edit during the build makes the entry stale.
    let (project, mut inputs) = load_project(&entry_dir);
    check_compiler_version(project.as_ref())?;
    let (mut discovered, uses) =
        discover_program(&entry_dir, &module, &qualified_heads, project.as_ref(), &mut sources, &mut reporter)?;
    let prelude = load_prelude(&mut sources)?;
    inputs.push(cache::Input::directory(stdlib_root().join("core")));
    if !can_check_without_bodies(&module, &discovered, prelude.as_ref(), &inputs) {
        return Err(String::new());
    }
    resolve_array_lengths(&mut module, &mut discovered);
    reporter.write_names(unique_names(&mut module, &uses, &mut discovered, prelude.as_ref()));
    let mut comptime_output = lowering::ComptimeOutput::default();
    expand_imported_derives(&mut discovered, prelude.as_ref(), &mut reporter, &mut comptime_output)
        .map_err(|_| emit_with_hints(&mut reporter, &sources))?;
    let mut imports = visible_imports(&module, &discovered);
    if let Some(prelude_module) = &prelude {
        imports.push((String::new(), prelude_module));
    }
    let derived = derived_items(&module, &imports, &mut reporter, &mut comptime_output).map_err(|_| {
        apply_tensor_missing_library_hint(&mut reporter, project.as_ref());
        emit_with_hints(&mut reporter, &sources)
    })?;
    module.items.extend(derived);
    let checked = run_check_pipeline(&module, &imports, &mut reporter);
    apply_tensor_missing_library_hint(&mut reporter, project.as_ref());
    let checked = checked.map_err(|_| emit_with_hints(&mut reporter, &sources))?;

    require_main(&module, &mut reporter, &sources)?;
    let (link_mode, triple) =
        resolve_link_target(&module, &discovered, requested_target.as_deref(), link, &sources, &mut reporter)?;

    let mut layout_imports = imports.clone();
    layout_imports.extend(discovered.iter().map(|file| (file.qualifier.clone(), &file.module)));
    let mut layouts = paco_mir::TypeLayouts::from_module_with_imports(&module, &layout_imports);
    let mut externs = program_extern_signatures(&module, &discovered, &layouts);
    let checked = check_modules(&module, checked, imports, &discovered, prelude.as_ref(), &mut reporter)
        .map_err(|()| emit_with_hints(&mut reporter, &sources))?;
    let mut module_contexts = module_contexts(checked, &discovered);
    if release {
        refuse_todos(&mut reporter, &sources)?;
    }
    label_origins(&mut module_contexts, &sources);
    layouts.set_impls(module_contexts[0].registry.shared_impls());
    let modules = every_module(&module, &discovered, prelude.as_ref());
    let last = bodies::plan();
    let lowered = match last.as_ref().and_then(|(kept, changed)| Some((kept.plan()?, changed))) {
        Some((plan, changed)) => {
            reject_warnings(&reporter, &sources)?;
            part::lower(&module_contexts, &layouts, &externs, &modules, &sources, plan, changed).map_err(|missing| {
                bodies::start_again(&missing);
                String::new()
            })?
        }
        None => lowering::lower_evaluating_comptime(
            &module_contexts,
            &layouts,
            &externs,
            &modules,
            &sources,
            profile,
            &mut reporter,
            &mut comptime_output,
        )
        .map_err(|_| emit(&reporter, &sources))?,
    };
    reject_warnings(&reporter, &sources)?;
    let lowering::Lowered { mut bodies, differentiated, outline } = lowered;
    if differentiated {
        externs.extend(paco_mir::autodiff::runtime_externs());
    }
    prepare_bodies(&mut bodies, &mut externs, &layouts, outline.as_ref());

    let target = paco_mir::Target { triple: Some(triple.clone()), profile };
    let last = last.as_ref().and_then(|(kept, _)| kept.plan());
    let program = CodeInput { layouts: &layouts, sources: &sources, bodies: &bodies, target: &target, output };
    let objects = write_object_files(backend, &externs, &program, outline, last)?;

    let link_request = collect_link_request(&modules, search_dirs);
    let links_more =
        !(link_request.libraries.is_empty() && link_request.search_dirs.is_empty() && extra_objects.is_empty());
    link_objects(
        &objects,
        &paco_link::LinkRequest {
            objects: &objects.all,
            extra_objects: &extra_objects,
            output,
            mode: link_mode,
            extra_libs: &link_request.libraries,
            extra_search_dirs: &link_request.search_dirs,
            target: &triple,
            sysroot: sysroot.as_deref(),
            debug: profile == paco_mir::Profile::Debug && objects.lines.is_none(),
            strip: strip_of(release, symbols),
        },
    )?;

    add_source_inputs(&mut inputs, &sources);
    // A successful build still runs `emit()` when there are warnings (e.g.
    // the moved-`stdlib`-module deprecation, task 4.1) — otherwise nothing
    // would ever surface a warning that did not also fail the build.
    let stderr = if reporter.diagnostics().is_empty() { comptime_output.stderr } else { emit(&reporter, &sources) };
    Ok(Compilation { stdout: comptime_output.stdout, stderr, inputs, links_more })
}

fn strip_of(release: bool, symbols: bool) -> paco_link::Strip {
    match (release, symbols) {
        (false, _) => paco_link::Strip::None,
        (true, true) => paco_link::Strip::Debug,
        (true, false) => paco_link::Strip::All,
    }
}

/// Links the program, writes its lines when no object has them, and removes the
/// objects that aren't in the cache.
fn link_objects(objects: &ObjectFiles<'_>, request: &paco_link::LinkRequest<'_>) -> Result<(), String> {
    let result = paco_link::link_program(request)
        .map_err(|error| if error.starts_with("error[") { error } else { format!("link error: {error}") });
    for path in &objects.temporary {
        let _ = fs::remove_file(path);
    }
    result?;
    if let Some(lines) = &objects.lines {
        let failed = |error: std::io::Error| format!("failed to write debug info: {error}");
        let lines = lines.write(&fs::read(request.output).map_err(failed)?)?;
        fs::write(cache::debug_file(request.output), lines).map_err(failed)?;
    }
    LINKS.with(|links| links.set(links.get() + 1));
    Ok(())
}

/// The passes over the whole program before its code is generated.
fn prepare_bodies(
    bodies: &mut [(String, paco_mir::Body)],
    externs: &mut [paco_codegen_cranelift::Extern],
    layouts: &paco_mir::TypeLayouts<'_>,
    outline: Option<&plan::Outline>,
) {
    paco_mir::lower_c_abi(bodies, externs, layouts);
    shape_for_codegen(bodies, layouts);
    // `part` has named them.
    if outline.is_none_or(|outline| outline.affected.is_none()) {
        paco_mir::name_outlined(bodies);
    }
}

fn resolve_link_target(
    module: &Module,
    discovered: &[DiscoveredFile],
    requested_target: Option<&str>,
    link: Option<LinkChoice>,
    sources: &SourceMap,
    reporter: &mut Reporter,
) -> Result<(paco_link::LinkMode, String), String> {
    let first_extern = std::iter::once(module)
        .chain(discovered.iter().map(|discovered_file| &discovered_file.module))
        .flat_map(|module| &module.items)
        .find_map(|item| match item {
            Item::Extern(block) => Some(block.span),
            _ => None,
        });
    let sanitized = std::env::var_os("PACO_SANITIZE").is_some_and(|name| !name.is_empty());
    let link = if sanitized { Some(LinkChoice::Dynamic) } else { link };
    let (link_mode, triple) = resolve_target(requested_target, link, first_extern.is_some());
    if let (paco_link::LinkMode::Static, Some(span)) = (link_mode, first_extern) {
        reporter.push(Diagnostic::error(
            "PACO-E0804",
            span,
            format!(
                "`extern` blocks need dynamic linking against the target's C libraries, but `{triple}` is a static build; \
                 use `--link dynamic` or a `-gnu` target"
            ),
        ));
        return Err(emit(reporter, sources));
    }
    Ok((link_mode, triple))
}

/// The object files of a program, in the order they are linked in.
#[derive(Default)]
struct ObjectFiles<'a> {
    all: Vec<PathBuf>,
    /// The ones that aren't in the cache, to remove after linking.
    temporary: Vec<PathBuf>,
    /// The lines to write next to the binary, when no object has them.
    lines: Option<paco_codegen_cranelift::Lines<'a>>,
}

impl ObjectFiles<'_> {
    fn write(&mut self, path: PathBuf, bytes: &[u8]) -> Result<(), String> {
        fs::write(&path, bytes).map_err(|error| format!("failed to write object file: {error}"))?;
        self.all.push(path.clone());
        self.temporary.push(path);
        Ok(())
    }
}

/// What code is generated from.
struct CodeInput<'a> {
    layouts: &'a paco_mir::TypeLayouts<'a>,
    sources: &'a SourceMap,
    bodies: &'a [(String, paco_mir::Body)],
    target: &'a paco_mir::Target,
    output: &'a std::path::Path,
}

fn write_object_files<'a>(
    backend: BackendChoice,
    externs: &'a [paco_codegen_cranelift::Extern],
    program: &CodeInput<'a>,
    outline: Option<plan::Outline>,
    last: Option<&plan::Plan>,
) -> Result<ObjectFiles<'a>, String> {
    if backend == BackendChoice::Cranelift {
        return write_groups(externs, program, outline, last);
    }
    let object = llvm_object(externs.to_vec(), program.layouts, program.sources, program.bodies, program.target);
    let mut files = ObjectFiles::default();
    files.write(beside(program.output, "o"), &object.map_err(|error| format!("codegen error: {error}"))?)?;
    Ok(files)
}

type CachedGroup = (cache::Object, Vec<paco_codegen_cranelift::FunctionCode>);

/// The code of a group from the cache, when it has `functions` functions.
fn cached_group(cache: Option<&cache::Cache>, key: u128, functions: usize) -> Option<CachedGroup> {
    let object = cache?.object(key)?;
    let code = paco_codegen_cranelift::FunctionCode::decode(&object.info)?;
    (code.len() == functions).then_some((object, code))
}

/// Generates the groups of the program that aren't in the cache, and the
/// object with the positions of all of them. `outline` is what the program is
/// made of, for the next build, and says when `program` has only a part of it.
fn write_groups<'a>(
    externs: &'a [paco_codegen_cranelift::Extern],
    program: &CodeInput<'a>,
    mut outline: Option<plan::Outline>,
    last: Option<&plan::Plan>,
) -> Result<ObjectFiles<'a>, String> {
    let failed = |error: String| format!("codegen error: {error}");
    let CodeInput { layouts, sources, bodies, target, output } = *program;
    let cache = build_cache();
    let affected = outline.as_mut().and_then(|outline| outline.affected.take());
    let mut plan = outline.and_then(|outline| plan::Plan::new(outline, bodies, last, sources));
    let part = match (&affected, &plan) {
        (Some(groups), Some(plan)) => Some(paco_codegen_cranelift::Part { count: plan.count, groups }),
        (Some(_), None) => return Err(build_every_body()),
        (None, _) => None,
    };
    let groups =
        paco_codegen_cranelift::Groups::new(bodies, externs, layouts, sources, target, &compiler_identity(), part)
            .map_err(failed)?;
    let mut files = ObjectFiles::default();
    let mut functions = BTreeMap::new();
    let mut keys = BTreeMap::new();
    let mut missing = Vec::new();
    for group in 0..groups.len() {
        let key = groups.key(group);
        keys.insert(groups.number(group), key);
        match cached_group(cache.as_ref(), key, groups.functions(group).len()) {
            Some((object, code)) if !verifies_cache() => {
                functions.insert(groups.number(group), (GroupObject::Cached(object.path), code));
            }
            cached => missing.push((group, cached)),
        }
    }
    let generated = missing.len();
    for (group, code) in generate_groups(&groups, &missing, cache.as_ref(), layouts, sources) {
        functions.insert(groups.number(group), code.map_err(failed)?);
    }
    if let (Some(affected), Some(plan), Some(last)) = (&affected, &plan, last) {
        for (group, symbols) in plan.groups() {
            if affected.contains(&group) {
                continue;
            }
            let key = last.keys.get(&group).copied();
            let cached = key.and_then(|key| Some((key, cached_group(cache.as_ref(), key, symbols.len())?)));
            let Some((key, (object, code))) = cached else { return Err(build_every_body()) };
            keys.insert(group, key);
            functions.insert(group, (GroupObject::Cached(object.path), code));
        }
    }
    GENERATED.with(|count| count.set(generated));
    let positions = match &plan {
        Some(plan) => write_positions(&groups, plan, &functions),
        None => {
            let bodies = (0..groups.len()).flat_map(|group| groups.functions(group));
            let positions: Vec<_> = bodies.map(|(name, body)| (name.as_str(), paco_mir::Positions::of(body))).collect();
            let code = functions.values().flat_map(|(_, code)| code);
            let placed: Vec<_> =
                positions.iter().zip(code).map(|((name, positions), code)| (*name, positions.spans(), code)).collect();
            positions_of(&groups, &placed)
        }
    };
    for (group, (object, _)) in functions {
        match object {
            GroupObject::Cached(path) => files.all.push(path),
            GroupObject::New(bytes) => files.write(beside(output, &format!("{group}.o")), &bytes)?,
        }
    }
    let (positions, lines) = positions.map_err(failed)?;
    files.write(beside(output, "o"), &positions)?;
    files.lines = lines;
    if let Some(cache) = &cache
        && generated > 0
    {
        cache.prune_if_due();
    }
    if let Some(mut plan) = plan.take() {
        plan.keys = keys;
        bodies::keep(plan);
    }
    Ok(files)
}

/// Starts the build again with nothing from the last one.
fn build_every_body() -> String {
    bodies::start_again(&HashSet::new());
    String::new()
}

/// The object file of a group.
enum GroupObject {
    Cached(PathBuf),
    /// One that the cache couldn't store.
    New(Vec<u8>),
}

type GroupCode = (GroupObject, Vec<paco_codegen_cranelift::FunctionCode>);

/// The stack of a thread that generates code. The deepest program needs 21 MiB
/// for the whole build in an unoptimised compiler.
const GENERATOR_STACK_SIZE: usize = 32 << 20;

/// The code of the groups in `missing`, in their order, from as many threads
/// as there are cores. This one works too, so one group starts no other.
fn generate_groups(
    groups: &paco_codegen_cranelift::Groups<'_>,
    missing: &[(usize, Option<CachedGroup>)],
    cache: Option<&cache::Cache>,
    layouts: &paco_mir::TypeLayouts<'_>,
    sources: &SourceMap,
) -> Vec<(usize, Result<GroupCode, String>)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = |layouts: &paco_mir::TypeLayouts<'_>| {
        let locator = paco_mir::SourceLocator::new(sources);
        let mut done = Vec::new();
        while let Some((group, cached)) = missing.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            let code = groups.generate(*group, layouts, &locator);
            done.push((*group, code.and_then(|code| store_group(groups, *group, code, cached.as_ref(), cache))));
        }
        done
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(missing.len());
    let mut done = std::thread::scope(|scope| {
        let start = |_| {
            let (work, layouts) = (&work, layouts.clone());
            let builder = std::thread::Builder::new().name("paco".to_string()).stack_size(GENERATOR_STACK_SIZE);
            // With no room for one more thread, the others do its work.
            builder.spawn_scoped(scope, move || work(&layouts)).ok()
        };
        let others: Vec<_> = (1..threads).filter_map(start).collect();
        let mut done = work(layouts);
        for other in others {
            done.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        done
    });
    done.sort_by_key(|(group, _)| *group);
    done
}

/// Stores the code of `group` in `cache`. `cached` is what was there, which has
/// to be the same.
fn store_group(
    groups: &paco_codegen_cranelift::Groups<'_>,
    group: usize,
    code: paco_codegen_cranelift::Code,
    cached: Option<&CachedGroup>,
    cache: Option<&cache::Cache>,
) -> Result<GroupCode, String> {
    if let Some((object, functions)) = cached
        && (object.bytes != code.object || *functions != code.functions)
    {
        let names: Vec<_> = groups.functions(group).map(|(name, _)| name.as_str()).collect();
        return Err(format!(
            "the build cache has other code than a clean build for one of these functions: {}\n\
             this is a bug in paco; `paco clean --cache` removes the wrong code",
            names.join(", ")
        ));
    }
    let info = paco_codegen_cranelift::FunctionCode::encode(&code.functions);
    let object = match cache.and_then(|cache| cache.store_object(groups.key(group), &code.object, &info).ok()) {
        Some(path) => GroupObject::Cached(path),
        None => GroupObject::New(code.object),
    };
    Ok((object, code.functions))
}

/// The object with the positions of a program, and the lines it can't have.
type PositionsCode<'a> = (Vec<u8>, Option<paco_codegen_cranelift::Lines<'a>>);

fn positions_of<'a>(
    groups: &paco_codegen_cranelift::Groups<'a>,
    functions: &[paco_codegen_cranelift::Placed<'_>],
) -> Result<PositionsCode<'a>, String> {
    Ok((groups.positions(functions)?, groups.lines(functions)))
}

/// The positions of the functions of `plan`.
fn write_positions<'a>(
    groups: &paco_codegen_cranelift::Groups<'a>,
    plan: &plan::Plan,
    functions: &BTreeMap<u32, GroupCode>,
) -> Result<PositionsCode<'a>, String> {
    let symbols = plan.groups();
    let placed: Vec<_> = symbols
        .iter()
        .filter_map(|(group, symbols)| Some(symbols.iter().zip(&functions.get(group)?.1)))
        .flatten()
        .map(|(symbol, code)| (symbol.name.as_str(), symbol.spans.as_slice(), code))
        .collect();
    positions_of(groups, &placed)
}

/// Gives every dimension name the `file:line` a run-time `DimError` names.
fn label_origins(contexts: &mut [ModuleContext<'_>], sources: &SourceMap) {
    for context in contexts {
        context.typed.label_origins(|span| {
            sources
                .location(span)
                .map(|location| format!("{}:{}", location.file_name, location.start.line))
                .unwrap_or_default()
        });
    }
}

/// A module that passed the type and borrow checks.
struct Checked<'a> {
    module: &'a Module,
    imports: Vec<(String, &'a Module)>,
    typed: paco_types::TypedModule<'a>,
    drops: paco_borrow::DropPlan<'a>,
}

/// Type- and borrow-checks every discovered module and the prelude. The result
/// has the entry module, which is `checked`, before them.
fn check_modules<'a>(
    module: &'a Module,
    (typed, drops): CheckedModule<'a>,
    imports: Vec<(String, &'a Module)>,
    discovered: &'a [DiscoveredFile],
    prelude: Option<&'a Module>,
    reporter: &mut Reporter,
) -> Result<Vec<Checked<'a>>, ()> {
    let mut checked = vec![Checked { module, imports, typed, drops }];
    for discovered_file in discovered {
        let module = &discovered_file.module;
        let mut imports = visible_imports(module, discovered);
        if discovered_file.qualifier != "core"
            && let Some(prelude_module) = prelude
        {
            imports.push((String::new(), prelude_module));
        }
        let (typed, drops) = check_module(module, &imports, reporter).map_err(|_| ())?;
        checked.push(Checked { module, imports, typed, drops });
    }
    if !discovered.iter().any(|discovered_file| discovered_file.qualifier == "core")
        && let Some(module) = prelude
    {
        let (typed, drops) = check_prelude_module(module, reporter)?;
        checked.push(Checked { module, imports: Vec::new(), typed, drops });
    }
    let tasks: Vec<_> = checked
        .iter()
        .map(|checked| paco_borrow::TaskModule {
            module: checked.module,
            imports: checked.imports.clone(),
            tasks: checked.drops.tasks(),
        })
        .collect();
    let links = paco_borrow::check_task_needs(&tasks, reporter);
    if !bodies::checked(&links, reporter) || reporter.has_errors() { Err(()) } else { Ok(checked) }
}

/// What lowering needs to know about each module that [`check_modules`] gives.
fn module_contexts<'a>(checked: Vec<Checked<'a>>, discovered: &[DiscoveredFile]) -> Vec<ModuleContext<'a>> {
    let entry = checked[0].module;
    let root_symbol = entry.name.as_ref().map_or_else(|| "root".to_string(), |decl| decl.name.clone());
    let others = discovered.iter().map(|file| (&file.module, file.qualifier.as_str()));
    let global_symbols = paco_mir::program_symbols((entry, &root_symbol), others);
    // The prelude comes last, and is the one that no file was discovered for.
    let places = std::iter::once((String::new(), root_symbol, false))
        .chain(discovered.iter().map(|file| (file.qualifier.clone(), file.qualifier.clone(), file.is_std)))
        .chain(std::iter::once((String::new(), "core".to_string(), true)));
    let mut contexts: Vec<_> = checked
        .into_iter()
        .zip(places)
        .map(|(Checked { module, imports, typed, drops }, (qualifier, symbol_prefix, is_std))| {
            let registry = paco_mir::TypeRegistry::from_module_with_imports(module, &imports)
                .with_own_qualifier(&symbol_prefix)
                .with_global_symbols(global_symbols.clone());
            ModuleContext { module, qualifier, symbol_prefix, typed, registry, drops, is_std }
        })
        .collect();
    share_impls(&mut contexts);
    contexts
}

/// Lets every module's lowering reach the qualified blocks of all of them.
fn share_impls(contexts: &mut [ModuleContext<'_>]) {
    let modules: Vec<_> = contexts.iter().map(|context| (&context.typed, context.symbol_prefix.as_str())).collect();
    let impls = std::sync::Arc::new(paco_mir::ImplTable::new(&modules));
    for context in contexts {
        context.registry.set_impls(impls.clone());
    }
}

#[cfg(feature = "llvm")]
fn llvm_object(
    externs: Vec<(String, Vec<paco_types::Type>, paco_types::Type)>,
    layouts: &paco_mir::TypeLayouts<'_>,
    sources: &SourceMap,
    bodies: &[(String, paco_mir::Body)],
    target: &paco_mir::Target,
) -> Result<paco_mir::ObjectFile, String> {
    use paco_mir::Backend;
    let mut backend = paco_codegen_llvm::LlvmBackend::new(externs, layouts).with_sources(sources);
    for (name, body) in bodies {
        backend.lower_body(name, body)?;
    }
    backend.finish(target)
}

/// What `paco build --release` prints on stderr in a paco built without the
/// LLVM backend.
pub const CRANELIFT_RELEASE_NOTE: &str =
    "note: this paco has no LLVM backend; the release binary is built with Cranelift\n";

#[cfg(not(feature = "llvm"))]
fn llvm_object(
    _externs: Vec<(String, Vec<paco_types::Type>, paco_types::Type)>,
    _layouts: &paco_mir::TypeLayouts<'_>,
    _sources: &SourceMap,
    _bodies: &[(String, paco_mir::Body)],
    _target: &paco_mir::Target,
) -> Result<paco_mir::ObjectFile, String> {
    Err("the LLVM backend (`paco build --release`) is not built in; `paco build --release --backend cranelift` \
         builds the release profile with Cranelift, without LLVM's optimizations, and a paco built from source with \
         LLVM 18.1 has the LLVM backend"
        .to_string())
}

/// What the check of a body depends on besides the program.
fn bodies_key() -> cache::Key {
    let settings = std::iter::once("bodies".to_string()).chain(source_settings()).collect();
    cache::Key { compiler: compiler_identity(), settings }
}

fn check_file(file: PathBuf) -> Result<DriverOutput, String> {
    let key = || {
        let settings = std::iter::once("check".to_string()).chain(front_end_settings()).collect();
        cache::Key { compiler: compiler_identity(), settings }
    };
    let name = file.clone();
    reported(&name, key, || {
        CHECKED_INPUTS.take();
        let check = || check_program(file.clone(), Through::Check).and_then(finish_check);
        let result = match build_cache() {
            Some(cache) => bodies::skipping(&cache, &file, &bodies_key(), check),
            None => check(),
        };
        (result, CHECKED_INPUTS.take())
    })
}

/// The name `check_source` and `lower_source` give the text. Its directory does
/// not exist, so the program can use the standard library and nothing else.
const SOURCE_NAME: &str = "/paco-source/source.paco";

/// `paco check` on text in memory, for the fuzz targets (`compiler/fuzz`): what
/// it printed, or the errors as text.
pub fn check_source(source: &str) -> Result<DriverOutput, String> {
    finish_check(check_text(source.to_string(), PathBuf::from(SOURCE_NAME), None, Through::Check)?)
}

/// `check_source`, then the lowering of the whole program to MIR as a build
/// does it, which also evaluates every constant.
pub fn lower_source(source: &str, profile: paco_mir::Profile) -> Result<DriverOutput, String> {
    finish_check(check_text(source.to_string(), PathBuf::from(SOURCE_NAME), None, Through::Mir(profile))?)
}

/// `lower_source` for a debug build, then the machine code of the whole
/// program, in memory.
///
/// # Panics
/// When Cranelift refuses the code generated for it, which is a bug of the
/// compiler and not of the program.
pub fn codegen_source(source: &str) -> Result<DriverOutput, String> {
    finish_check(check_text(source.to_string(), PathBuf::from(SOURCE_NAME), None, Through::Object)?)
}

/// How far the check of a program goes.
#[derive(Clone, Copy, PartialEq)]
enum Through {
    /// The type and borrow checks.
    Types,
    /// Also the compile-time code, when the program has any.
    Check,
    Mir(paco_mir::Profile),
    Object,
}

/// Whether the check of a program of `modules` lowers it.
fn lowers_in_check(modules: &[&Module]) -> bool {
    lowering::has_comptime(modules)
        || lowering::may_replace_view(modules)
        || lowering::has_packed(modules)
        || modules.iter().any(|module| find_grad_call(module).is_some())
}

/// Whether a check that skipped bodies can go on: not when something around them
/// changed, or runs the functions of the program or lowers them.
fn can_check_without_bodies(
    module: &Module,
    discovered: &[DiscoveredFile],
    prelude: Option<&Module>,
    project_files: &[cache::Input],
) -> bool {
    if !bodies::is_active() {
        return true;
    }
    let mut modules = vec![module];
    modules.extend(discovered.iter().map(|file| &file.module));
    modules.extend(prelude);
    let own = std::iter::once(module).chain(discovered.iter().filter(|file| !file.is_std).map(|file| &file.module));
    let derives = |item: &Item| matches!(item, Item::Fn(function) if has_attribute(function, "derivable"));
    if lowers_in_check(&modules) || own.flat_map(|module| &module.items).any(derives) {
        return !bodies::needs_every_body();
    }
    bodies::is_same(modules.into_iter(), project_files)
}

/// The output of a check that found no error.
fn finish_check(program: CheckedProgram) -> Result<DriverOutput, String> {
    let CheckedProgram { sources, reporter, output, .. } = program;
    reject_warnings(&reporter, &sources)?;
    let stderr = if reporter.diagnostics().is_empty() { output.stderr } else { emit(&reporter, &sources) };
    Ok(DriverOutput { stdout: output.stdout, stderr })
}

/// Evaluates the compile-time code of an analysed program when it has any, and
/// reports what is wrong with it.
fn evaluate_comptime(program: &mut CheckedProgram) -> Result<(), ()> {
    let CheckedProgram { sources, module, reporter, discovered, prelude, output } = program;
    let (module, discovered, prelude) = (&*module, &*discovered, prelude.as_ref());
    let modules = every_module(module, discovered, prelude);
    if !lowers_in_check(&modules) {
        return Ok(());
    }
    let mut imports = visible_imports(module, discovered);
    imports.extend(prelude.map(|prelude| (String::new(), prelude)));
    let checked = run_check_pipeline(module, &imports, reporter).map_err(|_| ())?;
    let checked = check_modules(module, checked, imports, discovered, prelude, reporter)?;
    lower_checked(checked, discovered, &modules, Through::Check, sources, reporter, output)
}

fn every_module<'a>(
    module: &'a Module,
    discovered: &'a [DiscoveredFile],
    prelude: Option<&'a Module>,
) -> Vec<&'a Module> {
    std::iter::once(module).chain(discovered.iter().map(|file| &file.module)).chain(prelude).collect()
}

/// Lowers a program that [`check_modules`] accepted, which evaluates its
/// compile-time code, and reports what is wrong with it.
fn lower_checked(
    checked: Vec<Checked<'_>>,
    discovered: &[DiscoveredFile],
    modules: &[&Module],
    through: Through,
    sources: &SourceMap,
    reporter: &mut Reporter,
    output: &mut lowering::ComptimeOutput,
) -> Result<(), ()> {
    if bodies::needs_every_body() {
        return Err(());
    }
    let module = checked[0].module;
    let mut layout_imports = checked[0].imports.clone();
    layout_imports.extend(discovered.iter().map(|file| (file.qualifier.clone(), &file.module)));
    let mut layouts = paco_mir::TypeLayouts::from_module_with_imports(module, &layout_imports);
    let mut externs = program_extern_signatures(module, discovered, &layouts);
    let mut contexts = module_contexts(checked, discovered);
    label_origins(&mut contexts, sources);
    layouts.set_impls(contexts[0].registry.shared_impls());
    let lowered = lowering::lower_evaluating_comptime(
        &contexts,
        &layouts,
        &externs,
        modules,
        sources,
        if let Through::Mir(profile) = through { profile } else { paco_mir::Profile::Debug },
        reporter,
        output,
    )?;
    if matches!(through, Through::Mir(_) | Through::Object) {
        let mut bodies = lowered.bodies;
        if lowered.differentiated {
            externs.extend(paco_mir::autodiff::runtime_externs());
        }
        prepare_bodies(&mut bodies, &mut externs, &layouts, None);
        if through == Through::Object {
            generate(&bodies, &externs, &layouts, sources).unwrap_or_else(|error| panic!("codegen error: {error}"));
        }
    }
    Ok(())
}

/// Generates the code of a debug build and drops it.
fn generate(
    bodies: &[(String, paco_mir::Body)],
    externs: &[paco_codegen_cranelift::Extern],
    layouts: &paco_mir::TypeLayouts<'_>,
    sources: &SourceMap,
) -> Result<(), String> {
    let target = paco_mir::Target { triple: None, profile: paco_mir::Profile::Debug };
    let groups = paco_codegen_cranelift::Groups::new(bodies, externs, layouts, sources, &target, "", None)?;
    let locator = paco_mir::SourceLocator::new(sources);
    (0..groups.len()).try_for_each(|group| groups.generate(group, layouts, &locator).map(drop))
}

fn format_file(file: PathBuf, write: bool) -> Result<DriverOutput, String> {
    let source = fs::read_to_string(&file).map_err(|error| format!("failed to read `{}`: {error}", file.display()))?;
    let formatted = format_source(&file, &source)?;

    let mut report = json!({
        "type": "format", "file": file.display().to_string(), "changed": formatted != source,
    });
    if !write {
        report["formatted"] = json!(formatted);
    }
    json::push(&report);
    if write {
        fs::write(&file, &formatted).map_err(|error| format!("failed to write `{}`: {error}", file.display()))?;
        Ok(DriverOutput { stdout: String::new(), stderr: String::new() })
    } else {
        Ok(DriverOutput { stdout: formatted, stderr: String::new() })
    }
}

/// `source`, the text of `file`, in the canonical format, which has no byte
/// order mark.
fn format_source(file: &std::path::Path, source: &str) -> Result<String, String> {
    match source.strip_prefix('\u{feff}') {
        // The errors are those of the file as it is, with the mark. A second
        // mark is one of them.
        Some(rest) if !rest.starts_with('\u{feff}') => {
            let said = json::mark();
            format_text(file, rest).or_else(|_| {
                json::rewind(said);
                format_text(file, source)
            })
        }
        _ => format_text(file, source),
    }
}

fn format_text(file: &std::path::Path, source: &str) -> Result<String, String> {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(file.display().to_string(), source);
    let source_ref = sources.source(file_id).unwrap_or("");
    let mut reporter = Reporter::new();

    let (tokens, comments) = lex_with_comments(source_ref, file_id, &mut reporter);
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }

    let module = parse_written_module(&tokens, &mut reporter).map_err(|_| emit(&reporter, &sources))?;
    for span in paco_syntax::doc_comments::misplaced_doc_comments(&module, source_ref, &comments) {
        reporter.push(Diagnostic::error(
            "PACO-E0116",
            span,
            "a `///` comment must document an item, field, variant or method",
        ));
    }
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }

    let mut formatted = paco_syntax::fmt::format_module_with_comments(&module, source_ref, &comments);

    // Never emit output the parser cannot read: a formatter gap falls back to
    // the source, which parsed above, rather than writing broken code.
    let mut valid = Reporter::new();
    let (formatted_tokens, _) = lex_with_comments(&formatted, file_id, &mut valid);
    if valid.has_errors() || parse_unplaced(&formatted_tokens, &mut valid).is_err() {
        formatted = source_ref.to_string();
    }

    let mut check = Reporter::new();
    let (_, output_comments) = lex_with_comments(&formatted, file_id, &mut check);
    let before: Vec<&str> = comments.iter().map(|comment| comment.text.as_str()).collect();
    let after: Vec<&str> = output_comments.iter().map(|comment| comment.text.as_str()).collect();
    if before != after {
        return Err(format!("internal error: formatter would change comments in {}", file.display()));
    }

    Ok(formatted)
}

fn find_grad_call(module: &Module) -> Option<paco_span::Span> {
    use paco_syntax::ast::Visit;
    struct Finder<'a> {
        aliases: Vec<&'a str>,
        found: Option<paco_span::Span>,
    }
    impl Visit for Finder<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            if self.found.is_none()
                && let Expr::AssociatedCall { ty: Ty::Path(path, _), function, span, .. } = expr
                && function == "grad"
                && path.len() == 1
                && self.aliases.contains(&path[0].as_str())
            {
                self.found = Some(*span);
            }
            paco_syntax::ast::walk_expr(self, expr);
        }
    }
    let aliases = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Use(decl) if decl.path == ["stdlib", "autodiff"] => Some(decl.alias.as_deref().unwrap_or("autodiff")),
            _ => None,
        })
        .collect::<Vec<_>>();
    if aliases.is_empty() {
        return None;
    }
    let mut finder = Finder { aliases, found: None };
    finder.visit_module(module);
    finder.found
}

struct CheckedProgram {
    sources: SourceMap,
    module: paco_syntax::ast::Module,
    reporter: Reporter,
    discovered: Vec<DiscoveredFile>,
    prelude: Option<Module>,
    output: lowering::ComptimeOutput,
}

fn check_program(file: PathBuf, through: Through) -> Result<CheckedProgram, String> {
    check_program_at(file, None, through)
}

/// Like `check_program`, but lets the caller override the directory a
/// `Plain`-kind `use` path resolves against, instead of `file`'s own
/// parent directory. `paco test`'s `tests/`-directory compilation mode
/// (unit-testing design.md's "two directories, two visibility levels"
/// Decision) passes the project root here, so a `tests/<name>_test.paco`
/// file's `use`s resolve the way an external consumer's would, while the
/// file itself still compiles as `module` — so it only gets the
/// `pub`-only access `Program::from_module_with_imports` already gives
/// every `imports` entry, never the same-module access `module` itself
/// gets. `src/<name>_test.paco`'s colocated mode does not need this: it
/// passes `None` and instead merges into the production module before
/// calling `check_parsed_module` (see `merge_test_items`).
fn check_program_at(
    file: PathBuf,
    use_resolution_dir: Option<PathBuf>,
    through: Through,
) -> Result<CheckedProgram, String> {
    let source = fs::read_to_string(&file).map_err(|error| format!("failed to read `{}`: {error}", file.display()))?;
    check_text(source, file, use_resolution_dir, through)
}

/// `check_program_at` for text already in memory, with `file` as its name.
fn check_text(
    source: String,
    file: PathBuf,
    use_resolution_dir: Option<PathBuf>,
    through: Through,
) -> Result<CheckedProgram, String> {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(file.display().to_string(), source);
    let source = sources.source(file_id).unwrap_or("");
    let mut reporter = Reporter::new();

    let (tokens, comments, bodies) = bodies::lex(&file, source, file_id, &mut reporter);
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }

    let mut module = parse_unplaced(&tokens, &mut reporter).map_err(|_| emit(&reporter, &sources))?;
    for span in paco_syntax::doc_comments::misplaced_doc_comments(&module, source, &comments) {
        reporter.push(Diagnostic::error(
            "PACO-E0116",
            span,
            "a `///` comment must document an item, field, variant or method",
        ));
    }
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }
    let heads = qualified_heads(&tokens, &module);
    bodies::note(&file, source, &tokens, &bodies, &module);
    sources.place(place_module(&mut module));
    add_bencher(&mut module, &mut sources, &mut reporter)?;
    let (module, heads) = merge_project_siblings(&file, module, heads, &mut sources, &mut reporter)?;

    check_parsed_module(module, heads, &file, sources, reporter, use_resolution_dir, through)
}

/// Runs the resolve → prelude → type-check → borrow-check pipeline
/// `check_program_at` runs, against an already-built `module` instead of
/// one read fresh from a single file on disk. `file` still anchors error
/// locations and, absent `use_resolution_dir`, `use` resolution. This is
/// what lets a driver-constructed module — e.g. a colocated
/// `_test.paco` file's items merged into its production module via
/// `merge_test_items` — run through the exact same checks as
/// hand-written code.
fn check_parsed_module(
    module: Module,
    qualified_heads: Vec<(String, Span)>,
    file: &std::path::Path,
    mut sources: SourceMap,
    mut reporter: Reporter,
    use_resolution_dir: Option<PathBuf>,
    through: Through,
) -> Result<CheckedProgram, String> {
    let entry_dir =
        use_resolution_dir.unwrap_or_else(|| file.parent().unwrap_or(std::path::Path::new(".")).to_path_buf());
    // Hashed before they are read, so an edit during the check makes its result stale.
    let (project, mut inputs) = load_project(&entry_dir);
    check_compiler_version(project.as_ref())?;
    let (mut discovered, uses) =
        discover_program(&entry_dir, &module, &qualified_heads, project.as_ref(), &mut sources, &mut reporter)?;
    let prelude = load_prelude(&mut sources)?;
    // Every file is found and read by now. An error before this can be about a
    // file that isn't there, which no input says, so it isn't kept.
    inputs.push(cache::Input::directory(stdlib_root().join("core")));
    let project_files = inputs.clone();
    add_source_inputs(&mut inputs, &sources);
    CHECKED_INPUTS.set(inputs);
    let (mut module, prelude) =
        if is_prelude_file(file) { (prelude.unwrap_or(module), None) } else { (module, prelude) };
    if !can_check_without_bodies(&module, &discovered, prelude.as_ref(), &project_files) {
        return Err(String::new());
    }
    resolve_array_lengths(&mut module, &mut discovered);
    reporter.write_names(unique_names(&mut module, &uses, &mut discovered, prelude.as_ref()));
    let mut output = lowering::ComptimeOutput::default();
    expand_imported_derives(&mut discovered, prelude.as_ref(), &mut reporter, &mut output)
        .map_err(|_| emit_with_hints(&mut reporter, &sources))?;
    let mut imports = visible_imports(&module, &discovered);
    imports.extend(prelude.as_ref().map(|prelude| (String::new(), prelude)));
    let derived = derived_items(&module, &imports, &mut reporter, &mut output).map_err(|_| {
        apply_tensor_missing_library_hint(&mut reporter, project.as_ref());
        emit_with_hints(&mut reporter, &sources)
    })?;
    module.items.extend(derived);
    // The evaluation uses what the checks found out, which borrows the modules.
    {
        let checked = run_check_pipeline(&module, &imports, &mut reporter);
        apply_tensor_missing_library_hint(&mut reporter, project.as_ref());
        let checked = checked.map_err(|_| emit_with_hints(&mut reporter, &sources))?;
        let checked = check_modules(&module, checked, imports, &discovered, prelude.as_ref(), &mut reporter)
            .map_err(|()| emit_with_hints(&mut reporter, &sources))?;
        let modules = every_module(&module, &discovered, prelude.as_ref());
        let lowers = match through {
            Through::Types => false,
            Through::Check => lowers_in_check(&modules),
            Through::Mir(_) | Through::Object => true,
        };
        if lowers {
            lower_checked(checked, &discovered, &modules, through, &sources, &mut reporter, &mut output)
                .map_err(|()| emit(&reporter, &sources))?;
        }
    }

    Ok(CheckedProgram { sources, module, reporter, discovered, prelude, output })
}

/// `src/<name>_test.paco`'s colocated compilation mode (unit-testing
/// design.md's "two directories, two visibility levels" Decision): its
/// items join the production module it tests, so it compiles as part of
/// the *same* module — full, same-module access to private items — rather
/// than a separate module resolving `use`s under `pub`-only visibility
/// like `check_program_at`'s `tests/` mode does. `pub` (no internal
/// caller yet, matching `expand_derives`/`check_generated_item`'s own
/// precedent above): `paco test`'s future discovery/compile step
/// (tasks.md Section 5, not built yet) is the intended caller.
pub fn merge_test_items(mut module: Module, test_module: Module) -> Module {
    module.items.extend(test_module.items);
    module
}

fn resolve_key(qualifier: &str, name: &str) -> String {
    if qualifier.is_empty() { name.to_string() } else { format!("{qualifier}::{name}") }
}

fn resolve_names_from_imports(imports: &[(String, &Module)]) -> HashSet<String> {
    imports
        .iter()
        .flat_map(|(qualifier, imported)| {
            imported.items.iter().filter_map(move |item| match item {
                Item::Fn(function) if function.is_pub => Some(resolve_key(qualifier, &function.name)),
                Item::Struct(decl) if decl.is_pub => Some(resolve_key(qualifier, &decl.name)),
                Item::Enum(decl) if decl.is_pub => Some(resolve_key(qualifier, &decl.name)),
                _ => None,
            })
        })
        .collect()
}

/// `phase-9-comptime` Decision 3/Decision 7, task 5.5: re-entry for a
/// `Code`-producing comptime evaluation's own generated `Item` (e.g. a
/// `#[derive(..)]` expansion's `methods { .. }` block, task 6.2's own
/// future caller) — splices it into `module` and runs it through the same
/// resolve → type-check → borrow-check pipeline `check_program` runs for
/// hand-written code, so a mistake in generated code surfaces as an
/// ordinary diagnostic pointing at it, not a special-cased failure mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GeneratedItemError;

type CheckedModule<'a> = (paco_types::TypedModule<'a>, paco_borrow::DropPlan<'a>);

/// The resolve → type-check → borrow-check sequence `check_program` runs
/// for hand-written code, factored out so `check_generated_item` and
/// `expand_derives` can run it against a module they've already spliced
/// generated code into — the same checking, not a separate pass.
fn run_check_pipeline<'a>(
    module: &'a Module,
    imports: &[(String, &'a Module)],
    reporter: &mut Reporter,
) -> Result<CheckedModule<'a>, GeneratedItemError> {
    let resolve_names = resolve_names_from_imports(imports);
    paco_resolve::resolve_module_with_imports(module, &resolve_names, reporter).map_err(|_| GeneratedItemError)?;
    check_module(module, imports, reporter)
}

/// The type and borrow checks of one module.
fn check_module<'a>(
    module: &'a Module,
    imports: &[(String, &'a Module)],
    reporter: &mut Reporter,
) -> Result<CheckedModule<'a>, GeneratedItemError> {
    #[cfg(test)]
    check_count_tests::CHECKED
        .with_borrow_mut(|checked| checked.push(module.name.as_ref().map(|decl| decl.name.clone())));
    let typed = paco_types::infer_module_with_imports(module, imports, reporter).map_err(|_| GeneratedItemError)?;
    let drops = paco_borrow::analyze_typed_module(module, imports, &typed, reporter).map_err(|_| GeneratedItemError)?;
    Ok((typed, drops))
}

pub fn check_generated_item(
    module: &Module,
    generated: Item,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<Module, GeneratedItemError> {
    let mut augmented = module.clone();
    augmented.items.push(generated);
    let own = module.items.len();
    number_generated(&mut augmented.items[own..], module.span.file_id());
    run_check_pipeline(&augmented, imports, reporter)?;
    Ok(augmented)
}

/// `phase-9-comptime` Decision 8, tasks 6.2/6.3: expands every
/// `#[derive(Trait, ...)]` found on a struct/enum in `module` — for each
/// trait named, looks up its `#[derivable(fn_name)]` registration
/// (`derivable_traits`), runs `fn_name(the annotated type)` at
/// compile time (`paco-comptime`, sandboxed like any other comptime
/// evaluation), and splices the resulting `Code`'s own item into the
/// module. Once every derive has been
/// collected, the whole expanded module runs through the Section 5
/// re-entry pipeline (`run_check_pipeline`, shared with
/// `check_generated_item`) exactly once — so generated code is
/// name-resolved and type-checked exactly like hand-written code, not a
/// separate trusted path, and a module with no derives at all still gets
/// checked normally. An unregistered trait name reports `PACO-E0353` and
/// is skipped rather than aborting the whole expansion (task 6.3).
pub fn expand_derives(
    module: &Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
) -> Result<Module, GeneratedItemError> {
    let mut expanded = module.clone();
    expanded.items.extend(derived_items(module, imports, reporter, &mut lowering::ComptimeOutput::default())?);
    run_check_pipeline(&expanded, imports, reporter)?;
    Ok(expanded)
}

struct DeriveRequest<'m> {
    function: String,
    /// The type that has the `#[derive(..)]`.
    type_name: &'m str,
    /// The derived trait, as the module being expanded names it.
    trait_path: Vec<String>,
    ty: paco_types::Type,
    generics: &'m [GenericParam],
    span: Span,
}

impl DeriveRequest<'_> {
    /// Declares the type's own parameters on the `methods` block a derive
    /// generated for it, each type parameter bounded by the derived trait too:
    /// `methods<T: Clone> Pair<T> { .. }`.
    fn declare_generics(&self, item: &mut Item) {
        let Item::Methods(block) = item else { return };
        if !block.generics.is_empty() {
            return;
        }
        block.generics = self.generics.to_vec();
        for param in block.generics.iter_mut().filter(|param| param.kind == GenericParamKind::Type) {
            let declared = |bound: &Ty| matches!(bound, Ty::Path(path, _) if *path == self.trait_path);
            if !param.bounds.iter().any(declared) {
                param.bounds.push(Ty::Path(self.trait_path.clone(), self.span));
            }
        }
    }
}

/// Adds to each imported module the items its `#[derive(..)]`s generate, before
/// any module that uses it is checked. A module comes after the ones it imports.
fn expand_imported_derives(
    discovered: &mut [DiscoveredFile],
    prelude: Option<&Module>,
    reporter: &mut Reporter,
    output: &mut lowering::ComptimeOutput,
) -> Result<(), GeneratedItemError> {
    for index in dependency_order(discovered) {
        let file = &discovered[index];
        let mut imports = visible_imports(&file.module, discovered);
        if file.qualifier != "core"
            && let Some(prelude) = prelude
        {
            imports.push((String::new(), prelude));
        }
        let items = derived_items(&file.module, &imports, reporter, output)?;
        discovered[index].module.items.extend(items);
    }
    Ok(())
}

/// The positions of `discovered`, each after those of the modules it imports.
fn dependency_order(discovered: &[DiscoveredFile]) -> Vec<usize> {
    fn visit(index: usize, discovered: &[DiscoveredFile], seen: &mut [bool], order: &mut Vec<usize>) {
        if std::mem::replace(&mut seen[index], true) {
            return;
        }
        for (_, imported) in direct_imports(&discovered[index].module, discovered) {
            if let Some(imported) = discovered.iter().position(|file| std::ptr::eq(&file.module, imported)) {
                visit(imported, discovered, seen, order);
            }
        }
        order.push(index);
    }
    let mut order = Vec::with_capacity(discovered.len());
    let mut seen = vec![false; discovered.len()];
    for index in 0..discovered.len() {
        visit(index, discovered, &mut seen, &mut order);
    }
    order
}

/// Each trait of `module` with a `#[derivable(fn_name)]`, and the `comptime fn`
/// it names, which generates an implementation of the trait.
fn derivable_traits(module: &Module) -> HashMap<String, String> {
    module
        .items
        .iter()
        .filter_map(|item| {
            let Item::Trait(decl) = item else { return None };
            let attr = decl.attrs.iter().find(|attr| attr.name == "derivable")?;
            let [AttributeArg::Path(path, _)] = attr.args.as_slice() else {
                return None;
            };
            let [fn_name] = path.as_slice() else { return None };
            Some((decl.name.clone(), fn_name.clone()))
        })
        .collect()
}

/// The items that the `#[derive(..)]`s of `module` generate.
fn derived_items(
    module: &Module,
    imports: &[(String, &Module)],
    reporter: &mut Reporter,
    output: &mut lowering::ComptimeOutput,
) -> Result<Vec<Item>, GeneratedItemError> {
    // `#[derivable(..)]` most often lives on a prelude trait declaration
    // (e.g. `Display`), not the user's own module, so every import's own
    // traits are scanned too, not just `module`'s.
    let mut derivable: HashMap<String, (String, Vec<String>)> = derivable_traits(module)
        .into_iter()
        .map(|(trait_name, fn_name)| (trait_name.clone(), (fn_name, vec![trait_name])))
        .collect();
    for (qualifier, imported) in imports {
        derivable.extend(derivable_traits(imported).into_iter().map(|(trait_name, fn_name)| {
            let (fn_name, trait_path) = if qualifier.is_empty() {
                let prefix = imported.name.as_ref().map_or("core", |decl| decl.name.as_str());
                (format!("{prefix}::{fn_name}"), vec![trait_name.clone()])
            } else {
                let path = qualifier.split("::").chain([trait_name.as_str()]).map(str::to_string).collect();
                (format!("{qualifier}::{fn_name}"), path)
            };
            (trait_name, (fn_name, trait_path))
        }));
    }
    let mut requests = Vec::new();
    for item in &module.items {
        let (attrs, name, generics, is_enum) = match item {
            Item::Struct(decl) => (&decl.attrs, &decl.name, &decl.generics, false),
            Item::Enum(decl) => (&decl.attrs, &decl.name, &decl.generics, true),
            _ => continue,
        };
        let ty = paco_types::nominal_self_type(name, generics, is_enum);
        for attr in attrs.iter().filter(|attr| attr.name == "derive") {
            for arg in &attr.args {
                let paco_syntax::ast::AttributeArg::Path(path, span) = arg else { continue };
                let [trait_name] = path.as_slice() else { continue };
                if trait_name == "Copy" {
                    continue;
                }
                match derivable.get(trait_name) {
                    Some((function, trait_path)) => requests.push(DeriveRequest {
                        function: function.clone(),
                        type_name: name,
                        trait_path: trait_path.clone(),
                        ty: ty.clone(),
                        generics,
                        span: *span,
                    }),
                    None => {
                        let diagnostic = Diagnostic::error(
                            "PACO-E0353",
                            *span,
                            format!("cannot derive `{trait_name}`: no `#[derivable(..)]` registration found"),
                        );
                        reporter.push(if trait_name == "Debug" {
                            diagnostic.with_note(
                                "Paco has no `Debug`: `#[derive(Display)]` shows a value with its type and field names",
                            )
                        } else {
                            diagnostic
                        });
                    }
                }
            }
        }
    }
    let items = if requests.is_empty() || reporter.has_errors() {
        Vec::new()
    } else {
        let mut generated = derive_items(module, imports, &requests, reporter, output)?;
        number_generated(&mut generated, module.span.file_id());
        generated
    };
    if reporter.has_errors() { Err(GeneratedItemError) } else { Ok(items) }
}

/// A derive runs before what the module's derives generate exists. Says so on
/// each error about a type that has one, since that code is right elsewhere.
fn note_missing_derives(requests: &[DeriveRequest], reporter: &mut Reporter) -> GeneratedItemError {
    // A method that isn't found, and an operator without the one it requires.
    const MISSING_METHOD: [&str; 2] = ["PACO-E0314", "PACO-E0334"];
    for diagnostic in reporter.diagnostics_mut() {
        if !MISSING_METHOD.contains(&diagnostic.code()) {
            continue;
        }
        // The type may be part of the one the message names, as in `(Position, i64)`.
        let words: Vec<&str> = diagnostic.primary().message.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        let Some(request) = requests.iter().find(|request| words.contains(&request.type_name)) else {
            continue;
        };
        let note = format!(
            "a derive runs this code, before what `#[derive(..)]` writes for `{}` exists: \
             it can only call methods written by hand",
            request.type_name
        );
        *diagnostic = diagnostic.clone().with_note(note);
    }
    GeneratedItemError
}

/// Whether every derive is one of the prelude's. Those run no code of another
/// module, and there may be many.
fn runs_only_prelude(requests: &[DeriveRequest], imports: &[(String, &Module)]) -> bool {
    requests.iter().all(|request| {
        imports.iter().any(|(qualifier, imported)| {
            let prefix = imported.name.as_ref().map_or("core", |decl| decl.name.as_str());
            qualifier.is_empty() && request.function.strip_prefix(prefix).is_some_and(|rest| rest.starts_with("::"))
        })
    })
}

/// Runs each derive function on its type at compile time and returns the
/// items they generate.
fn derive_items(
    module: &Module,
    imports: &[(String, &Module)],
    requests: &[DeriveRequest],
    reporter: &mut Reporter,
    output: &mut lowering::ComptimeOutput,
) -> Result<Vec<Item>, GeneratedItemError> {
    let roots = requests.iter().map(|request| request.function.clone()).collect();
    let slice = lowering::comptime_slice(module, &roots);
    paco_resolve::resolve_module_with_imports(&slice, &resolve_names_from_imports(imports), reporter)
        .map_err(|_| GeneratedItemError)?;
    let typed = paco_types::infer_module_with_imports(&slice, imports, reporter)
        .map_err(|_| note_missing_derives(requests, reporter))?;
    let drops = paco_borrow::analyze_typed_module(&slice, imports, &typed, reporter).map_err(|_| GeneratedItemError)?;
    let registry = paco_mir::TypeRegistry::from_module_with_imports(&slice, imports);
    let mut contexts = vec![ModuleContext {
        module: &slice,
        qualifier: String::new(),
        symbol_prefix: String::new(),
        typed,
        registry,
        drops,
        is_std: false,
    }];
    let only_prelude = runs_only_prelude(requests, imports);
    for (index, (qualifier, imported)) in imports.iter().enumerate() {
        if only_prelude && !qualifier.is_empty() {
            continue;
        }
        let others: Vec<(String, &Module)> =
            imports.iter().enumerate().filter(|(other, _)| *other != index).map(|(_, import)| import.clone()).collect();
        let others: &[(String, &Module)] = if qualifier.is_empty() { &[] } else { &others };
        let mut scratch = Reporter::new();
        let Ok(typed) = paco_types::infer_module_with_imports(imported, others, &mut scratch) else { continue };
        let Ok(drops) = paco_borrow::analyze_typed_module(imported, others, &typed, &mut scratch) else {
            continue;
        };
        let symbol_prefix = if qualifier.is_empty() { "core".to_string() } else { qualifier.clone() };
        let registry =
            paco_mir::TypeRegistry::from_module_with_imports(imported, others).with_own_qualifier(&symbol_prefix);
        contexts.push(ModuleContext {
            module: imported,
            qualifier: qualifier.clone(),
            symbol_prefix,
            typed,
            registry,
            drops,
            is_std: false,
        });
    }
    share_impls(&mut contexts);
    let mut layouts = paco_mir::TypeLayouts::from_module_with_imports(&slice, imports);
    layouts.set_impls(contexts[0].registry.shared_impls());
    let mut modules: Vec<&Module> = vec![&slice];
    modules.extend(imports.iter().map(|(_, imported)| *imported));
    let (structs, enums) = lowering::type_decls(&modules);
    let externs = modules
        .iter()
        .flat_map(|module| &module.items)
        .filter_map(|item| match item {
            Item::Extern(block) => Some(&block.functions),
            _ => None,
        })
        .flatten()
        .map(|function| function.name.clone())
        .collect();
    let program = paco_comptime::Program { layouts: &layouts, externs, structs, enums };
    let session = lowering::Session::new(&contexts, &layouts, paco_mir::Profile::Debug);
    let mut provider = lowering::Provider::new(&session, Vec::new());
    let mut items = Vec::new();
    for request in requests {
        let fail = |reporter: &mut Reporter, message: String| {
            reporter.push(Diagnostic::error(
                "PACO-E0350",
                request.span,
                format!("comptime evaluation failed: {message}"),
            ));
            GeneratedItemError
        };
        let argument = (
            paco_types::Type::TypeValue(Box::new(request.ty.clone())),
            paco_mir::ComptimeValue::Type(request.ty.clone()),
        );
        let evaluation = paco_comptime::evaluate(
            &program,
            &mut provider,
            &request.function,
            &[argument],
            paco_comptime::Limits::default(),
        )
        .map_err(|error| fail(reporter, error.message))?;
        output.stdout.push_str(&evaluation.output);
        output.stderr.push_str(&evaluation.stderr);
        match evaluation.value {
            paco_mir::ComptimeValue::Code(body) => match *body {
                paco_syntax::ast::QuoteBody::Item(mut item) => {
                    request.declare_generics(&mut item);
                    items.push(item);
                }
                _ => {
                    return Err(fail(reporter, format!("`{}` produced an expression, not an item", request.function)));
                }
            },
            _ => return Err(fail(reporter, format!("`{}` did not produce a `Code` value", request.function))),
        }
    }
    Ok(items)
}

fn clean(path: Option<PathBuf>, cache: bool) -> Result<DriverOutput, String> {
    if cache {
        let Some(root) = cache::cache_dir(|name| std::env::var_os(name)) else {
            return Err("no build cache directory (set PACO_CACHE)".to_string());
        };
        if root.is_dir() {
            cache::Cache::open(Some(root), cache::Policy::default()).clear()?;
        }
    } else {
        let source = path.unwrap_or_else(|| PathBuf::from("main.paco"));
        let binary = default_executable(&source);
        let outputs = build_outputs(&binary);
        if outputs.iter().any(|output| is_same_file(output, &source)) {
            return Err(format!(
                "`paco clean` would delete `{}` itself; give it the source file, such as `main.paco`",
                source.display()
            ));
        }
        for output in outputs {
            // A file of the user's that has the name of the program stays, and so
            // does one with a name that no build gives an executable.
            if output == binary && (ends_as_a_sidecar(&output) || is_not_an_executable(&output)) {
                continue;
            }
            match fs::remove_file(&output) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("failed to remove `{}`: {error}", output.display()));
                }
                _ => {}
            }
        }
    }
    Ok(DriverOutput { stdout: String::new(), stderr: String::new() })
}

/// `paco get`: reads `paco.mod`, fetches (or reuses) every module the project
/// needs into the package cache, and writes `paco.lock` recording each one's
/// exact resolved commit. An error writes nothing.
fn run_get(path: Option<PathBuf>) -> Result<DriverOutput, String> {
    let manifest_path = path.unwrap_or_else(|| PathBuf::from("paco.mod"));
    if !manifest_path.is_file() {
        return Err(format!(
            "no `paco.mod` found at `{}`; `paco get` needs a manifest declaring this module's dependencies",
            manifest_path.display()
        ));
    }
    let manifest = manifest::Manifest::read(&manifest_path)?;
    let project_dir =
        manifest_path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let lock_path = project_dir.join("paco.lock");
    let existing_lock =
        if lock_path.is_file() { manifest::Lockfile::read(&lock_path)? } else { manifest::Lockfile::default() };
    // Only an error when some module isn't a `path`.
    let cache_root = pkg_cache::pkg_cache_root(|name| std::env::var_os(name));
    let fetch = |path: &str, source: &manifest::DependencySource| {
        let Some(key) = source.cache_key() else {
            let manifest::DependencySource::Path(local) = source else { unreachable!("every other source has a key") };
            let manifest = read_module_manifest(path, &project_dir.join(local))?;
            return Ok(resolve::Fetched { commit: None, manifest });
        };
        let cache_root = cache_root
            .as_ref()
            .ok_or_else(|| "cannot determine a package cache directory: set PACO_PKG_CACHE or HOME".to_string())?;
        let locked = existing_lock.find(path).filter(|locked| locked.source() == *source);
        let kind = match source {
            manifest::DependencySource::Rev(_) => pkg_cache::RefKind::Commit,
            _ => pkg_cache::RefKind::TagOrBranch,
        };
        let url = pkg_cache::dependency_url(path);
        let commit = locked.map(|locked| locked.commit.as_str());
        let fetched = pkg_cache::fetch_into_cache(cache_root, path, key, kind, &url, commit)?;
        let manifest = read_module_manifest(path, &pkg_cache::cache_dir_for(cache_root, path, &fetched.commit))?;
        Ok(resolve::Fetched { commit: Some(fetched.commit), manifest })
    };
    let resolution = resolve::resolve(&manifest, fetch)?;
    let lock = manifest::Lockfile { packages: resolution.packages };
    manifest.check_ffi(&lock)?;

    let mut stdout = String::new();
    for package in &lock.packages {
        let source = package.source();
        let key = source.cache_key().expect("paco.lock has no `path` source");
        stdout.push_str(&format!("{} {key} => {}\n", package.path, package.commit));
        let known = existing_lock.find(&package.path);
        let unchanged = known.is_some_and(|known| known.source() == source && known.commit == package.commit);
        push_dependency(&package.path, Some(key), if unchanged { "unchanged" } else { "fetched" });
    }
    for raised in &resolution.raised {
        stdout.push_str(&format!(
            "`{}` is at {} and not the {} in paco.mod, because `{}` needs it\n",
            raised.path, raised.to, raised.from, raised.by
        ));
    }
    lock.write(&lock_path)?;
    Ok(DriverOutput { stdout, stderr: String::new() })
}

/// One dependency in the output of `paco get` and `paco mod tidy` with `--json`.
fn push_dependency(module: &str, version: Option<&str>, action: &str) {
    json::push(&json!({"type": "dependency", "module": module, "version": version, "action": action}));
}

/// `paco new`: `<name>/` with the `paco.mod` `paco mod init <name>` writes
/// a `main.paco` declaring `module <name>` (AGENTS.md's file layout), a
/// `.gitignore`, and an `AGENTS.md` that sends a coding agent to `paco guide`.
fn run_new(name: &str) -> Result<DriverOutput, String> {
    if !is_identifier(name) {
        return Err(format!(
            "`{name}` is not a valid module name: it names the project directory and its `module` declaration, \
             so it must be an identifier such as `hello` or `my_app`"
        ));
    }
    let dir = PathBuf::from(name);
    fs::create_dir(&dir).map_err(|error| match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            format!("`{name}` already exists; `paco new` only creates a new directory")
        }
        _ => format!("failed to create `{name}`: {error}"),
    })?;
    create_manifest(&dir, name)?;
    let main_path = dir.join("main.paco");
    fs::write(&main_path, format!("module {name};\n\nfn main() {{\n    print(\"Hello, world!\")\n}}\n"))
        .map_err(|error| format!("failed to write `{}`: {error}", main_path.display()))?;
    let ignored_path = dir.join(".gitignore");
    fs::write(&ignored_path, ignored_files(name))
        .map_err(|error| format!("failed to write `{}`: {error}", ignored_path.display()))?;
    let agents_path = dir.join("AGENTS.md");
    fs::write(&agents_path, guide::PROJECT_AGENTS)
        .map_err(|error| format!("failed to write `{}`: {error}", agents_path.display()))?;
    Ok(DriverOutput {
        stdout: format!("created `{name}`; run it with `cd {name}` and `paco run`\n"),
        stderr: String::new(),
    })
}

/// The `.gitignore` of a new project: what `paco build` writes there.
fn ignored_files(name: &str) -> String {
    // A module in a directory of the same name is source, not the executable.
    format!("# What `paco build` writes.\n/{name}\n!/{name}/\n/{name}.exe\n*.o\n/{name}.dwarf\n/{name}.exe.dwarf\n")
}

/// `paco mod init`: `paco.mod` in the current directory, never over an existing one.
fn run_mod_init(module_path: &str) -> Result<DriverOutput, String> {
    if !module_path.split(['.', '/']).all(is_identifier) {
        return Err(format!(
            "`{module_path}` is not a valid module path: it must be identifiers separated by `.` and `/`, \
             such as `hello` or `example.com/team/hello`"
        ));
    }
    create_manifest(std::path::Path::new("."), module_path)?;
    Ok(DriverOutput { stdout: format!("created paco.mod for module `{module_path}`\n"), stderr: String::new() })
}

/// Writes `dir/paco.mod` naming `module` (already checked to need no TOML escaping).
fn create_manifest(dir: &std::path::Path, module: &str) -> Result<(), String> {
    use std::io::Write;
    let path = dir.join("paco.mod");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| file.write_all(format!("module = \"{module}\"\n").as_bytes()))
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AlreadyExists => format!("`{}` already exists; not overwriting it", path.display()),
            _ => format!("failed to write `{}`: {error}", path.display()),
        })
}

/// Whether `text` lexes as exactly one identifier: not empty, not a keyword, nothing else around it.
fn is_identifier(text: &str) -> bool {
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let file_id = sources.add_file(String::new(), text.to_string());
    let tokens = lex(text, file_id, &mut reporter);
    !reporter.has_errors()
        && matches!(tokens.as_slice(), [token, end]
            if token.kind == TokenKind::Identifier && token.lexeme == text && end.kind == TokenKind::Eof)
}

/// `paco mod tidy`: cross-references `paco.mod`'s declared dependencies
/// against every `Domain`-kind `use` path actually present in the
/// program's `.paco` source files (`git-module-fetch` task 5.1).
fn run_mod_tidy(path: Option<PathBuf>) -> Result<DriverOutput, String> {
    let manifest_path = path.unwrap_or_else(|| PathBuf::from("paco.mod"));
    if !manifest_path.is_file() {
        return Err(format!(
            "no `paco.mod` found at `{}`; `paco mod tidy` needs a manifest to reconcile",
            manifest_path.display()
        ));
    }
    let manifest = manifest::Manifest::read(&manifest_path)?;
    let project_dir =
        manifest_path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));

    let mut found = Vec::new();
    collect_domain_use_paths(project_dir, &mut found)?;
    // The project's own modules, which `project_module_dir` loads.
    let own = manifest::key_segments(&manifest.module);
    found.retain(|(path, _)| !path.starts_with(&own));
    let (used_paths, written): (Vec<_>, Vec<_>) = found.into_iter().unzip();

    let mut stdout = String::new();
    // Only read when some dependency isn't used by the project itself.
    let mut others = None;
    for (dependency_path, source) in &manifest.dependencies {
        let mut remove = None;
        if !manifest::is_used(dependency_path, &used_paths) {
            if others.is_none() {
                others = Some(dependency_needs(project_dir)?);
            }
            let DependencyNeeds { imported, wanted } = others.as_ref().expect("it was set above");
            // One that no dependency lists, or that changes what they get, does something.
            let listed = matches!(source, manifest::DependencySource::Tag(tag)
                if wanted.iter().any(|(path, wanted)| path == dependency_path && resolve::satisfies(wanted, tag)));
            if listed {
                remove = Some(format!(
                    "redundant dependency in paco.mod: {dependency_path} (`paco get` fetches it for the dependency that uses it)\n"
                ));
            } else if !manifest::is_used(dependency_path, imported) {
                remove = Some(format!("unused dependency in paco.mod: {dependency_path}\n"));
            }
        }
        push_dependency(dependency_path, source.cache_key(), if remove.is_none() { "unchanged" } else { "removed" });
        stdout.push_str(&remove.unwrap_or_default());
    }
    let mut undeclared = HashSet::new();
    for (used_path, written) in used_paths.iter().zip(&written) {
        if manifest::longest_prefix_match(&manifest.dependencies, used_path).is_none() {
            if undeclared.insert(used_path) {
                push_dependency(written, None, "added");
            }
            stdout.push_str(&format!("undeclared dependency: `use {written}` has no matching paco.mod entry\n"));
        }
    }
    Ok(DriverOutput { stdout, stderr: String::new() })
}

/// What the fetched dependencies of a project need.
#[derive(Default)]
struct DependencyNeeds {
    /// The `use` paths in their files.
    imported: Vec<Vec<String>>,
    /// The modules in their `paco.mod` files, with the tag of each.
    wanted: Vec<(String, String)>,
}

fn dependency_needs(project_dir: &std::path::Path) -> Result<DependencyNeeds, String> {
    let Some(project) = load_project_manifest(project_dir).transpose()? else { return Ok(Default::default()) };
    let mut needs = DependencyNeeds::default();
    for (path, dir, manifest) in project.fetched_modules()? {
        let own = manifest::key_segments(&path);
        let mut found = Vec::new();
        if dir.join("src").is_dir() {
            collect_domain_use_paths(&dir.join("src"), &mut found)?;
        }
        needs.imported.extend(found.into_iter().map(|(path, _)| path).filter(|path| !path.starts_with(&own)));
        for (path, source) in manifest.into_iter().flat_map(|manifest| manifest.dependencies) {
            if let manifest::DependencySource::Tag(tag) = source {
                needs.wanted.push((path, tag));
            }
        }
    }
    Ok(needs)
}

/// Every `Domain`-kind `use` path, split and as written, in every `.paco` file under `dir`,
/// scanned recursively. Files that fail to lex/parse are skipped (`paco
/// mod tidy` reports usage, not correctness — `paco check`/`paco build`
/// already own diagnosing a broken file).
fn collect_domain_use_paths(dir: &std::path::Path, out: &mut Vec<(Vec<String>, String)>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
        let entry_path = entry.path();
        if entry_path.is_dir() {
            collect_domain_use_paths(&entry_path, out)?;
            continue;
        }
        if entry_path.extension().is_none_or(|ext| ext != "paco") {
            continue;
        }
        let Ok(source) = fs::read_to_string(&entry_path) else { continue };
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        let file_id = sources.add_file(entry_path.display().to_string(), source);
        let tokens = lex(sources.source(file_id).unwrap_or(""), file_id, &mut reporter);
        if reporter.has_errors() {
            continue;
        }
        let Ok(module) = parse_unplaced(&tokens, &mut reporter) else { continue };
        for item in &module.items {
            if let Item::Use(decl) = item
                && decl.kind == UsePathKind::Domain
            {
                out.push((decl.path.clone(), written_use_path(decl, &sources)));
            }
        }
    }
    Ok(())
}

/// The version `paco mod migrate` declares when it adds one of the three moved
/// libraries as a dependency: the first tag an official library gets
/// (docs/ecosystem.md, "Versioning").
const LIBRARY_DEFAULT_VERSION: &str = "v0.1.0-rc.2";

/// `paco mod migrate`: rewrites every `use` of a module that left `stdlib` to its
/// library, keeping an `as` alias, and the `numerics::` qualifier to `tensor::`;
/// rewrites `.add`/`.sub`/`.mul` calls on a `Tensor` to `.checked_add`,
/// `.checked_sub` and `.checked_mul`; and declares in `paco.mod` each library
/// the project needs for it. A second run changes nothing.
fn run_migrate(path: Option<PathBuf>) -> Result<DriverOutput, String> {
    let manifest_path = path.unwrap_or_else(|| PathBuf::from("paco.mod"));
    if !manifest_path.is_file() {
        return Err(format!(
            "no `paco.mod` found at `{}`; `paco mod migrate` needs a manifest to migrate",
            manifest_path.display()
        ));
    }
    let project_dir = manifest_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();

    let mut paco_files = Vec::new();
    collect_paco_files(&project_dir, &mut paco_files)?;

    let used_modules = moved_std_modules_used(&paco_files);

    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("failed to read `{}`: {error}", manifest_path.display()))?;
    let manifest = manifest::Manifest::parse(&manifest_text)?;
    let mut updated = manifest_text;
    let mut manifest_changed = false;
    for new_module in &used_modules {
        if manifest::longest_prefix_match(&manifest.dependencies, &library_domain_segments(new_module)).is_none() {
            updated = add_dependency_line(&updated, &library_module_path(new_module), LIBRARY_DEFAULT_VERSION);
            // The library is an `extern` binding, and the project already ran it as part of `stdlib`.
            if *new_module == "blas" {
                updated = add_ffi_entry(&updated, &library_module_path(new_module));
            }
            manifest_changed = true;
        }
    }
    if manifest_changed {
        fs::write(&manifest_path, &updated)
            .map_err(|error| format!("failed to write `{}`: {error}", manifest_path.display()))?;
    }

    let mut fixed = std::collections::HashSet::new();
    for file_path in &paco_files {
        if fix_moved_imports(file_path)? {
            fixed.insert(file_path);
        }
    }
    // Only once no file has an old import left does the project type-check, and the
    // manifest is read again for the dependencies added above.
    let project = load_project_manifest(&project_dir);
    let mut stdout = String::new();
    for file_path in &paco_files {
        if fix_tensor_calls(file_path, &project_dir, project.as_ref())? || fixed.contains(file_path) {
            json::push(&json!({"type": "fixed", "file": file_path.display().to_string()}));
            stdout.push_str(&format!("fixed {}\n", file_path.display()));
        }
    }
    Ok(DriverOutput { stdout, stderr: String::new() })
}

/// The libraries that replace the moved modules `paco_files` import, in
/// `MOVED_STD_MODULES`'s order.
fn moved_std_modules_used(paco_files: &[PathBuf]) -> Vec<&'static str> {
    let used: HashSet<&'static str> =
        paco_files.iter().flat_map(|file_path| file_moved_std_modules(file_path)).collect();
    MOVED_STD_MODULES.iter().map(|(_, new)| *new).filter(|new_module| used.contains(new_module)).collect()
}

fn file_moved_std_modules(file_path: &std::path::Path) -> Vec<&'static str> {
    let Some(module) = parse_file_quietly(file_path) else { return Vec::new() };
    module
        .items
        .iter()
        .filter_map(|item| if let Item::Use(decl) = item { moved_std_module(&decl.path) } else { None })
        .map(|(_, new)| new)
        .collect()
}

/// `file_path` parsed on its own, with its diagnostics dropped: `None` when it cannot be read or parsed.
fn parse_file_quietly(file_path: &std::path::Path) -> Option<Module> {
    let source = fs::read_to_string(file_path).ok()?;
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let file_id = sources.add_file(file_path.display().to_string(), source);
    let tokens = lex(sources.source(file_id).unwrap_or(""), file_id, &mut reporter);
    if reporter.has_errors() {
        return None;
    }
    parse_unplaced(&tokens, &mut reporter).ok()
}

/// Every `.paco` file under `dir`, scanned recursively (`collect_domain_use_paths`'s own walk).
fn collect_paco_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
        let entry_path = entry.path();
        if entry_path.is_dir() {
            collect_paco_files(&entry_path, out)?;
            continue;
        }
        if entry_path.extension().is_some_and(|ext| ext == "paco") {
            out.push(entry_path);
        }
    }
    Ok(())
}

/// Inserts `"<dependency_path>" = "<version>"` into `manifest_text`'s
/// `[dependencies]` table — right after its header line when one already
/// exists (TOML keeps every key up to the next `[table]` header in the
/// same table, so this stays inside it regardless of what else is
/// there), or in a new table appended at the end otherwise.
fn add_dependency_line(manifest_text: &str, dependency_path: &str, version: &str) -> String {
    let entry_line = format!("\"{dependency_path}\" = \"{version}\"\n");
    let mut updated = manifest_text.to_string();
    if let Some(header_start) = manifest_text.find("[dependencies]") {
        let header_end =
            manifest_text[header_start..].find('\n').map_or(manifest_text.len(), |offset| header_start + offset + 1);
        updated.insert_str(header_end, &entry_line);
    } else {
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str("\n[dependencies]\n");
        updated.push_str(&entry_line);
    }
    updated
}

/// Adds `dependency_path` to `manifest_text`'s `ffi` array, or an `ffi` line
/// above its first table when it has none.
fn add_ffi_entry(manifest_text: &str, dependency_path: &str) -> String {
    let mut updated = manifest_text.to_string();
    let mut table_start = manifest_text.len();
    let mut line_start = 0;
    for line in manifest_text.split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            table_start = line_start;
            break;
        }
        let is_ffi = line.split_once('=').is_some_and(|(key, _)| key.trim() == "ffi");
        // The array can open on a later line than the key.
        if is_ffi && let Some(bracket) = manifest_text[line_start..].find('[') {
            let inside = line_start + bracket + 1;
            let separator = if manifest_text[inside..].trim_start().starts_with(']') { "" } else { ", " };
            updated.insert_str(inside, &format!("\"{dependency_path}\"{separator}"));
            return updated;
        }
        line_start += line.len();
    }
    // Next to the other fields, before the blank line above the table.
    let fields_end = manifest_text[..table_start].trim_end().len();
    updated.insert_str(fields_end, &format!("\nffi = [\"{dependency_path}\"]"));
    updated
}

#[cfg(test)]
mod add_ffi_entry_tests {
    use super::add_ffi_entry;

    #[test]
    fn an_entry_joins_the_array_or_starts_one_above_the_first_table() {
        let tables = "\n[dependencies]\n\"a.b/c\" = \"v1\"\n";
        for (before, after) in [
            ("module = \"m\"\n", "module = \"m\"\nffi = [\"a.b/c\"]\n"),
            ("module = \"m\"\nffi = []\n", "module = \"m\"\nffi = [\"a.b/c\"]\n"),
            ("ffi = [\"x.y/z\"]\nmodule = \"m\"\n", "ffi = [\"a.b/c\", \"x.y/z\"]\nmodule = \"m\"\n"),
            ("module = \"m\"\nffi = [\n    \"x.y/z\",\n]\n", "module = \"m\"\nffi = [\"a.b/c\", \n    \"x.y/z\",\n]\n"),
        ] {
            assert_eq!(add_ffi_entry(&format!("{before}{tables}"), "a.b/c"), format!("{after}{tables}"));
        }
    }
}

/// Rewrites one file's `use` lines of moved modules and, for an unaliased
/// `stdlib::numerics`, its `numerics::` qualifiers; returns whether it changed
/// anything. A file that doesn't parse is left as it is.
fn fix_moved_imports(file_path: &std::path::Path) -> Result<bool, String> {
    let source = read_source(file_path)?;
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let file_id = sources.add_file(file_path.display().to_string(), source.clone());
    let tokens = lex(sources.source(file_id).unwrap_or(""), file_id, &mut reporter);
    if reporter.has_errors() {
        return Ok(false);
    }
    let Ok(module) = parse_unplaced(&tokens, &mut reporter) else { return Ok(false) };

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut rewrites_numerics_qualifier = false;
    for item in &module.items {
        let Item::Use(decl) = item else { continue };
        let Some((old, new)) = moved_std_module(&decl.path) else { continue };
        let alias_suffix = decl.alias.as_ref().map(|alias| format!(" as {alias}")).unwrap_or_default();
        edits.push((decl.span.start(), decl.span.end(), format!("use {}{alias_suffix}", library_module_path(new))));
        rewrites_numerics_qualifier |= old == "numerics" && decl.alias.is_none();
    }
    if rewrites_numerics_qualifier {
        for (head, span) in qualified_heads(&tokens, &module) {
            if head == "numerics" {
                edits.push((span.start(), span.end(), "tensor".to_string()));
            }
        }
    }
    apply_edits(file_path, source, edits)
}

/// Rewrites one file's `.add`/`.sub`/`.mul` calls on a `Tensor` receiver;
/// returns whether it changed anything. It goes by the type-checked program,
/// never the syntax alone, so an unrelated method of the same name stays. A
/// file that doesn't parse or type-check, or a project whose library is not
/// fetched yet, is left as it is.
fn fix_tensor_calls(
    file_path: &std::path::Path,
    entry_dir: &std::path::Path,
    project: Option<&Result<ProjectManifest, String>>,
) -> Result<bool, String> {
    let source = read_source(file_path)?;
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let file_id = sources.add_file(file_path.display().to_string(), source.clone());
    let tokens = lex(sources.source(file_id).unwrap_or(""), file_id, &mut reporter);
    if reporter.has_errors() {
        return Ok(false);
    }
    let Ok(mut module) = parse_unplaced(&tokens, &mut reporter) else { return Ok(false) };
    sources.place(place_module(&mut module));
    let prelude = load_prelude(&mut sources).ok().flatten();
    let Some(loaded_project) = project else { return Ok(false) };
    let mut found = Reporter::new();
    // A probe: what is wrong with the program is for `paco check` to say.
    let said = json::mark();
    let read = discover_used_files(entry_dir, &module, Some(loaded_project), &mut sources, &mut found);
    json::rewind(said);
    let Ok((discovered, _)) = read else { return Ok(false) };
    if found.diagnostics().iter().any(|diagnostic| diagnostic.code() == NO_MODULE) {
        return Ok(false);
    }
    let mut imports = visible_imports(&module, &discovered);
    if let Some(prelude_module) = &prelude {
        imports.push((String::new(), prelude_module));
    }
    let mut edits = Vec::new();
    let mut scratch = Reporter::new();
    // Name resolution first, as `run_check_pipeline` does: type inference depends on it.
    let resolve_names = resolve_names_from_imports(&imports);
    if paco_resolve::resolve_module_with_imports(&module, &resolve_names, &mut scratch).is_ok()
        && let Ok(typed) = paco_types::infer_module_with_imports(&module, &imports, &mut scratch)
    {
        collect_operator_rewrites(&module, &typed, &sources, &mut edits);
    }
    apply_edits(file_path, source, edits)
}

fn read_source(file_path: &std::path::Path) -> Result<String, String> {
    fs::read_to_string(file_path).map_err(|error| format!("failed to read `{}`: {error}", file_path.display()))
}

/// Writes `source` back with every `(start, end, replacement)` applied, last one
/// first so the earlier offsets stay right; `false` when there is none.
fn apply_edits(
    file_path: &std::path::Path,
    mut source: String,
    mut edits: Vec<(usize, usize, String)>,
) -> Result<bool, String> {
    if edits.is_empty() {
        return Ok(false);
    }
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    for (start, end, replacement) in edits {
        source.replace_range(start..end, &replacement);
    }
    fs::write(file_path, &source).map_err(|error| format!("failed to write `{}`: {error}", file_path.display()))?;
    Ok(true)
}

/// Finds every `.add`/`.sub`/`.mul` call in `module` whose receiver's
/// resolved static type is `Tensor` (a struct key whose last `::`
/// segment is exactly `Tensor` — the same "match on the name alone"
/// reasoning as `apply_tensor_missing_library_hint`, but here backed by
/// `typed`'s real type information rather than an unresolved-name
/// message, so a generic or unrelated same-named method is never
/// mistaken for it) and appends its rewrite to `edits`.
fn collect_operator_rewrites(
    module: &Module,
    typed: &paco_types::TypedModule<'_>,
    sources: &SourceMap,
    edits: &mut Vec<(usize, usize, String)>,
) {
    use paco_syntax::ast::Visit;
    struct Finder<'a> {
        typed: &'a paco_types::TypedModule<'a>,
        sources: &'a SourceMap,
        edits: &'a mut Vec<(usize, usize, String)>,
    }
    impl Visit for Finder<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            if let Expr::MethodCall { receiver, method, span, .. } = expr {
                let new_method = match method.as_str() {
                    "add" => Some("checked_add"),
                    "sub" => Some("checked_sub"),
                    "mul" => Some("checked_mul"),
                    _ => None,
                };
                if let Some(new_method) = new_method
                    && receiver_is_tensor(self.typed, receiver)
                    && let Some(call) = self.sources.in_file(*span)
                    && let Some(receiver) = self.sources.in_file(expr_span(receiver))
                    && let Some(source) = self.sources.source(call.file_id())
                    && let Some((start, end)) = locate_method_name(source, receiver.end(), call.end(), method)
                {
                    self.edits.push((start, end, new_method.to_string()));
                }
            }
            paco_syntax::ast::walk_expr(self, expr);
        }
    }
    let mut finder = Finder { typed, sources, edits };
    finder.visit_module(module);
}

fn receiver_is_tensor(typed: &paco_types::TypedModule<'_>, receiver: &Expr) -> bool {
    matches!(typed.type_of(receiver), Some(paco_types::Type::Struct(key, _)) if key.rsplit("::").next() == Some("Tensor"))
}

/// The exact byte range of the method name after a `.` within
/// `source[receiver_end..call_end]` — `MethodCall`'s own span covers the
/// whole call, not just the method name, so this locates it by scanning
/// every `.`, skipping any whitespace after it (a call can be written
/// `a\n    .add(&b)`, or with stray spaces) and comparing the identifier
/// that follows, rather than assuming a fixed offset. An identifier that
/// merely starts with `method` (`add_all`) never matches, since the whole
/// run of identifier characters is compared, not a fixed-length slice.
fn locate_method_name(source: &str, receiver_end: usize, call_end: usize, method: &str) -> Option<(usize, usize)> {
    let haystack = source.get(receiver_end..call_end)?;
    let bytes = haystack.as_bytes();
    let mut search_from = 0;
    while let Some(relative) = haystack[search_from..].find('.') {
        let dot_at = search_from + relative;
        let mut name_start = dot_at + 1;
        while bytes.get(name_start).is_some_and(u8::is_ascii_whitespace) {
            name_start += 1;
        }
        let mut name_end = name_start;
        while bytes.get(name_end).is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') {
            name_end += 1;
        }
        if &haystack[name_start..name_end] == method {
            return Some((receiver_end + name_start, receiver_end + name_end));
        }
        search_from = dot_at + 1;
    }
    None
}

/// How one `#[test]` or `#[bench]` function ended: `message` is the panic
/// message of a failure, and `output` what it printed before it.
struct TestCaseReport {
    name: String,
    message: Option<String>,
    /// What a passing benchmark measured, empty for a test.
    detail: String,
    output: String,
    duration_ns: u64,
}

/// `paco test [path] [filter]`: discovers every `_test.paco` file under
/// the project rooted at `path` (or the current directory by default),
/// compiles and runs each one's `#[test]`-marked functions (name-filtered
/// by `filter` when given) and reports one aggregate pass/fail summary.
///
/// Each test file is one binary, kept in the run cache: a file whose inputs
/// didn't change isn't compiled again, but its functions always run.
///
/// Each function runs in a process of its own, so what it prints is known to
/// be its own and one that ends the process doesn't take the others with it.
///
/// `bench` (`paco test --bench`) runs the `#[bench]` functions instead, one
/// at a time so they don't compete for the CPU.
fn test_command(
    path: Option<PathBuf>,
    filter: Option<String>,
    backend: BackendChoice,
    bench: bool,
) -> Result<DriverOutput, String> {
    let searched = test_project_dir(path)?;
    let mut test_files = Vec::new();
    collect_test_files(&searched, &mut test_files)?;
    test_files.sort();

    let cache = run_cache();
    let compiler = compiler_identity();
    let mut cases: Vec<TestCaseReport> = Vec::new();
    for test_file in &test_files {
        let (binary, names) = build_test_binary(test_file, &searched, backend, bench, &cache, &compiler)?;
        cases.extend(run_one_test_file(&binary, names, test_file, &searched, filter.as_deref(), bench)?);
    }

    report_test_cases(cases, bench)
}

/// `path`'s project directory: `path` itself when it is already a
/// directory, else its parent — so both `paco test` (current directory)
/// and `paco test some/file.paco` (that file's directory) say where to look
/// for tests. A path that does not exist is an error, so a typo cannot run
/// the tests of its parent. The project they belong to is `project_root`'s to
/// find.
fn test_project_dir(path: Option<PathBuf>) -> Result<PathBuf, String> {
    let path = path.unwrap_or_else(|| PathBuf::from("."));
    let metadata = fs::metadata(&path).map_err(|error| format!("failed to read `{}`: {error}", path.display()))?;
    Ok(if metadata.is_dir() { path } else { parent_dir(&path).to_path_buf() })
}

/// Every `_test.paco` file under `dir`, walked recursively (task 5.1: the
/// whole project tree rooted at the project directory — `tests/` is
/// walked too, right here, and distinguished from a colocated file only
/// later, by `is_integration_test_file`, per design.md's two-tier
/// visibility Decision). Never reaches `~/.paco/pkg` (the fetched-
/// dependency cache): this walk never leaves `dir`, and no project's own
/// directory is that cache.
fn collect_test_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
    for entry in entries {
        let entry_path = entry.map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?.path();
        if entry_path.is_dir() {
            collect_test_files(&entry_path, out)?;
            continue;
        }
        if is_test_file(&entry_path) {
            out.push(entry_path);
        }
    }
    Ok(())
}

/// Whether `test_file` is under the `tests/` of the project at `root`, and so
/// sees only what is public, rather than next to the files it tests. The two
/// may be written relative to different directories.
fn is_integration_test_file(test_file: &std::path::Path, root: &std::path::Path) -> bool {
    let (Ok(test_file), Ok(root)) = (fs::canonicalize(test_file), fs::canonicalize(or_current(root))) else {
        return false;
    };
    test_file
        .strip_prefix(root)
        .ok()
        .and_then(|relative| relative.components().next())
        .is_some_and(|component| component.as_os_str() == "tests")
}

/// `foo_test.paco`'s colocated production sibling, `foo.paco`, in the same
/// directory — may or may not exist (a `_test.paco` file with no
/// production sibling is still a valid, if unusual, test file).
fn sibling_production_file(test_file: &std::path::Path) -> PathBuf {
    let name = test_file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let base = name.strip_suffix("_test.paco").unwrap_or(name);
    test_file.with_file_name(format!("{base}.paco"))
}

fn or_current(dir: &std::path::Path) -> &std::path::Path {
    if dir.as_os_str().is_empty() { std::path::Path::new(".") } else { dir }
}

fn parent_dir(file: &std::path::Path) -> &std::path::Path {
    or_current(file.parent().unwrap_or(std::path::Path::new("")))
}

/// The files a colocated test is compiled with: `<name>.paco` and, in a
/// project, every other file of its directory that declares the same module
/// (spec §13: a directory is a module). The rest of the directory comes
/// second: a change to one of those files can make it join the module.
fn tested_files(
    test_file: &std::path::Path,
    test_module: &Module,
    in_project: bool,
) -> Result<(Vec<PathBuf>, Vec<cache::Input>), String> {
    let sibling = sibling_production_file(test_file);
    let mut files: Vec<PathBuf> = sibling.is_file().then(|| sibling.clone()).into_iter().collect();
    let Some(declared) = test_module.name.as_ref().filter(|_| in_project) else {
        return Ok((files, Vec::new()));
    };
    let dir = parent_dir(test_file);
    let entries = fs::read_dir(dir).map_err(|error| format!("failed to read `{}`: {error}", dir.display()))?;
    let (mut others, unrelated): (Vec<PathBuf>, Vec<PathBuf>) = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "paco") && !is_test_file(path))
        .filter(|path| path.file_name() != sibling.file_name())
        .partition(|path| {
            parse_file_quietly(path).and_then(|module| module.name).is_none_or(|name| name.name == declared.name)
        });
    others.sort();
    files.extend(others);
    let unrelated = unrelated.into_iter().filter_map(|path| {
        let contents = fs::read(&path).ok()?;
        Some(cache::Input::file(fs::canonicalize(&path).unwrap_or(path), &contents))
    });
    Ok((files, unrelated.collect()))
}

/// Every function tagged `#[<attribute>]` (`test` or `bench`) in `module`'s
/// own items — task 5.2's collection step. `validate_test_attribute_placement`
/// (Section 2) already guarantees every such function this can see is
/// inside a real test file, so no re-check is needed here.
fn test_function_names(module: &Module, attribute: &str) -> Vec<String> {
    module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(function) if has_attribute(function, attribute) => Some(function.name.clone()),
            _ => None,
        })
        .collect()
}

fn has_attribute(function: &FnDecl, name: &str) -> bool {
    function.attrs.iter().any(|attr| attr.name == name)
}

/// `Bencher`, appended to every module that has a `#[bench]` function
/// (spec §13: the attribute brings it into scope).
const BENCHER_SOURCE: &str = include_str!("bencher.paco");

/// The names of the sources the compiler itself adds, which are no files.
const BENCHER_FILE: &str = "<paco bench>";
const TEST_MAIN_FILE: &str = "<paco test main>";

/// Starts the line in which a test process says how its function ended.
const TEST_MARKER: &str = "PACO_TEST ";

/// `TEST_ENTRY` for a test binary: runs the function of `names` whose index
/// is the first argument in a task, and prints `PACO_TEST PASS <ns>
/// <measurement>` or `PACO_TEST FAIL <ns> <message>` last, for
/// `run_test_case` to read. A function in `should_panic` passes when its task
/// panics and fails when it returns. A benchmark is handed a fresh `Bencher`.
/// Each case is a function of its own because the time to compile a function
/// grows faster than its size.
fn synthesize_test_main(names: &[String], should_panic: &[String], bench: bool) -> String {
    let mut source = String::new();
    let mut entry = format!("fn {}() -> i64 {{\n    let paco_case = arg_at(1);\n", lowering::TEST_ENTRY);
    for (index, name) in names.iter().enumerate() {
        let task = if bench {
            // The task prints its own pass line: a `string` it returned would come back empty from `join()` (#183).
            source.push_str(&format!(
                "fn paco_bench_{index}() {{\n    \
                     let paco_start = rt_monotonic_ns();\n    \
                     let mut paco_bencher = Bencher {{ iterations: 0 as u64, nanos: 0 as u64 }};\n    \
                     {name}(&mut paco_bencher);\n    \
                     paco_report(\"PASS\", paco_start, &paco_bencher.report());\n\
                 }}\n\n"
            ));
            format!("paco_bench_{index}")
        } else {
            name.clone()
        };
        let (returned, panicked) = if should_panic.contains(name) {
            (
                "paco_report(\"FAIL\", paco_start, &\"returned without panicking, but it is tagged `#[should_panic]`\")",
                "paco_report(\"PASS\", paco_start, &\"\")",
            )
        } else {
            let returned = if bench { "{}" } else { "paco_report(\"PASS\", paco_start, &\"\")" };
            (returned, "paco_report(\"FAIL\", paco_start, &paco_panic.message())")
        };
        source.push_str(&format!(
            "fn paco_case_{index}() {{\n    \
                 let paco_start = rt_monotonic_ns();\n    \
                 let paco_task = spawn {task}();\n    \
                 match paco_task.join() {{\n        \
                     Result::Ok(_) => {returned},\n        \
                     Result::Err(paco_panic) => {panicked},\n    \
                 }}\n\
             }}\n\n"
        ));
        entry.push_str(&format!("    if paco_case == \"{index}\" {{\n        paco_case_{index}();\n    }}\n"));
    }
    entry.push_str("    0\n}\n");
    source.push_str(&entry);
    source.push_str(&format!(
        "\nfn paco_report(status: string, start: u64, text: &string) {{\n    \
             let time = uint_to_string(rt_monotonic_ns() - start);\n    \
             let head = string_concat(&string_concat(&\"{TEST_MARKER}\", &status), &\" \");\n    \
             print(string_concat(&string_concat(&head, &time), &string_concat(&\" \", text)));\n\
         }}\n"
    ));
    source
}

/// Reports each function `paco test` would call that it can't: a `#[test]`
/// takes nothing and a `#[bench]` one `&mut Bencher`. Left to the generated
/// entry, the error would point at a call in a file that doesn't exist.
fn check_test_signatures(module: &Module, bench: bool, reporter: &mut Reporter) {
    let attribute = if bench { "bench" } else { "test" };
    for item in &module.items {
        let Item::Fn(function) = item else { continue };
        if !has_attribute(function, attribute) {
            continue;
        }
        let (valid, parameters) = if bench {
            (matches!(function.params.as_slice(), [param] if is_mut_bencher(&param.ty)), "b: &mut Bencher")
        } else {
            (function.params.is_empty(), "")
        };
        if !valid {
            let message = format!("a `#[{attribute}]` function must be `fn {}({parameters})`", function.name);
            reporter.push(Diagnostic::error("PACO-E0305", function.span, message));
        }
    }
}

/// Whether `ty` is written as a `&mut` of a `Bencher`. Only the last name is
/// compared: this runs before imports are resolved, and `core` may have any
/// alias. Which `Bencher` it names is for the type checker to say.
fn is_mut_bencher(ty: &Ty) -> bool {
    let Ty::Borrow { mutable: true, ty, .. } = ty else { return false };
    let path = match &**ty {
        Ty::Path(path, _) => path,
        Ty::Generic { path, args, .. } if args.is_empty() => path,
        _ => return false,
    };
    path.last().is_some_and(|name| name == "Bencher")
}

/// The binary of one test file and the functions it can run, by index:
/// every `#[test]` of the file, or every `#[bench]` with `bench`. It comes
/// from `cache` when nothing it was built from changed. Which functions to
/// run is not part of what is built, so a filter doesn't compile again.
pub fn build_test_binary(
    test_file: &std::path::Path,
    searched: &std::path::Path,
    backend: BackendChoice,
    bench: bool,
    cache: &cache::Cache,
    compiler: &str,
) -> Result<(PathBuf, Vec<String>), String> {
    let mut sources = SourceMap::new();
    let mut reporter = Reporter::new();
    let ParsedFile { module, qualified_heads: heads, .. } = parse_file(test_file, &mut sources, &mut reporter)?;
    check_test_signatures(&module, bench, &mut reporter);
    if reporter.has_errors() {
        return Err(emit(&reporter, &sources));
    }
    let names = test_function_names(&module, if bench { "bench" } else { "test" });

    let root = project_root(parent_dir(test_file)).unwrap_or_else(|| searched.to_path_buf());
    let colocated = !is_integration_test_file(test_file, &root);
    let uses = if colocated { parent_dir(test_file) } else { or_current(&root) };
    let project = project_root(uses);
    let mut key = debug_key(compiler, backend);
    key.settings.push(format!("{} colocated={colocated}", if bench { "bench" } else { "test" }));
    key.settings.push(format!("uses={} project={project:?}", uses.display()));

    let entry = listed(cached(test_file, cache, &key, |output| {
        let tested = colocated.then_some(project.is_some());
        let test = ParsedTest { module, heads, names: &names, bench };
        compile_test_binary(test_file, test, tested, sources, reporter, uses, debug_options(backend), output)
    })?)?;
    Ok((entry.binary, names))
}

/// A parsed test file and the functions of it that its binary runs.
struct ParsedTest<'a> {
    module: Module,
    heads: Vec<(String, Span)>,
    names: &'a [String],
    bench: bool,
}

/// Compiles a test file with `synthesize_test_main`'s entry through the
/// pipeline `paco build` uses. A colocated test, one with `tested`, is
/// merged with the files it tests; `tested` says whether it is in a project.
#[allow(clippy::too_many_arguments)]
fn compile_test_binary(
    test_file: &std::path::Path,
    test: ParsedTest<'_>,
    tested: Option<bool>,
    mut sources: SourceMap,
    mut reporter: Reporter,
    uses: &std::path::Path,
    options: BuildOptions,
    output: &std::path::Path,
) -> Result<Compilation, String> {
    let ParsedTest { module: test_module, mut heads, names, bench } = test;
    let should_panic = test_function_names(&test_module, "should_panic");
    let mut inputs = Vec::new();
    let mut module = match tested {
        None => test_module,
        Some(in_project) => {
            let mut module = Module { name: None, items: Vec::new(), span: test_module.span };
            let (files, others) = tested_files(test_file, &test_module, in_project)?;
            inputs = others;
            for file in files {
                let ParsedFile { module: tested, qualified_heads: tested_heads, .. } =
                    parse_file(&file, &mut sources, &mut reporter)?;
                module.name = module.name.or(tested.name);
                module.items.extend(tested.items);
                heads.extend(tested_heads);
            }
            module.name = module.name.or(test_module.name.clone());
            merge_test_items(module, test_module)
        }
    };

    let ParsedFile { module: main_module, qualified_heads: main_heads, .. } = parse_source(
        std::path::Path::new(TEST_MAIN_FILE),
        synthesize_test_main(names, &should_panic, bench),
        &mut sources,
        &mut reporter,
    )?;
    heads.extend(main_heads);
    module.items.extend(main_module.items);

    let mut compilation =
        compile_parsed_module(module, heads, test_file, sources, reporter, Some(uses.to_path_buf()), options, output)?;
    compilation.inputs.extend(inputs);
    Ok(compilation)
}

/// Runs function `index` of `binary` and reads how it ended. One whose
/// process ended before saying so has failed.
fn run_test_case(binary: &std::path::Path, index: usize, name: &str) -> Result<TestCaseReport, String> {
    let start = std::time::Instant::now();
    let run = std::process::Command::new(binary)
        .arg(index.to_string())
        .output()
        .map_err(|error| format!("failed to run `{}`: {error}", binary.display()))?;
    let elapsed = start.elapsed().as_nanos() as u64;
    let stdout = String::from_utf8_lossy(&run.stdout);
    let report = |message, detail: &str, output: &str, duration_ns| TestCaseReport {
        name: name.to_string(),
        message,
        detail: detail.to_string(),
        output: output.to_string(),
        duration_ns,
    };
    let ended = stdout.rfind(TEST_MARKER).and_then(|at| {
        let mut words = stdout[at + TEST_MARKER.len()..].splitn(3, ' ');
        Some((at, words.next()?, words.next()?.parse().ok()?, words.next()?.trim_end()))
    });
    Ok(match ended {
        Some((at, "PASS", time, detail)) => report(None, detail, &stdout[..at], time),
        Some((at, _, time, message)) => report(Some(message.to_string()), "", &stdout[..at], time),
        None => {
            let status = run.status.code().map_or("a signal".to_string(), |code| format!("exit status {code}"));
            let stderr = String::from_utf8_lossy(&run.stderr);
            let message = format!("the test process ended ({status}) before the test did; stderr: {}", stderr.trim());
            report(Some(message), "", &stdout, elapsed)
        }
    })
}

/// Runs the functions `cases` of `binary`, each an index and a name, `jobs`
/// at a time and reports them in the same order.
fn run_test_cases(
    binary: &std::path::Path,
    cases: &[(usize, String)],
    jobs: usize,
) -> Result<Vec<TestCaseReport>, String> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let worker = || {
        let mut done = Vec::new();
        loop {
            let position = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some((index, name)) = cases.get(position) else { return done };
            done.push((position, run_test_case(binary, *index, name)));
        }
    };
    let mut done = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs.min(cases.len())).map(|_| scope.spawn(worker)).collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_default()).collect::<Vec<_>>()
    });
    done.sort_by_key(|(position, _)| *position);
    done.into_iter().map(|(_, report)| report).collect()
}

/// Runs the functions `names` of a test file's `binary` that `filter`
/// matches and collects their reports, each name qualified by the file's
/// path in the project, so that two files can have a test of the same name.
fn run_one_test_file(
    binary: &std::path::Path,
    names: Vec<String>,
    test_file: &std::path::Path,
    project_dir: &std::path::Path,
    filter: Option<&str>,
    bench: bool,
) -> Result<Vec<TestCaseReport>, String> {
    let selected: Vec<(usize, String)> =
        names.into_iter().enumerate().filter(|(_, name)| filter.is_none_or(|part| name.contains(part))).collect();
    let relative = test_file.strip_prefix(project_dir).unwrap_or(test_file);
    let jobs = if bench { 1 } else { std::thread::available_parallelism().map_or(1, usize::from) };
    let mut reports = run_test_cases(binary, &selected, jobs)?;
    for report in &mut reports {
        report.name = format!("{}::{}", relative.display(), report.name);
    }
    Ok(reports)
}

/// Task 5.3's reporting: a summary line per case, a failing case's panic
/// message shown (a passing case's is not — there is none to show, by
/// construction), overall counts, and a non-zero process exit when any
/// case failed — via `Err`, the same convention `Commands::Run` already
/// uses for a nonzero program exit (`main.rs` exits 1 on any `Err`). A
/// passing benchmark's line shows its measurement instead of `ok`.
fn report_test_cases(cases: Vec<TestCaseReport>, bench: bool) -> Result<DriverOutput, String> {
    let total = cases.len();
    let passed = cases.iter().filter(|case| case.message.is_none()).count();
    let failed = total - passed;
    if json::active() {
        cases.iter().for_each(|case| json::push(&test_case_object(case)));
        json::result("passed", passed);
        json::result("failed", failed);
    }
    let (word, noun) = if bench { ("bench", "benchmark") } else { ("test", "test") };

    let mut summary = format!("running {total} {noun}{}\n", if total == 1 { "" } else { "s" });
    for case in &cases {
        let outcome = match &case.message {
            Some(_) => "FAILED",
            None if case.detail.is_empty() => "ok",
            None => &case.detail,
        };
        summary.push_str(&format!("{word} {} ... {outcome}\n", case.name));
    }
    if failed > 0 {
        summary.push_str("\nfailures:\n");
        for case in cases.iter().filter(|case| case.message.is_some()) {
            summary.push_str(&format!("\n---- {} ----\n{}\n", case.name, case.message.as_deref().unwrap_or_default()));
            if !case.output.is_empty() {
                summary.push_str(&format!("output:\n{}", case.output));
            }
        }
        summary.push('\n');
    }
    summary.push_str(&format!(
        "test result: {}. {passed} passed; {failed} failed\n",
        if failed == 0 { "ok" } else { "FAILED" }
    ));

    if failed > 0 && json::active() {
        return Err(String::new());
    }
    if failed > 0 { Err(summary) } else { Ok(DriverOutput { stdout: summary, stderr: String::new() }) }
}

fn test_case_object(case: &TestCaseReport) -> serde_json::Value {
    let mut object = json!({"type": "test", "name": case.name});
    if let Some(message) = &case.message {
        object["status"] = json!("fail");
        object["message"] = json!(message);
        object["output"] = json!(case.output);
    } else if let Some((per_iteration, iterations)) =
        case.detail.trim_end_matches(" iterations)").split_once(" ns/iter (")
    {
        object["status"] = json!("bench");
        object["ns_per_iter"] = json!(per_iteration.parse::<u64>().ok());
        object["iterations"] = json!(iterations.parse::<u64>().ok());
        return object;
    } else {
        object["status"] = json!("pass");
    }
    object["duration_ns"] = json!(case.duration_ns);
    object
}

#[cfg(test)]
mod domain_resolution_tests {
    use super::*;

    /// `name` in a scratch directory of its own, not created yet.
    fn temp_dir(name: &str) -> crate::scratch::Scratch {
        crate::scratch::dir(name).child(name)
    }

    const COMMIT: &str = "84b1d16000000000000000000000000000000000";

    /// The directory of `dependency_path` at `COMMIT`, with
    /// `src/<last-declared-segment>.paco`.
    fn fake_cache_dir(root: &std::path::Path, dependency_path: &str) -> PathBuf {
        let dir = pkg_cache::cache_dir_for(root, dependency_path, COMMIT);
        fs::create_dir_all(dir.join("src")).unwrap();
        let file_name = manifest::key_segments(dependency_path).pop().unwrap();
        fs::write(dir.join("src").join(format!("{file_name}.paco")), "pub fn value() -> i64 { 1 }\n").unwrap();
        dir
    }

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|s| s.to_string()).collect()
    }

    fn resolve(
        project: Option<&Result<ProjectManifest, String>>,
        segments: &[&str],
    ) -> Result<(PathBuf, String), String> {
        resolve_domain_use_path(project, None, &path(segments), "example.com/team/json")
    }

    #[test]
    fn no_paco_mod_is_a_clear_error() {
        let error = resolve(None, &["example", "com", "team", "json"]).unwrap_err();
        assert!(error.contains("paco.mod"), "{error}");
    }

    #[test]
    fn a_broken_project_manifest_propagates_its_error() {
        let broken: Result<ProjectManifest, String> =
            Err("paco.mod is missing the required `module` field".to_string());
        let error = resolve(Some(&broken), &["example", "com", "team", "json"]).unwrap_err();
        assert!(error.contains("module"), "{error}");
    }

    fn project(
        dependencies: Vec<(String, manifest::DependencySource)>,
        packages: Vec<manifest::LockedPackage>,
        cache_root: PathBuf,
    ) -> Result<ProjectManifest, String> {
        Ok(ProjectManifest {
            manifest: manifest::Manifest {
                module: "m".to_string(),
                dependencies,
                paco: None,
                ffi: Vec::new(),
                unstable: Vec::new(),
            },
            lock: manifest::Lockfile { packages },
            cache_root: cache_root.clone(),
            project_dir: cache_root,
        })
    }

    #[test]
    fn no_matching_dependency_names_paco_get_or_paco_mod() {
        let project = project(vec![], vec![], temp_dir("no_dep").to_path_buf());
        let error = resolve(Some(&project), &["example", "com", "team", "json"]).unwrap_err();
        assert!(error.contains("paco get"), "{error}");
        assert!(error.contains("paco.mod"), "{error}");
    }

    #[test]
    fn a_declared_but_never_fetched_dependency_says_run_paco_get() {
        let project = project(
            vec![("example.com/team/json".to_string(), manifest::DependencySource::Tag("v1.0.0".to_string()))],
            vec![],
            temp_dir("never_fetched").to_path_buf(),
        );
        let error = resolve(Some(&project), &["example", "com", "team", "json"]).unwrap_err();
        assert!(error.contains("paco get"), "{error}");
    }

    #[test]
    fn a_commit_that_is_not_in_the_cache_says_run_paco_get() {
        let root = temp_dir("mismatch");
        fake_cache_dir(&root, "example.com/team/json");
        let project = project(
            vec![("example.com/team/json".to_string(), manifest::DependencySource::Tag("v1.0.0".to_string()))],
            vec![manifest::LockedPackage {
                path: "example.com/team/json".to_string(),
                tag: Some("v1.0.0".to_string()),
                commit: "0000000000000000000000000000000000000".to_string(),
                ..Default::default()
            }],
            root.to_path_buf(),
        );

        let error = resolve(Some(&project), &["example", "com", "team", "json"]).unwrap_err();

        assert!(error.contains("paco get"), "{error}");
    }

    #[test]
    fn an_exact_dependency_match_with_empty_remainder_resolves_to_the_last_declared_segment() {
        let root = temp_dir("exact");
        let dir = fake_cache_dir(&root, "example.com/team/json");
        let project = project(
            vec![("example.com/team/json".to_string(), manifest::DependencySource::Tag("v1.0.0".to_string()))],
            vec![manifest::LockedPackage {
                path: "example.com/team/json".to_string(),
                tag: Some("v1.0.0".to_string()),
                commit: COMMIT.to_string(),
                ..Default::default()
            }],
            root.to_path_buf(),
        );

        let (resolved, dependency) = resolve(Some(&project), &["example", "com", "team", "json"]).unwrap();

        assert_eq!(resolved, dir.join("src").join("json.paco"));
        assert_eq!(dependency, "example.com/team/json");
    }

    #[test]
    fn a_multi_module_dependency_resolves_its_remainder_under_the_cache_src_dir() {
        let root = temp_dir("multi");
        let dir = fake_cache_dir(&root, "example.com/team/toolkit");
        fs::write(dir.join("src").join("helper.paco"), "pub fn value() -> i64 { 2 }\n").unwrap();
        let project = project(
            vec![("example.com/team/toolkit".to_string(), manifest::DependencySource::Tag("v1.0.0".to_string()))],
            vec![manifest::LockedPackage {
                path: "example.com/team/toolkit".to_string(),
                tag: Some("v1.0.0".to_string()),
                commit: COMMIT.to_string(),
                ..Default::default()
            }],
            root.to_path_buf(),
        );

        let (resolved, _) = resolve(Some(&project), &["example", "com", "team", "toolkit", "helper"]).unwrap();

        assert_eq!(resolved, dir.join("src").join("helper.paco"));
    }

    #[test]
    fn a_branch_dependency_resolves_via_its_locked_commit() {
        let root = temp_dir("branch");
        let dir = fake_cache_dir(&root, "example.com/team/dev");
        let project = project(
            vec![("example.com/team/dev".to_string(), manifest::DependencySource::Branch("main".to_string()))],
            vec![manifest::LockedPackage {
                path: "example.com/team/dev".to_string(),
                branch: Some("main".to_string()),
                commit: COMMIT.to_string(),
                ..Default::default()
            }],
            root.to_path_buf(),
        );

        let (resolved, _) = resolve(Some(&project), &["example", "com", "team", "dev"]).unwrap();

        assert_eq!(resolved, dir.join("src").join("dev.paco"));
    }

    #[test]
    fn a_rev_dependency_resolves_via_its_locked_commit() {
        let root = temp_dir("rev");
        let dir = fake_cache_dir(&root, "example.com/team/pinned");
        let project = project(
            vec![("example.com/team/pinned".to_string(), manifest::DependencySource::Rev("a1b2c3d".to_string()))],
            vec![manifest::LockedPackage {
                path: "example.com/team/pinned".to_string(),
                rev: Some("a1b2c3d".to_string()),
                commit: COMMIT.to_string(),
                ..Default::default()
            }],
            root.to_path_buf(),
        );

        let (resolved, _) = resolve(Some(&project), &["example", "com", "team", "pinned"]).unwrap();

        assert_eq!(resolved, dir.join("src").join("pinned.paco"));
    }

    #[test]
    fn a_path_dependency_resolves_relative_to_the_project_dir_with_no_lock_entry_needed() {
        let root = temp_dir("path_dep");
        let local_dir = root.join("local");
        fs::create_dir_all(local_dir.join("src")).unwrap();
        fs::write(local_dir.join("src").join("local.paco"), "pub fn value() -> i64 { 1 }\n").unwrap();
        let project = project(
            vec![("example.com/team/local".to_string(), manifest::DependencySource::Path("local".to_string()))],
            vec![],
            root.to_path_buf(),
        );

        let (resolved, _) = resolve(Some(&project), &["example", "com", "team", "local"]).unwrap();

        assert_eq!(resolved, local_dir.join("src").join("local.paco"));
    }

    // --- `extract-domain-libraries` task 4.1: the alias table ---

    #[test]
    fn moved_std_module_matches_only_the_three_moved_modules() {
        assert_eq!(moved_std_module(&path(&["stdlib", "numerics"])), Some(("numerics", "tensor")));
        assert_eq!(moved_std_module(&path(&["stdlib", "math"])), Some(("math", "math")));
        assert_eq!(moved_std_module(&path(&["stdlib", "blas"])), Some(("blas", "blas")));
    }

    #[test]
    fn moved_std_module_leaves_unmoved_std_modules_and_non_std_paths_alone() {
        assert_eq!(moved_std_module(&path(&["stdlib", "string"])), None);
        assert_eq!(moved_std_module(&path(&["stdlib", "autodiff"])), None);
        assert_eq!(moved_std_module(&path(&["stdlib", "core"])), None);
        assert_eq!(moved_std_module(&path(&["numerics"])), None);
        assert_eq!(moved_std_module(&path(&["example", "com", "numerics"])), None);
    }

    // --- `extract-domain-libraries` task 4.2: the missing-library hint ---

    fn e0306(sources: &mut SourceMap, message: &str) -> Diagnostic {
        let file = sources.add_file("main.paco", "fn main() {}\n".to_string());
        Diagnostic::error("PACO-E0306", Span::new(file, 0, 1), format!("type is not supported yet: {message}"))
    }

    #[test]
    fn tensor_hint_replaces_e0306_for_bare_tensor_and_notes_paco_get_when_undeclared() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0306(&mut sources, "Tensor"));

        apply_tensor_missing_library_hint(&mut reporter, None);

        let diagnostic = &reporter.diagnostics()[0];
        assert_eq!(diagnostic.code(), "PACO-E0903");
        assert!(
            diagnostic.primary().message.contains("use github.com/pacolang/tensor;"),
            "{}",
            diagnostic.primary().message
        );
        assert!(
            diagnostic.notes().iter().any(|note| note.contains("\"github.com/pacolang/tensor\" = \"v0.1.0-rc.2\"")),
            "{:?}",
            diagnostic.notes()
        );
    }

    #[test]
    fn tensor_hint_also_matches_a_qualified_tensor_path() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0306(&mut sources, "tensor::Tensor"));
        reporter.push(e0306(&mut sources, "numerics::Tensor"));

        apply_tensor_missing_library_hint(&mut reporter, None);

        assert!(reporter.diagnostics().iter().all(|diagnostic| diagnostic.code() == "PACO-E0903"));
    }

    #[test]
    fn tensor_hint_omits_the_paco_get_note_when_the_dependency_is_already_declared() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0306(&mut sources, "Tensor"));
        let project = project(
            vec![("github.com/pacolang/tensor".to_string(), manifest::DependencySource::Tag("v0.1.0".to_string()))],
            vec![],
            temp_dir("tensor_hint_declared").to_path_buf(),
        );

        apply_tensor_missing_library_hint(&mut reporter, Some(&project));

        let diagnostic = &reporter.diagnostics()[0];
        assert_eq!(diagnostic.code(), "PACO-E0903");
        assert!(diagnostic.notes().is_empty(), "{:?}", diagnostic.notes());
    }

    #[test]
    fn tensor_hint_leaves_an_unrelated_e0306_diagnostic_alone() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0306(&mut sources, "Frobnicator"));

        apply_tensor_missing_library_hint(&mut reporter, None);

        assert_eq!(reporter.diagnostics()[0].code(), "PACO-E0306");
    }

    fn e0314(sources: &mut SourceMap, method: &str, type_name: &str) -> Diagnostic {
        let file = sources.add_file("main.paco", "fn main() {}\n".to_string());
        Diagnostic::error("PACO-E0314", Span::new(file, 0, 1), format!("method `{method}` not found for `{type_name}`"))
    }

    #[test]
    fn stdlib_method_hint_names_the_module_that_defines_the_method() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0314(&mut sources, "len", "string"));

        apply_stdlib_method_hint(&mut reporter);

        assert_eq!(
            reporter.diagnostics()[0].notes(),
            ["`len` for `string` is defined in `stdlib::string`; add `use stdlib::string;`"]
        );
    }

    #[test]
    fn stdlib_method_hint_leaves_a_method_no_stdlib_module_defines_alone() {
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        reporter.push(e0314(&mut sources, "frobnicate", "string"));

        apply_stdlib_method_hint(&mut reporter);

        assert!(reporter.diagnostics()[0].notes().is_empty(), "{:?}", reporter.diagnostics()[0].notes());
    }

    // --- `extract-domain-libraries` task 4.3: `paco mod migrate` ---

    #[test]
    fn add_dependency_line_inserts_right_after_an_existing_dependencies_header() {
        let manifest = "module = \"m\"\n\n[dependencies]\n\"example.com/team/json\" = \"v1.0.0\"\n";
        let updated = add_dependency_line(manifest, "github.com/pacolang/tensor", "v0.1.0");
        assert!(updated.contains("\"github.com/pacolang/tensor\" = \"v0.1.0\"\n"), "{updated}");
        let parsed = manifest::Manifest::parse(&updated).unwrap();
        assert_eq!(parsed.dependencies.len(), 2);
    }

    #[test]
    fn add_dependency_line_appends_a_new_table_when_none_exists() {
        let manifest = "module = \"m\"\n";
        let updated = add_dependency_line(manifest, "github.com/pacolang/tensor", "v0.1.0");
        let parsed = manifest::Manifest::parse(&updated).unwrap();
        assert_eq!(
            parsed.dependencies,
            vec![("github.com/pacolang/tensor".to_string(), manifest::DependencySource::Tag("v0.1.0".to_string()))]
        );
    }

    #[test]
    fn locate_method_name_finds_a_multiline_oddly_spaced_call() {
        let source = "fn f() {\n    a\n        .   add  (&b)\n}\n";
        let receiver_end = source.find(" .   add").unwrap();
        let call_end = source[receiver_end..].find(')').unwrap() + receiver_end + 1;

        let (start, end) = locate_method_name(source, receiver_end, call_end, "add").unwrap();

        assert_eq!(&source[start..end], "add");
    }

    #[test]
    fn locate_method_name_does_not_match_a_longer_identifier_that_starts_with_the_method_name() {
        let source = "a.add_all(&b)";
        assert_eq!(locate_method_name(source, 1, source.len(), "add"), None);
    }
}

#[cfg(test)]
mod prelude_tests {
    use super::*;

    #[test]
    fn is_test_file_recognizes_only_the_underscore_test_suffix() {
        assert!(is_test_file(std::path::Path::new("foo_test.paco")));
        assert!(!is_test_file(std::path::Path::new("foo.paco")));
        assert!(!is_test_file(std::path::Path::new("footest.paco")));
    }

    #[test]
    fn no_std_core_directory_seeds_nothing() {
        let root = crate::scratch::dir("missing");
        let result = load_prelude_from(&root, &mut SourceMap::new()).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn std_core_files_are_parsed_and_merged() {
        let root = crate::scratch::dir("merge");
        let core_dir = root.join("core");
        fs::create_dir_all(&core_dir).unwrap();
        fs::write(core_dir.join("a.paco"), "pub fn one() -> i64 { 1 }\n").unwrap();
        fs::write(core_dir.join("b.paco"), "pub fn two() -> i64 { 2 }\n").unwrap();

        let module = load_prelude_from(&root, &mut SourceMap::new()).unwrap().expect("expected a merged module");
        let names: Vec<&str> = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) => Some(function.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"one"));
        assert!(names.contains(&"two"));
    }

    #[test]
    fn std_core_test_files_are_skipped() {
        let root = crate::scratch::dir("skip_test_file");
        let core_dir = root.join("core");
        fs::create_dir_all(&core_dir).unwrap();
        fs::write(core_dir.join("a.paco"), "pub fn one() -> i64 { 1 }\n").unwrap();
        fs::write(core_dir.join("a_test.paco"), "pub fn hidden() -> i64 { 2 }\n").unwrap();

        let module = load_prelude_from(&root, &mut SourceMap::new()).unwrap().expect("expected a merged module");
        let names: Vec<&str> = module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) => Some(function.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["one"]);
        assert!(!names.contains(&"hidden"));
    }
}

/// `unit-testing` tasks 4.1/4.2: the two `_test.paco` visibility modes,
/// driven directly (not through `paco test` discovery, which is Section 5
/// and not built yet).
#[cfg(test)]
mod test_file_visibility_tests {
    use super::*;

    fn write_project_with_private_fn(dir: &std::path::Path) {
        fs::write(dir.join("paco.mod"), "module = \"example.com/myproject\"\n").unwrap();
        fs::write(dir.join("amount.paco"), "fn private_helper() -> i64 { 42 }\n").unwrap();
    }

    /// spec.md's "A tests/-located test file cannot see private items"
    /// scenario.
    #[test]
    fn tests_dir_file_gets_the_same_visibility_error_an_external_consumer_would() {
        let dir = crate::scratch::dir("tests_dir_private");
        write_project_with_private_fn(&dir);
        fs::create_dir_all(dir.join("tests")).unwrap();
        let test_file = dir.join("tests").join("amount_test.paco");
        fs::write(&test_file, "use amount;\n\nfn call_helper() -> i64 {\n    amount::private_helper()\n}\n").unwrap();

        let error = match check_program_at(test_file, Some(dir.to_path_buf()), Through::Types) {
            Ok(_) => panic!("expected a visibility error, got success"),
            Err(error) => error,
        };
        assert!(error.contains("PACO-E0333"), "{error}");
        assert!(error.contains("private_helper"), "{error}");
    }

    /// spec.md's "A src/-located test file sees private items" scenario,
    /// via `merge_test_items` + `check_parsed_module`.
    #[test]
    fn colocated_file_keeps_full_same_module_access_via_merge() {
        let dir = crate::scratch::dir("colocated_private");
        let production_file = dir.join("amount.paco");
        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        let ParsedFile { module: production_module, qualified_heads: heads, .. } = parse_source(
            &production_file,
            "fn private_helper() -> i64 { 42 }\n".to_string(),
            &mut sources,
            &mut reporter,
        )
        .unwrap();
        let ParsedFile { module: test_module, .. } = parse_source(
            &dir.join("amount_test.paco"),
            "fn call_helper() -> i64 {\n    private_helper()\n}\n".to_string(),
            &mut sources,
            &mut reporter,
        )
        .unwrap();
        let merged = merge_test_items(production_module, test_module);

        match check_parsed_module(merged, heads, &production_file, sources, reporter, None, Through::Types) {
            Ok(checked) => assert!(!checked.reporter.has_errors(), "colocated merge reported an error"),
            Err(error) => panic!("colocated test file should see the private function: {error}"),
        }
    }

    /// Regression: the same private function, called the same way, is
    /// accepted from a colocated (merged) test file and rejected from a
    /// `tests/`-located one — the two modes stay distinguished by
    /// location, not accidentally merged into one behavior.
    #[test]
    fn colocated_and_tests_dir_visibility_are_distinguished_by_location() {
        let dir = crate::scratch::dir("side_by_side");
        write_project_with_private_fn(&dir);
        let production_file = dir.join("amount.paco");

        let mut sources = SourceMap::new();
        let mut reporter = Reporter::new();
        let ParsedFile { module: production_module, qualified_heads: heads, .. } =
            parse_source(&production_file, fs::read_to_string(&production_file).unwrap(), &mut sources, &mut reporter)
                .unwrap();
        let ParsedFile { module: test_module, .. } = parse_source(
            &dir.join("amount_test.paco"),
            "fn call_helper() -> i64 {\n    private_helper()\n}\n".to_string(),
            &mut sources,
            &mut reporter,
        )
        .unwrap();
        let merged = merge_test_items(production_module, test_module);
        match check_parsed_module(merged, heads, &production_file, sources, reporter, None, Through::Types) {
            Ok(checked) => assert!(!checked.reporter.has_errors(), "colocated merge reported an error"),
            Err(error) => panic!("colocated test file should see the private function: {error}"),
        }

        fs::create_dir_all(dir.join("tests")).unwrap();
        let tests_dir_file = dir.join("tests").join("amount_test.paco");
        fs::write(&tests_dir_file, "use amount;\n\nfn call_helper() -> i64 {\n    amount::private_helper()\n}\n")
            .unwrap();
        let tests_dir_error = match check_program_at(tests_dir_file, Some(dir.to_path_buf()), Through::Types) {
            Ok(_) => panic!("expected a visibility error, got success"),
            Err(error) => error,
        };
        assert!(tests_dir_error.contains("PACO-E0333"), "{tests_dir_error}");
    }
}

#[cfg(test)]
mod check_count_tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// The name of each module this thread checked.
        pub(super) static CHECKED: RefCell<Vec<Option<String>>> = const { RefCell::new(Vec::new()) };
    }

    #[test]
    fn a_program_with_compile_time_code_is_checked_once() {
        let source = "module source;\n\nuse stdlib::time;\n\nconst SECONDS: i64 = comptime { 3 + 4 };\n\n\
                      fn main() {\n    time::sleep(time::Duration::seconds(SECONDS as u64));\n}\n";
        for check in [check_source, |source: &str| lower_source(source, paco_mir::Profile::Release)] {
            CHECKED.take();
            check(source).unwrap();
            let mut checked = CHECKED.take();
            checked.sort();
            // The prelude has no `module` line.
            assert_eq!(checked, [None, Some("source".to_string()), Some("time".to_string())]);
        }
    }
}

#[cfg(test)]
mod derivable_tests {
    use super::*;

    fn derivable(source: &str) -> HashMap<String, String> {
        let mut sources = SourceMap::new();
        let file = sources.add_file("main.paco", source);
        let mut reporter = Reporter::new();
        let tokens = lex(source, file, &mut reporter);
        derivable_traits(&parse_unplaced(&tokens, &mut reporter).expect("the source parses"))
    }

    #[test]
    fn a_derivable_trait_names_its_function() {
        let traits = derivable("#[derivable(derive_display)]\ntrait Display { fn fmt(&self) -> string; }");
        assert_eq!(traits, HashMap::from([("Display".to_string(), "derive_display".to_string())]));
    }

    #[test]
    fn a_trait_without_the_attribute_is_not_derivable() {
        assert!(derivable("trait Display { fn fmt(&self) -> string; }").is_empty());
    }
}
