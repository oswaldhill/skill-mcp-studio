"""在真实 Chrome 里驱动 `dashboard.html` 的**交互**，而不只是静态断言。

## 为什么需要（2026-11-30 评审）

GUI 侧 469 个测试里只有 11 个真正执行 JS，其余都是 grep 源码字符串。
评审确认的后果：**所有写操作零覆盖** —— `add-agent`、`fix-all`、
`skill-delete`、`rm-endpoint`、`store-credential` 等有副作用的操作，
没有一个测试验证过「点了之后会发生什么」。

根因不是态度，而是**缺少驱动真实交互的基建**。本模块补上它。

## 做法

不引入 Playwright/Selenium（新增依赖），复用项目已有的
`--headless --dump-dom` 能力：

1. 把 `gui/dist/dashboard.html` 复制一份，在 `<head>` 注入探测脚本
2. 探测脚本在应用初始化后执行真实 DOM 操作（点击、读状态）
3. 把结果写进一个 `#__probe` 元素
4. `--dump-dom` 取回，解析 `#__probe` 的文本

已验证可行（点侧栏 → 页面切换 → 回吐 `settings-visible=true`）。

## 边界（如实说明）

* 只能验证**前端行为**：事件绑定、页面切换、渲染输出、错误分支
* **不能**验证真实写盘 —— 那需要 `tauriInvoke`，浏览器里不存在。
  写操作的动作分发（`data-action` → 处理函数）可以测，落到 IPC 就会停住
* 依赖 Chrome；没有 Chrome 时整体 skip（不污染 CI，见 `skipUnless`）

## 用法

    from tests._gui_interaction import run_probe, chrome_available

    @unittest.skipUnless(chrome_available(), "需要 Chrome")
    def test_something(self):
        result = run_probe("...JS...")
        self.assertIn("ok", result)
"""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / "gui" / "dist" / "dashboard.html"

CHROME_CANDIDATES = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
]


def find_chrome() -> str | None:
    for cand in CHROME_CANDIDATES:
        if Path(cand).exists():
            return cand
    return shutil.which("google-chrome") or shutil.which("chromium")


def chrome_available() -> bool:
    return find_chrome() is not None and DIST.exists()


def snapshot_has_renderable_data() -> bool:
    """当前环境是否具备渲染交互所需的真实数据（技能行 + MCP 端点）。

    ## 为什么需要（2026-12-14）

    `test_gui_all_actions` / `test_gui_variant_actions` 里的用例要**点到**
    技能 kebab 菜单、MCP 端点行上的按钮。这些按钮只在有数据时渲染。
    开发机上有真实技能库与端点配置，CI runner 上两者都为空 ——
    于是「一个按钮都没出现」，断言失败。

    这类用例验证的是「有数据时渲染 + 分发」，与数据来源无关；
    环境没有数据时跳过，比在 CI 上伪造一份易失配的 fixture 更诚实。
    """
    snap = management_snapshot()
    skills = (snap.get("skills") or {}).get("skills") or []
    endpoints = ((snap.get("mcp") or {}).get("endpoints") or [])
    return bool(skills) and bool(endpoints)


