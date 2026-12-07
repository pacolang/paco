# paco-codegen-llvm

The optimizing backend behind `paco build --release`. It lowers MIR to LLVM
IR through `inkwell`, runs LLVM's `default<O3>` pipeline and emits a native
object file for the host or for `--target <triple>`.

## Required LLVM

**LLVM 18.1** (`inkwell` feature `llvm18-1-prefer-dynamic`, `llvm-sys` 181),
linked dynamically against `libLLVM-18`. The build finds `llvm-config` (or
`llvm-config-18`) on `PATH`; otherwise set `LLVM_SYS_181_PREFIX` to the LLVM
install prefix.

- Debian/Ubuntu: `apt install llvm-18-dev`
- macOS: `brew install llvm@18` and `LLVM_SYS_181_PREFIX=$(brew --prefix llvm@18)`
- CI builds with LLVM 18 from Ubuntu's `llvm-18-dev` on one Linux x86_64 row,
  which runs clippy and every test leg through this backend. The other rows
  build without it (`--no-default-features`) and skip the LLVM legs.
- The release archives link LLVM statically: `scripts/build-llvm.sh <prefix>`
  builds LLVM 18.1.8 with static libraries only, and with
  `LLVM_SYS_181_PREFIX=<prefix>` `llvm-sys` falls back from its preferred
  dynamic link to the static one.

The backend is behind this crate's `llvm` feature, which `paco-driver`
enables by default; building the driver with `--no-default-features` drops
the LLVM dependency: `paco build --release` then builds with Cranelift
(`opt_level=speed`) and says so on stderr, and `--backend llvm` fails.

Cross-compiling (`--target`) additionally needs the target's Rust standard
library (`rustup target add <triple>`) to build the runtime, and a C cross
toolchain named `<arch>-linux-gnu-gcc` to link.
