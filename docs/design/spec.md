# Paco — Language Specification (v0.1 — design draft)

> Status: living draft. Everything here is negotiable. This document records
> mutually consistent design decisions, not a final standard.
>
> Normative companions: `docs/grammar/grammar.ebnf` (syntax),
> `docs/grammar/tokens.md` (lexis), `https://github.com/pacolang/rfcs` (rationale),
> `context.md` (index of what is settled and what is open).
> **Open questions live in §20 and that section is never empty.**

## 0. Philosophy

**Paco is a general-purpose, compiled language** with memory safety without a
garbage collector, lightweight concurrency and a single-binary deployment.
Services and APIs, command-line tools, games and interactive applications,
critical flows, compilers and language tooling, and AI systems are all
first-class uses of the same foundation.

AI systems get special weight: Paco aims to cover them end to end (data
loading, preprocessing, kernel authoring, training, inference and serving) in
one language, in one binary, with no Python in the loop and without dropping to
C++ or CUDA C for performance.

It combines:

- Simplicity and low mental cost: a light, readable syntax.
- Concurrency by messaging, single binary, implicit interfaces, integrated tooling.
- Ownership, memory safety, strong enums and pattern matching, errors as values.

The golden rule when two decisions conflict: **the one that serves building AI
systems end to end wins**, provided it breaks neither memory safety nor the
single-binary promise. The rule applies only to a conflict: a feature that
serves another domain without costing AI work is judged on its own merits, and
a missing foundation feature is a gap to close whatever domain exposes it.
Concurrency is a first-class strength, but it is not the tie-breaker. See
RFC 0013 and RFC 0028.

Two consequences of that rule:

- **Paco does not interoperate with Python.** The interop boundary is the C ABI
  (§18), not CPython. Everything above it — autograd, layers, optimisers, data
  loading — is written in Paco. The cost is a library ecosystem that must be
  built; the benefit is that no Python semantics leak into the language.
- **Speed is not the differentiator; compile-time shape checking is.** A tensor
  shape mismatch is rejected before the program runs: const generics with a
  `Dyn` marker for the dimensions known only at run time (RFC 0023).

Three principles guide the design:

1. **Opinionated, but with freedom.** There is a recommended way to do each thing
   (a single formatter, one idiomatic style), but escape hatches exist and are explicit.
2. **Visible cost.** No hidden allocation, copying, or dynamic behavior. If it
   costs, it shows up in the code.
3. **Low mental cost by default.** Complexity (lifetimes, reference counting) only
   appears when you actually need it.

---

## 1. Settled foundational decisions

| Topic | Decision |
|-------|----------|
| Memory | Ownership + move semantics, **aggressive lifetime inference** (rarely annotated). `Rc`/`Arc` as an ergonomic escape hatch. |
| Focus | **General purpose.** Services, CLIs, games, critical flows, compilers and AI systems share one foundation. **AI systems end to end is the tie-breaker** when two designs conflict. |
| Python | **No interoperation.** The interop boundary is the C ABI; the framework layer is rewritten in Paco. |
| Numeric types | `f16` and `bf16` are full arithmetic types; `f8e4m3`/`f8e5m2` are storage-only. No implicit conversion between float types, in either direction. |
| Modules | A directory is a module; every file declares `module <name>`. Imports bind whole modules — no selective or wildcard import. |
| Visibility | Private by default; `pub` exports. `pub` on a type exports the type only — fields and methods need their own `pub`. |
| Constants | `const` with a mandatory type annotation, evaluated at compile time. **No mutable global state** — no `static mut`, no module-level `var`. |
| FFI | `extern "C"` blocks, `unsafe { }` expression blocks, raw pointers `*const T`/`*mut T`, `#[repr(C)]` layout. |
| Metaprogramming | **Traits + comptime** (no dynamic runtime metatables). |
| Syntax | Clean and light, Rust-style `;` statement terminators, error handling via `Result`/`?`. |
| Explicit lifetimes | `'a`, only when inference fails. |
| Concurrency | Unified lightweight tasks: `spawn` + channels, automatic suspension (no `async`/`await`). A synchronous `iter` generator as a secondary tool. |
| Backend | Cranelift (dev, fast) + LLVM (release, optimized binary). |
| Strings | UTF-8 guaranteed. |
| Methods | Defined inside the `struct`/`enum`; `methods T {}` to extend a type from elsewhere. No inheritance. |
| Packages | Decentralized, URL + version-control tag (no central registry); manifest `paco.mod`. |
| Collection construction | `Vec::new()`, `Map::new()`, etc. — associated functions only, no shorthand literal syntax. |
| Error conversion | `?` calls `From::from(e)` automatically; `From<T>` lives in the prelude; implicit satisfaction. |
| Struct mutability | Controlled by the binding (`let mut`); the whole struct is mutable or immutable — no per-field modifiers. |
| Syntax macros | `comptime` is the sole metaprogramming mechanism; no syntax macros (deferred post-Phase 6). |
| String slicing | No `s[n..m]` on strings. Use `s.get(0..n) -> Option<&string>` for safe slicing; `s.as_bytes()[0..n]` for raw bytes. |
| Data analysis | Libraries built on `comptime` + traits, outside `stdlib` once extracted (RFC 0030). No language-core types. `DataFrame<Schema>`, `Matrix<T>` are library types. |
| Slices | `[]T` is an **owned**, fixed-length buffer; `&[]T` / `&mut []T` is the view. `Vec<T>` is the growable one. |
| Indexing | `a[i]`, `a[i, j]`, `a[i, j, k]` — desugars to the `Index` trait. Not valid on strings. |
| Receivers | `&self`, `&mut self`, `self` — the borrow sigil goes before `self`, as in Rust. |
| Attributes | `#[test]`, `#[derive(...)]`, `#[repr(C)]`. `@` means pattern binding only. |

---

## 2. Basic syntax and mental model

```paco
// Line comment
/* Block comment */

// Immutable by default. `mut` makes it mutable.
let x = 10;
let mut y = 20;

// Inferred types, but annotatable.
let name: string = "Ana";

// Functions
fn add(a: i64, b: i64) -> i64 {
    a + b   // last expression is the return, no mandatory `return`
}

// Function without a return value
fn log(msg: string) {
    print(msg)
}

// Arguments may be passed positionally or by name.
let (tx, rx) = channel<i64>(capacity: 8);
```

Decisions:

- **Immutable by default**, explicit `mut`.
- **Statements end in `;`, exactly as in Rust.** Newlines are whitespace. The
  last expression of a block, without `;`, is its value; an expression ending
  in a block (`if`, `match`, `while`, `for`, `loop`, `{ }`) used as a statement
  needs no `;`.
- **Last expression is the return**, but `return` exists for early exit.
- **Named arguments are optional at the call site.** `f(capacity: 8)` and
  `f(8)` are both valid; a named argument must match the parameter's declared
  name. Naming is a readability choice, not part of the signature — there are no
  keyword-only parameters and no defaults.
- **One canonical formatter** (`paco fmt`).

### Evaluation order

Evaluation is strictly left to right. In a binary operator, an operand's
value is fixed when it is evaluated.

1. A binary operator evaluates its left operand, then its right; the left
   value is the one from before the right ran. `&&` and `||` evaluate the
   right operand only when needed.
2. A call evaluates the callee, then the receiver, then the arguments left to
   right. A `&mut self` receiver's place is evaluated first, but its borrow
   starts at the call, so `v.push(v.len())` is accepted.
3. `place = value` evaluates the place's sub-expressions and the value before
   storing. The index of an indexed place runs before the value; a field or
   local target's value runs first. `place op= value` evaluates the place's
   sub-expressions once, then `value`, then reads the place, applies the
   operator and stores.
4. A struct, enum or union literal evaluates its field expressions in the
   order written, not declaration order. Tuples and arrays evaluate elements
   left to right; `[value; N]` evaluates `value` once.
5. `a[i]` evaluates `a`, then `i`, then checks bounds. `a..b` evaluates `a`,
   then `b`.
6. The address of a place is computed at the read, store or call, after
   everything rules 1–5 put before it: in `v[i] = grow(&mut v)`, `grow` runs
   first and `v[i]` is located in the buffer as it is afterwards.
7. If evaluation panics, the values already produced are dropped in reverse
   order of creation. A temporary lives until the end of the statement that
   created it; a condition temporary is dropped before the body runs, and a
   `match` scrutinee temporary lives until the end of the `match`.
8. A borrow that stays live while a later operand runs is the ordinary borrow
   conflict (`PACO-E0604`).

---

## 3. Ownership, borrowing, and lifetimes

```paco
fn main() {
    let s = load_text();   // `s: string` — an owned value
    consume(s)            // `s` is moved; using it afterward is a compile error
}

fn consume(s: string) { /* now the owner */ }
```

> **On string types.** Paco has exactly two: `string`, the primitive — owned,
> immutable, guaranteed UTF-8 — and `StringBuf`, a standard-library type for
> building one incrementally. There is no type called `String`. See §10.

### Copy types: which values move, and which duplicate

"Ownership and move by default" applies to values that own something. It does
not apply to values that are just bits:

```paco
let x = 10;
let y = x;        // `x` is COPIED, not moved
print(x);         // fine — `x` is still valid

let s = load_text();
let t = s;        // `s` is MOVED
print(s)         // ERROR: use after move
```

A type is **`Copy`** when duplicating it is a bit-for-bit copy with nothing to
free. The following are `Copy`:

- every numeric primitive — `i8`–`i64`, `u8`–`u64`, `f16`,
  `bf16`, `f32`, `f64`, `f8e4m3`, `f8e5m2`
- `bool`, `char`
- shared borrows `&T` — a view is just an address
- raw pointers `*const T`, `*mut T`
- tuples and arrays whose elements are all `Copy`
- `Option<T>` and `Result<T, E>` when their contents are `Copy`; both derive it

The following are **not** `Copy`, and move:

- `string`, `StringBuf`, `Vec<T>`, `[]T` — they own a heap buffer
- `&mut T` — duplicating a unique borrow would break the aliasing rule outright
- every other user-defined `struct` and `enum`, **by default**

A user type opts in with `#[derive(Copy)]`, which the compiler accepts only when
every field is itself `Copy`. The default is move because copying is a cost, and
a type that grows a non-`Copy` field later should stop being `Copy` loudly rather
than silently. A type that fails the rule is reported as `PACO-E0354`, naming the
first non-`Copy` field.

Whether a binding copies depends only on its type, never on how its initializer is
written: `let k = if x < 0 { -x } else { x };` and `let p = &v[i];` copy exactly as
their annotated spellings do. Inside a generic item, a parameter bounded by `Copy`
copies; one without the bound moves. `T: Copy` is satisfied only by `Copy` types, so
a struct without the derive, a `string` or a `[]T` is rejected where it is required.

A value moved inside a loop is valid on the next iteration when every path through
the body gives it a new value first (`s = relay(s);`). A move that some path leaves
unreassigned is still an error.

### Slices: `[]T` owns, `&[]T` views

`[]T` is an **owned**, fixed-length heap buffer — a shrink-wrapped `Vec<T>` with
no spare capacity and no growth. It owns its elements and frees them when it
drops. The view is `&[]T` (shared) or `&mut []T` (mutable).

