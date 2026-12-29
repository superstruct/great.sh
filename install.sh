#!/bin/sh
set -eu

# great.sh installer
# Usage: curl -fsSL https://great.sh/install.sh | sh
#
# The binary is checked against the SHA256SUMS file published with the release
# and nothing is installed unless it matches. That detects corruption. To check
# that a binary was built by this repository's release workflow, use the
# GitHub CLI:
#
#   gh attestation verify "$(command -v great)" --repo superstruct/great.sh \
#       --signer-workflow superstruct/great.sh/.github/workflows/release.yml
#
# Environment:
#   GREAT_INSTALL_DIR           Where to install (default: ~/.local/bin).
#   GREAT_VERSION               Release tag to install, e.g. v0.6.0 (default: latest).
#   GREAT_ALLOW_NO_CHECKSUMS=1  Also install releases that have no SHA256SUMS file
#                               (v0.5.1 and older), without verification. This never
#                               excuses a mismatch or a missing entry.

REPO="superstruct/great.sh"
RELEASES="https://github.com/${REPO}/releases"
CHECKSUMS="SHA256SUMS"
TMP=""
STAGED=""

fail() {
    echo "Error: $*" >&2
    exit 1
}

cleanup() {
    if [ -n "$TMP" ]; then rm -rf "$TMP"; fi
    if [ -n "$STAGED" ]; then rm -f "$STAGED"; fi
}

# download URL FILE: fails on HTTP errors, so an error page is never kept.
download() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        fail "curl or wget required"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum <"$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 <"$1" | cut -d ' ' -f 1
    else
        fail "sha256sum or shasum required to verify the download"
    fi
}

# verify FILE ASSET: the manifest must hold exactly one matching entry.
verify() {
    # The file name follows the digest, with a leading '*' in binary mode.
    expected="$(awk -v asset="$2" \
        '{ name = $2; sub(/^\*/, "", name) } name == asset { print $1 }' \
        "$TMP/$CHECKSUMS")"
    [ -n "$expected" ] || fail "$CHECKSUMS has no entry for $2; nothing was installed"

    actual="$(sha256 "$1")"
    [ -n "$actual" ] || fail "could not compute the checksum of $2; nothing was installed"
    if [ "$actual" != "$expected" ]; then
        fail "checksum mismatch for $2; nothing was installed
  expected: $expected
  actual:   $actual"
    fi
}

main() {
    install_dir="${GREAT_INSTALL_DIR:-$HOME/.local/bin}"

    echo "Installing great.sh..."
    echo

    # Detect platform
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Linux) os="linux" ;;
        Darwin) os="macos" ;;
        *) fail "unsupported OS: $os" ;;
    esac

    case "$arch" in
        x86_64 | amd64) arch="x86_64" ;;
        aarch64 | arm64) arch="aarch64" ;;
        *) fail "unsupported architecture: $arch" ;;
    esac

    asset="great-${os}-${arch}"
    echo "  Platform: ${os}/${arch}"

    if [ -n "${GREAT_VERSION:-}" ]; then
        base_url="${RELEASES}/download/v${GREAT_VERSION#v}"
    else
        base_url="${RELEASES}/latest/download"
    fi
    echo "  Downloading from: ${base_url}/${asset}"

    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    TMP="$(mktemp -d)"

    download "${base_url}/${asset}" "$TMP/$asset" ||
        fail "download failed: ${base_url}/${asset}"

    if download "${base_url}/${CHECKSUMS}" "$TMP/$CHECKSUMS"; then
        verify "$TMP/$asset" "$asset"
        echo "  Checksum verified"
    elif [ "${GREAT_ALLOW_NO_CHECKSUMS:-}" = "1" ]; then
        echo "  Warning: no $CHECKSUMS could be downloaded; installing without verification" >&2
    else
        fail "could not download ${base_url}/${CHECKSUMS}; nothing was installed
  Releases up to v0.5.1 were published without checksums. To install one of them
  without verification, set GREAT_ALLOW_NO_CHECKSUMS=1."
    fi

    # Complete the file next to its destination, then rename it into place, so an
    # existing binary is replaced atomically even while it is running.
    mkdir -p "$install_dir"
    STAGED="$(mktemp "$install_dir/.great-install.XXXXXX")"
    cat "$TMP/$asset" >"$STAGED"
    chmod 755 "$STAGED"
    mv -f "$STAGED" "$install_dir/great"
    STAGED=""

    echo
    echo "  Installed to: $install_dir/great"

    # Check if install dir is in PATH
    case ":$PATH:" in
        *":$install_dir:"*) ;;
        *)
            echo
            echo "  Warning: $install_dir is not in your PATH."
            echo "  Add this to your shell profile:"
            echo "    export PATH=\"$install_dir:\$PATH\""
            ;;
    esac

    echo
    echo "  Run 'great init' to get started!"
}

main "$@"
