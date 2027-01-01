#!/bin/sh
# Installs Paco on Linux and macOS. `paco update` runs it too.
#
#   curl -fsSL https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.sh | sh
#   curl -fsSL <the same> | sh -s -- --modify-path
#
#   --modify-path   add Paco to the PATH in your shell's profile
#   --print-latest  print the tag of the latest release and install nothing
#
# PACO_VERSION        the version to install, such as v0.1.0-rc.1; default: the latest
# PACO_HOME           where to install; default: ~/.paco
# PACO_DOWNLOAD_URL   where the releases' files are, in one directory per tag
# PACO_RELEASES_URL   the GitHub API that lists the releases
#
# Each version goes to PACO_HOME/<version>. PACO_HOME/current points to the one in
# use, and `bin` and `lib` go through it, so one rename changes both.
set -eu

releases_page=https://github.com/pacolang/paco/releases
tmp=""
locked=""

say() { printf '%s\n' "$*"; }

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

has() { command -v "$1" > /dev/null 2>&1; }

# download URL FILE
download() {
    if has curl; then
        case "$1" in
            https://*) curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$2" "$1" ;;
            *) curl -fsSL --retry 3 -o "$2" "$1" ;;
        esac
    elif has wget; then
        wget -q -O "$2" "$1"
    else
        fail "neither curl nor wget is on PATH: install one of them"
    fi
}

sha256() {
    if has sha256sum; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif has shasum; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        openssl dgst -sha256 "$1" | sed 's/.* //'
    fi
}

valid_tag() {
    printf '%s\n' "$1" | grep -q -E '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?$'
}

# The newest final release, and while there is none, the newest release candidate.
latest_tag() {
    list="$(mktemp)"
    download "${PACO_RELEASES_URL:-https://api.github.com/repos/pacolang/paco/releases}?per_page=100" "$list" || {
        rm -f "$list"
        fail "could not list the releases (GitHub limits how often an address may ask): set PACO_VERSION to a version from $releases_page"
    }
    tags="$(grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' "$list" | sed 's/"$//; s/.*"//')"
    rm -f "$list"
    tag="$(printf '%s\n' "$tags" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | head -n 1 || true)"
    [ -n "$tag" ] || tag="$(printf '%s\n' "$tags" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+-rc\.[0-9]+$' | head -n 1 || true)"
    [ -n "$tag" ] || fail "found no release in the list of releases: set PACO_VERSION to a version from $releases_page"
    printf '%s\n' "$tag"
}

# The target triple of this system, once what Paco needs from it is there.
host_target() {
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$os" in
        Linux | Darwin) ;;
        MINGW* | MSYS* | CYGWIN*) fail "on Windows, run this in PowerShell: irm https://raw.githubusercontent.com/pacolang/paco/main/scripts/install.ps1 | iex" ;;
        *) fail "there is no Paco release for $os, only for Linux, macOS and Windows" ;;
    esac
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) fail "there is no Paco release for $os on $arch, only for x86-64 and Arm64" ;;
    esac
    has tar || fail "tar is not on PATH: install it"
    has sha256sum || has shasum || has openssl ||
        fail "cannot check the download: install sha256sum, shasum or openssl"
    if [ "$os" = Linux ]; then
        libc="$(getconf GNU_LIBC_VERSION 2> /dev/null || true)"
        case "$libc" in
            "glibc "*)
                version="${libc#glibc }"
                major="${version%%.*}"
                minor="${version#*.}"
                minor="${minor%%.*}"
                if [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 34 ]; }; then
                    fail "Paco needs glibc 2.34 or newer, and this system has glibc $version"
                fi
                ;;
            *)
                if ldd --version 2>&1 | grep -q -i musl; then
                    fail "Paco needs glibc 2.34 or newer, and this system uses musl"
                fi
                ;;
        esac
        printf '%s\n' "$arch-unknown-linux-gnu"
    else
        # A shell under Rosetta says x86_64 on Apple silicon.
        if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2> /dev/null || true)" = 1 ]; then
            arch=aarch64
        fi
        xcode-select -p > /dev/null 2>&1 ||
            fail "Paco needs the Xcode Command Line Tools to link programs: run \`xcode-select --install\`, then run this again"
        printf '%s\n' "$arch-apple-darwin"
    fi
}

