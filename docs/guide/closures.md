# Closures

`|x| x + 1` is a function written in place. There are two types of function value:

| | `fn(A) -> R` | `move fn(A) -> R` |
|---|---|---|
| Written | `\|a\| body` | `move \|a\| body`, or the name of a function |
| Its captures | are borrowed | are moved or copied in |
| May change them | yes | no |
| Can be returned, or stored for later | no | yes |
| Can go to another task | no | yes |
| Allocates | never | once |

A `move fn` is accepted where a `fn` is expected, and not the other way around.

```paco
module main;

fn each(items: &Vec<i64>, f: fn(i64)) {
    for item in items {
        f(*item);
    }
}

fn adder(n: i64) -> move fn(i64) -> i64 {
    move |x| x + n
}

fn double(x: i64) -> i64 {
    x * 2
}

struct Button {
    label: string,
    on_click: move fn() -> string,
}

fn main() {
    let mut items = Vec::new();
    items.push(1);
    items.push(2);

    let mut total = 0;
    each(&items, |x| total += x);
    print(total);

    let add_ten = adder(10);
    print(add_ten(5));

    let doubled = items.iter().map(|x| double(*x)).collect<Vec<i64>>();
    print(doubled);

    let name = "save";
    let button = Button { label: "Save", on_click: move || name + "d" };
    print((button.on_click)());
}
```

## Which one to take

- A parameter you only call while the function runs is a `fn(A) -> R`. It accepts both
  kinds, and the caller's closure may change its own variables.
- A function value you keep in a struct, return, or run in a task is a
  `move fn(A) -> R`.

## Rules

- A `fn` closure borrows what it names, so it can't outlive it. Returning one, or
  storing it in something that lives longer, is `PACO-E0602`. Write `move`.

```paco,error=E0602
module main;

fn adder(n: i64) -> fn(i64) -> i64 {
    |x| x + n
}

fn main() {
    print(adder(1)(2));
}
```

- Neither kind can move a captured value out, because it may run again
  (`PACO-E0504`). Clone it.
- A `move` closure can't change its captures (`PACO-E0307`), or capture a borrow
  (`PACO-E0602`). Keep what it changes in an `Arc<Mutex<T>>`.
- A closure captures whole variables: one that names `user.name` borrows `user`.
- A `match` in a closure binds `&mut` when the place can be changed, as outside one: a
  `let mut` variable, or what a `&mut` leads to, such as `self` in a `&mut self` method.
  The closure then borrows the value exclusively, even when it only reads it: using it
  elsewhere before the closure's last use is `PACO-E0604`. A variable, field or element
  of a `Copy` type is still copied, so its parts are values. The closure copies the
  variable only when the variable itself is `Copy`; otherwise it borrows the whole
  variable.

```paco
module main;

struct Counter {
    last: Option<Vec<i64>>,

    fn record(&mut self, n: i64) {
        let mut add = || {
            match self.last {
                Some(seen) => seen.push(n),
                None => {}
            }
        };
        add();
    }
}

fn main() {
    let mut counter = Counter { last: Some(Vec::new()) };
    counter.record(7);
    match counter.last {
        Some(seen) => print(seen.len()),
        None => {}
    }
}
```

```paco,error=E0604
module main;

struct Counter {
    name: Option<string>,

    fn label(&self) {}

    fn show(&mut self) {
        let read = || {
            match self.name {
                Some(name) => print(name),
                None => {}
            }
        };
        self.label();
        read();
    }
}

fn main() {
    let mut counter = Counter { name: Some("hits") };
    counter.show();
}
```

- Function values move. `clone()` copies the pointer of a `move fn`; a `fn` has no
  `clone`.
- Calling a `fn` value needs it owned or behind `&mut`. Behind `&` it is
  `PACO-E0608`: take a `move fn`, which can be called through `&`.
- Call a function value in a field with parentheses: `(button.on_click)()`.
- The types of the parameters come from where the closure is used. Annotate them when
  nothing says it: `|x: i64| x + 1`.
- `return` and `?` leave the closure only. It must return a `Result` or an `Option` for
  `?`: `run(|x| { check(x)?; Ok(()) })`.
