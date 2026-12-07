#!/usr/bin/env bash
# Checks a distribution from scripts/dist.sh: its file list, and that its
# `paco` builds and runs a program with only the distribution on PATH and
# no rustup in HOME, taking the platform's own SDK from the Xcode command
# line tools on macOS and the MSVC build tools on Windows. `paco build
# --release` must build with LLVM, or, with PACO_NO_LLVM set as for dist.sh,
# print the note that it built with Cranelift. On Linux it also builds for
# the other architecture.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
dist="$(cd "${1:?usage: check-dist.sh <dist dir>}" && pwd)"
case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW* | MSYS* | CYGWIN*) os=windows ;;
  *) echo "unsupported host: $(uname -s)" >&2; exit 1 ;;
esac
host_arch="$(uname -m)"
[ "$host_arch" != arm64 ] || host_arch=aarch64
exe=""
[ "$os" != windows ] || exe=.exe

expected="bin/paco$exe
bin/paco-compile$exe
lib/paco/bin/rust-lld$exe"
case "$os" in
  linux)
    for arch in aarch64 x86_64; do
      expected+="
lib/paco/$arch-unknown-linux-gnu/libpaco_runtime.a"
      for file in crt1.o crtbegin.o crtend.o crti.o crtn.o libc.a libpaco_runtime.a libunwind.a; do
        expected+="
lib/paco/$arch-unknown-linux-musl/$file"
      done
    done
    expected+="
$(cd "$dist" && ls lib/paco/lib/libLLVM.so.*)"
    ;;
  macos)
    expected+="
lib/paco/$host_arch-apple-darwin/libpaco_runtime.a"
    ;;
  windows)
    expected+="
lib/paco/$host_arch-pc-windows-msvc/libpaco_runtime.a
$(cd "$dist" && ls lib/paco/"$host_arch"-pc-windows-msvc/windows.*.lib)"
    ;;
esac
expected+="
$(cd "$root/stdlib" && find . -type f | sed 's|^\./|lib/paco/stdlib/|')"
actual="$(cd "$dist" && find . -type f | sed 's|^\./||' | LC_ALL=C sort)"

if [ ! -d "$dist/lib/paco/stdlib/core" ]; then
  echo "missing lib/paco/stdlib/core: the distribution does not ship stdlib" >&2
  exit 1
fi
if [ "$actual" != "$(echo "$expected" | LC_ALL=C sort)" ]; then
  diff <(echo "$expected" | LC_ALL=C sort) <(echo "$actual") >&2 || true
  echo "unexpected distribution layout" >&2
  exit 1
fi

if [ "$os" = linux ]; then
  # Only what every glibc system has: a static LLVM must not bring zlib, zstd, libxml2, terminfo or libffi.
  unexpected="$(readelf -d "$dist/bin/paco-compile" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' \
    | grep -v -E '^(ld-linux.*|lib(c|m|dl|rt|pthread|gcc_s|stdc\+\+)\.so\.[0-9]+)$' || true)"
  if [ -n "$unexpected" ]; then
    echo "paco-compile needs shared libraries a system may not have: $unexpected" >&2
    exit 1
  fi
fi

home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
printf 'fn main() {\n    print(42)\n}\n' > "$home/main.paco"
dist_paco() {
  if [ "$os" = windows ]; then
    # The MSVC tools are found through the system environment, so only PATH is narrowed.
    PATH="$dist/bin" HOME="$home" "$dist/bin/paco$exe" "$@"
  else
    env -i PATH="$dist/bin" HOME="$home" paco "$@"
  fi
}

dist_paco build "$home/main.paco"
[ "$("$home/main$exe" | tr -d '\r')" = 42 ]
[ "$(dist_paco run "$home/main.paco" | tr -d '\r')" = 42 ]
rm "$home/main$exe"
dist_paco build --release "$home/main.paco" 2> "$home/release.stderr"
[ "$("$home/main$exe" | tr -d '\r')" = 42 ]
if [ -n "${PACO_NO_LLVM:-}" ]; then
  grep -q "no LLVM backend" "$home/release.stderr"
elif [ -s "$home/release.stderr" ]; then
  cat "$home/release.stderr" >&2
  echo "paco build --release did not build with LLVM" >&2
  exit 1
fi
if [ "$os" = linux ]; then
  other_arch="aarch64"
  [ "$host_arch" != aarch64 ] || other_arch="x86_64"
  qemu="$(command -v "qemu-$other_arch" || true)"
  dist_paco build --target "$other_arch-unknown-linux" "$home/main.paco"
  if [ -n "$qemu" ]; then
    [ "$("$qemu" "$home/main")" = 42 ]
  else
    echo "skipped running the $other_arch binary: qemu-$other_arch not installed"
  fi
fi
echo "distribution OK: $dist"
