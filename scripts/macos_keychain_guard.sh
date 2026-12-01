#!/usr/bin/env bash
#
# macOS 钥匙串搜索列表守卫（keychain search-list guard）。
#
# 背景
# ----
# macOS 的用户域钥匙串搜索列表存在
#   ~/Library/Preferences/com.apple.security.plist  →  DLDBSearchList
# 某些打包/签名工具会创建一个**临时钥匙串**并插到该列表首位，以便导入签名
# 证书；正常退出时会还原。一旦进程被中断、崩溃或 kill，临时目录里的
# .keychain 会被系统清掉，而列表条目仍留着，形成**指向不存在路径的幽灵条目**。
#
# 后果：任何应用（Chrome 保存密码、Electron safeStorage、codesign）通过
# Security.framework 解析「该往哪个钥匙串写」时失败，系统弹出
#     找不到钥匙串 / 找不到用于储存 "X" 的钥匙串
# 对话框（带「还原为默认」按钮），底层返回 errSecNoDefaultKeychain。
#
# 第二个坑：`security list-keychains -s` 会**静默失败**——返回 0 但列表没变。
# 已知诱因：
#   1) ~/Library/Preferences/com.apple.security.plist 属主变成 root；
#   2) 写入落在受沙箱限制的进程里（seatbelt 拒绝，security 只打印
#      UNIX[Operation not permitted] 或干脆不打印）。
# 因此本脚本的所有修复动作都以**回读校验**为准：security 写入后立即回读，
# 不一致就回退到 `defaults write` 直接重写 DLDBSearchList（defaults 走
# cfprefsd，能绕开直接写文件的权限/沙箱限制）。
#
# 子命令
# ------
#   check      只读检查。有幽灵条目 / 默认钥匙串失效 / login 不在列 → 退出码 1
#   repair     移除幽灵条目并校验（幂等）。--dry-run 只打印计划不落盘
#   ensure     check 通过则静默返回；否则自动 repair 再复检。打包/发布流程入口
#   snapshot   保存当前搜索列表与默认钥匙串到指定文件
#   restore    从 snapshot 产物还原
#
# 用法
# ----
#   scripts/macos_keychain_guard.sh check
#   scripts/macos_keychain_guard.sh repair --dry-run
#   scripts/macos_keychain_guard.sh repair
#   scripts/macos_keychain_guard.sh ensure
#   scripts/macos_keychain_guard.sh snapshot /tmp/kc-user.plist
#   scripts/macos_keychain_guard.sh restore /tmp/kc-user.plist
#
# 约束
# ----
#   * 只处理**用户域**（-d user）。系统域（/Library/Keychains/System.keychain）
#     需要 sudo，本脚本不碰。
#   * 无破坏性删除：修复只从「搜索列表」移除失效路径，不删除任何 .keychain 文件。
#   * 每次 repair 前自动导出偏好备份，路径会打印出来。
#   * repair 只做「移除」不做「发现」：若列表本身缺了本该在的钥匙串（例如
#     openvpn.keychain-db），不会自动补回（无法判断哪些该在）。缺失项可用
#     snapshot/restore 回滚，或手动 `security list-keychains -d user -s ...`。
#
# 已验证行为（本机实测）
# ----------------------
#   * 受 DSH/沙箱限制的进程里，`security list-keychains -s` 会静默失败
#     （exit 0 但列表不变，文件无写入），回退 defaults 路径可成功。
#   * 同理，沙箱内 `security add-generic-password` 会返回
#     UNIX[Operation not permitted]（exit 161）—— 所以本脚本不做写入性自检。
#   * `security list-keychains` 的读取结果可能比 plist 落后一拍（cfprefsd 缓存），
#     复检若偶发不一致，稍等重跑即可，不代表写入失败。
#
set -euo pipefail

PREFS_DOMAIN="com.apple.security"
PREFS_PLIST="$HOME/Library/Preferences/com.apple.security.plist"
LOGIN_KC="$HOME/Library/Keychains/login.keychain-db"

# 系统默认条目的 GUID 与子服务类型（沿用 Security.framework 既有格式）。
DEFAULT_GUID="{87191ca3-0fc9-11d4-849a-000502b52122}"
SUBSERVICE_TYPE=6

note() { printf '%s\n' "$*"; }
warn() { printf '%s\n' "$*" >&2; }
die()  { warn "✗ $*"; exit 1; }

usage() {
  sed -n '3,50p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

require_macos() {
  [ "$(uname -s)" = "Darwin" ] || { note "非 macOS，跳过钥匙串检查。"; exit 0; }
}

# 读取用户域搜索列表：每行一个原始路径（已去引号与缩进，可能含 ~ 前缀）。
read_user_list() {
  security list-keychains -d user 2>/dev/null \
    | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' \
          -e 's/^"//' -e 's/"$//' \
    | sed '/^$/d'
}

read_default_keychain() {
  security default-keychain 2>/dev/null \
    | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' \
          -e 's/^"//' -e 's/"$//' \
    | sed '/^$/d' | head -1
}

# 把条目里的 ~ 展开成 ${HOME}，便于做存在性判断。
expand_path() {
  local p="$1"
  case "$p" in
    "~/"*) printf '%s\n' "$HOME/${p#\~/}" ;;
    *)     printf '%s\n' "$p" ;;
  esac
}

