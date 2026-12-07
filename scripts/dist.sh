#!/usr/bin/env bash
# Assembles a self-contained Paco distribution for the host (executables
# carry `.exe` on Windows):
#   bin/paco          (launcher: answers cached `paco run`s, otherwise runs paco-compile)
#   bin/paco-compile
#   lib/paco/bin/rust-lld
#   lib/paco/lib/libLLVM.so.*   (rust-lld's own library, on Linux; elsewhere rust-lld is static)
#   lib/paco/stdlib/...  (the standard library, at the same version as the compiler)
# and the runtime of every target it builds for:
#   Linux:   lib/paco/<arch>-unknown-linux-musl/{crt1.o,crti.o,crtn.o,crtbegin.o,crtend.o,libc.a,libunwind.a,libpaco_runtime.a}
#            lib/paco/<arch>-unknown-linux-gnu/libpaco_runtime.a, for x86_64 and aarch64
#   macOS:   lib/paco/<host>/libpaco_runtime.a (linking takes the SDK from the Xcode command line tools)
#   Windows: lib/paco/<host>/libpaco_runtime.a and windows-sys' import library
#            (linking takes the CRT and SDK libraries from the MSVC build tools)
# paco-compile carries the LLVM backend, linked statically when
# LLVM_SYS_181_PREFIX names an install from scripts/build-llvm.sh, as the
# release workflow does. PACO_NO_LLVM=1 builds paco without it (`paco build
# --release` then builds with Cranelift and says so).
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/compiler/Cargo.toml" | head -1)"
host="$(rustc -vV | sed -n 's/^host: //p')"
dest="${1:-$root/dist/paco-$version-$host}"
rust_sysroot="$(rustc --print sysroot)"
exe=""
case "$host" in *-windows-*) exe=.exe ;; esac

cargo build --release --quiet --manifest-path "$root/compiler/Cargo.toml" -p paco-driver ${PACO_NO_LLVM:+--no-default-features}
rm -rf "$dest"
mkdir -p "$dest/bin" "$dest/lib/paco/bin"
cp "$root/compiler/target/release/paco$exe" "$root/compiler/target/release/paco-compile$exe" "$dest/bin/"
cp "$rust_sysroot/lib/rustlib/$host/bin/rust-lld$exe" "$dest/lib/paco/bin/"
cp -r "$root/stdlib" "$dest/lib/paco/stdlib"

case "$host" in
  *-linux-*)
    mkdir -p "$dest/lib/paco/lib"
    cp "$rust_sysroot"/lib/libLLVM.so.* "$dest/lib/paco/lib/"
    for arch in x86_64 aarch64; do
      for env in musl gnu; do
        target="$arch-unknown-linux-$env"
        while IFS= read -r setting; do export "$setting"; done < <("$root/scripts/runtime-env.sh" "$target")
        cargo build --release --quiet --manifest-path "$root/runtime/Cargo.toml" -p paco-runtime-ffi --target "$target"
        mkdir -p "$dest/lib/paco/$target"
        cp "$root/runtime/target/$target/release/libpaco_runtime_ffi.a" "$dest/lib/paco/$target/libpaco_runtime.a"
        if [ "$env" = musl ]; then
          for file in crt1.o crti.o crtn.o crtbegin.o crtend.o libc.a libunwind.a; do
            cp "$rust_sysroot/lib/rustlib/$target/lib/self-contained/$file" "$dest/lib/paco/$target/"
          done
        fi
      done
    done
    ;;
  *)
    # paco-link's build script has built the host runtime into runtime/target.
    built=libpaco_runtime_ffi.a
    [ -z "$exe" ] || built=paco_runtime_ffi.lib
    mkdir -p "$dest/lib/paco/$host"
    cp "$root/runtime/target/$host/release/$built" "$dest/lib/paco/$host/libpaco_runtime.a"
    if [ -n "$exe" ]; then
      # The runtime's windows-sys links `windows.<version>.lib`, which its windows_<arch>_msvc crate ships.
      crate="windows_${host%%-*}_msvc"
      crate_version="$(sed -n "/^name = \"$crate\"\$/{n;s/^version = \"\(.*\)\"\$/\1/p;}" "$root/runtime/Cargo.lock")"
      registry="$(cygpath -u "${CARGO_HOME:-$HOME/.cargo}")/registry/src"
      cp "$registry"/*/"$crate-$crate_version"/lib/*.lib "$dest/lib/paco/$host/"
    fi
    ;;
esac
echo "$dest"
