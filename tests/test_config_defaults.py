"""默认配置（config.default.yaml）的不变量。

## 为什么需要这个文件

`config.default.yaml` 是**所有新设备第一次启动时播种出来的配置**。它写错一个字，
影响面不是"某台机器"，而是"每一个装上 App 的人"。2026-12-14 就踩了两次：

1. `profiles: []` —— 读取端只接受 dict，于是每一份播种出来的 config 都会让
   `--management` 以退出码 2 结束，管理台界面全空；
2. `unified_skills_dir: ~/.skills` —— 与代码里的 fallback（`~/.skills-manager/skills`）
   不一致。默认值指向一个空目录时，CLI 会**如实**返回 0 个技能，界面显示
   "Skills 0"，看起来像"没读到"，实际是"配错了地方"。

这两条都只能在真机上发现，单测里没人断言过。本文件把它们钉死。
"""

import sys
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from git_sources import FALLBACK_UNIFIED_DIR  # noqa: E402

DEFAULT_CONFIG = ROOT / "config.default.yaml"


def _defaults() -> dict:
    return yaml.safe_load(DEFAULT_CONFIG.read_text(encoding="utf-8"))


class DefaultConfigInvariantTest(unittest.TestCase):
    def test_profiles_is_mapping_not_list(self):
        """`profiles` 必须是 mapping。

        写成 `[]` 时 `endpoint_library.endpoint_entries()` 会抛
        `'profiles:' must be a mapping`，`--management` 直接退出码 2，
        界面停在静态占位（页脚 `…`、计数全 0、设置页空白）。
        """
        profiles = _defaults().get("profiles")
        self.assertIsInstance(
            profiles, dict,
            "config.default.yaml 的 profiles 必须是 mapping（空也写成 {}），"
            "写成 [] 会让 --management 以退出码 2 结束、管理台全空",
        )

    def test_unified_skills_dir_matches_code_fallback(self):
        """`unified_skills_dir` 必须与代码 fallback 指向同一处。

        两者分叉时，播种出来的配置会指向一个空目录，CLI 如实返回 0 个技能，
        界面显示「Skills 0」—— 看起来像读取失败，实际是配错了路径。
        """
        configured = _defaults().get("unified_skills_dir")
        self.assertEqual(
            configured, FALLBACK_UNIFIED_DIR,
            f"config.default.yaml 的 unified_skills_dir（{configured!r}）"
            f"与代码 fallback（{FALLBACK_UNIFIED_DIR!r}）不一致："
            "新设备播种后会指向空目录，技能列表显示 0",
        )

    def test_deepseek_harness_defaults_to_acp_with_read_only_candidates(self):
        """ACP profile 是 DSH 主写目标；其余 profile / 旧 JSON 只做只读兼容发现。"""
        dsh = next(
            (
                t for t in (_defaults().get("mcp_tools") or [])
                if t.get("name") == "DeepSeek Harness"
            ),
            None,
        )
        self.assertIsNotNone(dsh, "config.default.yaml 应有 DeepSeek Harness 条目")
        self.assertEqual(dsh.get("config_path"), "~/.dsh/profiles/acp/cordis.patch.yml")
        self.assertEqual(dsh.get("format"), "cordis_yaml")
        self.assertEqual(dsh.get("mcp_key_path"), ["hermes"])
        self.assertEqual(
            [c.get("path") for c in dsh.get("config_candidates") or []],
            [
                "~/.dsh/profiles/desktop/cordis.patch.yml",
                "~/.dsh/profiles/web/cordis.patch.yml",
                "~/.dsh/mcp.json",
            ],
        )
        self.assertIn(
            "~/.dsh/profiles/acp/cordis.patch.yml",
            (dsh.get("install") or {}).get("config_paths") or [],
        )


if __name__ == "__main__":
    unittest.main()
