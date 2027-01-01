#!/usr/bin/env bash
# Installs the archive in <dir> with the install script, piped as a user runs it,
# then makes, runs and builds a project with the installed paco. <dir> holds this
# host's archive and its `.sha256`, as the release workflow makes them. On Linux
# all of it runs in an image that has nothing but what the script needs.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
archives="$(cd "${1:?usage: check-install.sh <dir with the archive>}" && pwd)"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/compiler/Cargo.toml" | head -1)"

case "$(uname -s)" in
  Linux)
    if [ -z "${PACO_IN_IMAGE:-}" ]; then
      exec docker run --rm -e PACO_IN_IMAGE=1 -v "$root:/repo:ro" -v "$archives:/archives:ro" ubuntu:22.04 bash -c '
        apt-get update -qq > /dev/null &&
        apt-get install -y -qq --no-install-recommends curl ca-certificates > /dev/null &&
        /repo/scripts/check-install.sh /archives'
    fi
    ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/releases/v$version" "$tmp/home"
cp "$archives"/paco-* "$tmp/releases/v$version/"
cat "$archives"/*.sha256 > "$tmp/releases/v$version/SHA256SUMS"

export PACO_VERSION="v$version"
export PACO_HOME="$tmp/paco"
exe=""
case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*)
    exe=.exe
    PACO_DOWNLOAD_URL="file:///$(cygpath -m "$tmp/releases")"
    PACO_HOME="$(cygpath -m "$tmp/paco")"
    export PACO_DOWNLOAD_URL
    install() {
      env -u PSModulePath powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \
        "\$ErrorActionPreference = 'Stop'; Get-Content -Raw -LiteralPath '$(cygpath -w "$root/scripts/install.ps1")' | Invoke-Expression"
    }
    # The MSVC tools are found through the system environment, so only PATH is narrowed.
    installed() { PATH="$PACO_HOME/bin" HOME="$tmp/home" "$PACO_HOME/bin/paco.exe" "$@"; }
    ;;
  *)
    export PACO_DOWNLOAD_URL="file://$tmp/releases"
    install() { HOME="$tmp/home" sh < "$root/scripts/install.sh"; }
    installed() { env -i PATH="$PACO_HOME/bin" HOME="$tmp/home" paco "$@"; }
    ;;
esac

install
again="$(install)"
grep -q "already downloaded" <<< "$again"
[ "$(installed --version | tr -d '\r')" = "paco $version" ]
cd "$tmp"
installed new hello > /dev/null
cd hello
# Assigned first, so that a program that prints the text and then fails is a failure.
out="$(installed run | tr -d '\r')"
[ "$out" = "Hello, world!" ]
installed build --release
out="$("./hello$exe" | tr -d '\r')"
[ "$out" = "Hello, world!" ]
echo "install OK: paco $version"