# Refuses to go on when `$home/$1` is something this script did not make.
check_link() {
    if [ -L "$home/$1" ]; then
        [ "$(readlink "$home/$1")" = "$2" ] || fail "$home/$1 is a link this script did not make: move it away"
    elif [ -e "$home/$1" ]; then
        fail "$home/$1 exists and is not a link this script made: move it away"
    fi
}

# Points `$home/current` at the directory `$1`, in one step.
switch_to() {
    for name in bin lib; do
        [ -L "$home/$name" ] || ln -s "current/$name" "$home/$name"
    done
    ln -s "$1" "$tmp/current"
    if [ -L "$home/current" ]; then
        # Without the option, mv would move the link into the directory it points to.
        mv -f -T "$tmp/current" "$home/current" 2> /dev/null || mv -f -h "$tmp/current" "$home/current"
    else
        mv -f "$tmp/current" "$home/current"
    fi
}

# One install into `$home` at a time: two would remove each other's version.
lock() {
    if ! mkdir "$home/.lock" 2> /dev/null; then
        # A lock left by an install that was killed is taken over, by one install only: `claim`
        # can be made once, and who holds the lock is read again once it is.
        holder="$(cat "$home/.lock/pid" 2> /dev/null || true)"
        if [ -z "$holder" ] || kill -0 "$holder" 2> /dev/null || ! mkdir "$home/.lock/claim" 2> /dev/null; then
            busy
        fi
        if [ "$(cat "$home/.lock/pid" 2> /dev/null || true)" != "$holder" ]; then
            rmdir "$home/.lock/claim"
            busy
        fi
    fi
    locked="$home/.lock"
    printf '%s\n' "$$" > "$locked/pid"
    rmdir "$locked/claim" 2> /dev/null || true
}

busy() {
    fail "another install into $home is running; if none is, remove $home/.lock"
}

# The profile of the user's shell, and the line that adds Paco to the PATH in it.
path_setting() {
    # The profile runs the line, so a directory of the user's choice is written in it as
    # literal text: `$` or a quote in its name stays what it is.
    if [ "$home" = "$HOME/.paco" ]; then
        # shellcheck disable=SC2016 # The profile expands it, not this script.
        line='export PATH="$HOME/.paco/bin:$PATH"'
        # shellcheck disable=SC2016
        fish_line='fish_add_path "$HOME/.paco/bin"'
    else
        line="export PATH='$(printf '%s' "$home/bin" | sed "s/'/'\\\\''/g")':\"\$PATH\""
        fish_line="fish_add_path '$(printf '%s' "$home/bin" | sed "s/\\\\/\\\\\\\\/g; s/'/\\\\'/g")'"
    fi
    shell="$(basename "${SHELL:-sh}")"
    case "$shell" in
        zsh) profile="${ZDOTDIR:-$HOME}/.zshrc" ;;
        bash)
            if [ "$(uname -s)" = Darwin ]; then profile="$HOME/.bash_profile"; else profile="$HOME/.bashrc"; fi
            ;;
        fish)
            profile="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
            line="$fish_line"
            ;;
        *) profile="$HOME/.profile" ;;
    esac
}

add_to_profile() {
    path_setting
    if ! grep -q -x -F "$line" "$profile" 2> /dev/null; then
        # shellcheck disable=SC2015 # Either failure is the same error.
        mkdir -p "$(dirname "$profile")" && printf '\n%s\n' "$line" >> "$profile" ||
            fail "could not write $profile; the version in use did not change"
        say "added Paco to the PATH in $profile: open a new shell to use it"
    fi
}

suggest_path() {
    path_setting
    case ":$PATH:" in
        *":$home/bin:"*) ;;
        *)
            say "to use paco, add it to your PATH (in $profile, to keep it):"
            say "    $line"
            ;;
    esac
}