# 探测脚本的骨架：等应用初始化 → 跑用户代码 → 回吐
#: 让页面认为自己在 Tauri 里，并返回一份**带数据**的 --management 快照。
#:
#: ## 为什么需要（2026-12-01）
#:
#: 29/80 个按钮是**数据驱动渲染**的（如 `fix-mcp` 需要有客户端行、
#: `check-credential` 需要有端点），浏览器里 `tauriInvoke` 为 undefined 时
#: 页面只用空样例，这些按钮根本不出现在 DOM 里 —— 也就永远点不到。
#:
#: 这正是 `refreshBlocks` 那类缺陷的温床：**最危险的写操作按钮恰恰最难被点到**。
#:
#: 注入后 `runCli` 会拿到这份快照，页面渲染出完整列表，按钮才可覆盖。
#: 注意：这是**只读 mock** —— 任何写操作命令都返回 `code: 1`，
#: 保证点击写按钮时不会「成功」，也不会修改任何东西。
MOCK_IPC = """<script>
(function () {
  var MGMT = %s;
  var READS = %s;
  window.__TAURI__ = {
    invoke: function (cmd, payload) {
      if (cmd === "run_cli") {
        var args = (payload && payload.args) || [];
        var flag = args[0] || "";
        // 只读命令返回快照；其余一律失败（写操作在测试里不该"成功"）
        if (flag === "--management") {
          return Promise.resolve(JSON.stringify({ code: 0, stdout: JSON.stringify(MGMT), stderr: "" }));
        }
        if (flag === "--version") {
          return Promise.resolve(JSON.stringify({ code: 0, stdout: "0.51.0", stderr: "" }));
        }
        // 只读命令返回预生成的真实输出 —— 否则「点一下才渲染」的按钮
        // （ignore-change / show-config-backups / check-credential 等）
        // 永远不出现，也就永远点不到。
        // 两级索引：`--market` 这类带子命令的 flag 需要按「flag 子命令」查，
        // 否则 search / check / sources 会撞同一个键（实测 check 的输出
        // 被当成 search 的结果返回，界面显示「没有匹配的技能」）。
        var key = flag;
        if (args.length > 1 && String(args[1]).charAt(0) !== "-") {
          var two = flag + " " + args[1];
          if (READS[two] !== undefined) key = two;
        }
        var ro = READS[key];
        if (ro !== undefined) {
          return Promise.resolve(JSON.stringify({ code: 0, stdout: ro, stderr: "" }));
        }
        // `--set-language` 是**纯展示配置**（只写 config.yaml 的 settings.language，
        // 不碰任何客户端文件），因此允许在探针里「成功」——
        // 否则语言下拉永远走失败分支，测不出切换是否生效（真机 bug 被掩盖）。
        // `--click-log` 是本地埋点（只写 data/click_events.log，不联网、
        // 不改任何客户端配置），探针里必须放行 —— 否则测不出埋点是否工作。
        if (flag === "--click-log") {
          return Promise.resolve(JSON.stringify({ code: 0, stdout: "", stderr: "" }));
        }
        // `--ai-set` 只写 data/ai_config.json（本机配置，与客户端文件无关）。
        // 探针里放行是为了测「拉取模型列表」与「预览规格」——
        // 它们的前置步骤是 aiSaveConfig()（拿 API Key），
        // 若这里一律失败，那两个功能就永远测不到真实路径。
        // 探针跑在临时 HOME 下，不会污染用户配置。
        if (flag === "--ai-set") {
          return Promise.resolve(JSON.stringify({
            code: 0, stdout: JSON.stringify({ ok: true, config: {} }), stderr: ""
          }));
        }
        if (flag === "--set-language") {
          return Promise.resolve(JSON.stringify({
            code: 0, stdout: JSON.stringify({ language: args[1] }), stderr: ""
          }));
        }
        // 其余（写操作）一律失败：测试里不该真的改东西
        return Promise.resolve(JSON.stringify({
          code: 1, stdout: "", stderr: "mock: 写操作在探针中不执行"
        }));
      }
      if (cmd === "home_dir") return Promise.resolve("/tmp");
      return Promise.resolve(null);
    }
  };
})();
</script>"""


