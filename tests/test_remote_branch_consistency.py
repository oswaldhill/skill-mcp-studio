"""远端分支一致性约束（2026-11-15）。

**为什么需要这条约束**：本仓库同时推两个远端 —— codeup（origin）与 GitHub
（github）。实测出现过 GitHub `master` 停在 `50282e5`、落后 codeup `master`
**14 个提交**（含代码，不只是文档）的不一致，而没有任何检查会报出来。

分支拓扑的既定契约（写死在这里，改动需同步本文件与 docs）：
- **codeup（origin）**：`master` + `develop` 两条主干。
  `develop` 是日常开发线，`master` 是发布线；两者不一致是**正常**的。
- **GitHub（github）**：**只有 `master`**。
  历史清理时明确只保留 master；`develop`、`dependabot/*`、`feature/*`
  等任何额外分支都不允许。

因此本测试守这些**远端形状**约束：
1. GitHub 远端分支集合必须**恰好只有 `master`**，出现 `develop`、
   `dependabot/*`、`feature/*` 等任何额外分支都会失败。
2. GitHub `master` 必须是本地 `master` 的祖先（不许分叉）。

**刻意不守**「GitHub master 必须等值于 codeup master」：GitHub 是发布镜像，
允许阶段性落后；把「落后」判成失败会逼人频繁推无意义的同步。落后量交由
`check_remote_drift.py` 报告（可运行、可纳入巡检），而不是当门禁硬拦。
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts"
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import check_github_branch_policy as branch_policy  # noqa: E402


def _git(*args) -> str:
    out = subprocess.run(["git", "-C", str(ROOT), *args],
                         capture_output=True, text=True, timeout=30)
    return out.stdout.strip()


def _has_remote(name: str) -> bool:
    return name in _git("remote").split()


def _remote_url(name: str) -> str:
    """远端的 URL（不存在时返回空串）。"""
    return _git("remote", "get-url", name) if _has_remote(name) else ""


def _is_codeup(name: str) -> bool:
    """该远端是否指向 codeup。

    为什么必须看 URL 而不是只看名字：CI（GitHub Actions）里 `origin` 指向
    **GitHub 仓库**，而本机 `origin` 指向 codeup。两处都叫 origin，拓扑却相反。
    2026-11-16 实测：v0.48.0 的 Test workflow 因此挂掉 ——
    `CodeupRemoteShapeTest` 只看 `_has_remote("origin")` 就执行，随后断言
    「origin 上有 develop」，而 GitHub 按约定只有 master，必然失败。
    """
    url = _remote_url(name).lower()
    return "codeup" in url


def _remote_branch_exists(remote: str, branch: str) -> bool:
    """直接问服务器，不看本地 tracking ref（tracking 可能过期）。"""
    out = subprocess.run(
        ["git", "-C", str(ROOT), "ls-remote", "--heads", remote, branch],
        capture_output=True, text=True, timeout=30)
    return bool(out.stdout.strip())


def _remote_branch_names(remote: str) -> list:
    """返回远端全部分支名（不含 refs/heads/ 前缀，已排序）。"""
    return [
        ref.removeprefix("refs/heads/")
        for ref in branch_policy.remote_branch_refs(remote)
    ]


@unittest.skipUnless(_has_remote("github"), "本机未配置 github 远端")
class GithubRemoteShapeTest(unittest.TestCase):
    """GitHub 远端的分支形状。"""

    def test_github_has_only_master_branch(self):
        """GitHub 只允许唯一分支 master，任何额外分支都违规。"""
        names = _remote_branch_names("github")
        self.assertEqual(
            ["master"],
            names,
            "GitHub 只允许 master 分支，当前分支: "
            + (", ".join(names) or "(无)"),
        )

    def test_github_master_not_diverged(self):
        """GitHub master 必须是本地 master 的祖先（只许落后，不许分叉）。"""
        rc = subprocess.run(
            ["git", "-C", str(ROOT), "merge-base", "--is-ancestor",
             "github/master", "master"],
            capture_output=True, timeout=30).returncode
        self.assertEqual(0, rc,
                         "GitHub master 与本地 master 已分叉 —— 需要人工处理"
                         "（merge 或 reset），不能只推快进")


@unittest.skipUnless(_is_codeup("origin"),
                     "origin 不是 codeup 远端（CI 的 origin 指向 GitHub，单远端拓扑下无 develop 可断言）")
class CodeupRemoteShapeTest(unittest.TestCase):
    """codeup 远端的分支形状。

    仅当 `origin` 确实指向 codeup 时才验证 —— 见 `_is_codeup` 的说明：
    CI 的 `origin` 是 GitHub，套用这套断言会必然失败。
    """

    def test_codeup_has_both_trunks(self):
        self.assertTrue(_remote_branch_exists("origin", "master"))
        self.assertTrue(_remote_branch_exists("origin", "develop"))

    def test_develop_never_ahead_in_unknown_way(self):
        """develop 与 origin/develop 不应有分叉（本地可快进即可）。"""
        rc = subprocess.run(
            ["git", "-C", str(ROOT), "merge-base", "--is-ancestor",
             "origin/develop", "develop"],
            capture_output=True, timeout=30).returncode
        self.assertEqual(0, rc, "本地 develop 与 origin/develop 已分叉")


if __name__ == "__main__":
    unittest.main()


class DriftScriptTest(unittest.TestCase):
    """scripts/check_remote_drift.py 的行为契约。"""

    def _run(self, *args):
        return subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "check_remote_drift.py"), *args],
            capture_output=True, text=True, timeout=120, cwd=str(ROOT))

    def test_script_exists_and_is_readonly(self):
        p = ROOT / "scripts" / "check_remote_drift.py"
        self.assertTrue(p.is_file())
        src = p.read_text(encoding="utf-8")
        # 硬约束：只读 —— 不得 fetch / push / pull / 修改引用
        for forbidden in ("\"push\"", "\"fetch\"", "\"pull\"", "\"reset\""):
            self.assertNotIn(f"git\", \"-C\", str(ROOT), {forbidden}", src,
                             f"漂移检查必须只读，出现了 {forbidden}")

    def test_json_output_shape(self):
        r = self._run("--json")
        self.assertIn(r.returncode, (0, 1), r.stderr[:300])
        payload = json.loads(r.stdout)
        for key in ("remotes", "problems", "notes", "pairs"):
            self.assertIn(key, payload)

    def test_divergence_fails_but_behind_does_not(self):
        """无 --strict 时落后不判失败；有 --strict 时落后判失败。"""
        plain = self._run()
        strict = self._run("--strict")
        # 若当前存在落后：plain 应为 0、strict 应为 1
        rep = json.loads(self._run("--json").stdout)
        has_behind = any(p.get("behind") for p in rep["pairs"])
        has_problem = bool(rep["problems"])
        if has_problem:
            self.assertEqual(1, plain.returncode, "有问题时普通模式也必须失败")
        elif has_behind:
            self.assertEqual(0, plain.returncode, "仅落后时普通模式不应失败")
            self.assertEqual(1, strict.returncode, "仅落后时 --strict 应失败")
        else:
            self.assertEqual(0, plain.returncode)
            self.assertEqual(0, strict.returncode)

    def test_documents_github_only_master_contract(self):
        """契约与实现要统一为“GitHub 只允许 master”。"""
        src = (ROOT / "scripts" / "check_remote_drift.py").read_text(encoding="utf-8")
        self.assertIn('"github": ["master"]', src)
        self.assertIn("branch_policy_problems", src)
        self.assertIn("remote_branch_refs", src)


class GithubBranchPolicyTest(unittest.TestCase):
    """分支策略纯逻辑（不依赖真实远端）。"""

    MASTER = "refs/heads/master"
    ZERO = "0" * 40
    SHA = "1" * 40

    def test_only_master_passes(self):
        self.assertEqual(
            [],
            branch_policy.branch_policy_problems([self.MASTER]),
        )

    def test_any_extra_branch_fails(self):
        names = [
            self.MASTER,
            "refs/heads/develop",
            "refs/heads/dependabot/cargo/src-tauri/serde_json-1.0.157",
            "refs/heads/feature/test",
        ]
        problems = branch_policy.branch_policy_problems(names)
        joined = "\n".join(problems)
        self.assertIn("GitHub 只允许 master 分支", joined)
        self.assertIn("develop", joined)
        self.assertIn("dependabot/cargo/src-tauri/serde_json-1.0.157", joined)
        self.assertIn("feature/test", joined)

    def test_missing_master_fails(self):
        problems = branch_policy.branch_policy_problems(
            ["refs/heads/dependabot/cargo/src-tauri/serde_json-1.0.157"]
        )
        self.assertTrue(any("缺少必需分支" in p for p in problems))

    def test_pushing_non_master_branch_fails(self):
        push = [
            f"refs/heads/feature/new {self.SHA} "
            f"refs/heads/feature/new {self.ZERO}"
        ]
        problems = branch_policy.branch_policy_problems([self.MASTER], push)
        self.assertTrue(any("禁止推送分支" in p for p in problems))
        self.assertTrue(any("feature/new" in p for p in problems))

    def test_deleting_extra_branch_is_allowed(self):
        current = [
            self.MASTER,
            "refs/heads/dependabot/a",
            "refs/heads/dependabot/b",
        ]
        push = [
            f"(delete) {self.ZERO} refs/heads/dependabot/a {self.SHA}"
        ]
        self.assertEqual([], branch_policy.branch_policy_problems(current, push))

    def test_master_push_blocked_while_extra_branch_exists(self):
        current = [self.MASTER, "refs/heads/dependabot/a"]
        push = [f"{self.MASTER} {self.SHA} {self.MASTER} {self.ZERO}"]
        problems = branch_policy.branch_policy_problems(current, push)
        self.assertTrue(any("dependabot/a" in p for p in problems))

    def test_deleting_master_is_blocked(self):
        push = [f"(delete) {self.ZERO} {self.MASTER} {self.SHA}"]
        problems = branch_policy.branch_policy_problems([self.MASTER], push)
        self.assertTrue(any("禁止删除" in p for p in problems))

    def test_tag_push_allowed_when_only_master_exists(self):
        push = [f"refs/tags/v1.0.0 {self.SHA} refs/tags/v1.0.0 {self.ZERO}"]
        self.assertEqual(
            [],
            branch_policy.branch_policy_problems([self.MASTER], push),
        )


class PrePushGithubBranchGateTest(unittest.TestCase):
    """真实运行 pre-push 钩子，验证 GitHub 分支约束的放行/拦截行为。"""

    HOOK = ROOT / "scripts" / "git-hooks" / "pre-push"
    POLICY_SCRIPT = ROOT / "scripts" / "check_github_branch_policy.py"
    ZERO = "0" * 40

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        base = Path(self._tmp.name)
        self.bare = base / "github.git"
        self.work = base / "work"
        self.bare.mkdir()
        self.work.mkdir()
        self.env = {
            k: v for k, v in os.environ.items()
            if k not in {
                "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR",
                "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GIT_PREFIX",
            }
        }
        self._git(self.bare, "init", "--bare", "-q", "-b", "master")
        self._git(self.work, "init", "-q", "-b", "master")
        self._git(self.work, "config", "user.email", "t@example.com")
        self._git(self.work, "config", "user.name", "t")
        (self.work / "README.md").write_text("base\n", encoding="utf-8")
        self._git(self.work, "add", "README.md")
        self._git(self.work, "commit", "-q", "-m", "init")
        self._git(self.work, "remote", "add", "github", str(self.bare))
        self._git(self.work, "push", "-q", "github", "master")
        self.master_sha = self._git(self.work, "rev-parse", "HEAD")

        self._git(self.work, "checkout", "-q", "-b", "dependabot/test")
        (self.work / "extra.txt").write_text("extra\n", encoding="utf-8")
        self._git(self.work, "add", "extra.txt")
        self._git(self.work, "commit", "-q", "-m", "extra")
        self.extra_sha = self._git(self.work, "rev-parse", "HEAD")
        self._git(self.work, "push", "-q", "github", "dependabot/test")
        self._git(self.work, "checkout", "-q", "master")

        scripts = self.work / "scripts"
        scripts.mkdir()
        shutil.copy2(self.POLICY_SCRIPT, scripts / self.POLICY_SCRIPT.name)

    def tearDown(self):
        self._tmp.cleanup()

    def _git(self, cwd, *args):
        proc = subprocess.run(
            ["git", *args],
            cwd=cwd,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(0, proc.returncode, proc.stderr)
        return proc.stdout.strip()

    def _run_hook(self, push_input):
        env = dict(self.env)
        env.update({
            "GITHUB_PUSH_ALLOW": "1",
            "TEXT_HYGIENE_SKIP": "1",
            "CI_PARITY_SKIP": "1",
        })
        return subprocess.run(
            ["sh", str(self.HOOK), "github", str(self.bare)],
            cwd=self.work,
            env=env,
            input=push_input,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def test_master_push_blocked_while_extra_branch_exists(self):
        res = self._run_hook(
            f"refs/heads/master {self.master_sha} "
            f"refs/heads/master {self.ZERO}\n"
        )
        self.assertNotEqual(0, res.returncode)
        self.assertIn("dependabot/test", res.stderr)

    def test_deleting_extra_branch_is_allowed(self):
        res = self._run_hook(
            f"(delete) {self.ZERO} refs/heads/dependabot/test {self.extra_sha}\n"
        )
        self.assertEqual(0, res.returncode, res.stderr)
        self.assertIn("分支门禁通过", res.stdout + res.stderr)


class GithubGateWiringTest(unittest.TestCase):
    """把“GitHub 只允许 master”同时写入 CI、工作流与本地 hook。"""

    def test_workflow_branch_filters_only_master(self):
        for path in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
            for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                m = re.match(r"\s*branches:\s*\[([^\]]*)\]", line)
                if not m:
                    continue
                names = [
                    name.strip().strip("'\"")
                    for name in m.group(1).split(",")
                    if name.strip()
                ]
                self.assertEqual(
                    ["master"],
                    names,
                    f"{path.name}:{lineno} 的 GitHub 分支过滤只允许 master",
                )

    def test_ci_workflow_runs_actual_github_branch_gate(self):
        workflow = (ROOT / ".github" / "workflows" / "test.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn(
            "python3 scripts/check_github_branch_policy.py --remote origin",
            workflow,
        )

    def test_pre_push_runs_actual_github_branch_gate(self):
        hook = (ROOT / "scripts" / "git-hooks" / "pre-push").read_text(
            encoding="utf-8"
        )
        self.assertIn("scripts/check_github_branch_policy.py", hook)
        self.assertIn('--remote "$remote_name" --push-stdin', hook)

    def test_dependabot_version_updates_disabled(self):
        """Dependabot 版本更新关闭，不自动创建 dependabot/* 分支。"""
        self.assertFalse(
            (ROOT / ".github" / "dependabot.yml").exists(),
            "已关闭 Dependabot 自动建分支，不应重新添加 .github/dependabot.yml",
        )
        for path in sorted((ROOT / ".github" / "workflows").glob("build-*.yml")):
            self.assertNotIn(
                ".github/dependabot.yml",
                path.read_text(encoding="utf-8"),
                f"{path.name} 不应继续引用已删除的 dependabot 配置",
            )
