#!/usr/bin/env bash
# Verify GUI/CLI snapshot consistency through the Rust test suite.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

exec cargo test -p sms-audit --test gui_consistency