_HARNESS = """<script>
(function () {
  // 结果写进属性而非文本：--dump-dom 会对 textContent 做 HTML 转义，
  // 引号/尖括号被替换后 JSON.parse 容易失准。属性值同样会被转义，
  // 但只在 </div> 之外，解析更稳。
  function report(payload) {
    var d = document.createElement('div');
    d.id = '__probe_out';
    d.setAttribute('data-json', JSON.stringify(payload));
    d.textContent = 'done';
    document.body.appendChild(d);
  }
  setTimeout(function () {
    try {
      // 可选预热：在主探测前先触发一段操作（如点按钮触发异步渲染），
      // 然后等 WARMUP_SETTLE 毫秒让 Promise 链跑完再做断言。
      // 没有它就无法覆盖「点一下才渲染」的按钮 —— 主探测是同步的，
      // 拿不到异步结果。
      if (WARMUP) {
        try { (WARMUP)(); } catch (e) { /* 预热失败不阻断主探测 */ }
        // 异步等待：忙等会让 Chrome 虚拟时间卡死（Date.now 不前进）→ 超时。
        // 这里用 setTimeout，配合足够大的 --virtual-time-budget。
        setTimeout(runProbe, WARMUP_SETTLE);
        return;
      }
      runProbe();
    } catch (e) {
      report({ ok: false, error: String(e && e.message || e) });
    }
  }, 1200);

  function runProbe() {
    try {
      var api = {
        // 点击契合 data-action / data-page 的元素
        click: function (sel) {
          var el = document.querySelector(sel);
          if (!el) return { ok: false, reason: 'not found: ' + sel };
          el.click();
          return { ok: true };
        },
        text: function (id) {
          var el = document.getElementById(id);
          return el ? el.textContent : null;
        },
        html: function (id) {
          var el = document.getElementById(id);
          return el ? el.innerHTML : null;
        },
        visible: function (id) {
          var el = document.getElementById(id);
          return !!el && !el.classList.contains('hidden');
        },
        count: function (sel) { return document.querySelectorAll(sel).length; },
        exists: function (sel) { return !!document.querySelector(sel); },
        actions: function () {
          return Array.prototype.map.call(
            document.querySelectorAll('[data-action]'),
            function (el) { return el.getAttribute('data-action'); }
          );
        },
        // 真实异步等待：现在 harness 支持 async 探测（会 await 返回的
        // Promise），所以这里可以返回真正的 Promise。
        // 同步探测里调它没有意义（会被 await 但同步代码不等待），
        // 因此异步用例必须把探测函数声明成 async。
        settle: function (ms) {
          return new Promise(function (r) { setTimeout(r, ms); });
        }
      };
      // 同步求值：--dump-dom 的快照时刻不可靠地晚于 Promise 微任务，
      // 异步链会让 value 丢失（实测 payload 只剩 {ok:true}）。
      // 需要「等一等」的场景用 api.flush(ms) —— 它返回同步可读的占位，
      // 真实延迟由外层 virtual-time-budget 承担。
      var value = (USER_CODE)(api);
      if (value && typeof value.then === 'function') {
        // 允许异步探测：async 函数（如 showConfigBackups）点击后需要等
        // 事件循环才渲染 DOM —— 同步读取必然拿不到。
        // `--virtual-time-budget` 会推进定时器，Promise 链能在预算内完成。
        value.then(
          function (r) { report({ ok: true, value: r }); },
          function (e) { report({ ok: false, error: String(e && e.message || e) }); }
        );
      } else {
        report({ ok: true, value: value });
      }
    } catch (e) {
      report({ ok: false, error: String(e && e.message || e) });
    }
  }
})();
</script>"""


_MGMT_CACHE: dict = {}


def management_snapshot() -> dict:
    """取一份真实的 `--management` 快照（供 mock IPC 使用，结果缓存）。"""
    if "data" in _MGMT_CACHE:
        return _MGMT_CACHE["data"]
    import subprocess
    import sys as _sys

    proc = subprocess.run(
        [_sys.executable, str(ROOT / "scan.py"), "--management", "--format", "json"],
        capture_output=True, text=True, timeout=300,
    )
    data = json.loads(proc.stdout)
    _MGMT_CACHE["data"] = data
    return data


#: 探针里允许「成功返回」的只读命令 → 真实 CLI 输出（按需生成并缓存）。
#:
#: 为什么需要：多个按钮是「点一下才渲染」的（先跑一次只读命令，结果里才带
#: 后续操作按钮）。若这些命令都返回失败，对应按钮永远不出现 ——
#: 而它们恰好包含删除/恢复这类高危操作。
_READ_CACHE: dict = {}

