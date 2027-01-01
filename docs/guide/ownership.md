# Ownership

A value has one owner. Assigning it, passing it or returning it moves it, and the
old name can't be used again. It is dropped when its owner goes out of scope,
or earlier with `drop(value)`.

```paco,error=E0501
module main;

fn main() {
    let name = "Ana" + "!";
    let other = name;
    print(name);
}
```

- `Copy` types are copied instead: the numbers, `bool`, `char`, `&T`, and tuples,
  arrays, `Option` and `Result` of them. A struct or enum of `Copy` parts becomes one
  with `#[derive(Copy)]`.
- `string`, `Vec`, `Map`, `[]T`, `Box`, `&mut T` and every other struct or enum move.
- The compiler never inserts a clone. Write `.clone()`, or borrow.
- Moving one field out of a struct uses up all of it. To keep several, take it apart:
  `let User { name, email } = user;`.

## Borrowing

`&x` lends a value for reading and `&mut x` for changing. A place has either any
number of `&` borrows or one `&mut`.

```paco
module main;

fn total(items: &Vec<i64>) -> i64 {
    let mut sum = 0;
    for item in items {
        sum += *item;
    }
    sum
}

fn double(items: &mut Vec<i64>) {
    for item in &mut *items {
        *item *= 2;
    }
}

fn main() {
    let mut items = Vec::new();
    items.push(1);
    items.push(2);
    double(&mut items);
    print(total(&items));
}
```

- Borrow at the call: `total(&items)`. A method borrows its receiver by itself.
- Read a borrowed number with `*item`. Fields and methods see through a borrow.
- Take `&T` to read, `&mut T` to change, and `T` only to keep or consume the value.
- A literal is borrowed like any value: `text.contains(&"a")`.

You can't change something while it is borrowed:

```paco,error=E0604
module main;

fn main() {
    let mut items = Vec::new();
    items.push(1);
    for item in &items {
        items.push(*item);
    }
}
```

Collect the changes first and apply them after the loop, or walk the indices.

A borrow ends at its last use. Only the code that can still run counts: a branch that
returns may move the value, even if the borrow is used below the branch. A `drop` method
is a use too: a value that has one keeps what it borrows until it is dropped. So does a
temporary value, which is dropped at the end of its statement: what its `drop` can use
can't be moved or changed before that. The temporaries of an `if` or `while` condition are
dropped before the body runs, so the body may. Such a value can't borrow a local that is
dropped before it either, not even until its next assignment.

The rule is about places. `self.input` and `self.output` can be borrowed at the same
time, but `self.method()` borrows all of `self`, and `v[i]` all of `v`.

## Moving out of a borrow

Only what you own can be moved. Taking a value out of `*r`, `r.field`, `v[i]` or a
closure's capture is an error:

```paco,error=E0504
module main;

struct User {
    name: string,
}

fn name_of(user: &User) -> string {
    user.name
}

fn main() {
    print(name_of(&User { name: "Ana" }));
}
```

There are four ways out:

```paco
module main;

use stdlib::mem;

struct User {
    name: string,
    email: Option<string>,

    fn name(&self) -> &string {
        &self.name
    }

    fn name_copy(&self) -> string {
        self.name.clone()
    }

    fn rename(&mut self, name: string) -> string {
        mem::replace(&mut self.name, name)
    }

    fn take_email(&mut self) -> Option<string> {
        self.email.take()
    }
}

fn main() {
    let mut user = User { name: "Ana", email: Some("ana@example.com") };
    print(user.name_copy());
    print(user.rename("Bia"));
    print(user.name());
    print(user.take_email().unwrap_or("none"));
}
```

## Loops over a collection

| Loop | Binds | The collection afterwards |
|---|---|---|
| `for x in &c` | `&T` | usable |
| `for x in &mut c` | `&mut T` | usable, changed |
| `for x in c` | `T` | consumed |

A `Map` binds a pair: `for (key, value) in &map`.

## Borrows that live longer

A function may return a borrow of what it received. Lifetimes are inferred. Write
`'a` only when the compiler asks (`PACO-E0603`), which happens when the result could
come from more than one parameter:

```paco
module main;

use stdlib::string;

fn longer<'a>(a: &'a string, b: &'a string) -> &'a string {
    if a.len() > b.len() { a } else { b }
}

fn main() {
    print(longer(&"one", &"three"));
}
```

A borrow can't outlive the value it points to: returning a borrow of a local is
`PACO-E0601`. Return the value.

## Box, Rc and Arc

| Type | Use it to |
|---|---|
| `Box<T>` | own one value on the heap: a type that contains itself, or a `Box<dyn Trait>` |
| `Rc<T>` | give a value several owners in one task |
| `Arc<T>` | give a value several owners in several tasks |

What an `Rc` or `Arc` holds is read-only. Put a cell inside to change it:

| Cell | With | Methods |
|---|---|---|
| `Cell<T>` | `Rc`, for a `Copy` value | `get()`, `set(v)`, `replace(v)` |
| `RefCell<T>` | `Rc` | `read(f)`, `update(f)`, `set(v)`, `replace(v)` |
| `Mutex<T>`, `RwLock<T>` | `Arc` | the same four |

```paco
module main;

enum Tree {
    Leaf,
    Node(Box<Tree>, i64, Box<Tree>),
}

fn sum(tree: &Tree) -> i64 {
    match tree {
        Tree::Leaf => 0,
        Tree::Node(left, value, right) => sum(left) + *value + sum(right),
    }
}

fn main() {
    let tree = Tree::Node(Box::new(Tree::Leaf), 5, Box::new(Tree::Leaf));
    print(sum(&tree));

    let names: Rc<RefCell<Vec<string>>> = Rc::new(RefCell::new(Vec::new()));
    let same = names.clone();
    same.update(|list| list.push("Ana"));
    print(names.read(|list| list.len()));
}
```

- `rc.get()` is the `&T` an `Rc` or `Arc` holds, so a shared `Cell` is read with
  `c.get().get()`.
- `rc.clone()` and `arc.clone()` copy the pointer, not the value.
- Fields and methods see through all three. `&b` is a `&T`, `*b` is the value of a
  `Box`, and `b.into_inner()` takes it out.
- `read` and `update` lend the value to a closure, and nothing borrowed leaves it.
  Return a copy: `users.read(|list| list[0].name.clone())`.

## Cleanup

A type with `fn drop(&mut self)` runs it when its value is dropped, on every way out
of the scope, `?` and panics included. That is how files, sockets and locks are
closed. Fields can't be moved out of such a type (`PACO-E0503`).
