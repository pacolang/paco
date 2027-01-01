# Errors

There are no exceptions and no `null`. A function that can fail returns
`Result<T, E>`, and one that may have nothing to give returns `Option<T>`.

```paco
module main;

use stdlib::string;

enum ConfigError {
    Missing(string),
    NotANumber(string),

    fn display(&self) -> string {
        match self {
            ConfigError::Missing(name) => "missing " + name.clone(),
            ConfigError::NotANumber(text) => text.clone() + " is not a number",
        }
    }
}

fn setting(settings: &Map<string, string>, name: string) -> Result<i64, ConfigError> {
    let text = match settings.get(&name) {
        Some(text) => text,
        None => return Err(ConfigError::Missing(name)),
    };
    text.parse_int().ok_or(ConfigError::NotANumber(text.clone()))
}

fn area(settings: &Map<string, string>) -> Result<i64, ConfigError> {
    let width = setting(settings, "width")?;
    let height = setting(settings, "height")?;
    Ok(width * height)
}

fn main() {
    let mut settings = Map::new();
    settings.insert("width", "3");
    settings.insert("height", "x");
    match area(&settings) {
        Ok(value) => print(value),
        Err(error) => print("error: " + error.display()),
    }
}
```

- `e?` gives the value of an `Ok`, and returns early with an `Err`. The function must
  return a `Result`. On an `Option`, `?` returns early with `None`, and the function
  must return an `Option`. `ok_or` and `ok` turn one into the other.
- An error type is any type. An enum with one variant per cause lets the caller
  match on it. Give it a `display` method to show it.
- `main` returns nothing or an `i64`, the exit status. Handle the errors there.

## Converting errors

`?` changes the error into the function's error type when that type has a `From`
block for it. Write one block for each source:

```paco
module main;

use stdlib::io;
use stdlib::string;

enum LoadError {
    Io(io::IoError),
    Empty,
}

methods LoadError: From<io::IoError> {
    fn from(error: io::IoError) -> LoadError {
        LoadError::Io(error)
    }
}

fn first_line(path: &string) -> Result<string, LoadError> {
    let text = io::read_file(path)?;
    if text.len() == 0 {
        return Err(LoadError::Empty);
    }
    Ok(text.lines().next().unwrap_or(&"").clone())
}

fn main() {
    match first_line(&"notes.txt") {
        Ok(line) => print(line),
        Err(LoadError::Io(error)) => print(error.display()),
        Err(LoadError::Empty) => print("the file is empty"),
    }
}
```

Without the block, `?` is `PACO-E0324`. For a single use, `map_err` is shorter:
`io::read_file(path).map_err(|e| e.display())?`.

## Methods

| `Option<T>` | `Result<T, E>` |
|---|---|
| `unwrap_or(default)` | `unwrap_or(default)` |
| `unwrap_or_else(\|\| ..)` | `unwrap_or_else(\|error\| ..)` |
| `map(\|value\| ..)` | `map(\|value\| ..)` |
| `and_then(\|value\| option)` | `and_then(\|value\| result)` |
| `or(option)`, `or_else(\|\| option)` | `or_else(\|error\| result)` |
| `filter(\|value\| bool)`, `is_some_and(\|value\| bool)` | |
| `ok_or(error)`, `ok_or_else(\|\| error)` | `map_err(\|error\| ..)`, `ok()`, `err()` |
| `take()` moves it out of a `&mut` place and leaves `None` | |
| `as_ref()`, `as_mut()` lend what is inside | `as_ref()`, `as_mut()` |
| `cloned()` makes an `Option<&T>` into an `Option<T>` | |

`as_ref` and `as_mut` leave the value where it is, and `take` leaves `None` in its place; the others consume it.
A lookup gives a borrow, and `map.get(&key).cloned()` owns a copy of what it found.

## Panics

`panic("message")` is for a bug, a state the program should never reach. It is not
a way to report an expected failure. An index out of bounds, a division by zero and
an integer overflow in a debug build panic too.

`todo()` stands for code that is not written yet, wherever a value is expected. The
program compiles and runs, reaching it panics, and `paco check` warns about each one
with the type that belongs there. `paco build --release` refuses it.

```paco,warning=L0004
fn parse(line: &string) -> Option<i64> {
    todo("read the number after the colon")
}
```

A panic prints `panic at <file>:<line>:<column>: <message>`, and a debug build adds
the calls that led there. In `main` it ends the program with status 101. In a task it
ends that task, and `join` returns the panic as an `Err` (see `concurrency`).
