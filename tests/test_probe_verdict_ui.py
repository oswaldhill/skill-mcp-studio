"""「MCP 探活正常」总览卡的三态判定护栏。

缺陷现场：总览卡显示 ``0/2 MCP 探活正常``（红框告警），而端点实际可用。
两个独立成因，本护栏分别锁定：

1. **未探活被算作失败**：快照里 ``probe`` 缺失或 ``error == "not probed"`` 时
   前端把它当成一次失败探活，分母又用端点总数，于是 ``0/2``。
   正确语义是「未探活」——既不是通过也不是故障。
2. **单次抖动即判故障**：后端原无重试，一次 socket 超时即写死失败
   （后端重试另见 ``tests/test_probe_retry.py``）。

口径必须与 MCP 面板一致：面板此前恒为绿色 ``tag ok``，即便探活未通过也说
「已设置」，与总览互相矛盾。
"""

import json
import re
import shutil
import subprocess
import unittest
from tests._js_fn import extract_function
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DASHBOARD = ROOT / "gui" / "dashboard.html"
NODE = shutil.which("node")


def _src() -> str:
    return DASHBOARD.read_text(encoding="utf-8")


def _script() -> str:
    m = re.search(r"<script>(.*?)</script>", _src(), re.S)
    assert m is not None, "dashboard.html 缺少 script 块"
    return m.group(1)


def _fn(name: str) -> str:
    """抽出函数体。用大括号配平（见 tests/_js_fn.py），不用易失准的正则。"""
    return extract_function(_src(), name)


@unittest.skipUnless(NODE, "需要 node 才能执行渲染护栏")
class ProbeVerdictTest(unittest.TestCase):
    """``probeVerdict`` / ``probeVerdictFromRecord`` 的三态语义。"""

    @classmethod
    def setUpClass(cls):
        cls.js = "\n".join([_fn("probeVerdict"), _fn("probeVerdictFromRecord")])

    def _eval(self, cases):
        js = self.js + "\nconst cases = " + json.dumps(cases) + ";\n" + (
            "console.log(JSON.stringify(cases.map((c) => "
            "c.rec === undefined ? probeVerdict(c.probe) : probeVerdictFromRecord(c.rec))));"
        )
        out = subprocess.run([NODE, "-e", js], capture_output=True, encoding="utf-8", timeout=60)
        self.assertEqual(out.returncode, 0, out.stderr)
        return json.loads(out.stdout)

    def test_pass_is_ok(self):
        self.assertEqual(self._eval([{"probe": {"initialize_ok": True, "tools_list_ok": True, "error": ""}}]), ["ok"])

    def test_timeout_is_fail_not_ok(self):
        self.assertEqual(
            self._eval([{"probe": {"initialize_ok": False, "tools_list_ok": False, "error": "<urlopen error timed out>"}}]),
            ["fail"],
        )

    def test_partial_success_is_fail(self):
        self.assertEqual(self._eval([{"probe": {"initialize_ok": True, "tools_list_ok": False, "error": ""}}]), ["fail"])

    def test_error_on_success_is_fail(self):
        self.assertEqual(
            self._eval([{"probe": {"initialize_ok": True, "tools_list_ok": True, "error": "boom"}}]),
            ["fail"],
        )

    def test_not_probed_is_unknown_not_fail(self):
        """核心回归：未探活不等于故障，否则总览会误报 0/N。"""
        self.assertEqual(
            self._eval([{"probe": {"initialize_ok": False, "tools_list_ok": False, "tool_names": [], "error": "not probed"}}]),
            ["unknown"],
        )

    def test_missing_probe_is_unknown(self):
        self.assertEqual(
            self._eval([{"probe": None}, {"probe": {}}]),
            ["unknown", "unknown"],
        )

    def test_record_verdict_mirrors_probe_verdict(self):
        self.assertEqual(
            self._eval([
                {"rec": {"mcp_initialize_ok": True, "mcp_tools_list_ok": True}},
                {"rec": {"mcp_initialize_ok": True, "mcp_tools_list_ok": False}},
                {"rec": None},
            ]),
            ["ok", "fail", "unknown"],
        )