# 比较两份列表（按展开后的绝对路径、保持顺序）是否等价。
# 用法: same_list "<多行期望列表>" "<多行实际列表>"
same_list() {
  local expected actual
  expected="$(printf '%s\n' "$1" | sed '/^$/d' | while IFS= read -r l; do expand_path "$l"; done)"
  actual="$(printf '%s\n' "$2" | sed '/^$/d' | while IFS= read -r l; do expand_path "$l"; done)"
  [ "$expected" = "$actual" ]
}

# ---------------------------------------------------------------------------
# check
# ---------------------------------------------------------------------------
cmd_check() {
  local list_str missing=0 count=0 line expanded
  list_str="$(read_user_list)"

  if [ -z "$list_str" ]; then
    warn "✗ 用户域钥匙串搜索列表为空"
    return 1
  fi

  while IFS= read -r line; do
    [ -z "$line" ] && continue
    count=$((count + 1))
    expanded="$(expand_path "$line")"
    if [ ! -e "$expanded" ]; then
      warn "✗ 幽灵条目（路径不存在）: $line"
      missing=$((missing + 1))
    fi
  done <<< "$list_str"

  local default_kc
  default_kc="$(read_default_keychain)"
  if [ -n "$default_kc" ]; then
    if [ ! -e "$(expand_path "$default_kc")" ]; then
      warn "✗ 默认钥匙串指向不存在的路径: $default_kc"
      missing=$((missing + 1))
    fi
  else
    warn "✗ 无法读取默认钥匙串"
    missing=$((missing + 1))
  fi

  case "$list_str" in
    *login.keychain*) ;;
    *)
      warn "⚠ login.keychain-db 不在搜索列表中（导致找不到可写钥匙串）"
      missing=$((missing + 1))
      ;;
  esac

  if [ "$missing" -gt 0 ]; then
    warn "检查未通过：$missing 项问题。可执行：$0 repair"
    return 1
  fi

  note "✓ 钥匙串搜索列表健康（$count 项，路径全部存在）"
  return 0
}

# ---------------------------------------------------------------------------
# 修复写入：优先 security，失败则回退 defaults
# ---------------------------------------------------------------------------
apply_via_security() {
  local list_str="$1" old_ifs="$IFS"
  IFS=$'\n'
  # shellcheck disable=SC2086  # 故意按行分词，避免路径含空格时被拆碎
  security list-keychains -d user -s $list_str 2>&1 || true
  IFS="$old_ifs"
}

apply_via_defaults() {
  local list_str="$1" line
  local -a items=()
  # 注意：每个 dict 必须作为**单个**参数传入。若把 <key>/<value> 拆成多个
  # 数组元素，defaults 会把碎片当独立项解析并报
  #   Could not parse: <dict>... Try single-quoting it.
  while IFS= read -r line; do
    [ -z "$line" ] && continue
    items+=("<dict><key>DbName</key><string>${line}</string><key>GUID</key><string>${DEFAULT_GUID}</string><key>SubserviceType</key><integer>${SUBSERVICE_TYPE}</integer></dict>")
  done <<< "$list_str"
  if [ "${#items[@]}" -eq 0 ]; then
    return 1
  fi
  defaults write "$PREFS_DOMAIN" DLDBSearchList -array "${items[@]}"
}

