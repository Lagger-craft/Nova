#!/usr/bin/env bash
# Builds dist/nova-<version>-linux-<arch>.tar.gz containing
# nova-<version>/{nova,nova-server,nova.desktop,nova.png}:
# the app and the server its agents run in, so they outlive it.
#
#   packaging/linux/package.sh x86_64-unknown-linux-gnu 0.1.0
#
# Set GENTLE_BIN=<path> to package an already-built binary instead of running
# `cargo build --profile dist --target <target-triple>` (the shipping profile),
# and GENTLE_SERVER_BIN=<path> for the server.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <target-triple> <version>" >&2
  exit 2
fi
target="$1"
version="$2"
case "$target" in
  x86_64-unknown-linux-gnu) arch=x86_64 ;;
  aarch64-unknown-linux-gnu) arch=aarch64 ;;
  *) echo "unsupported Linux target: $target" >&2; exit 2 ;;
esac

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

if [[ -n "${GENTLE_BIN:-}" ]]; then
  binary="$GENTLE_BIN"
else
  cargo build --profile dist --locked -p nova --target "$target"
  binary="target/$target/dist/nova"
fi
[[ -x "$binary" ]] || { echo "missing binary: $binary" >&2; exit 1; }
if [[ -n "${GENTLE_SERVER_BIN:-}" ]]; then
  server="$GENTLE_SERVER_BIN"
else
  cargo build --profile dist --locked -p nova-server --target "$target"
  server="target/$target/dist/nova-server"
fi
[[ -x "$server" ]] || { echo "missing server: $server" >&2; exit 1; }

name="nova-$version"
stage="dist/$name"
rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/nova"
install -m 755 "$server" "$stage/nova-server"
install -m 644 packaging/linux/nova.desktop "$stage/nova.desktop"
install -m 644 packaging/icons/icon-512.png "$stage/nova.png"

tarball="dist/$name-linux-$arch.tar.gz"
rm -f "$tarball"
tar -C dist -czf "$tarball" "$name"
echo "$tarball"
