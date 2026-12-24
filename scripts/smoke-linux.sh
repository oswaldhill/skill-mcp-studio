#!/usr/bin/env bash
set -euo pipefail

ARTIFACT_DIR="${1:-release/linux-x64}"
EVIDENCE_DIR="${2:-smoke-evidence/linux}"
EXPECTED_TAG="${EXPECTED_TAG:-v1.0.2}"
EXPECTED_VERSION="${EXPECTED_VERSION:-1.0.2}"
EXPECTED_BUILD="${EXPECTED_BUILD:-250}"
EXPECTED_STATUS_TAG="${EXPECTED_STATUS_TAG:-$EXPECTED_TAG}"
EXPECTED_COMMIT="${EXPECTED_COMMIT:-}"

mkdir -p "$EVIDENCE_DIR/logs" "$EVIDENCE_DIR/screenshots"
LOG="$EVIDENCE_DIR/logs/smoke.log"
: > "$LOG"

log() {
  printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" | tee -a "$LOG"
}

fail() {
  log "FAIL: $*"
  exit 1
}

assert_file() {
  [ -f "$1" ] || fail "missing file: $1"
}

assert_exe() {
  [ -x "$1" ] || fail "missing executable: $1"
}

assert_cli() {
  local label="$1"
  local cli="$2"
  local home="$3"
  local version_json="$EVIDENCE_DIR/logs/${label}-version.json"
  local management_json="$EVIDENCE_DIR/logs/${label}-management.json"

  env HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
    XDG_CACHE_HOME="$home/.cache" SKILL_MCP_STUDIO_HOME="$home" CODEX_HOME="$home/.codex" \
    "$cli" --version --format json > "$version_json"
  jq -e --arg version "$EXPECTED_VERSION" --argjson build "$EXPECTED_BUILD" \
    '(.version==$version) and (.build==$build) and (.build_number==$build) and (.semver_ok==true) and (.full==("v"+$version+" (build "+($build|tostring)+")")) and ((keys|sort)==(["build","build_number","full","semver_ok","version"]|sort))' \
    "$version_json" >/dev/null

  env HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" \
    XDG_CACHE_HOME="$home/.cache" SKILL_MCP_STUDIO_HOME="$home" CODEX_HOME="$home/.codex" \
    "$cli" --management --format json > "$management_json"
  jq -e . "$management_json" >/dev/null
  log "CLI OK ($label): $("$cli" --version --format json | jq -r .full)"
}

seed_ui_home() {
  local home="$1"
  mkdir -p "$home/.local/share/skill-mcp-studio" "$home/.skills/smoke-skill" \
    "$home/.codex/skills" "$home/.dsh/profiles/desktop" "$home/.dsh/profiles/keep" \
    "$home/.dsh/profiles/smoke-empty" "$home/.config" "$home/.cache"
  cat > "$home/.local/share/skill-mcp-studio/config.yaml" <<EOF
schema_version: 1
auto_discover:
  enabled: false
unified_skills_dir: $home/.skills
profiles: {}
tools:
- name: Codex
  type: AI Coding Assistant
  backup_suffix: .bak
  skills_paths:
  - $home/.codex/skills
EOF
  cat > "$home/.skills/smoke-skill/SKILL.md" <<'EOF'
---
name: smoke-skill
description: Isolated Linux smoke test skill
---
# Smoke Skill
EOF
  ln -s "$home/.skills/smoke-skill" "$home/.codex/skills/smoke-skill"
  for name in desktop keep smoke-empty; do
    printf '{"name":"%s-smoke","private":true}\n' "$name" > "$home/.dsh/profiles/$name/package.json"
  done
  printf 'hermes:\n  api_key: SMOKE_SECRET_DO_NOT_USE\n  note: profile backup smoke\n' \
    > "$home/.dsh/profiles/smoke-empty/cordis.patch.yml"
  printf 'marker: profile-restore-ok\n' > "$home/.dsh/profiles/smoke-empty/smoke-marker.txt"
}

run_ui() {
  local mode="$1"
  local app_path="$2"
  local label="$3"
  local ui_log="$EVIDENCE_DIR/logs/${label}-ui.log"
  log "UI $label runs without LD_PRELOAD"

  env -u LD_PRELOAD \
    APP_PATH="$app_path" EVIDENCE_DIR="$EVIDENCE_DIR" UI_LOG="$ui_log" UI_MODE="$mode" \
    EXPECTED_VERSION="$EXPECTED_VERSION" EXPECTED_BUILD="$EXPECTED_BUILD" \
    xvfb-run -a dbus-run-session -- bash -c '
      set -euo pipefail
      export XDG_RUNTIME_DIR="$(mktemp -d)"
      chmod 700 "$XDG_RUNTIME_DIR"
      export NO_AT_BRIDGE=0
      export GTK_MODULES=atk-bridge
      node scripts/smoke-linux-ui.cjs \
        --app "$APP_PATH" \
        --evidence "$EVIDENCE_DIR" \
        --log "$UI_LOG" \
        --mode "$UI_MODE"
    ' >> "$LOG" 2>&1
}