```paco
pub struct Linear {
    w: []f32,                            // the struct OWNS its weights
    b: []f32,
}

fn dot(x: &[]f32, y: &[]f32) -> f32 { /* reads, owns nothing */ }

let view = &buf[0..n];                    // slicing a range yields &[]T
```

Making `[]T` owned is what lets the ordinary borrow operator produce the view.
`&` means "a view of" everywhere else in Paco, and it means the same here — so
the language needs no separate slice-view type.

| Type | Owns | Grows |
|---|---|---|
| `Vec<T>` | yes | yes |
| `[]T` | yes | no |
| `&[]T` / `&mut []T` | no | no |

`&[]T` is represented as a fat pointer — data pointer plus length — so indexing
through a borrow costs one indirection, not two. See RFC 0020.

### Borrowing

Two forms of borrow, **with no lifetime annotation in most cases**:

```paco
fn length(s: &string) -> i64 { s.len() }            // shared borrow
fn append(b: &mut StringBuf, c: char) { b.push(c) } // mutable borrow
```

Aliasing rule: **either many shared `&` borrows, or a single `&mut`.** This is
what guarantees safety without a GC.

Closures are values of a function type, written `fn(A, B) -> R` (`fn(A)` when
the result is `()`). They can be stored in annotated variables and fields,
passed as arguments and returned. A closure moves the owned values it
captures; a closure that captures a borrow keeps that borrow alive while the
closure lives. A closure returned from a function follows the same rule as
any other value holding a borrow (below): it may capture a borrow derived
from a reference parameter, but never a borrow of the function's own locals:

```paco
fn make_greeter(name: string) -> fn(string) -> string {
    |greeting: string| string_concat(&greeting, &name) // owns `name`
}
```

A closure may run more than once, so its body cannot move a captured value
out of it — the second run would move a value it no longer owns. That is
`PACO-E0504`, with a note to `clone()` the value or to pass it as an argument.
Assigning to a captured variable is `PACO-E0381` for the same reason: the
closure holds a copy, so the caller would never see the assignment. Mutate
shared state through a `Cell` (or a `Mutex` across tasks) instead.


### Lifetime inference

The compiler infers lifetimes in the common cases. An explicit lifetime is
needed only when several input references make the result ambiguous; the
diagnostic says so and suggests the annotation.

```paco
// No annotation — the compiler infers the return lives as long as `s`.
fn first_word(s: &string) -> &string { /* ... */ }
```

> When an annotation IS required (rare), the syntax is in §16.

### Borrows held inside values

A struct field, enum variant, tuple, `Option`, collection element or closure
capture may hold a borrow, again with no annotation. Such a value is inferred
to borrow from everything it was built from, and a function whose result may
hold a borrow borrows from its reference arguments (from `self` for a
method). The compiler rejects every way such a value could outlive the owner
it borrows from:

- returning it from the function that owns the borrowed local — as a tail
  expression or through `return`, bare or wrapped in a struct, variant,
  tuple or collection;
- storing it into a longer-lived place — `v.push(&t)`, `h.r = &t`,
  `outer = &t` — when that place is used after `t`'s scope ends, or lives
  outside the loop whose body declares `t`;
- storing it through a reference parameter (`fn fill(v: &mut Vec<&i64>)`),
  which always outlives the function's own locals;
- handing it to another task — as a `spawn` argument, a local a `spawn` or
  `spawn_blocking` closure captures, or the value of `Sender::send` — since
  the task may outlive the frame it borrows from (`PACO-E0505`;
  share through `Arc` instead).

```paco
struct View { r: &i64 }

fn wrap(p: &Point) -> View { View { r: &p.x } }   // fine: borrows the caller's data

fn broken() -> View {
    let t = 5;
    View { r: &t }                                // ERROR: `t` dies here
}
```

### Escape hatch: reference counting

When ownership gets in the way (graphs, shared structures), use `Rc<T>`
(single-thread) or `Arc<T>` (multi-thread). Explicit, so the cost is visible.

```paco
let node = Rc::new(Node { value: 1 });
let another_ref = node.clone();   // bumps the counter, doesn't copy the data
```

Dropping the last `Rc`/`Arc` (or `Cell`, `RefCell`, `Mutex`, `RwLock`) handle
drops the shared value.

### Drop

A value that owns something is dropped exactly once, when its owner stops
owning it:

- a binding at the end of its scope — on normal exit, `return`, `break`,
  `continue` or `?` — in reverse declaration order;
- the old value of a place, when an assignment overwrites it;
- a temporary, at the end of the statement that created it.

A moved-out binding is not dropped, including when the move happened on only
some paths. Moving a field or a payload out of a binding the function owns
(`let x = p.a`, `match opt { Some(v) => .. }`, `let (a, b) = t`) moves that
part and leaves the binding unusable; its other parts are still dropped with
it. Reading a non-`Copy` value through a borrow, out of an element, out of a
closure's capture or out of a type with its own `Drop` yields a copy, which is
dropped on its own, and so does a binding in a `match` arm with a guard or in
an or-pattern. A panic runs the drops of every frame it unwinds (§8).

A type opts into custom cleanup with the prelude trait `Drop`:

```paco
struct Span {
    name: string,

    fn drop(&mut self) {
        print(self.name);   // runs when the span leaves scope
    }
}
```

`drop` runs before the value's fields are dropped; fields drop in declaration
order, enum payloads and slice elements in order.

### Collection construction

All standard-library collection types are constructed through an *associated
function* called `new`, following the same convention as `Rc::new`:

```paco
let mut v = Vec::new();
v.push(1);
v.push(2);

let mut m = Map::new();
m.insert("host", "localhost");

// Idiomatic alternative — build from an iterator:
let squares = (1..=5).map(|n| n * n).collect<Vec<i64>>();
```

`Vec::new()` does not say what the vector holds: an unannotated binding takes
its element type from the first use that determines it (`v.push(1)` above, an
argument, a struct field). When nothing does, the binding needs an annotation
(`let v: Vec<i64> = Vec::new();`); without one it is error `PACO-E0360`.

There is no shorthand literal syntax for constructing collections. This keeps the
grammar uniform: every type, whether from the standard library or user-defined,
follows the same `Type::new(...)` pattern. Heap allocation is always a visible
function call.

`new` is an *associated function* (no receiver) defined inside the type's block,
consistent with the method-placement convention in RFC 0002.

> See RFC 0006 for the full rationale.

### Iterating with `for`

`for PAT in e` walks a range (`0..n`, `0..=n`); an iterator, any value with
`next(&mut self) -> Option<T>`, which the loop takes over; or a collection with
`iter(&self)`, which the loop calls first. `Vec<T>` and `[]T` have `iter`: it
yields each element as `T`, the value `v[i]` reads, so `v` is still usable
after the loop. `Map<K, V>::iter` yields each entry as a `(K, V)` pair and
`Set<T>::iter` each element as `T`, both in **unspecified order**: neither
insertion nor key order is promised, so a program that needs one sorts the
entries itself.

A range is a value like any other. `a..b` is a `Range<T>`, each value from `a`
up to `b` without `b`, and `a..=b` a `RangeInclusive<T>`, `b` included even when
it is `T`'s largest value. Both are in the prelude, with public `start` and `end`
fields and a `next`, so a range can be stored (`let r = 0..n;`), passed
(`total(0..n)`) and walked later (`for i in r`). `..` binds looser than `+` and
`-` and tighter than `<<` (`1 + 2..n` starts at 3), and does not chain. A literal
bound takes the other bound's type or, when both are literals, the type the
context expects.

`PAT` is any irrefutable pattern, as in `let`: a name, a tuple, a struct.

```paco
for name in names { print(name) }
print(names.len());     // `names` was not moved
for (word, count) in counts { total = total + count }
for Point { x, y } in points { dot = dot + x * y }
```

### Struct mutability

Mutability is a property of the **binding**, not of the type or its fields.
A struct is entirely mutable or entirely immutable depending on how it is bound:

```paco
let cfg = Config { host: "localhost", port: 8080 };
cfg.port = 9090;    // ERROR: `cfg` is an immutable binding

let mut cfg2 = Config { host: "localhost", port: 8080 };
cfg2.port = 9090;   // OK
cfg2.host = "prod" // OK — the whole struct is mutable
```

There are no per-field `mut` modifiers. One rule covers everything: bind with
`let mut` to mutate. Method receivers follow the same logic — `&mut self` is the
explicit request for mutable access; the compiler requires the caller to hold a
mutable binding or borrow.

For the pattern of "one field that changes while the rest stays constant," the
idiomatic solution is explicit interior mutability (`Rc<T>`, `Arc<T>`), which
makes the cost visible rather than hiding it in a field declaration. Since `Rc`
and `Arc` enforce immutability of shared contents, developers wrap the target
data inside standard library interior mutability containers:
- `Cell<T>`: For simple, copyable types (no runtime check).
- `RefCell<T>`: For general types under single-threaded `Rc` (monitored via compile-time/runtime borrow checking).
- `Mutex<T>` / `RwLock<T>`: For multi-threaded `Arc` access, ensuring synchronization.

`Mutex::lock` (`RwLock::read`) returns a copy of the value, and `Mutex::set`
(`RwLock::write`) replaces it. Each takes the lock on its own, so a `lock`
followed by a `set` is two critical sections, and concurrent tasks lose each
other's changes. A read-modify-write goes through `update`, which runs a
closure on `&mut T` with the lock held:

```paco
counter.get().update(|v| *v += 1);          // counter: Arc<Mutex<i64>>
list.get().update(|items| items.push(x));   // list: Arc<Mutex<Vec<i64>>>
```

`update` takes a closure rather than returning a guard. The closure's body
is the critical section, so no `&mut T` can outlive the lock, and that needs
no guard type or borrow rule. A guard's drop would not release the lock on a
panic either, because a panic unwinds nothing (§8). So a task that panics
inside `update` leaves the lock held. The lock spins rather than suspending
the task. Every task that then locks the value waits forever, and the
closure should not block on a channel, a timer or I/O.

> See RFC 0008 for the full rationale.

---

## 4. Explicit errors and absence

No exceptions, no `null`. Two core types:

```paco
// Absence
enum Option<T> {
    Some(T),
    None,
}

// Recoverable error
enum Result<T, E> {
    Ok(T),
    Err(E),
}
```

### Propagation

The `?` operator propagates an error/absence:

```paco
fn read_config() -> Result<Config, Error> {
    let text = read_file("config.toml")?;   // if Err, returns early
    let cfg  = parse(text)?;
    Ok(cfg)
}
```

For absence:

```paco
fn first_admin(us: &[]User) -> Option<&User> {
    let u = us.iter().find(|u| u.admin)?;
    Some(u)
}
```

### Combinators

Both types carry their combinators in the prelude, written in Paco
(`stdlib/core/option.paco`, `stdlib/core/result.paco`). Each takes `self`
except `clone`, which takes `&self` and needs the contents to be `Clone`; the
closures are plain `fn(..) -> ..` parameters:

