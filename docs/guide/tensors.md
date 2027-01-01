# Shapes and gradients

The compiler has no tensor type. It checks the shapes and computes the gradients of
any type that is written for it, and `Tensor` is in a library:

```toml
[dependencies]
"github.com/pacolang/tensor" = "v0.1.0-rc.2"
```

After `paco get`, `use github.com/pacolang/tensor;` gives `tensor::Tensor<f32, 28, 28>`.
What follows works on your own types too.

## Dimensions

A generic parameter can be a number. A type with one has its shape in its type, and
shapes that don't match don't compile:

```paco
module main;

struct Matrix<const R: i64, const C: i64> {
    data: Vec<f64>,

    fn zeros() -> Matrix<R, C> {
        let mut data = Vec::new();
        for _ in 0..R * C {
            data.push(0.0);
        }
        Matrix { data }
    }

    fn at(&self, row: i64, column: i64) -> f64 {
        self.data[row * C + column]
    }

    fn put(&mut self, row: i64, column: i64, value: f64) {
        self.data.set(row * C + column, value);
    }
}

fn matmul<const M: i64, const K: i64, const N: i64>(a: &Matrix<M, K>, b: &Matrix<K, N>) -> Matrix<M, N> {
    let mut out: Matrix<M, N> = Matrix::zeros();
    for i in 0..M {
        for j in 0..N {
            let mut sum = 0.0;
            for k in 0..K {
                sum += a.at(i, k) * b.at(k, j);
            }
            out.put(i, j, sum);
        }
    }
    out
}

fn main() {
    let mut a: Matrix<2, 3> = Matrix::zeros();
    a.put(0, 0, 2.0);
    let mut b: Matrix<3, 1> = Matrix::zeros();
    b.put(0, 0, 4.0);
    print(matmul(&a, &b).at(0, 0));
}
```

```paco,error=E0336
module main;

struct Row<const N: i64> {
    data: Vec<f64>,
}

fn dot<const N: i64>(a: &Row<N>, b: &Row<N>) -> f64 {
    let mut sum = 0.0;
    for i in 0..N {
        sum += a.data[i] * b.data[i];
    }
    sum
}

fn main() {
    let a: Row<2> = Row { data: Vec::new() };
    let b: Row<3> = Row { data: Vec::new() };
    print(dot(&a, &b));
}
```

| Kind | Written | Known |
|---|---|---|
| Static | `const N: i64`, a number | while compiling; the item is compiled once per value |
| Named | `dim B` | while running, but two uses of one name are known to be equal |
| Unknown | `Dyn` | while running, and equal to nothing |

- `const D: i64...`, always last, takes any number of dimensions.
- Dimensions can be computed: `N + 1`, `2 * B`, `28 * 28`.
- Inside the item, a dimension is an `i64` value.

## Sizes known while running

A type whose size is only known at run time takes a `dim`, has `Dyn` for it when nothing
is known, and has an `extent` method (`stdlib::dims::Shaped`). Name the size once, where the data comes in:

```paco
module main;

use stdlib::dims;

struct Samples<dim N> {
    data: Vec<f64>,

    fn extent(&self, axis: i64) -> i64 {
        self.data.len()
    }
}

fn dot<dim N>(a: &Samples<N>, b: &Samples<N>) -> f64 {
    let mut sum = 0.0;
    for i in 0..N {
        sum += a.data[i] * b.data[i];
    }
    sum
}

fn score(a: Samples<Dyn>, b: Samples<Dyn>) -> Result<f64, dims::DimError> {
    let n = a.dim(0);
    let a: Samples<n> = a.with_dims()?;
    let b: Samples<n> = b.with_dims()?;
    Ok(dot(&a, &b))
}

fn samples(count: i64) -> Samples<Dyn> {
    let mut data = Vec::new();
    for i in 0..count {
        data.push(i as f64);
    }
    Samples { data }
}

fn main() {
    match score(samples(3), samples(4)) {
        Ok(value) => print(value),
        Err(error) => print(error.display()),
    }
}
```

`with_dims` compares the size with the name and returns an `Err` when they differ.
After it, operations on equal names need no check. `paco shapes main.paco` prints the
shape of every `let` and where each name comes from.

## Gradients

`autodiff::grad(f, inputs)` runs `f` and returns its result with the gradient of each
input. Mark the function `#[differentiable]`:

```paco
module main;

use stdlib::autodiff;

#[differentiable]
fn loss(w: f64, x: f64) -> f64 {
    let error = w * x - 1.0;
    error * error
}

fn main() {
    let (value, (dw, dx)) = autodiff::grad(loss, (3.0, 2.0));
    print(value);
    print(dw);
    print(dx);
}
```

- The function returns one float. Loops, `if` and changes through `&mut` work.
- A type of yours can be an input when it satisfies `autodiff::Differentiable`: a
  `type Tangent`, `zero_tangent(&self)` and `move_by(&mut self, &offset)`.
- A C function has no gradient until a `#[derivative(of = f)]` function gives it one
  (`PACO-E0810`).

## Small floats

`f16` and `bf16` compute. `f8e4m3` and `f8e5m2` only store: convert them with `as`
before any arithmetic (`PACO-E0339`). No float converts by itself: `(w as f32) * scale`.
