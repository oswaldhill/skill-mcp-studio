"""Stage-4 follow-up: root -> per_skill link migration (design §14.1 P2).

Single-skill enable/disable requires the per-skill symlink form; every real
client today is root form. ``migrate_client_links`` converts one client with
the mcp_fixer safety shape: staging build -> backup root link -> atomic swap
-> post-write validate -> rollback on failure.
"""

import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

from skill_link_migrator import migrate_client_links  # noqa: E402
from skill_state import classify_skill_state, skill_link_form  # noqa: E402


def build_env(tmp):
    """repo with two skills; client as a root symlink at the repo."""
    repo = Path(tmp) / "repo"
    (repo / "memory-basic").mkdir(parents=True)
    (repo / "tdai").mkdir()
    client_parent = Path(tmp) / "client"
    client_parent.mkdir()
    client = client_parent / "skills"
    os.symlink(repo, client, target_is_directory=True)
    return repo, client


def tool(client):
    return {"name": "T", "skills_paths": [str(client)], "fix_supported": True}


class MigrateClientLinksTest(unittest.TestCase):
    def test_root_form_migrates_to_per_skill(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "migrated")
            self.assertFalse(os.path.islink(str(client)))
            self.assertTrue(os.path.isdir(str(client)))
            self.assertEqual(skill_link_form(str(client), str(repo)), "per_skill")
            for skill in ("memory-basic", "tdai"):
                link = client / skill
                self.assertTrue(os.path.islink(str(link)))
                self.assertEqual(
                    classify_skill_state(str(client), str(repo), skill), "enabled"
                )
            # original root link backed up then dropped on success
            leftovers = [
                p for p in os.listdir(str(client.parent)) if p != "skills"
            ]
            self.assertEqual(leftovers, [])

    def test_repo_is_not_touched(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            migrate_client_links(tool(client), str(repo))
            self.assertEqual(sorted(os.listdir(str(repo))), ["memory-basic", "tdai"])
            self.assertTrue(os.path.isdir(repo / "memory-basic"))

    def test_dry_run_leaves_root_link_untouched(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            result = migrate_client_links(tool(client), str(repo), dry_run=True)
            self.assertEqual(result["status"], "dry-run")
            self.assertTrue(os.path.islink(str(client)))
            self.assertEqual(skill_link_form(str(client), str(repo)), "root")

    def test_already_per_skill_is_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            os.unlink(str(client))
            client.mkdir()
            os.symlink(repo / "tdai", client / "tdai", target_is_directory=True)
            result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "unchanged")
            self.assertTrue(os.path.islink(str(client / "tdai")))

    def test_mixed_form_is_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            os.unlink(str(client))
            client.mkdir()
            (client / "real-entry").mkdir()
            os.symlink(repo / "tdai", client / "tdai", target_is_directory=True)
            result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "skip")
            self.assertTrue((client / "real-entry").is_dir())

    def test_fix_unsupported_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            t = tool(client)
            t["fix_supported"] = False
            result = migrate_client_links(t, str(repo))
            self.assertEqual(result["status"], "unsupported")
            self.assertTrue(os.path.islink(str(client)))

    def test_no_skills_paths_errors(self):
        result = migrate_client_links({"name": "T", "skills_paths": []}, "/tmp")
        self.assertEqual(result["status"], "error")

    def test_empty_repo_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "empty-repo"
            repo.mkdir()
            _, client = build_env(tmp)
            os.unlink(str(client))
            os.symlink(repo, client, target_is_directory=True)
            result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "error")
            self.assertIn("no skills", result["message"])
            self.assertTrue(os.path.islink(str(client)))

    def test_validate_failure_rolls_back_to_root_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            with mock.patch(
                "skill_link_migrator._validate_migration", return_value=False
            ):
                result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "error")
            self.assertIn("rolled back", result["message"])
            self.assertTrue(os.path.islink(str(client)))
            self.assertEqual(
                os.path.realpath(str(client)), os.path.realpath(str(repo))
            )
            leftovers = [p for p in os.listdir(str(client.parent)) if p != "skills"]
            self.assertEqual(leftovers, [])

    def test_rollback_refuses_to_delete_foreign_directory(self):
        """回滚时若 skills_dir 已被外部重建，必须拒绝删除（评审 S4）。

        ## 危险场景

        原写法直接 `shutil.rmtree(skills_dir)`，依据是「它应该是上一步刚
        放上去的 staging 目录」。这个假设从未被验证。若 validate 失败的原因
        恰好是 skills_dir 被别的实例/用户重建为**真实技能目录**，
        `rmtree` 会递归删掉真实用户数据。

        本用例在 validate 失败后、回滚前，把 skills_dir 换成一个含真实文件的
        目录，断言：
          1. 返回 error 且消息指明「被替换」
          2. **那个目录与里面的文件仍在**（没被删）
        """
        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            marker = Path(str(client)) / "precious-skill" / "SKILL.md"

            def _replace_with_real_dir(*_a, **_k):
                """模拟外部进程重建 skills_dir。"""
                import shutil as _sh
                _sh.rmtree(str(client), ignore_errors=True)
                marker.parent.mkdir(parents=True)
                marker.write_text("用户真实数据", encoding="utf-8")
                return False   # validate 失败 -> 触发回滚

            with mock.patch(
                "skill_link_migrator._validate_migration",
                side_effect=_replace_with_real_dir,
            ):
                result = migrate_client_links(tool(client), str(repo))

            self.assertEqual(result["status"], "error")
            self.assertIn("replaced", result["message"])
            self.assertTrue(
                marker.exists(),
                "外部重建的真实目录被 rmtree 删掉了 —— 用户数据丢失（S4 回归）",
            )
            self.assertEqual(marker.read_text(encoding="utf-8"), "用户真实数据")

    def test_rollback_failure_is_reported(self):
        """回滚时的备份回填失败要如实报告。

        ## mock 方式必须让真实移动发生

        原写法把 `os.replace` 整个 mock 成 `[None, None, OSError]` —— 前两次
        返回 None 但**目录根本没移动**。S4 修复后新增了 inode 校验，
        在「没真移动」的前提下 staging 与 skills_dir 的 inode 必然不同，
        于是被判成「被外部替换」而提前返回，测不到回填失败分支。

        改为：真实执行 os.replace，只在**从备份回填**那一步（目标是 skills_dir
        且源是 .bak-*）注入失败。
        """
        real_replace = os.replace

        def _replace(src, dst, *a, **k):
            # 只拦截「从 .bak- 备份回填到 skills_dir」这一步。
            # 判据：源路径里含 ".bak-"（_backup_path 生成的标记），
            # 且目标是 skills_dir（不含 .bak-）。
            src_s, dst_s = str(src), str(dst)
            if ".bak-" in os.path.basename(src_s) and ".bak-" not in os.path.basename(dst_s):
                raise OSError("denied")
            return real_replace(src, dst, *a, **k)

        with tempfile.TemporaryDirectory() as tmp:
            repo, client = build_env(tmp)
            with mock.patch(
                "skill_link_migrator._validate_migration", return_value=False
            ), mock.patch("os.replace", side_effect=_replace):
                result = migrate_client_links(tool(client), str(repo))
            self.assertEqual(result["status"], "error")
            self.assertIn("rollback failed", result["message"])


if __name__ == "__main__":
    unittest.main()
