<p align="center">
  <a href="https://pacolang.org/"><img src="docs/assets/pacolang.svg" alt="Pacolang" width="166"></a>
</p>

<p align="center">
  <strong>Paco is a general-purpose language that compiles to a single native binary.</strong>
</p>

<p align="center">
  <a href="https://github.com/pacolang/paco/releases"><img alt="Latest release, including release candidates" src="https://img.shields.io/github/v/release/pacolang/paco?include_prereleases&amp;label=release&amp;color=476527&amp;labelColor=24292f"></a>
  <a href="https://github.com/pacolang/paco/actions/workflows/ci.yml?query=branch%3Amain"><img alt="CI on main" src="https://img.shields.io/github/actions/workflow/status/pacolang/paco/ci.yml?branch=main&amp;label=CI&amp;labelColor=24292f"></a>
  <a href="#star-history"><img alt="GitHub stars" src="https://img.shields.io/github/stars/pacolang/paco?style=flat&amp;color=9c6200&amp;labelColor=24292f"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/github/license/pacolang/paco?color=38675b&amp;labelColor=24292f"></a>
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="https://pacolang.org/">Website</a> ·
  <a href="https://pacolang.org/docs/">Docs</a> ·
  <a href="https://github.com/pacolang/examples">Examples</a> ·
  <a href="CONTRIBUTING.md">Contribute</a> ·
  <a href="docs/design/spec.md">Language spec</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

<p align="center"><strong>English</strong> · <a href="README.pt-BR.md">Português</a> · <a href="README.es.md">Español</a></p>

https://github.com/user-attachments/assets/0223c01c-d31e-4775-989f-f757ada706f9

## Why Paco?

- **Memory without a garbage collector.** Ownership and borrowing let the compiler reject a read after a value has moved.
- **Errors you can see.** A return type of `Result<T, E>` names both outcomes. Use `?` to pass an error to the caller or `match` to handle it here.
- **Concurrent tasks.** Start work with `spawn` and [pass a message](https://pacolang.org/#channels) over a typed channel.
- **Dimensions in the type.** Paco can [catch incompatible matrix shapes](https://pacolang.org/#shapes) before the program runs.

> Paco 0.1.0 is a release candidate. Try it and [report what breaks](https://github.com/pacolang/paco/issues): the final version comes out when no known bug is left.

## Get started

Install Paco on Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
```

The script checks the download against `SHA256SUMS`, installs into `~/.paco` without `sudo` and prints the line that adds Paco to your `PATH`: open a new terminal after adding it. From 0.1.0-rc.2, `paco update` installs newer releases over what the script installed; a manual install is updated by hand. To have the script edit your `PATH`:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh -s -- --modify-path
```

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1))) -ModifyPath
```

To install a version you choose:

```sh
curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | PACO_VERSION=v0.1.0-rc.2 sh
```

```powershell
$env:PACO_VERSION = 'v0.1.0-rc.2'
irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex
Remove-Item Env:PACO_VERSION
```

<details>
<summary>Platform requirements, release archives and manual install</summary>

| Platform | Archive suffix | Requirements |
| --- | --- | --- |
| Linux x86-64 | `x86_64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| Linux Arm64 | `aarch64-unknown-linux-gnu.tar.gz` | glibc 2.34+ |
| macOS Apple silicon | `aarch64-apple-darwin.tar.gz` | Xcode Command Line Tools |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | macOS 11+, Xcode Command Line Tools |
| Windows x86-64 | `x86_64-pc-windows-msvc.zip` | Visual Studio Build Tools with Desktop development with C++ and the Windows SDK |

The Linux distribution includes the linker and runtimes for both architectures. On x86-64, use `paco build --target aarch64-unknown-linux` to build for Arm64.

