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
#   scripts/build_release_dmg.sh                    # 完整构建（含 CLI 打包 + 冷启动冒烟）
#   scripts/build_release_dmg.sh --skip-cli         # 复用已有 binaries/，只重打 DMG
#   scripts/build_release_dmg.sh --skip-cold-start  # 跳过冷启动冒烟（仅紧急绕过）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

SKIP_CLI=0
SKIP_COLD_START=0
for arg in "$@"; do
  case "$arg" in
    --skip-cli) SKIP_CLI=1 ;;
    --skip-cold-start) SKIP_COLD_START=1 ;;
    *) echo "未知参数：$arg" >&2; exit 2 ;;
  esac
done

echo "==> 1/5 构建前端"
python3 scripts/build_gui.py

if [[ "$SKIP_CLI" == "1" ]]; then
  echo "==> 2/5 跳过 CLI 打包（复用 src-tauri/binaries/）"
  if [[ ! -x "src-tauri/binaries/skill-mcp-studio-cli" ]]; then
    echo "错误：缺少 src-tauri/binaries/skill-mcp-studio-cli" >&2
    echo "      去掉 --skip-cli 重新执行，或先跑 scripts/build_bundle.py" >&2
    exit 2
  fi
else
  echo "==> 2/5 打包 Python CLI（PyInstaller）"
  python3 scripts/build_bundle.py
fi

echo "==> 3/5 Tauri 构建 .app"
export PATH="$HOME/.cargo/bin:$PATH"
# tauri-cli 有两种安装形态，构建结果一致：
#   · `cargo install tauri-cli` → 提供 `cargo tauri`（源码编译，首次要十几分钟）
#   · `npm i -g @tauri-apps/cli` → 提供 `tauri`（预编译二进制，几秒装好）
# 优先用 PATH 里的 `tauri`，没有再回退 `cargo tauri` —— 否则只装了 npm 版的机器
# 会在这一步报 "no such command: tauri"，而那与产物本身无关。
if command -v tauri >/dev/null 2>&1; then
  tauri build --bundles app
else
  cargo tauri build --bundles app
fi

# ---- 4/5 冷启动冒烟（2026-12-14）----
#
# ## 为什么必须放在出 DMG 之前
# 2026-12-14 实测：打包后的 App 在「干净 HOME + 全新 WebKit 数据目录」下冷启动时，
# 启动流程会卡在第一个 IPC 调用上，`renderAll()` 从不执行 —— 页脚停在静态占位 `…`、
# 侧栏计数全 0、概览无统计卡、设置页空白。
#
# 开发机复现不了（跑的是 SMS_GUI_DEV 开发模式），构建机也复现不了（WebKit 数据目录
# 早已预热）。只有**用户机器首次安装**才必现。所以这道门禁用空 HOME 把「首次安装」
# 复现出来，断言页脚真的渲染出了版本号。
#
# 判据与数据多少无关：干净 HOME 下扫不到任何 IDE 是正常的，但版本号必须显示 ——
# `…` 是 dashboard.html 里的静态占位，只有 `renderAll()` 跑过才会被替换。
#
# 退出码 2 = 环境不支持（无 GUI / 无辅助功能权限），只告警不阻断（CI 上常见）。
APP_BUNDLE="src-tauri/target/release/bundle/macos/skill-mcp-studio.app"
if [[ "$SKIP_COLD_START" == "1" ]]; then
  echo "==> 4/5 跳过冷启动冒烟（--skip-cold-start）"
elif [[ ! -d "$APP_BUNDLE" ]]; then
  echo "==> 4/5 跳过冷启动冒烟（未找到 ${APP_BUNDLE}）" >&2
else
  echo "==> 4/5 冷启动冒烟（干净 HOME + 全新 WebKit 数据）"
  set +e
  python3 scripts/cold_start_check.py --app "$APP_BUNDLE"
  cold_rc=$?
  set -e
  if [[ "$cold_rc" == "2" ]]; then
    echo "    ⚠ 环境不支持（无 GUI 或无辅助功能权限），已跳过冷启动检查" >&2
  elif [[ "$cold_rc" != "0" ]]; then
    echo "    ✗ 冷启动检查失败：该产物在新机器上会「什么都读不到」，发布中止" >&2
    echo "      确认是误报可加 --skip-cold-start 重新执行。" >&2
    exit 1
  fi
fi

echo "==> 5/5 生成 DMG（走 build_dmg.sh：钥匙串守卫 + 窗口布局）"
bash scripts/build_dmg.sh

OUT="$(ls -t src-tauri/target/release/bundle/dmg/*.dmg | head -1)"
mkdir -p dist
cp "$OUT" dist/
echo
echo "✓ 产物：dist/$(basename "$OUT")"
echo "  体积：$(du -h "dist/$(basename "$OUT")" | cut -f1)"
echo "  校验：$(shasum -a 256 "dist/$(basename "$OUT")" | cut -d' ' -f1)"