# ---------------------------------------------------------------------------
# repair
# ---------------------------------------------------------------------------
cmd_repair() {
  local dry_run=0
  [ "${1:-}" = "--dry-run" ] && dry_run=1

  local list_str kept="" line expanded removed=0 changed=0
  list_str="$(read_user_list)"

  while IFS= read -r line; do
    [ -z "$line" ] && continue
    expanded="$(expand_path "$line")"
    if [ -e "$expanded" ]; then
      # 去重：同一路径只保留一次，避免注入测试或重复写入造成条目叠加。
      case $'\n'"$kept" in
        *$'\n'"$line"$'\n'*)
          warn "  移除重复条目: $line"
          changed=1
          ;;
        *) kept+="$line"$'\n' ;;
      esac
    else
      warn "  移除失效条目: $line"
      removed=$((removed + 1))
      changed=1
    fi
  done <<< "$list_str"

  # login 必须可写；缺失则补到队首。
  case "$kept" in
    *login.keychain*) ;;
    *)
      warn "  补回登录钥匙串: $LOGIN_KC"
      kept="$LOGIN_KC"$'\n'"$kept"
      changed=1
      ;;
  esac
  kept="$(printf '%s' "$kept" | sed '/^$/d')"

  local default_kc default_bad=0
  default_kc="$(read_default_keychain)"
  if [ -z "$default_kc" ] || [ ! -e "$(expand_path "$default_kc")" ]; then
    default_bad=1
  fi

  if [ "$changed" -eq 0 ] && [ "$default_bad" -eq 0 ]; then
    note "✓ 无需修复：搜索列表已全部有效，默认钥匙串正常"
    return 0
  fi

  if [ "$dry_run" -eq 1 ]; then
    note "[dry-run] 将把搜索列表设置为："
    printf '%s\n' "$kept" | sed 's/^/    /'
    [ "$default_bad" -eq 1 ] && note "[dry-run] 将把默认钥匙串重置为: $LOGIN_KC"
    return 0
  fi

  # 备份偏好（含原始 DLDBSearchList）
  local backup
  backup="$(mktemp -t keychain-prefs-XXXXXX).plist"
  if defaults export "$PREFS_DOMAIN" "$backup" 2>/dev/null; then
    note "  已备份偏好到: $backup"
  else
    warn "  ⚠ 偏好备份失败，继续（repair 不含破坏性删除）"
    backup=""
  fi

  # 第一次尝试：security 官方接口
  apply_via_security "$kept"

  if ! same_list "$kept" "$(read_user_list)"; then
    warn "  security 写入未生效（已知的静默失败），回退 defaults 直接重写"
    # 不用 [ -w ] 预判可写性：在受限沙箱/ACL 场景下 -w 会给出假阴性，
    # 而 defaults 走 cfprefsd，往往仍能写入。以实际结果为准。
    if ! apply_via_defaults "$kept"; then
      warn "✗ defaults 写入失败"
      [ -n "$backup" ] && warn "  备份文件: $backup"
      if [ -O "$PREFS_PLIST" ]; then
        warn "  当前用户拥有 ${PREFS_PLIST}，但写入仍失败：请检查 ACL/沙箱，"
        warn "  或在终端（非沙箱环境）重跑: $0 repair"
      else
        warn "  $PREFS_PLIST 不属于当前用户，可能需要: sudo chown $(id -un) \"$PREFS_PLIST\""
      fi
      die "修复失败，请手动编辑 $PREFS_PLIST"
    fi
  fi

  # 复检
  if ! same_list "$kept" "$(read_user_list)"; then
    warn "✗ 修复后回读仍不一致。当前列表："
    read_user_list | sed 's/^/    /' >&2
    [ -n "$backup" ] && warn "  备份文件: $backup"
    return 1
  fi

  # 默认钥匙串若失效则重置
  if [ "$default_bad" -eq 1 ]; then
    security default-keychain -s "$LOGIN_KC" 2>&1 || true
    if [ ! -e "$(expand_path "$(read_default_keychain)")" ]; then
      warn "  ⚠ 默认钥匙串重置未生效，请在「钥匙串访问」中手动设为登录钥匙串"
    fi
  fi

  note "✓ 修复完成：移除 $removed 项失效条目"
  note "  当前搜索列表："
  read_user_list | sed 's/^/    /'
  [ -n "$backup" ] && note "  回滚命令: $0 restore $backup"
  return 0
}

# ---------------------------------------------------------------------------
# ensure：打包/发布流程入口
# ---------------------------------------------------------------------------
cmd_ensure() {
  if cmd_check >/dev/null 2>&1; then
    return 0
  fi
  warn "==> 检测到钥匙串搜索列表异常，尝试自动修复"
  cmd_repair || die "自动修复失败，请手动执行: $0 repair"
  cmd_check >/dev/null 2>&1 || die "修复后复检仍不通过，请手动检查「钥匙串访问」"
  note "✓ 已自动修复钥匙串搜索列表"
  return 0
}

# ---------------------------------------------------------------------------
# snapshot / restore
# ---------------------------------------------------------------------------
cmd_snapshot() {
  local out="${1:-}"
  [ -n "$out" ] || die "用法: $0 snapshot <输出文件.plist>"
  mkdir -p "$(dirname "$out")"
  defaults export "$PREFS_DOMAIN" "$out"
  read_default_keychain > "${out}.default-keychain"
  note "✓ 已保存快照: $out"
  note "  默认钥匙串记录: ${out}.default-keychain"
}

cmd_restore() {
  local src="${1:-}"
  [ -n "$src" ] || die "用法: $0 restore <快照文件.plist>"
  [ -f "$src" ] || die "快照不存在: $src"

  defaults import "$PREFS_DOMAIN" "$src"
  note "✓ 已还原偏好: $src"

  if [ -f "${src}.default-keychain" ]; then
    local kc
    kc="$(sed '/^$/d' "${src}.default-keychain" | head -1)"
    if [ -n "$kc" ]; then
      security default-keychain -s "$(expand_path "$kc")" 2>&1 || true
      note "✓ 已还原默认钥匙串: $kc"
    fi
  fi

  note "  当前搜索列表："
  read_user_list | sed 's/^/    /'
}

# ---------------------------------------------------------------------------
main() {
  require_macos
  local sub="${1:-}"
  [ $# -gt 0 ] && shift

  case "$sub" in
    check)    cmd_check "$@" ;;
    repair)   cmd_repair "$@" ;;
    ensure)   cmd_ensure "$@" ;;
    snapshot) cmd_snapshot "$@" ;;
    restore)  cmd_restore "$@" ;;
    ""|-h|--help|help) usage ;;
    *) die "未知子命令: ${sub}（可用: check / repair / ensure / snapshot / restore）" ;;
  esac
}

main "$@"
