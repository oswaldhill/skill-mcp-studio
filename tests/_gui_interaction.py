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
        // 同步 no-op：真实等待由 --virtual-time-budget 承担。
        // 保留这个方法名是为了让用例读起来仍表达「等界面稳定」的意图。
        settle: function (_ms) { return true; }
      };
      // 同步求值：--dump-dom 的快照时刻不可靠地晚于 Promise 微任务，
      // 异步链会让 value 丢失（实测 payload 只剩 {ok:true}）。
      // 需要「等一等」的场景用 api.flush(ms) —— 它返回同步可读的占位，
      // 真实延迟由外层 virtual-time-budget 承担。
      var value = (USER_CODE)(api);
      if (value && typeof value.then === 'function') {
        report({ ok: false, error: 'probe 必须同步返回；异步请改用多次 run_probe' });
      } else {
        report({ ok: true, value: value });
      }
    } catch (e) {
      report({ ok: false, error: String(e && e.message || e) });
    }
  }, 1200);
})();
</script>"""


_MGMT_CACHE: dict = {}


def _management_snapshot() -> dict:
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


def run_probe(user_code: str, budget_ms: int = 12000, timeout: int = 180,
              with_data: bool = False) -> dict:
    """在真实 Chrome 里执行 `user_code`（一个 `(api) => value` 的表达式）。

    返回 `{"ok": bool, "value"|"error": ...}`。
    注入失败（找不到 #__probe_out）时抛 AssertionError —— 静默返回空 dict
    会让调用方的断言以「键不存在」的形式失败，掩盖真实原因。
    """
    chrome = find_chrome()
    assert chrome, "找不到 Chrome"
    assert DIST.exists(), f"缺少构建产物：{DIST}（先跑 scripts/build_gui.py）"

    html = DIST.read_text(encoding="utf-8")
    injected = _HARNESS.replace("USER_CODE", user_code)
    assert "USER_CODE" not in injected, "探测脚本替换失败"

    prefix = ""
    if with_data:
        # 注入 mock IPC：必须早于 app.js（defer）执行，所以放 <head> 最前
        snapshot = json.dumps(_management_snapshot(), ensure_ascii=False)
        prefix = MOCK_IPC % snapshot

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
        proc = subprocess.run(
            [
                chrome,
                "--headless",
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
