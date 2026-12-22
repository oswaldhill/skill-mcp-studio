#!/usr/bin/env bash
# Prepare frontend/CLI inputs and package a signed, notarized macOS .app.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

if [ "${1:-}" = "--prepare-only" ]; then
  exec cargo xtask prepare
fi

cargo xtask prepare
APP="src-tauri/target/release/bundle/macos/skill-mcp-studio.app"
if [ ! -d "$APP" ]; then
  cat >&2 <<'EOF'
Missing signed/notarized .app. Build, sign, and notarize it with the macOS
workflow first, then run `cargo xtask release-dmg` and `cargo xtask release-zip`.
EOF
  exit 2
fi

cargo xtask release-dmg
cargo xtask release-zip