To install by hand, [download Paco](https://pacolang.org/#install) for your platform, check the archive against `SHA256SUMS`, extract it and add its `bin` directory to your `PATH`. Keep the rest of the directory together.

[All releases and checksums](https://github.com/pacolang/paco/releases)

</details>

```sh
paco new hello
cd hello
paco run
```

You should see `Hello, world!`. The project contains a module definition in `paco.mod` and your first program in `main.paco`. `paco build --release` writes the executable `hello` (`hello.exe` on Windows) next to them.

## Where did the 14 come from?

In the video, four tasks send back the squares of 0, 1, 2 and 3. Replace `hello/main.paco` with the program below.

```paco
module hello;

fn work(id: i64, tx: Arc<Sender<i64>>) {
    let _ = tx.get().send(id * id);
}

fn main() {
    let (tx, rx) = channel<i64>(capacity: 4);
    let tx = Arc::new(tx);
    for id in 0..4 {
        spawn work(id, tx.clone());
    }
    let mut sum = 0;
    for _ in 0..4 {
        sum += rx.recv().unwrap_or(0);
    }
    print(sum);
}
```

Run `paco run` again inside `hello`. The messages can arrive in any order. The sum is always `0 + 1 + 4 + 9 = 14`.

`spawn` starts each task. `tx.clone()` gives it a shared handle to the sender, and `rx.recv()` waits for the next result.

<details>
<summary>Try the shape mismatch from the video</summary>

Save this as `shape.paco` outside the `hello` directory. The two numbers in `Grid` are part of its type.

```paco
module shape;

struct Grid<const R: i64, const C: i64> {
    data: Vec<f32>,
}

fn project(x: &Grid<768, 3072>) -> i64 {
    x.data.len()
}

fn main() {
    let x = Grid<512, 3072> { data: Vec::new() };
    print(project(&x));
}
```

`paco check shape.paco` catches the mismatch before the program runs.

```text
error[PACO-E0336] shape.paco:13:11: shape mismatch: dimension 0 expected `768`, found `512` (expected `&Grid<768, 3072>`, found `&Grid<512, 3072>`)
```

Change `Grid<512, 3072>` in `main` to `Grid<768, 3072>` and check again. Run `paco explain PACO-E0336` for the full diagnostic.

</details>

## From source to binary

| Command | What it does |
| --- | --- |
| `paco check main.paco` | Check types and borrowing without building a binary |
| `paco fmt --write main.paco` | Format the file in place |
| `paco get` | Fetch the dependencies in `paco.mod`, and theirs |
| `paco test` | Run the project’s tests |
| `paco explain PACO-E0336` | Look up the cause and fix for a diagnostic |
| `paco guide ownership` | Read how Paco does one thing, or list the topics with `paco guide` |
| `paco run` | Build with Cranelift and run the cached executable |
| `paco build --release` | Build an optimized native executable with LLVM in the official distribution |

<details>
<summary>Build the compiler from source</summary>

Install [rustup](https://rustup.rs/) and a C toolchain. The repository [pins the Rust version](rust-toolchain.toml). For a Cranelift-only build, run these commands.

```sh
git clone https://github.com/pacolang/paco.git
cd paco
cargo build --release --manifest-path compiler/Cargo.toml -p paco-driver --no-default-features
```

Add `compiler/target/release` to `PATH` and keep `paco` and `paco-compile` together. For the optimizing backend, install [LLVM 18.1](compiler/paco-codegen-llvm/README.md) and omit `--no-default-features`. The [distribution script](scripts/dist.sh) assembles a release archive’s directory layout.

</details>

### Editors and coding agents

`paco query` answers one question about a program in JSON, such as `paco query sig Vec::push` or `paco query refs geo/shape::area`, and `paco rename` renames a definition in the whole project. They are for scripts and coding agents, and give the same answers as the editor. `paco fix` makes the fixes that can only be right, such as a missing import or `&`.

`paco lsp` is a language server: any editor that speaks the [Language Server Protocol](https://microsoft.github.io/language-server-protocol/) can start it to complete code, show errors while you type, types and documentation on hover, definitions, references and formatting, and to rename a name in the whole project. The [VS Code extension](editors/vscode) does it for you.

An editor or agent can use the [diagnostic code](docs/diagnostics/README.md) and source location to find a problem even when the wording changes. Use `paco check main.paco --json` for [JSON Lines](AGENTS.md#diagnostic-contract).

`paco guide` prints [how to write Paco](docs/guide/overview.md) for the version you have installed, and `paco new` writes an `AGENTS.md` that sends your coding agent to it.

## Explore Paco

- [Run a small HTTP server](tests/conformance/programs/http_server/input.paco) that starts a task for each connection.
- [Follow a tensor through matrix multiplication](https://github.com/pacolang/tensor/blob/main/src/tensor_matmul_test.paco) with a dynamic batch size and fixed feature dimensions.
- [Compute a constant at compile time](tests/conformance/comptime/constant_every_command/input.paco) using the same function you can call at runtime.

[Explore the examples online](https://pacolang.org/#examples) · [Step through compile-time evaluation](https://pacolang.org/#comptime)

| Area | Libraries |
| --- | --- |
| Data formats | [JSON](https://github.com/pacolang/json) · [TOML](https://github.com/pacolang/toml) |
| Web | [HTTP](https://github.com/pacolang/http) |
| Command line | [CLI](https://github.com/pacolang/cli) |
| Numerical computing | [Tensor](https://github.com/pacolang/tensor) · [Math](https://github.com/pacolang/math) |

The [ecosystem guide](docs/ecosystem.md) explains how libraries are versioned separately from the compiler.

## Community

<img align="right" width="112" alt="" src="docs/assets/paco-inspects.svg">

- [Report a compiler bug](https://github.com/pacolang/paco/issues/new?template=bug_report.yml) with the smallest program that reproduces it, the command and the output of `paco --version`.
- [Propose a design change](https://github.com/pacolang/paco/issues/new?template=design.yml) or review [open questions](context.md#open) and [language decisions](https://github.com/pacolang/rfcs/blob/main/INDEX.md).

[Meet the contributors](https://github.com/pacolang/paco/graphs/contributors) · [Browse open issues](https://github.com/pacolang/paco/issues)

<br clear="right">

<details>
<summary>Working on Paco</summary>

The [compiler](compiler/) and [runtime](runtime/) are written in Rust. The [standard library](stdlib/) is written in Paco. See the [compiler architecture](docs/compiler/architecture.md), [ecosystem](docs/ecosystem.md) and [roadmap](docs/implementation/requirements.md). [`selfhost/`](selfhost/) holds the start of a compiler written in Paco: the lexer, the parser, name resolution, `match` analysis, and the types and bounds that declarations write.

Start with an [issue](https://github.com/pacolang/paco/issues). Read [AGENTS.md](AGENTS.md), branch from `main` as `<type>/<issue>` and use [Conventional Commits](https://www.conventionalcommits.org/). Link the issue in your pull request.

</details>

## Star history

<p align="center">
  <a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;theme=dark&amp;legend=top-left">
      <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left">
      <img width="700" src="https://api.star-history.com/chart?repos=pacolang/paco&amp;type=date&amp;legend=top-left" alt="GitHub stars for pacolang/paco over time">
    </picture>
  </a>
</p>

<p align="center"><a href="https://www.star-history.com/?repos=pacolang%2Fpaco&amp;type=date&amp;legend=top-left">Open the interactive chart</a></p>

## License

Paco is licensed under [Apache 2.0](LICENSE). You choose the license for programs you build with Paco.