| `Option<T>` | `Result<T, E>` |
|---|---|
| `clone(&self) -> Option<T>` (`T: Clone`) | `clone(&self) -> Result<T, E>` (`T: Clone`, `E: Clone`) |
| `unwrap_or(default: T) -> T` | `unwrap_or(default: T) -> T` |
| `unwrap_or_else(f: fn() -> T) -> T` | `unwrap_or_else(f: fn(E) -> T) -> T` |
| `map(f: fn(T) -> U) -> Option<U>` | `map(f: fn(T) -> U) -> Result<U, E>` |
| `and_then(f: fn(T) -> Option<U>) -> Option<U>` | `and_then(f: fn(T) -> Result<U, E>) -> Result<U, E>` |
| `ok_or(err: E) -> Result<T, E>` | `map_err(f: fn(E) -> F) -> Result<T, F>` |
| `ok_or_else(f: fn() -> E) -> Result<T, E>` | `ok() -> Option<T>` |

```paco
let port = env_var("PORT").and_then(|s| s.parse_int()).unwrap_or(8080);
let cfg = read_file(path).map_err(|e| ConfigError::Io(e))?;
```

Decision: **no implicit panics.** `panic` exists, but only for unrecoverable bugs
(invariant violations), never for normal control flow.

### Automatic error conversion (`From<T>`)

When the `?` operator needs to convert an error from one type to another, Paco
calls `From::from(e)` automatically. A `From<T>` trait lives in the prelude:

```paco
trait From<Src> {
    fn from(e: Src) -> Self;
}
```

Implement it by defining a `from` associated function inside your error enum or
struct. Implicit trait satisfaction applies — no `implements` clause is needed:

```paco
enum AppError {
    Io(IoError),
    Parse(ParseError),

    fn from(e: IoError) -> Self    { AppError::Io(e) }
    fn from(e: ParseError) -> Self { AppError::Parse(e) }
}

fn load() -> Result<Config, AppError> {
    let text = read_file("config.toml")?;   // IoError → AppError::Io automatically
    let cfg  = parse(text)?;                // ParseError → AppError::Parse automatically
    Ok(cfg)
}
```

No `.map_err(...)` needed. If no `From` implementation covers the required
conversion, the compiler reports a type error at the `?` site.

An `io::IoError` carries `kind: io::ErrorKind`, the operating system's
`message` and the `path` when the operation had one; `error_kind` and
`error_message` turn the runtime's code into those. `display()` gives
`<path>: <message>` when there is a path and `<message>` otherwise:

```paco
match io::read_file("config.toml") {
    Ok(text) => use_config(text),
    Err(e) => print(e.display()),   // config.toml: No such file or directory (os error 2)
}
```

> See RFC 0007 for the full rationale.

---

## 5. Pattern matching and strong enums

Enums carry data (sum types), and `match` is exhaustive.

```paco
const PI: f64 = 3.141592653589793;

enum Shape {
    Circle(radius: f64),
    Rectangle(width: f64, height: f64),
    Point,
}

fn area(s: Shape) -> f64 {
    match s {
        Shape::Circle(r)                => PI * r * r,
        Shape::Rectangle(width, height) => width * height,
        Shape::Point                    => 0.0,
    }
}
```

`match` features:

- **Mandatory exhaustiveness** — forgetting a case is a compile error.
- **Guards**: `Shape::Circle(r) if r > 0.0 => ...`
- **`@` bindings**: `n @ 1..=9 => ...`
- **Destructuring** of structs, tuples, and slices.
- `if let` / `while let` as sugar for single cases.

```paco
if let Some(u) = first_admin(&users) {
    print(u.name)
}
```

When matching on something borrowed, the `&` goes **before** the expression
(`match &value { ... }`, `for x in &list`).

A **reference pattern** matches through a borrow: `&pat` matches a `&T` and
`&mut pat` a `&mut T`, and `pat` is then matched against the borrowed value.
It works in `match`, `if let`, `while let`, `let` and closure parameters, and
a name bound inside it holds the value the way `let x = *e;` would.

```paco
fn sum(pair: &(i64, i64)) -> i64 {
    match pair {
        &(a, b) => a + b,
    }
}

let inc = |&x: &i64| x + 1;
```

A `match` on a borrow (`&E` or `&mut E`, a parameter or `&value`) whose arms
look inside it — a variant, struct, tuple, literal or range pattern — matches
the referent, as `match *e` would: the arms use `E`'s patterns, the payload is
bound by value, and the borrow is not moved. A `match` whose arms are only
names, `_` and reference patterns matches the borrow itself.

---

## 6. Traits and implicit interfaces

**A type satisfies an interface without declaring that it implements it** — it
just needs the methods. Methods are defined **inside** the type's block; a
separate `methods T { ... }` block extends a type defined elsewhere.

```paco
trait Sink {
    fn write(&mut self, data: &[]u8) -> Result<i64, Error>;
}

// No "implements Sink" clause. If File has the method, it satisfies Sink.
pub struct File {
    path: string,

    pub fn write(&mut self, data: &[]u8) -> Result<i64, Error> {
        // ...
        Ok(data.len())
    }
}

// Accepts anything that knows how to write. The receiver is `&mut self`, so the
// parameter must be `&mut dyn` — and the error is propagated, so the function
// returns a Result.
pub fn save(w: &mut dyn Sink, data: &[]u8) -> Result<i64, Error> {
    w.write(data)
}
```

An abstract trait method ends in `;`. A method with a default body ends in its
block. That distinction is what tells the parser which one it is reading.

Syntax notes:

- Receivers: `&self` (shared borrow, reads — **the common case**), `&mut self`
  (mutable borrow), `self` (consumes by move — rare; only for methods that turn
  the object into something else, e.g. `into_bytes`).
- **No hidden default.** `self` alone always means move, never a silent borrow —
  consistent with "visible cost" and "explicit ownership". The compiler warns if
  you write `self` (move) on a method that clearly only reads, suggesting `&self`.
- Slices are `[]u8`, `[]i64`.
- Defining methods **inside** the struct is the canonical form; a separate
  `methods T { ... }` block is **only** for extending a type from another module.
  If extending a generic type, generic parameters must be explicitly declared:
  `methods<T> Vec<T> where T: Display { ... }`.

### Passing a concrete type where a `dyn Trait` is expected

```paco
let model = Linear::new(w, b);
serve(&model, rx)                 // serve expects &dyn Model
```

A borrow of a concrete type coerces to a borrow of a trait object — `&T` to
`&dyn Trait`, and `&mut T` to `&mut dyn Trait` — whenever `T` satisfies that
trait. This is the one implicit conversion in the language, and it is not free:
the coercion attaches a vtable pointer, which is the visible cost `dyn` already
advertises. It happens only at a borrow, never on an owned value.

`T` satisfies the trait here when it has each of the trait's methods with the
trait's own signature (`PACO-E0363`), since a call through `dyn` passes exactly
the arguments the trait declares. For the same reason a type whose methods take
a dimension as a hidden argument (§9: a `dim` parameter, or a `const` one bound
to `Dyn`) does not coerce (`PACO-E0364`). `dyn Trait` has no size of its own,
so it is written only behind `&` or `&mut` (`PACO-E0361`). A trait can be used
as `dyn` when a vtable can hold each of its methods: a `&self` or `&mut self`
receiver, no type parameters, and no `Self` outside the receiver. A trait that
has type parameters of its own cannot (`PACO-E0362`).

Interfaces are **implicitly satisfied** but **statically checked**. For dynamic
polymorphism use `dyn Trait` (visible cost: vtable); for static use generics
(monomorphized).

> There is no inheritance, and dispatch is static by default. See RFC 0002.

---

## 7. Metaprogramming: special traits + comptime

Two mechanisms:

### Operator overloading via traits

```paco
struct Vec2 {
    x: f64,
    y: f64,

    fn add(&self, other: &Vec2) -> Vec2 {   // satisfies the `Add` trait
        Vec2 { x: self.x + other.x, y: self.y + other.y }
    }
}

let v = v1 + v2;   // statically resolved to the call above
```

The operator traits are `Add`, `Index`, `Call`, `Display`, `Iter` and the others
in the prelude (§13).

**Primitive types satisfy these traits natively**, built into the
compiler rather than through a `methods` block in the standard library. `1 + 2`,
`a == b` and `n.to_string()` work on primitives because the compiler knows they
do, not because someone wrote `methods i64 { ... }`. A user-defined type
satisfies the same traits the ordinary way, by having the methods (§6), and
becomes indistinguishable at the use site. `string` satisfies `Add`: `a + b` on
two strings is a new string holding `a`'s bytes followed by `b`'s, and both
operands are only read, so neither is moved.

An overloaded binary operator `a op b` is the call `a.method(b)`, and its operands
follow the method's parameters: the left operand is borrowed for a `&self`
receiver, the right operand is moved when the parameter is `Self` by value and the
type is not `Copy`, and borrowed when the parameter is `&Self` (the form above). The
ordering operators `<`, `<=`, `>`, `>=` on a type with `fn cmp(&self, other) -> i64`
evaluate `a.cmp(b)` against `0`, as `Ord` requires; a type without `cmp` cannot be
ordered. On a struct or enum, `a == b` is `a.eq(b)` and `a != b` is `!a.eq(b)`, as
`Eq` requires; a struct or enum without `eq` cannot be compared. Of the primitives,
the integers, the floats except FP8, `char`, `bool` (`false < true`) and `string`
(byte by byte) satisfy `Ord`.

The bitwise operators `&`, `|`, `^`, `<<`, `>>` and prefix `~` work on every integer
type and are not overloadable. `&`, `|` and `^` take two operands of the same type;
a shift amount may be any integer type. `>>` is arithmetic on signed types and
logical on unsigned ones. A shift amount outside `0..bits` panics in debug builds
and is masked to the width in release builds, matching the overflow rule of §9.

A compound assignment `place op= value`, for `op` one of `+ - * / % & | ^ << >>`,
is `place = place op value` with the place evaluated once: the expressions that
locate it (an index, a call) run first, then the place is read, then `value` runs,
and the result is written back, so `v[next()] += 1` calls `next` once. It needs
what `op` needs (`Add` for `+=`, two strings for `+=` on a `string`), a numeric
literal `value` takes the place's type (`x += 1` on an `i32`), and the place must
be assignable, as for `=`.

### `comptime` — compile-time execution

```paco
// Generates code / inspects types with no runtime cost.
comptime fn derive_serialization(T: type) -> Code {
    // walk T's fields and generate the serializer
}

// Typical use: derives
#[derive(Serialize, Eq, Clone)]
struct User {
    name: string,
    age:  i64,
}
```

Typical uses are generated parsers and serializers: the generation runs at
compile time, so it costs nothing at run time.

`comptime` code runs in a sandbox — no I/O, no FFI, no tasks, no clock, and a
bounded number of steps — and computes exactly what the same code computes at
run time: the same integer overflow rules as a debug build (an overflow is a
compile error), the same float results and the same printed text. It runs the
same way under `paco run`, `paco build` and `paco build --release` (RFC 0027).

### Building `Code`: reflection and `quote`

