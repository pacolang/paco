# Paco — agent context
 
**Read this file every time you touch Paco code in this repo.**
 
When the real code diverges from this file, the code wins, and this file
should be updated.
 
## 1. Required reading
 
Before generating, editing, or reviewing any `.paco` file:
 
1. Read `docs/design/spec.md` (what the language is).
2. Read `context.md`. It has two tables: "Settled" (each decision, the spec
   section that states it, and the RFC or issue that records it) and "Open"
   (each question and its issue). Do not reopen a settled decision without
   justification, and do not settle an open one silently.
3. Scan the module you'll modify for existing conventions, then match them.
   The compiler lives in `compiler/` (Rust), the runtime in `runtime/` (Rust),
   and the standard library in `stdlib/` (Paco). `tests/conformance/` holds
   the compiler's own test fixtures; runnable example programs live in the
   separate [`pacolang/examples`](https://github.com/pacolang/examples)
   repository.
4. To learn what a function takes or what something is, ask `paco query sig <symbol>`
   or `paco query doc <symbol>` (`stdlib::string::trim`, `geo/shape::area`) before you
   read the module's source.
This is not optional. Paco has its own idioms — guessing leads to code that
doesn't compile or that contradicts the design.
 
## 2. How to write Paco

[`docs/guide/`](docs/guide/) is the reference: `overview.md` first, then the topics the
change touches (`syntax`, `ownership`, `errors`, `traits`, `closures`, `concurrency`,
`modules`, `testing`, `stdlib`, `comptime`, `tensors`, `ffi`). `paco guide` and
`paco guide <topic>` print the same text.

The guide says how to write what the compiler accepts today; the spec says why, and
what the language is meant to be. When a change makes something new possible, or
changes a rule, the guide changes in the same pull request. `cargo test` compiles
every `paco` block in it.

- **What Paco is for**: general-purpose programming — services, CLIs, games,
  critical flows, compilers and AI systems on one foundation, in one binary.
  **No Python interop**: the boundary is the C ABI. When two designs conflict,
  memory safety and the single binary come first; then the one a reader can check
  locally, then the simpler one to use, then the faster one (spec §0).

## 3. Project commands
 
```
paco new <name>             create <name>/ with paco.mod, main.paco, .gitignore and AGENTS.md
paco guide [topic]          how to write Paco, as text built into the compiler
paco run [file] [-- args]   build (cached) + run; same binary as `paco build`
paco build [file] [-o path] build (dev backend) -> single binary. Files next to
                            paco.mod build <module>; any other file, <file>
paco build --release        build (optimizing backend, no symbols; --symbols keeps them)
paco build --target=<triple>  cross-compilation
paco check <file>           parse + types + borrow check, no codegen
paco fix [path] [--dry-run] make the fixes that `paco check` marks mechanical
paco test [path]            run #[test] functions
paco test --bench [path]    run #[bench] functions instead, one at a time
paco fmt <file> [--write]   canonical formatter (non-negotiable)
paco query <question> <symbol>  type, def, refs, sig, doc or outline, as JSON
paco query todos [path]     each `todo()`, with the type that belongs there
paco rename <symbol> <name> [--write]  rename in the whole project, checked before writing
paco lsp                    language server over stdin/stdout, started by an editor
paco clean [file]           wipe build artifacts
paco clean --cache          empty the build cache
paco update [--check]       install the latest release (--check only says), over a script install
paco --version              print the version (compiler, runtime and stdlib share it)
```

`paco run` keeps binaries in a build cache keyed by every input's content:
`PACO_CACHE`, else `$XDG_CACHE_HOME/paco`, else `~/.cache/paco`. A panic
prints `panic at <file>:<line>:<column>: <message>` on stderr and exits with
status 101; debug builds (including `paco run`) follow it with one
`   at <function> (<file>:<line>:<column>)` line per Paco call.
 
### Modules and dependencies (decentralized)
 
There is no central package registry. A dependency is identified by the URL of
its source repository and pinned to a version-control tag (semantic versioning).
The manifest is `paco.mod`; a lock file pins exact resolved versions.
 
```
paco mod init <module-path>   create paco.mod in the current directory
paco get [path]               fetch the dependencies in paco.mod, and theirs
paco mod tidy                 sync paco.mod with the imports used in code
paco mod migrate              rewrite imports that moved from stdlib to a library
```
 
In code, external modules are imported by their module path (URL-like), e.g.
`use example.com/team/json`. Standard-library modules use the short `stdlib::` path.
To add a dependency, list its URL and tag under `[dependencies]` in `paco.mod`,
then run `paco get`.
A dependency that contains `extern` or `unsafe` is `PACO-E1010` until the project
lists it in `ffi = ["example.com/team/fastlib"]`, above `[dependencies]`. That grants
it trust, so ask the user before adding an entry.

**`stdlib` versus a library import.** `stdlib` (short path, no host) is the
small, domain-neutral core: the prelude, `string`, `io`, `sync`, `collections`,
`autodiff`, `dims`. It admits a module only for one of four checkable reasons
(`#[builtin]`, a prelude entry, a `paco_rt_*`/`extern` symbol, or every official
library's public signature needing it) — see `docs/ecosystem.md`, governed by
[RFC 0015, standard library scope](https://github.com/pacolang/rfcs/blob/main/text/0015-standard-library-scope.md).
Domain libraries — `Tensor`, `Matrix`, `DataFrame`, BLAS — are imported by
their full path (`use github.com/pacolang/tensor`), fetched with `paco get`,
and versioned independently of the compiler. Never add a compiler feature, a
diagnostic, or a `stdlib` module because it happens to be useful for one type.
 
## 4. House rules
 
- Don't use `try`/`catch` or exceptions; use `Result`/`Option` + `?`.
- Don't use `null`; absence is `Option::None`.
- Don't write `self` (move) on a method that only reads — use `&self`. The
  compiler warns.
- Don't share data across tasks without `Arc` + explicit synchronization; what
  goes through a channel is **moved**. `Rc`, `Cell`, `RefCell`, generators and
  closures without `move` stay in one task (`PACO-E0505`, spec §3). A struct that wraps a
  raw pointer crosses only when marked `#[task_safe]`. Only a closure written in
  `Scope::spawn` may borrow, and only from outside its `scope` (spec §8).
- Start tasks whose number comes from outside in a `scope` with a `limit`.
- Don't build inheritance hierarchies; they don't exist. Share behavior via traits.
- Prefer defining methods inside the `struct`. Use a separate `methods T {}`
  block **only** to extend a type from another module, and `methods T: Trait {}`
  only where the implicit rule can't satisfy the trait.
- `match` is exhaustive — covering every case is not style, it's a compiler
  requirement. A `match` on `&E` or `&mut E` uses `E`'s patterns and binds each
  payload as a borrow (`&P` or `&mut P`): read a number with `*n`. So does a
  `match` on `self.field` behind a borrow, on `v[i]` and on a captured value.
- When slicing strings, be conscious of byte vs character; don't assume 1 byte = 1 char.
- Don't write `String` — the primitive is `string` (owned, immutable, UTF-8) and
  the builder is `StringBuf`. There is no type called `String`.
- Don't rely on implicit float conversion; there is none. Write `x as f32`.
- Don't do arithmetic on `f8e4m3`/`f8e5m2` — they have no operators. Widen first.
- Don't reach for a raw pointer or `unsafe` outside an FFI boundary. If ownership
  is awkward, the answer is `Rc`/`Arc` (spec §3).
- Don't add a global to hold state; there are none. Pass it or share it via `Arc`.
- Don't assume a name is in the prelude. If it isn't in the spec §13 table,
  import its module and qualify the call.
- Don't write `int`, `uint` or `byte`: the integer types are `i8..i64` and
  `u8..u64` only. Lengths, indices and counts are `i64`.
- Don't rely on release overflow behaviour without writing which one you mean.
<!-- consistency-ignore: selective-import -->
- Don't import selectively (`use stdlib::io::{Read}`) — imports bind whole
  modules and call sites stay qualified.
## 5. Compiler-enforced diagnostics

`paco check` and `paco lsp` run these checks. Every diagnostic carries a
stable `PACO-` code; the ones the compiler emits today are:

Ownership and borrowing (`paco-borrow`):

- `PACO-E0501` — reading a value after it has been moved.
- `PACO-E0502` — a loop body that may move a value on more than one iteration.
- `PACO-E0503` — moving a field out of a type that has a `drop` method.
- `PACO-E0504` — moving out of a borrow, a collection element or a closure
  capture; borrow it or `clone()` it.
- `PACO-E0505` — a value that cannot cross into another task (a borrow, an
  `Rc`/`Cell`/`RefCell`, a non-`move` closure); share it through `Arc`, or borrow it
  from a task of a `scope`.
- `PACO-E0601` — a borrow that outlives its owner.
- `PACO-E0602` — a borrow stored in a holder that outlives its owner, or in the
  value it borrows from through a reference parameter.
- `PACO-E0603` — a returned borrow whose lifetime is ambiguous, or that the
  signature doesn't name; write `'a` on the parameter and on the return type. A
  method's result follows `self` when nothing is written.
- `PACO-E0604` — a borrow that conflicts with a live borrow of the same place, of
  one that contains it or of one inside it.
- `PACO-E0605` — one call passing two conflicting borrows of one place.
- `PACO-E0606` — moving a value that is still borrowed.
- `PACO-E0607` — assigning to a place that is still borrowed.
- `PACO-E0608` — calling a `fn` value through `&`; take it by value or through
  `&mut`, or declare it `move fn`.

Type, pattern and module errors:

- `PACO-E0339` — arithmetic or ordering on `f8e4m3`/`f8e5m2`; widen first.
- `PACO-E0371` — a struct or another type C has no register for, passed to C by
  value; pass a pointer.
- `PACO-E0373` — an unknown word in `#[repr]`, a bad `align(N)`, or `packed` where
  it cannot be.
- `PACO-E0374` — a borrow of a packed struct's field, also by a `&self` method;
  copy the field into a local first.
- `PACO-E0375` — a `#[repr]` the type cannot have.
- `PACO-E0377` — a `pub` function, method or field whose type mentions a type
  that is not `pub`.
- `PACO-E0378` — an `#[allow]` that doesn't name a lint, or is on something that
  can't have one.
- `PACO-E0401` — a `match` that does not cover every case.
- `PACO-E1005` — the `module` declaration does not match the directory name;
  `paco fmt` fixes it.
- `PACO-E1006` — two `use` declarations bind one name to different modules; use
  `as`.
- `PACO-E1012` — a `use` that names no module: a misspelled path, a missing file, or
  a dependency that isn't declared or fetched.
- `PACO-E1013` — modules that use each other; move what both need into a third.
- `PACO-E1011` — a `todo()` in a release build; write the code.
- `PACO-E1010` — a dependency that uses `extern` or `unsafe` and isn't in the `ffi`
  list of `paco.mod`.

`PACO-L0004` is the warning for a `todo()`, code not written yet, with the type that
belongs there. Nothing silences it.

Warnings, each with the name `#[allow(name)]` takes:

- `PACO-L0003`, `blocking_call_on_worker` — an `extern` function called directly from a task instead of
  inside `spawn_blocking`. The compiler cannot know which foreign functions
  block, so it warns rather than rejects
  ([RFC 0019, blocking calls](https://github.com/pacolang/rfcs/blob/main/text/0019-blocking-calls.md)).
- `PACO-L0006`, `opaque_struct_pointer` — an `extern` signature with a raw pointer
  to a struct that is not `#[repr(C)]`.
- `PACO-L0007`, `unhandled_result` — a `Result` nobody looks at. Handle it, or
  write `let _ = f();`.
- `PACO-L0008`, `needless_move_self` — a method that takes `self` and only reads
  it; take `&self`.
- `PACO-L0009`, `string_byte_boundary` — a constant range of a constant string
  that is out of range or splits a character, so `get` is always `None`.
- `PACO-L0010`, `needless_unsafe` — an `unsafe` block with nothing in it that
  needs one.
- `PACO-L0011`, `unused_allow` — an `#[allow]` that silences nothing.
- `PACO-L0012`, `emulated_float` — arithmetic on `f16` or `bf16`, which the
  compiler emulates on every target; compute in `f32`.

`#[allow(name, ...)]` goes on a function, a method, a type, a trait, or a
`methods` or `extern` block, and silences those lints inside it. An error can't be
silenced. `paco check`, `build`, `run` and `test` fail on a warning with
`--deny-warnings`.

### Diagnostic contract

Every diagnostic carries a **stable code**, a plain-language explanation, the
cause, a suggested fix, and a reference to the governing spec section or RFC.
Codes are permanent: once issued, a code's meaning never changes, so it can be
cited in an issue, matched by a tool years later, or named in release notes.

Every command except `paco run` supports `--json`, because the primary consumer
of a Paco diagnostic is expected to be the program that wrote the code. It prints
one object per line: a header, then objects like this one (shown wrapped), then
`{"type":"result","ok":false,"errors":1,"warnings":0}`.

```json
{"type":"diagnostic","code":"PACO-E0501","severity":"error","message":"use of moved value `s`",
 "file":"main.paco","line":8,"column":11,"end_line":8,"end_column":12,"start":92,"end":93,
 "labels":[],"notes":[],"fixes":[]}
```

A fix has a `title`, its `edits` and an `applicability`: `mechanical` ones can only be
right and `paco fix` makes them, `review` ones are a decision, and `placeholder` ones
leave a `todo()` to write.

Columns count bytes, and `start`/`end` are byte offsets. The schema of every
command is in `docs/compiler/architecture.md` §17.3.

## 6. Default forms

**Every file** — module, then imports, then items, in that order:

```paco
module nn;

use stdlib::string;
use example.com/team/tensor as tensor;

pub const EPS: f32 = 1e-6;
```

**Inside a function** — fallible call, and an `Option` with a check:

```paco
let cfg = read_config()?;

match lookup(key) {
    Some(v) => use_it(v),
    None    => return Err(Error::NotFound),
}
```

**A task, with its panic recovered** — a panic in a task does not kill the
process:

```paco
let h = spawn work();
match h.join() {
    Ok(value)  => use_it(value),
    Err(panic) => log("task died: " + panic.message()),
}
```

**Tasks that borrow, bounded and waited for** — `scope` returns once they have ended:

```paco
scope(|s| {
    s.limit(8);
    for part in &parts { s.spawn(move || handle(part)); }
});
```

**A channel** — `?` needs a `Result` context, so the producer is a real function
rather than a bare `spawn { ... }` block:

```paco
fn produce(tx: Sender<i64>) -> Result<(), Error> {
    for i in 0..10 { tx.send(i)? }
    tx.close();
    Ok(())
}
```

```paco
let (tx, rx) = channel<i64>(capacity: 8);
let producer = spawn produce(tx);
for v in rx { print(v) }
```

**A method inside its struct** — fields stay private unless exported:

```paco
pub struct Point {
    x: f64,
    y: f64,

    pub fn distance(&self, other: &Point) -> f64 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        (dx * dx + dy * dy).sqrt()
    }
}
```

**FFI** — a thin safe wrapper over a narrow unsafe core, run off the worker pool:

```paco
extern "C" {
    fn cblas_sdot(n: i32, x: *const f32, incx: i32, y: *const f32, incy: i32) -> f32;
}

pub fn dot(x: &[]f32, y: &[]f32) -> f32 {
    unsafe { cblas_sdot(x.len() as i32, x.as_ptr(), 1, y.as_ptr(), 1) }
}
```

**Mixed precision** — every conversion is written:

```paco
let w: bf16 = load_weight();
let acc: f32 = (w as f32) * scale;
```
