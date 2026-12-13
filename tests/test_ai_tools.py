"""AI 工具集（2026-12-10 用户要求「AI 要有实际操作能力」）。

## 用户的原话

> 这里的 AI 助手需要有实际操作的能力，你需要自己制定一个 skill，
> 然后可以调用你目前所有的 CLI 能力

背景是它曾承诺「确认删除 4 个」然后**什么都没做**（只有 `action` 枚举，
没有真正动手的通道）。

## 本文件的重点

不是测「CLI 命令能不能跑」（那是 scan.py 的测试），
而是测**授权边界**：
· 破坏性操作在确认前必须只做 dry-run
· 路径穿越类参数必须被拒
· 工具定义必须与实现一一对应（不能有「定义了但没实现」的工具）
"""

import json
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "core"))

import ai_tools  # noqa: E402


class ToolDefinitionTest(unittest.TestCase):
    def test_每_个工具都有实现(self):
        """定义了的工具必须能被处理。

        ## 两类工具
        · CLI 类：走 `build_command` 产出子命令
        · 原生类：`fetch_url` 是纯 Python 能力，由 `execute` 直接拦截，
          不经过 `build_command`（它没有对应子命令）
        """
        NATIVE = {"fetch_url", "read_file", "skill_detail", "restore_skill"}
        for tool in ai_tools.TOOLS:
            name = tool["function"]["name"]
            if name in NATIVE:
                # 原生工具：确认 execute 里有专门分支
                src = (ROOT / "core" / "ai_tools.py").read_text(encoding="utf-8")
                self.assertIn(f'if name == "{name}":', src,
                              f"{name} 没有 execute 分支")
                continue
            plan = ai_tools.build_command(name, {}, confirm=True)
            reason = str(plan.get("reason") or "")
            self.assertNotIn("未知工具", reason, f"{name} 没有实现")

    def test_工具名唯一(self):
        names = [t["function"]["name"] for t in ai_tools.TOOLS]
        self.assertEqual(len(names), len(set(names)), "工具名不能重复")

    def test_未知工具明确报错(self):
        plan = ai_tools.build_command("rm_rf_slash", {}, confirm=True)
        self.assertFalse(plan["ok"])
        self.assertIn("未知工具", plan["reason"])