A `comptime` function reads a type through builtins: `type_name(t)`,
`fields_of(t)` (a struct's fields, each a `FieldInfo { name, ty }`),
`is_enum(t)`, and `variants_of(t)` (an enum's variants, each a
`VariantInfo { name, fields }`, a tuple variant's fields named `0`, `1`, ...).
Struct-like variants (`V { x: i64 }`) are not covered yet.

It writes code with `quote { .. }`, a `Code` value with `#(e)` splice points.
What a splice evaluates to depends on where it stands:

| Splice | Takes |
|--------|-------|
| `#(e)` as an expression | a `Code` expression, or a string, number, `bool` or `char` as a literal |
| `methods #(t)`, `-> #(t)`, `#(t) { .. }`, `#(t)::name(..)` | a `type` |
| `fn #(n)`, `base.#(n)`, `T::#(n)(..)`, `#(n): value` in a struct literal | a string, as a name |
| `#(p)` as a `match` arm's pattern | a `Code` expression spelling a pattern: a name, `T::V(..)`, a tuple or a literal |
| `#(list)` among arguments, a struct literal's fields or a `match`'s arms | a `Vec<Code>`, expanded in place |

A template holds an item (`methods T { .. }`), an expression, a match arm
(`quote { p => e }`) or a struct-literal field (`quote { name: e }`); the last
two are what a `Vec<Code>` of arms or fields holds. `Code::ident(name)` is the
expression naming `name`, to bind or read a name the generator makes up, and
`Code::join(pieces, sep)` joins expressions. A spliced `Code` is a value, never
source text that is parsed again: there is no way to turn an arbitrary string
into code (RFC 0009).

```paco
comptime fn derive_dup(t: type) -> Code {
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
}
```

### No syntax macros

There are no syntax macros (no `macro_rules!` or procedural macros that operate
on token streams). `comptime` is the sole metaprogramming mechanism. This keeps
a single, learnable model: all code generation is written in Paco itself, runs
during compilation, and is type-checked like any other code.

This decision is explicitly provisional and will be revisited after Phase 6
(traits and dispatch), once there is practical evidence of what `comptime` cannot
cover in Paco's target use cases.

> See RFC 0009 for the full rationale.

---

## 8. Concurrency: tasks, generators, and channels

There is no `async`/`await` and no visible `yield` for concurrency. Code is
written sequentially; the runtime suspends a task when it blocks (I/O, channel)
and runs another, so a function has no "color".

`print` writes into a buffer, and the runtime writes that buffer out whenever it
is about to wait: before a task or `main` blocks on I/O, a timer, a channel or a
`join`, and before a worker with nothing to run goes idle. It is also written out
when `main` returns, on `exit` and on a panic. A program that keeps the CPU busy
prints in batches; a program that waits never leaves output in the buffer, so a
service's log reaches a file or a pipe as it runs.

### Lightweight tasks

```paco
spawn compute(data)        // fires a lightweight task, scheduled M:N
```

Any function can be a task. No need to mark it `async`. When `compute` makes a
blocking call, the scheduler simply runs another task in the meantime. Tasks are
cheap (stacks that grow on demand), so spawning thousands is normal.

`spawn f(args)` evaluates `args` in the spawning task, as an ordinary call
would, and the new task runs `f` with their values. `spawn hold(a.clone())`
hands the task a clone of `a`; `a` itself stays with the spawner.
`spawn h.m(args)` also evaluates `h` in the spawning task, and `h`'s value moves
into the new task even when `m` takes `&self`: the task can outlive the
spawner's frame, so it owns what `m` borrows. `spawn h.hold(a.clone())` moves
`h` and leaves `a`, and `spawn copy_of(&h).show()` only borrows `h`.

### Panic in tasks: isolate, don't crash

**Decision: a panic inside a task brings down only that task, not the whole
process.** A request with a bug must not take the entire server with it.

The panic is captured at the task boundary and turned into a `Result` that the
spawner can inspect via the task's *handle*:

```paco
let h = spawn risky();            // `spawn` returns a handle

match h.join() {                 // wait for the task and recover the result
    Ok(value)  => use_it(value),
    Err(panic) => log("task died: " + panic.message()),
}
```

Notes:

- If you ignore the handle (`spawn f()` without keeping it), a task panic is
  **logged and the task dies silently** — the process stays alive.
- `main` is the exception: a panic in `main` ends the process (no one can recover)
  with exit status 101.
- A panic prints `panic at <file>:<line>:<column>: <message>` on stderr, naming
  the Paco expression that panicked — an explicit `panic`, an out-of-bounds
  index, division by zero, overflow in a debug build or an `unwrap` of
  `None`/`Err`. Debug builds (including `paco run`) follow it with the chain of
  Paco function calls that led there.
- A panic unwinds its task: each frame it leaves drops what it still owns, in
  the order a normal exit would, so the task's heap memory, sockets, files and
  channel ends are released. Nothing inside the task can stop it; it ends at the
  task's boundary, where `join` returns `Err`, or at `main`'s, which exits with
  status 101 once its drops have run. A panic still signals "this task's work is
  unrecoverable," not ordinary control flow.
- A `drop` that panics while the task is already unwinding ends the process with
  status 101. A `drop` that panics during normal execution starts unwinding like
  any other panic, and the remaining drops still run.
- Two cases leak the value in flight: a value being returned, when a drop at the
  `return` panics; and the result of a Paco function called from C (a callback or
  an exported `extern "C" fn`) that panics, which returns zero to its C caller.
  Paco frames above that C caller unwind once it returns to them.

### Channels (communication between tasks)

```paco
let (tx, rx) = channel<i64>(capacity: 8);

// `?` needs a Result context, so the producer is a function, not a bare block.
fn produce(tx: Sender<i64>) -> Result<i64, Error> {
    for i in 0..10 { tx.send(i)? }
    tx.close();
    Ok(10)
}

let producer = spawn produce(tx);

for value in rx {        // iterates until the channel closes
    print(value)
}

// `select` over multiple channels. `Duration` lives in stdlib::time, so a file
// using a timeout arm imports it: `use stdlib::time`.
select {
    v = rx1.recv() => handle(v),
    v = rx2.recv() => handle(v),
    timeout(time::Duration::seconds(1)) => print("took too long"),
}

// Non-blocking select using the `default` fallback
select {
    v = rx1.recv() => handle(v),
    default        => print("no data available"),
}
```

Safety decision: the ownership system guarantees that data sent over a channel is
**moved** (not accidentally shared), eliminating data races at compile time.
Types shared across threads must be `Arc` + explicit synchronization.

`send` moves: the value's bytes go into the channel, the sender's frame no
longer owns it, and nothing is cloned. The receiver takes ownership when it
`recv`s. A channel ends in one of three ways, and they differ in what happens
to the values still queued:

| Event | Queued values | Later `send` | Later `recv` |
|---|---|---|---|
| The sending side closes: `tx.close()`, or the last `Sender` is dropped | stay, and are received in order | `Err(SendError)`; the value given to `send` is dropped | `Ok(v)` until the queue is empty, then `Err(RecvError)` |
| The receiving side goes away: the last `Receiver` is dropped | dropped at that moment | `Err(SendError)`; the value is dropped | cannot happen |
| Both sides are gone | whatever is left is dropped, once | | |

A value still queued when the channel ends is dropped exactly once, by the
channel, with the element type's own drop glue. A task parked in `send` when
the receiving side goes away wakes with `Err(SendError)`, and its value is
dropped.


> [!NOTE]
> **Compiler select mechanics:** While `rx.recv()` looks like a standard function call, the compiler recognizes it specially inside `select` arms. Instead of executing it immediately (which would block execution before `select` multiplexes), the compiler desugars `select` into calls to the runtime scheduling API (`paco_rt_select` registration), passing the channel references.
> Non-blocking behavior is achieved via the `default` branch, which runs immediately if no registered channel has pending data.

### Lightweight synchronous generators (`iter`) — secondary tool

`iter` produces a sequence on demand without a task and a channel: a
synchronous generator, pulled by the consumer. It is the only place `yield`
appears.

```paco
iter fn fibonacci() -> i64 {
    let mut a = 0;
    let mut b = 1;
    loop {
        yield a;              // pause; hand `a` back to whoever is iterating
        let next = a + b;
        a = b;
        b = next
    }
}

// The consumer controls the pace:
for n in fibonacci().take(10) {
    print(n)
}
```

`iter` is a synchronous sequence the consumer pulls; `spawn` plus a channel is
concurrent work the runtime schedules.

---

## 9. Ergonomics + performance

- **Monomorphized generics** (zero cost).
- **No GC** on the default path — RAII/ownership frees memory deterministically.
- **Inlining and optimizations** via a dual backend: **Cranelift** for dev builds
  (fast compilation) and **LLVM** for
  release builds (heavily optimized binary). `paco build` uses Cranelift;
  `paco build --release` uses LLVM. `paco run` is `paco build` followed by
  running the binary, so it behaves exactly like the program you ship; an
  unchanged program is not rebuilt, because binaries are kept in a build
  cache keyed by the content of every input (`PACO_CACHE`, cleared by
  `paco clean --cache`). See RFC 0027.
- **Zero-cost abstractions**: iterators, `Option`, closures without allocation
  when possible.
- **Explicit data layout** when needed (`#[repr]`), important for games and data.

### Numerics

- **Explicit numeric types**: `i8..i64`, `u8..u64`, `f16`, `bf16`, `f32`,
  `f64`, `f8e4m3`, `f8e5m2`, every width spelled out. No implicit coercion.
- **Float math is built in**: every float type with arithmetic has `sqrt`,
  `exp`, `ln`, `sin`, `cos`, `tanh`, `abs`, `powf(y)`, `min(y)` and `max(y)`
  (`x.sqrt()`), with bit-identical results in every build mode and at compile
  time. `min`/`max` return NaN if either operand is NaN and order `-0.0` below
  `0.0`; `f16`/`bf16` compute in `f64` and round. FP8 has none (`PACO-E0339`).
  Each has a derivative rule, so gradients flow through it.
- **Operators on arrays/slices via traits** (`Add`, `Mul`...), allowing clean math
  notation on vectors and matrices with no runtime cost.
- **Overflow checked in debug, wrapping in release.** `paco build` panics on
  overflow; `paco build --release` wraps (two's complement, what the hardware
  does). Wrapping is the default because counter-based PRNGs — Philox and
  Threefry, what JAX and PyTorch use for reproducible randomness — are built on
  it and collapse under saturating arithmetic. Every integer type also carries
  `wrapping_*`, `saturating_*`, `checked_*` and `overflowing_*` for `add`, `sub`
  and `mul` (`x.wrapping_add(y)`, `x.checked_mul(y) -> Option<T>`,
  `x.overflowing_sub(y) -> (T, bool)`), which behave the same in every build mode,
  so intent can be written down. See RFC 0021.
- **`comptime`** (§7) generates specialized computation kernels at compile time.
  It is the mechanism behind column-typed data frames and fixed-shape matrices;
  the core provides only the mechanisms (traits, `comptime`, `#[repr]`, const
  generics), and the concrete numeric types live in libraries outside `stdlib`
  (`github.com/pacolang/tensor`, `github.com/pacolang/math`). See RFC 0011.
  A type that carries its dimensions in its type (see "Shapes" below) makes
  `a + b` on two different static shapes, or a `matmul` whose inner dimensions
  disagree, a compile-time error.

### Shapes: `const`, `dim` and `Dyn`

A generic parameter can be a value instead of a type (RFC 0023, RFC 0029). A
dimension is one of three kinds:

| Kind | Written | Known | Checked |
|------|---------|-------|---------|
| Static | `const N: i64`, a literal | at compile time | by the type checker; one instantiation per value |
| Symbolic | `dim B`, a local witness, `?B` | at run time; its identity is in the type | by the type checker, on names; erased afterwards |
| Anonymous | `Dyn` | at run time only | only by explicit code |

The mechanism is not tied to any type. Any struct with const or `dim`
parameters is shape-checked the same way — a buffer, an image, an audio frame,
a grid or a library's tensor:

```paco
struct Grid<T: Numeric, const D: i64...> { .. }   // a program's own type

fn matmul<dim M, dim K, dim N>(a: &Grid<f32, M, K>, b: &Grid<f32, K, N>) -> Grid<f32, M, N>;

// The batch is known only at run time, the features are static.
fn forward<dim B>(x: &Grid<f32, B, 768>, w: &Grid<f32, 768, 3072>) -> Grid<f32, B, 3072>;
```

- `const N: i64` is one static dimension; `const D: i64...` is a pack — at most
  one, always last. `D...` passes a whole pack on, and may follow fixed
  dimensions: `methods<T, const R: i64...> Grid<T, Dyn, R...>`. Each distinct
  set of const arguments is a separate instantiation; an item instantiated with
  more than its limit (256, or `#[instantiation_limit(N)]`) is rejected with the
  offending constants listed (`PACO-E0337`).
- `dim B` is a symbolic dimension: it accepts a static, symbolic or `Dyn`
  argument, reads as an `i64` inside the item, and is passed as a hidden `i64`
  argument. It never creates an instantiation and never counts toward the
  limit. A `const` parameter cannot receive a symbolic dimension
  (`PACO-E0347`); declare it `dim` instead.
- Inside the item, a dimension parameter reads as a value: `N` and `B` are
  `i64`, and a pack `D` is a `[]i64`. A position instantiated with a named
  run-time dimension reads its value; an anonymous `Dyn` position reads `-1`.
- Arguments are inferred from the argument types, or written explicitly:
  `widen<2>(t)`. A parameter is inferred only from a position where it appears
  alone, or from `N + c` with a literal `c`; anything else needs an explicit
  argument (`PACO-E0344`).
- **Equality is polynomial.** Dimension expressions are compared in a
  canonical polynomial form over the integers: `B + B` is `2 * B`,
  `(N + 1) * 2` is `2 * N + 2`, `28 * 28` is `784`. `/` and `%` are opaque:
  `N / 2` equals only `N / 2`. Divisibility, bounds and inequalities are never
  proved by the type checker; code checks them explicitly.
- Two dimensions that are provably different are a type error naming both
  (`PACO-E0336`). Two dimensions that must be equal but cannot be proved equal
  — two `Dyn`, or two different names — are a different error
  (`PACO-E0342`), never a hidden run-time check. `Dyn` never unifies with a
  constant, with a name or with another `Dyn`. A value with a named dimension
  may still be passed where a parameter is declared `Dyn`; a static one may
  not, since static and run-time extents are stored differently.

**Local witnesses** name a run-time extent once, at the boundary where data
enters the program:

```paco
use stdlib::dims;

fn step(x: Grid<f32, Dyn, 784>, y: Grid<i64, Dyn>) -> Result<f32, dims::DimError> {
    let batch = x.dim(0);                               // an i64 and a rigid name
    let x: Grid<f32, batch, 784> = x.with_dims()?;      // no comparison needed
    let y: Grid<i64, batch> = y.with_dims()?;           // compared once, here
    let h = x + &x;                                     // no Result, no check
    Ok(loss(&h, &y))
}
```

- The mechanism works on any type that satisfies `stdlib::dims::Shaped` — it has
  `fn extent(&self, axis: i64) -> i64` and its `&mut self` methods never change
  an extent its type names.
- `v.dim(i)` on an immutable binding, with a literal axis, returns the extent
  and binds a rigid name to it. On a static axis it is the constant.
  `let t = dims::witness(len)?;` names a plain length the same way (a negative
  one is an `Err`). Binding a value to an immutable name gives each of its
  `Dyn` extents an anonymous name (`x.dim0`), so `x + &x` needs no check; a
  `let mut` binding does not.
- `v.with_dims()` moves `v` into the annotated type without copying, comparing
  each dynamic extent with its target once and returning `Err(DimError)` on a
  mismatch or a negative extent; its `display()` names the expected dimension,
  the line that bound it and the extent found. `v.as_dims()` does the same for
  a borrow. An extent that the witness was read from needs no comparison. A
  static position stays static and a dynamic one dynamic (`PACO-E0348`).
  `unsafe { v.assume_dims() }` asserts a relation a library maintains (two
  views of one cache); it is checked only in debug builds.
- After the boundary, operations whose dimensions are provably equal return
  their result directly: no `Result`, no panic, no check at run time. When
  equality is not proved, the operation does not compile, and the diagnostic
  offers `with_dims` or the `checked_*` form of the operation, which returns
  `Result`. A use of `Dyn` that needs no equality (the batch of a `matmul` whose
  inner dimension is static) compiles.
- **Existentials.** A type naming a witness outside the witness's scope must
  say so with `?B`: `fn nonzero(v: Grid<f32, Dyn>) -> Grid<f32, ?n>`, or
  `struct Batch { x: Grid<f32, ?b, 784>, y: Grid<i64, ?b> }`, where both fields
  share the same `?b` and constructing a `Batch` requires them to be proved
  equal. The caller opens it with `let` and gets a fresh name (`kept.n`), also
  in each loop iteration. A named dimension is never weakened to `Dyn`
  implicitly, nor carried out of the scope that bound it (`PACO-E0343`);
  `v.erase_dims()` forgets it explicitly.
- A value whose type names a symbolic dimension keeps its extent: operations
  that change extents consume the value and return an existential, and a
  borrowed view prevents the change while it lives.
- Broadcasting is explicit. A library marks its method
  `#[broadcasts(D, T)] fn broadcast_to<const T: i64...>(&self) -> Grid<E, T...>`,
  and the checker requires each source axis, aligned from the right, to equal
  its target or to be the literal `1`; a dynamic extent never becomes `1`
  implicitly (`PACO-E0346`). `v.checked_broadcast_to()` returns `Result` when it
  cannot be proved.
- Extents are never negative, and arithmetic on dimensions is checked for
  overflow in every build, including `--release`.

`paco shapes file.paco` prints the shape of every `let`, with the origin of each
name. Dimension diagnostics show where each name was bound, the expression as
written and its normal form, and at most two fixes, machine-applicable under
`--format=json`; `paco explain <code>` prints what a code means.

Type parameters take trait bounds (`T: Add + Mul`); a bound is checked where
the item is used, and allows the operators it names inside a generic body.
A bound also provides its trait's methods there, for a prelude trait as for
one the program declares: `fn dup<T: Clone>(x: &T) -> T { x.clone() }`. Each
instance calls the concrete type's method; a primitive's `clone` is a copy.
Arithmetic on FP8 elements does not satisfy `Add`, `Sub` or `Mul`, so any
operation bounded by them rejects an `f8e4m3` element type.

### Gradients

A function marked `#[differentiable]` takes and returns floating-point scalars
(`f64`, `f32`, `f16`, `bf16`) or values of types that satisfy
`stdlib::autodiff::Differentiable` (or borrows and tuples of them). The trait,
after Swift's, names the type of a value's gradient:

```paco
pub trait Differentiable {
    type Tangent;
    fn zero_tangent(&self) -> Self::Tangent;
    fn move_by(&mut self, offset: &Self::Tangent);
}

struct Vec2 {
    x: f64,
    y: f64,
    type Tangent = Vec2;

    fn zero_tangent(&self) -> Vec2 { Vec2 { x: 0.0, y: 0.0 } }
    fn move_by(&mut self, offset: &Vec2) { self.x = self.x + offset.x; self.y = self.y + offset.y }
}
```

The float types satisfy it natively with `Tangent = Self`; FP8 does not, and
the compiler recognizes no other type by name — a library's tensor is
differentiable because it has these items. `stdlib::autodiff::grad(f, inputs)`
returns `(f(inputs), gradients)`, each gradient of its input's `Tangent` type
(with the same dimension names; dimensions themselves are never
differentiated). When `Tangent` is the type itself, the gradient of each field
is routed to the same field; otherwise a function that reads the fields needs
its own derivative (`PACO-E0815`).

Gradients are computed by the compiler itself (RFC 0026): after type and borrow
checking, the MIR of the differentiated function and everything it calls is
transformed into an augmented primal and a pullback, which run identically
under `paco run`, `paco build` and `paco build --release`. Control flow and
loops are differentiated by recording the branches taken; mutation through
`&mut` is differentiated by saving values the pullback needs before they are
overwritten. A `&mut` parameter is both an input and an output: its initial
value receives a gradient, and when the function returns `()` its final value
is the function's result (it must have exactly one such parameter,
`PACO-E0813`). `grad` differentiates a function whose result is a
floating-point scalar; a gradient of a gradient is allowed.

A function can supply its own derivative, which is used instead of
differentiating its body — a library's tensor operations do, and a function
backed by `extern` code must:

```paco
fn norm(v: &Vec2) -> f64 {
    (v.x * v.x + v.y * v.y).sqrt()
}

struct NormPullback {
    v: Vec2,
    n: f64,
    type Seed = f64;
    type Gradients = Vec2;

    fn pullback(self, seed: f64) -> Vec2 {
        Vec2 { x: seed * self.v.x / self.n, y: seed * self.v.y / self.n }
    }
}

#[derivative(of = norm)]
fn norm_derivative(v: &Vec2) -> (f64, NormPullback) {
    let n = norm(v);
    (n, NormPullback { v: Vec2 { x: v.x, y: v.y }, n: n })
}
```

The derivative takes the original function's parameters and returns its result
together with a value satisfying `stdlib::autodiff::Pullback`, whose
`pullback(self, seed)` maps the gradient of the result (`Seed`) to the
gradients of the differentiable parameters (`Gradients`, a tuple when there are
several). It may be declared in any module, including a fetched library, which
is how a library registers the derivatives of its own operations (`PACO-E0814`
for a malformed one). A call to an `extern` function cannot be differentiated
unless such a derivative exists (`PACO-E0810`); that, and every other
non-differentiable construct reached from `grad` — a raw-pointer access, a
value sent to another task, a borrow whose target is not known at compile time
(`PACO-E0811`), a call through a function value (`PACO-E0812`) — is a
compile-time error naming the expression and the call chain that reached it.

### Multidimensional indexing

An index expression takes one subscript or several:

```paco
let x = v[i];         // Index<i64>
let y = m[i, j];      // Index<(i64, i64)>
let z = t[i, j, k];   // Index<(i64, i64, i64)>
```

Each form desugars to the `Index` trait, with the subscript tuple as its type
parameter. A type becomes indexable by satisfying it:

```paco
trait Index<Idx> {
    type Output;
    fn index(&self, i: Idx) -> &Self::Output;
}
```

`type Output;` is an **associated type**: declared by the trait, supplied by the
type that satisfies it. Indexing is not valid on strings (§10, RFC 0010).

### Numeric literals

A numeric literal has no type of its own. It takes the type its context
expects: a `let` annotation, a parameter, the other operand of a binary
operator, a field, an assignment's target, a return type or an element of a
typed collection. With no context it is `i64` (integer) or `f64` (float).

```paco
fn scale(x: f32) -> f32 { x * 2.0 }   // 2.0 is an f32
let mut v: Vec<u8> = Vec::new();
v.push(1);                             // 1 is a u8
let n = 5;                             // no context: i64
```

An integer literal that does not fit the type it gets is a compile-time error
(`PACO-E0329`: `300` as a `u8`), and an integer literal never becomes a float,
nor a float literal an integer. This is not an implicit conversion — the
literal never had another type — so a *typed* value still needs `as`, below.

### Reduced-precision floating point

AI workloads do not run on `f32` and `f64` alone, so Paco makes the formats they
do run on primitive types (RFC 0014):

| Type | Layout | Arithmetic |
|------|--------|-----------|
| `f16` | IEEE 754 binary16 (1-5-10) | Yes |
| `bf16` | bfloat16 (1-8-7) — `f32`'s exponent range | Yes |
| `f8e4m3` | OCP FP8 (1-4-3) | **No** |
| `f8e5m2` | OCP FP8 (1-5-2) | **No** |

`f8e4m3` and `f8e5m2` carry **no arithmetic operators at all**. They are storage
and interchange formats: convert with `as` to compute. This reflects the
hardware, where FP8 is consumed by matrix-multiply units as an input format and
accumulated in something wider.
Exposing scalar FP8 arithmetic would promise something no target delivers.

**There is no implicit conversion between any two float types, in either
direction.** Widening is as explicit as narrowing:

```paco
let a: bf16 = 1.5;
let b: f32  = a;           // ERROR: no implicit widening
let c: f32  = a as f32;    // OK
let d: bf16 = c as bf16;   // OK — narrowing, precision loss is visible

// FP8 is storage; widen to compute.
let w: f8e4m3 = load_weight();
let acc: f32  = (w as f32) * (c as f32);
```

Narrowing rounds to nearest, ties to even. Values beyond the target's range
become infinities — defined behaviour, not a panic, because a panic in an inner
loop is unusable.

**Accumulation width belongs to the operation, not the element type.** A
reduction over `[]bf16` does not implicitly accumulate in `bf16`; a standard
library `sum` over `[]bf16` returning `f32` is the expected shape, not a special
case.

### Printing floats

`print`, `display` and `float_to_string` render every float type the same way,
at compile time (`comptime`) and at run time, on every backend:

- **Digits:** the fewest significant digits that read back to the same value
  *in the value's own type*. `0.1` prints `0.1` whether it is an `f64`, `f32`,
  `f16` or `bf16`; `0.1 + 0.2` prints `0.30000000000000004`; `(65504.0 as f16)`
  prints `65500`, because `65500` already rounds back to that `f16`.
- **Layout:** plain decimal when the decimal exponent `e` satisfies
  `-7 < e < 21` (`100000000000000000000`, `0.000001`), otherwise
  `<digits>e<exponent>` with no `+` and no padding (`1e21`, `1e-7`, `5e-324`).
  An integral value has no fractional part: `1.0` prints `1`.
- **Special values:** `inf`, `-inf`, `NaN` (never signed); negative zero prints
  `-0`.

---

## 10. Strings — UTF-8 guaranteed

Strings are **always valid UTF-8**, not raw bytes. This eliminates a whole class
of encoding bugs, at the cost of slicing needing to be char/byte aware.

```paco
let s = "café";           // always valid UTF-8
s.len();                  // 5 (bytes) — explicitly counts bytes
s.chars().count();        // 4 (Unicode characters)

for c in s.chars() { ... }       // iterate by character
for b in s.bytes() { ... }       // iterate by byte
```

Decisions:

- `string` is immutable and UTF-8; `StringBuf` (or `[]u8`) for mutable building.
- **No direct range indexing on strings.** Use `s.get(0..n) -> Option<&string>`
  for UTF-8-safe slicing (returns `None` if the range cuts mid-codepoint), and
  `s.as_bytes()[0..n]` for raw byte access. No implicit panic — boundary failures
  are values, not crashes:

```paco
// Safe slicing — returns Option, never panics
match s.get(0..3) {
    Some(sub) => print(sub),    // "caf"
    None      => handle_error(),
}

// Raw byte access — no UTF-8 concern, explicit intent
let raw: []u8 = s.as_bytes();
let slice = raw[0..3];   // []u8, always valid
```

- `==` on strings compares by **value** (contents), not by pointer.
- `<`, `<=`, `>`, `>=` order strings byte by byte: `"Z" < "a"`, and a prefix
  orders before the longer string.
- `s.as_bytes()` copies the bytes into a new `[]u8` in one operation, and
  `string_from_bytes(&bytes, start, end)` turns a byte range back into
  `Some(string)` only when it is valid UTF-8. `StringBuf` appends in amortized
  constant time (`push_str`, `push(c)`), and `to_string()` copies the result out.
- `stdlib::string` reads text without a hand-written scanner: `split(&sep)` and
  `lines()` return a `Vec<string>`; `trim`, `trim_start` and `trim_end` strip
  ASCII whitespace; `contains`, `starts_with` and `ends_with` test, and
  `find(&needle)` returns the match's byte offset, always a character boundary;
  `to_lower` and `to_upper` change ASCII letters only; `parse_int()` and
  `parse_float()` return `Option<i64>` and `Option<f64>` for a string that is
  exactly one number, with `parse_float` correctly rounded.
- Separate types keep the cost visible: you always know whether you're dealing
  with bytes, code points, or graphemes (the latter via a library).

> See RFC 0010 for the full rationale on string slicing.

---

## 11. Single binary

`paco build` produces **one static executable**, with no external runtime
dependencies, easy to distribute. The concurrency runtime (M:N scheduler) is
embedded in the binary. Building needs only the Paco distribution — no C
compiler, linker or system packages.

A program without `extern` blocks is linked statically against musl and runs
on any Linux system of its architecture. A program with `extern` blocks is
linked dynamically against the target system's glibc and the C libraries it
names, since those (GPU drivers, BLAS) ship as shared objects; `--link
static|dynamic` overrides the choice, and a static build of a program with
`extern` blocks is an error.

On macOS and Windows, `paco build` produces native executables linked
against the platform's own libraries (the macOS SDK through the Xcode command
line tools; the MSVC runtime and Windows SDK), which cannot be shipped with
Paco.

