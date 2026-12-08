#!/usr/bin/env bash
# 一条命令出「自带 CLI」的 DMG（2026-12-08）。
#
# ## 与 scripts/build_dmg.sh 的分工
# · `build_dmg.sh`：**已有 .app → .dmg**（处理 tauri 的临时映像自包含缺陷、
#   窗口布局、钥匙串守卫）。它是出包的最后一步。
# · 本脚本：**源码 → .app → .dmg**，中间多一步「用 PyInstaller 把 Python CLI
#   压成单文件放进 App」。用户装上即可用，不需要再 pipx install。
#
# ## 为什么 CLI 打包不放 beforeBuildCommand
# Tauri 的 beforeBuildCommand 在每次 `cargo tauri dev` 也会跑，
# 而 PyInstaller 要 30-60 秒且依赖额外工具。放在这里只在出包时执行。
#
# 用法：
#   scripts/build_release_dmg.sh            # 完整构建（含 CLI 打包）
#   scripts/build_release_dmg.sh --skip-cli # 复用已有 binaries/，只重打 DMG
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

echo "==> 1/4 构建前端"
python3 scripts/build_gui.py

if [[ "${1:-}" == "--skip-cli" ]]; then
  echo "==> 2/4 跳过 CLI 打包（复用 src-tauri/binaries/）"
  if [[ ! -x "src-tauri/binaries/skill-mcp-studio-cli" ]]; then
    echo "错误：缺少 src-tauri/binaries/skill-mcp-studio-cli" >&2
    echo "      去掉 --skip-cli 重新执行，或先跑 scripts/build_bundle.py" >&2
    exit 2
  fi
else
  echo "==> 2/4 打包 Python CLI（PyInstaller）"
  python3 scripts/build_bundle.py
fi

echo "==> 3/4 Tauri 构建 .app"
export PATH="$HOME/.cargo/bin:$PATH"
cargo tauri build --bundles app

echo "==> 4/4 生成 DMG（走 build_dmg.sh：钥匙串守卫 + 窗口布局）"
bash scripts/build_dmg.sh

OUT="$(ls -t src-tauri/target/release/bundle/dmg/*.dmg | head -1)"
mkdir -p dist
cp "$OUT" dist/
echo
echo "✓ 产物：dist/$(basename "$OUT")"
echo "  体积：$(du -h "dist/$(basename "$OUT")" | cut -f1)"
echo "  校验：$(shasum -a 256 "dist/$(basename "$OUT")" | cut -d' ' -f1)"
