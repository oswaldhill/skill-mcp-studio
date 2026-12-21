#!/usr/bin/env bash
# 以「与 CI 等价」的条件运行 Python 单元测试。
#
# 为什么需要它：约 35 个「渲染护栏」用例依赖 node，找不到 node 时它们会
# skip 而不是 failed —— 于是会出现「本地全绿、CI 变红」。CI runner 上 node
# 在 PATH 中，本地非登录 shell 却常把 Homebrew 前缀（/opt/homebrew/bin）
# 排除在外，于是本地静默少跑 35 个用例。
#
# 本脚本先确认前置条件，再用与 .github/workflows/test.yml 完全相同的命令
# 运行，并把 skipped 数与 CI 基线（2）对照，避免再次出现上述盲区。
#
# 用法:
#   scripts/ci_parity.sh                # 跑全部单元测试
#   scripts/ci_parity.sh -v             # 额外参数透传给 unittest
#   PYTHON=python3.11 scripts/ci_parity.sh

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Git 在 pre-push 等 hook 中会注入仓库定位变量。测试会在临时目录里执行
# `git init/commit`，若继承 GIT_DIR 等值，git 会误操作当前仓库的 HEAD/索引
# （linked worktree 实测会把测试提交写进当前分支）。运行测试前必须清掉。
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_PREFIX

CI_PATTERN='test_*.py'
# skip 基线：按「本机远端拓扑」分两档（2026-11-16 复核，原为硬编码 3）。
#
# 为什么不再是一个数字：2026-11-15 新增 test_remote_branch_consistency.py 后，
# skip 数开始依赖「本机有几个远端」—— CI 只有一个 origin（=GitHub），开发者
# 机器有 origin（=codeup）+ github。同一个测试文件在两处产生的 skip 不同，
# 单一基线必然误报。实测：v0.48.0 的 Test workflow 因此红（CodeupRemoteShapeTest
# 在 CI 里没跳过而是失败），本机则 skipped=2 ≠ 基线 3。
#
# 双远端（origin=codeup + github，开发者机器）→ 2，已实测：
#   1) test_config_porter.ResolvePathTest 的 icloud 别名互补对
#      （test_icloud_alias_on_macos / test_icloud_alias_rejected_off_macos）
#      —— 按 sys.platform 恰好跳一条，贡献恒为 1。
#   2) test_merge_exec.MergeExecRealAdviceTest.test_real_scan_rejects_bogus_group
#      —— 需 SMS_SLOW_TESTS=1 才跑。
#   注：test_combined_checker 的 DSH 证据断言在本机**不跳过**（存在 ~/.dsh），
#   test_reserved_skill_dirs 同理（存在技能库），所以不计入本机基线。
#
# 单远端（只有 origin，CI 形态）→ 10，来源：CI 实测 skipped=8（含上面 2 条 +
#   DSH 证据 + 技能库 + GithubRemoteShapeTest 的 3 条）+ CodeupRemoteShapeTest
#   的 2 条（origin 非 codeup 后跳过）。⚠️ 该值按 CI 日志推算，尚未在单远端
#   容器里逐条复核；若你在 CI 形态下运行发现不一致，用 CI_BASELINE_SKIPPED 覆盖。
#
# 环境变量 CI_BASELINE_SKIPPED 仍可覆盖（新增/移除可选依赖时用）。
#
# 2026-11-29 更新：双远端基线 2 → 4。两条 skip 都来自
# CspInlineCouplingTest，且都属「前提消失后按其自身设计跳过」：
#
#   1) test_inline_script_present_requires_unsafe_inline_in_script_src
#      —— script-src 已收紧，运行时产物无内联 <script>。
#   2) test_inline_style_attributes_force_the_flag_and_unsafe_inline
#      —— 运行时产物的 style="…" 属性已由构建期清零（4 → 0）。
#
# 关键：这两条 skip **不代表** CSP 可以整体收紧。style-src 仍保留
# 'unsafe-inline'，因为产物里还有 1 个内联 <style> 元素（2517 行 CSS），
# 去掉豁免会让整站样式失效（2026-11-29 实测，已回退）。评估记录见
# docs/reviews/评审报告-v0.51.0-深度评审.md 的「S2 实施记录」。
#
# 为防止「skip 变成掩盖」，同一文件新增了 4 条双向护栏：
#   · test_runtime_artifact_has_no_inline_script（产物必须无内联脚本）
#   · test_runtime_artifact_has_no_inline_style_attributes（产物属性必须为 0）
#   · test_inline_style_element_is_the_real_blocker（<style> 仍在，故 style-src 不能收紧）
#   · test_source_file_still_inline_for_test_tooling（源文件仍内联是有意为之）
if git remote 2>/dev/null | grep -qx 'github'; then
  _DEFAULT_SKIP_BASELINE=4
