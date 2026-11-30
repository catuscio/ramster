#!/bin/sh
# Install the ramster binary from the latest GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/catuscio/ramster/main/install.sh | sh
#
# Environment:
#   RAMSTER_INSTALL_DIR   where the binary goes (default: ~/.local/bin)
#   RAMSTER_RELEASE_BASE  where the release files are (default: the latest GitHub release)
set -eu

repo="catuscio/ramster"
dir="${RAMSTER_INSTALL_DIR:-$HOME/.local/bin}"
base="${RAMSTER_RELEASE_BASE:-https://github.com/$repo/releases/latest/download}"

fail() {
    echo "ramster install: $1" >&2
    exit 1
}

[ "$(uname -s)" = "Darwin" ] || fail "ramster runs on macOS only"

case "$(uname -m)" in
    arm64) target="aarch64-apple-darwin" ;;
    *) fail "no prebuilt binary for $(uname -m) yet. With Rust installed, run: cargo install --git https://github.com/$repo" ;;
esac

archive="ramster-$target.tar.gz"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "downloading $archive"
curl -fsSL "$base/$archive" -o "$tmp/$archive" || fail "could not download $base/$archive"
curl -fsSL "$base/$archive.sha256" -o "$tmp/$archive.sha256" || fail "could not download the checksum"

want="$(cut -d' ' -f1 "$tmp/$archive.sha256")"
have="$(shasum -a 256 "$tmp/$archive" | cut -d' ' -f1)"
[ "$want" = "$have" ] || fail "checksum mismatch: expected $want, got $have"

tar -xzf "$tmp/$archive" -C "$tmp"
mkdir -p "$dir"
install -m 755 "$tmp/ramster" "$dir/ramster"

echo "installed $("$dir/ramster" --version) to $dir/ramster"
case ":$PATH:" in
    *":$dir:"*) echo "run: ramster" ;;
    *) echo "$dir is not on your PATH. Add this to your shell profile:"
       echo "  export PATH=\"$dir:\$PATH\"" ;;
esac