install_paco() {
    target="$(host_target)"
    case "$home" in
        /*) ;;
        *) home="$(pwd)/$home" ;;
    esac
    check_link bin current/bin
    check_link lib current/lib
    # `current` leads to a version's directory, next to it.
    if [ -L "$home/current" ]; then
        case "$(readlink "$home/current")" in
            */*) fail "$home/current is a link this script did not make: move it away" ;;
        esac
    elif [ -e "$home/current" ]; then
        fail "$home/current exists and is not a link this script made: move it away"
    fi

    tag="${PACO_VERSION:-}"
    if [ -n "$tag" ]; then
        tag="v${tag#v}"
        valid_tag "$tag" || fail "PACO_VERSION is \`$PACO_VERSION\`, which is not a version such as v0.1.0"
    else
        tag="$(latest_tag)"
    fi
    version="${tag#v}"
    dir="$home/$version"
    if [ -e "$dir" ] && [ ! -f "$dir/.paco-install" ]; then
        fail "$dir exists and was not made by this script: move it away"
    fi
    mkdir -p "$home"
    lock
    tmp="$(mktemp -d "$home/.install.XXXXXX")"

    if [ -f "$dir/.paco-install" ] && "$dir/bin/paco" --version > /dev/null 2>&1; then
        say "paco $version is already downloaded"
    else
        archive="paco-$version-$target.tar.gz"
        url="${PACO_DOWNLOAD_URL:-$releases_page/download}/$tag"
        say "downloading paco $version for $target"
        download "$url/SHA256SUMS" "$tmp/SHA256SUMS" ||
            fail "could not download $url/SHA256SUMS: is $tag a release? See $releases_page"
        download "$url/$archive" "$tmp/$archive" || fail "could not download $url/$archive; nothing was installed"
        expected="$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1; exit }' "$tmp/SHA256SUMS")"
        [ -n "$expected" ] || fail "SHA256SUMS of $tag has no line for $archive; nothing was installed"
        actual="$(sha256 "$tmp/$archive")"
        [ "$actual" = "$expected" ] ||
            fail "the checksum of $archive is $actual, and SHA256SUMS says $expected; nothing was installed"
        tar -xzf "$tmp/$archive" -C "$tmp" || fail "could not extract $archive; nothing was installed"
        new="$tmp/paco-$version-$target"
        printf '%s\n' "$tag" > "$new/.paco-install"
        output="$("$new/bin/paco" --version 2>&1)" ||
            fail "the downloaded paco does not run on this system; nothing was installed: $output"
        # One that is there and does not run is moved aside, and deleted only once the new one
        # is in its place: `current` may lead to it.
        if [ -e "$dir" ]; then mv "$dir" "$tmp/replaced"; fi
        mv "$new" "$dir"
    fi

    # With no home directory there is no profile to speak of.
    if [ "$modify_path" = yes ] && [ -n "${HOME:-}" ]; then add_to_profile; fi
    switch_to "$version"
    say "paco $version is installed in $dir"

    # The versions this script installed before are no longer in use.
    for old in "$home"/*/.paco-install; do
        old="${old%/.paco-install}"
        if [ "$old" != "$dir" ] && [ ! -L "$old" ] && [ -f "$old/.paco-install" ]; then
            # The new version is in use by now: what is left over does not make the install fail.
            if rm -rf "$old"; then
                say "removed paco ${old##*/}"
            else
                say "warning: could not remove all of $old" >&2
            fi
        fi
    done
    if [ "$modify_path" = no ] && [ -n "${HOME:-}" ]; then suggest_path; fi
}

cleanup() {
    # A version moved aside goes back when nothing took its place.
    if [ -n "$tmp" ] && [ -e "$tmp/replaced" ] && [ ! -e "$dir" ]; then mv "$tmp/replaced" "$dir"; fi
    rm -rf "$tmp" "$locked"
}

main() {
    modify_path=no
    print_latest=no
    for argument in "$@"; do
        case "$argument" in
            --modify-path) modify_path=yes ;;
            --print-latest) print_latest=yes ;;
            *) fail "unknown option $argument: the options are --modify-path and --print-latest" ;;
        esac
    done
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    if [ "$print_latest" = yes ]; then
        latest_tag
        return
    fi
    [ -n "${PACO_HOME:-}" ] || [ -n "${HOME:-}" ] || fail "set HOME or PACO_HOME to say where to install"
    home="${PACO_HOME:-$HOME/.paco}"
    install_paco
}

# The last line: a script cut short by the download does nothing.
main "$@"