else
  _DEFAULT_SKIP_BASELINE=10
fi
CI_BASELINE_SKIPPED="${CI_BASELINE_SKIPPED:-$_DEFAULT_SKIP_BASELINE}"

PY="${PYTHON:-python3}"

note() { printf '%s\n' "$*"; }

# ── 失败累加器（Q0-6 加固，2026-10-10）──────────────────────────────────────
# 此前每个「工具门禁」（PyYAML / 卫生自检 / 密钥扫描 / ruff / node / cargo）
# 一旦失败就立刻 `exit 1`，于是**后面的 Python 单元测试根本不会跑**。
# 回归实测：漏装 ruff 时输出停在「ruff 不可用」，一条测试都没跑 ——
# 这极易被误读成「测试失败」，而实际是「测试未执行」，两者处置完全不同。
# 现在改为：能跑的门禁全部跑完，各自记录，最后统一汇总；退出码仍为非零。
# 注意：只有「无论如何都跑不下去」的前置条件（无解释器 / 版本过低）才立即退出。
FAILED_GATES=()
record_failure() { FAILED_GATES+=("$1"); }

print_summary_and_exit() {
  if [ "${#FAILED_GATES[@]}" -eq 0 ]; then
    note ""
    note "==> 全部通过"
    exit 0
  fi
  note ""
  note "==> 失败：${#FAILED_GATES[@]} 个门禁未通过"
  for gate in "${FAILED_GATES[@]}"; do
    note "   ✗ ${gate}"
  done
  note "    （各项的详细输出见上文；本汇总把未通过项集中列出，"
  note "      以免先失败的那个门禁遮住后面门禁的结论。）"
  exit 1
}

note "== CI 等价基线检查 =="

# 1) Python 解释器
if ! command -v "$PY" >/dev/null 2>&1; then
  note "✗ 找不到解释器 '$PY'（可用 PYTHON=... 指定）"
  exit 1
fi
note "✓ Python  $("$PY" --version 2>&1)  [$(command -v "$PY")]"

# 1b) 解释器版本 —— CI 固定 3.11，项目要求 >=3.11。
#     版本不符时测试会以与代码无关的原因失败，必须先拦下来并说清原因。
if ! "$PY" -c 'import sys; raise SystemExit(0 if sys.version_info[:2] >= (3, 11) else 1)'; then
  note "✗ 解释器版本过低：$("$PY" --version 2>&1) < 3.11"
  note "  CI 用的是 Python 3.11，低版本会以与代码无关的原因失败。"
  for cand in /opt/homebrew/opt/python@3.11/bin/python3.11 /opt/homebrew/bin/python3.11; do
    if [ -x "$cand" ]; then
      note "  → 发现 ${cand}，本次运行改用它"
      PY="$cand"
      break
    fi
  done
  if ! "$PY" -c 'import sys; raise SystemExit(0 if sys.version_info[:2] >= (3, 11) else 1)'; then
    note "  请安装 Python >= 3.11 后重试（或用 PYTHON=... 指定）"
    exit 1
  fi
  note "✓ Python  $("$PY" --version 2>&1)  [$(command -v "$PY")]  （已回退到 3.11）"
fi

# 1c) README 规模数字 —— 与代码同源，防止文档漂移。
#
# 背景（2026-11-30 评审）：README 里四处规模数字（CLI 参数 / core 模块 /
# 测试文件 / 页面数）全部过期且无测试守护。手写数字必然过期，因此改为
# <!--stats:*--> 标记由 tools/sync_readme_stats.py 从代码算出，本门禁只校验
# 「算出来的」与「README 写的」一致。
if ! "$PY" tools/sync_readme_stats.py --check; then
  note "  修正：python3 tools/sync_readme_stats.py --fix"
  record_failure "README 规模数字与代码不一致"
