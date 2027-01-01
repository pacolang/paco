# Paco — Language Specification (v0.1 — design draft)

> Status: living draft. Everything here is negotiable. This document records
> mutually consistent design decisions, not a final standard.
>
> Normative companions: `docs/grammar/grammar.ebnf` (syntax),
> `docs/grammar/tokens.md` (lexis), `https://github.com/pacolang/rfcs` (rationale),
> `context.md` (index of what is settled and what is open).
> Examples fenced `paco,fragment` do not compile yet; the comment above each
> names the issue it waits on. The other examples are not checked yet (#286).

## 0. Philosophy

**Paco is a general-purpose, compiled language** with memory safety without a
garbage collector, lightweight concurrency and a single-binary deployment.
Services and APIs, command-line tools, games and interactive applications,
critical flows, compilers and language tooling, and AI systems are all
first-class uses of the same foundation.

Paco stands between Go and Rust: the simplicity of the first with the
guarantees of the second. It is written by people and by coding agents, and it
has to be easy to check for both.

It combines:

- Simplicity and low mental cost: a light, readable syntax.
- Concurrency by messaging, single binary, implicit interfaces, integrated tooling.
- Ownership, memory safety, strong enums and pattern matching, errors as values.

Two promises are never traded: memory safety without a garbage collector, and one
self-contained binary. When two designs that keep both conflict, the first of
these that tells them apart decides:

1. **The one a reader can check locally.** What a line does, costs and can fail
   with is visible in that line and in the signatures it names.
2. **The simpler one to use.** If Go's answer is safe in Paco, it wins over a more
   expressive one.
3. **The faster one**, when the difference is measured. Rust is the reference.

No domain wins by being that domain. A feature that only one of them needs is
judged by what it costs the others, and belongs in a library when a library can
do it. A missing foundation feature is a gap to close whatever domain exposes it.

Tools are part of the design: what the compiler knows is available as data, and a
diagnostic says how to fix what it reports. An RFC or issue that settles a
conflict names the rule above that decided it.

Two standing decisions:

- **Paco does not interoperate with Python.** The interop boundary is the C ABI
  (§18), not CPython. Everything above it, such as autograd, layers and data
  loading, is written in Paco. The cost is a library ecosystem that must be
  built; the benefit is that no Python semantics leak into the language and the
  binary stays whole.
- **Tensor shapes are checked at compile time.** A shape mismatch is rejected
  before the program runs: const generics with a `Dyn` marker for the dimensions
  known only at run time
  ([RFC 0020, shape generics](https://github.com/pacolang/rfcs/blob/main/text/0020-shape-generics.md)).

Three principles guide the design:

1. **Opinionated, but with freedom.** There is a recommended way to do each thing
   (a single formatter, one idiomatic style), but escape hatches exist and are explicit.
2. **Visible cost.** No hidden allocation, copying, or dynamic behavior. If it
   costs, it shows up in the code.
3. **Low mental cost by default.** Complexity (lifetimes, reference counting) only
   appears when you actually need it.

---

Settled decisions and open questions are indexed in [`context.md`](../../context.md); section 1 is retired.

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
- **Last expression is the return**, but `return` exists for early exit. Code
  after it in the same block is checked like the rest, and never runs.
- **`return`, `break`, `continue` and `panic(..)` are expressions that give no
  value**, so they go where a value of any type is expected: `None => return,` in a
  `match`, or `let n: i64 = panic("not yet");`.
- **`break value` gives a `loop` its value.** Every `break` of the `loop` gives the
  same type, and one without a value gives `()` (`PACO-E0304`). A `loop` that no
  `break` leaves gives no value. A `while` or a `for` can end without a `break`, so a
  value in one is `PACO-E0308`. The value leaves the loop's body: it can't borrow
  what the body owns (`PACO-E0601`).
- **The functions and constants of a module share one set of names.** Declaring a
  name twice is `PACO-E0317`, and assigning to one is `PACO-E0307`: only variables
  can be assigned to.
- **A type parameter can't have the name of a type of its module** (`PACO-E0317`). In
  another module the same name is free: a program may have a `struct T` and use a
  library whose functions call their parameter `T`.
- **Every comma-separated list may end in a comma.** `paco fmt` prints a list on one
  line without it.
- **Named arguments are optional at the call site.** `f(capacity: 8)` and
  `f(8)` are both valid; a named argument must match the parameter's declared
  name (`PACO-E0384`). Arguments go in the order of the parameters, and a name
  does not move one. Naming is a readability choice, not part of the signature:
  there are no keyword-only parameters and no defaults. Built-in functions other
  than `channel`, enum variants and function values take arguments by position only.
- **A bare field name in a struct literal is shorthand**: `Linear { w, b }` means
  `Linear { w: w, b: b }`, and the two forms mix (`Linear { w, b: 3 }`).
- **A struct literal in the header of `if`, `while`, `for` or `match` goes inside
  brackets**: in `if a == S { n: 1 } {`, the first `{` opens the body. Inside `(`,
  `[` or `{` there is no doubt, so `if a == (S { n: 1 }) {` and
  `if f(S { n: 1 }) {` hold a literal.
- **One canonical formatter** (`paco fmt`).

### Evaluation order

Evaluation is strictly left to right, and an operand's value is fixed when it
is evaluated: `f(x, bump(&mut x))` passes the value `x` had before `bump` ran.

1. A binary operator evaluates its left operand, then its right; the left
   value is the one from before the right ran. `&&` and `||` evaluate the
   right operand only when needed. `+` and the comparisons on strings borrow
   both operands, so the right one cannot change the left (rule 8).
2. A call evaluates the callee, then the receiver, then the arguments left to
   right. A `&mut self` receiver's place is evaluated first, but its borrow
   starts at the call, so `v.push(v.len())` is accepted. The call reads the
   receiver then, so what the arguments leave in it has to be alive.
3. `place = value` evaluates the place's sub-expressions (the index in
   `v[i]`), then `value`, then stores. `place op= value` evaluates the place's
   sub-expressions once, then `value`, then reads the place, applies the
   operator and stores. What a call in the place borrows stays borrowed until
   the store: in `*f(&mut v) = value`, `value` cannot change `v` (`PACO-E0604`).
4. A struct, enum or union literal evaluates its field expressions in the
   order written, not declaration order. Tuples and arrays evaluate elements
   left to right; `[value; N]` evaluates `value` once. What one of them borrows
   is held while the later ones run, as with call arguments, so `(&x, { x = y;
   0 })` is `PACO-E0607`.
5. `a[i]` evaluates `a`, then `i`, then checks bounds. `a..b` evaluates `a`,
   then `b`.
6. The address of a place is computed, and its bounds checked, at the read,
   store or call, after everything rules 1–5 put before it: in
   `v[i] = grow(&mut v)`, `grow` runs first and `v[i]` is located in the
   buffer as it is afterwards. `v[0].push(grow(&mut v))` and
   `v[i] += grow(&mut v)` behave the same way.
7. If evaluation panics, the values already produced are dropped in reverse
   order of creation. A temporary lives until the end of the statement that
   created it, one in the scrutinee of a `match` included; a condition
   temporary is dropped before the body runs, and one in the header of a `for`
   at the end of the loop. The last expression of a
   block and the body of an arm are a statement of that block or arm: their
   temporaries are dropped when it ends, before its locals, which they may borrow.
   `return`, `break`, `continue` and `?` drop in the same order.
8. A borrow that stays live while a later operand runs is the ordinary borrow
   conflict (`PACO-E0604`). The operands of a tuple, an array or a struct literal
   keep their borrows until the value is made, as a call's arguments do until it
   starts, and a left operand keeps its own until the operator runs. The indices
   of `a[i]` run before the local `a` is read, so they may change it, but not
   move it; an element or a call's result that is indexed stays borrowed while
   they run.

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
copies; one without the bound moves. A `Numeric` or `Float` bound counts as `Copy`,
since only primitives satisfy them. `T: Copy` is satisfied only by `Copy` types, so
a struct without the derive, a `string` or a `[]T` is rejected where it is required.

Only a value the code owns can be moved: a local, a field of one, or a temporary.
Reading a non-`Copy` value as an owned one out of `*r`, `r.field`, `v[i]`, a
borrowed `self` or a closure's capture is `PACO-E0504`, and the compiler never
inserts a clone to make it work. Calling a method that takes `self` on a borrow,
`r.into_name()`, reads `*r` the same way:

```paco
fn first(names: &Vec<string>) -> string {
    names[0]              // ERROR PACO-E0504: an element is not ours to move
}

fn first_copy(names: &Vec<string>) -> string {
    names[0].clone()      // the allocation is visible
}

fn first_view(names: &Vec<string>) -> &string {
    &names[0]             // or borrow it
}
```

The same holds where a pattern would take a part that isn't free to go: `&x`
against a borrow, a name inside `whole @ Some(part)`, and a guard that moves a name
its own pattern bound, since the guard may still reject the arm. `print`, the
`assert` macros, `==` and the other comparisons only read their operands.

`let b = a;` moves a `&mut T` binding. Passing one as an argument or using it as
a receiver reborrows it for the call, so it stays usable afterwards: with
`v: &mut Vec<i64>`, `g(v); g(v);` is accepted, also when the parameter of `g` is a
`&Vec<i64>`. A variable or a field of type `&T` takes `&*v`.

To take a value out of a place that cannot be moved from, such as a field
reached through `&mut`, put another one in: `mem::replace(&mut self.name, name)`
(`stdlib::mem`) returns the old value, and `self.next.take()` moves an `Option`
out and leaves `None`.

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

`&buf[a..b]` borrows the elements `a` to `b - 1` of a `[]T`, or of a view of one,
and has type `&[]T`. The index is a `Range<i64>`. The view borrows what `buf`
borrows, so a function that receives `buf` as `&[]T` may return a part of it.
The range fits when `0 <= a`, `a <= b` and `b <= buf.len()`; otherwise the borrow
panics in every profile, as an index out of bounds does. `&buf[n..n]` is an empty
view, also when `n` is the length. `&mut buf[a..b]` is a `&mut []T` over the same
range, under the same rules, and borrows `buf` mutably. `buf[a..b]` without the
`&` is `PACO-E0331`: it would be an owned `[]T`. A gradient does not flow through
a view of a range (`PACO-E0811`).

A `&mut []T` changes elements and never replaces the buffer: it may cover only a
part of an allocation, so there is no owner to give another buffer to.
`*r = other` with `r: &mut []T` is `PACO-E0307`, and so is a call of a generic
function that does it with a type parameter that is a `[]T`, `mem::replace`
included. Assign to the owner instead (`buf = other`, `self.data = other`).
`rows[0] = other` on a `Vec<[]T>` writes through `index_mut`, so it is rejected
too; `rows.set(0, other)` replaces the element.

`&[]T` and `&mut []T` are represented as a fat pointer — data pointer plus length — so indexing
through a borrow costs one indirection, not two. See
[RFC 0009, arrays and slices](https://github.com/pacolang/rfcs/blob/main/text/0009-arrays-and-slices.md).

### Arrays: `[T; N]` is inline

`[T; N]` is `N` elements side by side with no header and no allocation. The length
is part of the type, so `[i64; 2]` and `[i64; 3]` are different types.

```paco
struct Mat4 { m: [[f32; 4]; 4] }              // 64 bytes, inline

const SIZE: i64 = 64;

let rgb = [255, 128, 0];                      // [i64; 3]
let zeros: [f32; SIZE] = [0.0; SIZE];

fn sum(xs: &[]f64) -> f64 { /* any contiguous storage */ }
fn first<const N: i64>(a: &[i64; N]) -> i64 { a[0] }

let total = sum(&[1.0, 2.0, 3.0]);            // `&[T; N]` coerces to `&[]T`
```

1. The length is an integer literal, a `const` of the module, a const generic
   parameter, or arithmetic over them. Anything else, `Dyn`, a negative length and
   an array over 2 GiB are `PACO-E0338`.
2. `[a, b, c]` lists the elements. `[value; N]` evaluates `value` once, also when
   `N` is 0, and copies it, so its type must be `Copy` (`PACO-E0340`). `[]` needs
   an expected type (`PACO-E0360`).
3. The size is `N * size_of<T>()` and the alignment that of `T`.
4. An array is `Copy` when `T` is; otherwise it moves whole and drops its elements
   in order. It satisfies `Clone`, `Eq`, `Ord`, `Hash` and `Display` when `T`
   does, and prints as `[1, 2, 3]`.
5. `a[i]` takes an `i64`. A constant outside `0..N` is `PACO-E0331`; any other one
   panics in every profile, as on a slice. An element that is not `Copy` cannot
   be moved out by index.
6. `&[T; N]` coerces to `&[]T` and `&mut [T; N]` to `&mut []T`, and `&a[i..j]` is a
   `&[]T`. An array never becomes an owned `[]T` by itself.
7. `a.len()` is the constant `N`. `for` takes `a`, `&a` and `&mut a` as it does a
   `Vec`, and `get`, `first`, `last`, `iter`, `iter_mut`, `into_iter`, `sort`,
   `sort_by` and `contains` work as they do there.
8. A gradient does not flow through an array (`PACO-E0811`); arrays of constants
   may be read in a differentiated function.

An array is moved and passed by value, so a large one belongs behind a borrow or a
`Box`. Between functions on either side of the C boundary, see §18.

### Borrowing

Two forms of borrow, **with no lifetime annotation in most cases**:

```paco
fn length(s: &string) -> i64 { s.len() }            // shared borrow
fn append(b: &mut StringBuf, c: char) { b.push(c) } // mutable borrow
```

Aliasing rule: **either many shared `&` borrows, or a single `&mut`.** This is
what guarantees safety without a GC.

The rule is about **places**: a variable, and the fields that lead from it to
the part that is borrowed. Two places conflict when one is the other or contains
it, so different fields of one value can be used together:

```paco
struct Lexer {
    input: Vec<i64>,
    tokens: Vec<i64>,

    fn run(&mut self) {
        for c in &self.input {       // borrows `self.input`
            self.tokens.push(*c);    // borrows `self.tokens`: accepted
        }
    }
}
```

- A borrow of `a.b` conflicts with using `a`, `a.b` or `a.b.c`, and not with
  using `a.x`. Using is borrowing, reading or assigning (`PACO-E0604`,
  `PACO-E0605`, `PACO-E0607`).
- `v[i]`, and anything reached through it, is the place `v`: two elements of one
  collection conflict.
- A method call borrows its receiver. `self.tokens.push(x)` borrows
  `self.tokens`; `self.add(x)` borrows all of `self`, whatever `add` does.
- What a call returns borrows the whole place the call was given.
- A borrow made through a `&mut` variable or parameter borrows that variable,
  also when a call makes it: after `let part = &mut buf[0..2]` and
  `let r = first(part)`, neither `part` nor `buf` can be changed while `r` is
  used. Once `r` is no longer used, `part` can be used again. The same holds when
  the call stores the borrow in another argument, as `all.push(part)` does.
- A closure captures whole variables, and moving a field out of a variable moves
  the variable (`PACO-E0606`).
- A borrow is in use at a point when some path from there uses what holds it,
  before that has another value. The paths are those of `return`, `break`,
  `continue` and `?`, each arm of a `match` or a `select`, and the way back to the
  start of a loop:

  ```paco
  fn pick(text: string) -> Option<string> {
      let view = &text;
      if long(view) {
          return Some(text);   // accepted: no path from here uses `view`
      }
      if long(view) { None } else { Some("x") }
  }
  ```

  What an operand holds is in use until the other operands of its expression have
  run.
- A borrow that one iteration of a loop leaves in a variable from outside the
  loop is still live when the next iteration starts.
- A borrow that a call of a closure leaves in a variable the closure captures is
  still live when the closure is called again (`PACO-E0604`).
- A `drop` method uses the borrows its value holds. When dropping a value runs
  one that can reach a borrow, in the value or in a value inside it, the borrow
  is live until the drop: to the end of the scope, or until the value is moved on
  every path. Locals are dropped last declared first, so such a value can't
  borrow a local declared after it, in the same block or in an inner one
  (`PACO-E0602`). Storing that borrow is the error, even if the value has another
  one before the block ends, because a panic in between drops both:

  ```paco
  fn read() -> i64 {
      let mut n = 1;
      let guard = Guard { p: &mut n };  // `Guard` has a `drop` that writes `*p`
      n                                 // error: `guard` is dropped after this
  }
  ```

  A temporary is dropped at the end of its statement, and keeps its borrows until
  then: in `log(&text).size() + take(text)`, `text` can't be moved if what `log`
  returns has such a `drop` (`PACO-E0606`). The temporaries of an `if` or `while`
  condition are dropped before the body runs. The part of a value that a pattern
  or a move of one field leaves behind, as `_` and a field it doesn't name do,
  keeps them until it is dropped too: at the end of the statement for a temporary,
  at the end of its scope for a variable. A temporary can't store a borrow of one made after it, which is dropped
  first (`PACO-E0602`).

  A value whose drop runs no such method keeps its borrows only while it is used.
- A borrow taken through another borrow is of what that one points to, not of the
  variable or temporary that holds it. After `let inner = self.inner();`, both
  `&inner.items` and `&self.inner().items` borrow `self` and may be returned.
- A borrow read out of a field, an element or a call's result (`holder.r`,
  `list[0]`, `*rr`) stays a borrow of what it points to, and not of the value it
  was read from. A shared one can't be written through, even when the variable it
  is reached from is `mut` (`PACO-E0307`).
- A generator holds every borrow its `iter fn` was given, and dropping it uses
  them: the drop runs the `drop` methods of the locals its body still holds, and
  `Generator<T>` doesn't show them. The borrows are live until the generator is
  dropped or moved, as into the `for` that consumes it (`PACO-E0604`). A cell or
  an object that hides its type can't hold a generator (`PACO-E0602`).

A function used as a value has one of two types, `fn(A) -> R` and
`move fn(A) -> R`: see "Closures" below.

A call can store one argument in another. When it passes a `&mut H` and `H` has
room for a borrow of what another argument is, holds or points to, the borrows in
that argument count as held by the `H` afterwards, so
`register(&mut handlers, || *r + 1)` keeps what `r` points at borrowed for as long
as `handlers` is used (`PACO-E0602`). The types tell what there is room for: a
struct whose only borrow is a `&string` never keeps a `&mut i64`. One that holds a
function value, a `&dyn Trait` or a raw pointer has room for any borrow.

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

A struct field, enum variant, tuple, `Option` or collection element may hold a
borrow, again with no annotation. So does a closure written without `move`
("Closures" below). Such a value is inferred
to borrow from everything it was built from, and a function whose result may
hold a borrow borrows from its reference arguments (from `self` for a
method). The items an iterator's `next` returns are the exception: when each
borrow in them comes from a shared borrow the iterator holds, they borrow what
it borrows and may outlive it (*detached*). Any other item borrows the iterator
and must be dead before the next `next` (*lending*, `PACO-E0604`). A lending
iterator is driven by `for` and by calling `next`, and nothing else: generic code
over `Iter` may keep an item across a `next`, so the type does not satisfy that
bound, by value or as `&mut I` (`PACO-E0340`). The compiler rejects every way such a value could outlive the owner
it borrows from:

- returning it from the function that owns the borrowed local — as a tail
  expression or through `return`, bare or wrapped in a struct, variant,
  tuple or collection;
- storing it into a longer-lived place — `v.push(&t)`, `h.r = &t`,
  `outer = &t` — when that place is used after `t`'s scope ends, or lives
  outside the loop whose body declares `t`;
- storing it through a reference parameter (`fn fill(v: &mut Vec<&i64>)`),
  which always outlives the function's own locals;
- storing a borrow of part of what a reference parameter points to in that same
  value (`self.last = &self.items[0]` with `&mut self`): the caller would go on
  changing `items` without knowing it is borrowed. An element of a field that is
  itself a `&[]T` belongs to someone else, and can be stored;
- handing it to another task — as a `spawn` argument, a local a `spawn { }`
  block captures, or the value of `Sender::send` — since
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

### Closures

Two function types, told apart by one word:

| | `fn(A) -> R` | `move fn(A) -> R` |
|---|---|---|
| Written as | `\|a\| body` | `move \|a\| body`, or the name of a `fn` item |
| Captures | by borrow (a `Copy` local that is only read: by copy) | by value |
| Body may change a capture | yes | no |
| May hold a borrow | yes: it is treated as a value that holds one | never |
| `Copy` | no | no; `clone()` is a reference-count increment |
| Calling it needs | exclusive access | shared access |
| May cross into a task | no | yes |
| Environment | in the creating frame; never allocates | one heap allocation, reference-counted |

```paco
fn apply(xs: &Vec<i64>, f: fn(i64)) {
    for x in xs { f(*x) }
}

fn adder(n: i64) -> move fn(i64) -> i64 {
    move |x| x + n                  // leaves the function, so it owns `n`
}

let mut total = 0;
apply(&v, |x| total += x);          // borrows `total`; nothing is allocated
```

Captures:

1. `|params| body` captures each outer local the body names, in the weakest mode
   the body needs:
   - only read, or only used through `&self` methods: `&T`;
   - assigned, borrowed as `&mut`, or used through a `&mut self` method:
     `&mut T`, and the local must be declared `mut`;
   - a captured `fn` value that the body calls: `&mut`; a captured `move fn`
     value that the body calls: `&`;
   - a `Copy` local that is only read by value: by copy. If the body takes its
     address (`&n`), it is captured by `&T` instead, so the borrow is of the outer
     local and never of the closure's own storage.

   A capture is of a whole local: a closure that uses `self.count` captures
   `self`. Changing something through a captured `&mut T` binding (`out.push(x)`
   with `out: &mut Vec<i64>`) needs no `mut` on the binding, as outside a closure.
2. `move |params| body` captures every named local by value: a `Copy` local is
   copied; any other is moved into the closure and is unusable afterwards
   (`PACO-E0501`).
3. In either kind, the body cannot move out of a captured variable
   (`PACO-E0504`): a closure may run more than once.
4. In a `move` closure the captures are immutable: assigning to one, borrowing it
   as `&mut` or calling a `&mut self` method on it is `PACO-E0307`. State that a
   `move` closure changes goes in a `Mutex` that it captures.
5. A `move` closure must be self-contained. Capturing a value whose type holds a
   borrow (`&T`, `&mut T`, a `fn(..)` value, or a struct, enum, tuple or generic
   argument holding one) is `PACO-E0602`. Capturing a value that is not task-safe
   is `PACO-E0505`.

Types:

6. `|..| ..` has type `fn(A) -> R`. `move |..| ..` has type `move fn(A) -> R`, and
   so has the name of a `fn` item used as a value.
7. `move fn(A) -> R` coerces to `fn(A) -> R` wherever a type is expected. Nothing
   coerces the other way: a `fn` value where a `move fn` is expected is
   `PACO-E0301`. The coercion is of the value only: `&mut move fn()` does not
   coerce to `&mut fn()`, which would let a borrowing closure be written into a
   `move fn` binding.
8. Neither type is `Copy`: passing or assigning a function value moves it.
   `move fn` has `clone(&self)`, which increments the environment's count and
   allocates nothing. `fn` has no `clone`. A `fn` item can be named again as often
   as needed.
9. `fn(A) -> R` is a type that holds a borrow, for every rule of "Borrows held
   inside values". `move fn(A) -> R` holds none. What a value borrows is tracked
   per value: a closure written `|..|` borrows its environment and the locals it
   captured, while a `move` closure or a `fn` item coerced to `fn` borrows
   nothing, so it can be returned from the function that built it and stored
   anywhere. Crossing into a task is the one thing decided by the type alone.
10. A closure written `|..|` borrows its own environment, which is a hidden local
    of the block containing the statement the closure is part of. So
    `let f = if a { |x| x + 1 } else { |x| x - 1 };` is fine: both environments
    live in the block of the `let`. The closure cannot be returned from the
    function that wrote it, stored in a value that outlives that block, or kept
    across iterations of a loop whose body wrote it (`PACO-E0602`; the fix is
    `move`).

Leaving early:

- `return` and `?` leave the closure, not the function that wrote it. Where the place
  the closure is written says what it returns, as a parameter does, they follow the
  rules of a function that returns that type.
- Anywhere else, a closure returns the type of its body and of its `return`s, which
  have to agree (`PACO-E0302`). `|x| { if x < 0 { return None; } Some(x) }` returns an
  `Option`. `?` then doesn't convert an error: another type is `PACO-E0324`.

Calls:

11. Calling a `fn` value needs exclusive access to it: the callee is an owned
    binding, a field path or an index of one (`handlers[i]()`), or reached through
    `&mut`. The binding does not have to be `mut`. For the borrow checker the call
    is a `&mut` use of the value for the duration of the call, so calling it while
    it is borrowed is `PACO-E0604`. Calling it through `&` is `PACO-E0608`.
12. Calling a `move fn` value needs only `&`.
13. When a call of a function value returns a type that holds a borrow, the result
    borrows from the arguments that hold a borrow and from what the function value
    holds (the locals its closure borrowed), not from the function value itself. To
    keep that sound, a `move` closure cannot return a borrow of one of its
    captures, and a closure that captured a variable by `&mut` cannot return a
    borrow of it or of anything reached through it, which the next call could
    change (`PACO-E0602`).
14. A borrow that a function makes for its callback cannot leave the callback
    (`PACO-E0602`):
    - a closure body cannot store a borrow parameter, or anything built from it,
      in a captured variable or through another parameter;
    - where a function's parameter has the type `fn(&A) -> R` or
      `fn(&mut A) -> R`, with `R` a type parameter of that function, a call cannot
      instantiate `R` with a type that holds a borrow, also when the callback
      reaches it through other generic code, which is checked once the types are
      known. `fn(A) -> R` is not affected: there the callee passes on a value it
      was given. So the function may change what it lent while it still holds the
      result: `let r = f(&mut self); self.depth -= 1; r`.

Tasks:

15. A `fn` value never crosses into a task: as a `spawn` argument, through
    `Sender::send`, or captured by something that does, it is `PACO-E0505`. A closure
    written in a `Scope::spawn` call isn't one: the task owns its environment (§8).
16. `spawn_blocking` takes `move fn() -> T`. A `spawn { ... }` block captures by
    value under rules 2 and 5, and, because a block runs exactly once, owns what it
    captured: it may move out of a capture and mutate one. Rules 3 and 4 do not
    apply to it.

Representation:

17. Both types are one 8-byte pointer to an environment
    `[count, thunk, drop_fn, captures...]`. The environment of a closure written
    `|..|` is a stack slot of the creating function with a count of -1; its
    captures are pointers and `Copy` values, so it has nothing to drop. A `move`
    closure's is one heap block whose count is updated atomically. A `fn` item's is
    a static with a count of -1. Dropping or cloning a value whose count is -1 does
    nothing.
18. `value(args)` calls the value's `call` method when the value is not a
    function: `value.call(args)`, whose parameters and receiver are the method's
    own. The value is not a function type and does not coerce to one. The bound
    `F: Call` asks for a `call(&self)` with no other parameters.
19. An `extern "C" fn` value is a bare code address, and a closure is never one
    (`PACO-E0358`).

### Escape hatch: `Box` and reference counting

`Box<T>` owns one `T` on the heap. It is not `Copy`, dropping it drops the value
and frees the memory, and it is `Clone` when `T` is. Use it for a type that
contains itself, and to own a value behind a trait (§6):

```paco
enum Expr {
    Num(i64),
    Add(Box<Expr>, Box<Expr>),
}

fn eval(e: &Expr) -> i64 {
    match e {
        Expr::Num(n) => *n,
        Expr::Add(a, b) => eval(a) + eval(b),
    }
}
```

1. A type may contain itself only behind `Box`, `Rc`, `Arc`, `Vec`, `[]T`, `Map`
   or `Set`, or an `Option` of one of those. Contained inline it would have no
   finite size (`PACO-E0315`).
2. `Box::new(value)` makes a box and `b.into_inner()` takes the value back out.
3. A box is used like the value in it. Field access, method calls and indexing
   see through it, and where a type is expected `&Box<T>` is accepted as `&T` and
   `&mut Box<T>` as `&mut T`. In the same places `&Rc<T>` and `&Arc<T>` are accepted
   as `&T`, and pointers inside pointers are all looked through, so `&Arc<Box<T>>` is
   a `&T` too. An `Rc<dyn Trait>` or `Arc<dyn Trait>` is not. Changing the value, or calling a `&mut self` method
   on it, needs a `mut` binding of the box (`PACO-E0307`).
4. `*b` is the value itself, a place of type `T`. `*b = v` replaces it.
   `let x = *b;` moves it out and uses the box up, like `into_inner`, when `b` is
   an owned local; `(*b).field` moves out one field. Through `&Box<T>` neither is
   allowed (`PACO-E0504`). A `match` on the value is written `match *b`.
5. Seeing through a box never moves: `b.field` read as an owned value, or a `self`
   method called on `b`, is `PACO-E0504` unless the value is `Copy`. Write the `*`.

When ownership gets in the way (graphs, shared structures), use `Rc<T>`
(single-thread) or `Arc<T>` (multi-thread). Explicit, so the cost is visible.

```paco
let node = Rc::new(Node { value: 1 });
let another_ref = node.clone();   // bumps the counter, doesn't copy the data
```

`clone()` is how one value gets two owners, on an `Rc` as on anything else. Nothing
is shared or duplicated without it, so every allocation and every counter bump a
program makes for ownership's sake is written in its source.

Dropping the last `Rc`/`Arc` (or `Cell`, `RefCell`, `Mutex`, `RwLock`) handle
drops the shared value.

An `Rc` or `Arc` lends the value it shares, and a cell lends the value it holds
to a closure. None of them copies it.

| Type | Methods besides `new` |
|---|---|
| `Rc<T>`, `Arc<T>` | `get(&self) -> &T`, `clone(&self)`, `strong_count(&self) -> i64` |
| `Cell<T>`, where `T: Copy` | `get(&self) -> T`, `set(&self, value: T)`, `replace(&self, value: T) -> T` |
| `RefCell<T>`, `Mutex<T>`, `RwLock<T>` | `read<R>(&self, f: fn(&T) -> R) -> R`, `update<R>(&self, f: fn(&mut T) -> R) -> R`, `set(&self, value: T)`, `replace(&self, value: T) -> T` |
| `Mutex<T>`, `RwLock<T>` | also `is_poisoned(&self) -> bool` |

1. `Cell<T>` needs `T: Copy` for the type itself, not only for `get`
   (`PACO-E0340`).
2. A method call and a field access see through an `Rc` or `Arc` as they do
   through `&T`: `names.len()` for `names: Arc<Vec<string>>`, `user.name` for
   `user: Rc<User>`. The handle's own methods win over the value's: on an
   `Arc<Map<K, V>>`, `m.get()` is `Arc::get`, so a lookup is `m.get().get(&k)`.
   A `Box` inside the handle is looked through too. An `Rc<dyn Trait>` has no
   `get`: call the trait's methods on it.
   The value is read-only: assigning to a field, calling a `&mut self` method or
   taking `&mut` through the handle is `PACO-E0307`, and moving a value out of it
   is `PACO-E0504`.
3. Nothing borrowed from the value leaves `read` or `update`: not in the result,
   not in a variable outside the closure, not inside another closure
   (`PACO-E0602`). Return a copy: `m.read(|v| v.name.clone())`.
4. A `RefCell` counts its readers. `read` inside `read` is allowed. `update`,
   `set` or `replace` while the value is being read, and any use while it is
   being updated, panics with `` `RefCell` is already borrowed ``. The count is
   restored when the closure returns and when it panics.
5. `set` and `replace` hold the access only while they swap the value. `set`
   drops the old value after giving the access back, so a `drop` may use the
   same cell; `replace` returns it.
6. The `T` of a `Cell`, `RefCell`, `Mutex` or `RwLock` holds no borrow and no
   `fn(..)` (`PACO-E0602`), because a later `set` could put a shorter-lived one
   there. A `move fn(..)` owns what it captured and is allowed. A generic
   function that puts a `T` in a cell is checked at each call, by the type the
   call gives it.

### What may cross into a task

A value that is only safe inside one task cannot be handed to another
(`PACO-E0505`). The compiler decides this from the type; there is no trait to
implement and no annotation, except for raw pointers (rule 2).

1. A type is not *task-safe* when it is, or contains in a field, a variant, a
   tuple, a slice element, a generic argument, or behind a `&` or `&mut`, any of:
   - `Rc<T>`, `Cell<T>` or `RefCell<T>`;
   - a `fn(..)` value, whatever it was made from. A `move fn(..)` value is
     task-safe, and so is an `extern "C" fn` value, which is a plain address;
   - `&dyn Trait`, `&mut dyn Trait` or `Rc<dyn Trait>`;
   - `Generator<T>` or `LendingGenerator<T>`;
   - a raw pointer, unless rule 2 applies.

   Every other type is task-safe, `Box<T>`, `Arc<T>`, `Mutex<T>`, `RwLock<T>`, the
   collections, `Sender<T>`, `Receiver<T>` and `JoinHandle<T>` of a task-safe
   `T` included. `Box<dyn Trait>` and `Arc<dyn Trait>` always are, because what they
   hide was checked when they were made (§6).
2. A raw pointer says nothing about who else holds the address. A struct that
   wraps one says it with `#[task_safe]`, which makes its raw-pointer fields
   count as task-safe; its other fields are still checked. Like an `unsafe`
   block, it is a promise by the author, about the foreign resource:
   - it may be used and dropped from any thread;
   - every method that takes `&self` may run from several tasks at once;
   - an operation that needs to be alone takes `&mut self`.

   `&mut self` proves exclusive use of one Paco value, not of the resource. The
   promise also covers every other way to reach it: a `clone`, a handle the
   library duplicates, state it shares between handles, an alias the C side
   keeps. If two wrappers can name one resource, their operations are safe
   together or synchronised inside the wrapper. The attribute on a type with no
   raw-pointer field is `PACO-E0380`.
3. A type parameter is judged by what it is instantiated with. A generic
   function that sends a `T` to a task is accepted, and a call that gives it an
   `Rc<i64>` or a borrow is reported at that call.
4. These values pass into a task: the arguments of `spawn f(args)`, what a
   `spawn { }` block or a `move` closure captures, and the element
   type of a channel, checked where `channel<T>` is written. A closure written in
   `Scope::spawn` may also pass borrows of task-safe values declared outside the
   `scope` (§8).
5. These pass out of one: the result of `spawn` and `spawn_blocking`, which
   `join` returns, and the element type of a channel.
6. Borrows have their own rule ("Borrows held inside values"): being task-safe
   says nothing about how long a value lives.

```paco
#[task_safe]            // the library locks its handle
struct Database {
    raw: *mut u8,
}
```

Task-safe is not thread affinity. A task moves between worker threads, so even
a value that never leaves its task may be touched from two OS threads at
different times. A foreign handle that must stay on one thread (a window, an
OpenGL context) is not marked `#[task_safe]`; it lives inside one long
`spawn_blocking` task that creates it, uses it, drops it, and takes requests
over a channel.

### Drop

A value that owns something is dropped exactly once, when its owner stops
owning it:

- a binding at the end of its scope — on normal exit, `return`, `break`,
  `continue` or `?` — in reverse declaration order;
- the old value of a place, when an assignment overwrites it;
- a temporary, at the end of the statement that created it. What the header of a
  `for` creates lives until the loop ends, so `for line in read()?.lines()` works.

A borrow of a temporary can't be kept past that statement: `let r = &(a + b)` and
`fn f() -> &string { &make() }` are `PACO-E0601`. Neither can the value of a block
or of an arm borrow one of its locals or temporaries, even if the next call is all
that reads it: `show({ make().name() })` is `PACO-E0601` too. A string literal, and a
constant that is one, is not a temporary: it lives as long as the program, so
`&"text"` may be bound, stored and returned.

A moved-out binding is not dropped, including when the move happened on only
some paths. Moving a field or a payload out of a binding the function owns
(`let x = p.a`, `match opt { Some(v) => .. }`, `let (a, b) = t`) moves that
part and leaves the binding unusable; its other parts are still dropped with
it. The parts of a type with its own `Drop` can't be moved out one by one
(`PACO-E0503`). An arm whose guard is false gives back what its pattern bound,
so the next arm still finds the whole value. A panic runs the drops of every frame it unwinds (§8).

`drop(value)`, from the prelude, moves a value in and drops it there, before the end of its
scope. `&mut` of a temporary, as in `fill(&mut Vec::new())`, borrows it until the end of the
statement, like `&`; `&mut` of a constant is `PACO-E0307`.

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
order, enum payloads and slice elements in order. It runs wherever the owner is,
in the module that declares the type or in another, and a generic type has one
`drop` per instance.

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
argument, a struct field, an assignment). When nothing does, the binding needs an
annotation (`let v: Vec<i64> = Vec::new();`); without one it is error
`PACO-E0360`. The same holds for a variant that leaves a type out: `None`,
`Ok(1)`, `Err("bad")`.

There is no shorthand literal syntax for constructing collections: `[1, 2, 3]` is an
array (§3), and becomes a `Vec` with `[1, 2, 3].into_iter().collect<Vec<i64>>()`. This keeps the
grammar uniform: every type, whether from the standard library or user-defined,
follows the same `Type::new(...)` pattern. Heap allocation is always a visible
function call.

`new` is an *associated function* (no receiver) defined inside the type's block,
consistent with the method-placement convention in
[RFC 0003, methods](https://github.com/pacolang/rfcs/blob/main/text/0003-methods.md).

In the body of a method, `Self` names the type the method belongs to: as a type
(`let next: Self`), in a literal (`Self { .. }`), in a path (`Self::new(..)`,
`Self::NAME`) and in a pattern (`Self::Variant`).

> See [RFC 0011, collections](https://github.com/pacolang/rfcs/blob/main/text/0011-collections.md), for the full rationale.

### Iterating with `for`

`for PAT in e` walks a range (`0..n`, `0..=n`); an iterator, any value with
`next(&mut self) -> Option<T>`, which the loop takes over; or a collection, in
one of three forms chosen by the type of `e`:

| Form | Calls | Binds | `c` afterwards |
|---|---|---|---|
| `for x in &c` | `c.iter()` | `x: &T` | usable |
| `for x in &mut c` | `c.iter_mut()` | `x: &mut T` | usable, changed |
| `for x in c` | `c.into_iter()` | `x: T` | consumed |

`Vec<T>`, `[]T` and `Map<K, V>` have all three, and none allocates or copies an
element. A map binds a pair: `(&K, &V)`, `(&K, &mut V)` or `(K, V)`. `Set<T>` has
`iter` and `into_iter` only, since an element or a key changed in place would
stay filed under its old hash. A map and a set are walked in **unspecified
order**: neither insertion nor key order is promised, so a program that needs
one sorts the entries itself. `for x in &mut it` over an iterator drives it
through the borrow and leaves it usable afterwards. The collection stays
borrowed for the whole loop, so changing it inside the body is `PACO-E0604`.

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
for name in &names { print(name) }
print(names.len());     // `names` was only borrowed
for (word, count) in &mut counts { *count = *count + 1 }
for Point { x, y } in points { dot = dot + x * y }    // consumes `points`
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
- `RefCell<T>`: For general types under single-threaded `Rc` (the borrow rule is checked at runtime).
- `Mutex<T>` / `RwLock<T>`: For multi-threaded `Arc` access, ensuring synchronization.

`read` runs a closure on `&T`, and `set` replaces the value. Each takes the
lock on its own, so a `read` followed by a `set` is two critical sections, and
concurrent tasks lose each other's changes. A read-modify-write goes through
`update`, which runs a closure on `&mut T` with the lock held:

```paco
counter.update(|v| *v += 1);          // counter: Arc<Mutex<i64>>
list.update(|items| items.push(x));   // list: Arc<Mutex<Vec<i64>>>
```

`read` and `update` take a closure rather than returning a guard. The closure's
body is the critical section, so no `&T` or `&mut T` can outlive the lock.

1. On a `Mutex`, `read`, `update`, `set` and `replace` exclude each other.
2. On an `RwLock`, any number of `read` calls run together, and `update`, `set`
   and `replace` exclude everything. A waiting writer goes before the readers that
   arrive after it.
3. A task that has to wait for the lock is suspended, and its worker runs other
   tasks. `main`, which is not a task, blocks its thread.
4. A panic inside the closure releases the lock while it unwinds. If the closure
   was `update`'s, the value may be half-changed, so the cell is poisoned.
5. `read`, `update` and `replace` on a poisoned cell panic with
   `` `Mutex` is poisoned: a task panicked while updating it `` (or `` `RwLock` ``).
   `set` stores a whole new value and clears the poison, and `is_poisoned` tells
   whether that is needed.
6. Using a `Mutex` inside its own closure waits forever. So does `update` inside
   `read` on one `RwLock`, and `read` inside `read` when a writer is waiting.
   The compiler doesn't detect it.
7. The closure may block on a channel, a timer or I/O. The lock stays held, and
   the tasks that want it stay suspended.
8. `Rc`, `Cell` and `RefCell` take no lock, and the count of an `Rc` is not
   atomic: none of them can reach another task. A panic poisons no `RefCell`.

> See [RFC 0002, mutability](https://github.com/pacolang/rfcs/blob/main/text/0002-mutability.md), for the full rationale.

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

`?` on a `Result` needs a function that returns a `Result`, and `?` on an
`Option` one that returns an `Option` (`PACO-E0323`). It never turns one into the
other: `o.ok_or(err)?` and `r.ok()?` do, in plain sight. An early return drops
what the function owns, as `return` does.

### Combinators

Both types carry their combinators in the prelude, written in Paco
(`stdlib/core/option.paco`, `stdlib/core/result.paco`). Each takes `self`
except `clone` and `eq`, which take `&self` and need the contents to be `Clone`
and `Eq`, and `as_ref` and `as_mut`, which lend what is inside; the closures are
plain `fn(..) -> ..` parameters:

| `Option<T>` | `Result<T, E>` |
|---|---|
| `clone(&self) -> Option<T>` (`T: Clone`) | `clone(&self) -> Result<T, E>` (`T: Clone`, `E: Clone`) |
| `eq(&self, other: &Option<T>) -> bool` (`T: Eq`), used by `==` | `eq(&self, other: &Result<T, E>) -> bool` (`T: Eq`, `E: Eq`), used by `==` |
| `unwrap_or(default: T) -> T` | `unwrap_or(default: T) -> T` |
| `unwrap_or_else(f: fn() -> T) -> T` | `unwrap_or_else(f: fn(E) -> T) -> T` |
| `map(f: fn(T) -> U) -> Option<U>` | `map(f: fn(T) -> U) -> Result<U, E>` |
| `and_then(f: fn(T) -> Option<U>) -> Option<U>` | `and_then(f: fn(T) -> Result<U, E>) -> Result<U, E>` |
| `ok_or(err: E) -> Result<T, E>` | `map_err(f: fn(E) -> F) -> Result<T, F>` |
| `ok_or_else(f: fn() -> E) -> Result<T, E>` | `ok() -> Option<T>` |
| `or(other: Option<T>) -> Option<T>` | `err() -> Option<E>` |
| `or_else(f: fn() -> Option<T>) -> Option<T>` | `or_else(f: fn(E) -> Result<T, F>) -> Result<T, F>` |
| `filter(f: fn(&T) -> bool) -> Option<T>` | |
| `is_some_and(f: fn(T) -> bool) -> bool` | |
| `as_ref(&self) -> Option<&T>`, `as_mut(&mut self) -> Option<&mut T>` | `as_ref(&self) -> Result<&T, &E>`, `as_mut(&mut self) -> Result<&mut T, &mut E>` |
| `cloned() -> Option<T>` on an `Option<&T>` (`T: Clone`) | |

```paco
let port = env_var("PORT").and_then(|s| s.parse_int()).unwrap_or(8080);
let cfg = read_file(path).map_err(|e| ConfigError::Io(e))?;
```

Decision: **no implicit panics.** `panic` exists, but only for unrecoverable bugs
(invariant violations), never for normal control flow. It takes at most one
argument, which must satisfy `Display` and is only read, as by `print`.

### Unfinished code

`todo()` stands for code that is not written yet. It takes the same argument as
`panic`, and gives no value, so it is valid where any type is expected:

```paco
fn area(w: i64, h: i64) -> i64 {
    todo("multiply them")
}
```

1. `paco check`, `build`, `run` and `test` report each one as the warning
   `PACO-L0004`. Its notes have the type that the place needs, when something in the
   program decides it, and the names in scope with their types, up to 16.
2. Reaching one panics with `not implemented`, or `not implemented: ` and the message.
3. `paco build --release` refuses a program with one, in a dependency too:
   `PACO-E1011`. It is not a lint, so `#[allow]` can't hide it.
4. `paco query todos` lists them.

`todo` is a function of the prelude, not a keyword: a program may declare its own.

### Automatic error conversion (`From<T>`)

When the `?` operator needs to convert an error from one type to another, Paco
calls `From::from(e)` automatically. A `From<T>` trait lives in the prelude:

```paco
trait From<Src> {
    fn from(e: Src) -> Self;
}
```

`From` has a type parameter, so a type satisfies it with one qualified block for
each source type (§6):

```paco
enum AppError {
    Io(IoError),
    Parse(ParseError),
}

methods AppError: From<IoError> {
    fn from(e: IoError) -> AppError { AppError::Io(e) }
}

methods AppError: From<ParseError> {
    fn from(e: ParseError) -> AppError { AppError::Parse(e) }
}

fn load() -> Result<Config, AppError> {
    let text = read_file("config.toml")?;   // IoError → AppError::Io automatically
    let cfg  = parse(text)?;                // ParseError → AppError::Parse automatically
    Ok(cfg)
}
```

No `.map_err(...)` needed. When the operand's error type is the function's own,
the error is returned as it is and `From` is not consulted. Otherwise the
function's error type must satisfy `From` of the operand's; nothing else is
tried, and a missing block is `PACO-E0324` at the `?`.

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

> See [RFC 0005, error handling](https://github.com/pacolang/rfcs/blob/main/text/0005-error-handling.md), for the full rationale.

---

## 5. Pattern matching and strong enums

Enums carry data (sum types), and `match` is exhaustive.

```paco
const PI: f64 = 3.141592653589793;

enum Shape {
    Circle(f64),
    Rectangle { width: f64, height: f64 },
    Point,
}

fn area(s: Shape) -> f64 {
    match s {
        Shape::Circle(r)                    => PI * r * r,
        Shape::Rectangle { width, height } => width * height,
        Shape::Point                        => 0.0,
    }
}
```

A variant has positional fields (`V(A, B)`), named fields (`V { a: A, b: B }`) or
none:

- The names are unique within the variant. They take no `pub`: a variant's fields
  are as visible as its enum.
- `Shape::Rectangle { height: 2.0, width }` builds one, with the rules of a struct
  literal: every field exactly once, in any order, a bare name being shorthand
  for the variable of that name. The values are evaluated in the order written.
- `Shape::Rectangle { width, height }` as a pattern binds the fields by name,
  `{ width: w, height: _ }` renames one and ignores the other, and
  `{ width, .. }` leaves the rest out. Without `..` a pattern names every field.
- Only a pattern reads the fields: `shape.width` is an error, since the value may
  be another variant.
- The payload is laid out like that of a positional variant with the same types
  in declaration order.

`#[derive(Display)]` shows a value by its variant: `Rectangle { width: 1, height: 2 }`,
`Circle(1)` or `Point`. `print(e)` of a struct or an enum prints what its
`display` returns, and is an error when the type has none. `Option` and `Result`
show their variant, `Some(1)`; `Vec` and a slice show `[1, 2]`, `Map` `{a: 1}`, `Set` `{1, 2}`, a
tuple `(1, a)` and a `Box` what it holds, each when its parts satisfy `Display`. There
is no separate `Debug`: `display` already names the type and its fields.

A variant without a payload may have an integer value when the enum has a
`#[repr]` (§18). The value is a constant integer expression; a variant without
one takes the previous value plus one, and the first takes 0:

```paco
#[repr(C)]
enum Color { Red = 4, Green, Blue = 9 }    // Green is 5
```

`match` features:

- **Mandatory exhaustiveness** — forgetting a case is a compile error. Integer
  and `char` patterns that together hold every value of the type are exhaustive:
  `0..=127` and `128..=255` need no `_` on a `u8`.
- **Guards**: `Shape::Circle(r) if r > 0.0 => ...`
- **`@` bindings**: `n @ 1..=9 => ...`
- **Integer patterns**, `7`, `-1` or `-10..=-1`, on any integer type. The literal
  takes the matched value's type (§9).
- **`char` ranges**, `'a'..='z'`, in code point order. A range that holds no
  value, of either kind, is an error (`PACO-E0402`).
- **Destructuring** of structs, tuples, and slices.
- `if let` / `while let` as sugar for single cases.

```paco
if let Some(u) = first_admin(&users) {
    print(u.name)
}
```

The pattern of a `let`, a `for` or a closure's parameter has nowhere to go when it
doesn't match, so it must be **irrefutable**: a name, `_`, or a tuple, a struct or
the only variant of an enum whose parts are irrefutable too. `let Some(x) = e;` is
an error that names a value it misses, `Option::None`; write `if let` or `match`.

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
the referent: the arms use `E`'s patterns, each name is bound to a borrow of its
part, `&P` through `&E` and `&mut P` through `&mut E`, and the borrow is not
moved. Nested patterns see through every borrow on the way. The names keep the
matched value borrowed while they are used. A `match` whose arms are only names,
`_` and reference patterns matches the borrow itself. A tuple of borrows is
matched the same way, element by element, and `self` in one is the borrow its
method declares: both sides of `match (self, other)` bind borrows.

A `match` on a place its value can't be moved out of (`self.field` in a method
taking `&self` or `&mut self`, `v[i]`, a captured local) borrows the place in the
same way unless its type is `Copy`: `&mut` when the place can be changed, `&`
otherwise. A `match` on an owned local or a temporary moves the parts it binds.

```paco
enum Shape {
    Circle(f64),
    Named(string, i64),
}

fn grow(shape: &mut Shape) {
    match shape {
        Shape::Circle(radius) => *radius = *radius * 2.0, // `radius: &mut f64`
        Shape::Named(_, size) => *size += 1,
    }
}
```

---

## 6. Traits and implicit interfaces

**A type satisfies an interface without declaring that it implements it**: it
needs the trait's methods, with the trait's signatures. Methods are defined
**inside** the type's block; a separate `methods T { ... }` block extends a type
defined elsewhere, and a `methods T: Trait { ... }` block satisfies a trait
explicitly where the implicit rule can't.

```paco
trait Sink {
    fn write(&mut self, data: &[]u8) -> Result<i64, Error>;
}

// No "implements Sink" clause. File has the method with Sink's signature, so it
// satisfies Sink.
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
  A module can call those methods when it imports the block's module, directly or
  through another import.
  If extending a generic type, generic parameters must be explicitly declared:
  `methods<T> Vec<T> where T: Display { ... }`.

### How a type satisfies a trait

No trait is satisfied by default. How one is satisfied depends on its kind:

| Kind | Traits | Satisfied by |
|---|---|---|
| Property | `Copy`, `Numeric`, `Float` | a predicate the compiler computes over the type; methods never satisfy one |
| Structural | traits without type parameters that have a required method | the type's own methods, or a qualified block |
| Generic | traits with type parameters: `From<T>`, `Into<T>`, `Index<Idx>`, `IndexMut<Idx>` | a qualified block |
| Marker | traits with no required method | a qualified block, which may be empty: `methods T: Marker {}` |

A required method is one the trait declares without a default body.

**Structural.** `T` satisfies the trait when, for each required method, `T` has an
inherent method with the same name, receiver, parameter types and return type once
`Self` is replaced by `T`. The inherent methods are those in the type's block and in
`methods T { ... }` blocks of the module that defines `T`. Methods another module
adds can be called where that module is imported, and never count towards a trait.
On a `pub` type only `pub` methods count, except `drop`, which is the destructor
whatever its visibility. An associated type comes from the type's `type Name = ...`;
without one it is inferred when exactly one required method mentions it.

**Qualified blocks.** A block that names a trait after the type satisfies that trait:

```paco
methods Celsius: From<Fahrenheit> {
    fn from(f: Fahrenheit) -> Celsius { Celsius { value: (f.value - 32.0) / 1.8 } }
}
```

The block defines the trait's required methods and associated types, may redefine
the others, and defines nothing else. Its members are as visible as the trait and
take no `pub`. An associated type declared there belongs to that trait only. A
structural trait may have a block too: it is how a type satisfies two traits whose
method names collide, and how a type from another module satisfies a trait of yours.

A block is written in the module that defines the type or in the one that defines the
trait; anywhere else is `PACO-E0367`. Two blocks that some choice of type parameters
makes equal, such as `methods<T> Wrap<T>: From<T>` and `methods Wrap<i64>: From<i64>`,
are `PACO-E0368`: there is no specialisation. So is a block for a trait the type
already satisfies through its own methods, for a property, or for a reference type.

**Calls.** Through a bound (`T: From<X>`, then `T::from(x)`) or `dyn`, the trait
decides which method runs. On a concrete type, `value.method(args)` and
`Type::function(args)` look at the inherent methods first and then at the qualified
blocks. When the candidates come from several instantiations of one generic trait,
the argument types choose. If none or more than one remains, the call is
`PACO-E0369`, and it names the trait: `Trait<Args>::method(value, args)`. There is no
other overloading: two inherent methods with one name are `PACO-E0314`. A method that
two imported modules each add to one type of a third is `PACO-E0369` where it is
called: the order of the imports never chooses.

**Bounds.** A bound keeps its trait arguments, so `T: From<X>` and `T: From<Y>` are
different bounds. A bound may fix an associated type: `I: Iter<Item = i64>` accepts an
iterator whose `Item` is `i64`, and `Item = Self::Item` or `Item = B::Item` names the
associated type of another parameter. A `where` clause may bound an associated type
as well: `where I::Item: Ord`. A trait may bound its own, `type Node: Eq + Hash;`: a type
satisfies the trait only with a `Node` that satisfies them, and wherever `G: Graph` holds,
`G::Node: Eq + Hash` does too, with no `where`. This reaches one level: what the traits of
those bounds require of their own associated types takes a `where`. A field of a struct or enum may have such a type,
`last: Option<I::Item>`. The bounds of a struct or enum hold wherever its type is written
or a value of it is built (`PACO-E0340`).

**Primitives and references.** The compiler supplies the traits of the primitive types:
`Add`, `Sub`, `Mul`, `Div`, `Rem` and `Neg` on the numeric types that have the
operator, `Add` on `string`, `Eq` and `Ord` on the integers, `bool`, `char`, `string`
and the floats, `Hash` on the same types except the floats, and `Display` and `Clone`
on all of them. A tuple satisfies `Eq`, `Ord`, `Hash`, `Clone` or `Display` when each of
its elements does: `cmp` is that of the first elements that differ, and `clone` clones
the elements in order. The methods of `Eq`, `Ord`, `Hash` and `Display` can be called on
them directly (`a.cmp(&b)`) or through a bound; `cmp` on a primitive is -1, 0 or 1. On floats
it orders the numbers as the IEEE total order does (`-inf`, the negative numbers, `-0.0`,
`0.0`, the positive numbers, `inf`) and puts every NaN after `inf`, whatever its sign and
payload; two NaNs give 0. `==` and `<` are not affected. Calling a method through a reference looks through to the referent
(`r.clone()` on a `&User` gives a `User`). A bound is stricter, and a reference type
satisfies only these:

| Trait | `&T` | `&mut T` |
|---|---|---|
| `Copy`, `Clone` | yes, copying the reference | no |
| `Display`, `Hash`, `Call` | when `T` does | when `T` does |
| `Eq`, `Ord` | when `T` does, comparing the referents | no |
| `Iter` | no | when `T` does, with the same `Item` |
| every other trait | no | no |

A function that should accept a `&User` for another trait takes `&T` with `T: Trait`.

### Default methods

A trait method with a body is a method of every type that satisfies the trait and has
no method of that name in its own block or in its block for the trait.

1. In the body, `Self` is the type that inherits it, and only the trait's methods can be
   called on it. It is compiled for each type that uses it, like any generic function.
2. It is called like an inherent method, on a concrete type or through a bound, and may
   have type parameters. `it.collect<Vec<i64>>()` writes them at the call; on a method
   without any it is `PACO-E0316`.
3. A type's own method replaces the default everywhere, also through a bound. It must have
   the trait's signature: with another one the type does not satisfy the trait
   (`PACO-E0340`). A method that another module adds replaces nothing.
4. A `where` clause on a default method is checked at each call: `max` of `Iter`, with
   `where Self::Item: Ord`, does not keep an iterator of other items from being an `Iter`.
   A trait's method may also say what `Self` must be besides: `cloned` of `Iter` has
   `where Self: Iter<Item = &T>`, which is how it names what the items borrow. Anywhere
   else, `Self` in a `where` clause is `PACO-E0114`.
5. `&mut it` is an iterator when `it` is, so a default method that takes `self` can take
   the borrow instead: `(&mut it).take(2)` leaves `it` where the adaptor stopped.

### Iterators

Every type that satisfies `Iter`, by having `next`, has the methods below. An adaptor
takes the iterator and gives another; a consumer walks it.

| Adaptor | Returns | `Item` |
|---|---|---|
| `map<U>(self, f: fn(Self::Item) -> U)` | `MappedIter<Self, Self::Item, U>` | `U` |
| `filter(self, f: fn(&Self::Item) -> bool)` | `FilterIter<Self, Self::Item>` | `Self::Item` |
| `filter_map<U>(self, f: fn(Self::Item) -> Option<U>)` | `FilterMapIter<Self, Self::Item, U>` | `U` |
| `take_while(self, f: fn(&Self::Item) -> bool)`, `skip_while(..)` | `TakeWhileIter<Self, Self::Item>`, `SkipWhileIter<Self, Self::Item>` | `Self::Item` |
| `take(self, n: i64)`, `skip(self, n: i64)` | `TakeIter<Self>`, `SkipIter<Self>` | `Self::Item` |
| `enumerate(self)` | `EnumerateIter<Self>` | `(i64, Self::Item)`, from 0 |
| `zip<B: Iter>(self, other: B)` | `ZipIter<Self, B>` | `(Self::Item, B::Item)`; ends with the shorter |
| `chain<B: Iter<Item = Self::Item>>(self, other: B)` | `ChainIter<Self, B>` | `Self::Item` |
| `cloned<T: Clone>(self)`, where `Self: Iter<Item = &T>` | `ClonedIter<Self, T>` | `T`, a copy of each item |

| Consumer | Returns |
|---|---|
| `collect<C: FromIter<Self::Item>>(self)` | `C` |
| `fold<B>(self, init: B, f: fn(B, Self::Item) -> B)` | `B` |
| `sum(self)`, where `Self::Item: Numeric + Copy + Add` | `Self::Item`, 0 for no items |
| `count(self)` | `i64` |
| `last(self)`, `nth(&mut self, n: i64)` | `Option<Self::Item>`; `nth` consumes `n + 1` items |
| `find(&mut self, f: fn(&Self::Item) -> bool)` | `Option<Self::Item>`, the first match |
| `position(&mut self, f: fn(&Self::Item) -> bool)` | `Option<i64>` |
| `any(&mut self, f: fn(&Self::Item) -> bool)`, `all(..)` | `bool`; stop once the answer is known |
| `min(self)`, `max(self)`, where `Self::Item: Ord` | `Option<Self::Item>`; of equal items, `min` gives the first and `max` the last |

1. An adaptor is lazy. Building one runs no closure and calls no `next`; each `next` of the
   outermost one pulls what it needs, and a closure runs once per item, in order.
2. An adaptor allocates nothing: it is a struct that holds the iterator it wraps, a closure
   or a counter. `collect` is the only one of these methods that allocates.
3. The closures are `fn`, so they borrow what they capture (§3), and the adaptor cannot
   outlive it (`PACO-E0602`). Write `move` on the closure to return the adaptor.
4. An adaptor consumes the iterator: using it again is `PACO-E0501`. What the items borrow
   stays borrowed while the adaptor, or a collection of the items, is used.
5. `take`, `skip` and `nth` panic when `n` is negative.
6. `collect` builds any type that satisfies the prelude trait `FromIter<T>`: `Vec<T>`, `[]T`
   and `Set<T>` from `T`, `Map<K, V>` from `(K, V)`, where the last of equal keys stays,
   and `string` from `char` or `&string`.
7. `rev(self)` is a method of ranges and of what `iter()` and `iter_mut()` give for a `Vec`
   or a slice, not of `Iter`: only those can be walked from the back.
8. An iterator whose items borrow it does not satisfy `Iter` (§3), so it has none of these
   methods; it is used with `for`.

```paco
let long = words.iter().filter(|w| w.len() > 2).enumerate().take(10);
for (i, word) in long { print(word) }
let sizes = words.iter().map(|w| w.len()).collect<Vec<i64>>();
```

### Passing a concrete type where a `dyn Trait` is expected

```paco
let model = Linear::new(w, b);
serve(&model, rx)                 // serve expects &dyn Model
```

A borrow of a concrete type coerces to a borrow of a trait object — `&T` to
`&dyn Trait`, and `&mut T` to `&mut dyn Trait` — whenever `T` satisfies that
trait. An owner coerces the same way, at the same places: `Box<T>` to
`Box<dyn Trait>`, `Rc<T>` to `Rc<dyn Trait>` and `Arc<T>` to `Arc<dyn Trait>`.
This is the one implicit conversion in the language, and it is not free:
the coercion attaches a vtable pointer, which is the visible cost `dyn` already
advertises. It happens only behind one of those five, never on a bare value.

```paco
let mut shapes: Vec<Box<dyn Shape>> = Vec::new();
shapes.push(Box::new(Rect { w: 2, h: 4 }));
shapes.push(Box::new(Square { side: 2 }));
for s in &shapes { total += s.area() }
```

A `T` that does not satisfy the trait is `PACO-E0363`: a call through `dyn` passes
exactly the arguments the trait declares. For the same reason a type whose methods take
a dimension as a hidden argument (§9: a `dim` parameter, or a `const` one bound
to `Dyn`, of the type or of the methods' block) does not coerce (`PACO-E0364`), and
neither does a slice, whose borrow carries its length. `dyn Trait` has no size of its own, so it is written only
behind `&`, `&mut`, `Box`, `Rc` or `Arc` (`PACO-E0361`). A trait can be used as
`dyn` when a vtable can hold each of its methods: a `&self` or `&mut self`
receiver, no type parameters, and no `Self` outside the receiver. A trait that has
type parameters of its own cannot (`PACO-E0362`).

What an owned trait object allows:

1. A `&mut self` method is called through a `mut` binding of a `Box<dyn Trait>`,
   and never through `Rc` or `Arc`, which share their value (`PACO-E0307`).
2. `&Box<dyn Trait>` is accepted as `&dyn Trait`, and `&mut Box<dyn Trait>` as
   `&mut dyn Trait`. `clone()` on an `Rc<dyn Trait>` or `Arc<dyn Trait>` copies the
   pointer, as always.
3. Nothing can handle the hidden value itself, whose size is not known:
   `into_inner`, `clone` on the box, and reading or assigning `*b` are
   `PACO-E0361`.
4. The hidden type is forgotten, so the coercion checks what the rest of the
   program no longer can. It holds no borrow (`PACO-E0602`), and behind `Box` and
   `Arc` it is task-safe (`PACO-E0505`). So `Box<dyn Trait>` and `Arc<dyn Trait>`
   may cross into any task, and `Rc<dyn Trait>`, which may hide anything that holds
   no borrow, never does (§3). In a generic function both are checked at each call.
5. `&dyn Trait` and `&mut dyn Trait` put no condition on the type and never cross
   into a task. Share an `Arc<dyn Trait>` instead.

A `Box<T>` is one pointer to the value. A trait object is two: the data and the
vtable, whose first three slots are the destructor, the size and the alignment of
the hidden type.

Interfaces are **implicitly satisfied** but **statically checked**. For dynamic
polymorphism use `dyn Trait` (visible cost: vtable); for static use generics
(monomorphized).

> There is no inheritance, and dispatch is static by default. See
> [RFC 0004, traits](https://github.com/pacolang/rfcs/blob/main/text/0004-traits.md).

---

## 7. Metaprogramming: special traits + comptime

Two mechanisms:

### Operator overloading via traits

```paco
struct Vec2 {
    x: f64,
    y: f64,

    fn add(&self, other: Vec2) -> Vec2 {   // `Add` declares `fn add(&self, other: Self) -> Self`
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
satisfies the same traits the ordinary way (§6), and
becomes indistinguishable at the use site. `string` satisfies `Add`: `a + b` on
two strings is a new string holding `a`'s bytes followed by `b`'s, and both
operands are only read, so neither is moved.

An overloaded binary operator `a op b` is the call `a.method(b)`, and its operands
follow the method's parameters: the left operand is borrowed for a `&self`
receiver, the right operand is moved when the parameter is `Self` by value and the
type is not `Copy`, and borrowed when the parameter is `&Self`. Comparing must not
consume, so `eq` and `cmp` take `other: &Self`. The
ordering operators `<`, `<=`, `>`, `>=` on a type with `fn cmp(&self, other: &Self) -> i64`
evaluate `a.cmp(b)` against `0`, as `Ord` requires; a type without `cmp` cannot be
ordered. On a struct or enum, `a == b` is `a.eq(b)` and `a != b` is `!a.eq(b)`, as
`Eq` requires; a struct or enum without `eq` cannot be compared. Two tuples of the
same type compare element by element, left to right, stopping at the first difference;
an element that does not satisfy `Eq` makes `==` `PACO-E0334`, and one that does not
satisfy `Ord` makes `<` `PACO-E0301`. Neither tuple is moved. `==` and `!=` on
two borrows of a primitive compare the values. Of the primitives,
the integers, the floats except FP8, `char`, `bool` (`false < true`) and `string`
(byte by byte) satisfy `Ord`.

The bitwise operators `&`, `|`, `^`, `<<`, `>>` and prefix `~` work on every integer
type and are not overloadable. `&`, `|` and `^` take two operands of the same type;
a shift amount may be any integer type. `>>` is arithmetic on signed types and
logical on unsigned ones. A shift amount outside `0..bits` panics in debug builds
and is masked to the width in release builds, matching the overflow rule of §9.

A compound assignment `place op= value`, for `op` one of `+ - * / % & | ^ << >>`,
is `place = place op value` with the place evaluated once: the expressions that
locate it (an index, a call) run first, then `value`, then the place is read
and the result is written back (§2, rule 3), so `v[next()] += 1` calls `next` once. It needs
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

The block a derive generates for a type with parameters declares them, each type
parameter bounded by the derived trait as well as by the type's own bounds:
`#[derive(Clone)] struct Pair<T>` generates `methods<T: Clone> Pair<T>`, so a
`Pair<T>` has `clone` when `T` does. A `const` or `dim` parameter takes no bound, and
a template that writes its own parameters, `methods<..> #(t)`, keeps them. `type_name(t)`
is the name without the parameters.

The prelude's derives work on the fields in declaration order:

| Derive | On a struct | On an enum |
|---|---|---|
| `Display` | the type's name and each field with its name | the variant's name and its fields |
| `Clone` | each field's clone | the same variant with its fields' clones |
| `Eq` | every field is equal | the same variant, with equal fields |
| `Ord` | the order of the first fields that differ | an earlier variant is smaller; the same variant compares its fields |
| `Hash` | the fields' hashes, combined | the variant's position and its fields' hashes |
| `Default` | each field's default | not derivable: write `default` with the variant it gives |

A field that does not satisfy the trait is `PACO-E0354`, at the field. `Default`
declares `fn default() -> Self`. The numbers give 0, `bool` gives `false`, `string` is
empty, and so are `Vec`, `Map` and `Set`; `Option` is `None`, and a `Box` holds the
default of its type.

The derives of a module run before what they write exists. The code that a derive runs,
its function and what that calls, can't call what the module's derives write, only
methods written by hand. Other compile-time code, such as a `comptime` block or a
`comptime fn` that a constant calls, sees what the derives wrote.

Typical uses are generated parsers and serializers: the generation runs at
compile time, so it costs nothing at run time.

`comptime` code runs in a sandbox — no I/O, no FFI, no tasks, no clock, and a
bounded number of steps — and computes exactly what the same code computes at
run time: the same integer overflow rules as a debug build (an overflow is a
compile error), the same float results and the same printed text. It runs the
same way under `paco run`, `paco build` and `paco build --release`.

### Building `Code`: reflection and `quote`

A `comptime` function reads a type through builtins: `type_name(t)`,
`fields_of(t)` (a struct's fields, each a `FieldInfo { name, ty }`),
`is_enum(t)`, and `variants_of(t)` (an enum's variants, each a
`VariantInfo { name, fields, named }`; `named` tells whether the variant names its
fields, and those of one that doesn't are called `0`, `1`, ...).

It writes code with `quote { .. }`, a `Code` value with `#(e)` splice points.
What a splice evaluates to depends on where it stands:

| Splice | Takes |
|--------|-------|
| `#(e)` as an expression | a `Code` expression, or a string, number, `bool` or `char` as a literal |
| `methods #(t)`, `-> #(t)`, `#(t) { .. }`, `#(t)::name(..)`, `#(t)::name { .. }` | a `type` |
| `fn #(n)`, `base.#(n)`, `T::#(n)(..)`, `#(t)::#(n) { .. }`, `#(n): value` in a struct literal | a string, as a name |
| `#(p)` as a `match` arm's pattern | a `Code` expression spelling a pattern: a name, `T::V(..)`, `T::V { .. }`, a tuple or a literal |
| `#(list)` among arguments, a struct literal's fields or a `match`'s arms | a `Vec<Code>`, expanded in place |

A template holds an item (`methods T { .. }`), an expression, a match arm
(`quote { p => e }`) or a struct-literal field (`quote { name: e }`); the last
two are what a `Vec<Code>` of arms or fields holds. `Code::ident(name)` is the
expression naming `name`, to bind or read a name the generator makes up, and
`Code::join(pieces, sep)` joins expressions with the text `sep` between them, which
cannot bring in `unsafe` or `extern` (§18). A string spliced as a name must be a name.
A spliced `Code` is a value, never source text that is parsed again
([RFC 0016, compile-time execution](https://github.com/pacolang/rfcs/blob/main/text/0016-comptime.md)).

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

> See [RFC 0016, compile-time execution](https://github.com/pacolang/rfcs/blob/main/text/0016-comptime.md), for the full rationale.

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
cheap, so spawning thousands is normal: an idle task takes about 6 KB of resident
memory with 10 000 of them and 4.7 KB with 100 000 (`tests/bench/task_memory.paco`,
x86-64 Linux 6.18, 2026-12-30).

A task leaves its worker only where it waits, at the points that rule 5 of
[Scopes, limits and cancellation](#scopes-limits-and-cancellation) lists. Nothing
interrupts a task that computes: when there are as many of those as workers, one for
each core, no other task runs until one of them waits or ends. A long computation goes
in `spawn_blocking`, which has threads of its own, when other tasks have to go on.

**Decision: a task's stack has a fixed size.** It never grows or moves, because
borrows point into it.

- Every task runs on its own stack: 1 MiB of address space by default, followed by
  a guard page. The system commits pages as the task touches them. An `iter fn`
  generator has no stack of its own: its body runs on that of whoever calls `next`.
- The environment variable `PACO_TASK_STACK=<bytes>` sets the size for the whole
  process, rounded up to the page size. With a value that is below 65536 or isn't a
  number, the program exits with status 2 before `main` runs.
- A stack overflow in a task ends the process; it isn't a panic, so
  no drop runs, `join` doesn't return and output still in stdout's buffer is lost.
  The program prints `fatal: stack overflow in a task (stack size 1048576 bytes);
  raise it with PACO_TASK_STACK` on stderr and ends with `SIGABRT`, or with status
  `0xC00000FD` on Windows. Running out of memory for a new stack is fatal too.
- `task::with_stack(bytes, move || work())`, of `stdlib::task`, starts a task with a
  stack of `bytes`, rounded up to the page size, for work that recurses deeper than
  the others. It returns the task's handle, as `spawn` does, and panics when `bytes`
  is below 65536. An overflow of it names that size and ends the message with
  `raise the size given to task::with_stack`, since `PACO_TASK_STACK` doesn't
  change it.
- `main` runs on the process's main thread, with the stack the system gives it. Its
  overflow prints `fatal: stack overflow in main (stack size 8388608 bytes); recurse
  in a task, with a stack chosen by task::with_stack` and ends the same way. Without a
  limit on the stack (`ulimit -s unlimited`), and on systems other than Linux, macOS
  and Windows, it is whatever the system does.
- On Linux before 6.13 each stack takes two of the memory mappings a process may
  have (`vm.max_map_count`, 65530 by default), which limits it to about 32 000 tasks
  at a time. Later kernels keep the stacks in one mapping.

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

### Scopes, limits and cancellation

A `scope` owns the tasks started in it and doesn't return before they end, so they
can borrow what is declared outside it.

```paco
let words = load();
let mut total = 0;
scope(|s| {
    s.limit(8);
    let a = s.spawn(|| count(&words, 0));      // borrows `words`
    let b = s.spawn(|| count(&words, 1));
    total = a.join().unwrap_or(0) + b.join().unwrap_or(0);
});
```

1. `scope<R>(f: fn(&Scope) -> R) -> R` calls `f`, waits for every task of the scope and
   returns `f`'s result. Its methods:

   | Method | Meaning |
   |---|---|
   | `s.spawn(f) -> ScopedHandle<T>` | starts a task. `f` is a closure written in the call, or a `move fn() -> T` value |
   | `s.limit(n)` | at most `n` limited tasks exist at once; `n < 1` panics |
   | `s.deadline(d)` | cancels the scope's tasks once `d` has passed; needs `use stdlib::time`. The earliest of several holds |
   | `s.cancel()` | cancels the scope's tasks now |

2. `limit` counts the tasks that the code of the closure given to `scope` starts, with
   `s.spawn` or a bare `spawn`, each from its start to its end. With all places taken,
   the next spawn there waits for one. What those tasks start in turn isn't
   counted, so no task waits for a place while it holds one: a task that fans out opens
   a `scope` of its own.
3. A closure written in `s.spawn(..)` may capture borrows of what is declared outside the
   `scope` call: `&T`, or `&mut T` when it is the only borrow, with `T` task-safe (§3).
   They last until `scope` returns. A `move` closure there may capture a `&T` of that kind
   as well. The closure's environment belongs to the task.
   - A borrow of something declared inside the closure given to `scope`, captured directly
     or through a copy, is `PACO-E0602`: that closure returns before its tasks end.
     Declare it before the `scope`, or write `move`.
   - A capture or a result that isn't task-safe is `PACO-E0505`, and so is any other `fn`
     value than a `move fn`. A function that receives a `&Scope` has only that second form:
     its own locals don't outlive the scope.
   - A task may capture `s` and spawn on it, borrowing only what is declared outside the
     `scope`. To lend its own locals it opens a `scope` of its own.
   - A `ScopedHandle` borrows the scope, and leaving it is `PACO-E0602`.
4. When a task of `s.spawn` panicked and nobody joined it, `scope` panics with its message
   once every task has ended; with several, the one that started first. A panic in `f`
   cancels the tasks, waits for them and goes on.
5. Cancelling is cooperative. A cancelled task unwinds, running its drops, at the next
   point where it would wait: `recv`, `send`, `select`, `sleep`, `join`, I/O, a contended
   lock or a full `limit`. One that never waits isn't interrupted; it can ask
   `task::cancelled()` (`stdlib::task`). Its `join` returns an `Err(p)` with
   `p.is_cancelled()` true and `p.message()` equal to `cancelled`, and it isn't a panic
   for rule 4.
6. A `spawn_blocking` call can't be cancelled, and the scope waits for it. Cancelling a
   scope cancels those opened by its tasks.
7. A bare `spawn` belongs to the innermost `scope` around it at run time, else to that of
   its task, else to the program's. The scope waits for it and cancels it, but it still
   can't borrow, and its panic stays isolated.
8. Spawning on a cancelled scope starts nothing: the closure or the arguments are dropped,
   and `join` returns the cancelled error.
9. When `main` returns, the program waits for all its tasks and then exits. A panic in
   `main` cancels them, waits, and exits with status 101. `env::exit` doesn't wait. A
   program with a task that never ends puts it in a scope and cancels that:
   `scope(|s| { spawn metrics_loop(); serve(); s.cancel(); })`.
10. `join` takes the handle, so a second `join` is `PACO-E0501`.
11. The blocking pool has at most `PACO_BLOCKING_THREADS` threads, 512 by default, and
    further `spawn_blocking` calls wait their turn.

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

// `select` waits on several channels and runs one arm. `Duration` lives in
// stdlib::time, so a file using a timeout arm imports it: `use stdlib::time`.
select {
    v = rx1.recv() => handle(v),      // v: Result<T, RecvError>
    r = tx2.send(item) => log(r),     // r: Result<(), SendError>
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

`tx.clone()` makes another `Sender` of the same channel, so several tasks can send to
it, and `Sender<T>` is `Clone` for every `T`. `tx.close()` closes the channel for all of
them. A `Receiver` has no `clone`.

A channel holds at least one value. A constant `capacity` below 1 is `PACO-E0372`, and
any other panics with `channel capacity must be at least 1`.

A value still queued when the channel ends is dropped exactly once, by the
channel, with the element type's own drop glue. A task parked in `send` when
the receiving side goes away wakes with `Err(SendError)`, and its value is
dropped.

#### `select`

1. An arm waits for `rx.recv()`, `tx.send(value)` or `timeout(duration)`, or is
   `default`. `name = ` before a `recv` or a `send` binds the `Result` that the
   call gives. Any other operation is `PACO-E0327`.
2. `select` is an expression. Its value is that of the arm that ran, and the
   arms' types must agree (`PACO-E0304`).
3. A `recv` arm is ready when the channel holds a value, or is closed and empty:
   it then gives `Err(RecvError)`. A `send` arm is ready when the channel has
   room, or is closed: it then gives `Err(SendError)` and the value is dropped.
4. When several arms are ready, one of them runs, picked at random with equal
   probability, so that a busy channel does not starve the others.
5. With `default`, the `select` never waits: `default` runs if no other arm is
   ready. Without it, the task is suspended until an arm is ready or the
   duration of the `timeout` arm has passed since the `select` started. An arm
   that is ready when the `select` notices the time wins over `timeout`, so a
   zero duration tries the channels once.
6. A `select` has at least one arm, at most one `timeout` arm, and not both
   `timeout` and `default` (`PACO-E0327`).
7. The channels and values of all arms are evaluated once, from top to bottom,
   before the `select` waits. Their temporaries are dropped when it ends. The
   channels stay borrowed until an arm is chosen.
8. A variable offered by a `send` arm moves only if that arm runs. In the other
   arms it is still there, and after the `select` it is usable only if every
   path kept it (`PACO-E0501`), as after an `if`. The same `select` may sit in a
   loop and offer it again. It is borrowed until an arm is chosen: another arm
   may offer it too, but not move it (`PACO-E0606`). Any other expression is
   computed before the wait, and its value is dropped if the arm does not run.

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

**Decision: an `iter fn` compiles to a state machine.** A generator is one heap block
that holds the arguments and the locals its body needs after a `yield`. It has no stack
and calls nothing in the runtime.

1. Calling an `iter fn` evaluates the arguments, moves them into a new generator and
   returns it. The body starts at the first `next`. The compiler picks the generator's
   type from the body, and nothing is written for it in the `iter fn`:
   - `Generator<T>` when what it yields holds no borrow, or only borrows of things
     outside the generator, reached through a `&` parameter;
   - `LendingGenerator<T>` when it yields a borrow of a local, of a by-value parameter,
     or of anything reached through a `&mut` parameter.

   The two are different types wherever a type is written, so changing a body from one to
   the other changes the function's public signature. A generic `iter fn` is one or the
   other for every type argument: `iter fn each<T>(v: Vec<T>) -> T` is a `Generator<T>`,
   even with a borrow for `T`, and `iter fn peek<T>(x: T) -> &T` that yields `&x` is a
   `LendingGenerator<&T>`. Where the body doesn't show that a borrow comes from outside,
   the generator is lending.
2. `next(&mut self) -> Option<T>` runs the body to the next `yield v` and returns
   `Some(v)`. It returns `None` when the body ends, and on every later call.
3. `Generator<T>` satisfies `Iter`. `LendingGenerator<T>` doesn't (`PACO-E0340`): only
   `for` and `next` drive it, and each item must be gone before the following `next`
   (`PACO-E0604`). Both move, and neither has `clone`.
4. A body may borrow its own locals across a `yield`. A local that was lent lives until
   the body leaves its scope or the generator is dropped, even when the `yield` is the
   last place that names it.
5. A generator holds the borrows its `iter fn` was given (§3) and stays in one task
   (`PACO-E0505`).
6. Dropping a generator drops the locals that are live at its current `yield`, last
   declared first. One that never started drops its arguments.
7. A panic in the body drops its locals and goes on in the caller of `next`. The
   generator has then ended.
8. `yield` is only allowed directly in the body of an `iter fn`, not in a closure there.
9. An `iter fn` may be generic or a method, and may call itself. Each call makes a
   generator of its own.

```paco
iter fn drain_view(queue: &mut Vec<string>) -> &string {
    while queue.len() > 0 {
        yield &queue[0];        // lent until the next `next`
        let _ = queue.remove(0);
    }
}
```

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
  `paco clean --cache`). Every conformance program runs through both backends
  in debug and release, and all outputs must match, including release wrapping
  overflow.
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
- **Everyday number methods** come from the prelude. Every integer type has `min`,
  `max`, `clamp(low, high)` and `pow(exponent: i64)`; the signed ones also have `abs`,
  `signum` and `rem_euclid`. `pow` and `abs` overflow like the operators, and a negative
  exponent panics. `f64` and `f32` have `floor`, `ceil`, `trunc`, `round` (a half goes
  away from zero), `clamp`, `is_nan` and `to_fixed(digits)`, the text with 0 to 100
  decimals, rounded from the exact value.
- **Operators on arrays/slices via traits** (`Add`, `Mul`...), allowing clean math
  notation on vectors and matrices with no runtime cost.
- **Overflow checked in debug, wrapping in release.** `paco build` panics on
  overflow; `paco build --release` wraps (two's complement, what the hardware
  does). Wrapping is the default because counter-based PRNGs — Philox and
  Threefry, what JAX and PyTorch use for reproducible randomness — are built on
  it and collapse under saturating arithmetic. Every integer type also carries
  `wrapping_*`, `saturating_*`, `checked_*` and `overflowing_*` for `add`, `sub`,
  `mul`, `div`, `rem` and `neg` (`x.wrapping_add(y)`, `x.checked_mul(y) -> Option<T>`,
  `x.overflowing_sub(y) -> (T, bool)`, `x.wrapping_neg()`), which behave the same
  in every build mode, so intent can be written down. `shl` and `shr` have all but
  `saturating_*`: they take an amount of any integer type, which overflows when it
  is negative or not less than the width, and then only its low bits count. See
  [RFC 0006, integer overflow](https://github.com/pacolang/rfcs/blob/main/text/0006-integer-overflow.md).
- **Division and `as` are defined for every operand**, identically on both
  backends and at compile time: see "Division and remainder" and "Numeric
  conversions" below.
- **`comptime`** (§7) generates specialized computation kernels at compile time.
  It is the mechanism behind column-typed data frames and fixed-shape matrices;
  the core provides only the mechanisms (traits, `comptime`, `#[repr]`, const
  generics), and the concrete numeric types live in libraries outside `stdlib`
  (`github.com/pacolang/tensor`, `github.com/pacolang/math`). See
  [RFC 0015, standard library scope](https://github.com/pacolang/rfcs/blob/main/text/0015-standard-library-scope.md).
  A type that carries its dimensions in its type (see "Shapes" below) makes
  `a + b` on two different static shapes, or a `matmul` whose inner dimensions
  disagree, a compile-time error.

### Division and remainder

| Expression | Result |
|------------|--------|
| `a / b`, integers | rounds toward zero: `-7 / 2` is `-3` |
| `a % b`, integers | has the sign of `a`: `-7 % 2` is `-1`, `7 % -2` is `1`; `(a / b) * b + a % b == a` |
| `a / 0`, `a % 0`, integers | panics in every build mode: `division by zero`, `remainder by zero` |
| `MIN / -1`, signed | an overflow: panics in debug (`attempt to divide with overflow`), is `MIN` in release |
| `MIN % -1`, signed | `0` in every build mode; not an overflow |
| `a / b`, floats | IEEE 754: `x / 0.0` is an infinity or NaN; never panics |
| `a % b`, floats | C `fmod`: exact, with the sign of `a`; `x % 0.0` is NaN; never panics |

Of the explicit methods, `checked_div` and `checked_rem` return `None` for a zero
divisor and the other three families panic on it. The only overflow is `MIN / -1`:
`wrapping_div` gives `MIN`, `saturating_div` gives `MAX`, `checked_div` gives `None`
and `overflowing_div` gives `(MIN, true)`. No `*_rem` ever overflows.

### Numeric conversions

`as` never panics, in any build mode.

| `x as T` | Result |
|----------|--------|
| integer to a narrower integer | the low bits: `300 as u8` is `44` |
| integer to a wider integer | sign-extended from a signed source, zero-extended from an unsigned one |
| integer to the same width | the same bits: `200` as a `u8`, then `as i8`, is `-56` |
| float to integer | rounded toward zero; out of range becomes `T`'s minimum or maximum; NaN becomes `0` |
| integer to float | the nearest value, ties to even, rounded once |
| float to float | the nearest value, ties to even; out of range becomes an infinity (NaN for `f8e4m3`, which has none) |
| `bool` to integer | `0` or `1` |
| `char` to integer | the scalar value, then as an integer: `x as u32` is always exact |
| `u8` to `char` | the scalar value `0` to `255` |
| `#[repr]` enum to its integer type | the variant's value (§18) |

No other number converts to `char` (`PACO-E0330`), because it may not be a Unicode
scalar value.

### Shapes: `const`, `dim` and `Dyn`

A generic parameter can be a value instead of a type
([RFC 0020, shape generics](https://github.com/pacolang/rfcs/blob/main/text/0020-shape-generics.md)). A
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
`--json`; `paco explain <code>` prints what a code means. Diagnostic codes
are case-insensitive, and the `PACO-` prefix is optional.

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

Gradients are computed by the compiler itself
([RFC 0021, automatic differentiation](https://github.com/pacolang/rfcs/blob/main/text/0021-automatic-differentiation.md)): after type and borrow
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

The derivative takes the original function's parameters, with the receiver of a
method first (`&self` on `V` is `&V`), and returns its result together with a value satisfying `stdlib::autodiff::Pullback`, whose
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
type that satisfies it. `Index` and `IndexMut` have a type parameter, so each takes a
qualified block (§6), and a type may have several:

```paco
methods Grid: Index<(i64, i64)> {
    type Output = f64;

    fn index(&self, at: (i64, i64)) -> &f64 {
        let (row, col) = at;
        &self.cells[row * self.width + col]
    }
}
```

`v[i] = x` calls `index_mut` of `IndexMut<Idx>`; a type without that block is
`PACO-E0355`, and reading `v[i]` without an `Index` block is `PACO-E0332`. Indexing is not valid on strings (§10,
[RFC 0010, strings](https://github.com/pacolang/rfcs/blob/main/text/0010-strings.md)).

### Numeric literals

A numeric literal has no type of its own. It takes the type its context
expects: a `let` annotation, a parameter, the other operand of a binary
operator, a field, an assignment's target, a return type, an element of a typed
collection or, in a pattern, the matched value. A borrow passes the context on:
the `2` of `&2` is a `u8` where a `&u8` is expected. With no context it is `i64`
(integer) or `f64` (float).

```paco
fn scale(x: f32) -> f32 { x * 2.0 }   // 2.0 is an f32
let mut v: Vec<u8> = Vec::new();
v.push(1);                             // 1 is a u8
let n = 5;                             // no context: i64
```

An integer literal that does not fit the type it gets is a compile-time error
(`PACO-E0329`: `300` as a `u8`, or `9223372036854775808` with no context). The
sign counts, so `-9223372036854775808` is an `i64`. A float literal that would
round to infinity is the same error: `1e39` as an `f32`. An integer literal never
becomes a float, nor a float literal an integer. This is not an implicit
conversion — the literal never had another type — so a *typed* value still needs
`as`, below.

### Reduced-precision floating point

AI workloads do not run on `f32` and `f64` alone, so Paco makes the formats they
do run on primitive types
([RFC 0007, floating-point types](https://github.com/pacolang/rfcs/blob/main/text/0007-floating-point-types.md)):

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

**`f16` and `bf16` arithmetic is emulated.** No backend uses native instructions for
them yet, so each operation widens, computes and rounds. The lint `emulated_float`
(§13) says so once per type.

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

A source file is UTF-8. A byte order mark (`U+FEFF`) that starts the file is skipped:
lines and columns count as if it weren't there, and `paco fmt` writes the file without
it. Anywhere else outside a string, a character literal or a comment it is
`PACO-E0100`.

A literal's escapes are `\n`, `\t`, `\r`, `\0`, `\\`, the quote that delimits it and
`\u{...}`, a Unicode scalar value in hexadecimal; any other is `PACO-E0105`
([`tokens.md`](../grammar/tokens.md#escapes)).

```paco,body
use stdlib::string;

let s = "café";           // always valid UTF-8
s.len();                  // 5 (bytes) — explicitly counts bytes

for c in s.chars() { print(c) }       // iterate by character
for b in s.bytes() { print(b) }       // iterate by byte
```

<!-- compiles after #163 -->
```paco,fragment
s.chars().count();        // 4 (Unicode characters)
```

Decisions:

- `string` is immutable and UTF-8; `StringBuf` (or `[]u8`) for mutable building.
- **No direct range indexing on strings.** Use `s.get(0..n) -> Option<&string>`
  for UTF-8-safe slicing (returns `None` if the range cuts mid-codepoint), and
  `&s.as_bytes()[0..n]` for raw byte access. A range that cuts a character is a
  value (`None`), not a crash:

```paco,body
let s = "café";
// Safe slicing — returns Option, never panics
match s.get(0..3) {
    Some(sub) => print(sub),    // "caf"
    None      => print("cuts a character"),
}
```

```paco,body
// Raw byte access — no UTF-8 concern, explicit intent
let s = "café";
let slice = &s.as_bytes()[0..3];   // &[]u8, whether or not it cuts a character
```

- `==` on strings compares by **value** (contents), not by pointer.
- `<`, `<=`, `>`, `>=` order strings byte by byte: `"Z" < "a"`, and a prefix
  orders before the longer string.
- **A `&string` is a view**: the address and the length of some bytes, 16 bytes in
  all, which may be the whole of a `string`, a part of one or a literal. `get`,
  `trim`, `split` and `lines` give views and copy nothing. A view is a borrow: it
  can't outlive the string (`PACO-E0601`, `PACO-E0602`), which can't be moved or
  assigned while the view is used. `view.clone()` makes a `string` of it, and
  nothing does so on its own: `let t: string = s.trim();` is `PACO-E0302`. A
  `&mut string` is the address of the string itself.
- `+`, `==`, `!=` and the orderings take a `string` or a `&string` on either side,
  and `+` makes a `string`.
- `s.as_bytes()` is a `&[]u8` of the same bytes, `s.to_bytes()` copies them into a
  new `[]u8`, and
  `string_from_bytes(&bytes, start, end)` turns a byte range back into
  `Some(string)` only when it is valid UTF-8. `StringBuf` appends in amortized
  constant time (`push_str`, `push(c)`), and `to_string()` copies the result out.
- `stdlib::string` reads text without a hand-written scanner: `split(&sep)` and
  `lines()` iterate over the parts, as `&string`, and `.collect<Vec<&string>>()`
  keeps them; `trim`, `trim_start` and `trim_end` strip ASCII whitespace; `contains`, `starts_with` and `ends_with` test, and
  `find(&needle)` returns the match's byte offset, always a character boundary;
  `to_lower` and `to_upper` change ASCII letters only; `parse_int()` and
  `parse_float()` return `Option<i64>` and `Option<f64>` for a string that is
  exactly one number, with `parse_float` correctly rounded.
- `parse_uint() -> Option<u64>` reads decimal digits with an optional `+`, and
  `parse_int_radix(radix)` and `parse_uint_radix(radix)` read the digits of a
  base from 2 to 36, letters in either case; another base panics. None of the
  integer methods accepts a prefix such as `0x`, an underscore or a space, and
  an empty string, a sign alone or a value that does not fit is `None`.
- Separate types keep the cost visible: you always know whether you're dealing
  with bytes, code points, or graphemes (the latter via a library).

> See [RFC 0010, strings](https://github.com/pacolang/rfcs/blob/main/text/0010-strings.md), for the full rationale on
> string slicing.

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

A release build has no debug information and no symbol table. `paco build
--release --symbols` keeps the symbol table, for profilers and debuggers;
`--symbols` without `--release` is a usage error, since a debug build always has
both. A release panic prints the same text either way.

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
`paco test --bench` runs their `#[bench]` functions instead, one at a time. Each
function runs in a process of its own, and a failure shows what it printed. No
external framework in the basic case. The assertions (`assert`, `assert_eq`, ...)
live in `stdlib::test`.

A test file is compiled with the module it tests, so it can use private items. In
a project that is every file of its directory that declares the same `module`,
the program's `main` included; outside a project it is `<name>.paco`, for a test
file `<name>_test.paco`. `use` paths and dependencies resolve through the closest
`paco.mod`, in the test's directory or above it. Files under `tests/` are the
exception: they are compiled on their own and see what a user of the module sees.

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

use stdlib::string;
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

The code of a dependency is in its `src/`. `use example.com/team/json;` loads
`src/json.paco` and the files next to it that declare `module json`. One that
declares another name is a module of its own: `use example.com/team/json/lines;`
loads `src/lines.paco`.

A file belongs to the project of the closest `paco.mod`, in its directory or
above it. Its imports use the dependencies that `paco.mod` declares, and a `path`
dependency starts from the directory of that `paco.mod`.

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
direct conflict with the canonical formatter. See
[RFC 0012, modules and visibility](https://github.com/pacolang/rfcs/blob/main/text/0012-modules-and-visibility.md).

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

A file binds each name to one module: two imports that would bind the same name,
such as `use a::util` and `use b::util`, are an error (`PACO-E1006`), and `as`
gives one of them another name. An import that names no module is `PACO-E1012`;
one of a module that moved out of the standard library is `PACO-E0901` or
`PACO-E0902`. Two modules can't use each other, directly or through others: the
`use` that closes such a cycle is `PACO-E1013`.

### The prelude

The prelude is the only exception to qualified imports. It holds what the
language's own rules force you to use — what the compiler desugars to, what the
operators resolve against, and what the RFCs name as the only correct answer to a
problem the language creates.

| Group | Names |
|---|---|
| Desugaring targets | `Option`, `Some`, `None`, `Result`, `Ok`, `Err`, `Range`, `RangeInclusive` |
| Traits the compiler resolves | `From`, `Into`, `Display`, `Clone`, `Copy`, `Drop`, `Eq`, `Ord`, `Hash`, `Default`, `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Index`, `IndexMut`, `Iter`, `FromIter`, `Join`, `Call`, `Numeric` |
| Collections | `Vec`, `Map`, `Set`, `StringBuf` |
| Ownership escape hatches | `Box`, `Rc`, `Arc`, `Cell`, `RefCell`, `Mutex`, `RwLock` |
| Concurrency | `channel`, `Sender`, `Receiver`, `scope`, `Scope`, `ScopedHandle`, `spawn_blocking`, `TaskPanic` |
| Free functions | `print`, `panic`, `todo` |
| Layout of a type (§18) | `size_of`, `align_of`, `offset_of` |

Not in the prelude, and imported like anything else: `Duration` (`stdlib::time`),
I/O (`stdlib::io`), the file system (`stdlib::fs`), other programs
(`stdlib::process`), the program's own environment (`stdlib::env`), paths
(`stdlib::path`), TCP sockets (`stdlib::net`), gradients
(`stdlib::autodiff`), `task::cancelled` (`stdlib::task`) and `mem::replace` (`stdlib::mem`). `stdlib::net` provides `listen`, `Listener::accept` and
`connect` over the same `Stream`; `connect` accepts an IPv4 or IPv6 literal or a
DNS name. `Tensor`, `Matrix` and `DataFrame` are in official libraries outside `stdlib`
(`github.com/pacolang/tensor`, `github.com/pacolang/math`): [RFC 0015, standard library scope](https://github.com/pacolang/rfcs/blob/main/text/0015-standard-library-scope.md), keeps them
unprivileged, and a prelude entry is a privilege; see `docs/ecosystem.md` for
the admission criteria and the target organization. The one marker trait the
compiler satisfies natively for them, `Numeric`, is in the prelude with the
other traits it resolves.

Rules of `stdlib::net` for time, closing and TLS:

- Without a deadline, `connect`, `read` and `write` wait as long as the peer does.
  `connect_timeout(&host, port, limit)` bounds the name lookup and every address
  tried together. `stream.set_deadline(limit)` bounds everything done on the stream
  from then on, together, until it is set again or `clear_deadline()` takes it away:
  a peer that sends a byte at a time gains nothing. Past it, an operation is a
  `TimedOut` error, and so is the next one.
- `listener.close()` and `stream.close()` take `&self`. A task waiting in `accept`,
  `read` or `write` on it wakes, and that call and every later one is a
  `NotConnected` error.
- `listen(port)` listens on every IPv4 interface; `listen_on(&address, port)` on one
  address, such as `127.0.0.1`.
- `stream.start_tls(&host)` makes the connection a TLS one, as the client of `host`.
  It speaks TLS 1.2 and 1.3 and always checks the certificate and the name; nothing
  turns the check off. An error says which check failed and closes the connection. The
  trusted roots are Mozilla's, built into the program, or those in the PEM file named
  by the environment variable `SSL_CERT_FILE`. An end the peer doesn't announce is an
  `UnexpectedEof` error. There is no server side yet.

`print` ends every value with a line break and does not report an error.
`stdlib::io` writes without one and returns `Result<(), IoError>`:

- `io::write(text: &string)` writes the bytes of `text` to stdout and adds
  nothing, and `io::write_bytes(data: &[]u8)` does so for bytes that need not be
  UTF-8. `io::write_err(text: &string)` writes to stderr, which has no buffer.
- `write` and `print` share one buffer, so their output appears in the order of
  the calls. `io::flush()` empties it; it is also emptied when the program waits
  and when it ends.
- An error can come from writing out earlier output, so it may appear at a later
  `write` or at `flush`. What the buffer held is then lost. A closed pipe is
  `ErrorKind::BrokenPipe`; for `print` it still ends the program on Unix, with
  `SIGPIPE`.

`stdlib::io` reads and writes text, and `stdlib::fs` works on bytes and on the
file system itself. A path is a `string`. Every function returns an
`io::IoError` with the path when it fails, and runs on the calling thread: wrap
it in `spawn_blocking` when the file system may be slow.

| Function of `stdlib::fs` | What it does |
|---|---|
| `read(&path) -> Result<[]u8, IoError>`, `write(&path, &data)` | A whole file, as bytes. `write` creates the file or replaces what it held. |
| `list(&path) -> Result<Vec<string>, IoError>` | The names in a directory, without `.` and `..`, in byte order. A name that isn't UTF-8 is `InvalidData`. |
| `create_dir(&path)` | Creates the directory and the parents it lacks. One that exists is not an error. |
| `create_new_dir(&path)` | Creates one directory; one that exists is `AlreadyExists`. |
| `remove_file(&path)`, `remove_dir_all(&path)` | The second removes everything in the directory and doesn't follow symbolic links. |
| `rename(&from, &to)` | Replaces `to` when it is a file, atomically. It fails across file systems. The error's path is `from` when nothing is there, and `to` otherwise. |
| `metadata(&path) -> Result<Metadata, IoError>` | `is_file`, `is_dir`, `len` and `modified` (a `time::SystemTime`), following symbolic links. |
| `exists(&path) -> bool` | Whether `metadata` succeeds. |
| `canonical(&path) -> Result<string, IoError>` | The absolute path with symbolic links resolved. On Windows it has no `\\?\` prefix when the path is valid without one. |
| `set_executable(&path)` | Lets everyone who can read the file run it. On Windows it only checks that the file exists. |

`stdlib::process` runs another program, without a shell: each argument reaches
it as written. Waiting suspends the task.

```paco
let mut git = process::Command::new("git");
git.arg("rev-parse");
git.arg("HEAD");
git.dir("vendor/json");
let output = git.output()?;             // Err: git could not be started
if !output.status.success() { ... }     // git ran and failed
```

| Method of `Command` | What it does |
|---|---|
| `new(program)` | A name without a separator is searched in `PATH`. A path is relative to this process's directory, also after `dir`. |
| `arg(a)`, `args(list)` | Add arguments. |
| `env(name, value)` | Sets a variable; the program inherits the others. |
| `dir(path)` | The directory it starts in. When it doesn't exist, the error's path is the directory. |
| `stdin(text)` | All the program reads from stdin. A program that ends without reading it is not an error. |
| `status() -> Result<ExitStatus, IoError>` | Runs it on this process's stdin, stdout and stderr. What this process printed comes out first. |
| `output() -> Result<Output, IoError>` | Runs it and keeps `stdout` and `stderr`, as `[]u8`, with the `status`. Its stdin is empty unless `stdin` was called. |
| `replace() -> IoError` | Replaces this process, and returns only on failure. On Windows it runs the program, waits and exits with its code. After `stdin(text)` it is an `InvalidInput` error. |

`ExitStatus` has `success()`, `code() -> Option<i32>` and
`signal() -> Option<i32>`: a program ended by a signal has no code. A NUL byte
in an argument, and a variable name that is empty or has `=`, are `InvalidInput`.

`stdlib::env` tells a program about itself, and `stdlib::path` joins paths and
takes them apart. `path` looks only at the text, by the rules of the system the
program was compiled for.

| Function | What it does |
|---|---|
| `env::args()`, `env::exit(code)` | The program as it was called and its arguments; ends the process. |
| `env::var(&name) -> Option<string>` | `None` when it isn't set or isn't UTF-8. Nothing sets one: a child gets its own through `Command::env`. |
| `env::current_dir()`, `env::current_exe()` | `Result<string, IoError>`. `current_exe` has symbolic links resolved. |
| `env::os()`, `env::arch()` | The target: `linux`, `macos` or `windows`, and `x86_64` or `aarch64`. |
| `path::join(&a, &b) -> string` | `b` inside `a`. When `b` is absolute the result is `b`, and when one is empty it is the other. |
| `path::is_absolute(&path) -> bool` | |
| `path::parent`, `file_name`, `stem`, `extension` | `Option<string>`, all `None` for `/`, `.`, `..` and the empty path. The parent of a name alone is `.`; `.bashrc` has no extension. |
| `path::split_list(&value) -> Vec<string>` | The paths in a variable such as `PATH`. An empty value has none. |

`Bencher` is not imported either; the `#[bench]` attribute brings it into scope
the way a parameter would.

`Map<K, V>` and `Set<K>` are hash tables: their keys satisfy `Hash + Eq`, which
every integer type, `bool`, `char` and `string` do natively (floats do not), as does
a tuple of such types. A user type does with `#[derive(Eq, Hash)]`, which hashes the
fields `eq` compares, or by declaring `fn hash(&self, seed: u64) -> u64`, which can
combine its fields as `(self.a.hash(seed), self.b.hash(seed)).hash(seed)`.

A hash depends only on the value and the seed, and is the same at compile time, in
every build and on every target. Equal keys must hash equally for the same seed. The
hash of a `string` is SipHash-1-3 of its bytes, with a key made from the seed; that of
an integer, a `bool` or a `char` mixes the value with the seed. A tuple, an array, an
`Option`, a `Vec` and a derived `hash` pass the seed to each element or field.

`Map` and `Set` use one seed for the whole process, from the system's random source,
so nobody can work out keys that land in the same slots. Their iteration order may
then be different in each run. In `comptime` the seed is fixed, so that a build gives
the same result each time; a value computed there that depends on the order may differ
from the one the program computes.

`Option<T>` and `Vec<T>` satisfy `Eq`, `Ord` and `Hash` when `T` does. `insert`, `get`,
`get_or_insert`, `remove` and `contains_key` take expected constant time.
`Map::remove(&mut self, key: &K) -> Option<V>` returns the value it took out
and leaves a tombstone, so keys that collided past the removed slot remain
findable; `Set::remove(&mut self, value: &T) -> bool` reports whether the
element was there. The lookups
`get`, `contains_key`, `remove` and `Set::contains` borrow the key (`m.get(&k)`), so it
stays usable; `insert` and `get_or_insert` take it by value because they store
it, and `k.clone()` keeps a copy when the key is needed again. `Vec<T>` and `[]T`
have `sort()` for `T: Ord` and `sort_by(compare)`, both stable and O(n log n);
`Vec<T>` also has `sort_by_key(key)`, which is stable too, and `retain(keep)`.
`sort()` orders floats as `cmp` does, so every NaN goes to the end.

`Vec<T>` also has `pop() -> Option<T>`, `remove(i) -> T`, `insert(i, value)`,
`truncate(len)`, `clear()`, `is_empty()`, `last() -> Option<&T>` (a borrow, like
`get`), `clone() -> Vec<T>` for `T: Clone`, `eq(&self, other: &Vec<T>) -> bool`
for `T: Eq` (which `==` uses), and, for `T: Eq`, `contains(&value)`. `pop` and
`remove` move the element
out to the caller, and `truncate` and `clear` drop what they remove, so each
element is dropped exactly once. `remove` and `insert` shift the later elements
and panic with the index and the length when `i` is out of range (`insert`
accepts `i == len()`, which appends).

These methods build a new collection or string, or change the one they are
called on:

| Method | Borrows or consumes | Allocates |
|---|---|---|
| `Map<K, V>::clone(&self)` (`K: Clone`, `V: Clone`), `Set<T>::clone(&self)` (`T: Clone`) | borrows the original | a new table with a clone of each key, value or element; the copy iterates in the same order as the original |
| `Vec<T>::extend(&mut self, other: Vec<T>)` | consumes `other` and moves each of its elements to the end, in order | only when the vector's own buffer has to grow |
| `Vec<T>::reverse(&mut self)` | changes the vector in place | nothing |
| `Vec<T>::swap(&mut self, i: i64, j: i64)` | changes the vector in place; panics like `v[i]` when an index is out of bounds, and does nothing when both are the same | nothing |
| `Vec<string>::join(&self, sep: &string) -> string` | borrows both | once, for the result; an empty vector gives `""` |

A prelude name may be shadowed by a module-level declaration, and the local
definition wins without a warning. The exception is the operator traits:
shadowing `Add` does not change what `+` means, because the operator binds to the
prelude trait rather than to whatever `Add` currently names. See
[RFC 0013, the prelude](https://github.com/pacolang/rfcs/blob/main/text/0013-prelude.md).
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
- `paco build` — single binary; `--release` optimizes it and drops its symbols,
  which `--symbols` keeps (§11). The executable of a project's root module, the
  files next to `paco.mod`, takes the last part of the module path; any other
  program takes the name of its file. `-o <path>` names another. It
  can't end in `.o` or `.dwarf`, in either case of letters, the endings of the
  files a build writes beside it. Neither
  `paco build` nor `paco clean` writes over or deletes a file that has the
  executable's name and isn't an executable, unless it is empty. A development build reuses the machine code of
  what didn't change from the cache of `paco run`, and gives the same binary as a
  build without it.
- `paco check` and `paco build` print what they printed before, and do nothing else,
  while no file they read or wrote changed. `--no-cache` does the work again.
- `paco run [file] [-- args]` — build (cached) and run; same binary as
  `paco build`. The cache is `PACO_CACHE`, else
  `$XDG_CACHE_HOME/paco`, else `~/.cache/paco`.
- `paco clean [file]` — remove what a build without `-o` writes; it doesn't
  know where `-o` wrote. `paco clean --cache` empties the build cache.
- `paco new <name>` — a new project, with a `.gitignore` for the executable of
  its root module. A program in a subdirectory, or one named with `-o`, needs a
  rule of its own.
- `paco guide [topic]` — how to write Paco, for people and coding agents: an overview,
  or one topic. The text (`docs/guide/`) is part of the compiler, so it always
  describes the version that prints it. `paco new` writes an `AGENTS.md` that points
  to it, and never replaces one.
- `paco lsp` — a language server over standard input and output, for any editor with
  the Language Server Protocol. It reports what `paco check` reports, for the text in
  the editor instead of the file on disk, and answers completion, hover, definition,
  references, rename, document symbols, formatting and quick fixes. A file with a
  syntax error still answers for the rest of its code. Completion offers only what the
  program may name there: never a private item of another module, in a `match` the
  variants no arm covers yet, in a struct literal the missing fields, and for a module
  that isn't imported also the edit that adds its `use`. A rename that would change
  what a name means, or stop the program from compiling, is refused. The server writes
  no file.
- `paco fix [path]` — makes the fixes that can only be right, until none is left: a
  missing `use`, `,` or `;`, the `&` of an argument that is borrowed, the new name of
  something deprecated, an `unsafe` that nothing needs. The others that `paco check`
  shows are marked `review`, when they are a decision, or `placeholder`, when they
  leave something to write, and are never made. It prints a line for each fix, at its
  place in the file as it was, and fails when an error is left. `--dry-run` changes no file.
- `paco mod migrate [paco.mod]` — rewrites the imports of the modules that left the
  standard library for libraries, and adds those to `paco.mod`.
- `paco query` — one question about a program, answered in the JSON of `--json` from the
  analysis `paco lsp` uses: `type <position>`, `def`, `refs`, `sig` and `doc` of a
  symbol, `outline <file>`, and `todos [path]`, which lists each `todo()` (§4). A position is `<file>:<line>:<column>`, as diagnostics
  print it; a symbol is a position or a path (`geo/shape::area`, `Vec::push`,
  `stdlib::string::trim`). A program with errors still answers, and the result has how
  many errors there are.
- `paco rename <symbol> <new-name>` — the edits that rename a definition in the whole
  project, in the same JSON, with the same refusals as the editor's rename. It changes
  no file without `--write`.
- `--json` — every command except `paco run` and `paco lsp` prints JSON Lines for tools: a
  header, one object per diagnostic, test or other result, and a final `result`.
  The schema is versioned; `docs/compiler/architecture.md` §17.3 describes it.
- `--deny-warnings` — `paco check`, `build`, `run` and `test` print the warnings and
  fail when there is one, without making or running a program.
- `paco --version` — the version the compiler, runtime and stdlib share.
- `paco update` — for a Paco that the install script (`scripts/install.sh`,
  `scripts/install.ps1`) installed: installs the latest release, which while there is
  no final release is the latest release candidate, and removes the one it replaces.
  `PACO_VERSION` picks a version, an older one included. `--check` installs nothing:
  it says whether there is a newer release or, with `PACO_VERSION`, whether the
  version picked is another one. The archive is checked against `SHA256SUMS` and the
  version changes in one step, so a failed update leaves the one in use. Any other
  installation is left as it is, and `paco` never looks for a new version on its own.
- **Decentralized dependencies**: a dependency is the URL of its source repository
  pinned to a version-control tag (semantic versioning). There is no central
  registry. The manifest is `paco.mod` with a lock file; external modules are
  imported by their URL-like module path (`use example.com/team/json`). A
  dependency that uses `extern` or `unsafe` must be listed in `ffi` (§18). See
  [RFC 0014, packages](https://github.com/pacolang/rfcs/blob/main/text/0014-packages.md).

### Which version of a dependency

`paco get` reads the `paco.mod` of the project and of each module it leads to, and
writes one version of each module to `paco.lock`.

1. Two tags are compatible when they have the same major version, or the same minor
   version while the major is 0. A pre-release is lower than its release. A tag that
   is not a semantic version is compatible only with itself.
2. Of the compatible tags that are asked for, the highest is used. A higher tag that
   exists but that no `paco.mod` asks for is never used.
3. Two incompatible tags of one module are an error that names both and the modules
   that lead to each. An error writes nothing.
4. A tag in the project's own `paco.mod` is raised when a dependency asks for a
   higher compatible one, and `paco get` says so.
5. `branch`, `rev` and `path` count only in the project's own `paco.mod`, where they
   replace every other request for that module. In a dependency's they are an error,
   unless the project lists the module itself.
6. A `use` in the project's own files names a module of the project's own
   `[dependencies]`, even when a dependency brings the module in.

### What a release may change

1. A version is `MAJOR.MINOR.PATCH`. The compiler, the runtime and the standard
   library share one.
2. A version comes out first as a release candidate, `v0.1.0-rc.1`, `-rc.2` and
   so on. The version without a suffix comes out when no known bug is left.
3. Before `1.0.0`, any release may break any program. `CHANGELOG.md` marks each
   such change **Breaking** and says how to change old code.
4. From `1.0.0`, these do not change within a major version: that a program which
   compiles without warnings compiles; what it prints and returns; the public API
   of the standard library; the meaning of a diagnostic code; the fields of the
   `--json` output, though new ones may appear; and the formats of `paco.mod`,
   the lock file and `api.pacoi`.
5. Three exceptions, each announced in `CHANGELOG.md`: a fix to a soundness bug may
   reject a program that could corrupt memory or race, and behavior this document
   calls unspecified may change, as may an unstable feature.
6. Never promised: compile time, binary size, the wording of diagnostics, the
   layout of a type without `#[repr(C)]`, the iteration order of `Map` and `Set`,
   and the output of a command meant for people.
7. A feature that may change in any release, even after `1.0.0`, is unstable and
   has a name. A project turns it on in `paco.mod`, above `[dependencies]`:

   ```toml
   unstable = ["name"]
   ```

   Using it without the entry is `PACO-E1008`, and so is a dependency that uses it:
   each program states the unstable features it is built on. A name the compiler
   doesn't know is `PACO-E1009`. A file outside a project can't turn one on. The
   section of this document that describes an unstable feature begins with
   "Unstable:" and its name. No feature is unstable today.
8. `#[deprecated("why")]` marks a function, a method, a constant, a type or a trait
   that is to be removed, and `#[deprecated(replace = "new_name")]` names what takes
   its place; an attribute may have both. Each use is the lint `deprecated`, with the
   new name as a fix. It is not reported in the deprecated item itself, in the
   methods of a deprecated type, or in a `#[test]` or `#[bench]` function. A
   `#[deprecated]` with neither, or anywhere else, is `PACO-E0385`. A deprecated
   item of the standard library stays for at least two minor releases, and from
   `1.0.0` only a major release removes one.

### Lints

A lint is a warning with a name. The compiler reports it in the project's own code,
not in the standard library or a dependency.

| Lint | Code | Reported for |
|---|---|---|
| `blocking_call_on_worker` | `PACO-L0003` | an `extern` function called directly in a task (§18) |
| `deprecated` | `PACO-L0005` | a use of an item marked `#[deprecated]` |
| `opaque_struct_pointer` | `PACO-L0006` | an `extern` signature with a pointer to a struct that is not `#[repr(C)]` (§18) |
| `unhandled_result` | `PACO-L0007` | a `Result` that is a statement's value; `let _ = f();` discards it on purpose |
| `needless_move_self` | `PACO-L0008` | a method that takes `self` and only reads it |
| `string_byte_boundary` | `PACO-L0009` | `s.get(a..b)` on a constant string with constant bounds, one of them out of range or inside a character |
| `needless_unsafe` | `PACO-L0010` | an `unsafe` block with no operation that needs it |
| `unused_allow` | `PACO-L0011` | a name in an `#[allow]` that silences nothing |
| `emulated_float` | `PACO-L0012` | the first arithmetic operation on `f16`, and on `bf16`, in each build (§9) |

`needless_move_self` is not reported for a method called `drop` or `into_..`, one
that a trait declares with `self`, one of a `Copy` type, of an iterator or of a type
with associated types, or one whose type has a `drop` or a field with one: taking
`self` is then how the value ends.

`#[allow(name, ...)]` goes on a function, a method, a `struct`, an `enum`, a `trait`,
or a `methods` or `extern` block. It silences the lints it names inside that item. It
takes names of lints only, so an error can't be silenced; anything else, or an
`#[allow]` elsewhere, is `PACO-E0378`.

A `pub` function, method or field whose type mentions a type of the module that is
not `pub` is an error, `PACO-E0377`: no other module could write its type. An
`extern "C" fn` may, since C has no use for the name.

---

## 14. Feature index

| Feature | Where | How |
|---------|-------|-----|
| Opinionated but with freedom | §2, §13 | Single formatter + explicit escape hatches |
| Metaprogramming | §7 | Special traits + comptime (not runtime) |
| Generators | §8 | `iter fn ... yield` (lightweight synchronous generator) |
| Low mental cost | §2, §8 | Immutable by default, light syntax, no async/await |
| Explicit ownership | §3 | Ownership + move semantics |
| Easier borrowing | §3 | Aggressive lifetime inference + `Box`/`Rc`/`Arc` |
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

    pub fn describe(&self) -> string {
        match self {
            Error::ShapeMismatch => "shape mismatch",
            Error::Closed        => "channel closed",
        }
    }
}

methods Error: From<SendError> {
    fn from(e: SendError) -> Error { Error::Closed }
}

trait Model {
    fn infer(&self, input: &Vec<f32>) -> Result<Vec<f32>, Error>;
}

pub struct Linear {
    w: Vec<f32>,          // private — representation is not part of the contract
    b: Vec<f32>,

    pub fn new(w: Vec<f32>, b: Vec<f32>) -> Linear {
        Linear { w, b }        // field shorthand: `w` is `w: w`
    }

    // No "implements Model" clause: having the method is enough.
    pub fn infer(&self, input: &Vec<f32>) -> Result<Vec<f32>, Error> {
        if input.len() != self.w.len() {
            return Err(Error::ShapeMismatch);
        }
        let mut output = Vec::new();
        for i in 0..input.len() {
            output.push(self.w[i] * input[i] + self.b[i])
        }
        Ok(output)
    }
}

pub enum Request {
    Predict(Vec<f32>),
    Shutdown,

    pub fn describe(&self) -> string {
        match self {
            Request::Predict(input) => "predict/" + input.len().to_string(),
            Request::Shutdown       => "shutdown",
        }
    }
}

fn produce(tx: Sender<Request>, samples: Vec<Vec<f32>>) -> Result<i64, Error> {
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

fn pair(a: f32, b: f32) -> Vec<f32> {
    let mut v = Vec::new();
    v.push(a);
    v.push(b);
    v
}

fn main() {
    let (tx, rx) = channel<Request>(capacity: MAX_BATCH);
    let mut samples = Vec::new();
    samples.push(pair(1.0, 2.0));
    samples.push(pair(3.0, 4.0));
    let producer = spawn produce(tx, samples);
    let model = Linear::new(pair(0.5, 0.25), pair(0.0, 1.0));

    match serve(&model, rx) {
        Ok(n)  => print("served " + n.to_string()),
        Err(e) => print("failed: " + e.describe()),
    }

    // A panic in the producer kills that task only; we recover it here. The
    // outer `Result` is the task's, the inner one is what `produce` returned.
    match producer.join() {
        Ok(Ok(sent)) => print("produced " + sent.to_string()),
        Ok(Err(e))   => print("producer failed: " + e.describe()),
        Err(panic)   => print("producer died: " + panic.message()),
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

// A method's result follows `self`:
fn row(&self, at: &i64) -> &Row { &self.rows[*at] }

// Ambiguous: which input does the return follow? Then you annotate.
fn longest<'a>(x: &'a string, y: &'a string) -> &'a string {
    if x.len() > y.len() { x } else { y }
}
```

- A struct that holds a borrow rarely needs a lifetime parameter (§3).
- A borrow returned by a method that takes `&self` or `&mut self` follows `self`
  unless a lifetime says otherwise, whatever other borrows it takes. A receiver
  can carry a lifetime too: `&'a self`, `&'a mut self`. The result then follows
  every parameter with that lifetime, also when it is a type with no place for one:
  `fn split<'a>(&'a self, sep: &'a string) -> SplitIter`.
- The signature is what a caller goes by, so the body is held to it: returning a
  borrow of a parameter that the signature leaves out is `PACO-E0603`. So is a
  method of `methods T: Trait` whose result borrows a parameter that the trait's
  declaration leaves out.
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
  over constants, a call of a `comptime fn`, or a `comptime` block (§7). A block may declare
  locals, and they follow the same type, ownership and borrowing rules as those
  of a function body. An initialiser that panics, such as `1 / 0`, is
  `PACO-E0350` in a program that uses the constant.
- **A constant has no address and no runtime initialisation.** It is substituted
  at each use site, so using one costs exactly what writing the literal costs.
- Constants may be declared at module level, or inside a `struct`, `enum`,
  `trait`, or `methods` block. One inside a type is read as `Type::NAME`, or
  `Self::NAME` in the type's own methods.
- **Visibility follows §12.** Another module reads a `pub` constant as
  `module::NAME` or `module::Type::NAME`; a private one is `PACO-E0333`.
- **The order of declarations does not matter.** A constant whose value depends
  on itself is `PACO-E0383`.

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
> deliberately left open (`context.md`). See
> [RFC 0008, constants](https://github.com/pacolang/rfcs/blob/main/text/0008-constants.md).

---

## 18. Foreign function interface

Paco does not interoperate with Python. Its boundary with the outside world is
the **C ABI**, and everything above that boundary is written in Paco. This is
what makes accelerators reachable: cuBLAS, cuDNN, NCCL, the CUDA driver API,
ROCm, Metal and every BLAS implementation are C libraries. Generating GPU code
(PTX, SPIR-V) from Paco is a later direction, not a present capability.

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

Inside an `unsafe` block exactly four additional things become legal:
dereferencing a raw pointer, calling an `unsafe fn`, calling a foreign
function, and reading a field of a `union`. `unsafe` does **not** disable the borrow checker, permit use after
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

The layout of a struct or enum without a `#[repr]` is unspecified: Paco makes no
guarantee about field order, padding or size, and may reorder fields to pack
them. A `#[repr]` fixes the layout so C can share the memory:

```paco
#[repr(C)]
struct Event { kind: Kind, at: i64, data: *mut u8 }

#[repr(u8)]
enum Kind { Key = 1, Mouse }
```

1. A `#[repr(C)]` struct has its fields in declaration order, with the size,
   alignment and padding the target's C compiler gives the same struct. Each
   field is an integer, a float, `bool`, a raw pointer, an `extern "C" fn`
   pointer, another `#[repr(C)]` struct, a union, an enum with a `#[repr]`, or an array
   `[T; N]` of one of these, which is C's `T name[N]`; any other type is
   `PACO-E0375`. The struct cannot have a `drop` method (`PACO-E0375`):
   put it in a field of an ordinary struct and give that one the `drop`.
2. `#[repr(C)]` on an enum makes it a C `int`: an `i32`. `#[repr(u8)]`, or any
   other integer type, makes it that integer. Values start at 0 and follow the
   rule in §5. A value outside the integer's range is `PACO-E0329`; two
   variants with the same value are `PACO-E0375`.
3. `C` or an integer type on an enum with a payload or without variants, or an
   integer type on a struct, is `PACO-E0375`, and so is a variant's value in an
   enum that has neither.
4. `as` converts an enum with `C` or an integer type to exactly its integer
   type. No cast makes an enum from an integer; write a `match` on the integer.
5. `#[repr(align(N))]` on a struct or enum raises its alignment to `N`, a power
   of two between 1 and 4096 written as a literal. The size is rounded up to a
   multiple of the alignment. It never lowers the alignment, and a type that
   holds such a value is aligned at least as much.
6. `#[repr(packed)]` on a struct removes the padding: the fields follow each
   other in declaration order, with alignment 1, and so has the struct. It
   cannot have a `drop` method (`PACO-E0375`).
7. `C` combines with either: `#[repr(C, align(64))]`, `#[repr(C, packed)]`.
   `packed` with `align(N)`, a field that holds a type with an `align(N)` in a
   packed struct, `packed` on an enum, an `N` that rule 5 excludes and any other
   word are `PACO-E0373`.

```paco
#[repr(C, align(64))]
struct Line { bytes: u64 }

#[repr(C, packed)]
struct Header { tag: u8, len: u32 }

const HEADER_SIZE: i64 = size_of<Header>();   // 5
```

A field of a packed struct may be at any address. Reading it and assigning it by
value is allowed. A borrow of one whose type has an alignment above 1 is
`PACO-E0374`: `&h.len`, `for x in &h.items`, a `match` that binds by borrow, and
a method that takes `&self` or `&mut self`, as in `h.len.to_be()`. Copy the
field into a local first.

A value is at a multiple of its type's alignment wherever Paco puts it: in a
local, a parameter, a `Box`, `Rc`, `Arc`, `Vec` or `[]T`, a cell, or a closure.

`size_of<T>()` and `align_of<T>()` give the size and the alignment of `T` in
bytes, and `offset_of<T>(field)` where a struct `T` has `field`, which is written
as a bare name; an unknown one is `PACO-E0311`. All three are prelude functions
that return `i64` and are known at compile time, so a `const` may use them. For a
type whose layout is unspecified, the answer can change between compiler
versions. `size_of` counts what `T` itself takes, not the heap storage it owns.
No function may be named `offset_of` (`PACO-E0379`).

What crosses to C by value, in an `extern` block, an `extern "C" fn` item or an
`extern "C" fn` pointer type, is an integer, `f32`, `f64`, `bool`, a raw
pointer, an `extern "C" fn` pointer, an enum with `C` or an integer type and
no `align(N)`, or a `#[repr(C)]` struct or union. Such a struct or union has at
least one field, no `packed` or `align(N)`, and only fields of these types or
arrays of them. The compiler passes it as the target's C compiler does: by the
[System V x86-64](https://gitlab.com/x86-psABIs/x86-64-ABI),
[AAPCS64](https://github.com/ARM-software/abi-aa) or
[Windows x64](https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention)
rules. Any other type is `PACO-E0371`; pass a pointer to it. An array is
`PACO-E0370`, because C passes none by value: declare the parameter as `*const T`
and pass `a.as_ptr()`, or `*mut T` and `a.as_mut_ptr()`. C must return only values the enum
declares, as it must return only 0 or 1 for a `bool`: any other value breaks the
exhaustiveness `match` relies on. When C may add values, declare the integer
and `match` on that.

An `extern` signature with a raw pointer to a struct that is not `#[repr(C)]` is
the warning `PACO-L0006`.

### Unions

```paco
#[repr(C)]
struct Key { kind: u32, code: i32 }

#[repr(C)]
union Event { kind: u32, key: Key }

let mut e = Event { kind: 0 };
e.key.code = 9;                               // writing is safe
let kind = unsafe { e.kind };                 // reading is not
```

A `union` binds a C union, and is for nothing else: a value that is one of several
things is an `enum`.

1. It needs `#[repr(C)]`, which `align(N)` may accompany. Its fields are integers,
   floats, `bool`, raw pointers, `extern "C" fn` pointers, `#[repr(C)]` structs and
   unions, and arrays of these. It has no type parameters, methods, associated
   items or derives. Anything else is `PACO-E0376`.
2. Every field is at offset 0. The size is that of the largest field, rounded up to
   the alignment, which is the largest of its fields'.
3. A literal names exactly one field (`PACO-E0311`); the other bytes are zero.
4. Reading a field needs `unsafe` (`PACO-E0325`) and reinterprets the bytes. That
   they are a value of the field's type is the program's responsibility. Borrowing a
   field and `u.a += 1` read it. Assigning to a field, or to part of one, does not.
5. A union is `Copy` and satisfies no other trait. It cannot be matched on or
   destructured (`PACO-E0302`).
6. All fields share one place, so a `&mut` to one conflicts with a borrow of another.
7. It cannot be the value of a `comptime` expression, and a gradient does not flow
   through it (`PACO-E0811`).

`union` is a word only where a declaration may start; elsewhere it is an ordinary
name, as in `Set::union`.

### Memory across the boundary

Paco frees Paco memory and C frees C memory. Paco values are allocated by
Paco's own allocator; memory a C library returns must be released with that
library's function (`free`, `cudaFree`, …), never by dropping a Paco value
that points at it, and a pointer to Paco-owned memory handed to C must not
be freed by C.

> With FFI, Paco can segfault: the safety claim is "safe outside `unsafe`".
> See [RFC 0018, foreign functions and `unsafe`](https://github.com/pacolang/rfcs/blob/main/text/0018-ffi-and-unsafe.md).

### Dependencies that run native code

A project lists the dependencies allowed to contain `extern` or `unsafe` in the
`ffi` field of its `paco.mod`:

```toml
module = "app"
ffi = ["example.com/team/fastlib"]

[dependencies]
"example.com/team/fastlib" = "v1.2.0"
```

- `ffi` is optional. Each entry equals a key of `[dependencies]`, or a module that a
  dependency needs; any other entry makes the manifest malformed.
- A program that imports, directly or through another module, a module with an
  `extern` or `unsafe` token from a dependency that is not listed is an error
  (`PACO-E1010`). A token in a `quote` template counts. The words in a comment or a
  string don't.
- Only the `ffi` of the project being built counts. The one of a dependency grants
  nothing.
- A `path` dependency follows the same rule. The project's own modules and `stdlib`
  are not restricted.

An entry is a statement of trust, not a sandbox: a listed dependency has every
privilege of the program, and one that is not listed can still read files and open
sockets through `stdlib`.

### Blocking calls

A foreign call blocks its OS thread, and the M:N scheduler (§8) cannot suspend
opaque native code. Run it on the blocking pool:

```paco
let result = spawn_blocking(move || {
    unsafe { cblas_sgemm(/* ... */) }
}).join()?;
```

`spawn_blocking` returns the same handle `spawn` does, with the same panic
isolation. Calling an `extern` function directly from a task fires
`PACO-L0003` — a warning, not an error, because the compiler
cannot know which foreign functions block. See
[RFC 0019, blocking calls](https://github.com/pacolang/rfcs/blob/main/text/0019-blocking-calls.md).

---

Settled decisions and open questions are indexed in [`context.md`](../../context.md); sections 19 and 20 are retired.
