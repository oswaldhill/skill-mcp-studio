#!/bin/bash
# 诊断问题信息收集（2026-12-14）
#
# 在**出问题的那台设备**上运行：
#   bash collect-diag-info.sh > diag-report.txt 2>&1
#
# 然后把 diag-report.txt 带回来。

set -u
CLI="/Applications/skill-mcp-studio.app/Contents/Resources/binaries/skill-mcp-studio-cli/skill-mcp-studio-cli"
APP="/Applications/skill-mcp-studio.app"

echo "============================================================"
echo " Skill MCP Studio 诊断信息收集"
echo " 时间: $(date '+%Y-%m-%d %H:%M:%S')"
echo "============================================================"
echo

echo "── 1. 系统 ─────────────────────────────────────────────"
sw_vers | sed 's/^/  /'
echo "  架构: $(uname -m)"
echo "  HOME: $HOME"
echo

echo "── 2. App 是否存在 ─────────────────────────────────────"
if [ -d "$APP" ]; then
  echo "  ✓ $APP"
  echo "  修改时间: $(stat -f '%Sm' "$APP/Contents/MacOS/skill-mcp-studio" 2>/dev/null)"
else
  echo "  ✗ 未找到 $APP"
fi
echo

echo "── 3. 内置 CLI ─────────────────────────────────────────"
if [ -x "$CLI" ]; then
  echo "  ✓ 可执行"
  echo "  路径: $CLI"
  echo "  修改时间: $(stat -f '%Sm' "$CLI" 2>/dev/null)"
  echo
  echo "  [3.1] --version"
  "$CLI" --version 2>&1 | sed 's/^/    /'
  echo
  echo "  [3.2] --management（关键字段）"
  "$CLI" --management --format json 2>&1 | python3 -c "
import sys, json
raw = sys.stdin.read()
try:
    d = json.loads(raw)
except Exception as e:
    print(f'    ✗ JSON 解析失败: {e}')
    print(f'    原文前 500: {raw[:500]}')
    raise SystemExit
ags = d.get('agents') or []
sk = d.get('skills') or {}
mc = d.get('mcp') or {}
ds = d.get('dsh') or {}
app = d.get('app') or {}
print(f\"    app.full       : {app.get('full')!r}\")
print(f\"    agents         : {len(ags)}\")
print(f\"    skills.count   : {sk.get('skill_count')}\")
print(f\"    mcp.endpoints  : {len(mc.get('endpoints') or [])}\")
print(f\"    dsh.profiles   : {len(ds.get('profiles') or [])}\")
print(f\"    已安装客户端   : {[a.get('name') for a in ags if a.get('installed')][:8]}\")
" 2>&1
  echo
  echo "  [3.3] --diagnose"
  "$CLI" --diagnose --format json 2>&1 | sed 's/^/    /'
else
  echo "  ✗ 未找到可执行 CLI: $CLI"
  echo "  目录内容:"
  ls -la "$APP/Contents/Resources/" 2>/dev/null | sed 's/^/    /'
fi
echo

echo "── 4. 用户数据目录 ─────────────────────────────────────"
UD="$HOME/.local/share/skill-mcp-studio"
if [ -d "$UD" ]; then
  echo "  ✓ $UD"
  ls -la "$UD" | sed 's/^/    /'
  if [ -f "$UD/data/discovered_tools.yaml" ]; then
    echo "  discovered_tools.yaml 条目数: $(grep -c '^- ' "$UD/data/discovered_tools.yaml" 2>/dev/null)"
  fi
else
  echo "  ✗ 不存在（首次运行未完成？）"
fi
echo

echo "── 5. 统一技能目录 ─────────────────────────────────────"
if [ -d "$HOME/.skills" ]; then
  echo "  顶层目录数: $(ls -d "$HOME/.skills/"*/ 2>/dev/null | wc -l | xargs)"
  echo "  含 SKILL.md: $(ls "$HOME/.skills/"*/SKILL.md 2>/dev/null | wc -l | xargs)"
else
  echo "  ✗ ~/.skills 不存在"
fi
echo

echo "── 6. App 进程 ─────────────────────────────────────────"
pgrep -fl 'skill-mcp-studio' 2>/dev/null | sed 's/^/  /' || echo "  未运行"
echo

echo "── 7. 最近的 App 日志 ──────────────────────────────────"
log show --predicate 'process == "skill-mcp-studio"' --last 15m --style compact 2>/dev/null \
  | grep -iE 'error|fail|exception|denied|not allowed' | tail -30 | sed 's/^/  /' \
  || echo "  （无匹配）"
echo

echo "============================================================"
echo " 收集完毕。若第 3 节有 ✗，说明 CLI 层就有问题，"
echo " 与前端无关；可直接用第 3.3 节的输出定位。"
echo "============================================================"