fi

# 2a) cargo —— 本地门禁要跑 cargo test（Q0-5）。rustup 默认装在 ~/.cargo/bin，
#     非交互式 shell 里通常不在 PATH。
#     探测两处：$HOME/.cargo（rustup 默认落点）与仓库内 .cargo-home（本机长期
#     实际使用的替代布局，沿革见 src-tauri/BUILD.md 的注记）。只认 $HOME 一处
#     会把「工具链在仓库内」误报成「Rust 侧未执行」的覆盖缺口 —— 2026-10-26 实测：
#     $HOME/.cargo 不存在，而 .cargo-home/bin/cargo（1.98.1）可用、src-tauri/target
#     仍留有 7.2G 编译缓存。
#     CARGO_HOME 必须与探测到的目录同源：它决定 cargo 去哪里找 registry 缓存，
#     指向不存在的 $HOME/.cargo 会让依赖解析在创建目录时就失败（os error 1）。
_rust_cargo_home=""
for _cand in "$HOME/.cargo" "$ROOT/.cargo-home"; do
  if [ -x "${_cand}/bin/cargo" ]; then
    _rust_cargo_home="$_cand"
    break
  fi
done
if [ -n "${_rust_cargo_home}" ] && ! command -v cargo >/dev/null 2>&1; then
  note "· 发现 ${_rust_cargo_home}/bin/cargo，本次运行临时并入 PATH 与 CARGO_HOME"
  PATH="${_rust_cargo_home}/bin:$PATH"
  export PATH
  CARGO_HOME="$_rust_cargo_home"
  export CARGO_HOME
  # 仓库内布局下 RUSTUP_HOME 与 .cargo-home 并列；存在才覆盖，不猜默认值。
  case "$_rust_cargo_home" in
    */.cargo-home)
      _rustup_sibling="${_rust_cargo_home%/.cargo-home}/.rustup-home"
      if [ -d "${_rustup_sibling}" ]; then
        RUSTUP_HOME="$_rustup_sibling"
        export RUSTUP_HOME
      fi
      ;;
  esac
fi

# 2) node —— 缺失会让约 35 个渲染护栏用例静默跳过
if ! command -v node >/dev/null 2>&1; then
  note "✗ node 不在 PATH —— 渲染护栏用例会被跳过，本地结论将与 CI 不等价"
  for cand in /opt/homebrew/bin /usr/local/bin; do
    if [ -x "$cand/node" ]; then
      note "  → 发现 $cand/node，本次运行临时并入 PATH"
      PATH="$cand:$PATH"
      export PATH
      break
    fi
  done
  if ! command -v node >/dev/null 2>&1; then
    # 不在此处 exit：node 缺失是「覆盖缺口」，不是「跑不下去」。
    # 记失败后继续 —— 让 Python 用例仍然跑完（跳过的用例会由末尾的
    # skipped 基线比对再抓一次），避免「一个前置就是没跑测试」的盲区。
    note "  请先安装 node（本次仍会跑 Python 用例，但结论不代表 CI）"
    record_failure "node 不在 PATH（渲染护栏用例将跳过）"
  fi
fi
if command -v node >/dev/null 2>&1; then
  note "✓ node    $(node --version 2>&1)  [$(command -v node)]"
fi

# 3) 运行时依赖（缺失时相关用例同样会 skip）
# Q0-6：缺依赖必须**硬失败**。此前只打一行 ✗ 就继续跑 —— 相关用例会 skip，
# 于是「本地全绿」并不代表 CI 全绿，而脚本头部却宣称「与 CI 等价」。
if "$PY" -c 'import yaml' >/dev/null 2>&1; then
  note "✓ PyYAML"
else
  note "✗ 缺少 PyYAML —— 相关用例会 skip，本地结论无法代表 CI"
  note "  安装：$PY -m pip install PyYAML"
  record_failure "缺少 PyYAML（相关用例会 skip，与 CI 不等价）"
fi

# 1c) 脚本卫生自检（P2-18）—— 这两条都是「会伪装成测试失败」的缺陷，必须前置拦截。
# 背景：用 qclaw-text-file 的 write_text.py 重写脚本时不继承权限，可执行位丢失后
# bash 直接执行仍正常、但 Python subprocess 调用会 PermissionError，
# 表现为 exit!=0 且日志里没有任何 "Ran N tests" 行，极易被误判为测试失败。
hygiene_fail=0

