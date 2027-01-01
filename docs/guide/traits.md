# Traits and generics

A trait lists methods. A type satisfies it by having them, with the same signatures.
Nothing declares it, and the compiler checks it where the type is used.

```paco
module main;

trait Shape {
    fn area(&self) -> f64;

    fn describe(&self) -> string {
        "a shape of area " + self.area().display()
    }
}

struct Square {
    side: f64,

    fn area(&self) -> f64 {
        self.side * self.side
    }
}

struct Circle {
    radius: f64,

    fn area(&self) -> f64 {
        3.14 * self.radius * self.radius
    }
}

fn larger<A: Shape, B: Shape>(a: &A, b: &B) -> f64 {
    if a.area() > b.area() { a.area() } else { b.area() }
}

fn total(shapes: &Vec<Box<dyn Shape>>) -> f64 {
    let mut sum = 0.0;
    for shape in shapes {
        sum += shape.area();
    }
    sum
}

fn main() {
    let square = Square { side: 2.0 };
    let circle = Circle { radius: 1.0 };
    print(square.describe());
    print(larger(&square, &circle));

    let mut shapes: Vec<Box<dyn Shape>> = Vec::new();
    shapes.push(Box::new(square));
    shapes.push(Box::new(circle));
    print(total(&shapes));
}
```

- A method with a body in the trait is a default. The type gets it unless it has its
  own.
- The methods must be the type's own: those in its block, or in a `methods T { ... }`
  block of its module. On a `pub` type they must be `pub`.
- `type Node: Eq + Hash;` in a trait is a type that each type gives, `type Node = string;`.
  Generic code writes it `G::Node`, and it has the methods of its bounds.
- There is no inheritance. Put a value in a field, or share behaviour in a trait.

## Generics

`fn f<T: Trait>(x: T)` is compiled once for each type it is used with, and costs
nothing at run time. Join bounds with `+`: `T: Clone + Eq`. Inside, a `T` has only
the methods of its bounds, and it moves unless one of them is `Copy`.

```paco
module main;

struct Pair<T> {
    first: T,
    second: T,

    fn swap(self) -> Pair<T> {
        let Pair { first, second } = self;
        Pair { first: second, second: first }
    }
}

fn largest<T: Ord + Clone>(items: &Vec<T>) -> Option<T> {
    if items.is_empty() {
        return None;
    }
    let mut best = items[0].clone();
    for item in items {
        if item.cmp(&best) > 0 {
            best = item.clone();
        }
    }
    Some(best)
}

fn main() {
    let mut items = Vec::new();
    items.push(3);
    items.push(8);
    print(largest(&items).unwrap_or(0));
    let pair = Pair { first: "a", second: "b" }.swap();
    print(pair.first);
}
```

## Choosing between them

| Write | For |
|---|---|
| `x: &T` with `T: Shape` | one type for each call, decided by the compiler |
| `x: &dyn Shape` | a borrow of any type, decided while running |
| `Box<dyn Shape>` | owning a value of any type, such as in a `Vec` |
| `Rc<dyn Shape>`, `Arc<dyn Shape>` | sharing one |

A `&T` becomes a `&dyn Shape`, and a `Box<T>` a `Box<dyn Shape>`, where one is
expected. A trait works with `dyn` when its methods take `&self` or `&mut self`, have
no type parameters and don't name `Self`, and the trait itself has none.

## Blocks for a trait

A trait with type parameters, or with no required method, takes a block that names
it. So does a type of another module that you want to satisfy a trait of yours. The
block goes in the module of the type or of the trait.

```paco
module main;

struct Celsius {
    degrees: f64,
}

struct Fahrenheit {
    degrees: f64,
}

methods Celsius: From<Fahrenheit> {
    fn from(f: Fahrenheit) -> Celsius {
        Celsius { degrees: (f.degrees - 32.0) / 1.8 }
    }
}

fn main() {
    print(Celsius::from(Fahrenheit { degrees: 212.0 }).degrees);
}
```

## Traits the language uses

They are in scope everywhere. Declare the method, or derive it.

| Trait | Method | Used by |
|---|---|---|
| `Display` | `fn display(&self) -> string` | `print(x)` |
| `Clone` | `fn clone(&self) -> Self` | |
| `Eq` | `fn eq(&self, other: &Self) -> bool` | `==` `!=` |
| `Ord` | `fn cmp(&self, other: &Self) -> i64`, negative, 0 or positive | `<` `<=` `>` `>=`, `sort()` |
| `Hash` | `fn hash(&self, seed: u64) -> u64` | keys of `Map` and `Set`, with `Eq` |
| `Default` | `fn default() -> Self` | |
| `Add` `Sub` `Mul` `Div` `Rem` | `fn add(&self, other: Self) -> Self` | `+` `-` `*` `/` `%` |
| `Iter` | `fn next(&mut self) -> Option<T>` | `for`, `map`, `filter`, `collect` |
| `Drop` | `fn drop(&mut self)` | the end of a value's life |

`#[derive(Display, Clone, Eq, Ord, Hash, Default)]` writes the first six from the
fields. A type that can be ordered compares with `a < b`, not only with `cmp`.

## Iterators

A type with `next` gets the methods of every iterator. `map`, `filter`, `cloned`,
`filter_map`, `take`, `take_while`, `skip`, `skip_while`, `enumerate`, `zip` and `chain`
do nothing until something walks them. `collect`, `fold`, `sum`, `count`, `find`,
`position`, `any`, `all`, `min`, `max`, `nth` and `last` walk them.

```paco
module main;

struct Countdown {
    left: i64,

    fn next(&mut self) -> Option<i64> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        Some(self.left + 1)
    }
}

fn main() {
    let countdown = Countdown { left: 3 };
    for n in countdown {
        print(n);
    }
    let squares = (1..=5).map(|n| n * n).filter(|n| *n % 2 == 1).collect<Vec<i64>>();
    print(squares);
    let words = squares.iter().map(|n| n.display()).collect<Vec<string>>();
    print(words.join(&", "));
}
```

`v.iter()` gives `&T`, so the closure of `filter` and `find` receives a `&&T`. Fields
and methods see through it, and a comparison needs `**x`. `v.iter().cloned()` gives a
copy of each item instead.

`iter fn` writes an iterator as a function that pauses at each `yield`:

```paco
module main;

iter fn fibonacci() -> i64 {
    let mut a = 0;
    let mut b = 1;
    loop {
        yield a;
        let next = a + b;
        a = b;
        b = next;
    }
}

fn main() {
    for n in fibonacci().take(10) {
        print(n);
    }
}
```

Calling it returns a `Generator<T>`, which is an iterator, and runs nothing until the
first `next`. An `iter fn` that yields a borrow of its own locals, or of something it was
given by `&mut`, returns a `LendingGenerator<T>`. Use that one with `for` or `next`: each
item lasts only until the next one, so it has no `collect`, `map` or `filter`.

```paco,error=E0340
module main;

iter fn labels(count: i64) -> &string {
    let mut i = 0;
    while i < count {
        let label = "item " + i.to_string();
        yield &label;
        i += 1;
    }
}

fn main() {
    for label in labels(3) {
        print(label);
    }
    let all: Vec<&string> = labels(3).collect(); // yield `label` itself to keep them
}
```
