"""`--set-language` 的自调用参数：打包环境下不能把脚本名当参数。

## 背景（2026-12-14 真机复现）

`_run_locale` 的 `--set-language` 分支不自己写配置，而是**重跑自身**的
`--set-setting language=<code>`（复用那条通道的备份 + 原子写 + 回滚）：

```python
argv = [sys.executable, "scan.py", "--set-setting", f"language={code}"]
```

源码运行时没问题（`sys.executable` 是 python3，`scan.py` 是脚本路径）。
但 **PyInstaller 打包后 `sys.executable` 就是 CLI 自己**，再跟一个 `"scan.py"`
会被 argparse 当成**位置参数**：

    skill-mcp-studio-cli: error: unrecognized arguments: scan.py

结果：App 里切语言 100% 失败，弹「切换失败」，而命令行源码跑却正常 ——
典型的「打包后才暴露」缺陷。

本文件锁两条：
1. 冻结环境（`sys.frozen`）下 argv **不含** `scan.py`；
2. 源码环境下仍带 `scan.py`（否则源码运行反而坏掉）。
"""

import sys
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import cli_handlers_market  # noqa: E402


def _args() -> mock.Mock:
    return mock.Mock(
        set_language="en",
        list_languages=False,
        locale_bundle=None,
        locale_template=None,
        locale_import=None,
        dry_run=False,
        format="json",
        config=None,
    )


class SetLanguageArgvTest(unittest.TestCase):
    def _captured_argv(self, frozen: bool) -> list[str]:
        captured = {}

        def fake_run(argv, **kwargs):
            captured["argv"] = argv
            return mock.Mock(returncode=0, stdout="", stderr="")

        patches = [
            # `_run_locale` 里是函数内 `import subprocess`，模块上没有该属性，
            # 只能 patch 全局的 subprocess.run。
            mock.patch("subprocess.run", fake_run),
            mock.patch.object(sys, "frozen", frozen, create=True),
            # 语言校验也要 mock：`list_languages()` 在 frozen=True 时会去
            # 打包资源里找 locale，测试环境没有，会误报「未知语言」。
            mock.patch("i18n.set_language", return_value={"language": "en"}),
        ]
        for p in patches:
            p.start()
        try:
            rc = cli_handlers_market._run_locale(_args(), {"settings": {}}, None)
        finally:
            for p in patches:
                p.stop()
        self.assertEqual(rc, 0, "自调用应成功（fake_run 返回 0）")
        self.assertIn("argv", captured, "未发生自调用")
        return captured["argv"]

    def test_frozen_env_does_not_pass_script_name(self):
        """冻结环境下 argv 不能含 `scan.py` —— 那会被 argparse 当位置参数。"""
        argv = self._captured_argv(frozen=True)
        self.assertNotIn(
            "scan.py", argv,
            "打包环境把脚本名当参数传了：argparse 会报 "
            "`unrecognized arguments: scan.py`，语言切换必然失败",
        )
        self.assertIn("--set-setting", argv)

    def test_source_env_keeps_script_name(self):
        """源码环境下仍需 `scan.py`，否则 python3 不知道跑哪个脚本。"""
        argv = self._captured_argv(frozen=False)
        self.assertIn(
            "scan.py", argv,
            "源码环境缺脚本名：python3 无法定位入口",
        )


if __name__ == "__main__":
    unittest.main()
