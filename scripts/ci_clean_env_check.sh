#!/usr/bin/env bash
# Run the Rust CI gate with an isolated HOME while reusing the installed Rust toolchain.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ORIGINAL_HOME="${HOME}"
CARGO_HOME_DIR="${CARGO_HOME:-$ORIGINAL_HOME/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-$ORIGINAL_HOME/.rustup}"
export PATH="$CARGO_HOME_DIR/bin:$PATH"

TMP_HOME="$(mktemp -d)"
cleanup() { rm -rf "$TMP_HOME"; }
trap cleanup EXIT

echo "==> clean environment check (HOME=$TMP_HOME)"
HOME="$TMP_HOME" CARGO_HOME="$CARGO_HOME_DIR" RUSTUP_HOME="$RUSTUP_HOME_DIR" \
  cargo xtask ci
echo "==> clean environment check passed"
