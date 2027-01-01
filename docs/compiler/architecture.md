# Paco — Compiler Architecture (v0.1)

> Companion to `docs/design/spec.md` (the **what**) and
> `docs/implementation/requirements.md` (the **what to build, in what order**).
> This document describes **how the compiler is structured**: the pipeline, the
> intermediate representations, the crate layout, the shared infrastructure, and
> the rules that keep two backends honest about the same semantics.
>
> Status: living draft. The RFCs are the source of truth; this document only
> refines *how* their decisions are realized inside the compiler.

---

## 0. How to read this document

- **§1–§2** frame the goals and the boundary between the compiler, the runtime,
  and the standard library.
- **§3** is the top-level pipeline. Every other section refines one of its boxes.
- **§4** is the crate layout — the physical realization of the pipeline in Rust.
- **§5–§16** walk the pipeline phase by phase: lexer, parser, AST, derives, name
  resolution, type and trait check, pattern exhaustiveness, ownership and
  borrow check, the Paco IR, `comptime`, codegen, linking and the runtime ABI.
- **§17–§19** cover the cross-cutting infrastructure: diagnostics, incremental
  compilation, and the test harness.
- **§20** maps each architectural piece to the phases of the roadmap.
- **§21** notes the architectural consequences of two later decisions.

Conventions: **MUST**, **SHOULD**, **MAY** follow RFC 2119, matching
`requirements.md`. The text uses *MIR* as the short name of the intermediate
representation introduced in §13.

---

## 1. Goals of the architecture

The compiler is shaped by three constraints:

1. **Two backends, one frontend.** Cranelift drives `paco build`, LLVM drives
   `paco build --release` (spec §9). Frontend work cannot be duplicated. A
   single typed IR feeds both.
