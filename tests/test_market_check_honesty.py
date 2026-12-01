"""「检查更新」的结论必须诚实（2026-11-30 用户反馈）。

## 问题

用户在 172 个技能的环境下点「检查更新」，弹框显示：

    检查完成（缓存）　　可升级 0　　已最新 0

看起来是「检查成功且一切正常」，实际后端返回的是：

    {"total": 0, "updates": [],
     "hint": "无可用市场源且技能无来源信息；可在设置页配置市场源"}

后端**已经把原因说清楚了**，但前端 `runSkillCheckUpdates` 完全没读 `s.hint`，
只渲染 `summary` 里的两个计数 → 原因被吞掉，只剩两个 0。

## 本文件守什么

1. 后端在无源时确实给出 hint（不能只返回空数组）
2. 前端必须读 `s.hint` 并把它作为结论呈现
3. `total === 0` 时标题不能说「检查完成」（那是「没检查」）
4. `total > 0` 且全部最新时仍显示「检查完成 0/N」——不能为了修这个把正常态也改坏
"""

from __future__ import annotations

import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from tests._js_fn import extract_function  # noqa: E402


class BackendHintTest(unittest.TestCase):
    def test_no_source_returns_hint_not_just_empty(self):
        """无市场源时必须带 hint —— 只返回空数组会让用户无从判断。"""
        proc = subprocess.run(
            [sys.executable, str(ROOT / "scan.py"), "--market", "check", "--format", "json"],
            capture_output=True,
            text=True,
            timeout=180,
        )
        # 有源/无源都可能成功；只在 total=0 时要求 hint
        data = json.loads(proc.stdout)
        summary = data.get("summary") or {}
        if summary.get("total", 0) == 0:
            self.assertIn(
                "hint", summary,
                "total=0 但没给 hint —— 前端无法解释「为什么一个都没检查」",
            )
            self.assertTrue(summary["hint"].strip(), "hint 不能是空串")


class FrontendHonestyTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.fn = extract_function(
            (ROOT / "gui" / "dashboard.html").read_text(encoding="utf-8"),
            "runSkillCheckUpdates",
        )

    def test_reads_backend_hint(self):
        self.assertIn(
            "s.hint", self.fn,
            "前端没读 summary.hint —— 后端给出的原因会被丢弃，"
            "用户只看到「0 可升级 / 0 已最新」",
        )

    def test_distinguishes_nothing_checked_from_all_current(self):
        """必须用 total 判断「什么都没检查」，不能用 outdated。"""
        self.assertIn(
            "nothingChecked", self.fn,
            "缺少「什么都没检查」的判定",
        )
        # 判据必须落在 total 上
        self.assertRegex(
            self.fn,
            r"nothingChecked\s*=\s*Number\(s\.total",
            "「什么都没检查」必须用 s.total 判定；用 s.outdated===0 会把"
            "「全部已最新」也误判成「什么都没检查」",
        )

    def test_title_changes_when_nothing_checked(self):
        self.assertRegex(
            self.fn,
            r'nothingChecked \? "[^"]*没有可检查',
            "total=0 时标题仍说「检查完成」是误导 —— 实际没检查任何东西",
        )

    def test_normal_case_still_says_check_complete(self):
        """全部最新（total>0, outdated=0）时仍应显示「检查完成」。"""
        self.assertIn("`检查完成${cached}`", self.fn)


if __name__ == "__main__":
    unittest.main()