Cross-compilation is first-class: `paco build --target aarch64-unknown-linux`
(or `x86_64-unknown-linux`) works from either Linux architecture with nothing
installed, and from macOS. The link mode completes the target to `-musl` or `-gnu`; an
explicit suffix chooses the mode. A dynamic cross build links against the
target system's libraries, given as a directory with `--sysroot <dir>` (or
`PACO_SYSROOT`).

---

## 12. Tests with decorators

Tests live alongside the code, marked by an attribute.

```paco
use stdlib::test;

#[test]
fn tests_add() {
    test::assert_eq(add(2, 3), 5)
}

#[test]
#[should_panic]
fn tests_divide_by_zero() {
    let _ = divide(1, 0);
}

// Benchmarks
#[bench]
fn bench_parse(b: &mut Bencher) {
    b.iter(|| parse(input))
}
```

`paco test` discovers the `_test.paco` files and runs their `#[test]` functions;
`paco test --bench` runs their `#[bench]` functions instead, one at a time. No
external framework in the basic case. The assertions (`assert`, `assert_eq`, ...)
live in `stdlib::test`.

A `#[test]` function also tagged `#[should_panic]` passes when it panics and fails
when it returns. `#[should_panic]` without `#[test]` is an error (`PACO-E1004`).

`b.iter(f)` calls `f` in batches of 1, 2, 4, ... calls until one batch takes at
least 100 ms (or reaches 2^30 calls), and `paco test --bench` reports that batch's
time per call and call count, as `<ns> ns/iter (<n> iterations)`.

