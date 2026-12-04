"""仓库形态：本地未提交修改不得影响版本判定（2026-12-04 用户要求）。

## 用户原话

> 第一个，如果是有明确的原因的，就直接显示原因，不要显示未知。
> 如果是有修改的，就以修改后的为准。
> 是否有修改，不作为无法判断版本的原因，根据版本中的内容进行判断即可。

## 原来的做法与问题

```python
if name in (snap.get("dirty") or set()):
    return "unknown", "仓库形态来源：本地有未提交修改，同步前需先提交或还原", base
```

本地有未提交修改直接判 `unknown`。用户看到「1 个未知」，反复点检查也不会变 --
只要不提交那批改动，结论永远是 unknown。**那不是结论，是拒绝回答。**

实测：`core` 有 52 项未提交改动（30 改 / 7 删 / 15 新增），永远显示未知。

## 现在的判据

`changed` 来自 `git diff --name-only origin/<branch> HEAD -- <skill>`
（**已提交内容** vs 上游基线）。本地未提交修改不影响这条 diff：

| changed | state |
|---|---|
| 非空 | `repo_outdated`（上游有新提交）|
| 空 | `current`（已提交内容与上游一致）|

本地脏改动只作**附注**（提醒同步前处理），不影响 state。

## 实测效果

改前：170 current + 1 unknown
改后：**171 current**，`core` 的 note 变成
「与 origin/master 基准一致 ...；本地有未提交修改，同步前需先提交或还原
（不影响版本结论）」
"""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from skill_repo_source import REPO_OUTDATED, classify  # noqa: E402


def _snap(**kw):
    base = {"ok": True, "branch": "master", "upstream": "origin/master",
            "upstream_time": "2026-11-30T22:51:01+08:00",
            "changed": set(), "dirty": set(), "stale": False, "error": ""}
    base.update(kw)
    return base


class DirtyDoesNotBlockVersionTest(unittest.TestCase):
    def test_dirty_without_upstream_change_is_current(self):
        """本地有改动、上游无新提交 → `current`（不是 unknown）。"""
        state, note, _ = classify("core", _snap(dirty={"core"}))
        self.assertEqual(state, "current")
        self.assertNotIn("无法判定", note)

    def test_dirty_with_upstream_change_is_outdated(self):
        """本地有改动、上游也有新提交 → 仍然要报 `repo_outdated`。"""
        state, note, _ = classify("core", _snap(dirty={"core"}, changed={"core"}))
        self.assertEqual(state, REPO_OUTDATED)
        self.assertNotIn("无法判定", note)

    def test_dirty_note_is_annotation_only(self):
        """脏改动要作为附注出现，并写明「不影响版本结论」。"""
        _, note, _ = classify("core", _snap(dirty={"core"}))
        self.assertIn("未提交修改", note)
        self.assertIn("不影响版本结论", note)

    def test_clean_skill_has_no_dirty_note(self):
        _, note, _ = classify("other", _snap())
        self.assertNotIn("未提交修改", note)

    def test_real_errors_still_unknown(self):
        """真正的失败（仓库不存在 / git 报错）仍然必须是 unknown。"""
        state, note, _ = classify("x", _snap(ok=False, error="不是 git 仓库"))
        self.assertEqual(state, "unknown")
        self.assertIn("不是 git 仓库", note)

    def test_stale_still_warns(self):
        """基准过期仍要在 note 里警告（这条不受本次改动影响）。"""
        _, note, _ = classify("x", _snap(stale=True, stale_reason="未能 fetch"))
        self.assertIn("基准可能过期", note)


if __name__ == "__main__":
    unittest.main()