assert_appimage_extract() {
  local appimage="$1"
  local extract_dir="$2"
  mkdir -p "$extract_dir"
  (
    cd "$extract_dir"
    "$appimage" --appimage-extract >/dev/null
  )
  local root="$extract_dir/squashfs-root"
  assert_exe "$root/usr/bin/skill-mcp-studio"
  assert_exe "$root/usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli"
  local unexpected
  unexpected="$(find "$root/usr/lib" -mindepth 1 -maxdepth 1 ! -name skill-mcp-studio -print -quit)"
  if [ -n "$unexpected" ]; then
    fail "AppImage bundles unexpected system libraries: $unexpected"
  fi
  if find "$root" \
    \( -name 'libwebkit2gtk-4.1.so*' -o -name 'libgtk-3.so*' -o -name 'libglib-2.0.so*' \) \
    -print -quit | grep -q .; then
    fail "AppImage still bundles GTK/WebKitGTK/GLib"
  fi
}

log "Linux smoke start tag=$EXPECTED_TAG version=$EXPECTED_VERSION build=$EXPECTED_BUILD"
log "host: $(uname -a)"
log "os-release: $(. /etc/os-release && echo "${PRETTY_NAME:-unknown}")"

SUM="$ARTIFACT_DIR/SHA256SUMS.linux-x64"
STATUS="$ARTIFACT_DIR/release-status.linux-x64.json"
assert_file "$SUM"
assert_file "$STATUS"
(
  cd "$ARTIFACT_DIR"
  sha256sum -c SHA256SUMS.linux-x64
) | tee -a "$LOG"

jq -e --arg tag "$EXPECTED_STATUS_TAG" --arg version "$EXPECTED_VERSION" \
  '.tag==$tag and .version==$version and .platform=="linux-x64" and .release_eligible==true and .mode=="public"' \
  "$STATUS" >/dev/null
if [ -n "$EXPECTED_COMMIT" ]; then
  jq -e --arg commit "$EXPECTED_COMMIT" '.commit==$commit' "$STATUS" >/dev/null \
    || fail "release status commit mismatch: expected $EXPECTED_COMMIT, got $(jq -r '.commit' "$STATUS")"
  log "release status commit OK: $EXPECTED_COMMIT"
fi
cat "$STATUS" >> "$LOG"

DEB="$(find "$ARTIFACT_DIR" -maxdepth 1 -type f -name '*.deb' -print -quit)"
RPM="$(find "$ARTIFACT_DIR" -maxdepth 1 -type f -name '*.rpm' -print -quit)"
APPIMAGE="$(find "$ARTIFACT_DIR" -maxdepth 1 -type f -name '*.AppImage' -print -quit)"
STANDALONE="$(find "$ARTIFACT_DIR" -maxdepth 1 -type f -name 'skill-mcp-studio-x86_64-unknown-linux-gnu' -print -quit)"
assert_file "$DEB"
assert_file "$RPM"
assert_file "$APPIMAGE"
assert_file "$STANDALONE"
DEB="$(realpath "$DEB")"
RPM="$(realpath "$RPM")"
APPIMAGE="$(realpath "$APPIMAGE")"
STANDALONE="$(realpath "$STANDALONE")"
chmod +x "$APPIMAGE" "$STANDALONE"

dpkg-deb -I "$DEB" | tee "$EVIDENCE_DIR/logs/deb-info.log" >> "$LOG"
dpkg-deb -f "$DEB" Depends | tee "$EVIDENCE_DIR/logs/deb-depends.log" >> "$LOG"
grep -F 'libwebkit2gtk-4.1-0' "$EVIDENCE_DIR/logs/deb-depends.log" >/dev/null \
  || fail "deb does not depend on libwebkit2gtk-4.1-0"

rpm -qpR "$RPM" | tee "$EVIDENCE_DIR/logs/rpm-requires.log" >> "$LOG"
grep -Eiq 'webkit2gtk|libwebkit' "$EVIDENCE_DIR/logs/rpm-requires.log" \
  || fail "rpm does not declare a WebKitGTK dependency"