if [ -d .git ]; then
  bad_mode="$(git ls-files -s -- 'scripts/*.sh' 2>/dev/null | awk '$1 != "100755" {print $4}')"
  if [ -n "$bad_mode" ]; then
    note "✗ scripts/*.sh 缺少可执行位（git mode 应为 100755）："
    printf '    %s\n' $bad_mode
    note "  → 修复：chmod +x <file> && git add <file>"
    hygiene_fail=1
  else
    note "✓ scripts/*.sh 的 git mode 均为 100755"
  fi
fi

# 变量名紧跟全角标点：bash 在部分 locale 下会把标点首字节并入变量名，
# 配合 set -u 直接 "unbound variable" 中止脚本。必须写成 ${var}。
bad_var="$(
  grep -nE '\$[A-Za-z_][A-Za-z_0-9]*[，。：；（）「」、！？]' scripts/*.sh 2>/dev/null \
    | grep -v '\${' || true
)"
if [ -n "$bad_var" ]; then
  note "✗ scripts/*.sh 存在「\$var 紧跟全角标点」写法（须写 \${var}）："
  printf '    %s\n' "$bad_var"
  hygiene_fail=1
else
  note "✓ scripts/*.sh 无「\$var 紧跟全角标点」写法"
fi

# hook 生效性自检（P0-6）——「门禁配了但不可执行」= 静默失效，最危险的一类。
# 背景：git 对**不可执行**的 hook 会**静默跳过**，既不报错也不提示。
# 本仓库用 core.hooksPath=scripts/git-hooks 提供禁推门禁，而该文件 git mode 为
# 100644（可执行位由 install-hooks.sh 的 chmod +x 赋予）—— 一旦没跑过安装脚本
# 或权限被覆盖，禁推门禁就形同不存在，且没有任何迹象。实际发生过一次。
# 只在本地生效：core.hooksPath 是本地 git config，CI 上不存在，故不影响 CI。
if [ -d .git ]; then
  hooks_path="$(git config --get core.hooksPath 2>/dev/null || true)"
  if [ -z "$hooks_path" ]; then
    note "· 未启用仓库内 git hooks（core.hooksPath 未设置），跳过生效性检查"
    note "  如需启用：bash scripts/install-hooks.sh"
  else
    case "$hooks_path" in
      /*) hooks_dir="$hooks_path" ;;
      *)  hooks_dir="$ROOT/$hooks_path" ;;
    esac
    if [ ! -d "$hooks_dir" ]; then
      note "✗ core.hooksPath 指向的目录不存在，门禁不会生效：$hooks_dir"
      note "  → 修复：bash scripts/install-hooks.sh"
      hygiene_fail=1
    else
      bad_hooks=""
      for h in "$hooks_dir"/*; do
        [ -f "$h" ] || continue
        [ -x "$h" ] || bad_hooks="$bad_hooks $h"
      done
      if [ -n "$bad_hooks" ]; then
        note "✗ core.hooksPath 下的 hook 缺少可执行位 —— git 会静默跳过，门禁等于未生效："
        printf '    %s\n' $bad_hooks
        note "  → 修复：bash scripts/install-hooks.sh"
        hygiene_fail=1
      else
        note "✓ core.hooksPath=$hooks_path 下的 hook 均可执行（门禁生效）"
      fi
    fi
  fi
fi

if [ "$hygiene_fail" -ne 0 ]; then
  note ""
  note "✗ 脚本卫生自检未通过（P2-18 / P0-6）。此类缺陷会伪装成「测试失败」或「门禁本不存在」。"
  record_failure "脚本卫生自检（P2-18 / P0-6）"
fi


# 1d) 文本卫生自检（P2-17 / P2-14）—— 与 CI 的 text-hygiene job 等价。
#     之所以放进本脚本：此前该检查只存在于 CI workflow，本地 ci_parity.sh 跑不到，
#     于是「本地全绿」与「CI 拦下」之间存在盲区 —— 实际发生过一次：
#     P2-16 拆分产出的 6 个模块末尾多出空行，本地门禁全绿而无人发现。
#     判据比 CI 更严一格：不仅要求「有末尾换行」，还要求「恰好一个」
#     （末尾空行会让 diff 与后续追加都产生噪音）。
note "== 文本卫生自检（P2-17 / P2-14）=="
if ! "$PY" - <<'INNER'
import subprocess, sys

SKIP_SUFFIX = (
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".icns",
    ".pdf", ".zip", ".gz", ".woff", ".woff2", ".ttf", ".otf",
    ".dmg", ".exe", ".msi", ".deb", ".rpm", ".so", ".dylib",
)
# 文件清单：**已跟踪 + 未跟踪**都要查。
# 为什么（2026-10-13 实测盲区）：原来只用 `git ls-files`，它只列已跟踪文件，
# 于是「新增但尚未提交」的文件在本地完全不被检查 —— 本地门禁全绿、CI 却红。
# 实测案例：docs/research/hook-capability-codex-opencode.json 从 /tmp 拷入时末尾
# 缺换行，本地 ci_parity.sh 报「全部通过」，GitHub 的 Text encoding hygiene 直接
# 失败。改用 `-co --exclude-standard` 把未跟踪（且未被忽略）的文件一并纳入。
files = subprocess.run(
    ["git", "ls-files", "-co", "--exclude-standard"],
    capture_output=True, text=True, check=True,
).stdout.split()
problems, checked = [], 0
for f in files:
    if f.lower().endswith(SKIP_SUFFIX):
        continue
    try:
        raw = open(f, "rb").read()
    except OSError:
        continue
    if b"\x00" in raw[:8000]:
        continue
    checked += 1
    if raw.startswith(b"\xef\xbb\xbf"):
        problems.append(f + ": 含 UTF-8 BOM")
    if b"\r\n" in raw:
        problems.append(f + ": 含 CRLF（本仓库统一 LF）")
    if not raw.endswith(b"\n"):
        problems.append(f + ": 末尾缺少换行")
    elif raw.endswith(b"\n\n"):
        problems.append(f + ": 末尾多余空行（应恰好一个换行）")
print("  检查了 " + str(checked) + " 个文本文件")
if problems:
    print("发现以下问题：", file=sys.stderr)
    for x in problems:
        print("  - " + x, file=sys.stderr)
    sys.exit(1)
INNER
then
  note "✗ 文本卫生自检未通过（P2-17 / P2-14）。"
  note "  修法：补齐/去掉末尾换行，或去掉 BOM、把 CRLF 转为 LF。"
  record_failure "文本卫生自检（P2-17 / P2-14）"
else
  note "✓ 文本文件：无 BOM、无 CRLF、末尾恰好一个换行"
fi

note ""
# 1d-2) 密钥泄露自检 —— 拦截「明文凭据被提交进仓库」。
#     为什么需要：config.yaml 曾一度携带真实 auth_token（44 字符的网关令牌），
#     而它未被 .gitignore 忽略、每次 git add . 都可能被带进提交。个人端点与
#     凭据的正确归处是仓库外的 profile_sources 覆盖文件（见
#     core/profile_loader.py 的 "trunk config.yaml stays free of personal
#     endpoints"），主干 config.yaml 只应保留 auth_token_env 这类环境变量引用。
#     实现取两段式而不是单条大正则：先抓「敏感键: 值」行，再在 Python 里判定
#     该值是不是占位符/环境变量名。单条正则串联多个负向先行断言时，空分支会
#     让断言恒真，曾出现「探针文件含真实 token 却判定通过」的假阴性。
note "== 密钥泄露自检 =="
if ! "$PY" - <<'INNER'
import re
import subprocess
import sys

SKIP_SUFFIX = (
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".icns",
    ".pdf", ".zip", ".gz", ".woff", ".woff2", ".ttf", ".otf",
    ".dmg", ".exe", ".msi", ".deb", ".rpm", ".so", ".dylib",
    ".lock",
)

# 敏感键后面跟一个非空值（不含注释/空白）
SENSITIVE_LINE = re.compile(
    r"""(?im)^[ \t-]*"""
    r"""(auth_token|api_key|apikey|secret|password|passwd|access_token)\s*:\s*"""
    r"""["']?([^"'\s#]+)"""
)

# 占位符 / 环境变量引用 / 显式空值：都不算泄露
PLACEHOLDER = re.compile(
    r"""^(?:null|~|none|xxx+|\*+|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?"""
    r"""|[A-Z][A-Z0-9_]{3,}|CHANGEME|REDACTED|your[-_].*|example.*)$""",
    re.I,
)

# 高置信度的明文凭据前缀（与键名无关也要拦）
PREFIX_PATTERNS = (
    re.compile(r"\bsk-[A-Za-z0-9]{16,}\b"),
    re.compile(r"\bghp_[A-Za-z0-9]{20,}\b"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
)

# 同文本卫生：已跟踪 + 未跟踪都扫，否则新增文件里的凭据在提交前不会被拦下
files = subprocess.run(
    ["git", "ls-files", "-co", "--exclude-standard"],
    capture_output=True, text=True, check=True,
).stdout.split()
problems = []
for f in files:
    if f.lower().endswith(SKIP_SUFFIX):
        continue
    try:
        text = open(f, encoding="utf-8", errors="ignore").read()
    except OSError:
        continue
    for m in SENSITIVE_LINE.finditer(text):
        key, val = m.group(1), m.group(2)
        if PLACEHOLDER.match(val):
            continue
        if len(val) < 16:
            continue
        line_no = text[: m.start()].count("\n") + 1
        # 只回显键名与长度，绝不回显凭据本身
        problems.append(f"{f}:{line_no}: 疑似明文凭据（键 {key}，{len(val)} 字符）")
    for rx in PREFIX_PATTERNS:
        for m in rx.finditer(text):
            line_no = text[: m.start()].count("\n") + 1
            problems.append(f"{f}:{line_no}: 疑似明文凭据（匹配前缀 {m.group(0)[:3]}***）")

if problems:
    print("发现疑似明文凭据：")
    for item in sorted(set(problems)):
        print("  - " + item)
    print("  修法：把凭据移到仓库外的 profile_sources 覆盖文件，")
    print("        或在主干配置里改用 auth_token_env 环境变量引用。")
    sys.exit(1)
print("✓ 已跟踪文件中无明文凭据")
INNER
then
  note "✗ 密钥泄露自检未通过。"
  record_failure "密钥泄露自检（疑似明文凭据）"
fi

note ""
# 1d-3) 隐私泄露自检 —— 拦截当前版本中的私有域名、账户标识、个人邮箱、
#        非占位用户主目录与 PEM 私钥。规则文件只保存 SHA-256 摘要，避免
#        门禁自身再次写入敏感明文；只扫描当前工作树，不读取或改写 Git 历史。
note "== 隐私泄露自检 =="
if ! "$PY" scripts/check_privacy_leaks.py; then
  note "✗ 隐私泄露自检未通过。"
  record_failure "隐私泄露自检（私有域名 / 账户标识 / 个人邮箱 / 主目录 / 私钥）"
fi

note ""
# 1e) ruff 静态检查（P1-11）——与 CI 的 lint-ruff job 同判据、同路径。
#     为什么放进本脚本：此前 ruff 只存在于 CI workflow，本地跑不到；
#     而本仓库只做本地提交、从不推送 → CI 从未运行 → **ruff 实际从未被强制过**。
#     与 P2-17（文本卫生只在 CI）是同一类盲区，这里一并补上。
#     版本刻意与 CI 锁一致：ruff 的诊断集合随版本变化，不锁会让两边结论漂移。
RUFF_VERSION="0.16.9"
note "== ruff 静态检查（P1-11，ruff==${RUFF_VERSION}）=="
RUFF_BIN=""
if command -v ruff >/dev/null 2>&1; then
  RUFF_BIN="$(command -v ruff)"
elif [ -x .venv/bin/ruff ]; then
  # 项目内 venv 是贡献者的标准位置（.venv/ 已在 .gitignore 中）。
  # 此前这里找的是 /tmp/p05/venv/bin/ruff 这种个人临时目录 —— 换台机器即失效（Q0-3）。
  RUFF_BIN=".venv/bin/ruff"
elif [ -x /opt/homebrew/bin/ruff ]; then
  RUFF_BIN="/opt/homebrew/bin/ruff"
elif "$PY" -m ruff --version >/dev/null 2>&1; then
  RUFF_BIN="$PY -m ruff"
fi
if [ -z "$RUFF_BIN" ]; then
  # 原注释写「本地缺此步不会让结论与 CI 相反」—— 这句是错的：lint 有错时
  # 本地绿、CI 红，正是 P1-11 要根治的盲区。缺 ruff 必须计入失败。
  #
  # 但**不要在这里 exit**（2026-10-10 回归修正）：此前一 `exit 1`，后面的
  # Python 单元测试就完全没跑，输出停在「ruff 不可用」—— 实测被误读成
  # 「测试失败」，而真相是「测试未执行」。现在记为失败并继续往下跑。
  note "✗ 未找到 ruff —— 静态检查无法执行，本地结论不能代表 CI"
  note "  安装：$PY -m pip install \"ruff==${RUFF_VERSION}\""
  record_failure "ruff 不可用（P1-11 / Q0-6）"
else
  have="$($RUFF_BIN --version 2>&1 | awk '{print $2}')"
  if [ "$have" != "$RUFF_VERSION" ]; then
    note "  ⚠ ruff 版本为 ${have}，CI 锁的是 ${RUFF_VERSION} —— 诊断集合可能不同"
  fi
  if ! $RUFF_BIN check core tests scan.py scripts setup.py; then
    note ""
    note "✗ ruff 静态检查未通过（P1-11）。CI 的 lint-ruff 会用同一命令拦下。"
    record_failure "ruff 静态检查（P1-11）"
  else
    note "✓ ruff check 通过（$(printf '%s' "$RUFF_BIN")）"
  fi
fi
note ""

# 1f) JS 用例（T-3）——与 CI 的 test-js job 同命令。
#     这是第三处「只在 CI 生效」的检查：node 本地可用（上面已自动并入 PATH），
#     命令 `node --test tests/gui_helpers.test.mjs` 本地完全可跑，却从未被本脚本执行。
#     它测的是 gui/dashboard.html 内联脚本的纯函数（escapeHtml/stripAnsi/
#     cliErrDetail/cliFailLines/dotFor）—— 恰好是 GUI 改动最容易碰坏的地方。
note "== JS 用例（T-3，node --test）=="
# Q1-1：本地 node 主版本与 CI 不一致时必须显式告警。
# `node --test` 在 node 20 与 26 上并非完全等价（报告格式与部分 API 行为跨大版本有变化），
# 而 T-3 是 GUI 纯函数（escapeHtml/stripAnsi 等）的主要防线 —— 不告警就会出现
# 「本地绿不保证 CI 绿，反之亦然」而无人察觉。
CI_NODE_MAJOR=20
LOCAL_NODE_MAJOR="$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo '')"
if [ -n "$LOCAL_NODE_MAJOR" ] && [ "$LOCAL_NODE_MAJOR" != "$CI_NODE_MAJOR" ]; then
  note "  ⚠ node 主版本不一致：本地 v$LOCAL_NODE_MAJOR vs CI v$CI_NODE_MAJOR"
  note "    node --test 跨大版本的报告格式/API 行为有差异，本地结论未必等价于 CI。"
fi
if ! command -v node >/dev/null 2>&1; then
  note "  ✗ node 不在 PATH，跳过 JS 用例（上面已尝试并入 /opt/homebrew/bin）"
  record_failure "JS 用例未执行（node 不在 PATH，T-3 覆盖缺口）"
elif [ ! -f tests/gui_helpers.test.mjs ]; then
  note "  ✗ 找不到 tests/gui_helpers.test.mjs"
  record_failure "JS 用例未执行（缺 tests/gui_helpers.test.mjs）"
else
  if ! node --test tests/gui_helpers.test.mjs; then
    note ""
    note "✗ JS 用例未通过（T-3）。CI 的 test-js 会用同一命令拦下。"
    record_failure "JS 用例（T-3，node --test）"
  else
    note "✓ node --test tests/gui_helpers.test.mjs 通过"
  fi
fi
note ""

note ""
# 1g) Rust 单元测试（Q0-5）—— 与 CI 的 test-rust job 同命令。
#     此前本地门禁完全没有 cargo，而脚本头部宣称「与 CI 等价」：
#     lib.rs 的 run_cli/open_url 安全边界回归在本地永远看不见（本地绿、CI 红）。
note "== Rust 单元测试（Q0-5，CI test-rust 同命令）=="
if ! command -v cargo >/dev/null 2>&1; then
  note "  ✗ 未找到 cargo，cargo test 未执行 —— 本次结果**不含** Rust 侧（lib.rs）"
  note "     这是覆盖缺口，不是通过：CI 的 test-rust 仍会跑。"
  note "     安装 Rust：https://rustup.rs"
  record_failure "Rust 单元测试未执行（cargo 不在 PATH，Q0-5 覆盖缺口）"
else
  if ! (cd src-tauri && cargo test --quiet); then
    note ""
    note "✗ cargo test 未通过（Q0-5）。CI 的 test-rust 会用同一命令拦下。"
    record_failure "Rust 单元测试（cargo test）"
  else
    note "✓ cargo test 通过（src-tauri）"
  fi
fi
note ""

note "== 运行（命令与 .github/workflows/test.yml 一致）=="
note "   $PY -m unittest discover -s tests -p '$CI_PATTERN' $*"
note ""

out="$("$PY" -m unittest discover -s tests -p "$CI_PATTERN" "$@" 2>&1)"
rc=$?
printf '%s\n' "$out" | tail -n 15

skipped="$(printf '%s\n' "$out" | sed -n 's/.*skipped=\([0-9][0-9]*\)).*/\1/p' | tail -n 1)"