---

## 13. Modules, visibility, and tooling

### A directory is a module

Every `.paco` file in a directory belongs to the same module, shares one
namespace, and can see all of that module's declarations regardless of `pub`.
Subdirectories are separate modules — nesting on disk implies nothing about
visibility.

Every file opens with its module declaration, which must match the directory
name, then its imports, then its items. Nothing may precede the module
declaration and imports may not be interleaved with items. A Paco file therefore
always has the same shape:

```paco
module nn;

use stdlib::math;
use example.com/team/tensor as tensor;

pub const EPS: f32 = 1e-6;

pub struct Linear {
    w: tensor::Tensor<f32>,     // private field
    b: tensor::Tensor<f32>,

    pub fn forward(&self, x: &tensor::Tensor<f32>) -> tensor::Tensor<f32> {
        // ...
    }

    fn init_weights(&mut self) { /* private to module nn */ }
}
```

The `module` line is redundant with the directory name by design. It costs one
line and makes every file self-describing: you can open a single file and know
where you are without inspecting the filesystem.

In a project, the directory holding `paco.mod`, the root module is every `.paco`
file next to `paco.mod`, and those files declare the same module. A `use` path
that starts with the project's module path loads a subdirectory as one module:
with `module = "hello"` in `paco.mod`, `use hello/util;` loads every `.paco` file
in `util/`, and each must declare `module util` (`PACO-E1005`). `_test.paco`
files are not part of the module a build loads. A file built on its own, with no
`paco.mod` beside it, is a module by itself, and its `use geo;` loads the
sibling file `geo.paco`.

### Visibility: private by default, `pub` exports

- No marker means **private to the module**.
- `pub` exports an item from its module.
- `pub` on a `struct` or `enum` exports the **type only**. Fields, methods, and
  associated constants each need their own `pub`. This is what lets a module
  expose a type whose representation stays private.
- Enum **variants** are exported with the enum and take no `pub` — variants you
  cannot see are variants you cannot match on, which would make exhaustiveness
  meaningless.
- There is exactly one level of visibility. No `pub(crate)`, no `internal`, no
  friend mechanism.

Paco deliberately does **not** use Go's capitalisation rule. Go can afford it
because it writes `CamelCase` everywhere; Paco writes `snake_case` functions, so
exporting `read_config` would force `Read_config` and put the visibility rule in
direct conflict with the canonical formatter. See RFC 0015.

### Imports bind whole modules

```paco
use stdlib::io;                          // referred to as io::
use example.com/team/json;            // referred to as json::
use example.com/team/json as parser;  // alias
```

<!-- consistency-ignore: selective-import -->
There is **no selective import** (`use stdlib::io::{Read, Write}`) and no wildcard
import. Call sites stay qualified — `io::read_file(path)`, never a bare
`read_file`. Two modules may export the same name without conflict, and every
call site states where its callee came from, which removes an entire class of
ambiguity when reading a fragment of code out of context.

### The prelude

The prelude is the only exception to qualified imports. It holds what the
language's own rules force you to use — what the compiler desugars to, what the
operators resolve against, and what the RFCs name as the only correct answer to a
problem the language creates.