class DestructiveGateTest(unittest.TestCase):
    """破坏性操作的核心不变量：确认前只预览。"""

    def test_删_除默认走_dry_run(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": ["a", "b"]}, confirm=False)
        self.assertTrue(plan["preview"])
        for argv in plan["argv_list"]:
            self.assertIn("--dry-run", argv, "未确认时必须带 --dry-run")
            self.assertIn("--delete-skill", argv)

    def test_删除确认后才真执行(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": ["a"]}, confirm=True)
        self.assertFalse(plan["preview"])
        for argv in plan["argv_list"]:
            self.assertNotIn("--dry-run", argv,
                             "确认后不该再带 --dry-run（否则永远删不掉）")

    def test_升级与安装同样受闸门控制(self):
        for name, args in (("upgrade_skills", {"names": ["x"]}),
                           ("install_skill", {"package": "o/r@s"})):
            pre = ai_tools.build_command(name, args, confirm=False)
            done = ai_tools.build_command(name, args, confirm=True)
            self.assertTrue(pre["preview"], f"{name} 未确认应预览")
            self.assertTrue(any("--dry-run" in a for a in pre["argv_list"]))
            self.assertFalse(done["preview"], f"{name} 确认后应执行")

    def test_只读工具不需要确认(self):
        for name in ("list_skills", "check_updates"):
            plan = ai_tools.build_command(name, {}, confirm=False)
            self.assertTrue(plan["ok"])
            self.assertFalse(plan["preview"], f"{name} 是只读，不该要确认")


class ArgumentSafetyTest(unittest.TestCase):
    def test_空名单被拒(self):
        self.assertFalse(ai_tools.build_command(
            "remove_skills", {"names": []}, confirm=True)["ok"])
        self.assertFalse(ai_tools.build_command(
            "remove_skills", {}, confirm=True)["ok"])

    def test_空包名被拒(self):
        self.assertFalse(ai_tools.build_command(
            "install_skill", {"package": "   "}, confirm=True)["ok"])

    def test_名字会被去空白且过滤空项(self):
        plan = ai_tools.build_command("remove_skills",
                                      {"names": [" a ", "", "b"]}, confirm=True)
        self.assertEqual(plan["names"], ["a", "b"])


class ExecuteLoopTest(unittest.TestCase):
    """execute() 与 summarize_tool_result() 的行为。"""

    def _runner(self, payload):
        calls = []

        def run(argv):
            calls.append(argv)
            return 0, json.dumps(payload), ""
        run.calls = calls
        return run

    def test_清单被压缩成名字列表(self):
        """`--skills` 的完整返回有 200KB，不能整包回灌模型。"""
        run = self._runner({"skills": [{"name": "a"}, {"name": "b"}]})
        res = ai_tools.execute("list_skills", {}, confirm=False, runner=run)
        self.assertTrue(res["ok"])
        names = res["results"][0]["names"]
        self.assertEqual(names, ["a", "b"])

    def test_关键字过滤生效(self):
        run = self._runner({"skills": [{"name": "lark-im"}, {"name": "other"}]})
        res = ai_tools.execute("list_skills", {}, confirm=False,
                               runner=run, keyword="lark")
        self.assertEqual(res["results"][0]["names"], ["lark-im"])

    def test_预览返回_pending_供前端渲染确认卡(self):
        run = self._runner({"ok": True, "status": "dry-run"})
        res = ai_tools.execute("remove_skills", {"names": ["x"]},
                               confirm=False, runner=run)
        self.assertTrue(res["preview"])
        self.assertIsNotNone(res["pending"])
        self.assertEqual(res["pending"]["tool"], "remove_skills")
        self.assertEqual(res["pending"]["args"], {"names": ["x"]})

    def test_失败时带上原因(self):
        run = self._runner({"ok": False, "reason": "技能不存在"})
        res = ai_tools.execute("remove_skills", {"names": ["nope"]},
                               confirm=True, runner=run)
        self.assertFalse(res["ok"])
        self.assertFalse(res["preview"])
        self.assertIsNone(res["pending"])
        self.assertIn("技能不存在", json.dumps(res, ensure_ascii=False))


class PromptHintTest(unittest.TestCase):
    """系统提示必须讲清「先查再动」与「预览后等确认」。"""

    def test_提示包含三条关键约束(self):
        import ai_advisor
        hint = ai_advisor._TOOLS_HINT
        self.assertIn("先查再动", hint)
        self.assertIn("等用户确认", hint)
        self.assertIn("不要把工具调用当成回答", hint)


class DryRunPositionTest(unittest.TestCase):
    """`--dry-run` 必须 append 到末尾，不能插入参数值之间（2026-12-10 真 bug）。

    ## 事故

    ```python
    one.insert(1, "--dry-run")     # 12 处这么写
    ```

    `["--add-client", "TestClient"]` 变成
    `["--add-client", "--dry-run", "TestClient"]` —— argparse 把
    `--dry-run` 当成 NAME 的**值**，直接报
    `error: argument --add-client: expected one argument`。

    12 个工具里 3 个因此预览失败（add_client / add_endpoint / set_setting），
    而模型看到的是「工具不可用」，不是「参数顺序错了」。
    """

    def test_每个带值参数的工具预览时_dry_run在末尾(self):
        cases = [
            ("add_client", {"name": "X"}),
            ("add_endpoint", {"key": "k", "url": "https://e.x/mcp"}),
            ("set_setting", {"key": "language", "value": "en"}),
            ("remove_skills", {"names": ["a"]}),
            ("upgrade_skills", {"names": ["a"]}),
            ("install_skill", {"package": "o/r@s"}),
            ("remove_client", {"name": "X"}),
            ("remove_endpoint", {"key": "k"}),
            ("attach_endpoints", {"keys": ["k"]}),
            ("backup_skill", {"name": "a"}),
        ]
        for name, args in cases:
            plan = ai_tools.build_command(name, args, confirm=False)
            self.assertTrue(plan["ok"], f"{name} 预览构建失败")
            for argv in plan["argv_list"]:
                self.assertIn("--dry-run", argv, f"{name} 预览缺 --dry-run")
                # 关键不变量：`--dry-run` **不能紧跟在一个需要取值的
                # 参数**后面（那会被 argparse 当成那个参数的值）。
                # 它本身是 flag，出现在中间没关系 —— 只有前面那个 token
                # 是需要值的参数时才出错。
                VALUE_FLAGS = {
                    "--add-client", "--add-endpoint", "--remove-client",
                    "--remove-endpoint", "--attach-endpoints", "--set-setting",
                    "--delete-skill", "--market-upgrade", "--market-install",
                    "--backup-skill", "--endpoint-url", "--endpoint-name",
                    "--client", "--format",
                }
                for i, tok in enumerate(argv):
                    if tok != "--dry-run" or i == 0:
                        continue
                    prev = argv[i - 1]
                    self.assertNotIn(
                        prev, VALUE_FLAGS & {"--add-client", "--add-endpoint",
                                             "--remove-client", "--remove-endpoint",
                                             "--attach-endpoints", "--set-setting",
                                             "--delete-skill", "--market-upgrade",
                                             "--market-install", "--backup-skill"},
                        f"{name} 的 --dry-run 紧跟取值参数 {prev}，会被当成它的值：{argv}")


class FetchUrlToolTest(unittest.TestCase):
    """网页抓取能力（2026-12-12 用户要求「增加相关能力」）。

    ## 背景

    用户贴了飞书 CLI 安装指南链接让我对比，AI 回答：

    > 我这个环境里没有抓取网页的工具，因此那个链接打不开

    它说得对 —— 之前 26 个工具全是操作本机，没有一个能读外网。

    ## 这是唯一访问任意 URL 的工具，安全边界必须收紧

    · 只允许 http / https
    · 拒绝内网地址（SSRF 防护）：否则模型可能被网页内容诱导去读本机服务
    · 只读：不 POST、不带凭据
    · 大小与字符双上限
    """

    def test_http_only(self):
        for bad in ("file:///etc/passwd", "ftp://x/y",
                    "javascript:alert(1)", "data:text/html,x"):
            r = ai_tools.fetch_url(bad)
            self.assertFalse(r["ok"], f"{bad} 必须被拒绝")
            self.assertIn("reason", r)

    def test_private_hosts_blocked(self):
        """SSRF 防护：内网地址一律拒绝。"""
        for bad in ("http://127.0.0.1/x", "http://localhost/x",
                    "http://192.168.1.1/", "http://10.0.0.1/",
                    "http://169.254.169.254/latest/meta-data/",
                    "http://[::1]/"):
            r = ai_tools.fetch_url(bad)
            self.assertFalse(r["ok"], f"{bad} 必须被拒绝")

    def test_public_host_allowed_by_check(self):
        self.assertFalse(ai_tools._is_private_host("open.feishu.cn"))
        self.assertFalse(ai_tools._is_private_host("github.com"))

    def test_html_to_text_strips_noise(self):
        html = ("<html><head><title>T</title><style>a{}</style></head>"
                "<body><script>x()</script><p>Hello</p><p>World</p></body></html>")
        txt = ai_tools._html_to_text(html)
        self.assertIn("Hello", txt)
        self.assertIn("World", txt)
        self.assertNotIn("x()", txt, "script 内容必须去掉")
        self.assertNotIn("a{}", txt, "style 内容必须去掉")

    def test_execute_routes_without_cli(self):
        """fetch_url 不能走 build_command（它没有 CLI 子命令）。"""
        # runner 若被调用会抛错 —— 说明它被误当成 CLI 工具
        def boom(_argv):
            raise AssertionError("fetch_url 不应调用 CLI runner")
        r = ai_tools.execute("fetch_url", {"url": "http://127.0.0.1/x"},
                             confirm=False, runner=boom)
        # 内网被拒，但走的是 fetch_url 分支而非 CLI
        self.assertFalse(r["ok"])
        self.assertIn("内网", r["summary"])

    def test_list_skills_not_artificially_truncated(self):
        """名单上限要够用（原来 80 个不够对比分析）。"""
        src = (ROOT / "core" / "ai_tools.py").read_text(encoding="utf-8")
        self.assertIn("LIMIT = 500", src)


class FiveNewCapabilitiesTest(unittest.TestCase):
    """A/B/C/D/E 五项能力 + 网页增强（2026-12-12 二期）。

    用户点名要全部五项：

    | 项 | 能力 | 工具 |
    |---|---|---|
    | A | 恢复误删技能 | `restore_skill` |
    | B | 搜索技能市场 | `search_market` |
    | C | 读本地文件 | `read_file` |
    | D | 看技能详情 | `skill_detail` |
    | E | 网页访问增强 | `fetch_url` + offset 分页 |

    ## 安全边界（这三项都能读到「本不该给模型看的东西」）

    · `read_file`：只能读用户目录与项目目录；拒绝 `/etc` 等系统路径；
      拒绝 `.ssh` / `.env` / `id_rsa` 等凭据文件；二进制直接拒
    · `fetch_url`：拒绝内网（SSRF）
    · `restore_skill`：破坏性，走确认闸门
    """

    def test_all_five_exist(self):
        names = {t["function"]["name"] for t in ai_tools.TOOLS}
        for n in ("restore_skill", "search_market", "read_file",
                  "skill_detail", "fetch_url"):
            self.assertIn(n, names, f"缺少 {n}")

    def test_read_file_blocks_outside_roots(self):
        for bad in ("/etc/passwd", "/System/x", "/tmp/x"):
            r = ai_tools.read_local_file(bad, 1000)
            self.assertFalse(r["ok"], f"{bad} 必须被拒绝")

    def test_read_file_blocks_credentials(self):
        for bad in ("~/.ssh/id_rsa", "~/.env", "~/.netrc"):
            r = ai_tools.read_local_file(bad, 1000)
            self.assertFalse(r["ok"], f"{bad} 必须被拒绝")

    def test_read_file_allows_project(self):
        r = ai_tools.read_local_file("README.md", 500)
        self.assertTrue(r["ok"], r.get("reason"))
        self.assertIn("Skill MCP Studio", r["text"])

    def test_read_file_rejects_directory(self):
        r = ai_tools.read_local_file("/tmp", 100)
        self.assertFalse(r["ok"])
        self.assertIn("目录", r["reason"])

    def test_restore_skill_previews_first(self):
        """恢复是原生工具（走 _trash 文件操作），预览态要带 pending。"""
        self.assertIn("restore_skill", ai_tools.DESTRUCTIVE)
        r = ai_tools.execute("restore_skill", {"name": "lark-note"},
                             confirm=False, runner=lambda a: (0, "{}", ""))
        self.assertTrue(r["preview"], "第一次必须只预览")
        self.assertIsNotNone(r["pending"], "预览要带 pending 供前端确认")

    def test_list_restorable(self):
        """结构合法即可，不依赖本机回收站里真有技能。

        ## 为什么不能断言 count > 0
        CI 是干净环境：`~/.skills/_trash` 不存在。
        本地有 8 个可恢复项就过、CI 上就挂 —— 这类测试是假阳性来源。
        这里只验证返回值形状与归并逻辑。
        """
        idx = ai_tools.list_restorable()
        self.assertTrue(idx["ok"])
        self.assertIn("count", idx)
        self.assertIn("items", idx)
        self.assertIsInstance(idx["items"], list)
        # 每项结构一致
        for it in idx["items"][:3]:
            for k in ("name", "kind", "path"):
                self.assertIn(k, it)

    def test_restorable_index_merges_by_name(self):
        """同一技能多次删除只保留最近一次（不依赖真实数据）。"""
        import tempfile
        from pathlib import Path as _P
        with tempfile.TemporaryDirectory() as tmp:
            root = _P(tmp)
            for sub in ("_trash", "_backup"):
                (root / sub).mkdir()
            # 同一技能两个时间戳
            (root / "_trash" / "demo-20260101-120000-000001").mkdir()
            (root / "_trash" / "demo-20260102-120000-000002").mkdir()
            (root / "_backup" / "other-20260101-120000-000003").mkdir()

            orig = ai_tools._skills_root
            ai_tools._skills_root = lambda: root
            try:
                idx = ai_tools.list_restorable()
            finally:
                ai_tools._skills_root = orig

            names = {it["name"] for it in idx["items"]}
            self.assertEqual(names, {"demo", "other"})
            demo = next(it for it in idx["items"] if it["name"] == "demo")
            self.assertIn("20260102", demo["path"], "应取最近那次")

    def test_fetch_url_supports_pagination(self):
        """长文档要能翻页，不能只说「看不到」。"""
        src = (ROOT / "core" / "ai_tools.py").read_text(encoding="utf-8")
        self.assertIn("next_offset", src)
        self.assertIn("total_chars", src)

    def test_skill_detail_reads_description(self):
        src = (ROOT / "core" / "ai_tools.py").read_text(encoding="utf-8")
        self.assertIn("skill_meta", src)


if __name__ == "__main__":
    unittest.main()
