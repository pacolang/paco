# Changelog

Every notable change to paco is recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and paco uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). One version
covers the compiler, the runtime and the standard library; `paco --version`
prints it.

## [Unreleased]

### Added

- `stdlib::net::connect` opens a TCP connection to an IPv4 or IPv6 literal or
  a DNS name and returns the same `Stream` `Listener::accept` does. Names are
  resolved on the blocking pool, addresses are tried in order, and a closed
  port, an unresolvable name and a bad port or host produce
  `ConnectionRefused`, `NotFound` and `InvalidInput` respectively
  ([#267](https://github.com/pacolang/paco/issues/267)).
- `Option<T>` and `Result<T, E>` have `clone`, available when their contents
  are `Clone`, so a borrowed config field or a value used twice can be copied
  without a sentinel
  ([#257](https://github.com/pacolang/paco/issues/257)).

### Changed

- One `Copy` predicate in `paco-types` now decides for the type checker, MIR
  and the borrow checker. An `extern "C"` function pointer is `Copy`.
  `Option<T>` and `Result<T, E>` derive `Copy` and are copied when their
  contents are, so `Option<i64>` no longer moves
  ([#271](https://github.com/pacolang/paco/issues/271)).
- `int`, `uint` and `byte` are no longer type names. `int` and `uint` still
  report `PACO-E0328` naming `i64` and `u64`; `byte` now reports the same code
  naming `u8`, and the stdlib spells byte buffers `[]u8`. Identifiers are
  ASCII (`PACO-E0100`), and the documentation checker rejects an `int` after a
  colon, an `int` in a generic argument and a `byte` slice
  ([#302](https://github.com/pacolang/paco/issues/302)).
- Ownership and borrow errors carry numbered codes — `PACO-E0501`–`PACO-E0505`
  for moves and task crossings, `PACO-E0601`–`PACO-E0607` for lifetimes and
  borrow conflicts — and point at the move, the first borrow and the last use
  of the borrow. The retired `L0001`/`L0002` names point at their successors,
  and the blocking-call warning is `PACO-L0003`. Moving a field out of a type
  with a `drop` method is `PACO-E0503`; moving through a borrow or an element
  is `PACO-E0504`
  ([#283](https://github.com/pacolang/paco/issues/283)).

### Fixed

- Evaluation is strictly left to right, and a `Copy` operand is read before a
  later sibling runs: `x + bump(&mut x)` uses the old `x`, and a dispatched
  index such as `v[0] = grow(&mut v)` locates the element after `grow`. The
  spec's §2 now states the order
  ([#300](https://github.com/pacolang/paco/issues/300)).
- `Ok`, `Err`, `Some` and `None` are reserved: an enum variant, item, type
  parameter or local binding cannot redeclare them, so a user `Ok` variant no
  longer takes over every `Ok(..)` in the module (`PACO-E0379`). A wrong
  number of arguments to a variant is reported at the call, with the
  declaration as a secondary label
  ([#266](https://github.com/pacolang/paco/issues/266)).

## [0.1.0-beta.1] - 2026-12-09

The first release. The entries below are the changes made for it under the
[First beta](https://github.com/pacolang/paco/milestone/7) milestone; what the
language and the toolchain do as a whole is in the README and
`docs/design/spec.md`.

### Added

- Release archives for Linux (`x86_64`, `aarch64`), macOS (Apple silicon,
  Intel) and Windows (`x86_64`), with their SHA-256 sums in `SHA256SUMS`
  ([#152](https://github.com/pacolang/paco/issues/152)).
- The release archives carry the LLVM backend: LLVM 18.1.8, built by
  `scripts/build-llvm.sh` and linked statically into `paco-compile`, so
  `paco build --release` builds through LLVM on every platform. On an Intel
  Mac paco needs macOS 11 or later
  ([#157](https://github.com/pacolang/paco/issues/157)).
- `paco --version` ([#153](https://github.com/pacolang/paco/issues/153)).
- `paco new <name>` and `paco mod init <module-path>`
  ([#149](https://github.com/pacolang/paco/issues/149)).
- `#[bench]` functions, which take a `&mut Bencher`, run by
  `paco test --bench` ([#150](https://github.com/pacolang/paco/issues/150)).
- `env::exit(code)`, which flushes stdout and ends the process with that
  status ([#117](https://github.com/pacolang/paco/issues/117)).
- `+` on two strings makes a new string
  ([#165](https://github.com/pacolang/paco/issues/165)).
- `string::clone()` ([#168](https://github.com/pacolang/paco/issues/168)).
- The compound assignments `+= -= *= /= %= &= |= ^= <<= >>=`
  ([#166](https://github.com/pacolang/paco/issues/166)).
- `for x in v` over a `Vec<T>` or a `[]T`
  ([#162](https://github.com/pacolang/paco/issues/162)).
- `Mutex::update` and `RwLock::update`, which run a closure on `&mut` the
  value with the lock held, so concurrent read-modify-writes lose no update
  ([#206](https://github.com/pacolang/paco/issues/206)).
- `&dyn Trait` and `&mut dyn Trait`: a `&T` or `&mut T` coerces to one where
  `T` has the trait's methods, and a method call on it goes through a vtable
  ([#176](https://github.com/pacolang/paco/issues/176)).
- `Map::remove(&mut self, key: &K) -> Option<V>` and
  `Set::remove(&mut self, value: &T) -> bool`, with tombstones so keys that
  collided past a removed slot stay findable
  ([#265](https://github.com/pacolang/paco/issues/265)).
- `#[derive(Clone)]` and `#[derive(Eq)]`, which generate the methods field by
  field for structs and variant by variant for enums; `Vec<T>` gained
  `clone` and `eq` so a derived clone/equality can hold one
  ([#178](https://github.com/pacolang/paco/issues/178)).
- `Receiver<T>` satisfies `Iter`, so `for value in rx` reads until the
  channel closes, and `TaskPanic::message()` is the one way to read a task's
  panic message — both as spec §8 and `AGENTS.md` already showed
  ([#264](https://github.com/pacolang/paco/issues/264)).

### Changed

- `paco fmt` keeps every comment: line, block and `///` doc comments are
  reinserted at the node they preceded or trailed, formatting is idempotent,
  and a `///` anywhere but directly above a declaration is `PACO-E0116`.
  Trailing commas in call arguments are accepted so commented argument lists
  format cleanly ([#294](https://github.com/pacolang/paco/issues/294)).
- `io::IoError` carries `kind: io::ErrorKind`, the OS `message` and the
  `path`; `io::ErrorKind` is now the one error-kind enum, shared with
  `stdlib::net`, and `IoError::display()` renders `<path>: <message>`.
  `io::read_file`, `write_file`, `read_stdin` and `read_line` report the
  real kind and message instead of a fixed sentence
  ([#253](https://github.com/pacolang/paco/issues/253)).

- A numeric literal takes its type from its context (`x + 1` with `x: i32`),
  and is `i64`/`f64` with none; one that doesn't fit is `PACO-E0329`
  ([#182](https://github.com/pacolang/paco/issues/182)).
- `Map::get`, `Map::contains_key` and `Set::contains` borrow the key:
  `m.get(&k)` ([#168](https://github.com/pacolang/paco/issues/168)).
- Calling `rt_wait_fd` requires `unsafe`
  ([#148](https://github.com/pacolang/paco/issues/148)).
- `spawn`, `spawn_blocking` and `Sender::send` reject a borrow held in a
  tuple, struct, enum or generic argument, not only a bare one
  ([#142](https://github.com/pacolang/paco/issues/142)).
- A failed allocation aborts instead of returning null, and `slice_of_zeros`
  with a negative length is a located panic
  ([#143](https://github.com/pacolang/paco/issues/143)).
- In a paco built without the LLVM backend, `paco build --release` builds
  with Cranelift and says so on stderr; an explicit `--backend llvm` still
  fails. Cranelift release builds are optimized (`opt_level=speed`)
  ([#157](https://github.com/pacolang/paco/issues/157)).
- `paco doc` reports that it is not implemented
  ([#150](https://github.com/pacolang/paco/issues/150)).
- A panic runs the drops of every frame it unwinds, so a task that panics
  releases its memory, sockets, files and channel ends; a `drop` that panics
  while its task unwinds ends the process with status 101
  ([#144](https://github.com/pacolang/paco/issues/144)).

### Fixed

- Calling `send`, `recv`, `close`, `join`, `next`, `lock`, `update` and the
  other handle intrinsics through a borrow (`tx: &Sender<T>`,
  `rx: &Receiver<T>`, `&JoinHandle<T>`, `&Mutex<T>`) passes the handle itself,
  not the address of the borrow's slot
  ([#262](https://github.com/pacolang/paco/issues/262)).
- A private struct field can no longer be read, initialized in a struct
  literal, or destructured in a pattern from another module; `pub` fields
  still can
  ([#255](https://github.com/pacolang/paco/issues/255)).
- `()` is a pattern for the unit type, so `Ok(()) =>` and `match unit { () => }`
  compile, and a pattern that fails to type-check no longer also reports a
  missing arm
  ([#254](https://github.com/pacolang/paco/issues/254)).
- A nested constructor whose type arguments come only from the expected type
  — `Mutex::new(Map::new())`, `Some(Map::new())`, `Rc::new(Vec::new())` — is
  lowered with the concrete type instead of reaching MIR with an unresolved
  type parameter
  ([#259](https://github.com/pacolang/paco/issues/259)).
- Binding a value whose type comes from another module — `io::IoError`,
  `time::Duration` — in a pattern keeps its concrete type instead of reaching
  code generation as `Unknown`
  ([#252](https://github.com/pacolang/paco/issues/252)).
- Every Paco function gets a module-qualified linker symbol, so a function
  named `read`, `write` or `close` no longer replaces the libc function the
  runtime calls; only a `pub extern "C" fn` exports its bare name for C
  ([#251](https://github.com/pacolang/paco/issues/251)).
- A `string`, `Vec`, struct, tuple or enum sent over a channel is moved into
  the channel, arrives intact and is dropped exactly once; a value still
  queued when the receiver is dropped is dropped by the channel, and a send
  after that returns `Err` and drops its value
  ([#258](https://github.com/pacolang/paco/issues/258)).
- A closure that moves a captured value out of its body is rejected instead
  of freeing the value twice when the closure is dropped
  ([#260](https://github.com/pacolang/paco/issues/260)).
- Assigning to a captured variable inside a closure is `PACO-E0381` instead
  of silently changing the closure's own copy
  ([#263](https://github.com/pacolang/paco/issues/263)).
- A task that suspends inside an `iter fn` no longer corrupts its worker's
  generator and panic state
  ([#140](https://github.com/pacolang/paco/issues/140)).
- A task that suspends mid-gradient no longer corrupts other tasks' autodiff
  tapes ([#141](https://github.com/pacolang/paco/issues/141)).
- A string, `Vec`, struct, tuple or enum returned from a spawned task arrives
  intact through `join()`
  ([#183](https://github.com/pacolang/paco/issues/183)).
- A long-running program's `print` output reaches a file or a pipe while it
  runs: stdout is flushed whenever the runtime is about to wait
  ([#188](https://github.com/pacolang/paco/issues/188)).
- An abandoned task no longer leaks its yielder slot
  ([#191](https://github.com/pacolang/paco/issues/191)).
- `string` and `bool` satisfy `Ord`, so a generic `T: Ord` function and
  `Vec::sort` take them, and strings compare with `<`, `<=`, `>`, `>=`
  ([#76](https://github.com/pacolang/paco/issues/76)).
- A `match` covering every variant nested inside `Err(..)` is exhaustive, and
  a missing nested arm is reported as the whole value
  ([#177](https://github.com/pacolang/paco/issues/177)).
- `paco test` honours `#[should_panic]`; on a function without `#[test]` it is
  `PACO-E1004` ([#197](https://github.com/pacolang/paco/issues/197)).
- `a..b` and `a..=b` are values anywhere an expression goes, of the prelude's
  `Range<T>` and `RangeInclusive<T>`: a range can be stored, passed and
  parenthesized, and `for` walks it. Literal bounds take the type the context
  expects, and `for i in a..=b` ends after `b` even when `b` is its type's
  largest value ([#167](https://github.com/pacolang/paco/issues/167)).
- `==` and `!=` on a struct or enum call its `eq` method, and `!=` negates
  it, so `Vec::contains` takes a user type. A type without `eq` is
  `PACO-E0334` instead of an internal compiler error
  ([#245](https://github.com/pacolang/paco/issues/245)).

### Known limitations

Open in the First beta milestone when this release was cut:

- A directory is not a module: `use util;` reads only `util.paco`
  ([#175](https://github.com/pacolang/paco/issues/175)).
- `dyn Trait` works only behind `&` and `&mut`: `Rc<dyn Trait>` and
  `Arc<dyn Trait>` are not implemented
  ([#176](https://github.com/pacolang/paco/issues/176)).
- `&pat` and `&mut pat` patterns don't parse
  ([#108](https://github.com/pacolang/paco/issues/108)).
- A `Map` or a `Set` cannot be iterated, and `for` takes a name where the
  grammar takes a pattern ([#164](https://github.com/pacolang/paco/issues/164)).
- `Option` and `Result` have no combinators such as `unwrap_or`, `map` or
  `ok_or` ([#169](https://github.com/pacolang/paco/issues/169)).
- `string` has no methods to split, trim, search or parse text
  ([#170](https://github.com/pacolang/paco/issues/170)).
- A program cannot read stdin or write a file
  ([#171](https://github.com/pacolang/paco/issues/171)).
- Only `Display` and `Copy` are derivable; `#[derive(Clone)]` and
  `#[derive(Eq)]` fail ([#178](https://github.com/pacolang/paco/issues/178)).
- A `T: Clone` bound, or any prelude trait bound, never provides the trait's
  method ([#208](https://github.com/pacolang/paco/issues/208)).
- `let mut v = Vec::new(); v.push(1);` crashes the compiler: a generic type
  inferred only from later use reaches codegen
  ([#199](https://github.com/pacolang/paco/issues/199)).
- A type error in a prelude method is never reported; the program gets an
  internal compiler error naming a different function
  ([#209](https://github.com/pacolang/paco/issues/209)).
- One type error in a `match` scrutinee is reported again for every arm and
  binding ([#179](https://github.com/pacolang/paco/issues/179)).
- `match` on a borrowed enum parameter needs `*`, and the error doesn't say so
  ([#202](https://github.com/pacolang/paco/issues/202)).
- A `&self` method call moves a local whose type comes from a builtin or a
  generic call ([#185](https://github.com/pacolang/paco/issues/185)).
- A local moved on only some branches is rejected
  ([#200](https://github.com/pacolang/paco/issues/200)).
- Passing an `Arc` clone to two spawned tasks segfaults the program after
  `main` finishes ([#205](https://github.com/pacolang/paco/issues/205)).
- A panicking task leaks everything it owns, sockets included
  ([#144](https://github.com/pacolang/paco/issues/144)).
- The TCP API can't report an error: a busy port panics with no location
  ([#189](https://github.com/pacolang/paco/issues/189)).

[0.1.0-beta.1]: https://github.com/pacolang/paco/releases/tag/v0.1.0-beta.1
