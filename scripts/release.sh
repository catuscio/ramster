#!/bin/sh
# Build the release archive for a tag or commit, with build paths removed.
#
#   scripts/release.sh v0.2.2 /tmp/out
#
# The binary must not carry the builder's home folder: dependencies embed their
# source paths in panic messages. The build runs in a neutral folder with the
# paths remapped, and this script fails if any /Users/ path is left.
set -eu

ref="${1:?usage: scripts/release.sh <tag-or-commit> <output-dir>}"
out="${2:?usage: scripts/release.sh <tag-or-commit> <output-dir>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
build="$(mktemp -d /tmp/ramster-release.XXXXXX)"
trap 'rm -rf "$build"' EXIT

git -C "$root" rev-parse --verify --quiet "$ref^{commit}" >/dev/null || {
    echo "release: no such tag or commit: $ref (try: git fetch --tags)" >&2
    exit 1
}
git -C "$root" archive "$ref" | tar -x -C "$build"
(
    cd "$build"
    RUSTFLAGS="--remap-path-prefix=$HOME=~ --remap-path-prefix=$build=." cargo build --release --quiet
)
bin="$build/target/release/ramster"

if strings -a "$bin" | grep -q "/Users/"; then
    echo "release: the binary still contains a /Users/ path" >&2
    strings -a "$bin" | grep -m3 "/Users/" >&2
    exit 1
fi

archive="ramster-aarch64-apple-darwin.tar.gz"
mkdir -p "$out"
tar -czf "$out/$archive" -C "$build/target/release" ramster
(cd "$out" && shasum -a 256 "$archive" > "$archive.sha256")
echo "$("$bin" --version): $out/$archive"
cat "$out/$archive.sha256"