_READ_COMMANDS = {
    "--snapshot": ["--snapshot", "--format", "json"],
    "--list-config-backups": ["--list-config-backups", "--format", "json"],
    "--list-icloud-backups": ["--list-icloud-backups", "--format", "json"],
    "--list-ignored": ["--list-ignored", "--format", "json"],
    "--list-rules": ["--list-rules", "--format", "json"],
    "--list-endpoints": ["--list-endpoints", "--format", "json"],
    "--list-mcp-inventory": ["--list-mcp-inventory", "--format", "json"],
    "--list-skill-states": ["--list-skill-states", "--format", "json"],
    "--native-identity": ["--native-identity", "--format", "json"],
    "--icloud-backup-status": ["--icloud-backup-status", "--format", "json"],
    "--auth-secret-status": ["--auth-secret-status", "all", "--format", "json"],
    "--list-git-sources": ["--list-git-sources", "--format", "json"],
    # 市场搜索是只读的（纯联网查询），可安全预取。
    # 注意：`--market search` 需要额外参数，_READ_COMMANDS 只按第一个 flag 索引，
    # 因此这里用「带默认查询词」的形式，供 GUI 面板渲染出可点的结果。
    "--market search": ["--market", "search", "--market-query", "figma",
                        "--format", "json"],
    "--market sources": ["--market", "sources", "--format", "json"],
    "--list-market-sources": ["--list-market-sources", "--format", "json"],
    # 市场默认清单（多词合并去重，实测约 3-5 秒）
    "--market-featured": ["--market-featured", "--format", "json"],
    # DSH 插件市场（数据源是 npm 上的 dsh-plugin-shop-catalog）
    "--dsh-plugins": ["--dsh-plugins", "--format", "json"],
    # MCP 服务市场（官方 registry）
    "--mcp-market": ["--mcp-market", "featured", "--format", "json"],
    # 多语言（语言包由后端合并好后一次取回）
    # 必须能按请求语言返回不同字典，否则测不出「切回中文」——
    # 之前写死 en，切 zh 时后端仍回 en，前端以前者为准则不切换（假通过）。
    # 两种语言各取一份：切到 zh 时要能拿到中文字典，否则测不出「切回中文」。
    "--locale-bundle zh": ["--locale-bundle", "zh", "--format", "json"],
    "--locale-bundle en": ["--locale-bundle", "en", "--format", "json"],
    "--list-languages": ["--list-languages", "--format", "json"],
    "--locale-template": ["--locale-template", "ja", "--format", "json"],
    "--dsh-market": ["--dsh-market", "featured", "--format", "json"],
    # AI 接入（2026-12-06）：设置页读它渲染配置卡片
    "--ai-status": ["--ai-status", "--format", "json"],
    # AI 偏好（2026-12-06）：顾问页对话区读它渲染约束芯片
    "--ai-prefs": ["--ai-prefs", "--format", "json"],
    # 模型列表（2026-12-08）：设置页「拉取」按钮读它渲染胶囊 + datalist。
    # 前端传的 argv 是 [--ai-models, --format, json]，按 mock 的 key 规则
    # （flag + 第一个非连字符参数）只有 flag 能命中，所以键就是裸 flag。
    "--ai-models": ["--ai-models", "--format", "json"],
    # 模型容量规格（2026-12-08）：设置页渲染「容量规格」区块 +
    # 切换模型时预览。同上，键为裸 flag。
    "--ai-model-spec": ["--ai-model-spec", "--format", "json"],
    "--ai-inventory": ["--ai-inventory", "--format", "json"],
    # DSH profile 删除预检（2026-12-05）：每个 profile 一项，供管理弹框取插件数/大小
    "--dsh-profile-delete-preview desktop": [
        "--dsh-profile-delete-preview", "desktop", "--format", "json"],
    "--dsh-profile-delete-preview headless": [
        "--dsh-profile-delete-preview", "headless", "--format", "json"],
    "--dsh-profile-delete-preview web-worker": [
        "--dsh-profile-delete-preview", "web-worker", "--format", "json"],
    "--dsh-profile-delete-preview antumi": [
        "--dsh-profile-delete-preview", "antumi", "--format", "json"],
    # 全量搜索（catalog 有 3 万多个，首屏只加载 60 条 —— 搜索必须走后端）
    "--dsh-market search": ["--dsh-market", "search", "--market-query", "dsh-go",
                            "--format", "json"],
    "--market": ["--market", "check", "--format", "json"],
}


def read_command_outputs() -> dict:
    """跑一遍只读命令，把输出缓存给 mock IPC 用（只跑一次）。"""
    if "data" in _READ_CACHE:
        return _READ_CACHE["data"]

    import subprocess
    import sys as _sys

    out: dict = {}
    for flag, args in _READ_COMMANDS.items():
        try:
            proc = subprocess.run(
                [_sys.executable, str(ROOT / "scan.py"), *args],
                capture_output=True, text=True, timeout=180,
            )
            if proc.returncode in (0, 1) and proc.stdout.strip():
                out[flag] = proc.stdout
        except (subprocess.TimeoutExpired, OSError):
            continue
    _READ_CACHE["data"] = out
    return out


