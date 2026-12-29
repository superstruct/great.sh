#!/usr/bin/env bash
# Checks that a release binary starts on the systems it is published for.
#
# Usage: smoke-test.sh path/to/great-{linux,macos}-{x86_64,aarch64}
#
# Linux binaries run in the oldest distributions we support, so Docker is needed.
set -euo pipefail

binary="$1"
asset="$(basename "$binary")"
dir="$(cd "$(dirname "$binary")" && pwd)"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../../Cargo.toml" | head -n 1)"

# expect_version COMMAND...: the command must print the version in Cargo.toml.
expect_version() {
    local output
    output="$("$@" --version)"
    if [ "$output" != "great $version" ]; then
        echo "expected 'great $version', got '$output'" >&2
        exit 1
    fi
    echo "ok: $output"
}

chmod +x "$binary"
case "$asset" in
    great-linux-*)
        if readelf -lW "$binary" | grep -q INTERP; then
            echo "$asset is not statically linked" >&2
            exit 1
        fi
        for image in debian:12 ubuntu:22.04 rockylinux:9 alpine:3.22; do
            echo "== $image"
            run=(docker run --rm --volume "$dir:/dist:ro" "$image" "/dist/$asset")
            expect_version "${run[@]}"
            "${run[@]}" template list >/dev/null
        done
        ;;
    great-macos-*)
        arch="${asset#great-macos-}"
        [ "$arch" != aarch64 ] || arch=arm64
        lipo "$binary" -verify_arch "$arch"
        # x86_64 runs under Rosetta, which GitHub's arm64 images include.
        expect_version arch "-$arch" "$dir/$asset"
        ;;
    *)
        echo "unknown asset: $asset" >&2
        exit 1
        ;;
esac
