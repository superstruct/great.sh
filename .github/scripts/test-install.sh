#!/usr/bin/env bash
# Tests install.sh against fake releases served from a local HTTP server.
#
# install.sh has no way to override its download location, on purpose. Here it
# runs with a PATH that holds only the tools it needs, where curl and wget are
# wrappers that send github.com requests to the local server.
#
# Usage: test-install.sh [shell...]   (default: every shell found of sh, dash, bash)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d)"
server_pid=""
cleanup() {
    if [ -n "$server_pid" ]; then kill "$server_pid" 2>/dev/null || true; fi
    rm -rf "$work"
}
trap cleanup EXIT

case "$(uname -s)" in Linux) os=linux ;; Darwin) os=macos ;; *) echo "unsupported OS" >&2; exit 1 ;; esac
case "$(uname -m)" in x86_64) arch=x86_64 ;; *) arch=aarch64 ;; esac
asset="great-$os-$arch"

digest() { python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$1"; }

# release TAG CONTENT: publish a fake release with a correct SHA256SUMS.
www="$work/www/superstruct/great.sh/releases"
release() {
    mkdir -p "$www/download/$1"
    printf '%s' "$2" >"$www/download/$1/$asset"
    printf '%064d  great-other-platform\n%s  %s\n' 0 "$(digest "$www/download/$1/$asset")" "$asset" \
        >"$www/download/$1/SHA256SUMS"
}

release v1.0.0 "new binary"
mkdir -p "$www/latest"
ln -s ../download/v1.0.0 "$www/latest/download"

release v1.0.1 "binary-mode manifest"
sed "s/  $asset/ *$asset/" "$www/download/v1.0.1/SHA256SUMS" >"$work/sums"
mv "$work/sums" "$www/download/v1.0.1/SHA256SUMS"

release v1.1.0 "new binary"
printf 'tampered' >"$www/download/v1.1.0/$asset"

release v1.2.0 "new binary"
printf '%064d  %s.sig\n' 0 "$asset" >"$www/download/v1.2.0/SHA256SUMS"

release v1.3.0 "new binary"
: >"$www/download/v1.3.0/SHA256SUMS"

release v0.5.1 "old release"
rm "$www/download/v0.5.1/SHA256SUMS"

python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$work/www" >"$work/server.out" 2>"$work/server.log" &
server_pid=$!
port=""
for _ in $(seq 100); do
    port="$(sed -n 's/.* port \([0-9]*\) .*/\1/p' "$work/server.out")"
    [ -z "$port" ] || break
    sleep 0.1
done
[ -n "$port" ] || { echo "local server did not start" >&2; exit 1; }

# toolbox DIR TOOL...: a PATH directory with only these tools.
toolbox() {
    local dir="$1" tool path
    shift
    mkdir -p "$dir"
    for tool in uname mktemp rm mkdir mv cat chmod cut awk "$@"; do
        path="$(type -P "$tool")" || return 1
        case "$tool" in
            curl | wget)
                cat >"$dir/$tool" <<EOF
#!$(type -P bash)
exec "$path" "\${@/#https:\/\/github.com\//http://127.0.0.1:$port/}"
EOF
                chmod +x "$dir/$tool"
                ;;
            *) ln -s "$path" "$dir/$tool" ;;
        esac
    done
}

failures=0
# check NAME ok|fail EXPECTED_BINARY EXPECTED_OUTPUT [VAR=VALUE...]
check() {
    local name="$1" want="$2" binary="$3" message="$4" result=ok problem=""
    shift 4
    local dir="$work/install"
    rm -rf "$dir"
    mkdir -p "$dir"
    printf 'previous' >"$dir/great"

    env -i PATH="$tools" HOME="$work/home" GREAT_INSTALL_DIR="$dir" "$@" \
        "$shell" "$root/install.sh" >"$work/out" 2>&1 || result=fail

    [ "$result" = "$want" ] || problem="exit status: want $want, got $result"
    [ "$(cat "$dir/great")" = "$binary" ] || problem="wrong binary: $(cat "$dir/great")"
    [ "$(find "$dir" -type f | wc -l)" -eq 1 ] || problem="stray files were left behind"
    grep -qF -- "$message" "$work/out" || problem="output lacks '$message'"
    if [ "$want" = ok ] && [ ! -x "$dir/great" ]; then problem="not executable"; fi

    if [ -n "$problem" ]; then
        failures=$((failures + 1))
        echo "FAIL  $label: $name: $problem"
        sed 's/^/      /' "$work/out"
    else
        echo "ok    $label: $name"
    fi
}

suite() {
    check "latest release" ok "new binary" "Checksum verified"
    check "pinned version" ok "new binary" "Checksum verified" GREAT_VERSION=1.0.0
    check "binary-mode manifest" ok "binary-mode manifest" "Checksum verified" GREAT_VERSION=v1.0.1
    check "tampered binary" fail previous "checksum mismatch" GREAT_VERSION=v1.1.0
    check "missing checksum entry" fail previous "has no entry" GREAT_VERSION=v1.2.0
    check "empty checksum file" fail previous "has no entry" GREAT_VERSION=v1.3.0
    check "HTTP 404" fail previous "download failed" GREAT_VERSION=v9.9.9
    check "release without checksums" fail previous "GREAT_ALLOW_NO_CHECKSUMS=1" GREAT_VERSION=v0.5.1
    check "release without checksums, opted out" ok "old release" "without verification" \
        GREAT_VERSION=v0.5.1 GREAT_ALLOW_NO_CHECKSUMS=1
    # The opt-out must not excuse a release whose checksums are wrong.
    check "tampered binary, opted out" fail previous "checksum mismatch" \
        GREAT_VERSION=v1.1.0 GREAT_ALLOW_NO_CHECKSUMS=1
    check "missing entry, opted out" fail previous "has no entry" \
        GREAT_VERSION=v1.2.0 GREAT_ALLOW_NO_CHECKSUMS=1
}

if [ $# -eq 0 ]; then
    for candidate in sh dash bash; do
        if type -P "$candidate" >/dev/null; then set -- "$@" "$candidate"; fi
    done
fi

for name in "$@"; do
    shell="$(type -P "$name")"
    for fetcher in curl wget; do
        for hasher in sha256sum shasum; do
            tools="$work/tools-$name-$fetcher-$hasher"
            label="$name/$fetcher/$hasher"
            if toolbox "$tools" "$fetcher" "$hasher"; then
                suite
            else
                echo "skip  $label: tool not installed"
            fi
        done
    done
    tools="$work/tools-$name-no-hasher"
    label="$name/curl/none"
    toolbox "$tools" curl
    check "no SHA-256 tool" fail previous "sha256sum or shasum required"
done

if [ "$failures" -ne 0 ]; then
    echo "$failures installer test(s) failed" >&2
    exit 1
fi
echo "all installer tests passed"
