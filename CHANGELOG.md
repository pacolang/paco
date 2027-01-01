# Changelog

Every notable change to paco is recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and paco uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). One version
covers the compiler, the runtime and the standard library; `paco --version`
prints it.

## [Unreleased]

## [0.1.0-rc.2] - 2027-01-01

### Removed

- `paco doc`, which only said that it wasn't implemented. It is an unknown command now
  ([#840](https://github.com/pacolang/paco/issues/840)).

### Changed

- `paco mod migrate` and the note of `PACO-E0903` declare `tensor`, `math` and `blas` at
  `v0.1.0-rc.2`. Their `v0.1.0-rc.1` does not compile with this release, because of the
  `#[derivative]` change below ([#865](https://github.com/pacolang/paco/issues/865)).
- **Breaking:** in a project, `paco build` names the executable after the last part of the
  module path in `paco.mod`, not after the file: `todo` in place of `main`. It no longer
  writes over a file that has that name and isn't an executable
  ([#634](https://github.com/pacolang/paco/issues/634)).
- **Breaking:** `Hash` is `fn hash(&self, seed: u64) -> u64`. A type that writes its own
  passes the seed on: `(self.a.hash(seed), self.b.hash(seed)).hash(seed)`. `Map` and `Set`
  use a seed that is different in each run, so nobody can send keys that make them slow,
  and their iteration order may change from one run to the next
  ([#714](https://github.com/pacolang/paco/issues/714)).
- A build generates machine code only for the functions that the program can reach, not
  for all of the prelude and of the imported modules. An error in a function that nothing
  calls is still reported ([#791](https://github.com/pacolang/paco/issues/791)).
- The command that rewrites the imports of `stdlib::numerics`, `math` and `blas` is
  `paco mod migrate`; it was `paco fix`, which does something else now
  ([#285](https://github.com/pacolang/paco/issues/285)).
- A module of the standard library used without its `use` is `PACO-E1001`, not
  `PACO-E0306` ([#285](https://github.com/pacolang/paco/issues/285)).
- A function with a long row of `if` or `match` compiles faster. One with 4,000 `match`
  takes 1.7 s in place of 24 s in a debug build
  ([#738](https://github.com/pacolang/paco/issues/738)).
- **Breaking:** the value of a block or of a `match` arm can't borrow one of its locals or
  temporaries. `show({ let s = make(); s.name() })` read freed memory and is now
  `PACO-E0601`; only a `let` or a `return` of such a value was an error before
  ([#821](https://github.com/pacolang/paco/issues/821)).
- **Breaking:** a variable whose `drop` can use a borrow can't borrow a local declared after
  it, not even until its next assignment. A panic in between ran the `drop` with a local
  that was gone. It is `PACO-E0602` where the borrow is stored
  ([#820](https://github.com/pacolang/paco/issues/820)).
- The temporaries of the last expression of a block, and those of a `return` or a `break`,
  are dropped before the locals of the block. Their `drop` could read a local that was
  gone ([#821](https://github.com/pacolang/paco/issues/821)).
- **Breaking:** a temporary value whose `drop` can use a borrow keeps it until the end of
  the statement, when it is dropped. `log(&text).size() + take(text)` and
  `match log(&text) { _ => take(text) }` read freed memory in that `drop` and are now
  `PACO-E0606`; read what you need from the value in a statement of its own. What a `_`
  pattern or a move of one field leaves behind keeps it until it is dropped, too; after a
  field moved out, all the borrows of the value are kept, the ones that field took with it
  included
  ([#819](https://github.com/pacolang/paco/issues/819)).
- After an edit in the body of a function, `paco build` and `paco run` check and compile
  only that function and the ones that share its machine code file. With 4,000
  functions, a build takes about 210 ms instead of 780
  ([#647](https://github.com/pacolang/paco/issues/647)).
- On macOS, an edit that adds a line no longer compiles every function below it again, and
  `paco build` writes the lines that a backtrace shows without running `dsymutil`
  ([#670](https://github.com/pacolang/paco/issues/670)).
- Printing a float, or making a string of it, is 25 times as fast. The digits are the same,
  except the last one of a few `f32`, which is now the closest: `-1408204.3`, not
  `-1408204.2` ([#739](https://github.com/pacolang/paco/issues/739)).
- `paco check` checks a program with compile-time code once, not twice. One with 1,000
  functions takes 222 ms in place of 350
  ([#743](https://github.com/pacolang/paco/issues/743)).
- The first development build of a program generates its machine code on every core. One
  with 1,000 functions takes 430 ms in place of 606
  ([#744](https://github.com/pacolang/paco/issues/744)).
- After an edit in the body of a function, `paco check` doesn't read or check again the
  bodies that didn't change ([#674](https://github.com/pacolang/paco/issues/674)).
- `paco check` and `paco build` do nothing when no file changed, and print what they
  printed before, errors and warnings included. A build checks the types and borrows of
  the main module once, not twice ([#646](https://github.com/pacolang/paco/issues/646)).
- The gradient of a function that reads a slice in a loop takes half the time
  ([#740](https://github.com/pacolang/paco/issues/740)).
- After an edit, `paco build`, `paco run` and `paco test` generate machine code only for
  the functions near the change and take the rest from the build cache. The binary is the
  same as the one of a clean build, and `PACO_CACHE_VERIFY=1` checks that
  ([#645](https://github.com/pacolang/paco/issues/645)).
- The `#[derivative]` of a method that takes `&self` takes `&T`, and that of `&mut self`
  takes `&mut T`. It had to take `T`, and freed the value of the caller
  ([#759](https://github.com/pacolang/paco/issues/759)).
- `paco get` also fetches what the dependencies need, so `paco.mod` lists only what the
  project itself imports. When two modules ask for different versions of a third, the
  highest compatible one is used, and incompatible ones are an error. `paco mod tidy`
  reports a dependency that only another one needs as redundant, and
  `paco mod migrate` no longer adds those ([#635](https://github.com/pacolang/paco/issues/635)).
- Moving a struct is faster in programs for x86-64 Linux: the runtime has its own
  `memcpy` and `memmove`, seven times as fast as musl's below 100 bytes. The parser in
  `selfhost/` takes a third less time
  ([#538](https://github.com/pacolang/paco/issues/538)).
- A task that wakes another runs it next on the same thread when it suspends. 50,000 round
  trips between two tasks over channels take 36 ms in place of 2.6 s
  ([#715](https://github.com/pacolang/paco/issues/715)).
- A program that waits uses no processor time. Its threads no longer wake up 100 times a
  second each ([#717](https://github.com/pacolang/paco/issues/717)).
- A task that ends leaves its stack for the next one, so starting a task no longer asks
  the system for memory each time. 100,000 tasks in rounds of 10,000 take about 0.4 s in
  place of 3.7 s ([#715](https://github.com/pacolang/paco/issues/715)).
- A `StringBuf` grows, and memory is freed, with less work
  ([#539](https://github.com/pacolang/paco/issues/539)).
- A value that goes into a channel wakes one of the tasks that wait for it, the first, and
  not all of them. Receiving from 4,000 tasks that wait to send takes 113 ms in place of
  670 ([#741](https://github.com/pacolang/paco/issues/741)).
- Reading a file needs its size in memory once, not twice. One read of a socket returns at
  most 64 KiB, even when `max` is more
  ([#742](https://github.com/pacolang/paco/issues/742)).
- `paco check` takes a third less time and `paco build` less too: the compiler uses the
  allocator that Paco programs use ([#667](https://github.com/pacolang/paco/issues/667)).
- A program starts its worker threads when it first needs them, with a task, a channel, a
  timer or I/O that waits. One that never does has a single thread
  ([#745](https://github.com/pacolang/paco/issues/745)).
- A struct or an enum that is returned, passed on or matched is copied less: a call
  writes its result where it is needed, and an argument that owns something is used
  where the caller has it. The parser in `selfhost/` takes a quarter less time
  ([#540](https://github.com/pacolang/paco/issues/540)).
- A release build asks whether a task unwinds only after a call that can panic or wait.
  `fib(42)` takes 454 ms in place of 791
  ([#721](https://github.com/pacolang/paco/issues/721)).
- `paco run` starts a program that it has just built without waiting for the disk, and the
  program goes into the build cache while it runs. Hello world takes 78 ms in place of 121
  the first time ([#753](https://github.com/pacolang/paco/issues/753)).

### Added

- An install script for Linux and macOS and one for Windows. One command puts the latest
  release in `~/.paco`, after checking it against `SHA256SUMS`, with no `sudo`, and
  `paco update` installs the releases after that; `paco update --check` only says whether
  there is one ([#637](https://github.com/pacolang/paco/issues/637)).
- `task::with_stack(bytes, move || work())` starts a task with a stack of the size the
  program chooses, for work that recurses deeper than the 1 MiB of the others. An overflow
  of the stack of `main` prints a message, where it was a bare segmentation fault
  ([#650](https://github.com/pacolang/paco/issues/650)).
- `Option` and `Result` have `as_ref` and `as_mut`, an `Option` of a borrow has `cloned`, and
  so does an iterator of borrows: `words.iter().cloned().collect<Vec<string>>()`. A trait's
  method may say what `Self` must be, `where Self: Iter<Item = &T>`
  ([#732](https://github.com/pacolang/paco/issues/732)).
- `paco build -o <path>` writes the executable where it says, to a name that doesn't end
  in `.o` or `.dwarf`, and `paco new` writes a `.gitignore` for what `paco build` leaves in the project
  ([#634](https://github.com/pacolang/paco/issues/634)).
- `string`, `Map`, `Set` and `StringBuf` have `is_empty`, and `Map` and `Set` have `clear`
  ([#622](https://github.com/pacolang/paco/issues/622)).
- Everyday methods: `filter_map`, `take_while`, `skip_while` and `sum` on every iterator;
  `filter`, `or`, `or_else` and `is_some_and` on `Option`; `or_else` and `err` on `Result`;
  `first_mut`, `last_mut`, `retain` and `sort_by_key` on `Vec`; `is_ascii_digit` and the
  like, `to_digit` and `len_utf8` on `char`
  ([#699](https://github.com/pacolang/paco/issues/699)).
- `strip_prefix`, `replace` and `repeat` on `string`
  ([#623](https://github.com/pacolang/paco/issues/623)).
- Integers have `min`, `max`, `clamp` and `pow`, and signed ones also `abs`, `signum` and
  `rem_euclid`. `f64` and
  `f32` have `floor`, `ceil`, `trunc`, `round`, `clamp`, `is_nan` and `to_fixed(digits)`,
  the text with that many decimals. `collect` joins an iterator of `string` into one
  `string` ([#704](https://github.com/pacolang/paco/issues/704)).
- A trait can say what its associated type satisfies, `type Node: Eq + Hash;`. Generic code
  over the trait uses it without a `where`, and a type whose `Node` lacks a bound is
  refused where it says so ([#707](https://github.com/pacolang/paco/issues/707)).
- `drop(value)` drops a value before the end of its block, such as the last sender of a
  channel ([#702](https://github.com/pacolang/paco/issues/702)).
- `char::from_u32(code)` gives the character of a code point, or `None`
  ([#649](https://github.com/pacolang/paco/issues/649)).
- `paco fix` makes the fixes that can only be right, until none is left, and says what
  it did; `--dry-run` changes nothing. Every fix now says whether it is `mechanical`,
  `review` or `placeholder`, in `paco check` and in its JSON, and an editor prefers the
  mechanical ones ([#285](https://github.com/pacolang/paco/issues/285)).
- More errors come with a fix: a missing `use` of the standard library, an argument that
  lacks `&` or `&mut`, a binding that lacks `mut`, a move that a `clone()` avoids, the
  missing arms of a `match`, and a function that doesn't exist yet, created from its
  call ([#285](https://github.com/pacolang/paco/issues/285)).
- `todo()` stands for code that is not written yet, wherever a value is expected. The
  program compiles and runs, each one is the warning `PACO-L0004` with the type that
  belongs there and the names in scope, reaching one panics, and `paco build --release`
  refuses it. An operator, an index and a condition now accept any expression that never
  gives a value, `panic(..)` too ([#284](https://github.com/pacolang/paco/issues/284)).
- `paco query todos` lists them
  ([#281](https://github.com/pacolang/paco/issues/281)).
- In VS Code, `.paco` files have the Paco face as their icon, and so has the extension
  ([#688](https://github.com/pacolang/paco/issues/688)).
- `paco check --no-cache` and `paco build --no-cache` use nothing from the build cache
  ([#646](https://github.com/pacolang/paco/issues/646)).
- `paco lsp` is a language server for any editor: errors while you type, also in a file
  with a syntax error, types and documentation on hover, go to definition, references,
  rename across the project, document symbols, formatting and quick fixes. The VS Code
  extension is in `editors/vscode`
  ([#438](https://github.com/pacolang/paco/issues/438)).
- `paco lsp` completes code while it is being written: the fields and methods of a value,
  the items of a module or type, what is in scope, the variants a `match` still lacks,
  the missing fields of a struct, and modules with the `use` they need
  ([#639](https://github.com/pacolang/paco/issues/639)).
- `paco query` answers one question about a program in JSON: the type of an expression,
  a definition, its uses, a signature with what a call does to each argument, the
  documentation, and what a file declares. `paco rename` renames a definition in the
  whole project, and refuses when the program would mean something else
  ([#281](https://github.com/pacolang/paco/issues/281)).
- `net::NetError` has `display()`, as `io::IoError` does
  ([#632](https://github.com/pacolang/paco/issues/632)).
- `paco guide modules` lists the official libraries, with their addresses
  ([#633](https://github.com/pacolang/paco/issues/633)).

### Fixed

- A `&mut` to a temporary carried inside a struct, tuple or array, as in
  `fill((Carry { r: &mut log(&t) }).r, &make())`, no longer lets the call store a borrow that
  the temporary's `drop` reads after it was freed. It is now `PACO-E0602`
  ([#872](https://github.com/pacolang/paco/issues/872)).
- A method call checks what one argument may store in another, as a plain call does.
  `sink.fill(&mut log(&t), &make())`, and `sink.fill(&mut log, &short)` with a local that
  dies before `log`, read freed memory and are now `PACO-E0602`
  ([#872](https://github.com/pacolang/paco/issues/872)).
- An element of a tuple, an array or a struct literal keeps what it borrows while the ones
  after it run, and so does the left side of a comparison: `(name_of(&user), take(user))`
  and `items(&all)[{ all.push(1); 0 }]` read freed memory and are now rejected. So is an
  index that moves the local it indexes, `list[{ take(list); 0 }]`
  ([#836](https://github.com/pacolang/paco/issues/836)).
- A call can borrow two temporary values, one of them as `&mut`:
  `fill(&make(), &mut Log::new())` was `PACO-E0605`, as if they were one value
  ([#819](https://github.com/pacolang/paco/issues/819)).
- The right side of `&&` and `||` doesn't always run, and the borrow checker knows it. An
  assignment there hid what the variable still borrowed, and the program read freed
  memory. A value moved there is dropped when the side doesn't run
  ([#818](https://github.com/pacolang/paco/issues/818)).
- A value can be moved or changed in a branch that returns, breaks or continues, when no
  path from there reaches a use of a borrow of it. It was `PACO-E0606` or `PACO-E0607`
  ([#573](https://github.com/pacolang/paco/issues/573)).
- A `break`, `continue`, `return` or `?` can't leave a block while a variable outside it
  borrows one of the block's and is used next, or has a `drop` that uses the borrow: both
  read freed memory. It is `PACO-E0602`
  ([#720](https://github.com/pacolang/paco/issues/720)).
- In `(view, { text = "x"; 1 })`, the block can't change what `view` borrows: the tuple
  read freed memory ([#720](https://github.com/pacolang/paco/issues/720)).
- What an earlier part of a literal borrows is held while the later ones run, as with call
  arguments, and a `&mut self` receiver counts as used after its arguments. `paco check`
  accepted both, and the program read freed memory
  ([#852](https://github.com/pacolang/paco/issues/852)).
- A `match` in a closure on a captured `let mut` variable, or a field or element of one,
  binds `&mut`, as the spec says. A closure that only reads the variable this way now
  borrows it exclusively. A `Copy` value is still copied
  ([#854](https://github.com/pacolang/paco/issues/854)).
- A `#[test]` or `#[bench]` function with the wrong signature is reported at the function, in
  its own file. The error pointed into `<paco test main>`, a file the compiler makes
  ([#625](https://github.com/pacolang/paco/issues/625)).
- A `comptime fn` that a constant calls can use what `#[derive]` writes, such as `==` or
  `clone`: it was `PACO-E0334` or `PACO-E0314`
  ([#799](https://github.com/pacolang/paco/issues/799)).
- An argument of `eq`, `cmp` or `hash` on a `string`, or on a tuple that owns one, can't change or move the
  value any more: `s.eq(&{ let t = s; t })` read freed memory. It is an error now, as for
  any other method ([#804](https://github.com/pacolang/paco/issues/804)).
- In `f(&s, { s = t; &s })` the second argument can't change what the first one borrows.
  `f` read freed memory. The same holds for a receiver, as in `a.m({ a = b; &a })`
  ([#804](https://github.com/pacolang/paco/issues/804)).
- A borrow of a temporary in a tuple pattern, as in `let (q, _) = (&("i" + "j"), 1);`, is
  `PACO-E0601`. It compiled and read freed memory
  ([#812](https://github.com/pacolang/paco/issues/812)).
- A `match` in a closure can change a place that a `&mut` leads to, as outside of a
  closure: `match self` in a `&mut self` method, and `match self.field`, `match v[i]` or
  `match param.field` behind one. It was `PACO-E0307`. Such a closure now borrows the
  value exclusively, even when it only reads it
  ([#837](https://github.com/pacolang/paco/issues/837)).
- When a program and a module it imports have a type of the same name, a method of the
  imported one can't return a borrow unseen: the program compiled and read freed memory
  ([#812](https://github.com/pacolang/paco/issues/812)).
- A `match` on a place that a closure holds is one `PACO-E0604`, not two
  ([#855](https://github.com/pacolang/paco/issues/855)).
- `T::name()`, a call of a static method through a type parameter, is accepted where a type
  is expected, as in the tail of a function that returns `i64`. It was `PACO-E0340`
  ([#845](https://github.com/pacolang/paco/issues/845)).
- An error in the place of `place += value` is reported once, not twice, and when the name
  isn't there the compiler no longer stops with an internal error
  ([#816](https://github.com/pacolang/paco/issues/816)).
- A `comptime` block has the type that its context expects: `const B: u64 = comptime { 3 + 4 };`
  was a type mismatch ([#805](https://github.com/pacolang/paco/issues/805)).
- A circular `use` is `PACO-E1013`, at the `use` that closes the cycle, with a note that
  follows it. It had no code and no place
  ([#856](https://github.com/pacolang/paco/issues/856)).
- `let x;` is a syntax error. `paco check` accepted it and `paco run` stopped with an internal
  error ([#736](https://github.com/pacolang/paco/issues/736)).
- A `use` that names no module is the diagnostic `PACO-E1012`, at the path of the import,
  and each such import of a file is reported. It had no code and no place, showed only the first
  one, and `--json` counted no error. `use stdlib;` crashed the compiler
  ([#838](https://github.com/pacolang/paco/issues/838)).
- A method of a block such as `methods<dim N> Holder<(Cells<N>, f32)>` gets the value of
  `N`. It got `-1` when `N` was only known at run time
  ([#796](https://github.com/pacolang/paco/issues/796)).
- A method of a block such as `methods Box<string>` can't be called on a `Box<i64>`
  (`PACO-E0314`). The call compiled and read the number as a string, or stopped the compiler
  when the block had a `const` parameter
  ([#817](https://github.com/pacolang/paco/issues/817)).
- An associated call finds the arguments of its type from those of the call.
  `Pair::flip(&a, &b)`, which returns a `Pair<B, A>`, had `A` and `B` the other way round,
  and one that returns another type crashed the compiler
  ([#797](https://github.com/pacolang/paco/issues/797)).
- A method of a number, `bool` or `char` that returns a borrow of `self` gives the address
  of the value it was called on, and no longer that of a copy that is gone
  ([#734](https://github.com/pacolang/paco/issues/734)).
- A source file that starts with a UTF-8 byte order mark, as some editors on Windows save
  it, compiles. `paco fmt` removes the mark. Anywhere else outside a string, a character
  literal or a comment it is still `PACO-E0100`, which now names it `U+FEFF`
  ([#839](https://github.com/pacolang/paco/issues/839)).
- `type Tangent = Gradient;` in a `struct` or an `enum` is an error when there is no type
  `Gradient`. The compiler stopped with an internal error, or said nothing
  ([#728](https://github.com/pacolang/paco/issues/728)).
- A value can be read while a generator from one of its `&self` methods is alive, as in
  `for x in reader.items() { print(reader.left); }`. It was `PACO-E0604`
  ([#815](https://github.com/pacolang/paco/issues/815)).
- `self = value` in a method that takes `&mut self` writes the value. It did nothing
  ([#735](https://github.com/pacolang/paco/issues/735)).
- `T::Nope` is an error (`PACO-E0349`) when no bound of `T` has an associated type `Nope`. The
  parameter took a value of any type ([#729](https://github.com/pacolang/paco/issues/729)).
- On Windows, a program could stop forever while it waited for a socket with no deadline, in
  an `accept`, a read or a write. The wait could be lost as it was being asked for
  ([#857](https://github.com/pacolang/paco/issues/857)).
- A limit on address space, such as `ulimit -v`, no longer gives an internal compiler
  error: `paco` says how much it needs, and a release build of it needs 128 MiB of stack
  in place of 1 GiB ([#748](https://github.com/pacolang/paco/issues/748)).
- The build cache stays near its limit of 1 GiB however many programs run in a day. It was
  checked once a day, and could fill the disk before that
  ([#712](https://github.com/pacolang/paco/issues/712)).
- `let names = if ready { load() } else { Vec::new() };` needs no type annotation: a branch
  that leaves the type of its value open takes it from another, in a `match` too
  ([#711](https://github.com/pacolang/paco/issues/711)).
- `time::SystemTime::now` gives the start of 1970 when the clock of the machine is set to
  an earlier date; it ended the program ([#749](https://github.com/pacolang/paco/issues/749)).
- `Vec<((i64, i64), i64)>` is accepted: a tuple that starts with a tuple was read as a
  constant dimension ([#705](https://github.com/pacolang/paco/issues/705)).
- Calling a method added with `methods f64` no longer crashes the compiler
  ([#706](https://github.com/pacolang/paco/issues/706)).
- `paco check` no longer takes twice as long for each method call or operator that a chain
  adds: one with 20 calls took 4 seconds
  ([#761](https://github.com/pacolang/paco/issues/761)).
- `&mut` takes a value made in place, as in `fill(&mut Vec::new())`. The error named a
  `place` that is not in the program
  ([#701](https://github.com/pacolang/paco/issues/701)).
- `cmp` and `sort()` put every NaN after infinity. A NaN could go first or last, depending on
  its sign, so a development build and a release build of one program could differ
  ([#718](https://github.com/pacolang/paco/issues/718)).
- A function that a `methods` block gives a primitive can be generic or return a type with
  arguments, such as `Option<char>`. It crashed the compiler
  ([#700](https://github.com/pacolang/paco/issues/700)).
- The gradient of a function that calls an operation with a `#[derivative]` works on a type
  with `Dyn` extents; it crashed the compiler
  ([#760](https://github.com/pacolang/paco/issues/760)).
- The methods that a gradient calls by itself (`pullback`, `zero_tangent`, `add`) get the
  value of a `dim` parameter of their type. They got `-1`
  ([#771](https://github.com/pacolang/paco/issues/771)).
- A number, or anything else that copies, that a loop over `1..=n`, `rev`, `enumerate` or
  another iterator gives can be used again after it went into a tuple or an array
  ([#696](https://github.com/pacolang/paco/issues/696)).
- A closure can build an empty collection for a generic function:
  `found.unwrap_or_else(|| Vec::new())`
  ([#697](https://github.com/pacolang/paco/issues/697)).
- A `Map` or a `Set` that gains and loses entries stays the size that its entries need. It
  doubled each time the slots of removed entries filled half of it
  ([#713](https://github.com/pacolang/paco/issues/713)).
- An unknown method in a chain is one error. The closures and fields that came after it
  were reported too ([#698](https://github.com/pacolang/paco/issues/698)).
- The backtrace of a panic in code that `#[derive]` made names the line of the derive in the
  standard library, not a line of the program that has nothing to do with it
  ([#647](https://github.com/pacolang/paco/issues/647)).
- Two projects can use two commits of the same tag or branch. The package cache has a
  directory for each commit, so `paco get` no longer succeeds with a commit that the build
  then rejects. Without a `paco.lock`, `paco get` asks the repository for the commit even if
  it has the module ([#719](https://github.com/pacolang/paco/issues/719)).
- An empty `Vec`, a `None` or an enum value kept in a variable first can be assigned to a
  field and passed to a generic function, as the same value written there can
  ([#686](https://github.com/pacolang/paco/issues/686)).
- A function can return what `filter` or `find` leaves, `names.iter().filter(|n| ..)
  .collect()`, with a closure that isn't `move`
  ([#687](https://github.com/pacolang/paco/issues/687)).
- A loop over a reference that a local holds, as in `if let Some(names) = found { for name
  in names { .. } }`, can keep the items after the local is gone: they borrow what the
  reference points to ([#679](https://github.com/pacolang/paco/issues/679)).
- A loop over `iter_mut` can keep its items in a `Vec`
  ([#680](https://github.com/pacolang/paco/issues/680)) and have another loop over its
  item: `for row in rows.iter_mut() { for cell in row.iter_mut() { .. } }`
  ([#683](https://github.com/pacolang/paco/issues/683)).
- A variable that is a reference can't be made to point, through a `&mut` to it, to a local
  that is dropped first, and a borrow of that variable can't outlive it. Both compiled, and
  the program read a value that was gone
  ([#692](https://github.com/pacolang/paco/issues/692)).
- A loop can keep a borrow of a field of its item, as in `kept.push(&person.name)`
  ([#693](https://github.com/pacolang/paco/issues/693)).
- A `&mut` can be stored through another one: `through.numbers = &mut other`
  ([#694](https://github.com/pacolang/paco/issues/694)).
- The error for a method of a `methods T: Trait` block that isn't what the trait declares
  says when it is `unsafe` or `comptime`
  ([#726](https://github.com/pacolang/paco/issues/726)).
- A trait's constant parameter takes a number, as a struct's does: `methods A: Sized<3>`
  and `T: Sized<3>` ([#725](https://github.com/pacolang/paco/issues/725)).
- A bound's arguments are checked: `T: Holds<Missing>` was accepted, and so was a number
  where the trait takes a type ([#727](https://github.com/pacolang/paco/issues/727)).
- A `match` or `select` arm whose body is a block ends with the block, as a statement
  does, so the next pattern may start with `(`, `[`, `-` or `&`. It was read as part of
  the body, a call for `(` ([#685](https://github.com/pacolang/paco/issues/685)).
- A struct that holds a borrow can lend a local to its methods, when its type has no room
  for a borrow of that local: a parser that borrows its source can fill a `Vec` of its
  caller ([#531](https://github.com/pacolang/paco/issues/531)).
- A generic function can change what it lent to a callback once the callback returns
  ([#643](https://github.com/pacolang/paco/issues/643)).
- A generic function that returns its type parameter can give the `Result` its caller
  expects ([#669](https://github.com/pacolang/paco/issues/669)).
- A `&mut` that an `if`, a `match` or a block gives as an argument or a receiver stays
  borrowed while the result of the call is used. Safe code could read freed memory
  ([#653](https://github.com/pacolang/paco/issues/653)).
- A type mismatch in an argument is reported at the argument, and not at the start of the
  call ([#630](https://github.com/pacolang/paco/issues/630)).
- `paco explain E0302` covers every type mismatch, and not only patterns. Indexing a `Map`
  suggests `get` or `insert`, and an array where a `Vec` is expected suggests `collect`
  ([#631](https://github.com/pacolang/paco/issues/631)).
- `&v` on an `Rc` or `Arc` is accepted where a `&T` is expected, as the guide says, and
  an argument that is a `&mut T` is accepted for a `&T` parameter
  ([#629](https://github.com/pacolang/paco/issues/629)).
- `tx.clone()` makes another sender of a channel, as the guide says. It was "method not
  found" ([#628](https://github.com/pacolang/paco/issues/628)).
- `paco build script` and `paco clean script`, with a source file that has no
  extension, refuse to run. They wrote the executable over the source and deleted it
  ([#616](https://github.com/pacolang/paco/issues/616)).
- `paco test` with a path that does not exist fails and names the path. It ran every
  test of the directory around it
  ([#617](https://github.com/pacolang/paco/issues/617)).

## [0.1.0-rc.1] - 2026-12-31

### Added

- `#[deprecated("why")]` and `#[deprecated(replace = "new_name")]` on a function, a
  method, a constant, a type or a trait make each use of it the lint `deprecated`
  (`PACO-L0005`), with the new name as a fix. `unstable = ["name"]` in `paco.mod`
  turns on an unstable feature; using one without it is `PACO-E1008`, and an unknown
  name is `PACO-E1009`. No feature is unstable yet
  ([#292](https://github.com/pacolang/paco/issues/292)).
- The release archives carry the license
  ([#483](https://github.com/pacolang/paco/issues/483)).
- `scope(|s| ..)` owns the tasks started in it and returns once they have ended.
  `s.spawn(|| ..)` starts a task that may borrow what is declared outside the scope,
  `s.limit(n)` bounds how many run at once, and `s.cancel()` and `s.deadline(d)` cancel
  them: a cancelled task unwinds where it next waits, running its drops. `join` then
  returns an error whose `is_cancelled()` is true, and `task::cancelled()` asks from
  inside ([#277](https://github.com/pacolang/paco/issues/277)).
- `PACO_BLOCKING_THREADS` caps the threads of `spawn_blocking`, 512 by default
  ([#277](https://github.com/pacolang/paco/issues/277)).
- A `#[repr(C)]` struct or union passes to and returns from C by value, in `extern`
  blocks, exported functions and C function pointers, on x86-64 and ARM Linux and macOS
  and on Windows ([#308](https://github.com/pacolang/paco/issues/308)).
- `#[repr(C)] union Name { a: u32, b: f32 }` declares a C union. Writing a field is
  safe, reading one needs `unsafe`, and anything a union can't hold is `PACO-E0376`
  ([#296](https://github.com/pacolang/paco/issues/296)).
- `[T; N]` is an array of `N` elements stored inline, with no heap allocation:
  `[1, 2, 3]`, `[0.0; 16]`, `[[f32; 4]; 4]`, and `[T; N]` over a const generic `N`.
  `&a` is accepted where a `&[]T` is expected, `for` iterates it, a constant index
  outside it is a compile error, and in a `#[repr(C)]` struct it is a C array
  ([#278](https://github.com/pacolang/paco/issues/278)).
- Lints for a discarded `Result` (`unhandled_result`), a method that takes `self`
  for nothing (`needless_move_self`), a constant string range that is always
  `None` (`string_byte_boundary`), an `unsafe` block without a reason
  (`needless_unsafe`) and arithmetic on the emulated `f16` and `bf16`
  (`emulated_float`). `#[allow(name)]` silences a lint in the item it is on, and
  `--deny-warnings` makes `paco check`, `build`, `run` and `test` fail on a warning
  ([#310](https://github.com/pacolang/paco/issues/310),
  [#478](https://github.com/pacolang/paco/issues/478)).
- `size_of<T>()`, `align_of<T>()` and `offset_of<T>(field)` are prelude functions
  known at compile time. `#[repr(align(N))]` raises the alignment of a struct or
  enum, on the stack and in `Box`, `Vec`, `Rc` and the like, and
  `#[repr(packed)]` removes a struct's padding. A bad `align` or `packed` is
  `PACO-E0373`, as is an unknown word in `#[repr]`, which was `PACO-E0375`; a
  borrow of a packed field that could be misaligned is `PACO-E0374`
  ([#279](https://github.com/pacolang/paco/issues/279)).
- Several tasks can `read` one `RwLock` at a time, and a waiting writer goes before
  the readers that arrive after it. A panic inside the `update` of a `Mutex` or
  `RwLock` poisons it: `read`, `update` and `replace` then panic, `set` recovers and
  `is_poisoned` tells ([#275](https://github.com/pacolang/paco/issues/275)).
- A stack overflow in a task prints `fatal: stack overflow in a task`
  with the stack's size and ends the process, where it used to die of a bare signal.
  `PACO_TASK_STACK=<bytes>` sets the size, 1 MiB by default. On Linux 6.13 and later
  a program can have more than about 32 000 tasks at a time
  ([#276](https://github.com/pacolang/paco/issues/276)).
- `value(args)` calls the `call` method of a value that is not a function, with
  any parameters ([#477](https://github.com/pacolang/paco/issues/477)).
- Integers have `wrapping_neg`, `saturating_neg`, `checked_neg` and
  `overflowing_neg`, and the `wrapping_*`, `checked_*` and `overflowing_*` forms
  of `shl` and `shr` ([#476](https://github.com/pacolang/paco/issues/476)).
- `stdlib::net` has time limits, TLS and a way to stop. `connect_timeout` bounds a
  connection and `Stream::set_deadline` what is done on it; `Listener::close` and
  `Stream::close` wake the tasks waiting on them; `listen_on` listens on one address;
  and `Stream::start_tls` makes a connection a TLS one, checking the server's
  certificate ([#513](https://github.com/pacolang/paco/issues/513)).
- Structs, enums and tuples can be `Map` keys and `Set` elements.
  `#[derive(Hash)]` hashes a type's fields, a tuple satisfies `Eq` and `Hash` when
  its elements do, `hash` can be called on every type that satisfies `Hash`,
  `Option` has `eq` and `hash`, and `Vec` has `hash`. A tuple as a key, or `==` on
  two tuples, used to crash the compiler
  ([#388](https://github.com/pacolang/paco/issues/388)).
- `eq` and `cmp` can be called on the primitives, `a.cmp(&b)`, and `cmp` on a
  `T: Ord` bound to one no longer crashes the compiler
  ([#391](https://github.com/pacolang/paco/issues/391)).
- `#[derive(Ord)]` orders a type by its fields in declaration order, and an enum
  by its variants first. `#[derive(Default)]` builds a struct from the default of
  each field, through the new prelude trait `Default`. `Option`, `Vec` and tuples
  satisfy `Ord` when their contents do, so `(a, b) < (c, d)` works
  ([#381](https://github.com/pacolang/paco/issues/381)).
- `Option`, `Result`, `Vec`, `Map`, `Set`, `Box` and tuples satisfy `Display` when
  their contents do, so `print` shows them and a type with such fields can derive
  `Display`. `#[derive(Debug)]` says to derive `Display`
  ([#381](https://github.com/pacolang/paco/issues/381)).
- Every iterator has `map`, `filter`, `take`, `skip`, `enumerate`, `zip` and `chain`,
  which are lazy and allocate nothing, and `collect`, `fold`, `count`, `last`, `nth`,
  `find`, `position`, `any`, `all`, `min` and `max`. The new prelude trait `FromIter`
  says what `collect` builds. Ranges and the iterators of `Vec` and slices have `rev`
  ([#163](https://github.com/pacolang/paco/issues/163)).
- A type inherits the default methods of a trait it satisfies, a method call can write
  its type arguments (`it.collect<Vec<i64>>()`), and a `where` clause can bound an
  associated type (`where I::Item: Ord`)
  ([#163](https://github.com/pacolang/paco/issues/163)).
- A tuple has `clone`, and satisfies `Clone`, when its elements do
  ([#392](https://github.com/pacolang/paco/issues/392)).
- `#[derive(..)]` works on a type with type parameters: each one is bounded by
  the derived trait, so `Pair<T>` has the derived `clone` when `T` has one
  ([#393](https://github.com/pacolang/paco/issues/393)).
- `stdlib::env` reads environment variables, the current directory, the path of
  the running program and the target's system and processor. `stdlib::path`
  joins paths and takes them apart by the target's rules
  ([#385](https://github.com/pacolang/paco/issues/385)).
- `stdlib::process` runs another program with `Command`, which passes its
  arguments as written, feeds its stdin, and captures its output or leaves it on
  the terminal ([#383](https://github.com/pacolang/paco/issues/383)).
- `stdlib::fs` reads and writes files as bytes, lists, creates and removes
  directories, renames, and tells a file's kind, size and date.
  `io::ErrorKind` has `NotADirectory` and `DirectoryNotEmpty`, which used to be
  `Other` ([#384](https://github.com/pacolang/paco/issues/384)).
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
- `==` and `!=` compare `Option<T>` and `Result<T, E>` values whose contents are
  `Eq`, so `#[derive(Eq)]` works on a type that holds one
  ([#374](https://github.com/pacolang/paco/issues/374)).
- `%` works on floats, at compile time and on both backends: the result is C
  `fmod`, and gradients flow through it. Integers have the `wrapping_`,
  `saturating_`, `checked_` and `overflowing_` forms of `div` and `rem`, and
  `bool as` integer is 0 or 1
  ([#301](https://github.com/pacolang/paco/issues/301)).
- `#[repr(C)]` gives a struct the target's C layout, and `#[repr(C)]` or an
  integer `#[repr]` makes an enum without payloads an integer that C can read,
  receive and return. Its variants may have values (`Red = 4`), and `as`
  converts it to its integer type. An invalid `#[repr]` is `PACO-E0375`; a
  pointer to a struct without `#[repr(C)]` in an `extern` signature is the
  warning `PACO-L0006`
  ([#295](https://github.com/pacolang/paco/issues/295)).
- In a struct literal, a bare field name is shorthand for the variable of the
  same name: `Linear { w, b }` is `Linear { w: w, b: b }`. `paco fmt` writes the
  shorthand wherever it applies
  ([#256](https://github.com/pacolang/paco/issues/256)).
- `&buf[a..b]` borrows a range of a `[]T`, or of a view of one, as a `&[]T`. A
  range that doesn't fit panics with its bounds and the length. `&[]T` is now a
  data pointer and a length in compiled code, not a pointer to its owner's
  ([#350](https://github.com/pacolang/paco/issues/350)).
- `io::write`, `io::write_bytes` and `io::write_err` write without adding a
  line break, and `io::flush` empties the buffer that `write` and `print` share.
  Each returns its error; a closed pipe is `ErrorKind::BrokenPipe`
  ([#379](https://github.com/pacolang/paco/issues/379)).
- `&mut buf[a..b]` borrows a range of a `[]T`, or of a `&mut []T`, as a
  `&mut []T`, under the same bounds rule
  ([#351](https://github.com/pacolang/paco/issues/351)).
- An enum variant can name its fields: `Rect { w: i64, h: i64 }` is built with
  `Shape::Rect { h: 2, w }` and matched with `Shape::Rect { w, .. }`. It used to
  crash the compiler. `VariantInfo` has a `named` field, and a `quote` template
  builds and matches such a variant
  ([#299](https://github.com/pacolang/paco/issues/299)).
- `#[derive(Display)]` works on an enum and shows the variant and its fields, and
  `print` accepts any struct or enum that has a `display`. A type without one is
  `PACO-E0314` instead of a compiler crash
  ([#299](https://github.com/pacolang/paco/issues/299)).
- `parse_uint`, `parse_int_radix` and `parse_uint_radix` (`stdlib::string`)
  read a `u64` and integers in any base from 2 to 36
  ([#380](https://github.com/pacolang/paco/issues/380)).
- `mem::replace` (`stdlib::mem`) and `Option::take` move a value out of a place
  that cannot be moved from, such as a field reached through `&mut`, without
  cloning it ([#271](https://github.com/pacolang/paco/issues/271)).
- `methods T: Trait<Args> { ... }` satisfies a trait explicitly. It is how a type
  converts from several error types (`methods AppError: From<IoError>`), supports
  several index types, satisfies two traits whose method names collide, and
  satisfies a trait for a type from another module. A bound can fix an associated
  type, `I: Iter<Item = i64>`, and an ambiguous call names its trait,
  `Trait<Args>::method(value)`
  ([#274](https://github.com/pacolang/paco/issues/274)).
- `Map` and `Set` have `clone`, so `#[derive(Clone)]` works on a struct that
  holds one. `Vec` has `extend`, `reverse` and `swap`, and a `Vec<string>` has
  `join` ([#382](https://github.com/pacolang/paco/issues/382)).
- `#[task_safe]` on a struct with a raw-pointer field promises that the foreign
  resource behind it may be used from any task (`PACO-E0380` elsewhere)
  ([#312](https://github.com/pacolang/paco/issues/312)).
- `Box<T>` owns one value on the heap, so a type can contain itself:
  `Add(Box<Expr>, Box<Expr>)`. `&Box<T>` is accepted as `&T`, fields and methods
  see through the box, and `*b` moves the value out. `Box<dyn Trait>`,
  `Rc<dyn Trait>` and `Arc<dyn Trait>` own a value behind a trait, as in
  `Vec<Box<dyn Shape>>`, and the `Box` and `Arc` forms cross into tasks
  ([#272](https://github.com/pacolang/paco/issues/272)).
- `\0` (NUL) and `\u{...}` (one to six hexadecimal digits) are escapes in string
  and `char` literals ([#376](https://github.com/pacolang/paco/issues/376)).
- Different fields of one value can be used at the same time:
  `for x in &self.a { self.b.push(*x); }` compiles. Borrow errors name the field,
  `self.b`, instead of the variable
  ([#387](https://github.com/pacolang/paco/issues/387)).
- `select` waits. Without a `default` arm it suspends the task until a channel is
  ready, or until a `timeout(duration)` arm's time has passed; both crashed the
  compiler. `r = tx.send(value) => ..` is an arm too, and `value` moves only if it
  runs ([#298](https://github.com/pacolang/paco/issues/298)).
- `paco guide` prints how to write Paco, and `paco guide <topic>` one of its twelve
  topics. The text is part of the compiler, so it describes the version you have
  and needs no network. `paco new` also writes an `AGENTS.md` that sends a coding
  agent to it ([#434](https://github.com/pacolang/paco/issues/434)).

### Changed

- **Breaking:** `stdlib::numerics`, `stdlib::math` and `stdlib::blas` are the libraries
  `github.com/pacolang/tensor`, `github.com/pacolang/math` and `github.com/pacolang/blas`,
  and no longer ship with paco. The old import is an error that names the new one
  (`PACO-E0901`, `PACO-E0902`), and `paco fix` rewrites a project that has it
  ([#480](https://github.com/pacolang/paco/issues/480)).
- The spec says what a release may change, and how the changelog announces it (§13,
  [#292](https://github.com/pacolang/paco/issues/292)).
- **Breaking:** when `main` returns, the program waits for the tasks still running, where
  it used to end them without running their drops. `env::exit` still ends at once
  ([#277](https://github.com/pacolang/paco/issues/277)).
- **Breaking:** `join` takes the handle by value, so a second `join` is `PACO-E0501`
  ([#277](https://github.com/pacolang/paco/issues/277)).
- **Breaking:** a channel with a capacity below 1 is `PACO-E0372` for a constant and a
  panic otherwise. It used to become a capacity of 1
  ([#277](https://github.com/pacolang/paco/issues/277)).
- An `iter fn` compiles to a state machine. A generator is one heap block, with no 1 MiB
  stack and no context switch at each `yield`. One that yields a borrow of its own
  locals, or of what it reaches through a `&mut`, is now a `LendingGenerator<T>`: `for`
  and `next` drive it, and it is not an `Iter` (`PACO-E0340`). Keeping an item past the
  following `next` read freed memory, and is `PACO-E0604`
  ([#309](https://github.com/pacolang/paco/issues/309)).
- **Breaking:** a `&string` is a view of the bytes, 16 bytes in size, and the methods
  of `string` that give a part of it no longer copy. `get` takes a range,
  `s.get(0..3)`, and returns `Option<&string>`; `trim`, `trim_start` and `trim_end`
  return `&string`; `split` and `lines` return iterators of `&string` in place of a
  `Vec<string>`; `as_bytes` returns `&[]u8`, and the new `to_bytes` copies. Add
  `.clone()` where a `string` is needed and `.collect<Vec<&string>>()` where the parts
  are indexed ([#311](https://github.com/pacolang/paco/issues/311)).
- `+`, `==` and the orderings accept a `string` and a `&string` on either side
  ([#311](https://github.com/pacolang/paco/issues/311)).
- What the header of a `for` creates lives until the loop ends:
  `for x in make().iter()` was `PACO-E0601`
  ([#311](https://github.com/pacolang/paco/issues/311)).
- A method's result also borrows each parameter that has the lifetime of `self`, as
  in `fn split<'a>(&'a self, sep: &'a string) -> SplitIter`
  ([#311](https://github.com/pacolang/paco/issues/311)).
- **Breaking:** A `pub` function, method or field whose type mentions a private type is
  `PACO-E0377`, and an `#[allow]` that doesn't name a lint is `PACO-E0378`
  ([#310](https://github.com/pacolang/paco/issues/310)).
- `paco build --release` drops the symbol table and the runtime's debug
  information: a one-line program on x86-64 Linux goes from 5.2 MB to 0.9 MB.
  `--symbols` keeps the symbol table, for profilers and debuggers
  ([#437](https://github.com/pacolang/paco/issues/437)).
- **Breaking:** A dependency that uses `extern` or `unsafe` is the error `PACO-E1010` until the
  project lists it in the new `ffi` field of `paco.mod`. `paco fix` adds the entry
  with the `blas` dependency
  ([#367](https://github.com/pacolang/paco/issues/367)).
- A task that waits for a `Mutex` or `RwLock` is suspended and leaves its worker to
  other tasks, where it used to spin, so blocking inside `read` or `update` no longer
  wastes a processor. `Rc`, `Cell` and `RefCell` take no lock and use no atomic
  operation ([#275](https://github.com/pacolang/paco/issues/275)).
- A Linux program no longer contains the functions it never calls, nor the parts of
  the runtime only they use. The distribution has `THIRD-PARTY-NOTICES.txt`, the
  licenses of what the runtime links into a program
  ([#513](https://github.com/pacolang/paco/issues/513)).
- `paco test` keeps the binary of each test file in the build cache, so a file
  whose sources didn't change isn't compiled again. Its tests always run. A file
  with many tests also compiles faster: 200 tests went from 18.9 to 3.6 seconds
  ([#456](https://github.com/pacolang/paco/issues/456)).
- `paco fix` declares `tensor`, `math` and `blas` at `v0.1.0-rc.1`: the first tag
  of an official library is a release candidate
  ([#455](https://github.com/pacolang/paco/issues/455)).
- **Breaking:** a type satisfies a trait by the trait's full signatures, not by
  method names. Methods that another module adds, or that are less visible than a
  `pub` type, no longer count; `Copy`, `Numeric` and `Float` are computed by the
  compiler; a trait with no required method needs a block; and a reference
  satisfies a trait only where spec §6 says so (`PACO-E0340`).
- **Breaking:** `From`, `Into`, `Index` and `IndexMut` are satisfied only by a
  `methods T: Trait<Args>` block. Move `fn from(e: IoError) -> Self` out of the
  type and into `methods AppError: From<IoError> { ... }`; `?` reports a missing
  one as `PACO-E0324`. `v[i] = x` calls `index_mut`, where it used to call
  `index`. New codes: `PACO-E0367`, `PACO-E0368` and `PACO-E0369`
  ([#274](https://github.com/pacolang/paco/issues/274)).
- **Breaking:** An unknown escape in a string or `char` literal, such as `"\q"` or `"\'"`, is
  `PACO-E0105`. It used to lose its backslash and compile
  ([#376](https://github.com/pacolang/paco/issues/376)).
- **Breaking:** Reading a field that a live `&mut` borrows, or that a method's `&mut` result
  may point to, is `PACO-E0604`
  ([#387](https://github.com/pacolang/paco/issues/387)).
- **Breaking:** `--json` replaces `--format`, and every command except `paco run`
  has it. The output is JSON Lines with a header, a final `result` object and a
  `type` in every object. Diagnostics carry the end of their span and byte
  offsets, and locations of secondary labels are in `labels`, apart from `notes`
  ([#303](https://github.com/pacolang/paco/issues/303)).
- `paco test` runs each test in a process of its own, so one that ends the process
  doesn't fail the others, and shows what a failing test printed
  ([#303](https://github.com/pacolang/paco/issues/303)).
- Columns in diagnostics and panics count bytes, not characters
  ([#303](https://github.com/pacolang/paco/issues/303)).
- **Breaking:** A module can call the methods another module adds to a type only when it
  imports that module, directly or through another import. It used to be enough
  for any module of the program to import it
  ([#366](https://github.com/pacolang/paco/issues/366)).
- **Breaking:** A `&mut []T` changes elements and never replaces the buffer. `*r = other` with
  `r: &mut []T` is `PACO-E0307`, and so are a call of a generic function that
  assigns through a `&mut T` with `T = []X`, such as `mem::replace`, and
  `rows[0] = other` on a `Vec<[]T>`. Assign to the owner, or call `Vec::set`
  ([#351](https://github.com/pacolang/paco/issues/351)).
- **Breaking:** A closure borrows what it captures instead of copying it, so it can change a
  captured variable and never allocates. `move |x| ..` captures by value and has
  the new type `move fn(..) -> ..`, which can be returned, stored past its block,
  cloned and handed to a task; `fn(..) -> ..` cannot (`PACO-E0602`,
  `PACO-E0505`). A closure that is returned or passed to `spawn_blocking` needs
  `move`, a function value is moved when it is passed or assigned, and calling a
  `fn` value through `&` is `PACO-E0608`. `move` is a keyword. `PACO-E0381` is
  retired ([#273](https://github.com/pacolang/paco/issues/273)).
- **Breaking:** `Rc`, `Arc` and the cells lend their value instead of copying it. `Rc::get` and
  `Arc::get` return `&T`, and methods and fields see through the handle:
  `names.len()`, `user.name`. `RefCell`, `Mutex` and `RwLock` have
  `read(|v| ..)`, `update(|v| ..)`, `set` and `replace`; their `get`, `lock` and
  `write` are gone, so `m.lock()` becomes `m.read(|v| *v)` or
  `m.read(|v| v.clone())`. `Cell<T>` needs `T: Copy` (`PACO-E0340`), no cell holds
  a borrow or a `fn(..)` (`PACO-E0602`), and a `RefCell` used in conflict with
  itself panics with `` `RefCell` is already borrowed ``. A panic inside
  `read` or `update` gives the access back
  ([#307](https://github.com/pacolang/paco/issues/307)).
- **Breaking:** `MIN / -1` yields `MIN` in release builds, like every other overflow; it still
  panics in debug. Integer to float rounds once, so `i64 as f32` is the nearest
  `f32`. Only a `u8` converts to `char` with `as`; another number is
  `PACO-E0330`. The spec now defines division, remainder and `as`
  ([#301](https://github.com/pacolang/paco/issues/301)).
- **Breaking:** An `Rc`, `Cell`, `RefCell`, stored closure, generator or bare raw pointer can
  no longer cross into another task, in a `spawn` argument, a capture, a channel
  or a task's result (`PACO-E0505`). A generic function that spawns is checked at
  each call that instantiates it. Use `Arc` and `Mutex`. A `spawn { }` block can no
  longer capture `&self`
  ([#312](https://github.com/pacolang/paco/issues/312)).
- **Breaking:** `for` has three forms: `for x in &c` calls `iter` and binds `&T`,
  `for x in &mut c` calls `iter_mut` and binds `&mut T`, and `for x in c` calls
  `into_iter`, binds `T` and consumes `c`. It used to copy every element twice.
  `Vec::get`, `Vec::last` and `Map::get` return a borrow; `first`, `get_mut`,
  `iter_mut`, `into_iter`, `keys`, `values` and `values_mut` are new
  ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** A `match` that looks inside a borrow binds each payload to a borrow, `&P`
  through `&E` and `&mut P` through `&mut E`, instead of copying it, and keeps
  the matched value borrowed while the names are used. A `match` on a place that
  can't be moved from (`self.field` behind a borrow, `v[i]`, a captured value)
  borrows it too. Code that used a payload as a value now reads it with `*n` or
  copies it with `.clone()`. `==` on two borrows of a primitive compares the
  values ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** The compiler no longer clones behind the program's back. Taking a non-`Copy`
  value out of `*r`, `r.field`, `v[i]`, a borrowed `self`, a closure's capture or
  an `&x` pattern is `PACO-E0504`, including in a function's or closure's last
  expression, where it used to copy; write `.clone()` or borrow. Taking a field
  out of a temporary whose type has a `drop` is `PACO-E0503`. A `match` arm with a
  guard or an or-pattern moves what it binds and gives it back when the guard is
  false ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** An iterator whose items borrow the iterator itself no longer satisfies the
  bound `Iter` (`PACO-E0340`); drive it with `for` or by calling `next`.
  `#[builtin(detached)]`, which turns that analysis off, is reserved for the
  standard library (`PACO-E0382`)
  ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** `Eq::eq` and `Ord::cmp` take `other: &Self`. A non-`Copy` type whose method
  takes `other` by value no longer satisfies the bound (`PACO-E0340`). A
  parameter bounded by `Numeric` or `Float` is `Copy`
  ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** `let b = a;` moves a `&mut` binding; passing it to a call or calling a method
  on it reborrows it. A call that takes a `&mut` to something that can hold a
  borrow keeps the borrows in its other arguments alive with it, so storing a
  borrow of a shorter-lived local is `PACO-E0602`
  ([#271](https://github.com/pacolang/paco/issues/271)).
- `paco explain` links the governing RFC in `pacolang/rfcs` instead of a file
  that no longer exists
  ([#304](https://github.com/pacolang/paco/issues/304)).
- One `Copy` predicate in `paco-types` now decides for the type checker, MIR
  and the borrow checker. An `extern "C"` function pointer is `Copy`.
  `Option<T>` and `Result<T, E>` derive `Copy` and are copied when their
  contents are, so `Option<i64>` no longer moves
  ([#271](https://github.com/pacolang/paco/issues/271)).
- **Breaking:** `int`, `uint` and `byte` are no longer type names. `int` and `uint` still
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
- **Breaking:** A `select` arm binds the `Result` of its operation: `v = rx.recv() => ..` gives a
  `Result<T, RecvError>` where it gave the bare value, since a closed channel makes
  the arm ready too. When several arms are ready, one is picked at random instead
  of the first, and arms of different types are `PACO-E0304`
  ([#298](https://github.com/pacolang/paco/issues/298)).

### Fixed

- `Matrix<C, R>::new()` inside `Matrix<R, C>`, and any other call of an associated
  function on the type being defined, uses the parameters it is written with and not
  the type's own ([#610](https://github.com/pacolang/paco/issues/610)).
- `let (a, b) = channel(..)` calls the program's own `channel`, a function or a
  variable, when it has one. It used to crash the compiler
  ([#556](https://github.com/pacolang/paco/issues/556)).
- `paco test tests` and `paco test tests/x_test.paco` compile the test as
  `paco test` does from the project's directory, so its `use` paths resolve, and a
  file name with no directory works
  ([#560](https://github.com/pacolang/paco/issues/560)).
- The note of `PACO-E1006` writes the path with the separators the `use` has, `/` for a
  directory of the project
  ([#548](https://github.com/pacolang/paco/issues/548)).
- `methods &T: Trait` is `PACO-E0368`, as documented, and no longer `PACO-E0310`
  ([#559](https://github.com/pacolang/paco/issues/559)).
- On Windows, a stack overflow in a task that `main` started always prints its
  message. On some processors the program ended without it
  ([#581](https://github.com/pacolang/paco/issues/581)).
- The items of a generic iterator are copied when their type is `Copy`
  (`I: Iter<Item = i64>`). A `for` over one counted its variable as moved after
  one use
  ([#546](https://github.com/pacolang/paco/issues/546)).
- Float literals take an exponent: `1.0e9`, `2.5e-3`, `1e-6`. One too large for
  its type is `PACO-E0329`, where it was infinity
  ([#547](https://github.com/pacolang/paco/issues/547)).
- Generic arguments after `dyn` (`&dyn Source<i64>`) are read, and reported as
  `PACO-E0362` like the trait without them. They were a parse error
  ([#549](https://github.com/pacolang/paco/issues/549)).
- A program can declare its own `print` or `spawn_blocking`, as any other name of
  the prelude: the call checked against the prelude's, and could run it. One with
  the name of a function the compiler uses inside, such as `int_to_string`,
  crashed it
  ([#557](https://github.com/pacolang/paco/issues/557)).
- A `match` whose integer or `char` ranges hold every value of the type, such as
  `0..=127` and `128..=255` on a `u8`, needs no `_` arm. One that leaves a few
  values out names them, and an arm that earlier ones cover together is reported
  ([#558](https://github.com/pacolang/paco/issues/558)).
- A borrow is no longer lost when the program has a type with the name of a type
  parameter of the standard library or of another module, such as `struct T`: the
  program compiled and read freed memory. A type parameter with the name of a type of
  its own module is `PACO-E0317`
  ([#563](https://github.com/pacolang/paco/issues/563)).
- Calling a struct, an enum or a constant is `PACO-E0302` at the call, and no longer
  crashes the compiler ([#567](https://github.com/pacolang/paco/issues/567)).
- `paco fmt` keeps the attributes of a constant, which it used to delete
  ([#292](https://github.com/pacolang/paco/issues/292)).
- The borrow checker follows what an imported function (`text::first(&line)`), a
  method called through `&dyn Trait` and a value of another module's type borrow. A
  program could return any of them after the owner was freed. Calling a method of a
  string literal, as in `"abc".chars()`, borrows for as long as the program runs
  ([#555](https://github.com/pacolang/paco/issues/555)).
- A `Copy` field of an element (`self.entries[0].id`) can be returned, passed or
  stored. It was rejected as a move when its type was a struct
  ([#550](https://github.com/pacolang/paco/issues/550)).
- `break value` gives a `loop` its value, as the grammar says: `let n = loop { break 5; };`
  ([#519](https://github.com/pacolang/paco/issues/519)).
- A `break` or `continue` inside `spawn` or `comptime` that has no loop of its own is
  `PACO-E0308`, also when there is a loop outside.
- A dependency can have more than one file: those of its `src/` that declare the same
  module as the main one were ignored ([#564](https://github.com/pacolang/paco/issues/564)).
- Reading a `pub` field of an imported struct that also has a field of a private type is
  no longer `PACO-E0306` ([#569](https://github.com/pacolang/paco/issues/569)).
- A `()` argument, as in `result.unwrap_or(())`, no longer crashes the compiler
  ([#565](https://github.com/pacolang/paco/issues/565)).
- `needless_move_self` no longer warns about a method that passes `self` to another that
  takes it by value ([#566](https://github.com/pacolang/paco/issues/566)).
- A borrow that a method takes out of a string literal, as in
  `"ThuFriSat".get(3..6).unwrap_or(&"")`, read freed memory
  ([#574](https://github.com/pacolang/paco/issues/574)).
- A value of a type that an imported module declares, such as `string::CharsIter`,
  could outlive what it borrows
  ([#555](https://github.com/pacolang/paco/issues/555)).
- `panic` takes at most one argument and shows it as `print` does, so
  `panic(err)` works with a struct, an enum, a tuple or a collection. It crashed
  the compiler, and a second argument was lost
  ([#575](https://github.com/pacolang/paco/issues/575)).
- Deep nesting is an error instead of a crash: more than 256 brackets, blocks,
  prefix operators, types or patterns inside one another, or more than 1024 links in
  one chain of operators, calls or `else if`, is `PACO-E0117`
  ([#306](https://github.com/pacolang/paco/issues/306)).
- A block whose value is a borrow that one of its statements stored, as in
  `{ let mut w = Vec::new(); w.push(&v); w[0] }`, lost it, so a program could read a
  value that was changed or freed under the borrow
  ([#580](https://github.com/pacolang/paco/issues/580)).
- A task lets go of everything it holds, its stack included, before `join` returns.
  A program that ended right after could be reported by a leak checker
  ([#520](https://github.com/pacolang/paco/issues/520)).
- An `iter fn` can be a method, with or without `self`, and can be generic, as in
  `iter fn each(&self) -> &T`. The first had the type of one item, and both crashed the
  compiler ([#514](https://github.com/pacolang/paco/issues/514)).
- A borrow of a value that no variable owns, such as `&(a + b)`, `&7` or
  `&(x as f64)`, is an error (`PACO-E0601`) when it is kept past its
  statement. It compiled, and read freed memory. `&"text"`, or a borrow of a
  constant string, is now valid for as long as the program runs
  ([#553](https://github.com/pacolang/paco/issues/553)).
- `panic(..)`, `return`, `break` and `continue` are accepted where a value of any type
  is expected: a `let` with a type, an argument, a field, an assignment, a tuple's
  element ([#524](https://github.com/pacolang/paco/issues/524)). Printing or borrowing
  one, or giving it to `panic` or `match`, no longer crashes the compiler
  ([#529](https://github.com/pacolang/paco/issues/529)).
- Assigning to a function, a constant, a type or an enum variant is `PACO-E0307`. It
  crashed the compiler ([#527](https://github.com/pacolang/paco/issues/527)).
- A second function with the same name, or one with a constant's name, is
  `PACO-E0317`. It was ignored
  ([#528](https://github.com/pacolang/paco/issues/528)).
- A trailing comma is accepted in struct literals, tuple types and patterns, enum
  variants and type arguments, as it was in calls, and `paco fmt` drops it from type
  arguments ([#517](https://github.com/pacolang/paco/issues/517)).
- `return` with no value can be the body of a `match` arm that another follows
  ([#518](https://github.com/pacolang/paco/issues/518)).
- Every splice `#(..)` outside a `quote` is `PACO-E0365`. Only one in a pattern was;
  the others crashed the compiler, were ignored, or got an error about something else
  ([#530](https://github.com/pacolang/paco/issues/530)).
- `return` and `?` in a closure follow the type it returns. `?` was always rejected,
  `return None` crashed the compiler, and a `return` of another type was accepted and
  read as the wrong one ([#537](https://github.com/pacolang/paco/issues/537)).
- A `channel<()>`, and a borrow of any `()`, no longer crash the compiler
  ([#512](https://github.com/pacolang/paco/issues/512)).
- In a generic function, a value of its type parameter is no longer accepted as
  any other type in a call or a struct literal, where a string could run as an
  integer
  ([#552](https://github.com/pacolang/paco/issues/552)).
- Two empty collections in one struct literal, tuple or call each take a type of
  their own from later uses. They were given the same one
  ([#509](https://github.com/pacolang/paco/issues/509)).
- A module bound to another name (`use n as q`) works everywhere its own name
  does: a call through it crashed the compiler. Two modules with the same name in
  different directories are different modules, where the second one used to be
  taken for the first, and binding one name to two modules is `PACO-E1006`
  ([#370](https://github.com/pacolang/paco/issues/370),
  [#419](https://github.com/pacolang/paco/issues/419)).
- A method that a module adds to another module's type (`methods shapes::Sq { .. }`)
  or to one of the prelude's can be called from a third module. The call used to
  crash the compiler ([#461](https://github.com/pacolang/paco/issues/461)). When
  two imported modules add the same method to one type, calling it is
  `PACO-E0369` ([#466](https://github.com/pacolang/paco/issues/466)).
- `let x = None;` takes its type from a later use, an assignment included, as
  `Vec::new()` does, and is `PACO-E0360` when nothing decides it. It crashed the
  compiler, and `let mut x = None; x = Some(1);` was rejected
  ([#394](https://github.com/pacolang/paco/issues/394)).
- A value whose type nothing decides is `PACO-E0360` wherever it is, as in `None;`,
  `f(None)` or `Vec::new().len()`, and a call that returns nothing can be borrowed.
  Both crashed the compiler ([#534](https://github.com/pacolang/paco/issues/534)).
- `TaskPanic`, `SendError` and `RecvError` can be printed, so `print(h.join())`
  works. Printing an `Option`, a `Result` or a collection of something without
  `display` is `PACO-E0340`; both crashed the compiler
  ([#481](https://github.com/pacolang/paco/issues/481)).
- A generic function can be called with a callback that never returns
  ([#406](https://github.com/pacolang/paco/issues/406)).
- A `match` whose first arm takes any value builds in release for every type
  ([#493](https://github.com/pacolang/paco/issues/493)).
- A value whose `drop` method can reach what it borrows keeps the borrow until it
  is dropped. A local could be read, changed or moved before that, and the `drop`
  then changed the value that had been read or read one that was gone. It is
  `PACO-E0604`, `PACO-E0606` or `PACO-E0607`, and `PACO-E0602` when the borrowed
  local is dropped first
  ([#403](https://github.com/pacolang/paco/issues/403)).
- A closure can't change what an earlier call of it left borrowed: the next call
  read freed memory. It is `PACO-E0604`
  ([#402](https://github.com/pacolang/paco/issues/402)).
- `self` of a `#[derive(Copy)]` type, put in a tuple, a variant or a `Box` by a
  method that takes `&self`, is the value and not its address
  ([#390](https://github.com/pacolang/paco/issues/390)).
- A generator keeps what its `iter fn` was given borrowed until it is dropped or
  consumed. Its type showed no borrow, so a function could return one that reads
  a local, or change a variable that the generator still used
  ([#485](https://github.com/pacolang/paco/issues/485)).
- A borrow through a borrowed local or a call's result is of what they point to:
  `let inner = self.inner(); &inner.items` and `&self.inner().items` can be
  returned, and `self.inner_mut().items.push(x)` works
  ([#441](https://github.com/pacolang/paco/issues/441)).
- A borrow read out of a field, an element or a call's result keeps what it points
  to borrowed. It could be changed or freed while the copy was in use. A `mut`
  variable no longer gives write access through a shared borrow it holds
  (`PACO-E0307`) ([#526](https://github.com/pacolang/paco/issues/526)).
- `paco check` on a file with a `#[bench]` function no longer says that `Bencher` is
  not supported ([#434](https://github.com/pacolang/paco/issues/434)).
- `paco fix` no longer prints a debug line for every call to a method named `add`,
  `sub` or `mul` ([#365](https://github.com/pacolang/paco/issues/365)).
- A literal or a call of a type whose parameter has the same name as one of the
  function around it no longer mixes the two up: with `Row<const N: i64>`, a
  function returning `Row<N + 1>` was told it returned `Row<N + 2>`
  ([#475](https://github.com/pacolang/paco/issues/475)).
- A constant inside a `struct`, `enum` or `methods` block can be read, as
  `Type::NAME` or `Self::NAME` ([#473](https://github.com/pacolang/paco/issues/473)).
- A `pub const` can be read from another module, as `module::NAME` or
  `module::Type::NAME`. An initialiser can call a `comptime fn` directly and name a
  constant declared further down; one that depends on itself is the new
  `PACO-E0383`, and one that panics, such as `1 / 0`, stops the build with
  `PACO-E0350` instead of the program ([#502](https://github.com/pacolang/paco/issues/502)).
- `Self` works in the body of a method: as a type, in a literal, in a path and in
  a pattern ([#503](https://github.com/pacolang/paco/issues/503)).
- The `comptime` block that initialises a `const` can declare locals with `let`,
  `for` and `match`, and is checked for moves and borrows like a function body. A
  `let` in one used to be a name error or crash the compiler
  ([#474](https://github.com/pacolang/paco/issues/474)).
- Slices (`[]T`, `&[]T` and `&mut []T`) have `as_ptr()` and `as_mut_ptr()`,
  returning `*const T` and `*mut T` as spec §18 shows; `as_mut_ptr()` requires a
  mutable receiver and counts as a mutable borrow
  ([#377](https://github.com/pacolang/paco/issues/377)).
- A method that takes `&self` and other borrows can return a borrow: it follows
  `self` unless a lifetime says otherwise, and `&'a self` can be written. The body
  is now held to its signature, where it could return a borrow of another
  parameter and the caller would free it too soon (`PACO-E0603`)
  ([#442](https://github.com/pacolang/paco/issues/442)).
- What `?`, `unsafe { .. }`, `select` and an overloaded operator give keeps what it
  borrows borrowed, and a `Copy` value taken apart from one, as in
  `let (a, b) = f()?;`, is not moved by its first use
  ([#532](https://github.com/pacolang/paco/issues/532)).
- A closure that names `self` in a method taking `&self` or `&mut self` reads and
  changes the value itself. It read unrelated memory and lost every change to a field.
  A `&mut` variable that a closure captures can also be used outside the closure,
  before or after it: those changes were lost too
  ([#504](https://github.com/pacolang/paco/issues/504)).
- `*counts.get_or_insert(word, 0) += 1` is accepted: the move of `word` was counted
  twice. `*f(x) += value` calls `f` once when the operator is a type's own `add`;
  it called it twice. In `*f(&mut v) = value`, `value` can't change `v`, which is
  `PACO-E0604`: the assignment could write to freed memory
  ([#505](https://github.com/pacolang/paco/issues/505)).
- A named argument with a name other than its parameter's is `PACO-E0384`. The name
  was ignored, so `sub(b: 1, a: 5)` was `sub(1, 5)`
  ([#506](https://github.com/pacolang/paco/issues/506)).
- A slice satisfies `Display` when its elements do, and shows itself as a `Vec` does.
  Printing one crashed the compiler, as did printing a function, `()` or a raw
  pointer, which are `PACO-E0340`
  ([#507](https://github.com/pacolang/paco/issues/507)).
- A generic function can call a trait's method on a type that the program imports
  from another module: cloning a `Vec` or an `Option` of one, or passing it to a
  `T: Clone` function, crashed the compiler
  ([#516](https://github.com/pacolang/paco/issues/516)).
- An argument of a call to a closure or a function value takes the type of its
  parameter, as an argument of a `fn` does: `f(1)` works for a `u8`, and `f(None)`,
  `f(Vec::new())` and trait objects work too
  ([#395](https://github.com/pacolang/paco/issues/395)).
- `Vec::new()` returned from a function that returns an `Option` is
  `PACO-E0302`. A value whose type was not settled yet passed as any return type
  ([#522](https://github.com/pacolang/paco/issues/522)).
- Code after a `return`, `break`, `continue` or a call that never returns is
  checked like the rest. It was not checked at all, and a block whose final value
  came after a `return`, or a `for` whose body always leaves the loop, crashed the
  compiler
  ([#510](https://github.com/pacolang/paco/issues/510)).
- `#[derive(..)]` works on the types of every module of a program. In an imported
  module it generated nothing and said nothing
  ([#412](https://github.com/pacolang/paco/issues/412)).
- A program can declare a type with the name of a prelude type, such as `Range`,
  `Map` or `Mutex`, as the specification says. It crashed the compiler or was
  reported as a mistake in the declaration
  ([#523](https://github.com/pacolang/paco/issues/523)).
- A struct literal inside parentheses, brackets or braces parses in the header of
  `if`, `while`, `for` and `match`, as in `if f(S { n: 1 }) == 1 {` and
  `match (S { n: 1 }) {`, and anywhere in a `match` guard
  ([#484](https://github.com/pacolang/paco/issues/484)).
- `?` works on an `Option`: it takes the value out of `Some` and returns `None`
  from a function that returns an `Option`. It was only accepted on a `Result`
  ([#472](https://github.com/pacolang/paco/issues/472)).
- A file in a subdirectory of a project, such as `src/main.paco`, can import the
  dependencies that `paco.mod` declares. `paco check`, `run` and `build` only
  looked for `paco.mod` next to the file
  ([#454](https://github.com/pacolang/paco/issues/454)).
- A `&T` passed to another module's `&dyn Trait` parameter becomes one instead
  of crashing the program, and an argument that can't is an error: the parameter
  accepted any value. A trait's signature may name a trait declared after it
  ([#397](https://github.com/pacolang/paco/issues/397)).
- `display` works on every integer and float type: `#[derive(Display)]` on a
  struct with an `i32` or `f32` field, or `t.display()` with `T: Display` bound to
  one, was an error. `fields_of` and `variants_of` give a field's type when it has
  type arguments or is a tuple, where they gave `unknown`. `paco fmt` writes
  `methods<T> Vec<T>` without a space after `methods`
  ([#381](https://github.com/pacolang/paco/issues/381)).
- A borrow passes the expected type on to its operand, and a bare `None` takes
  the type its context expects: `f(&None)`, `f(&(None, true))` and
  `v.contains(&Vec::new())` no longer crash the compiler, and `&2` is a `&u8`
  where one is expected
  ([#375](https://github.com/pacolang/paco/issues/375)).
- Printing an `Option<&i64>`, or calling `display` on a number behind two borrows,
  no longer crashes the program ([#163](https://github.com/pacolang/paco/issues/163)).
- A value built from an iterator's borrows by a generic function keeps them, so the
  source cannot be changed while the value is used
  ([#163](https://github.com/pacolang/paco/issues/163)).
- A field may have the type `I::Item`: `Option<I::Item>` in a struct, an enum or
  under a pattern crashed the compiler. A value of another type in such a field,
  as in `Holder { inner: 1..3, last: Some("a") }`, is `PACO-E0302`; the program
  used to read it as an `i64`. The bounds a struct or enum puts on its parameters
  are checked when a value is built, and an enum's also where its type is written
  (`PACO-E0340`): `Box { v: x }` in a generic function needs the function's `T` to
  have the bounds of `Box`'s. An iterator that keeps its next `I::Item` in a field has `Iter`'s
  methods ([#462](https://github.com/pacolang/paco/issues/462)).
- `self` in a tuple is the borrow the method declares, so `match (self, other)`
  binds borrows on both sides instead of the values inside `self`
  ([#378](https://github.com/pacolang/paco/issues/378)).
- `env::args` gives an argument with letters outside ASCII as UTF-8 on Windows. It
  used to come in the system's code page, which is not a valid `string`
  ([#383](https://github.com/pacolang/paco/issues/383)).
- A field of an imported struct or enum keeps its type's module, so
  `geo::make().inner.ok()` works when `geo` declares both types. It crashed the
  compiler, and passing the field where `&geo::Inner` is expected was
  `PACO-E0302` ([#428](https://github.com/pacolang/paco/issues/428)).
- The `drop` of a struct or enum runs in every module, not only in the one that
  declares the type, and the `drop` of a generic type runs at all: neither ran
  before, and nothing said so
  ([#396](https://github.com/pacolang/paco/issues/396)).
- A borrow that a loop leaves in an outer variable is live in the next
  iteration, and one assigned inside a block stays live after it. Changing the
  borrowed value there compiled and read freed memory. A `&mut self` method can
  no longer store a borrow of one of its fields in another (`PACO-E0602`)
  ([#387](https://github.com/pacolang/paco/issues/387)).
- What a call returns keeps the `&mut` variable or parameter it was given
  borrowed. After `let name = first(names)`, with `names: &mut []string`,
  `names[0] = other` compiled and `name` read freed memory; it is now
  `PACO-E0607` ([#355](https://github.com/pacolang/paco/issues/355)).
- A part of what a `&mut` variable points to can be borrowed again, and the
  variable used after that borrow ends: with `let part = &mut buf`,
  `set(&mut part[0]); print(part[0]);` was rejected with `PACO-E0604`
  ([#369](https://github.com/pacolang/paco/issues/369)).
- A `&mut` variable that a call keeps, in its result or in another argument, can't
  be used until that is no longer used: with `r: &mut Vec<string>`, both
  `let held = hold(r)` and `all.push(r)` let `r.push(x)` change the `Vec` that
  `held` and `all` still pointed to. It is `PACO-E0604`
  ([#459](https://github.com/pacolang/paco/issues/459)).
- `paco test` compiles a test with its whole module instead of one file. A
  `main_test.paco` next to a `main.paco` works, a test sees what the other files
  of its directory declare, and a test in a subdirectory can use the project's
  other modules and its dependencies
  ([#432](https://github.com/pacolang/paco/issues/432)).
- `n < 0 || n > (1 + 1)` is two comparisons; the first `<` was read as the start
  of generic arguments when a `>` stood before a `(`, `{` or `::` later in the
  file ([#426](https://github.com/pacolang/paco/issues/426)).
- A `loop` that only leaves through `return` can be the value of a `match` arm
  or a branch; it crashed the compiler
  ([#427](https://github.com/pacolang/paco/issues/427)).
- `for x in &xs` and `for x in &mut xs` work on a slice whose type is not
  written, as in `let xs = text.split(&",")`. They were `PACO-E0601`
  ([#424](https://github.com/pacolang/paco/issues/424)).
- `paco mod tidy` no longer reports the project's own modules as undeclared
  dependencies ([#447](https://github.com/pacolang/paco/issues/447)).
- A range pattern accepts `char` bounds (`'a'..='z'`). A range pattern that no
  value matches, such as `'z'..='a'` or `5..5`, is `PACO-E0402`; on integers it
  compiled to an arm that never ran
  ([#372](https://github.com/pacolang/paco/issues/372)).
- Two modules can declare a type with the same name, `pub` or not. A program
  that imported both was rejected with a duplicate type, and one with its own
  `IoError` could not import `stdlib::io`
  ([#373](https://github.com/pacolang/paco/issues/373)).
- Integer patterns work on every integer type, not only `i64`, and may be
  negative, alone or as a range bound (`-10..=-1`)
  ([#358](https://github.com/pacolang/paco/issues/358)).
- A method that takes `self` can no longer be called on a borrow of a value that
  is not `Copy`, such as `r.unwrap()` for `r: &Option<string>`. It is
  `PACO-E0504`; it used to free what the caller still owned, or crash the
  compiler ([#405](https://github.com/pacolang/paco/issues/405)).
- An integer literal above `i64::MAX`, or `-9223372036854775808`, no longer
  becomes `0`: `u64` literals work up to `18446744073709551615`, and a literal
  that does not fit its type is `PACO-E0329` with no annotation and in patterns
  too ([#349](https://github.com/pacolang/paco/issues/349)).
- `paco check` checks a module against the modules it imports, directly or
  through another import, instead of against the whole program, so its time no
  longer grows with the square of the number of modules
  ([#366](https://github.com/pacolang/paco/issues/366)).
- A function with many `?` or `return` no longer takes quadratic time and code
  to compile: its exits share the drops they have in common. 80 lines of
  `let x = f()?;` build in 0.13 s instead of 4.2 s, and in 0.76 s instead of
  29 s with `--release`
  ([#401](https://github.com/pacolang/paco/issues/401)).
- A borrow that a method stores in a struct which already holds one is tracked,
  so the struct can no longer be used after the borrowed value is gone
  ([#273](https://github.com/pacolang/paco/issues/273)).
- A method called through `&dyn Trait` on a number, `bool` or `char` read the
  value's address instead of the value
  ([#272](https://github.com/pacolang/paco/issues/272)).
- A function value in a variant of an enum can be bound by a pattern and called
  instead of crashing the compiler
  ([#273](https://github.com/pacolang/paco/issues/273)).
- Casting a float to an 8- or 16-bit integer, `%` between floats, and a `const`
  whose value divides by zero or overflows no longer crash the compiler
  ([#301](https://github.com/pacolang/paco/issues/301)).
- A borrow used inside a loop stays live for the whole loop: changing a `Vec`
  after reading it through a borrow the next iteration reads again compiled
  ([#271](https://github.com/pacolang/paco/issues/271)).
- A pattern that can fail in a `let` or a closure's parameter, such as
  `let Some(x) = e;`, is `PACO-E0403`. It used to compile and end the program with
  an illegal instruction when the value didn't match. A `match` on a tuple or a
  struct is checked for missing and unreachable arms like any other
  ([#357](https://github.com/pacolang/paco/issues/357)).
- A method that returns a borrow inside another value (`Option<&T>`, a struct
  with a borrowed field) keeps its receiver borrowed, like one that returns
  `&T`. Changing or dropping the receiver while the result was in use compiled
  and read freed memory. The items of an iterator borrow the iterator too,
  unless they come from a borrow it holds
  ([#271](https://github.com/pacolang/paco/issues/271)).
- A field or an index reached through a borrow stored in a field (`view.data[i]`
  with `data: &[]T`) follows that borrow instead of reading the borrow's own
  bytes ([#271](https://github.com/pacolang/paco/issues/271)).
- A generic function can pass `Option<T>` to another generic function whose own
  parameter is also named `T`
  ([#271](https://github.com/pacolang/paco/issues/271)).
- A struct, tuple, string or other aggregate passed to C by value is
  `PACO-E0371`. It used to compile in exported functions and callbacks with an
  ABI C does not share, or to crash the compiler in an `extern` block
  ([#295](https://github.com/pacolang/paco/issues/295)).
- Evaluation is strictly left to right, and an operand's value is fixed before
  a later sibling runs: `x + bump(&mut x)` and `f(x, bump(&mut x))` use the old
  `x`, and an argument moved into a call no longer picks up a value assigned to
  its variable by a later argument. An element or field that is assigned,
  compound-assigned or mutated by a method is located after the value and the
  arguments have run, so `v[0] = grow(&mut v)`, `v[0] += grow(&mut v)` and
  `v[0].push(grow(&mut v))` reach the buffer as it is after `grow`. The
  `&mut` borrow of a method's receiver starts at the call, so
  `v.push(v.len())` is accepted. The spec's §2 states the order
  ([#300](https://github.com/pacolang/paco/issues/300)).
- A temporary in the condition of an `if` or `while` is dropped before the
  body runs, and a block, function or `return` whose result reads an element
  of a local (`v[0]`) reads it before the local is dropped instead of from
  freed memory ([#300](https://github.com/pacolang/paco/issues/300)).
- Indexing a `Vec` past its length panics even when the index falls inside its
  spare capacity ([#300](https://github.com/pacolang/paco/issues/300)).
- `Ok`, `Err`, `Some` and `None` are reserved: an enum variant, item, type
  parameter or local binding cannot redeclare them, so a user `Ok` variant no
  longer takes over every `Ok(..)` in the module (`PACO-E0379`). A wrong
  number of arguments to a variant is reported at the call, with the
  declaration as a secondary label
  ([#266](https://github.com/pacolang/paco/issues/266)).
- `paco fmt` keeps attributes, `pub`, explicit type arguments and `comptime`
  in files without comments, where it used to delete them. A file whose
  formatted text would not mean the same as its source is left as it is
  ([#347](https://github.com/pacolang/paco/issues/347),
  [#348](https://github.com/pacolang/paco/issues/348)).
- `paco run` rebuilds after `paco.mod` or `paco.lock` is changed, created or
  deleted. It kept running the cached binary, so a dependency pointed
  elsewhere, a compiler range that excludes the running `paco` and a lock file
  that no longer matches the package cache all went unnoticed
  ([#364](https://github.com/pacolang/paco/issues/364)).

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

[0.1.0-rc.2]: https://github.com/pacolang/paco/releases/tag/v0.1.0-rc.2
[0.1.0-rc.1]: https://github.com/pacolang/paco/releases/tag/v0.1.0-rc.1
[0.1.0-beta.1]: https://github.com/pacolang/paco/releases/tag/v0.1.0-beta.1