class EndpointStatusWiringTest(unittest.TestCase):
    """「端点状态」独立区的三态呈现与手动触发入口。

    v0.24.0 复审后的迁移说明
    ------------------------
    原先这一组护栏锁的是**总览区那张「MCP 探活正常 x/y」卡片**（分母、
    未探活文案、失败提示）。用户明确要求「审计只判配置、端口通断单独看」后，
    那张卡片已从总览区**整体移除**，探活结果改由独立的「端点状态」区呈现。

    因此这里**不是删除护栏，而是把它们搬到新落点**：三条断言的核心意图
    逐条保留 ——

    1. 未探活不得被当成故障（原：分母不得用端点总数），
    2. 未探活必须是中性色、不能用警告色（原：``probeCls = ""``），
    3. 失败必须指名端点与原因（原：``探活失败：`` + ``${v.key || v.url}``）。
    """

    def setUp(self):
        self.src = _src()

    def test_overview_no_longer_shows_probe_stats(self):
        """审计总览区不得再出现探活统计卡片 —— 这是本次改造的核心产物。"""
        self.assertNotIn(
            "card(probeNum, probeLbl, probeCls, false, probeTip)",
            self.src,
            "总览区不得再渲染探活卡片：审计只判配置",
        )

    def test_not_run_is_neutral_not_warning(self):
        """迁移自 ``test_unprobed_endpoints_render_neutral_not_warn``。

        未检查既不是通过也不是故障；用警告色会让人以为端点有问题。
        新落点：``renderEndpointStatus`` 的三态 class 组装。
        """
        # 2026-10-23 评审修复：空态文案改为覆盖「全量检查」范围（4 维度 +
        # 端点），不再只提端点；但中性 .empty 容器这一约束不变。
        self.assertIn("ov.notChecked", self.src,
                      "未检查必须落到中性 .empty（不是 warn/err 色的行）")
        # 2026-12-03 i18n：文案进 locale/zh.json 的 ov.notChecked。
        import json as _json
        _zh = _json.loads((Path(__file__).resolve().parents[1]
                           / "locale" / "zh.json").read_text(encoding="utf-8"))
        self.assertIn("3 维度配置审计与端点连通性结果", _zh.get("ov.notChecked", ""),
                      "空态应说明全量检查覆盖范围（不只端点）")

    def test_failure_shows_endpoint_and_reason(self):
        """迁移自 ``test_failure_tip_names_endpoint_and_reason``。

        失败时必须能看到是哪个端点、为什么不通 —— 只报「失败」用户无从下手。
        """
        # v0.30.2 重设计后的锚点：端点名渲染 + 错误行内 note
        self.assertIn('ep.endpoint?.name || "?"', self.src)
        self.assertIn('ep.error ? `<div class="note">', self.src)
        self.assertIn('st.error))}</span></div>', self.src)

    def test_endpoint_status_section_exists(self):
        """独立区域与容器必须真的存在，否则渲染函数会静默 return。"""
        self.assertIn('id="endpoint-status"', self.src)
        self.assertIn("function renderEndpointStatus()", self.src)
        self.assertIn("renderEndpointStatus();", self.src)

    def test_check_button_uses_independent_cli_exit(self):
        """按钮必须走独立出口 ``--endpoint-status``，不得再借道 --management。

        否则（--management 已关掉 live_probe）点了按钮只是刷新配置，
        用户却以为端点被检查过。
        """
        self.assertIn('data-action="endpoint-check"', self.src)
        self.assertIn('runCli(["--endpoint-status", "--format", "json"])', self.src)
        self.assertIn('else if (a === "endpoint-check") reprobeEndpoints(act);', self.src)

    def test_independent_exit_contract_is_documented(self):
        """源代码里必须写清「退出码 1 = 探活了但不通 → 是有效结论」。"""
        self.assertIn("ENDPOINT_STATUS = JSON.parse(res.stdout);", self.src)
        self.assertIn("退出码 1 = 探活了但端点不通", self.src)


