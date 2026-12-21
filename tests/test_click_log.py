"""交互埋点（2026-12-04）。

## 记录什么

| 类型 | 内容 |
|---|---|
| `click` | 点击（元素 action / id / class / tag） |
| `input` | 输入（**只记长度与「是否像路径」，不记内容**） |
| `scroll` | 滚动（节流 200ms，记容器与百分比） |
| `hover` | 悬停（只记进入一次，仅 action/id 元素） |
| `nav` | 页面切换 |
| `error` | 前端未捕获异常 |

## 三条硬约束

### ① 不记输入内容

搜索词、仓库地址里可能含本机路径、私有仓库名甚至 token。
埋点的用途是「分析哪里用得卡」，不是「看用户输入了什么」。
`input` 事件只记 `value_len` 与 `has_path_like`。

### ② 绝不影响界面表现

批量上报（2 秒一批 / 40 条上限）、事件节流、**失败静默**。
埋点坏了不该把用户的点击变成错误弹窗。

### ③ 只落本地

CSP 是 `connect-src 'none'`（webview 不直连外部域名）。本模块刻意
**不提供任何上报能力**：数据只进 `data/click_events.log`，用户自行取用。

## 白名单

`ALLOWED_KINDS` + `_ALLOWED_FIELDS` 双重白名单：前端写错一个字段不该污染
日志，也防住「把整个 DOM 内容塞进来」。
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import _bundle  # noqa: E402
import click_log  # noqa: E402

HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")


class CleanTest(unittest.TestCase):
    def test_rejects_unknown_kind(self):
        self.assertIsNone(click_log._clean({"kind": "unknown"}))
        self.assertIsNone(click_log._clean({"kind": ""}))
        self.assertIsNone(click_log._clean({}))

    def test_accepts_all_allowed_kinds(self):
        for kind in click_log.ALLOWED_KINDS:
            with self.subTest(kind=kind):
                self.assertIsNotNone(click_log._clean({"kind": kind}))

    def test_drops_unknown_fields(self):
        """未列入白名单的字段必须被丢弃（防止把 DOM 内容塞进来）。"""
        out = click_log._clean({
            "kind": "click", "action": "ok",
            "secret_blob": "x" * 5000, "innerHTML": "<div>...</div>",
        })
        self.assertEqual(out["action"], "ok")
        self.assertNotIn("secret_blob", out)
        self.assertNotIn("innerHTML", out)

    def test_truncates_long_strings(self):
        out = click_log._clean({"kind": "click", "text": "x" * 500})
        self.assertLessEqual(len(out["text"]), 200)

    def test_drops_non_scalar_values(self):
        out = click_log._clean({"kind": "click", "action": "a",
                                "text": {"nested": 1}, "cls": [1, 2]})
        self.assertNotIn("text", out)
        self.assertNotIn("cls", out)


class AppendTest(unittest.TestCase):
    def test_appends_jsonl(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "click_events.log"
            with mock.patch.object(click_log, "_log_path", return_value=str(path)):
                click_log.append_events([
                    {"kind": "click", "action": "a"},
                    {"kind": "scroll", "target": "document"},
                ])
            lines = path.read_text(encoding="utf-8").strip().split("\n")
        self.assertEqual(len(lines), 2)
        for line in lines:
            rec = json.loads(line)
            self.assertIn("kind", rec)
            self.assertIn("t", rec, "每条必须有时间戳")

    def test_empty_batch_is_noop(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "x.log"
            with mock.patch.object(click_log, "_log_path", return_value=str(path)):
                self.assertIsNone(click_log.append_events([]))
            self.assertFalse(path.exists())

    def test_all_invalid_batch_is_noop(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "x.log"
            with mock.patch.object(click_log, "_log_path", return_value=str(path)):
                self.assertIsNone(click_log.append_events([{"kind": "bogus"}]))
            self.assertFalse(path.exists())

    def test_write_failure_is_silent(self):
        """磁盘不可写时必须安静放弃，不能抛异常（埋点不能阻断主流程）。"""
        with mock.patch.object(click_log, "_log_path",
                               return_value="/dev/null/nope/x.log"):
            self.assertIsNone(click_log.append_events([{"kind": "click"}]))

    def test_rotates_when_oversized(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "click_events.log"
            path.write_text("x" * (click_log._MAX_BYTES + 10), encoding="utf-8")
            with mock.patch.object(click_log, "_log_path", return_value=str(path)):
                click_log.append_events([{"kind": "click", "action": "after"}])
            self.assertTrue(Path(str(path) + ".1").exists(), "超限应轮转")
            self.assertIn("after", path.read_text(encoding="utf-8"))


class PathTest(unittest.TestCase):
    def test_source_mode_uses_repo_data_dir(self):
        with mock.patch.object(_bundle, "is_frozen", return_value=False):
            self.assertEqual(
                Path(click_log._log_path()),
                ROOT / "data" / "click_events.log",
            )

    def test_frozen_mode_uses_user_data_dir(self):
        """打包后不得写进已签名的 App 包，否则会破坏 codesign。"""
        with tempfile.TemporaryDirectory() as tmp:
            user_data = Path(tmp) / "user-data"
            with (
                mock.patch.object(_bundle, "is_frozen", return_value=True),
                mock.patch.object(_bundle, "_app_data_root", return_value=user_data),
            ):
                path = Path(click_log._log_path())
                written = click_log.append_events([{"kind": "click", "action": "mcp"}])

            self.assertEqual(path, user_data / "click_events.log")
            self.assertEqual(Path(written), path)
            self.assertTrue(path.is_file())
            self.assertNotIn(Path(click_log.__file__).resolve().parents[1], path.parents)


class SummaryTest(unittest.TestCase):
    def test_counts_by_kind_and_action(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "click_events.log"
            with mock.patch.object(click_log, "_log_path", return_value=str(path)):
                click_log.append_events([
                    {"kind": "click", "action": "a"},
                    {"kind": "click", "action": "a"},
                    {"kind": "click", "action": "b"},
                    {"kind": "scroll", "target": "document"},
                ])
                data = click_log.summarize()
        self.assertEqual(data["total"], 4)
        self.assertEqual(data["kinds"]["click"], 3)
        top = {r["action"]: r["count"] for r in data["actions"]}
        self.assertEqual(top["a"], 2)
        self.assertEqual(top["b"], 1)


class FrontendTest(unittest.TestCase):
    def test_does_not_record_input_content(self):
        """前端不得把 input 的原文写进埋点。

        这条是隐私底线：搜索词/路径里可能有本机信息。
        """
        start = HTML.index("function initClickLog(")
        body = HTML[start:start + 6500]
        self.assertIn("value_len", body)
        self.assertIn("has_path_like", body)
        # 不得出现把 el.value 直接塞进 trackEvent 的写法
        self.assertNotIn("value: v", body)
        self.assertNotIn("value: el.value", body)

    def test_batches_not_per_event(self):
        """必须批量上报（2 秒 / 40 条），不能每条一次 IPC。"""
        self.assertIn("flushMs: 2000", HTML)
        self.assertIn("maxBatch: 40", HTML)
        self.assertIn("CLICKLOG.queue.push", HTML)

    def test_scroll_and_hover_are_throttled(self):
        start = HTML.index("function initClickLog(")
        body = HTML[start:start + 6500]
        self.assertIn("scrollTimer", body, "滚动必须节流")
        self.assertIn("mouseover", body, "悬停用 mouseover 而非 mousemove")

    def test_all_event_kinds_wired(self):
        for kind in ("click", "input", "scroll", "hover", "nav", "error"):
            with self.subTest(kind=kind):
                self.assertIn(f'trackEvent("{kind}"', HTML)

    def test_failure_is_silent(self):
        """埋点失败不得影响界面。"""
        start = HTML.index("function trackEvent(")
        body = HTML[start:start + 900]
        self.assertIn("catch", body)
        self.assertIn("catch", HTML[HTML.index("function flushClickLog("):][:900])


class CliTest(unittest.TestCase):
    def test_flags_registered(self):
        parser = (ROOT / "core" / "cli_parser.py").read_text(encoding="utf-8")
        self.assertIn('"--click-log"', parser)
        self.assertIn('"--click-log-summary"', parser)

    def test_rust_allowlist(self):
        rs = (ROOT / "src-tauri" / "src" / "lib.rs").read_text(encoding="utf-8")
        for flag in ("--click-log", "--click-log-summary"):
            with self.subTest(flag=flag):
                self.assertIn(f'"{flag}"', rs)

    def test_no_network_capability(self):
        """埋点模块不得有任何上报能力（CSP 是 connect-src 'none'）。"""
        src = (ROOT / "core" / "click_log.py").read_text(encoding="utf-8")
        for forbidden in ("urllib", "requests", "http://", "https://", "socket"):
            with self.subTest(forbidden=forbidden):
                self.assertNotIn(forbidden, src)


if __name__ == "__main__":
    unittest.main()


class ResponseTimeTest(unittest.TestCase):
    """点击响应耗时必须被测量（2026-12-04 用户：「点了要等很久才弹出来」）。

    ## 为什么量「到 DOM 变化」

    用户感知的「有反应」= 界面变了。处理器同步返回不代表用户看到变化。

    ## 实测结论（真机 23 次点击）

    | 指标 | 值 |
    |---|---|
    | 最快 | 1ms |
    | 中位 | 19ms |
    | 最慢 | 61ms |
    | 超 300ms | **0 次** |

    **前端交互本身不慢**。弹窗 2-4ms 就开了。用户感觉的「慢」如果存在，
    只能来自「数据加载完成的那一刻」，而不是点击响应。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_measures_duration_to_dom_change(self):
        start = self.HTML.index("function _startClickProbe(")
        body = self.HTML[start:start + 1800]
        self.assertIn("MutationObserver", body, "应观察 DOM 变化而非函数返回")
        self.assertIn("performance.now()", body)
        self.assertIn("dur:", body)

    def test_has_timeout_fallback(self):
        """1 秒内没变化也要记下来（dur=1000 表示「几乎没反馈」）。

        从 2 秒收到 1 秒：2 秒会让一次「完全没反应」的点击延迟整整 2 秒
        才进日志，排查时容易误以为「这次没点到」。
        """
        start = self.HTML.index("function _startClickProbe(")
        body = self.HTML[start:start + 2400]
        self.assertIn("setTimeout", body)
        self.assertIn("1000", body)

    def test_rapid_clicks_are_not_lost(self):
        """连点时前一次探针必须被结算，不能直接丢弃。

        2026-12-04 实测：点 3 次只记 2 条 —— 因为新的 `_startClickProbe`
        直接把上一次的 observer disconnect 掉，那次点击完全蒸发。
        「丢失」比「记错」更糟：它把「点了没反应」掩盖成「没点到」。
        """
        start = self.HTML.index("function _startClickProbe(")
        body = self.HTML[start:start + 2400]
        self.assertIn("_clickProbePending", body)
        self.assertIn("prev.t0", body)

    def test_probe_ignores_none_layout_mutations(self):
        """探针不能监听 characterData。

        i18n 的 applyI18n 会在 60ms 后重写 textContent；若探针把它也算作
        「有响应」，会把 9ms 的关闭记成 468ms（实测）。
        """
        start = self.HTML.index("function _startClickProbe(")
        body = self.HTML[start:start + 2400]
        self.assertNotIn("characterData: true", body)
        self.assertIn("attributeFilter", body)

    def test_summary_reports_slowest(self):
        src = (ROOT / "core" / "click_log.py").read_text(encoding="utf-8")
        self.assertIn("slowest", src)
        self.assertIn("slow_count", src)

    def test_keyboard_activation_is_tracked(self):
        """键盘 Enter/Space 不产生 click 事件，必须单独采。"""
        start = self.HTML.index("function initClickLog(")
        body = self.HTML[start:start + 6500]
        self.assertIn('addEventListener("keydown"', body)
        self.assertIn("isButtonish", body)