2. **Aggressive lifetime inference at the core**
   ([RFC 0001, ownership and borrowing](https://github.com/pacolang/rfcs/blob/main/text/0001-ownership-and-borrowing.md)). The borrow checker
   is the highest-risk component (requirements §5). The architecture isolates
   it so that progress on the rest of the language is not blocked by it.
3. **`comptime` reuses the compiler.** Compile-time evaluation must execute the
   same language users write, on the same IR the backends see
   ([RFC 0016, compile-time execution](https://github.com/pacolang/rfcs/blob/main/text/0016-comptime.md)). The
   `comptime` evaluator is a consumer of the MIR, not a separate language.

Three secondary constraints shape the implementation:

- **Always something that runs** (requirements §4). A tree-walking interpreter
  was the only execution path until codegen existed. Programs now
  always run compiled — `paco run` builds with Cranelift into a
  content-addressed cache and executes the binary (§18.1) — and the only
  interpreter is the `comptime` evaluator over MIR (§14).
- **Visible cost extends to the compiler.** No silent re-parsing, no hidden
  global mutable state, no implicit cross-phase shortcuts. Each phase has a
  declared input and output.
- **Diagnostics are a first-class output** (spec §16, AGENTS.md §5). Error
  recovery and span fidelity are requirements, not polish.

---

## 2. The Rust ↔ Paco boundary

The codebase has three layers; the architecture only governs the first two.

| Layer    | Language  | Repository path | Responsibility                              |
|----------|-----------|-----------------|---------------------------------------------|
| Compiler | Rust      | `compiler/`     | Translate `.paco` to a native binary.       |
| Runtime  | Rust + asm| `runtime/`      | M:N scheduler, channels, fixed-size stacks. |
| Stdlib   | Paco      | `stdlib/`       | `core`, `collections`, `io`, `net`.         |

The compiler links the runtime into every emitted binary (§17). The stdlib is
compiled by the compiler like any other Paco package; it has no privileged path
through the pipeline, only privileged module paths (`stdlib::…`).

> This boundary is deliberate. The runtime is the only place where unsafe,
> platform-specific code lives (context switches, OS pollers). Keeping it out of
> the compiler means the compiler stays a pure data transformer.

---

## 3. Pipeline overview

Source flows through the compiler in numbered stages. Each stage has a
single responsibility, a typed input, and a typed output. No stage reaches
backward.

```
   .paco source files
        │
        ▼
  [1] Lexer ─────────────────► token stream  (with spans)
        │
        ▼
  [2] Parser ────────────────► AST           (syntax, with spans and node numbers)
        │
        ▼
  [3] Derive expansion ──────► AST           (with the items the derives generate)
        │
        ▼
  [4] Name resolution ───────► AST           (rejects unknown names)
        │
        ▼
  [5] Type & trait check ────► AST + types   (and, per `match`, exhaustiveness)
        │
        ▼
  [6] Ownership & borrow ────► AST + types + drop plan
        │
        ▼
  [7] AST → MIR lowering ────► MIR (Paco IR) (CFG, explicit destructors)
        │
        ├─────────────────────► comptime evaluator (§14)
        │
        ▼
  [7b] Autodiff ─────────────► MIR (every `grad` expanded, §13.5)
        │
        ▼
  [8] Backend lowering ──────► Cranelift IR  ┐
                                LLVM IR      ┘  (one of two, per build mode)
        │
        ▼
  [9] Linking ───────────────► single static native binary
```

Each arrow is a function on data. The diagnostics stream is a side channel: any
stage may emit a `Diagnostic` (§17) without aborting the pipeline. The driver
decides when accumulated errors force a halt (typically: after each stage, if
any *error*-severity diagnostic was emitted).

Stages 3 to 7 read the same tree, the AST. The driver prepares it once every
module is parsed: an array length that names a constant becomes a number, and
types with the same name in different modules get names that differ. A diagnostic
still shows the name in the source. After that, each stage leaves what it found
out in tables beside the tree, indexed by node (§6), and never changes the tree.
Only stage 3 adds to it. To run the function of a derive, stage 3 takes the
compile-time functions it needs through stages 4 to 7 first, and evaluates it
(§14). The module goes through those stages later, with the items it got.

The AST keeps the scopes of the source, which the diagnostics and the borrow
checker need. The MIR is a linear CFG suitable for
codegen and for the `comptime` interpreter. Lowering to it is the point where
implicit constructs (destructors, autoref, method dispatch) become explicit
instructions.

---

## 4. Crate layout

The compiler is a Rust workspace. The split is by responsibility, not by phase:
the lexer, the parser and the AST are one crate, because the AST is what the
others depend on. The chosen granularity is "one crate per stable interface".

```
compiler/
├── Cargo.toml                 # workspace root
├── paco-driver/               # binaries `paco` (launcher) and `paco-compile`: CLI, subcommands, orchestration
│   └── src/
│       ├── launcher.rs        # `paco`: cached `paco run` hits, else execs `paco-compile`
│       ├── main.rs            # `paco-compile`
│       ├── cache.rs           # `paco run`'s build cache (§18.1)
│       ├── build.rs           # `paco build` / `--release`
│       ├── check.rs           # `paco check`
│       ├── test.rs            # `paco test`
│       ├── fmt.rs             # `paco fmt`
│       ├── analysis.rs        # a program as an editor asks about it (§18.2)
│       ├── fixes.rs           # `paco fix`, and the last checks of every fix (§17.2)
│       ├── lsp.rs             # `paco lsp`
│       └── query.rs           # `paco query` and `paco rename`
├── paco-span/                 # SourceMap, Span, FileId; shared by every crate
├── paco-diag/                 # Diagnostic, Severity, Reporter; ariadne adapter
├── paco-syntax/               # tokens + AST + parser (kept together; §5–§7)
│   └── src/
│       ├── lex.rs             # lexer
│       ├── ast.rs             # AST node types + visitors
│       └── parse.rs           # parser with error recovery
├── paco-resolve/              # unknown names, and which local each name is
├── paco-match/                # exhaustiveness and reachability for `match`
├── paco-types/                # Ty, type checker, trait solver, inference engine
├── paco-borrow/               # ownership, borrow check, lifetime inference
├── paco-mir/                  # Paco IR definition + AST→MIR lowering
├── paco-comptime/             # `comptime` interpreter over MIR
├── paco-codegen-cranelift/    # MIR → Cranelift IR; dev builds
├── paco-codegen-llvm/         # MIR → LLVM IR via inkwell; release builds
├── paco-link/                 # linking, runtime embedding, target selection
└── paco-test-harness/         # shared utilities for compiler tests
```

Three rules govern this layout:

- **Layered dependencies only.** Each crate may depend on crates listed above it
  in the diagram and on `paco-span` / `paco-diag` (which everyone uses), but
  never on a crate below. `paco-types` does not know about MIR or codegen.
- **Codegen crates are siblings, not subtypes.** They consume the same MIR and
  emit the artifacts their respective backends require. The driver picks one.
- **`paco-driver` is the only crate that links a binary.** Everything else is a
  library, so every phase is independently testable.

> The codegen split into two crates costs a small amount of duplication for a
> large amount of clarity: LLVM is a heavy dependency and gating it behind a
> feature flag is straightforward when it lives in its own crate.

---

## 5. Lexer (`paco-syntax::lex`)

**Input:** UTF-8 source text (a `&str` plus a `FileId`).
**Output:** a flat `Vec<Token>` carrying spans.

The lexer is hand-written and decoupled from the parser, so that tooling
(formatter, language server) can tokenize without parsing.

Tokens cover the categories listed in `docs/grammar/tokens.md`. Two lexical
subtleties matter to the architecture:

- **Lifetimes vs char literals.** `'a` is a lifetime; `'a'` is a char. The lexer
  resolves this by peeking past the apostrophe: a single character followed by
  `'` is a char literal, otherwise it is a lifetime token.
- **Newlines are not significant.** Statements end in `;` (spec §2). Newlines
  are skipped trivia; comments are skipped trivia attached to the following
  token (for `paco fmt`).

**Error policy.** Lexical errors (invalid character, unterminated string) emit a
diagnostic and produce an `Error` token. Lexing never aborts. This is what
makes the "multiple errors per compilation" requirement achievable.

**Trivia retention.** For the canonical formatter (`paco fmt`) the lexer
optionally retains whitespace and comments in a parallel stream keyed by span.
The compiler proper discards trivia.

---

## 6. Parser (`paco-syntax::parse`)

**Input:** token stream.
**Output:** an AST rooted at `Module` (one per file), plus diagnostics.

The parser implements the grammar in `docs/grammar/grammar.ebnf`. It is
**hand-written** rather than generated. Two reasons:

- Paco's error messages are part of the user-facing product. A hand-written
  recursive-descent parser with `chumsky`-style recovery primitives gives the
  finest control over the wording and the recovery points.
- The surface syntax is still moving, and `docs/grammar/grammar.ebnf` is the
  normative reference. A generator that requires a frozen grammar file as input
  is an obstacle to that.

**Error recovery.** Standard recursive-descent recovery: at each item boundary
(`fn`, `struct`, `enum`, `trait`, `methods`, `use`) the parser resyncs by
skipping tokens until it finds the next item keyword at the same brace depth.
Inside an item, statement boundaries (newlines that follow a complete
expression, or `}`) are the resync points.

`parse_module` still fails when it found an error. `parse_module_recovering`, for the
language server, always returns a module: without the statement, member or item that
had the error, and with everything around it.

**Spans and node numbers.** Every AST node MUST carry a `Span`: a range of bytes
counted from the first byte of the definition the node is in, or from the start
of the file outside of one. Every node of a definition also has a number,
counted from zero (`paco_syntax::place`). A definition has the same numbers and
the same spans wherever it is in its file, which §18 needs. The `SourceMap` in
`paco-span` knows where each definition starts and resolves a span to (file,
line, column) only to print it. Tools that work on the text of one file
(`paco fmt`, `paco mod migrate`) parse with `parse_unplaced`, where every span is counted
from the start of the file.

**Results about nodes.** What a phase finds out about a node is in a `NodeMap`,
an array for each definition indexed by the node's number. A result MUST NOT be
keyed by the address of a node. A derive's output is numbered when it joins the
module, as definitions of its own.

---

## 7. AST (`paco-syntax::ast`)

The AST mirrors the source closely. It distinguishes four top-level node kinds
from the start (requirements §3.2):

- **Items**: `FnDecl`, `StructDecl`, `EnumDecl`, `TraitDecl`, `MethodsBlock`,
  `UseDecl`. Items live at module scope.
- **Expressions** (`Expr`): the operand of any computation.
- **Patterns** (`Pat`): used in `match`, `let`, function parameters.
- **Types** (`Ty`): syntactic types as they appear in source — not yet resolved.

The AST is **untyped** and **unresolved**: identifiers are still strings, paths
are still token sequences. This is intentional — it keeps the parser one job
(produce concrete syntax), and it keeps the AST cheap to construct in error
paths where the rest of the pipeline will be skipped.

**Sugar.** The parser itself writes some forms with others, and no later pass
knows about them: `if let` is a `match` with a `_` arm, `while let` is a `loop`
around a `match` that leaves in its `_` arm, and a `for` is a loop over a
variable that the parser declares.

**Visitor infrastructure.** `paco-syntax` exposes both an immutable visitor
(`Visit`) and a folding visitor (`MutVisit`) generated by a small macro. Phases
that only want to read (the formatter, doc generation) use `Visit`; phases that
rewrite (desugaring, attribute expansion) use `MutVisit`.

---

## 8. Derive expansion (`paco-driver`)

**Input:** the AST of a module and of its imports.
**Output:** the same AST, with the items that its `#[derive(...)]`s generate.

A trait says how to derive it with `#[derivable(fn_name)]`, where `fn_name` is a
`comptime fn` of the trait's module. For each trait in a `#[derive(...)]`, the
driver runs that function on the annotated type with the evaluator (§14) and
adds the item it returns to the module. This runs before name resolution, so the
later stages check generated code as they check any other.

---

## 9. Name resolution and the module graph (`paco-resolve`)

Loading the modules is the driver's work: it follows the `use` declarations from
the entry file, and finds each path in `stdlib`, in the project, or in a
dependency that `paco.mod` lists
([RFC 0014, packages](https://github.com/pacolang/rfcs/blob/main/text/0014-packages.md)). Modules that import each other are an error.

`paco-resolve` then does two things with a module:

- **It rejects unknown names.** It walks each function with the names of the
  module, of its imports and of the scopes around each expression.
- **It tells the locals apart.** Every binding gets a `LocalId`, and `Locals`
  says which one each occurrence of a name is. Shadowing within a scope is
  allowed (`let x = ...; let x = ...;`, spec §2), and each `let` is a local of
  its own. The type checker keeps the table, and the borrow checker and the
  lowering read it from there.

What a path like `io::read_file` names is found by the type checker, which has
the declarations of the imported modules.

**Implicit trait satisfaction ([RFC 0004, traits](https://github.com/pacolang/rfcs/blob/main/text/0004-traits.md), spec §6).** Name resolution does *not*
record which traits a type satisfies. That is a typing question, deferred to
`paco-types`. Resolution only records which methods exist on which types.

---

## 10. Type and trait checking (`paco-types`)

**Input:** the AST of a module, and of the modules it imports.
**Output:** a `TypedModule`: the type of each expression and pattern, and what
each call, coercion and capture came to be, in tables indexed by node (§6).

### 10.1 Type representation

A `Type` is an enum: a primitive (`i32`, `f64`, `bool`, `char`, `string`,
`()`), a struct or an enum with its type arguments (`Vec<T>`, `Rc<T>` and
`Result<T, E>` are among these), a borrow (`&T`, `&mut T`), a raw pointer, a
`dyn Trait`, a slice (`[]T`), an array, a tuple, a function, a type parameter,
by its name, or a dimension (§10.4.1). `Unknown` stands for a type not known
yet, and `Error` for one already reported.

A `Type` is a tree of owned values: two are equal when their trees are. Only
the dimensions inside it are interned.

### 10.2 Inference

The algorithm is **bidirectional Hindley–Milner with constraints**
(requirements §3.4). Two modes:

- **Synthesis.** Given an expression, walk down and bubble its type up.
- **Checking.** Given an expression and an expected type, propagate the
  expectation down. This is what makes enum constructors and closures infer
  cleanly: the expected `Result<i64, Error>` flows into `Ok(...)` and tells the
  inner expression what `i64` it must produce.

The two modes meet at function-call boundaries and at `match` arms. Unresolved
type variables at the end of a function body are an error.

### 10.3 Trait resolution

Traits are **implicitly satisfied, statically checked**
([RFC 0004, traits](https://github.com/pacolang/rfcs/blob/main/text/0004-traits.md)). For each
trait obligation `T: Trait`, the solver:

1. Picks the trait's kind: a property the compiler computes (`Copy`, `Numeric`,
   `Float`), structural, generic or marker (spec §6).
2. For a primitive, a tuple or a reference, reads the native table in
   `paco-types/src/traits.rs`.
3. Looks for a `methods T: Trait<Args>` block in the module's table of blocks,
   its own and the imported ones.
4. For a structural trait with no block, compares each required signature,
   after `Self := T`, with `T`'s inherent methods from the module that defines
   `T`.

A block must be in the type's module or the trait's (`PACO-E0367`) and must not
unify with another (`PACO-E0368`), so two libraries can't satisfy one trait for
one type in different ways. The symbol of a block's method is
`{Type}::<{Trait}<{Args}>>::{method}`.

### 10.4 Generics and monomorphization

Generics are **monomorphized** (spec §9). Each distinct instantiation of a
generic function or type produces a fresh, separately typed copy at MIR-lowering
time (§13). `paco-types` records the set of instantiations encountered; the
mono-collector in `paco-mir` materializes them.

### 10.4.1 Dimensions

A dimension argument is a `Type::Dim` holding a `ConstExpr` or `Dyn`, or, when
it is a single name, a `Type::Generic`. Three mechanisms keep dimension
equality cheap and decidable
([RFC 0020, shape generics](https://github.com/pacolang/rfcs/blob/main/text/0020-shape-generics.md)):

- **Dimension atoms.** Every name a dimension can mention — a `const` or `dim`
  parameter, a witness, an opened `Dyn`, an opened existential, and each opaque
  `/` or `%` term — is interned as a `DimVarId(u32)` in a process-wide arena.
  Names that are only known at run time are *rigid atoms*: generic names of the
  form `display@id` (`x.dim0@17`), unique per program, equal only to
  themselves. Their origin span, how the program reads their value and their
  display name (a witness renames an anonymous `x.dim0` to `n`) are kept beside
  the typed module.
- **Polynomial arena.** A `ConstExpr` is a `PolyId` into a hash-consed arena
  of polynomials (`BTreeMap<Monomial, i64>`, monomials sorted by atom), so
  equal expressions share one id and equality is an integer compare. Checked
  arithmetic turns an overflowing coefficient into an opaque atom. The verdict
  of `e = a` is equal (`e - a == 0`), provably different (a non-zero constant,
  `PACO-E0336`) or cannot prove (`PACO-E0342`); nothing else is decided.
- **Opening.** Binding a value to an immutable name opens each `Dyn` position
  of its type into an anonymous atom (`x.dim0`), and each existential `?b` the
  producer returned into a fresh named atom (`x.b`); a destructured struct
  shares one atom per `?b` across its fields. A block whose result mentions a
  name bound inside it gives the result a fresh name, so no name outlives its
  scope; assigning a named value to a variable from an outer scope, or a
  conversion to `Dyn` anywhere but a `Dyn` parameter, is `PACO-E0343`. An
  anonymous atom may decay back to `Dyn`; a named one may not. Inside an item,
  each `dim` parameter is an atom too, so a callee's parameter of the same
  spelling never captures it.

The shape intrinsics (`dim`, `with_dims`, `as_dims`, `assume_dims`,
`erase_dims`) exist on every type with `fn extent(&self, axis: i64) -> i64`
(`stdlib::dims::Shaped`) that declares no method of the same name; their target
type comes from the expression's context (a `let` annotation, a parameter, the
return type).

### 10.5 Static vs dynamic dispatch

A call where the receiver's type is statically known compiles to a direct call
(zero cost). A call through `&dyn Trait` or `&mut dyn Trait` compiles to a
vtable lookup (visible cost). The type checker produces both call shapes; the
MIR carries the distinction (§12.3).

---

## 11. Pattern checking (`paco-match`)

**Input:** the patterns of a `match`, and the type of its value.
**Output:** diagnostics for non-exhaustive or
unreachable arms.

The algorithm is the standard usefulness-based check (Maranget). It treats a
`match` as a matrix of patterns and asks two questions for each candidate row:

- Is this row *useful* (does any value reach this arm)? If not, it is
  unreachable.
- After consuming all rows, is the matrix *exhaustive* (does every value of the
  scrutinee type match somewhere)? If not, the match is non-exhaustive and the
  compiler reports a *witness* — an example value that escapes.

`paco-match` knows no types: the type checker hands it a `Signature` that says,
for a type, which constructors build its values and what types their fields
have (or that it is open, like an integer, or not analysed). The check follows
a payload as deep as the patterns go, so `Err(E::A)` and `Err(E::B(c))` together
cover `Err` of a `Result<i64, E>`, and with `Err(E::B(_))` absent the witness is
the whole value: `Result::Err(E::B(_))`. A bare `None` is the variant, not a
binding, exactly as the binder reads it. A `match` directly over a tuple is not
checked yet; a tuple inside a variant is.

The check supports the pattern forms enumerated in `grammar.ebnf` §6:
wildcards, literals, ranges, paths (enum variants), structs, tuples, slices,
`@` bindings, and guards. Guards are treated as opaque to exhaustiveness: a
guarded arm never proves exhaustiveness on its own. This matches the spec
(§5) and AGENTS.md §5 (`non-exhaustive-match`).

---

## 12. Ownership and borrow check (`paco-borrow`) — the critical phase

This is the highest-risk component in the project (requirements §5). The
architecture treats it as three sub-phases that can ship independently. Phase 4
of the roadmap delivers (a); Phase 5 delivers (b) and (c).

### 12.1 Ownership tracking

Every value has exactly one owner. Moves transfer the owner and invalidate the
source. Use-after-move is an error.

Concretely, `paco-borrow` runs a definite-assignment-style dataflow over the
AST: each binding is *initialized*, *moved-out*, or *partially-moved*. Reading
a moved binding is the canonical `PACO-E0501` error.

This sub-phase requires no lifetime reasoning and is therefore implementable
before borrowing exists in the language at all.

### 12.2 Borrow check

`&` and `&mut` introduce *loans* against an owner. The aliasing rule is:

- At any program point, an owner has either zero loans, or many shared loans,
  or exactly one mutable loan.
- A loan is invalidated when its lifetime ends.

The check walks the AST in the order the program runs, with the loans that each
local holds. Where paths meet, a local holds the loans of all of them. A loan
conflicts only while it is in use: when some path from that point uses the local
that holds it. `liveness.rs` answers that, before the walk:

- The control-flow graph has no data structure of its own. Paco jumps only with
  `return`, `break` and `continue`, so its edges are those of the tree: one walk
  from the end of the body to its start follows them, and a jump takes what is
  used at its target.
- A loop takes what its next turn uses, so the body is walked again until no
  loop finds more. So does a closure, which may be called again.
- The answer is kept for the start of each statement and branch, and for the end
  of each block. Within a statement, the value of an operand that has run is in
  use until the others have.
- A value whose drop runs a `drop` method uses its loans until its scope ends,
  because every way out of it, a panic or a cancelled task included, drops it.

The borrow checker emits the numbered ownership and borrowing
diagnostics listed in AGENTS.md §5 (`PACO-E0501`–`PACO-E0505`,
`PACO-E0601`–`PACO-E0608`).

### 12.3 Lifetime inference

The differentiator of Paco
([RFC 0001, ownership and borrowing](https://github.com/pacolang/rfcs/blob/main/text/0001-ownership-and-borrowing.md), spec §16). The architecture commits to
two design rules:

- **Inference is a *constraint-solving* pass, not a *guessing* pass.** The
  borrow checker emits constraints (`'a outlives 'b`, `'a >= scope-of-x`)
  during the analysis; a separate solver finds the smallest assignment that
  satisfies all constraints. If no assignment exists, the offending constraint
  pinpoints the error location.
- **Failure suggests a fix.** When inference is genuinely ambiguous (multiple
  input references, return type can refer to any of them), the solver does not
  pick one. Instead, it surfaces the ambiguity with a diagnostic that contains
  *the exact `'a` annotation to paste*. The user confirms; the user does not
  reason about lifetimes from scratch.

The liveness of §12.2 gives a loan the extent it has in Rust's NLL (non-lexical
lifetimes): it ends at its last use on each path. A block's value is stricter
than in Rust: it can't borrow a temporary made in the block's last expression,
even when only the call that takes the value uses it. Additional heuristics go on top
(struct lifetime elision rules, deeper inference through trait objects). Per
[RFC 0001, ownership and borrowing](https://github.com/pacolang/rfcs/blob/main/text/0001-ownership-and-borrowing.md), the
escalation order is: explicit checking first, inference heuristics second.

> Rationale for keeping borrow check on the AST rather than MIR. MIR is linearized
> and renamed; its diagnostics, when wrong, are unfixable by the user without a
> mental decompile. The AST keeps source names and lexical structure visible, which
> matters because lifetime errors are the errors users see most painfully.

### 12.4 Concurrency safety

The borrow checker enforces that data sent over a channel is moved
(`spawn`-captured values likewise). `Arc<T>` is the only sanctioned shared-
across-task wrapper; sending a bare `&T` across a channel is a `shared-without-
sync` error (AGENTS.md §5).

---

## 13. Paco IR (MIR) (`paco-mir`)

**Input:** the AST, its `TypedModule`, and the `DropPlan` of the borrow checker:
which locals to drop where each scope ends.
**Output:** MIR — a linear, typed control-flow graph.

The MIR is the centerpiece of the architecture. Both backends consume it; the
`comptime` evaluator interprets it. Its design constrains everything that
follows.

### 13.1 Shape

A MIR `Body` represents one function (or one monomorphized instantiation of
one). A body is:

- A **list of locals**, each with a `Ty`. Locals include parameters, named
  bindings, and compiler-introduced temporaries.
- A **CFG**: basic blocks connected by terminators (`Goto`, `Branch`,
  `SwitchInt`, `Call`, `Return`, `Unreachable`).
- Each block is a sequence of **statements** ending in one **terminator**.

Statements are simple: `assign`, `storage-live`, `storage-dead`, `drop`.
Terminators are the only points where control flow can move.

The MIR is **not strict SSA**. Locals can be reassigned. This matches both
backends' tolerance (LLVM SSA-ifies in its own passes; Cranelift IR is SSA but
trivially built from this shape) and keeps lowering simple.

### 13.2 What the MIR makes explicit

The whole purpose of having a MIR is to make implicit things visible. Each of
the following constructs, implicit in the AST, becomes an explicit MIR instruction:

| Implicit in the AST          | Explicit in MIR                                  |
|------------------------------|--------------------------------------------------|
| End-of-scope cleanup         | `Drop(local)` terminator                         |
| Method call `x.f(a)`         | `Call(f_resolved, [&x, a])`                      |
| Static trait method call     | `Call(direct_fn, args)`                          |
| `dyn Trait` method call      | `Call(vtable_lookup(receiver, slot), args)`      |
| `?` propagation              | A `SwitchInt` on the discriminant + `Return`     |
| `for x in xs`                | A `loop` block calling `xs.next()` and matching  |
| Autoref / autoderef          | Explicit `Ref` / `Deref` rvalues                 |
| Coercions (e.g. `&[T; N] → &[]T`) | Explicit `Cast`                             |
| Monomorphization             | One body per `(generic_fn, type_args)` pair      |

A reviewer reading MIR can answer: *where does this destructor run?* and
*what does this dispatch cost?* — directly from the IR, without consulting the
source.

Lowering gives every exit its own `Return` and its own `drop`s. Right before
code generation, `paco_mir::share_exits` merges the exits of a function that has
many values to drop: they jump to one `Return` through the `drop`s they have in
common, in the same order.

Two more steps keep a large value from being copied at each function it passes through.
`paco_mir::forward_moves` drops the temporary between a value and the variable it is moved
to. `paco_mir::placement` tells both backends what they may do in place: a call or an
aggregate fills its variable directly when the variable holds nothing to drop and the
value reads nothing from it, a returned local lives in the caller's slot, and a moved
payload leaves nothing to zero when it is all its enum owns. An argument that owns
something stays where the caller has it, since the caller never reads it again.

### 13.2.1 Generators

An `iter fn` lowers to two bodies. The function itself allocates the generator's block and
moves the arguments into it (`Rvalue::Generator`). The resume function,
`resume(block, item) -> bool`, is the body: it jumps to where the last `yield` stopped,
writes the next item to `item` and returns whether there was one. With a null `item` it
drops what the block holds instead, which is how a generator is dropped.

`paco_mir::generator` lays out the block for both backends and the evaluator: the resume
function's address, the state, a byte for each kept local that owns something, and the
locals that are live or borrowed across a `yield`. The other locals stay in registers and
in the frame. `paco_syntax::generators` decides from the body whether the generator is
lending.

### 13.3 Layout decisions

- **Sized only.** All MIR locals have statically known sizes. Unsized values
  (`dyn Trait`, `[]T` values) only exist behind borrows or boxes; the MIR holds
  the borrow or box, never the unsized payload.
- **Calling convention is uniform.** Paco functions, trait methods, and
  closures use the same MIR `Call` form. The Rust-level calling convention
  (System V on Unix, Microsoft x64 on Windows) is a backend-lowering concern.
- **No exceptions.** There is no unwinding control flow in MIR. Panics call
  into the runtime, which either unwinds the task (in `spawn`) or aborts the
  process (in `main`). The MIR sees panic as an ordinary `Call` to a runtime
  intrinsic with `Unreachable` after it.

### 13.3.1 Hidden dimension arguments

After type checking, every dimension known only at run time is `Dyn` in an
instance's key: one instance serves every extent, and nothing symbolic counts
toward the instantiation limit. Its value travels as a leading `i64` argument:
one per `dim` parameter, and one per `const` position (scalar or pack element)
bound to `Dyn`, in type-argument order. The caller computes each from a
literal, a witness's local, a cached extent, a hidden argument of its own, or
checked arithmetic over them that panics in every profile instead of
overflowing; an anonymous `Dyn` with nothing to read passes `-1`, which is what
a `Dyn` position reads inside the item. The extent an opened name stands for
is read once, through the type's `extent`, when the value is bound. Closures
and task bodies receive the dimension values of their enclosing body as extra
captures. Compiler-generated calls cannot supply values, so a `drop` method and
an `iter fn` take none. `with_dims` compiles to one comparison per position
whose source and target names differ and a move; `assume_dims` compares only
in debug builds.

### 13.4 Why one MIR for two backends works

The MIR encodes Paco's semantics, not any backend's quirks. Lowering MIR to
Cranelift IR is a near-1:1 translation; lowering MIR to LLVM IR involves more
type wrangling (LLVM's struct layout, pointer/integer distinction) but no
semantic decisions. The MIR is the **last point** where the two
backends share a representation, which is exactly where the differential test
suite (§19) anchors.

### 13.5 Autodiff (`paco-mir::autodiff`)

Gradients are a MIR-to-MIR transformation
([RFC 0021, automatic differentiation](https://github.com/pacolang/rfcs/blob/main/text/0021-automatic-differentiation.md)), run by the driver after
lowering and before code generation whenever a program calls
`stdlib::autodiff::grad`; `paco check` runs it too for such programs, so every
rejection is reported before code generation, on Paco source. Its output is
ordinary MIR, so `paco run` (a Cranelift debug build), `paco build` and
`paco build --release` all execute the same derivative code, and the
transform can differentiate its own output (a gradient of a gradient).

- **Sites.** Lowering turns `grad(f, inputs)` into a call to `$grad:` + `f`'s
  instance, with `f`'s own arguments (hidden `dim` arguments included). The
  transform replaces each one, innermost first, by: create a tape, call
  `f`'s *augmented primal*, call `f`'s *pullback* with seed `1.0` and
  pointers to zeroed adjoints of each input, build `(output, gradients)` and
  free the tape.
- **Activity.** Per function and per set of differentiated parameters, a
  flow-insensitive dataflow over locals marks values *varied* (reached from a
  differentiated parameter) and *useful* (reaching the result or a `&mut`
  parameter); only *active* values (both) get adjoints. Calls use per-callee
  summaries of which parameters reach which outputs, iterated bottom-up to a
  fixed point so recursion converges. Integers, `bool`, strings, FP8 and the
  hidden dimension arguments are never active. Tape handles are tracked as
  carriers, so a pullback being differentiated sees that what it pops
  depends on what the primal pushed.
- **Primal and pullback.** `f__primal_<mask>(params…, tape)` is `f` plus
  pushes onto the tape: the predecessor of every block with several (the
  branch trace, which also covers loops and early returns), the old value of
  every local the pullback reads before it is overwritten, and the final value
  of those locals when `f` returns. `f__pullback_<mask>(tape, seeds…,
  adjoint pointers…)` replays `f`'s blocks backwards, popping as it goes, so
  every derivative rule reads its operands exactly as the primal saw them.
  Adjoints of float leaves (fields of structs, tuples and enum payloads, at
  static paths) are pullback locals; adjoints of slice elements live in
  shadow buffers the tape keys by the primal buffer's address. Borrows are
  followed to the place they point at: a `&mut` parameter is in-out (its
  pullback seeds from the caller's adjoint of its final value and returns the
  adjoint of its initial one).
- **Rules.** `+ - * /`, unary `-`, float casts (adjoint cast back), casts to
  integers (zero), aggregates and projections (fieldwise), and every float
  math method (`sqrt`, `exp`, `ln`, `sin`, `cos`, `tanh`, `powf`, `abs`,
  `min`, `max`), in the value's own width. Rules with an infinite partial
  (`sqrt`, `ln`, `/`, `powf`) run only for a nonzero adjoint, so a value the
  primal computed but did not use contributes zero, not NaN.
- **Calls.** A call with active arguments calls the callee's primal (sharing
  the tape) and, in reverse, its pullback. A function with a registered
  `#[derivative(of = f)]` is not differentiated: the derivative runs in the
  primal, its `Pullback` value goes on the tape, and its `pullback` runs in
  reverse. The derivatives of the tape operations themselves (push, pop) are
  what makes second order work.
- **Tape.** `paco-runtime-ffi/src/autodiff.rs`: a byte stack of saved values
  and branch ids, an adjoint stack for second order, the shadow buffers, and
  the frees deferred while it records — `paco_free` hands every buffer the
  primal drops to the innermost recording tape, so the pullback can still read
  it; all of it is released when the gradient finishes, which the ASan leg
  checks for every gradient conformance case.
- **Diagnostics.** `PACO-E0810`–`PACO-E0815`, each on the offending
  statement with one note per call from the `grad` site.

Measured on `tests/bench/autodiff_scalar.paco` (a 10^6-iteration scalar
loop, `cargo test -p paco-driver --release --test main bench_autodiff --
--ignored --nocapture`, median of 5): the primal takes 11.7 ms (LLVM
release) and 12.6 ms (Cranelift), the gradient 43.0 ms and 46.3 ms; the
tape peaks at 32 000 048 bytes, 32 bytes per iteration (one branch id and
three saved values). `tests/conformance/autodiff/projectile_fit/input.paco` (13 gradients through 40
Euler steps each) runs in 2.7 ms; each tape peaks at 3 880 bytes. The
gradient is about 3.8 times the primal because each push and pop is a runtime
call; checkpointing (recomputing instead of storing) is not needed at these
sizes.

---

## 14. `comptime` evaluator (`paco-comptime`)

**Input:** a MIR `Body` plus an evaluation context.
**Output:** a value (which may be a `Code` value — a fragment of MIR — that
re-enters the pipeline).

The evaluator is an interpreter over the MIR. It supports the same
language users write, restricted to a deterministic, sandboxed subset:

- **No I/O.** Reading files, opening sockets, spawning tasks, or accessing the
  clock raises a `ComptimeError`.
- **No FFI.** Calls to `extern` functions are rejected *inside `comptime`*. The
  language itself has an FFI
  ([RFC 0018, foreign functions and `unsafe`](https://github.com/pacolang/rfcs/blob/main/text/0018-ffi-and-unsafe.md)); this is a sandbox restriction, not an
  absence. A foreign call at build time would make compilation depend on the
  host's shared libraries and would not be reproducible.
- **Bounded loops by quota.** A configurable instruction budget aborts runaway
  evaluation (denial-of-service protection at build time).
- **Type introspection is a first-class operation.** The evaluator exposes the
  type table as ordinary Paco values, so `comptime fn for_each_field(T: type)`
  is just a loop.
- **Same arithmetic and formatting as compiled code.** Integer operations are
  checked exactly as a debug build checks them (overflow is a compile error at
  the MIR span); float conversions, `format_float` and string building call
  the same Rust functions in `paco-runtime` that the runtime's `extern "C"`
  entry points wrap. A differential test compares `comptime { f(x) }` with
  `f(x)` at run time over the comptime subset (§19).

It evaluates `comptime` blocks and `comptime fn` calls for every command
(`check`, `run`, `build`), after borrow checking and before code generation, and
results are substituted as constants. The functions of the derives run earlier
(§8), and the `Code` values they give re-enter the pipeline. It is the only interpreter in the compiler: programs
never run on it, which keeps it small — it needs only what the
sandbox allows.

> The evaluator does *not* re-typecheck generated code. `Code` values returned
> from a derive join the AST before name resolution (§8), so the type checker
> sees them. This avoids the "evaluator and compiler disagree on what the code
> means" failure mode.

---

## 15. Codegen

Both codegen crates implement the same trait, `paco_mir::Backend`:

```rust
trait Backend {
    fn lower_body(&mut self, name: &str, body: &mir::Body) -> Result<(), String>;
    fn finish(self, target: &Target) -> Result<ObjectFile, String>;
}
```

`Target` carries the target triple (`None` for the host) and the build
profile. The driver picks `paco-codegen-cranelift` for `paco build` and
`paco-codegen-llvm` for `paco build --release` (spec §9); `--backend
cranelift|llvm` overrides that choice, and `--target <triple>` works with
either. A paco built without the `llvm` feature (most CI rows)
builds a plain `--release` with Cranelift and prints
`note: this paco has no LLVM backend; the release binary is built with
Cranelift` on stderr; an explicit `--backend llvm` fails there. Which types need drop/clone glue is decided once, in `paco_mir::glue`,
so both backends emit glue for exactly the same types.

### 15.1 Cranelift (dev)

Cranelift consumes one function at a time. The lowering is straightforward
because MIR is already CFG-shaped. Debug builds skip Cranelift's optimization
passes (`opt_level=none`) by design — compile speed is the goal; release
builds through Cranelift use `opt_level=speed`. Single-binary output is
produced via `cranelift-object`.

### 15.2 LLVM (release)

Implemented in `paco-codegen-llvm` against LLVM 18 through `inkwell` (safe
Rust bindings). Lowering mirrors the Cranelift one block for block: every
local gets an entry-block `alloca` that `mem2reg` later promotes, addresses
are real `ptr` values (integers are converted with `inttoptr`/`ptrtoint` only
where MIR mixes them), aggregate copies use the `llvm.memcpy` intrinsic, and
debug-profile arithmetic uses the `*.with.overflow` intrinsics before
trapping.

The LLVM backend runs LLVM's standard `default<O3>` pipeline on release
builds and emits an object file for the host or for any triple LLVM was
built for (x86-64 and AArch64 are initialized). The Paco compiler does *not* duplicate optimizations that LLVM already
does. The MIR is the only place where Paco-specific optimizations (e.g.
collapsing `Result<T, !>` into `T`) may live.

The one thing it does to the LLVM IR, before the pipeline runs, is in
`unwind.rs`. The code asks after a call whether the task unwinds, and a release
build takes the question out after a call that can't start that. A function can
unwind when it calls one that can. The ones it starts from are the functions of
the runtime, except for a list of those that neither panic nor wait, the ones of
C, and every call through a `fn` value or through `dyn`. It works on the IR
because drops, operators and the glue of the backend are calls there like any
other.

### 15.3 Semantic parity

The two backends MUST produce programs with identical observable semantics. The
mitigation — a shared conformance suite — is operationalized in §19.

---

## 16. Linking and the runtime ABI (`paco-link`)

`paco build` needs no C compiler, linker driver or distribution package. The
build's code generator emits the objects (LLVM one, Cranelift one for each group
of §18.2); `paco-link` builds the whole `ld.lld` command line itself and runs `rust-lld -flavor gnu`. The linker is
looked up in the distribution (`lib/paco/bin/rust-lld`), then in the rustup
toolchain that built `paco`, then as `ld.lld` on `PATH`.

**Link modes.** A program without `extern` blocks links **statically
against musl**: `crt1.o crti.o crtbegin.o <objects> libpaco_runtime.a
libunwind.a libc.a crtend.o crtn.o -static`, with `main` routed to the
runtime's `paco_rt_main`. The binary has no `PT_INTERP` and no `DT_NEEDED`
and runs on any Linux kernel of its architecture. A program with `extern`
blocks links **dynamically against the target's glibc**: the runtime
archive built for `<arch>-unknown-linux-gnu` provides the entry point
(`paco_rt_start`, calling `__libc_start_main`, so `crt1.o` and `libc6-dev`
are not needed), and the line names `libc.so.6`, `libm.so.6`,
`libgcc_s.so.1` and every `extern` library by path, with
`--dynamic-linker /lib64/ld-linux-x86-64.so.2` or
`/lib/ld-linux-aarch64.so.1`. Libraries are searched in `<root>/lib/<multiarch>`,
`<root>/usr/lib/<multiarch>`, `lib64`, `usr/lib64`, `usr/local/lib`, `lib`,
`usr/lib` (plus `LIBRARY_PATH` for host builds), where `<root>` is `/` or
`--sysroot`/`PACO_SYSROOT`. `--link static|dynamic` overrides the choice;
static mode with an `extern` block is `PACO-E0804`, a missing glibc
`PACO-E0802`, a missing `extern` library `PACO-E0803`, a missing
distribution file `PACO-E0805`. The native libraries Rust's standard
library needs on each target are checked against these lines by
`paco-link/tests/native_static_libs.rs`.

**Symbols.** `LinkRequest::strip` says what the linker leaves out. A release
build passes `Strip::All` (`--strip-all` for ELF, `-S -x` for Mach-O), and with
`--symbols` `Strip::Debug` (`--strip-debug`, `-S`), which still drops the runtime's
debug information. Debug builds pass `Strip::None`, because panic traces read the
tables, and `PACO_SANITIZE` builds ignore it, because the reports read them. PE has no names in the
executable. Mach-O keeps the exported names, which `-x` doesn't cover. On x86-64
Linux a one-line release program went from 5,253,864 to 878,872 bytes.

**Targets.** `--target <arch>-unknown-linux` (and the default, the host's
architecture) is completed to `-musl` or `-gnu` by the link mode; an
explicit `-musl`/`-gnu` suffix selects the mode. Both code generators
receive the completed triple. `x86_64` and `aarch64` are supported from
either host; cross-compiled programs are tested under `qemu-<arch>` when it
is installed (`paco_test_harness::run_for_target`). A program that starts
another one of its architecture also needs qemu registered with the kernel
(`qemu-user-binfmt` on Debian and Ubuntu). Every compiled
conformance program printed the same output on `aarch64` (static, both
backends, debug and release, under qemu 10.0) as on `x86_64` when checked
on 2026-09-24, so no case has a per-target expectation.

**Distribution layout** (`scripts/dist.sh`):

```
bin/paco, bin/paco-compile
lib/paco/bin/rust-lld
lib/paco/lib/libLLVM.so.*        (rust-lld's shared library, Linux)
lib/paco/stdlib/
Linux:   lib/paco/<arch>-unknown-linux-musl/{crt1.o,crti.o,crtn.o,crtbegin.o,crtend.o,libc.a,libunwind.a,libpaco_runtime.a}
         lib/paco/<arch>-unknown-linux-gnu/libpaco_runtime.a
macOS:   lib/paco/<host>/libpaco_runtime.a
Windows: lib/paco/<host>/{libpaco_runtime.a,windows.<version>.lib}
```

A Linux distribution carries both architectures' runtimes; a macOS or
Windows one carries only its host's, and links against the platform's own
SDK: the Xcode command line tools on macOS, the MSVC build tools and
Windows SDK on Windows. `.github/workflows/release.yml` builds and checks one
per platform on a `v*` tag, and refuses a tag other than `v` followed by the
version in `compiler/Cargo.toml` and `runtime/Cargo.toml`. That one version
covers the compiler, the runtime and the stdlib; `paco --version` prints it,
and `CHANGELOG.md` records what each one changed. The workflow builds
`paco-compile` with the LLVM backend, linked statically against an LLVM
18.1.8 that `scripts/build-llvm.sh` builds with static libraries only and no
optional dependency, cached per runner; `scripts/check-dist.sh` fails if
`paco build --release` falls back to Cranelift.

`paco` finds `lib/paco` next to its own executable. A development checkout
uses the rustup toolchain's `self-contained/` musl files and
`runtime/target/<target>/release/libpaco_runtime_ffi.a`; `paco-link/build.rs`
builds the host's musl and gnu runtimes, and `scripts/dist.sh` builds the
other architecture's (its allocator is C, compiled with clang against
Debian headers fetched by `scripts/fetch-sysroot.sh`).

**Runtime.** The runtime is Rust only (`runtime/paco-runtime-ffi`); no C
source is compiled when a program is built. Besides the concurrency
entry points (`paco_rt_spawn`, `paco_rt_join`, `paco_rt_channel`,
`paco_rt_send`, `paco_rt_recv`, `paco_rt_scope_*` and handle retain/release), it
exports the print, string, float-conversion and file helpers and the
process entry: `paco_rt_main` starts the scheduler, calls `__paco_entry`,
waits for the tasks still running and returns its result as the exit code when the `__paco_entry_returns_value`
byte the code generators emit is 1. stdout goes through one buffered writer
flushed at exit and before every stderr write. Float printing and
`float_to_string` take the value widened to `f64` plus a format code (0–3 the
small formats, 4 `f32`, 5 `f64`) and call `paco_runtime::format_float`, the
same function the `comptime` evaluator uses, so a float computed at compile
time prints the same text as one computed at run time.

**Panics.** `panic(..)` and every runtime check (bounds, division by zero,
debug overflow, `unwrap`) call `paco_rt_panic` with the message and the address
of an entry in the function's location table, which has the file, line and
column of the MIR span. The table is a data object of its own, so the machine
code of a function doesn't change when it moves to other lines. The runtime prints `panic at file:line:col:
message`; inside a spawned task the panic ends the task and `join` returns
`Err`; in `main` the process exits with status 101. Debug builds carry line
tables and frame pointers, and the runtime prints a trace of Paco functions
after the panic line.

**Allocator.** Compiled code and the runtime allocate with `paco_alloc`,
`paco_calloc`, `paco_realloc` and `paco_free`, backed by mimalloc (also
Rust's global allocator). None of them returns null: when the allocator has
no memory to give, or `paco_calloc`'s `count * size` overflows, the process
aborts with Rust's `memory allocation of N bytes failed`, so generated code
uses the result unchecked. C libraries called through `extern` keep their own
allocator: Paco frees Paco memory, C frees C memory. The `alloc_churn`
benchmark (`tests/bench/alloc_churn.paco`, `cargo test -p paco-driver --test
bench_alloc -- --ignored`, median of 5 runs on x86_64) measured static
mimalloc 0.12 s, dynamic mimalloc 0.09 s, dynamic glibc `malloc` 0.12 s;
the tolerance is 10 % over glibc `malloc`. Short string copies are inlined
because musl's `memcpy` start-up cost otherwise dominated the static build.

**libm.** Static programs cannot call `libm`: math functions are reached
only through `extern` blocks, which link dynamically against glibc, and
compiled code emits no libm calls (float `%` is not compiled yet; when it is,
it lowers to `fmod`, which is exact in musl and glibc alike). musl's
rounding of transcendental functions therefore never shows;
`tests/conformance/numerics/libm_boundaries` pins glibc's results.

**Sanitizers.** `PACO_SANITIZE=address` forces dynamic mode and links
through the system `cc -fsanitize=address` with the runtime built with the
`system-alloc` feature (libc `malloc`), so LeakSanitizer sees every
allocation. It is the one path that needs a C compiler; only the test
suite uses it. `PACO_SYSTEM_ALLOC=1` links that runtime without the
sanitizer, for allocator comparisons.

**macOS.** `aarch64` and `x86_64` macOS are native hosts and targets on
both backends. Programs link with `rust-lld -flavor darwin` against the
macOS SDK (`SDKROOT`, else the SDK of the developer directory
`xcode-select` records, else `xcrun --show-sdk-path`): `-platform_version
macos 11.0`, `-lSystem -liconv -dead_strip_dylibs`, `_main` aliased to
`_paco_rt_main`, so a binary loads only `libSystem` and no C compiler is
run (through `cc` a hello-world link took 323 ms on the CI runner, through
`rust-lld` 82 ms). `extern` libraries are found as `.dylib`, `.tbd` or `.a`
in `LIBRARY_PATH`, the SDK's `usr/lib`, `/opt/homebrew/lib` and
`/usr/local/lib`; a missing one is `PACO-E0803` naming those directories.
Mach-O links leave DWARF in the
object files, and panic traces read it from `<output>.dwarf` (the `paco run`
cache keeps it beside the binary). With Cranelift no object has any: after the
link, `paco` writes that file from the symbol table of the binary and the
positions of §18.2. With LLVM a debug link runs `dsymutil --flat`, and
the runtime archive is built with its DWARF stripped so `dsymutil` only
copies the program's. Linux targets build from macOS
through the `rust-lld` path above; the Linux runtime's C allocator compiles
with the host clang against Debian headers (`scripts/runtime-env.sh`, with
`llvm-ar` from `rustup component add llvm-tools`). LeakSanitizer does not
exist on macOS, so the AddressSanitizer check there covers double frees and
use-after-free only.

**Windows.** `x86_64` Windows links PE/COFF with `rust-lld -flavor link`:
entry `mainCRTStartup`, `main` aliased to `paco_rt_main`, the CRT and SDK
import libraries (`kernel32`, `advapi32`, `ntdll`, `userenv`, `ws2_32`,
`dbghelp`, `bcrypt`, `msvcrt`) from the MSVC environment `cc` locates
(`LIB`), `extern` libraries as `<name>.lib` (`PACO-E0803` names the searched
directories), and `/debug:dwarf` for debug builds. Executables end in
`.exe`, also in the `paco run` cache.

Self-contained Mach-O and COFF linking, without the platform SDK, stays out
of scope: `libSystem`, the Windows CRT and the import libraries cannot be
redistributed.

---

## 17. Diagnostics (`paco-diag`)

A diagnostic is:

```rust
struct Diagnostic {
    code: DiagCode,       // e.g. "PACO-E0042" or "PACO-E0501"
    severity: Severity,   // Error | Warning | Note | Help
    primary: Label,       // (Span, message)
    secondary: Vec<Label>, // notes with a location: where each dimension was bound
    notes: Vec<String>,
    fixes: Vec<Fix>,      // at most two, ranked; each a title, an applicability and byte edits
}
```

`paco explain <code>` prints a code's registry entry (embedded at build time).
Codes are case-insensitive; the `PACO-` prefix is optional. `paco shapes <file>`
prints the type of every `let` with dimensions and where
each name in it was bound. Every command but `paco run` has a form for tools
(§17.3).

Rendering is delegated to `ariadne`.
The compiler never prints diagnostics from inside a phase; it collects them in
a `Reporter` and emits them in source order at the end. This guarantees
deterministic output across runs — important for golden tests (§19).

### 17.1 Codes and the lint catalogue

Every diagnostic carries a stable code. Errors use `PACO-Exxxx`; named warnings
use `PACO-Lxxxx` and have a name, which `#[allow(name)]` takes (spec §13, "Lints").
`paco-types` runs the lints on a module without errors, in `lints.rs`, and drops
those an `#[allow]` covers before anyone sees them. The `Reporter` ignores the
lints of the standard library's and other projects' files when a program imports
them.

### 17.2 Fixes

Whenever the compiler can name the exact change, the diagnostic carries it as a
`Fix`. This is the operational form of spec §16's promise: "error messages suggest
the exact annotation to paste". Its `Applicability` says what may be done with it:

- `mechanical`: the program compiles and nothing else about it changes.
  `paco fix` makes it, and an editor offers it as the preferred one.
- `review`: it compiles, but it is a decision, such as a `.clone()`, a `mut` or
  a discarded error.
- `placeholder`: it has a `todo()` or something else to fill in.

Mechanical fixes come first, then `review`, then `placeholder`.

A phase writes a fix from what it knows at the error, and `paco-driver/src/fixes.rs`
finishes them before they are printed or offered. It indents the lines a fix
adds, finds the types of a function to create, and checks the claim: the program is
analysed again with the mechanical fixes made in memory, and one that brings an
error the program didn't have becomes `review`. That costs nothing where no fix is
mechanical and no called name is missing.

`paco fix` makes them in rounds, up to ten, because one error can hide another, and
writes the files at the end. A round makes together only the fixes that were checked
together. It changes the files under its path that belong to that project, never a
dependency or the standard library.

### 17.3 Output for tools: `--json`

With `--json`, stdout is JSON Lines: one object per line and nothing else. Text
for a person isn't printed there, and exit statuses don't change. Every object
has a `type`.

- The first line is `{"type":"paco","version":"0.1.0","schema":1}`.
- The last line is `{"type":"result","ok":true}`, with more fields for some
  commands. It is printed on every path, a usage error and a compiler panic
  included, so output without one means the process died.
- A failure of the command itself is `{"type":"error","message":"..."}`, before
  the result.

`paco run` rejects the flag with exit status 2, because its stdout is the
program's.

| Command | Objects | Fields of the result |
|---|---|---|
| any that compiles | `diagnostic` | |
| `check` | | `errors`, `warnings` |
| `build` | | `errors`, `warnings`, `artifact` (absolute path) |
| `test` | `test`: `name`, `status`, `duration_ns`; a failure adds `message` and `output` | `passed`, `failed` |
| `test --bench` | `test`: `name`, `status`, `ns_per_iter`, `iterations` | `passed`, `failed` |
| `fmt` | `format`: `file`, `changed`, and `formatted` without `--write` | |
| `explain` | `explain`: `code`, `message_template`, `severity`, `explanation`, `cause`, `fix`, `spec_ref`, `status` | |
| `guide` | `guide`: `topic`, `text`, and for the overview `topics`, each with `name` and `summary` | |
| `query` | `query`: `query`, the name of the question, and its answer (below) | `errors` |
| `rename` | `rename`: `edits`, each with `file`, `start`, `end` and `replacement`, and `files`, how many | `errors` |
| `shapes` | `shape`: `file`, `line`, `name`, `ty`, `names` | |
| `get`, `mod tidy` | `dependency`: `module`, `version`, `action` | |
| `fix` | `fixed`: `file`, `line`, `column`, `code`, `title` | `errors`, how many are left |
| `mod migrate` | `fixed`: `file` | |
| `new`, `clean`, `mod init` | none | |

`paco query` and `paco rename` print this without the flag too. A location has the
`file`, `line`, `column`, `end_line`, `end_column`, `start` and `end` of a diagnostic.

| Question | Fields of the answer |
|---|---|
| `type` | `expr` (location), `ty` |
| `def` | `kind`, `path`, `location` |
| `refs` | `def`, and `refs`, each with `location`, `in_test` and `kind`: `call`, `read`, `write`, `type` or `pattern` |
| `sig` | `path`, `generics` (`name`, `bounds`), `params` (`name`, `ty`, `mode`), `returns`, `pub`, `doc` |
| `doc` | `path`, `signature`, `doc`, `examples` |
| `todos` | `todos`, each with `location`, `message`, `expected_type` and `function`; the last three can be `null` |
| `outline` | `module`, and `items`, each with `kind`, `name`, `pub`, `location`, `signature` and `children` |

A parameter's `mode` is `copy`, `move`, `borrow` or `borrow_mut`.

A test's `status` is `pass`, `fail` or `bench`. A dependency's `action` is
`fetched` or `unchanged` for `get`; for `mod tidy`, `added` is one the code uses
and `paco.mod` doesn't declare, and `removed` one that `paco.mod` doesn't need.

A diagnostic:

```json
{"type":"diagnostic","code":"PACO-E0501","severity":"error","message":"use of moved value `s`",
 "file":"main.paco","line":8,"column":11,"end_line":8,"end_column":12,"start":92,"end":93,
 "labels":[{"message":"value moved here","file":"main.paco","line":7,"column":10,"end_line":7,"end_column":11,"start":79,"end":80}],
 "notes":["..."],
 "fixes":[{"rank":1,"title":"...","applicability":"review","edits":[{"file":"main.paco","start":79,"end":80,"replacement":"s.clone()"}]}]}
```

It is one line in the output. Lines and columns start at 1 and columns count
bytes; `start` and `end` are byte offsets. Applying a fix's edits to the
unchanged source yields the repaired program, and `applicability` is `mechanical`,
`review` or `placeholder` (§17.2). A lint has one more field, `"lint":"unhandled_result"`, the name
`#[allow]` takes. The warning for a `todo()` has `expected_type`, the type that
belongs there, and `todo_message`, when they are known.

Adding a field or a `type` is compatible, so a reader skips what it doesn't know.
Removing or renaming a field, or changing what one means, raises `schema`.

---

## 18. Incremental compilation

The unit of work is one definition. Each phase has a result per definition,
stored in the build cache under a hash of everything the result depends on.
There is no daemon: a new process reads what the last one wrote. The language
server keeps the same results in memory, through the same functions.

There is no query engine in the style of `salsa` either. It would track
dependencies at run time, and need a process that stays alive or its whole graph
written and read back. Paco's dependencies can be stated in advance, because a
body depends on the signatures it names, and hashes of content need no
invalidation.

[#440](https://github.com/pacolang/paco/issues/440) builds this in both compilers:
in the one in Paco from stage 2 of the self-hosting, and in the one in Rust in
steps. So far the compiler in Rust has:

| In the Rust compiler | Rules |
|---|---|
| Node numbers, spans relative to the definition (§6) | 2, 3 |
| `NodeMap` for every result about a node (§6) | 2 |
| A table of panic positions for each function (§16) | 9 |
| The cache of whole programs and of what `paco check` and `paco build` said (§18.1) | 16 |
| The machine code of a development build, in groups (§18.2) | 9, 10, 11, 16, 17 |

**Units and keys**

1. A *definition* is a function, a method, a type, a trait, the header of a
   `methods` block, or a constant. An instance of a generic function is a
   definition of its own, named by the function and its type arguments. What a
   derive generates belongs to the type it was derived for.
2. A stored result names a definition by its path (`module::Type::method`),
   never by its position. Inside a definition, nodes are numbered from zero, and
   results about nodes are arrays indexed by that number.
3. A position inside a definition is stored relative to its first byte. Only
   printing a diagnostic, or writing the table of rule 9, turns it into a line of
   the file.
4. Every definition has an *interface* and a *body*. The interface is everything
   another definition can observe without reading the body: for a function, the
   signature with its bounds; for a type, its fields, their types and
   visibility, and its layout attributes; for a constant, its type and its value.
5. Some facts are inferred from a body and seen from outside: whether a generic
   function needs its type parameters to be safe to move to another task,
   whether a function can run at compile time, whether it can be differentiated.
   They are a result with a hash of its own. A change in a body that leaves its
   facts equal stops there.
6. The key of a result is the hash of the version of the compiler, the phase, the
   tokens of the definition without comments or whitespace, and the interface and
   facts of every definition it names. A function evaluated at compile time also
   contributes its body, and the bodies it calls.
7. Comments and formatting are never part of a key, except `///` text for the
   results that show it.

**Results**

8. The results are the types and resolutions of a body, the borrow and drop plan,
   the facts, the MIR, and the machine code. Diagnostics are part of the result
   that produced them, so a cached warning is printed again.
9. Machine code never contains a line number. A place that can panic refers to an
   entry of a table, which has the file, the line and the column.
10. A development build groups machine code into up to 64 object files by the hash
    of the definition's path, and compiles only the groups with a change. A release
    build reuses everything up to MIR, and LLVM runs on the whole program.
11. An incremental build gives the same bytes as a clean one: the same binary, and
    the same diagnostics in the same order.

**Tests**

12. The result of a `#[test]` is cached under the hash of the machine code it can
    reach, the runtime and the target. A cached pass is reported as cached.
13. Only a pass is cached. A failure always runs again.
14. A test isn't cached when it can reach a function that depends on the outside:
    the network, files, the environment, processes, the clock or random numbers.
    `extern` functions count too. A call through `dyn` or a stored closure can
    reach every function of that type.
15. `paco test --no-cache` runs everything. Benchmarks are never cached.

**The cache**

16. Results live in the directory of §18.1, with its limits, its cleaning and its
    atomic writes. A damaged or missing entry is a miss.
17. `PACO_CACHE_VERIFY=1` computes every result even when it is cached, and fails
    with the definition's name when they differ.

In the Paco compiler, a phase is one function that takes a definition and the
interfaces it names, and returns a result that can be written. The driver has the
only loop and the only access to the cache. The function that computes a key
receives the same interfaces as the phase, so a phase can't use anything that
isn't in its key.

### 18.1 Build cache and `paco run`

`paco run` is `paco build` (Cranelift, debug) plus execution, with a
content-addressed cache in front, modelled on Go's `GOCACHE`. The
cache directory is `PACO_CACHE`, else `$XDG_CACHE_HOME/paco`, else
`~/.cache/paco`. An *index key* hashes the non-file inputs (compiler version,
entry path, profile, backend, target, link mode, sysroot, sanitizer, runtime
archive); it names a manifest listing every source file the last build read
(entry, imported modules, `stdlib`) with its content hash. If every listed file
still hashes the same, the manifest names the cached binary, which is executed
without lexing, compiling or linking. Otherwise the program is built, and binary
and manifest are published by write-to-temp and rename, so concurrent runs never
see partial files. The manifest gets its name once both files are on the disk, so
a program that a power failure cut is never found. `paco run` doesn't wait for
that. On Unix another process does it, which isn't a child of the program and is
out of the reach of its Ctrl-C; elsewhere a thread does, while `paco` waits for
the program. Each binary has a name of its own, and the ones that no manifest
names are pruned. Entries unused for 30 days, then
the least recently used beyond 1 GiB, are pruned: once a day, and sooner when 256 MiB
of binaries were published since the last time. `paco clean --cache` empties
the cache. Hashes are XXH3-128.

`paco test` keeps its binaries in the same cache, one per test file and one
more for its benchmarks. The index key also has the backend and where the
file's imports are looked up. A test file whose inputs are the same isn't
compiled again, but its tests always run. The filter isn't in the key: a
binary holds every test of its file and is told which one to run.

`paco check` and `paco build` keep a *report* there: what the command printed,
as text or as `--json`, whether it succeeded, and the hash of each file it read.
While the hashes are the same, the next one with the same options prints the
report and does nothing else.

- The files include each `paco.mod` that was looked for and wasn't there, up to
  the root of the project, the one of each module the project needs, and the
  listing of each directory with a source.
- `paco check` keeps its errors too, except those from before every file is
  found and parsed, because such an error can be about a file that isn't there.
- `paco build` keeps a report only when it succeeds. The binary is one of the
  files, so a binary that is gone or that other options wrote is linked again.
  The cache has no copy of it. A build with `-L`, `#[link]` or more objects has
  no report, because the linker doesn't say which files it found.
- `--no-cache` uses nothing from the cache and writes nothing to it, and
  `PACO_CACHE_VERIFY=1` does the work and fails if the report is another.

With one file of 4,000 functions on 4 cores, `paco check` takes 636 ms and 12 ms
the second time, and `paco build` takes 2,600 ms and 18 ms.

The `paco` executable is a small launcher that does not load LLVM: it parses
`paco run [FILE] [-- ARGS]`, looks the program up in the cache and, on a hit,
`exec`s the cached binary. Anything else, including a miss, is handed to
`paco-compile` next to it, which holds the whole compiler. Cache keys name
`paco-compile`'s path, size and modification time. `rust-lld` links with
`--threads=1`: for programs this size its thread pool costs more than it saves.

Latency targets for hello world: at most 10 ms of overhead on a cache hit and
at most 150 ms end to end on a miss, and `paco run` at least as fast as the
equivalent Rust workflow. Measured on the reference machine (release `paco`,
medians; `compiler/paco-driver/tests/run_latency.rs` and
`scripts/bench_run_latency.sh`):

| Scenario | `paco run` | Rust |
|---|---|---|
| hello world, cache hit (binary alone 1.7 ms) | 5.7 ms | `cargo run` 36.8 ms |
| hello world, miss | 53.2 ms | `rustc` + run 270.1 ms, fresh `cargo run` 356.2 ms |
| medium program, cache hit | 6.4 ms | `cargo run` 37.4 ms |
| medium program, miss | 71.9 ms | `rustc` + run 326.2 ms, fresh `cargo run` 446.7 ms |

This cache is all or nothing. After a changed byte, a build can reuse only what
§18.2 and §18.4 say, and a check only the bodies of §18.3.

### 18.2 The code of a development build

Cranelift generates the functions of a program in groups, one object file each,
and a group stays in the cache as `objects/<key>.o`. `paco build`, `paco run` and
`paco test` share them.

- **Groups** (`paco-codegen-cranelift/src/groups.rs`). The hash of a function's
  symbol chooses its group, so an edit moves no other function to another one.
  There is one group for every 32 to 64 functions, up to 64 groups. A group has its own
  drop glue and its own constants.
- **Names.** The symbol of a closure, a task or another function that lowering
  outlines comes from the function it was in and its order there
  (`name_outlined`), not from a counter of the program.
- **Keys** (`paco-mir/src/fingerprint.rs`). The key of a group is the hash of the
  compiler, the target and Cranelift's settings; the MIR of its functions; the
  signature of each function of another group that they name, or all of its MIR for
  a generator, whose caller lays out its state; and for each type they reach, its
  layout and its `drop`. The code that hashes MIR matches every variant and every
  field, so a new one doesn't compile until it is part of the key.
- **Positions.** The MIR refers to source positions by span. The key and the code
  have the number of the span in its function, in order of appearance, so neither
  changes when code moves or is formatted. With each object the cache has, for
  each function, its size, the span of each range of code, and the spans it can
  panic at. Every build writes one more object from that: the location tables
  (§16) and the DWARF of all the groups. On macOS the DWARF goes in the file next
  to the binary, after the link.
- **A clean build** makes the same groups in the same order, so its binary is the
  same byte for byte. On macOS that needs the cache at the same path, which the
  binary has. `paco-driver/tests/incremental.rs` makes random edits to
  programs and compares each build with a clean one; `PACO_RANDOM_EDITS=1000` sets
  how many. `PACO_CACHE_VERIFY=1` generates every group again and fails, naming its
  functions, when the cache has something else.

An entry has a hash of its content, and a damaged one is a miss. Without a cache
directory the objects go next to the binary and are removed after the link.

Cranelift's verifier checks the code generator, not the program, so only a `paco`
built with debug assertions, like the one the tests use, runs it.

### 18.2 Analysis for editors

`analysis::analyze` runs the passes of `paco check` for `paco lsp`, `paco query` and
`paco rename`, on the same loader,
with three differences: the text of an open document wins over the file on disk, a
statement or an import with an error is left out instead of ending the analysis, and
the passes after an error still run, in silence, for what they find out about the rest.

Its result has the diagnostics and an `Index`: every definition, every use of one with
its byte range, and the type of every expression. A request is a lookup in it, so an
editor never gets another answer than the compiler's. `Workspace` keeps one analysis for
each program, which is the entry file's, a test file's, or a module no program imports,
and forgets them all on a change. Diagnostics are computed 150 ms after the last change.

A rename is checked, not predicted: the project is analysed again with the edits made in
memory, and the rename is refused when there are more errors than before or when the
renamed definition isn't used in exactly the edited places.

Completion works on text that isn't a program yet, and the parser of `paco check` never
sees it. `cursor` reads the tokens around the cursor, decides what may be written there,
and makes a copy of the text that parses: the name `__cursor__` for the word being
written, and the brackets and the `;` that its line lacks. `analyze_in` analyses that
copy with the bodies of the other functions emptied, so an answer costs one function and
not the program. The checker records what `value.__cursor__` could name from the tables
it checks a call with, and `complete` finds the rest in the `Index`.

---

### 18.3 The bodies a check skips

`paco check` prints nothing about a body it has nothing against, so the cache
only keeps which bodies those are (`paco-driver/src/bodies.rs`): the length and
the hash of the text of each, by its order in its file, and one hash of
everything around them. That hash has the tokens outside of those bodies, in the
program and in the standard library, the project files, the settings and the
compiler.

At the `{` after a `fn` and its name, the lexer compares the text there with the
hash kept for that body, and makes one `Body` token of it when they are the same.
The parser takes that token only as the body of a function, and marks the function
`is_unread`: names, types and borrows collect its signature and go past it. Once
every file is read, the check compares the hash of what is around the bodies. If it
isn't the same, or there was an error before that, the check starts again and
reads every body. So a changed signature, type, constant or `use` line checks
everything.

A body is checked each time, whatever its hash, when something else depends on it:

- a warning is on it, or an `#[allow]` or another attribute;
- it is a `next`, an `iter fn` or a trait's default, or takes `self` by value,
  because other checks read those bodies;
- it needs something of its type parameters to give a value to a task, or calls
  a function that does (`TaskLinks`). When that set of functions changes, the
  check starts again with every body;
- it counts towards an `#[instantiation_limit]`;
- it is in the standard library and the program derives something other than
  `Copy`, because the check runs those functions.

A program is checked whole when the check also lowers it, as with `comptime`,
`grad`, a packed struct or an assignment through a dereference, and when it
declares a derive. Nothing is kept from a check with an error, so the bodies
from before it are still there once it is fixed.

`PACO_CACHE_VERIFY=1` also checks every body and fails when that says something
else. With one file of 4,000 functions on 4 cores, `paco check` after an edit in
one body takes about 50 ms, from 660.

### 18.4 The functions a build goes past

A build generates code only for the functions that something outside of the program
calls, and those that they reach (`paco-driver/src/lowering.rs`). The first are the
entry, each `extern "C" fn`, and each function that names a foreign one, because the
linker reports a foreign function that no library has. A function reaches the ones that
its MIR calls, takes the address of or puts in a table, and the `drop` of each type that
its values hold.

It lowers more than that. A function of the program or of a dependency is lowered also
when nothing calls it, because lowering reports errors and evaluates `comptime` blocks.
Its code is left out after that. A function of the standard library has nothing to report,
so it is lowered only when something that was lowered reaches it.

`paco build` and `paco run` skip bodies the same way, but they also need code.
After a development build, the file with the hashes also has a *plan*
(`paco-driver/src/plan.rs`): the functions and instances of the program, with the
definition each is from, the ones each asks for and the symbols and spans of its code,
if it has any; and the key (§18.2) of each group.

When only bodies changed, the next build (`paco-driver/src/part.rs`):

1. finds the groups with code from those bodies, and reads and checks every body
   with code in them;
2. lowers the functions of those groups, and follows what the changed ones ask
   for. A function that gets code, or that nothing asks for any more, changes its
   group too, so this goes on until no other group changes;
3. declares the functions the new code refers to, from their signatures alone;
4. takes the object of every other group from the cache, by the key in the plan,
   and writes the object with all the positions from the spans in the plan.

When it needs a body it didn't read, the build starts again with that one, up to
four times, and then with all of them. It also starts again with all of them when
it can't be sure that a part is enough: the number of groups changed, an object is
gone, there is an error in lowering, or a constant's initializer calls a function.

These programs have no plan, so an edit builds them whole except for §18.2: the
ones a check needs whole (§18.3), the ones with a dimension name, whose types have
numbers of this process, and the ones where two functions have the same symbol.
There is none with `--release` or the LLVM backend.

The tests of §18.2 cover this too. With one file of 4,000 functions on 4 cores,
`paco build` after an edit in one body takes about 210 ms, from 780. An edit to a
signature, a type or a constant still checks and lowers the whole program.

## 19. Testing infrastructure (`paco-test-harness`)

The compiler ships four test bucket kinds, all run by `cargo test`:

1. **Unit tests** inside each crate. Standard Rust.
2. **Golden tests** of diagnostics. A `should_fail` `.paco` file plus an
   expected stderr (a `.stderr` file). The harness invokes the compiler and
   diffs the actual stderr against the expected one. Tests are pinned to
   diagnostic *codes*, not exact wording, where possible, so that error
   prose can be improved without churn.
3. **Run-output tests.** A case directory under `tests/conformance/` holds
   `input.paco`, its `expected.stdout` (and `expected.stderr`, the exit
   status in `flags.toml`), and any files it reads. The harness builds and
   runs the binary in a fresh copy of that directory, so the program names
   its files relative to the case and what it writes stays apart from the
   other runs, with the case's `input.stdin`, if any, piped to it; the
   output must match. They are meant to grow into a canonical, realistic
   corpus over time.

   `flags.toml` accepts these keys; every one is optional except `kind`, and
   an unknown key fails the case:

   | Key | Meaning | Default |
   |-----|---------|---------|
   | `kind` | `run`, `fail` (the compiler must reject the input) or `check` (`paco check` must accept it and exit 0) | required |
   | `feature_min` | skip below this feature level | `0` |
   | `build` | also build every leg | `false` |
   | `exit`, `release_exit` | the compiled program's exit status, per profile | `0` |
   | `comptime_differential` | also run every `print` in `main` through `comptime` | `false` |
   | `timeout_s` | kill the compiler or the program after this many seconds | `60` |
   | `stderr` | `exact`, or `contains`: every expected line appears in order, other lines between | `"exact"` |
   | `platforms` | `linux`, `macos`, `windows`; elsewhere the case is skipped | all |
   | `env` | environment variables for the compiled program | none |
   | `signal` | the signal that must end the program, instead of an exit status (Unix only) | none |
   | `c_sources` | C files compiled with the host compiler and linked into the program | none |

   A skipped case is counted and printed (`skipped: <case>: <reason>`); a run
   in which every selected case is skipped fails. `c_sources` needs a C
   compiler (`Toolchain::c_compiler`: `CC`, then `cc`, `clang`, `gcc`, `cl` on
   `PATH`); without one the case is skipped on a developer's machine and fails
   when `CI` is set. The time limit covers everything the case started: the
   child runs in its own process group (Unix) or is killed as a tree
   (Windows), and its output is drained by two threads while the harness
   waits.
4. **Differential tests.** Every conformance program runs through Cranelift
   and LLVM, debug and release, statically and dynamically linked, and every
   output must equal the others and the case's hand-reviewed expected output
   (the parity mitigation of §15.3). There is no interpreter leg:
   since a MIR lowering bug gives the same wrong answer on every backend, the
   review of expected output is what catches it. A second differential
   compares the `comptime` evaluator (§14) with compiled code over the
   comptime subset (`tests/conformance/comptime/`).
5. **The front end in Paco.** `selfhost/` must print the same tokens, syntax
   tree, locals, `match` analysis, declared types and diagnostics as the Rust
   crates for every `.paco` file here, so a change to `paco-syntax`,
   `paco-resolve`, `paco-match` or `ty_from_ast` in `paco-types` is made in
   both. Run
   `cargo test -p paco-driver --test main -- selfhost::`.

The compiler is fuzzed with `cargo-fuzz`, under one invariant: for any input it
succeeds or reports diagnostics, and never panics, hangs (more than 10 seconds),
takes more than 2 GiB or overflows its stack. `compiler/fuzz` has four targets:
`lex_parse` sends any bytes through the lexer, the parser and the formatter, whose
output has to format to itself; `check` runs everything `paco check` does; `lower`
adds the lowering to MIR and the evaluation of constants; `codegen` adds the code of
a debug build, with the verifier of Cranelift on. The inputs of the last three come
from a mutator that edits a program into another that still parses. They start from
the conformance cases and the standard library:

```
cd compiler/fuzz
./seed.sh
cargo +nightly fuzz run -s none check
python3 triage.py target/x86_64-unknown-linux-gnu/release/check artifacts/check
```

`.github/workflows/fuzz.yml` runs each target every night and opens an issue for
each new failure. The fix of one adds its program under `tests/conformance/fuzz/`.

Recursion is bounded in the parser: 256 levels of nesting and 1024 links in a chain
(`MAX_NESTING` and `MAX_CHAIN`, `PACO-E0117`). The driver runs the passes on a
thread whose stack holds the tallest tree that allows, so no pass needs a limit of
its own.

The compiler has no property tests yet. The intended borrow checker invariant is "if
the program compiles, it is memory-safe", checked against a reference checker
on small programs.

---

## 20. Phase-aligned implementation order

The phases of `requirements.md` §4 map onto the crates above as follows.

| Phase | What ships                                                | Crates touched                                             |
|-------|-----------------------------------------------------------|------------------------------------------------------------|
| 0     | Workspace, CI, empty stubs.                               | All — but only skeletons.                                  |
| 1     | "Hello world" and factorial via interpreter.              | `paco-syntax`, `paco-resolve`, `paco-types` (minimal), `paco-mir` (minimal), `paco-eval` (since removed), `paco-driver`, `paco-diag`. |
| 2     | Structs, enums, methods, static typing.                   | `paco-types`.                                              |
| 2b    | Modules, `pub`, `const`, reduced-precision floats, `extern` declarations. | `paco-syntax` (lexer/parser), `paco-resolve` (module graph, visibility), `paco-types` (float types). |
| 3     | `match` with exhaustiveness, `if let`, `while let`.       | `paco-match`.                                              |
| 4     | Ownership + move + RAII (no borrowing yet).               | `paco-borrow` (sub-phase §12.1), `paco-mir` (`Drop`).      |
| 5     | Borrows + lifetime inference. **Highest risk.**           | `paco-borrow` (sub-phases §12.2, §12.3).                   |
| 6     | Traits, implicit satisfaction, generics, `dyn`, operators.| `paco-types` (trait solver), `paco-mir` (monomorphization).|
| 7     | Cranelift codegen; `paco run` compiles and executes.| `paco-codegen-cranelift`, `paco-link`.                     |
| 8     | Runtime: scheduler, channels, `select`, `iter`.           | `runtime/`, plus MIR support for `spawn`/channels.         |
| 9     | `comptime` (full), `#[derive]`.                             | `paco-comptime` (MIR interpreter), `paco-driver` (derive expansion). |
| 10    | LLVM backend for `--release`, cross-compilation.          | `paco-codegen-llvm`, `paco-link` (target selection).       |
| 11    | `paco fmt`, `paco test`, LSP.                             | `paco-driver` (subcommands), `paco-syntax` (trivia).       |
| 12    | Standard library (`stdlib/`).                                   | (in Paco, not Rust.)                                       |
| 13    | Shapes; native reverse-mode autodiff in every build mode (tensors live in `github.com/pacolang/tensor`). | `paco-types` (const generic unification, `Differentiable`, `#[derivative]`), `paco-mir` (autodiff transform, [RFC 0021, automatic differentiation](https://github.com/pacolang/rfcs/blob/main/text/0021-automatic-differentiation.md)), `runtime/` (tape). |
| 14    | GPU: PTX/SPIR-V codegen. **Largest and riskiest.**        | a third `paco-codegen-*` crate; `paco-mir` (address spaces). |

> The crate skeletons SHOULD be created up-front (Phase 0) even though most are
> empty, so that the dependency edges are fixed and visible. Adding a crate
> later forces an audit of who depends on whom.

---

## 21. Architectural notes on decided frictions

The frictions this section once tracked as open — automatic error conversion,
collection construction, `comptime` scope, struct mutability, string slicing and
data-analysis depth — are all decided. They are recorded in
[RFC 0005, error handling](https://github.com/pacolang/rfcs/blob/main/text/0005-error-handling.md),
[RFC 0011, collections](https://github.com/pacolang/rfcs/blob/main/text/0011-collections.md),
[RFC 0016, compile-time execution](https://github.com/pacolang/rfcs/blob/main/text/0016-comptime.md),
[RFC 0002, mutability](https://github.com/pacolang/rfcs/blob/main/text/0002-mutability.md),
[RFC 0010, strings](https://github.com/pacolang/rfcs/blob/main/text/0010-strings.md) and
[RFC 0015, standard library scope](https://github.com/pacolang/rfcs/blob/main/text/0015-standard-library-scope.md), and
their architectural consequences are folded into the relevant sections above
(§10 for the trait solver, §14 for `comptime`).

Two decisions taken later have architectural weight and no equivalent section
here yet:

- **Blocking foreign calls** ([RFC 0019, blocking calls](https://github.com/pacolang/rfcs/blob/main/text/0019-blocking-calls.md)). The runtime needs a second thread pool,
  distinct from the M:N worker pool, plus a `spawn_blocking` entry point in the
  runtime ABI (§16). The `PACO-L0003` warning is a `paco-types` check,
  not a runtime concern.
- **GPU strategy** (spec §18). MIR must stay lowerable to a device target. It is
  already the shared input to two backends (§13); a third must remain possible.
  No MIR construct should assume a host-only execution model without that being
  a recorded decision.

---

Settled decisions and open questions are indexed in [`context.md`](../../context.md); section 22 is
retired.
