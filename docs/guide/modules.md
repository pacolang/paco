# Modules and packages

`paco new hello` creates a project:

```
hello/
  paco.mod         module = "hello"
  main.paco        module hello;
  .gitignore       keeps what `paco build` writes out of git
  AGENTS.md        sends a coding agent to `paco guide`
```

`paco build` writes the executable next to `paco.mod`, named after the last part of the
module path: `hello`, also for `module = "example.com/team/hello"`. Outside a project,
and for a program in a subdirectory, it has the name of the file. `-o <path>` chooses
another, which can't end in `.o` or `.dwarf`, the endings of the files a build writes
beside it. The `.gitignore` names only the executable of the root module, as `paco new`
called it, and its `.dwarf` file of backtrace lines: add the same rules for a program in a
subdirectory or one named with `-o`, and edit them when you rename the module.

A directory is a module, and all its `.paco` files share one namespace. Every file
starts with `module <directory>`, then its `use` lines, then its items. The root
module is the files next to `paco.mod`. A file whose `module` line names another
module is `PACO-E1005`.

```
hello/
  paco.mod
  main.paco        module hello;   use hello/shapes;
  report.paco      module hello;   sees everything in main.paco
  main_test.paco   module hello;   only paco test reads it
  shapes/
    square.paco    module shapes;
    circle.paco    module shapes;  sees everything in square.paco
```

A single file outside a project is a module by itself, and `use geo;` in it loads
`geo.paco` next to it.

## Imports

| Line | Loads | Used as |
|---|---|---|
| `use stdlib::io;` | the standard library | `io::read_file(&path)` |
| `use hello/shapes;` | a directory of the project | `shapes::Square` |
| `use example.com/team/json;` | a dependency | `json::parse(&text)` |
| `use example.com/team/json as j;` | the same, renamed | `j::parse(&text)` |

An import binds the module, and each use of it is qualified. You can't import one name
or all of them. A file imports what it uses, even when another file of its module
already does. Two modules can't import each other (`PACO-E1013`). Two imports that end in
the same name need an `as` (`PACO-E1006`). An
import that names no module is `PACO-E1012`; one of a module that moved out of the
standard library is `PACO-E0901` or `PACO-E0902`.

## Visibility

Everything is private to its module until it is marked `pub`, and the files of one
module see all of it.

```paco
module main;

pub const MAX: i64 = 100;

pub struct Account {
    pub owner: string,
    balance: i64,

    pub fn open(owner: string) -> Account {
        Account { owner, balance: 0 }
    }

    pub fn deposit(&mut self, amount: i64) {
        self.balance += checked(amount);
    }

    pub fn balance(&self) -> i64 {
        self.balance
    }
}

fn checked(amount: i64) -> i64 {
    if amount > MAX { MAX } else { amount }
}

fn main() {
    let mut account = Account::open("Ana");
    account.deposit(30);
    print(account.balance());
}
```

- `pub` on a `struct` exports the type only. Each field, method and constant needs its
  own. A type with a private field is built with one of its functions.
- The variants of a `pub enum` are exported with it.

## Dependencies

There is no registry. A dependency is the address of its repository and a tag:

```toml
module = "hello"
paco = ">=0.1.0"

[dependencies]
"example.com/team/json" = "v1.2.0"
"example.com/team/wip" = { branch = "main" }
"example.com/team/pinned" = { rev = "a1b2c3d" }
"example.com/team/local" = { path = "../local" }
```

```
paco get        fetch what paco.mod lists and what that needs, and write paco.lock
paco mod tidy   list the unused dependencies and the missing ones
paco mod init   write a paco.mod in a directory that has none
paco mod migrate  rewrite imports that moved from stdlib to a library
```

- Add the line to `paco.mod`, run `paco get`, then `use` the address. Commit
  `paco.lock`, which has the exact commit of every module.
- List only what your own files import. `paco get` reads the `paco.mod` of each
  dependency for the rest.
- A program has one version of each module: the highest that any `paco.mod` asks for.
  `v1.2.0` and `v1.5.0` give `v1.5.0`. `v1.0.0` and `v2.0.0` are an error, and so are
  `v0.1.0` and `v0.2.0`.
- `branch`, `rev` and `path` work only in your project's `paco.mod`, not in a
  dependency's.
- The code of a dependency is in its `src/`: `src/json.paco` for `example.com/team/json`,
  and the files next to it that declare the same `module json`.
- `paco` is the range of compiler versions the module supports. It is optional.

A module that contains `extern` or `unsafe` is `PACO-E1010` until the project says
that it trusts it, above `[dependencies]`, even when only a dependency imports it:

```toml
ffi = ["example.com/team/json"]
```

That lets the dependency run native code. If you are an agent, ask before adding it.

### Official libraries

| Address | Has |
|---|---|
| `github.com/pacolang/http` | HTTP server, router and client, with HTTPS |
| `github.com/pacolang/json` | reads and writes JSON |
| `github.com/pacolang/toml` | reads and writes TOML |
| `github.com/pacolang/cli` | options, arguments, subcommands and `--help` of a command-line program |
| `github.com/pacolang/tensor` | tensors, their operations and derivatives |
| `github.com/pacolang/math` | matrices and data frames, built on `tensor` |
| `github.com/pacolang/blas` | the system's BLAS, for `tensor`; it needs a line in `ffi` |

`tensor`, `math` and `blas` are at `v0.1.0-rc.2`, and the others at `v0.1.0-rc.1`.
Later tags are on the releases page of each repository, and its `README.md` shows how
to use it.

```toml
[dependencies]
"github.com/pacolang/json" = "v0.1.0-rc.1"
```

### Renaming and retiring an item

To rename or retire a `pub` item without breaking who uses it, keep it and mark it:

```paco
#[deprecated(replace = "area")]
pub fn surface(w: i64, h: i64) -> i64 { area(w, h) }

pub fn area(w: i64, h: i64) -> i64 { w * h }
```

Each use is then the warning `PACO-L0005`, which names the replacement.
`#[deprecated("why")]` gives a reason instead.