rpm -qpl "$RPM" | tee "$EVIDENCE_DIR/logs/rpm-files.log" >> "$LOG"

APPIMAGE_EXTRACT_DIR="$(mktemp -d)"
assert_appimage_extract "$APPIMAGE" "$APPIMAGE_EXTRACT_DIR"
log "appimage_bundled_system_libs=false"
APPIMAGE_CLI="$APPIMAGE_EXTRACT_DIR/squashfs-root/usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli"
assert_exe "$APPIMAGE_CLI"

CLI_HOME="$(mktemp -d)"
mkdir -p "$CLI_HOME/.config" "$CLI_HOME/.local/share" "$CLI_HOME/.cache" "$CLI_HOME/.codex"
assert_cli "standalone" "$STANDALONE" "$CLI_HOME"
assert_cli "appimage-builtin" "$APPIMAGE_CLI" "$CLI_HOME"

PREVIEW_HOME="$(mktemp -d)"
seed_ui_home "$PREVIEW_HOME"
env HOME="$PREVIEW_HOME" XDG_CONFIG_HOME="$PREVIEW_HOME/.config" XDG_DATA_HOME="$PREVIEW_HOME/.local/share" \
  XDG_CACHE_HOME="$PREVIEW_HOME/.cache" SKILL_MCP_STUDIO_HOME="$PREVIEW_HOME" CODEX_HOME="$PREVIEW_HOME/.codex" \
  "$STANDALONE" --skill-cleanup-preview --format json > "$EVIDENCE_DIR/logs/cleanup-preview.json"
jq -e '(.ok==true) and (.preview_revision|test("^[0-9a-f]{64}$")) and (.coverage.quality=="insufficient") and (.default_selection_allowed==false)' \
  "$EVIDENCE_DIR/logs/cleanup-preview.json" >/dev/null
log "cleanup preview revision OK: $(jq -r .preview_revision "$EVIDENCE_DIR/logs/cleanup-preview.json")"

SECRET_HOME="$(mktemp -d)"
seed_ui_home "$SECRET_HOME"
cat > "$SECRET_HOME/.local/share/skill-mcp-studio/config.yaml" <<EOF
schema_version: 1
auto_discover:
  enabled: false
unified_skills_dir: $SECRET_HOME/.skills
profiles:
  demo:
    name: Demo
    transport: streamable-http
    url: https://example.invalid/mcp
    auth_mode: keychain
    auth_keychain: smoke-service
profile_sources:
- $SECRET_HOME/.local/share/skill-mcp-studio/profiles.local.yaml
tools: []
EOF
env -u DBUS_SESSION_BUS_ADDRESS HOME="$SECRET_HOME" XDG_CONFIG_HOME="$SECRET_HOME/.config" \
  XDG_DATA_HOME="$SECRET_HOME/.local/share" XDG_CACHE_HOME="$SECRET_HOME/.cache" \
  SKILL_MCP_STUDIO_HOME="$SECRET_HOME" CODEX_HOME="$SECRET_HOME/.codex" \
  "$STANDALONE" --auth-secret-status demo --check-credential --format json \
  > "$EVIDENCE_DIR/logs/secret-service-unavailable.json"
jq -e '.entries[0].available==false' "$EVIDENCE_DIR/logs/secret-service-unavailable.json" >/dev/null
if grep -R -l 'SMOKE_AUTH_SECRET_VALUE_7F3A' "$SECRET_HOME" >/dev/null 2>&1; then
  fail "plaintext secret appeared in isolated home without Secret Service"
fi
log "Secret Service unavailable path OK: no plaintext fallback"

SECRET_SET="$EVIDENCE_DIR/logs/secret-service-set.json"
SECRET_STATUS="$EVIDENCE_DIR/logs/secret-service-present.json"
SECRET_HOME="$SECRET_HOME" SECRET_SET="$SECRET_SET" SECRET_STATUS="$SECRET_STATUS" STANDALONE="$STANDALONE" \
  dbus-run-session -- bash -c '
    set -euo pipefail
    export XDG_RUNTIME_DIR="$(mktemp -d)"
    chmod 700 "$XDG_RUNTIME_DIR"
    eval "$(printf "smoke-pass\n" | gnome-keyring-daemon --unlock --components=secrets 2>/dev/null)"
    export HOME="$SECRET_HOME" XDG_CONFIG_HOME="$SECRET_HOME/.config" XDG_DATA_HOME="$SECRET_HOME/.local/share"
    export XDG_CACHE_HOME="$SECRET_HOME/.cache" SKILL_MCP_STUDIO_HOME="$SECRET_HOME" CODEX_HOME="$SECRET_HOME/.codex"
    "$STANDALONE" --set-auth-secret demo --endpoint-auth-mode keychain \
      --endpoint-auth-keychain smoke-service --endpoint-auth-token SMOKE_AUTH_SECRET_VALUE_7F3A --format json \
      > "$SECRET_SET"
    "$STANDALONE" --auth-secret-status demo --check-credential --format json > "$SECRET_STATUS"
  '
