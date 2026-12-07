#!/usr/bin/env bash
# Builds and installs into <prefix> the LLVM that `paco-codegen-llvm` links
# statically for the release archives (#157): LLVM 18.1.8, static libraries
# only, the X86 and AArch64 targets, and no optional dependency (zlib, zstd,
# libxml2, terminfo, libffi, libedit), so `paco-compile` needs nothing new at
# run time. With no shared libLLVM in <prefix>, llvm-sys falls back from its
# preferred dynamic link to the static one. Point `LLVM_SYS_181_PREFIX` at
# <prefix> to build paco against it.
#
# On Windows, run it from an MSVC developer environment (vcvars64.bat).
set -euo pipefail

version=18.1.8
sha256=0b58557a6d32ceee97c8d533a59b9212d87e0fc4d2833924eb6c611247db2f2a
prefix="${1:?usage: build-llvm.sh <prefix>}"
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) windows=1; prefix="$(cygpath -m "$prefix")" ;;
  *) windows="" ;;
esac

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
tarball="llvm-project-$version.src.tar.xz"
curl -fsSL --retry 3 -o "$tarball" "https://github.com/llvm/llvm-project/releases/download/llvmorg-$version/$tarball"
if command -v sha256sum > /dev/null; then actual="$(sha256sum "$tarball")"; else actual="$(shasum -a 256 "$tarball")"; fi
if [ "${actual%% *}" != "$sha256" ]; then
  echo "$tarball: SHA-256 ${actual%% *}, expected $sha256" >&2
  exit 1
fi
src="llvm-project-$version.src"
tar xJf "$tarball" --exclude="$src/llvm/test" --exclude="$src/llvm/unittests" --exclude="$src/llvm/docs" \
  "$src/llvm" "$src/cmake" "$src/third-party"
rm "$tarball"

flags=()
if [ -n "$windows" ]; then
  flags+=(-DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl)
fi
case "$(uname -s)" in
  # Build paco with the same MACOSX_DEPLOYMENT_TARGET; 11.0 is Rust's own default for aarch64-apple-darwin.
  Darwin) flags+=(-DCMAKE_OSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}") ;;
esac
cmake -G Ninja -S "$src/llvm" -B build "${flags[@]}" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$prefix" \
  -DLLVM_TARGETS_TO_BUILD="X86;AArch64" \
  -DLLVM_ENABLE_ASSERTIONS=OFF \
  -DLLVM_ENABLE_BINDINGS=OFF \
  -DLLVM_INCLUDE_BENCHMARKS=OFF \
  -DLLVM_INCLUDE_DOCS=OFF \
  -DLLVM_INCLUDE_EXAMPLES=OFF \
  -DLLVM_INCLUDE_TESTS=OFF \
  -DLLVM_ENABLE_FFI=OFF \
  -DLLVM_ENABLE_LIBEDIT=OFF \
  -DLLVM_ENABLE_LIBPFM=OFF \
  -DLLVM_ENABLE_LIBXML2=OFF \
  -DLLVM_ENABLE_TERMINFO=OFF \
  -DLLVM_ENABLE_Z3_SOLVER=OFF \
  -DLLVM_ENABLE_ZLIB=OFF \
  -DLLVM_ENABLE_ZSTD=OFF
ninja -C build install-llvm-libraries install-llvm-headers install-llvm-config
echo "$prefix"
