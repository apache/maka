#!/usr/bin/env bash
# Builds a Rust example with no network after `nsh vendor` (nsh #7091).
# Linux only: `unshare -rn` gives the build an empty network namespace,
# and an empty CARGO_HOME leaves Cargo no registry cache to fall back on.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
example="${1:-$root/examples/rust-exports}"
cargo build -p nsh-cli
nsh="$root/target/debug/nsh"
home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
cd "$example"
"$nsh" vendor
unshare -rn env CARGO_HOME="$home" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
  "$nsh" build --offline
echo "offline build of $example passed"