def run_probe(user_code: str, budget_ms: int = 12000, timeout: int = 180,
              with_data: bool = False, warmup: str = "", warmup_settle_ms: int = 1500,
              snapshot_override: dict | None = None,
              read_overrides: dict | None = None) -> dict:
    """在真实 Chrome 里执行 `user_code`（一个 `(api) => value` 的表达式）。

    返回 `{"ok": bool, "value"|"error": ...}`。
    注入失败（找不到 #__probe_out）时抛 AssertionError —— 静默返回空 dict
    会让调用方的断言以「键不存在」的形式失败，掩盖真实原因。
    """
    chrome = find_chrome()
    assert chrome, "找不到 Chrome"
    assert DIST.exists(), f"缺少构建产物：{DIST}（先跑 scripts/build_gui.py）"

    html = DIST.read_text(encoding="utf-8")
    injected = _HARNESS.replace("USER_CODE", user_code).replace(
        "WARMUP", warmup if warmup else "null").replace(
        "WARMUP_SETTLE", str(warmup_settle_ms))
    assert "USER_CODE" not in injected, "探测脚本替换失败"

    prefix = ""
    if with_data or snapshot_override is not None or read_overrides:
        # 注入 mock IPC：必须早于 app.js（defer）执行，所以放 <head> 最前
        # snapshot_override 允许注入「变体数据」来触发双重条件渲染的按钮
        # （如「端点丢失」才出现的 fix-mcp）。见 test_gui_variant_actions.py。
        payload = snapshot_override if snapshot_override is not None else management_snapshot()
        snapshot = json.dumps(payload, ensure_ascii=False)
        # read_overrides：按命令名替换只读命令的输出，用于触发需要
        # 「特定列表内容」才渲染的按钮（如 restore-config-backup 需要 backups 非空）。
        read_map = dict(read_command_outputs())
        if read_overrides:
            read_map.update(read_overrides)
        reads = json.dumps(read_map, ensure_ascii=False)
        prefix = MOCK_IPC % (snapshot, reads)

    html = html.replace("<head>", "<head>" + prefix + injected, 1)

    # ## 必须写在 dist 目录内
    #
    # `dist/dashboard.html` 用 `<script src="app.js" defer>` 引脚本。若把页面
    # 复制到临时目录，app.js 不在旁边 → 脚本根本不加载 → 页面是死的，
    # 所有点击都无反应（这个坑让第一版探针全部假失败）。
    # 用 dist 内的临时文件名，保证相对引用可用；用完删除。
    probe_name = "_probe_tmp.html"
    page = DIST.parent / probe_name
    try:
        page.write_text(html, encoding="utf-8")
        # `--use-mock-keychain` 不可省：无头 Chrome 默认会去 login 钥匙串读写
        # `Chrome Safe Storage`（Cookie / 密码库的加密密钥）。探针用的是临时
        # profile，与钥匙串里既有条目的 ACL 对不上 → 每次拉起都弹一个系统级
        # 「找不到用于储存“Chrome”的钥匙串」窗（2026-12-01 实测：一次
        # `ci_clean_env_check.sh` 就把弹窗叠了好几层）。改用内存假钥匙串后
        # 弹窗消失，对 `--dump-dom` 的渲染结果零影响。
        #
        # `--user-data-dir` 同样不可省：只加 mock keychain 时 Chrome 仍会在
        # ~/Library/Application Support/Google/Chrome-headless/ 下新建
        # scoped_dirXXXXXX 临时 profile（2026-12-01 实测累积 367 个 / 973MB）。
        # 显式给出临时目录后不再向用户目录堆积，退出即随上下文自动清理。
        with tempfile.TemporaryDirectory(prefix="dsh-gui-probe-") as profile:
            proc = subprocess.run(
                [
                    chrome,
                    "--headless",
                    # 真机窗口 1280×860（见 app_ax_probe 的 list 输出），
                    # 默认 headless 只有 800×600 —— 表格会被压到 448px，
                    # 6 列挤在一起，量出来的布局问题在真机上根本不存在。
                    # 显式对齐真机尺寸，否则「窄视口」的假象会误导判断。
                    "--window-size=1280,860",
                    "--use-mock-keychain",
                    f"--user-data-dir={profile}",
                    "--disable-gpu",
                    "--no-sandbox",
                    "--allow-file-access-from-files",
                    "--dump-dom",
                    f"--virtual-time-budget={budget_ms}",
                    page.resolve().as_uri(),
                ],
                capture_output=True,
                text=True,
                timeout=timeout,
            )
    finally:
        page.unlink(missing_ok=True)

    m = re.search(r'id="__probe_out"[^>]*data-json="([^"]*)"', proc.stdout)
    assert m, (
        "探测脚本未回吐结果（页面可能未完成初始化）\n"
        f"  chrome rc={proc.returncode}\n"
        f"  stderr={proc.stderr[:400]}"
    )
    raw = m.group(1)
    # --dump-dom 会把文本里的引号转义成 HTML 实体
    raw = (
        raw.replace("&quot;", '"')
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
    )
    return json.loads(raw)