class BlurPerformanceTest(unittest.TestCase):
    """弹窗遮罩不得使用全屏 `backdrop-filter: blur()`（2026-12-04）。

    ## 为什么

    Retina 窗口 2560x1720 实际是 **5120x3440 像素**。`::backdrop` 上的
    `blur(6px)` 意味着每帧都要对整屏做高斯模糊再合成 —— 弹窗首帧明显卡顿。

    用户体感「点了要等一会才弹出来」，而埋点显示点击响应只有 1-6ms。
    **慢的不是 JS，是这一帧的 GPU 合成。**

    ## 现在怎么办

    加深遮罩透明度（.42 → .55）保持层次，不做模糊。
    层次感靠明度差表达，不靠模糊。

    ## 为什么这条要写成测试

    `backdrop-filter` 看起来「更精致」，很容易被后来者加回来。
    """

    HTML = (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8")

    def test_no_backdrop_filter_anywhere(self):
        self.assertEqual(
            self.HTML.count("backdrop-filter"), 0,
            "不得使用 backdrop-filter：全屏模糊会拖慢弹窗首帧")

    def test_mask_keeps_depth_with_opacity(self):
        """去掉模糊后必须加深遮罩，否则弹窗和背景糊在一起。"""
        for pattern in ("rgba(0,0,0,.5)", "rgba(0,0,0,.55)"):
            with self.subTest(pattern=pattern):
                self.assertIn(pattern, self.HTML)