class RenderEndpointStatusExecTest(unittest.TestCase):
    """node 真实执行 renderEndpointStatus（防 TDZ 回归，2026-10-22 实测教训）。

    v0.30.2 重设计时 dimsVerdict/dimsRows 的 let 声明被放在 ``if (!st)``
    分支**之后**，而该分支引用了它们——页面加载（ENDPOINT_STATUS=null）
    即抛 ``ReferenceError: Cannot access 'dimsVerdict' before initialization``。
    渲染护栏此前只做静态断言没执行该函数，TDZ 漏网。本用例在 node 里
    真实执行三条路径（未检查 / 多端点 / 执行失败），任何路径抛错即失败。
    """

    def _exec(self, endpoint_status, snapshot_diff):
        import tempfile
        src = _src()
        esc = re.search(r'const escapeHtml = \(v\) =>.*?&#39;"\);', src, re.S).group(0)
        # i18n 桩（2026-12-03）：renderEndpointStatus 的空态文案改为 t()。
        # 返回中文原文，保留断言的语义。
        import json as _json
        _zh = _json.loads((Path(__file__).resolve().parents[1]
                           / "locale" / "zh.json").read_text(encoding="utf-8"))
        t_stub = ("const __ZH = " + _json.dumps(_zh, ensure_ascii=False) + ";\n"
                  "        const t = (k, p) => { let s = (__ZH[k] !== undefined ? __ZH[k] : k);"
                  " if (p) for (const kk of Object.keys(p))"
                  " s = s.split('{'+kk+'}').join(String(p[kk])); return s; };\n")
        # 提取函数体（到函数自己的收尾 } 为止）。
        # G1 后该函数缩进 4 格收在 SMS.render 域内，收尾是 "\n    }\n"；
        # 原来只找顶格的 "\n}\n" 会一直找到域的 })(); 为止，把域闭合符也带进去
        # → SyntaxError。改为按缩进自适应。
        # 用**括号配对**求函数收尾，不要用「第一个换行+}」——
        # 那会匹配到内层 if/promise 的收尾（缩进 6 格），把函数截断。
        i = src.index("function renderEndpointStatus(")
        brace = src.index("{", i)
        depth, k = 0, brace
        while k < len(src):
            if src[k] == "{":
                depth += 1
            elif src[k] == "}":
                depth -= 1
                if depth == 0:
                    k += 1
                    break
            k += 1
        fn = src[i:k]
        js = "\n".join([
            "let ENDPOINT_STATUS = " + json.dumps(endpoint_status) + ";",
            "let SNAPSHOT_DIFF_CACHE = " + json.dumps(snapshot_diff) + ";",
            esc,
            t_stub,
            'const holder = { _v: "", set innerHTML(v) { this._v = v; }, get innerHTML() { return this._v; } };',
            'const $ = (id) => (id === "endpoint-status" ? holder : null);',
            fn,
            "renderEndpointStatus();",
            "process.stdout.write(holder._v);",
        ])
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "render.js"
            path.write_text(js, encoding="utf-8")
            proc = subprocess.run([NODE, str(path)], capture_output=True, text=True, timeout=30)
        self.assertEqual(proc.returncode, 0, "renderEndpointStatus 抛错（TDZ/引用错误）: " + proc.stderr[:300])
        return proc.stdout

    def test_unchecked_path_no_tdz(self):
        """st=null（页面加载即渲染）不得抛 TDZ——v0.30.2 实测缺陷的回归锚。"""
        if not NODE:
            self.skipTest("node 不可用")
        html = self._exec(None, None)
        # 2026-12-03 i18n：空态文案进 locale/zh.json 的 ov.notChecked。
        _zh = json.loads((Path(__file__).resolve().parents[1]
                          / "locale" / "zh.json").read_text(encoding="utf-8"))
        self.assertIn("尚未检查", _zh["ov.notChecked"])

    def test_all_endpoints_path_renders_grid(self):
        """多端点路径：渲染两列网格 + 分组小标题 + 状态点行。"""
        if not NODE:
            self.skipTest("node 不可用")
        st = {
            "kind": "endpoint-status-all",
            "summary": {"total": 2, "ok": 2, "failed": 0},
            "endpoints": [
                {"state": "ok", "endpoint": {"name": "a", "url": "u", "transport": "t"},
                 "elapsed_ms": 12, "initialize_ok": True, "tools_list_ok": True},
                {"state": "failed", "endpoint": {"name": "b", "url": "u2", "transport": "t"},
                 "elapsed_ms": 0, "error": "boom"},
            ],
        }
        diff = {"has_changes": False, "is_first": False,
                "summary": {"agents": 0, "mcp": 0, "skills": 0},
                "dimensions": {}}
        html = self._exec(st, diff)
        self.assertIn("fc-grid", html)
        self.assertIn("变更对比 · 3 维度", html)
        self.assertIn("端点连通性", html)
        self.assertIn("dot ok", html)
        self.assertIn("dot err", html)
        self.assertIn("boom", html)

    def test_exec_failure_path_renders_error(self):
        """执行失败路径（error 无 state）：红色错误行，不落「尚未检查」。"""
        if not NODE:
            self.skipTest("node 不可用")
        html = self._exec({"error": "profile not found"}, None)
        self.assertIn("检查执行失败", html)
        self.assertIn("profile not found", html)
        self.assertNotIn("尚未检查", html)


class McpPanelVerdictSourceTest(unittest.TestCase):
    """MCP 面板继续复用同一套三态判据（不受本次搬迁影响）。"""

    def setUp(self):
        self.src = _src()

    def test_mcp_panel_uses_same_verdict_source(self):
        self.assertIn("const probeStates = (SNAP && SNAP.mcp && SNAP.mcp.endpoint_status) || {};", self.src)
        self.assertIn("const verdict = probe ? probeVerdict(probe) : probeVerdictFromRecord(rec);", self.src)

    def test_mcp_panel_no_longer_hardcodes_green_ok_tag(self):
        self.assertNotIn(
            'const probeOk = rec.mcp_initialize_ok && rec.mcp_tools_list_ok;',
            self.src,
            "面板不得再自行判定探活",
        )


if __name__ == "__main__":
    unittest.main()