note ""
if [ "$rc" -ne 0 ]; then
  note "✗ 单元测试未通过（exit=${rc}）"
  record_failure "Python 单元测试（unittest discover，exit=${rc}）"
elif [ -z "$skipped" ]; then
  note "· 未能从汇总行解析 skipped 数，跳过基线比对"
elif [ "$skipped" -eq "$CI_BASELINE_SKIPPED" ]; then
  note "✓ 单元测试通过，skipped=${skipped}，与 CI 基线一致"
else
  note "✗ skipped=$skipped ≠ CI 基线 $CI_BASELINE_SKIPPED"
  note "    多出的 skip 表示有用例没真正执行，本地结论不足以代表 CI。"
  note "    最常见原因：node 不在 PATH（见上），或缺少可选依赖。"
  if [ "${CI_ALLOW_SKIP_DRIFT:-}" = "1" ]; then
    note "    CI_ALLOW_SKIP_DRIFT=1 已显式豁免，按通过处理。"
  else
    note "    Q0-6：这一不一致本身就是失败信号（此前仍以 0 退出）。"
    note "    确认无碍时用 CI_ALLOW_SKIP_DRIFT=1 显式豁免。"
    record_failure "skipped=${skipped} 与 CI 基线 ${CI_BASELINE_SKIPPED} 不一致"
  fi