jq -e '.entries[0].available==true and .entries[0].entry_exists==true' "$SECRET_STATUS" >/dev/null
if grep -R -l 'SMOKE_AUTH_SECRET_VALUE_7F3A' "$SECRET_HOME" >/dev/null 2>&1; then
  fail "plaintext secret was written to isolated home with Secret Service"
fi
log "Secret Service present path OK"

REAL_HOME="$HOME"
REAL_DATA="$REAL_HOME/.local/share/skill-mcp-studio"
hash_real_data() {
  if [ -d "$REAL_DATA" ]; then
    find "$REAL_DATA" -type f -print0 | sort -z | xargs -0 sha256sum
  fi
}
hash_real_data > "$EVIDENCE_DIR/logs/real-user-data-before.sha256"

log "installing deb"
sudo DEBIAN_FRONTEND=noninteractive apt-get install -y "$DEB" > "$EVIDENCE_DIR/logs/deb-install.log" 2>&1
dpkg -s skill-mcp-studio > "$EVIDENCE_DIR/logs/deb-installed-status.log"
dpkg -L skill-mcp-studio > "$EVIDENCE_DIR/logs/deb-installed-files.log"
assert_exe /usr/bin/skill-mcp-studio
assert_exe /usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli
assert_cli "deb-builtin" /usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli "$CLI_HOME"
run_ui full /usr/bin/skill-mcp-studio "deb-ui"
log "deb full UI smoke OK"
sudo DEBIAN_FRONTEND=noninteractive apt-get remove -y skill-mcp-studio > "$EVIDENCE_DIR/logs/deb-remove.log" 2>&1
[ ! -e /usr/bin/skill-mcp-studio ] || fail "deb uninstall left /usr/bin/skill-mcp-studio"

log "installing rpm"
sudo rpm -ivh --nodeps "$RPM" > "$EVIDENCE_DIR/logs/rpm-install.log" 2>&1
sudo rpm -ql skill-mcp-studio > "$EVIDENCE_DIR/logs/rpm-installed-files.log"
assert_exe /usr/bin/skill-mcp-studio
assert_exe /usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli
assert_cli "rpm-builtin" /usr/lib/skill-mcp-studio/binaries/skill-mcp-studio-cli "$CLI_HOME"
sudo rpm -e skill-mcp-studio > "$EVIDENCE_DIR/logs/rpm-remove.log" 2>&1
[ ! -e /usr/bin/skill-mcp-studio ] || fail "rpm uninstall left /usr/bin/skill-mcp-studio"

log "running AppImage full UI smoke without LD_PRELOAD"
APPIMAGE_EXTRACT_AND_RUN=1 run_ui full "$APPIMAGE" "appimage-ui"
log "AppImage full UI smoke OK"

hash_real_data > "$EVIDENCE_DIR/logs/real-user-data-after.sha256"
if diff -u "$EVIDENCE_DIR/logs/real-user-data-before.sha256" "$EVIDENCE_DIR/logs/real-user-data-after.sha256" \
  > "$EVIDENCE_DIR/logs/real-user-data.diff"; then
  log "real user data unchanged by isolated HOME runs"
else
  fail "isolated HOME smoke changed the real user data directory"
fi

SUMMARY="$EVIDENCE_DIR/logs/smoke-summary.json"
jq -n \
  --arg tag "$EXPECTED_TAG" \
  --arg version "$EXPECTED_VERSION" \
  --argjson build "$EXPECTED_BUILD" \
  '{
    ok: true,
    tag: $tag,
    version: $version,
    build: $build,
    checks: [
      "sha256",
      "deb-dependency",
      "rpm-dependency",
      "deb-install-cli-ui-uninstall",
      "rpm-install-cli-uninstall",
      "appimage-extract-cli-ui",
      "appimage-no-bundled-system-libs",
      "appimage-default-launch-without-preload",
      "standalone-cli",
      "cleanup-preview-revision",
      "secret-service-unavailable-no-plaintext",
      "secret-service-present",
      "isolated-home-real-data-unchanged"
    ],
    findings: []
  }' > "$SUMMARY"

log "ALL LINUX SMOKE CHECKS PASSED"