| Group | Names |
|---|---|
| Desugaring targets | `Option`, `Some`, `None`, `Result`, `Ok`, `Err`, `Range`, `RangeInclusive` |
| Traits the compiler resolves | `From`, `Into`, `Display`, `Clone`, `Copy`, `Drop`, `Eq`, `Ord`, `Hash`, `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Index`, `IndexMut`, `Iter`, `Call`, `Numeric` |
| Collections | `Vec`, `Map`, `Set`, `StringBuf` |
| Ownership escape hatches | `Rc`, `Arc`, `Cell`, `RefCell`, `Mutex`, `RwLock` |
| Concurrency | `channel`, `Sender`, `Receiver`, `spawn_blocking`, `TaskPanic` |
| Free functions | `print`, `panic` |

Not in the prelude, and imported like anything else: `Duration` (`stdlib::time`),
I/O (`stdlib::io`), TCP sockets (`stdlib::net`), maths (`stdlib::math`) and gradients
(`stdlib::autodiff`). `stdlib::net` provides `listen`, `Listener::accept` and
`connect` over the same `Stream`; `connect` accepts an IPv4 or IPv6 literal or a
DNS name. `Tensor` (`stdlib::numerics`), `Matrix` and `DataFrame` (`stdlib::math`) still ship inside
`stdlib` today, but are marked for extraction to official libraries outside `stdlib`
(`github.com/pacolang/tensor`, `github.com/pacolang/math`) — RFC 0030 keeps them
unprivileged, and a prelude entry is a privilege; see `docs/ecosystem.md` for
the admission criteria and the target organization. The one marker trait the
compiler satisfies natively for them, `Numeric`, is in the prelude with the
other traits it resolves.

`Bencher` is not imported either; the `#[bench]` attribute brings it into scope
the way a parameter would.

`Map<K, V>` and `Set<K>` are hash tables: their keys satisfy `Hash + Eq`, which
every integer type, `bool`, `char` and `string` do natively (floats do not), and a
user type does by declaring `fn hash(&self) -> u64`. `insert`, `get`,
`get_or_insert`, `remove` and `contains_key` take expected constant time.
`Map::remove(&mut self, key: &K) -> Option<V>` returns the value it took out
and leaves a tombstone, so keys that collided past the removed slot remain
findable; `Set::remove(&mut self, value: &T) -> bool` reports whether the
element was there. The lookups
`get`, `contains_key`, `remove` and `Set::contains` borrow the key (`m.get(&k)`), so it
stays usable; `insert` and `get_or_insert` take it by value because they store
it, and `k.clone()` keeps a copy when the key is needed again. `Vec<T>` and `[]T`
have `sort()` for `T: Ord` and `sort_by(compare)`, both stable and O(n log n);
`sort()` orders floats by the IEEE total order.

`Vec<T>` also has `pop() -> Option<T>`, `remove(i) -> T`, `insert(i, value)`,
`truncate(len)`, `clear()`, `is_empty()`, `last() -> Option<T>` (a copy, like
`get`), `clone() -> Vec<T>` for `T: Clone`, `eq(&self, other: Vec<T>) -> bool`
for `T: Eq` (which `==` uses), and, for `T: Eq`, `contains(&value)`. `pop` and
`remove` move the element
out to the caller, and `truncate` and `clear` drop what they remove, so each
element is dropped exactly once. `remove` and `insert` shift the later elements
and panic with the index and the length when `i` is out of range (`insert`
accepts `i == len()`, which appends).

A prelude name may be shadowed by a module-level declaration, and the local
definition wins without a warning. The exception is the operator traits:
shadowing `Add` does not change what `+` means, because the operator binds to the
prelude trait rather than to whatever `Add` currently names. See RFC 0022.
`Ok`, `Err`, `Some` and `None` are reserved wherever a bare name is looked up
as a value or a type: an item, enum variant, type parameter or local binding
cannot declare them (`PACO-E0379`). They remain free after a dot or a path.

### Tooling

- `paco fmt` — canonical formatter (non-negotiable). It keeps every comment,
  with its text and its position relative to the node it precedes or trails;
  a comment inside an expression forces that expression to break rather than
  move. `///` is a doc comment and must stand directly above an item, field,
  enum variant, method or trait method (attributes may sit between), or the
  compiler reports `PACO-E0116`. Formatting is idempotent, a file the parser
  rejects is left byte for byte unchanged by `--write`, and the formatter
  refuses to write output whose re-lexed comments differ from the input's.
- `paco test` — built-in test runner; `paco test --bench` runs the benchmarks.
- `paco build` — single binary.
- `paco run [file] [-- args]` — build (cached) and run; same binary as
  `paco build` (RFC 0027). The cache is `PACO_CACHE`, else
  `$XDG_CACHE_HOME/paco`, else `~/.cache/paco`.
- `paco clean [file]` — remove build outputs; `paco clean --cache` empties the
  build cache.
- `paco --version` — the version the compiler, runtime and stdlib share.
- `paco doc` — documentation from comments: planned, not yet implemented (the
  subcommand says so; `context.md` tracks it as an open question).
- **Decentralized dependencies**: a dependency is the URL of its source repository
  pinned to a version-control tag (semantic versioning). There is no central
  registry. The manifest is `paco.mod` with a lock file; external modules are
  imported by their URL-like module path (`use example.com/team/json`). See
  RFC 0005.

---

## 14. Feature index

| Feature | Where | How |
|---------|-------|-----|
| Opinionated but with freedom | §2, §13 | Single formatter + explicit escape hatches |
| Metaprogramming | §7 | Special traits + comptime (not runtime) |
| Generators | §8 | `iter fn ... yield` (lightweight synchronous generator) |
| Low mental cost | §2, §8 | Immutable by default, light syntax, no async/await |
| Explicit ownership | §3 | Ownership + move semantics |
| Easier borrowing | §3 | Aggressive lifetime inference + `Rc`/`Arc` |
| Explicit errors and absence | §4 | `Result`, `Option`, `?`, no `null`/exceptions |
| Pattern matching | §5 | Exhaustive `match`, guards, bindings |
| Strong enums | §5 | Enums with data (sum types) |
| Ergonomics + performance | §9 | Monomorphization, no GC, dual backend, zero cost |
| Lightweight tasks | §8 | `spawn` + M:N scheduler, automatic suspension |
| Channels | §8 | `channel`, `select`, ownership prevents races |
| Implicit interfaces | §6 | Implicitly satisfied traits, statically checked |
| Single binary | §11 | Static `paco build` |
| Test decorators | §12 | `#[test]`, `#[bench]`, `#[should_panic]` |
| Reduced-precision floats | §9 | `f16`, `bf16` arithmetic; `f8e4m3`, `f8e5m2` storage |
| Shape-checked dimensions | §9 | `const N`, `dim B`, `Dyn`; run-time extents checked once, at the boundary |
| Modules and visibility | §13 | Directory modules, `module` declaration, `pub` |
| Constants | §17 | `const`, compile-time evaluated; no mutable globals |
| Hardware access | §18 | `extern "C"`, `unsafe`, raw pointers, `#[repr(C)]` |

---

## 15. Complete example

A minimal inference server: a producer task feeds requests over a channel, the
main task runs them through a model and reports. It exercises modules, `pub`,
`const`, traits with implicit satisfaction, enums with methods, exhaustive
`match`, `Result`/`?`, `spawn` with a handle, and per-task panic isolation.

```paco
module server;

pub const MAX_BATCH: i64 = 32;

// `Error` is not a prelude type. Every example that propagates one declares it,
// because Paco has no built-in error enum — you define the errors your module
// can produce, and `?` converts between them via `From` (§4).
pub enum Error {
    ShapeMismatch,
    Closed,
}

trait Model {
    fn infer(&self, input: &[]f32) -> Result<[]f32, Error>;
}

pub struct Linear {
    w: []f32,          // private — representation is not part of the contract
    b: []f32,

    pub fn new(w: []f32, b: []f32) -> Linear {
        Linear { w, b }        // field shorthand: `w` is `w: w`
    }

    // No "implements Model" clause: having the method is enough.
    pub fn infer(&self, input: &[]f32) -> Result<[]f32, Error> {
        if input.len() != self.w.len() {
            return Err(Error::ShapeMismatch);
        }
        // ...
        Ok(Vec::new().into_slice())
    }
}

pub enum Request {
    Predict(input: []f32),
    Shutdown,

    pub fn describe(&self) -> string {
        match self {
            Request::Predict(input) => "predict/" + input.len().to_string(),
            Request::Shutdown       => "shutdown",
        }
    }
}

fn produce(tx: Sender<Request>, samples: [][]f32) -> Result<i64, Error> {
    let mut sent = 0;
    for s in samples {
        tx.send(Request::Predict(s))?;
        sent += 1
    }
    tx.send(Request::Shutdown)?;
    tx.close();
    Ok(sent)
}

pub fn serve(model: &dyn Model, rx: Receiver<Request>) -> Result<i64, Error> {
    let mut served = 0;
    for req in rx {
        match req {
            Request::Predict(input) => {
                let output = model.infer(&input)?;
                print(output.len().to_string());
                served += 1
            }
            Request::Shutdown => break,
        }
    }
    Ok(served)
}

fn main() {
    let (tx, rx) = channel<Request>(capacity: MAX_BATCH);
    let producer = spawn produce(tx, load_samples());
    let model = Linear::new(load_weights(), load_bias());

    match serve(&model, rx) {
        Ok(n)  => print("served " + n.to_string()),
        Err(e) => print("failed: " + e.to_string()),
    }

    // A panic in the producer kills that task only; we recover it here.
    match producer.join() {
        Ok(sent)   => print("produced " + sent.to_string()),
        Err(panic) => print("producer died: " + panic.message()),
    }
}
```

---

## 16. Explicit lifetimes (when inference fails)

A lifetime is written only when several input references make the result
ambiguous; the compiler reports it and suggests the annotation:

```paco
// No annotation:
fn first(s: &string) -> &string { ... }

// Ambiguous: which input does the return follow? Then you annotate.
fn longest<'a>(x: &'a string, y: &'a string) -> &'a string {
    if x.len() > y.len() { x } else { y }
}
```

- A struct that holds a borrow rarely needs a lifetime parameter (§3).
- `'static` is deduced, not written.
- The diagnostic contains the exact annotation to paste.

---

## 17. Constants and compile-time values

```paco
pub const EPS: f32 = 1e-6;
const TILE: i64 = 64;

pub struct Tensor<T> {
    data: []T,

    pub const RANK: i64 = 2;       // associated constant
}
```

Rules:

- **The type annotation is mandatory.** A constant is API surface; its type is
  part of the module's contract and must not depend on how it was computed.
- **The initialiser must be evaluable at compile time** — a literal, an operation
  over constants, or a `comptime` call (§7).
- **A constant has no address and no runtime initialisation.** It is substituted
  at each use site, so using one costs exactly what writing the literal costs.
- Constants may be declared at module level, or inside a `struct`, `enum`,
  `trait`, or `methods` block.

### No mutable global state

Paco has no `static`, no `static mut`, and no module-level `var`. Mutable state
that outlives a scope is owned by something: passed down as a parameter, or
shared through `Arc<Mutex<T>>` / `Arc<RwLock<T>>` with the cost written at the
point of sharing.

This is what keeps §8's central claim intact — that the ownership system prevents
data races at compile time. A mutable global is reachable from every task at once
and owned by none, so it is exactly the construct the borrow checker cannot
reason about. Go permits package-level `var` and pays for it with a runtime race
detector; Paco does not need one because the construct does not exist.