fi

note ""
# 1h) 干净环境自检 —— 抓「本地过、CI 挂」的测试。
#     2026-10-23 实际发生：3 个 execute_plan 测试依赖本机真实存在的
#     ~/.skills-manager/skills/<name> 目录（execute_plan 会调 verify_installed
#     读文件系统），本地有目录所以全绿，CI 干净环境直接挂。
#     这类缺陷在「本机跑全量」时永远看不见，必须换空 HOME 才暴露。
note "== 干净环境自检（模拟 CI 无用户数据环境）=="
if [ -x scripts/ci_clean_env_check.sh ]; then
  # PYTHON 必须传下去：子脚本自己用裸 python3 时会另找一份解释器，
  # 与本脚本（可能已回退到 3.11 或用 PYTHON= 指定）不一致 —— 那样「干净环境
  # 自检」测的就不是同一套运行时，低版本还会以整批 _FailedTest 伪装成产品失败。
  if PYTHON="$PY" bash scripts/ci_clean_env_check.sh > /tmp/ci_clean_env.log 2>&1; then
    note "  ✓ 空 HOME 环境下单元测试同样通过（无本机数据依赖）"
  else
    note ""
    grep -E '^(FAIL|ERROR):' /tmp/ci_clean_env.log | head -10 || true
    note "  ✗ 存在依赖本机用户数据的测试：本地过、CI 会挂"
    note "     修法：在该用例里 mock 掉读文件系统的函数（如 verify_installed）"
    record_failure "干净环境自检（测试依赖本机用户数据）"
  fi
else
  note "  · scripts/ci_clean_env_check.sh 不存在，跳过"
fi

print_summary_and_exit
