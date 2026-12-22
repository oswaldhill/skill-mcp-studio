#!/usr/bin/env bash
# Thin Rust-only release helper. Public release assembly runs in GitHub Actions.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

usage() {
  cat <<'EOF'
Usage:
  scripts/release.sh --bump <major|minor|patch> [--dry-run]
  scripts/release.sh --verify [--json]
  scripts/release.sh --ci

Version bumping, verification, tagging, and Release publication are split into
explicit steps. Public v1.0 releases are assembled by .github/workflows/release.yml.
EOF
}

if [ "$#" -eq 0 ]; then
  usage
  exit 2
fi

check_macos_keychain() {
  if [[ "$(uname -s)" == "Darwin" && -x "$ROOT/scripts/macos_keychain_guard.sh" ]]; then
    if ! "$ROOT/scripts/macos_keychain_guard.sh" check >/dev/null 2>&1; then
      echo "错误：macOS 钥匙串搜索列表异常，请先运行 scripts/macos_keychain_guard.sh repair 后重试。" >&2
      exit 2
    fi
  fi
}

case "$1" in
  --bump)
    check_macos_keychain
    shift
    exec cargo xtask bump-version --bump "$@"
    ;;
  --verify)
    check_macos_keychain
    shift
    exec cargo xtask verify "$@"
    ;;
  --ci)
    check_macos_keychain
    shift
    exec cargo xtask ci "$@"
    ;;
  -h|--help)
    usage
    ;;
  *)
    usage >&2
    exit 2
    ;;
esac