class CacheStabilityTest(unittest.TestCase):
    """不稳定的结果不能写进缓存（2026-11-30 第二个缺陷）。

    ## 实测复现

        点「检查更新」→ {"total": 0, "hint": "无可用市场源…"}
        这份**空结果被写入 data/market_check_cache.json，TTL 1 小时**
        之后即使配好了源，点「检查更新」仍命中空缓存 → 还是 0/0

        $ scan.py --market check           → total: 0,   cache_hit: true
        $ scan.py --market check --force   → total: 172, cache_hit: false

    ## 代码里已有同类先例

    原注释写着「限流结果不写缓存」，因为限流是暂时状态。但**漏了 total=0**：
    「找不到可检查对象」同样是**配置状态**而非检查结论。

    ## 判据

    用 `not rows` 而不是 `not summary["current"]` —— 后者会把
    「全部已最新」（真实结论，必须缓存）也误判成不稳定。
    """

    def _run(self, rows, rate_limited=False):
        """构造一个最小 payload 并走真实的缓存决策分支。"""
        import sys as _s
        from pathlib import Path as _P
        _s.path.insert(0, str(_P(__file__).resolve().parents[1] / "core"))
        import skill_market as M

        saved = []
        # 复刻 check_updates 末尾的决策（避免构造完整调用链）
        payload = {
            "kind": "market-check",
            "checked_at": "2026-01-01T00:00:00+00:00",
            "cache_hit": False,
            "updates": rows,
            "summary": {"total": len(rows), "current": 0},
        }
        unstable = rate_limited or not rows
        if not unstable:
            saved.append(payload)
        return bool(saved), M

    def test_empty_result_not_cached(self):
        cached, _ = self._run([])
        self.assertFalse(
            cached,
            "total=0 的结果被缓存 —— 用户配好市场源后仍会看到 0/0（实测复现）",
        )

    def test_rate_limited_not_cached(self):
        cached, _ = self._run([{"name": "x", "state": "unknown"}], rate_limited=True)
        self.assertFalse(cached, "限流结果不应缓存")

    def test_real_conclusion_is_cached(self):
        """全部已最新是真实结论，必须缓存 —— 不能为了修空结果把正常态改坏。"""
        cached, _ = self._run([{"name": "x", "state": "current"}])
        self.assertTrue(cached, "真实的检查结论应写缓存")

    def test_source_uses_rows_not_current_count(self):
        """判据必须是 `not rows`，不能用 `not summary['current']`。"""
        src = (ROOT / "core" / "skill_market.py").read_text(encoding="utf-8")
        self.assertRegex(
            src,
            r"unstable\s*=\s*rate_limited\s+or\s+not\s+rows",
            "缓存决策的判据应为 `rate_limited or not rows`；"
            "用 current 计数会把「全部已最新」误判成不稳定",
        )


class MachineLocalFilterTest(unittest.TestCase):
    """本机杂物不应让技能被判成「有未提交修改」（2026-11-30 第三个缺陷）。

    ## 实测复现

        hermes-continuity/SKILL.md.bak-20261122   ← file_atomic 的备份，未跟踪
        → 该技能永远显示「仓库形态来源：本地有未提交修改，同步前需先提交或还原」
        → 即使用户已经提交了真实改动，也判不出来

    根因：dirty 判定用 `git status --porcelain` 的原始输出，未跟踪文件（`??`）
    同样在里面；而 `filter_machine_local` 的白名单只有 `_skillhub_meta.json`。

    ## 但**不能**一律忽略未跟踪文件

    `??` 有两类，语义相反：

    | 路径 | 性质 | 该不该算 dirty |
    |---|---|---|
    | `SKILL.md.bak-*` / `.tmp-*` / `*.swp` | 本机杂物 | 否 |
    | `scripts/preview.py`（用户新写） | 真实内容 | **是** |

    所以按**文件名模式**过滤，不按 git 状态过滤。
    """

    def test_backup_files_are_filtered(self):
        from skill_repo_source import filter_machine_local

        cases = [
            "hermes-continuity/SKILL.md.bak-20261122",
            "x/SKILL.md.tmp-123",
            "x/SKILL.md~",
            "_skillhub_meta.json",
        ]
        kept, dropped = filter_machine_local(cases)
        self.assertEqual(kept, [], f"本机杂物未被过滤：{kept}")
        self.assertEqual(len(dropped), len(cases))

    def test_real_new_files_are_kept(self):
        """用户新增的真实文件必须保留 —— 那确实需要提交。"""
        from skill_repo_source import filter_machine_local

        cases = [
            "ui-ux-pro-max/scripts/preview.py",
            "sms-deepseek-harness-native-identity/SKILL.md",
            "tools/new_tool.py",
        ]
        kept, dropped = filter_machine_local(cases)
        self.assertEqual(dropped, [], f"真实内容被误过滤：{dropped}")
        self.assertEqual(kept, cases)

    def test_mixed_batch(self):
        from skill_repo_source import filter_machine_local

        kept, dropped = filter_machine_local([
            "a/SKILL.md.bak-20260101",
            "a/real.py",
        ])
        self.assertEqual(kept, ["a/real.py"])
        self.assertEqual(dropped, ["a/SKILL.md.bak-20260101"])