> Immutable `static` — a value with a stable address, for large tables that
> should not be duplicated at each use site — is a real but narrower need, and is
> deliberately left open (§20). See RFC 0016.

---

## 18. Foreign function interface

Paco does not interoperate with Python. Its boundary with the outside world is
the **C ABI**, and everything above that boundary is written in Paco. This is
what makes accelerators reachable: cuBLAS, cuDNN, NCCL, the CUDA driver API,
ROCm, Metal and every BLAS implementation are C libraries.

### Declaring foreign functions

```paco
module blas;

extern "C" {
    fn cblas_sgemm(
        order: i32, transa: i32, transb: i32,
        m: i32, n: i32, k: i32,
        alpha: f32,
        a: *const f32, lda: i32,
        b: *const f32, ldb: i32,
        beta: f32,
        c: *mut f32, ldc: i32,
    );
}
```

Every function in an `extern` block is implicitly `unsafe fn`: the compiler
cannot verify a foreign signature, so calling one requires an `unsafe` block.

Every supported target is 64-bit, so there is no pointer-sized Paco integer
type. Bind C types by their width:

| C type | Paco type |
|---|---|
| `int`, `int32_t` | `i32` |
| `unsigned int`, `uint32_t` | `u32` |
| `size_t` | `u64` |
| `ssize_t`, `ptrdiff_t` | `i64` |
| `float` | `f32` |
| `double` | `f64` |
| `char *` | `*const u8` |
| `void *` | `*mut u8` |

### `unsafe` is an expression block

```paco
pub fn sgemm(a: &[]f32, b: &[]f32, c: &mut []f32, m: i64, n: i64, k: i64) {
    unsafe {
        cblas_sgemm(
            ROW_MAJOR, NO_TRANS, NO_TRANS,
            m as i32, n as i32, k as i32,
            1.0, a.as_ptr(), k as i32,
            b.as_ptr(), n as i32,
            0.0, c.as_mut_ptr(), n as i32,
        )
    }
}
```

`unsafe { ... }` yields its final value, so `let x = unsafe { *p }` is idiomatic
and the unsafe region stays as small as the operation needing it. The idiom is a
thin safe wrapper over a narrow unsafe core.

Inside an `unsafe` block exactly three additional things become legal:
dereferencing a raw pointer, calling an `unsafe fn`, and calling a foreign
function. `unsafe` does **not** disable the borrow checker, permit use after
move, or relax exhaustiveness.

### Raw pointers

`*const T` and `*mut T` exist for FFI. A raw pointer carries no lifetime and no
aliasing guarantee, is exempt from the borrow checker, and may be null. It is not
an escape hatch for ordinary Paco code — `Rc`/`Arc` remain the answer when
ownership is awkward (§3). Converting a borrow to a raw pointer is safe;
dereferencing one is not.

Computing a pointer or its address is always safe; touching what it points to
needs `unsafe`:

| Operation | Needs `unsafe` |
|---|---|
| `&x as *const T`, `&mut x as *mut T` | no |
| `p as *const U`, `p as *mut U` (pointee change), `p as u64`/`u64 as *const T` | no |
| `p.offset(n)`, `p.add(n)` (element-scaled, wrapping) | no |
| `ptr_null::<T>()`, `ptr_null_mut::<T>()` | no |
| `p.is_null()` | no |
| `*p`, `*p = v` | yes |
| `p.read()`, `p.write(v)` (aggregates included; `write` does not drop the previous contents) | yes |

### Exporting to C

```paco
pub extern "C" fn paco_kernel(data: *mut f32, len: i32) { /* ... */ }
```

Paco can be loaded as a shared library by an existing system, so a team can
replace one kernel without rewriting the program around it. The exported
symbol is the function's own name (`paco_kernel`), not a module-qualified one,
so the C caller links to it by that name. Every other Paco function gets a
module-qualified symbol, so a Paco `fn read` never replaces libc's `read`.

### C function pointers

```paco
extern "C" {
    fn qsort(base: *mut i64, n: u64, size: u64, cmp: extern "C" fn(*const u8, *const u8) -> i32);
}

extern "C" fn cmp(a: *const u8, b: *const u8) -> i32 { /* ... */ }
```

`extern "C" fn(A1, .., An) -> R` (optionally `unsafe extern "C" fn(..)`) is the
type of a thin, non-capturing C function pointer — how a C library's callback
parameter (`qsort`'s comparator, a `pthread` entry point, an SDL or GLFW
callback) is written. An `extern "C" fn` item's name coerces to it; a foreign
function coerces to the `unsafe` form. A closure never coerces — it carries a
captured environment a bare code address has no room for — so a callback
needing state threads it through a `*mut u8` user-data parameter, the usual C
idiom. Calling a value of this type requires `unsafe`, same as calling a
foreign function directly.

### Layout

`#[repr(C)]` gives a struct the target's C ABI layout. Without it Paco makes no
guarantee about field order or padding and is free to reorder for packing.

### Memory across the boundary

Paco frees Paco memory and C frees C memory. Paco values are allocated by
Paco's own allocator; memory a C library returns must be released with that
library's function (`free`, `cudaFree`, …), never by dropping a Paco value
that points at it, and a pointer to Paco-owned memory handed to C must not
be freed by C.

> With FFI, Paco can segfault: the safety claim is "safe outside `unsafe`".
> See RFC 0017.

A foreign call blocks its OS thread, and the M:N scheduler (§8) cannot suspend
opaque native code. Run it on the blocking pool:

```paco
let result = spawn_blocking(|| {
    unsafe { cblas_sgemm(/* ... */) }
}).join()?;
```

`spawn_blocking` returns the same handle `spawn` does, with the same panic
isolation. Calling an `extern` function directly from a task fires
`PACO-L0003` — a warning, not an error, because the compiler
cannot know which foreign functions block. See RFC 0018.

---

## 19. Settled decisions

See `https://github.com/pacolang/rfcs` for the full RFCs. Summary:

- Syntax: clean and light, with error handling via `Result`/`?`.
- Methods: inside the `struct`/`enum`. Receivers: `&self` (common, reads),
  `&mut self` (mutates), `self` (rare, consumes). No hidden default; the compiler
  suggests `&self` when it fits (§6, RFC 0002).
- Lifetimes: `'a`, only when inference fails (§16, RFC 0001).
- Backend: Cranelift for dev (`paco build`), LLVM for release
  (`paco build --release`) (§9, RFC 0003).
- Strings: UTF-8 guaranteed, value equality (§10).
- Concurrency: unified lightweight tasks (`spawn` + channels, no async/await),
  with synchronous `iter` as a secondary tool; per-task panic isolation
  (§8, RFC 0004).
- Computation: explicit numeric types, operators on arrays, overflow checked in
  debug (§9).
- Packages: decentralized, URL + version-control tag, no central registry
  (§13, RFC 0005).
- Collection construction: `Vec::new()`, `Map::new()`, etc. — associated
  functions inside the type block, no literal shorthand (§3, RFC 0006).
- Error conversion: `?` calls `From::from(e)` automatically; `From<T>` trait in
  the prelude; implicit satisfaction (§4, RFC 0007).
- Struct mutability: binding-level only (`let mut`); no per-field modifiers
  (§3, RFC 0008).
- Syntax macros: `comptime` is the sole metaprogramming mechanism; no syntax
  macros at this stage (§7, RFC 0009).
- String slicing: `s.get(0..n) -> Option<&string>` for safe slicing;
  `s.as_bytes()[0..n]` for raw bytes; no `s[n..m]` on strings (§10, RFC 0010).
- Data analysis: libraries built on `comptime` + traits, outside `stdlib` once
  extracted; no language-core types; `DataFrame<Schema>` and `Matrix<T>` are
  library types (§9, RFC 0011, RFC 0030).
- Positioning and golden rule: general purpose; building AI systems end to end
  breaks ties between conflicting designs; no Python interoperation; the
  interop boundary is the C ABI (§0, RFC 0013, RFC 0028).
- Reduced-precision floats: `f16`/`bf16` arithmetic, `f8e4m3`/`f8e5m2` storage
  only; no implicit float conversion in either direction (§9, RFC 0014).
- Modules: a directory is a module; `module <name>` opens every file; imports
  bind whole modules, always qualified (§13, RFC 0015).
- Visibility: private by default, `pub` exports; `pub` on a type exports the type
  only (§13, RFC 0015).
- Constants: `const` with mandatory annotation, compile-time evaluated; no
  mutable global state (§17, RFC 0016).
- FFI: `extern "C"` blocks, `unsafe { }` expression blocks, raw pointers,
  `#[repr(C)]` (§18, RFC 0017).
- Blocking foreign calls: a separate blocking pool, Tokio-style `spawn_blocking`;
  `PACO-L0003` is a warning, not an error (§8, RFC 0018).
- GPU: reached through the C ABI now; native PTX/SPIR-V codegen is a declared
  later direction, not a present capability (§18, RFC 0019).
- Rust alignment: `&self`/`&mut self` receivers, `#[attr]` attributes, `@` for
  pattern binding only (§6, RFC 0020).
- Slices: `[]T` owns; `&[]T`/`&mut []T` is the view (§3, RFC 0020).
- Indexing: `a[i, j]` desugars to `Index<(i64, i64)>`; traits may declare
  associated types (§9, RFC 0020).
- Integer overflow: checked in debug, **wrapping** in release; explicit
  `wrapping_*`/`saturating_*`/`checked_*`/`overflowing_*` forms (§9, RFC 0021).
- Const generics: static dimensions plus a `Dyn` marker; `Dyn` never unifies at
  compile time; weak structural equality on constant expressions (§9, RFC 0023).
- Autodiff: native reverse mode over MIR, identical under `paco run` and both
  backends; custom derivatives through `#[derivative(of = f)]` (§9, RFC 0026,
  superseding RFC 0024).
- Prelude: enumerated in §13 — desugaring targets, operator traits, collections,
  ownership escape hatches, concurrency types, `print`/`panic` (§13, RFC 0022).
- Backend parity: every conformance program runs through both backends in debug
  and release, and all outputs must match each other and the reviewed expected
  output, including release wrapping overflow (RFC 0003, RFC 0021).
- Execution: `paco run` compiles with Cranelift and runs the binary, reusing a
  content-addressed build cache; `comptime` runs on a MIR interpreter whose
  arithmetic and formatting match compiled code; compiled panics report the
  Paco source location (RFC 0027).

---

## 20. Open questions

This section is never empty. Settled decisions live in §19 and in
`https://github.com/pacolang/rfcs`; what follows is undecided.

### 1. Immutable `static`

RFC 0016 rules out mutable global state permanently. Whether a large constant
table needs a stable address, rather than substitution at every use site,
is still open — and FFI raised its priority, since passing `*const T` from a
`const` points at a temporary.

Deferred to Phase 12, when the first real table exists.

### 2. Does any of this actually help a model write Paco?

No measurement exists, and the project's premise is that much of the Paco written
will be generated.

Until a benchmark runs — models that never saw Paco in training, scored by
compiling and running, against Python and Rust baselines on the same problems —
**every ergonomic argument in this document is an assertion.** That includes the
ones used to justify `pub` over capitalisation, qualified call sites over
selective imports, and following Rust on receivers and attributes.

A Phase 11 deliverable.
