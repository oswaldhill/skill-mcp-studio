"""诊断：把「当前到底哪里坏了」查清楚。

## 设计目标（2026-12-08 用户要求）

> 增加一个诊断功能，这个功能需要确保在任何情况下都可以快速地诊断
> 当前存在的问题

「任何情况」是硬约束。这几轮真实踩过的故障：

| 故障 | 表现 | 当时靠什么才发现 |
|---|---|---|
| CLI 未安装 | 界面全空、无提示 | 手动移走 CLI 复现 |
| 模板字符串含反引号 | AI 配置卡不渲染 | 逐个 action 点击 + 抓栈 |
| 配置写在临时目录 | 数据退出即丢 | 打包后才发现 |
| 缺失语言包 | 界面变裸键名 | 截图肉眼看出 |
| PyInstaller 少模块 | `ModuleNotFoundError` | 打包自检 |

每一类都花了不少时间。这个模块把它们变成**一次调用就说清楚**。

## 分层原则

诊断本身必须能在「被诊断对象已坏」时工作：

```
L1 环境   解释器 / 平台 / 是否打包运行     ← 不依赖任何业务代码
L2 资源   内置 CLI / locale / version.json  ← 只读文件系统
L3 配置   config.yaml / data 目录可写性     ← 只读 + 一次写探测
L4 业务   客户端 / 技能 / MCP 探测           ← 依赖 core 模块
L5 AI     端点配置 / 规格 / 密钥存在性       ← 不实际调用（不花钱）
```

任一层抛异常都**不中断**：记为 `FAIL` 并继续跑下一层。
最后按「最严重的问题」给一句结论。

## 输出约定

每项检查是 `{id, level, ok, detail, fix}`：
· `level`：`ok` / `warn` / `fail`
· `fix`：可执行的修复建议（**必须具体到能照做**）
"""

from __future__ import annotations

import json
import os
import platform
import sys
from pathlib import Path
from typing import Any, Dict, List

OK, WARN, FAIL = "ok", "warn", "fail"


def _check(cid: str, title: str, level: str, detail: str = "",
           fix: str = "", data: Any = None) -> Dict[str, Any]:
    item: Dict[str, Any] = {
        "id": cid, "title": title, "level": level,
        "detail": str(detail)[:600] or "",
        "fix": str(fix)[:400] or "",
    }
    if data is not None:
        item["data"] = data
    return item


# ── L1 环境 ───────────────────────────────────────────────────────────

def _env_checks() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []
    out.append(_check(
        "env.python", "Python 解释器", OK,
        f"{sys.version.split()[0]}  ({platform.machine()})",
    ))
    out.append(_check(
        "env.platform", "操作系统", OK,
        f"{platform.system()} {platform.release()}",
    ))

    frozen = False
    try:
        from _bundle import is_frozen
        frozen = is_frozen()
    except Exception as e:
        out.append(_check("env.bundle", "打包适配层", FAIL,
                          f"无法导入 _bundle：{e}",
                          "重新安装 App；若从源码运行，确认 core/ 完整"))
        return out
    out.append(_check(
        "env.bundle", "运行形态", OK,
        "打包运行（内置 CLI）" if frozen else "源码运行",
    ))
    return out


# ── L2 资源 ───────────────────────────────────────────────────────────

def _resource_checks() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []

    # 语言包：缺了界面会变成裸键名（真实踩过）
    try:
        import i18n
        d = i18n.builtin_dir()
        zh = os.path.join(d, "zh.json")
        if not os.path.isdir(d):
            out.append(_check("res.locale", "内置语言包", FAIL,
                              f"目录不存在：{d}",
                              "重新安装 App（打包产物应含 locale/）"))
        elif not os.path.isfile(zh):
            out.append(_check("res.locale", "内置语言包", FAIL,
                              f"缺 zh.json：{d}",
                              "重新安装 App；源码运行请确认仓库含 locale/zh.json"))
        else:
            n = -1
            try:
                with open(zh, "r", encoding="utf-8") as f:
                    n = len(json.load(f) or {})
            except Exception:
                pass
            if n < 100:
                out.append(_check("res.locale", "内置语言包", WARN,
                                  f"zh.json 只有 {n} 个键，可能被截断",
                                  "重新安装 App"))
            else:
                out.append(_check("res.locale", "内置语言包", OK,
                                  f"{n} 个键  ({d})"))
    except Exception as e:
        out.append(_check("res.locale", "内置语言包", FAIL, str(e),
                          "重新安装 App"))

    # 版本号：缺了 --version 会显示 0.0.0
    try:
        from app_info import read_app_info
        info = read_app_info()
        ver = str(info.get("version") or "")
        if ver in ("", "0.0.0"):
            out.append(_check("res.version", "版本号", WARN,
                              "读到 0.0.0，version.json 可能缺失",
                              "重新安装 App"))
        else:
            out.append(_check("res.version", "版本号", OK,
                              str(info.get("full") or ver)))
    except Exception as e:
        out.append(_check("res.version", "版本号", WARN, str(e), "重新安装 App"))

    # 内置 CLI（打包后才有）
    try:
        from _bundle import is_frozen
        if is_frozen():
            exe = os.path.dirname(os.path.abspath(sys.executable))
            out.append(_check("res.self", "内置 CLI 自身", OK, exe))
    except Exception:
        pass
    return out


# ── L3 配置 ───────────────────────────────────────────────────────────

def _config_checks() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []

    # 数据目录可写性：不可写会导致「配置改了不生效、备份存不下」
    try:
        from _bundle import data_dir
        dd = data_dir()
        out.append(_check("cfg.datadir", "数据目录", OK, str(dd)))
        probe = dd / ".diagnose_write_probe"
        try:
            probe.write_text("ok", encoding="utf-8")
            probe.unlink()
            out.append(_check("cfg.writable", "数据目录可写", OK, ""))
        except OSError as e:
            out.append(_check("cfg.writable", "数据目录可写", FAIL,
                              f"{dd}：{e}",
                              f"检查该目录权限：ls -ld '{dd}'；"
                              "或在 App 设置里换一个位置"))
    except Exception as e:
        out.append(_check("cfg.datadir", "数据目录", FAIL, str(e),
                          "重新安装 App"))

    # config.yaml 可解析性
    try:
        import yaml  # noqa: F401  (确认依赖存在)
    except Exception:
        out.append(_check("cfg.yaml", "YAML 依赖", FAIL,
                          "缺少 PyYAML", "pip install PyYAML"))

    # 配置路径必须与 scan.py 的解析保持一致（2026-12-08）。
    # scan.py 的逻辑：显式 --config > 打包后数据目录 > 源码模式项目根。
    # 诊断若只看 data/config.yaml，源码运行时会误报「配置不存在」。
    cfg_path = None
    try:
        from _bundle import data_dir, is_frozen
        if is_frozen():
            cfg_path = str(data_dir("config.yaml"))
        else:
            cfg_path = str(Path(__file__).resolve().parents[1] / "config.yaml")
    except Exception:
        pass
    if cfg_path:
        if not os.path.isfile(cfg_path):
            out.append(_check("cfg.file", "配置文件", WARN,
                              f"不存在：{cfg_path}（首次运行会自动生成）",
                              "重启 App 会自动播种默认配置"))
        else:
            try:
                with open(cfg_path, "r", encoding="utf-8") as f:
                    txt = f.read()
                try:
                    import yaml
                    loaded = yaml.safe_load(txt) or {}
                    keys = len(loaded) if isinstance(loaded, dict) else 0
                    out.append(_check("cfg.file", "配置文件", OK,
                                      f"{cfg_path}（{keys} 个顶级键）"))
                except Exception as e:
                    out.append(_check("cfg.file", "配置文件", FAIL,
                                      f"YAML 解析失败：{e}",
                                      f"检查 {cfg_path} 的缩进；"
                                      "或删除它让 App 重新生成"))
            except OSError as e:
                out.append(_check("cfg.file", "配置文件", FAIL, str(e),
                                  "检查文件权限"))

    # AI 配置（与 L5 联动，这里只看存在性）
    try:
        from ai_config import _config_path
        p = _config_path()
        out.append(_check("cfg.ai", "AI 配置", OK if p.exists() else WARN,
                          str(p) if p.exists() else f"尚未配置（{p}）",
                          "" if p.exists() else "在设置页填写端点与密钥"))
    except Exception as e:
        out.append(_check("cfg.ai", "AI 配置", WARN, str(e), ""))
    return out


# ── L4 业务 ───────────────────────────────────────────────────────────

def _business_checks() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []
    try:
        from ai_advisor import _collect_inventory
        inv = _collect_inventory() or {}
        # `inv["clients"]` 的口径是「**有技能目录**的客户端」
        # （见 `ai_advisor._collect_inventory` 的注释），
        # 不是「受管客户端总数」。
        #
        # 新设备上用户看到「客户端 0」，而设置页明明有 19 个受管、
        # 5 个已安装 —— 措辞把人误导成「一个客户端都没识别到」。
        # 所以这里并列给出**受管数**与**已安装数**，名字也写清楚。
        n_clients_with_skills = len(inv.get("clients") or [])
        n_skills = int(inv.get("skill_count") or 0)
        n_mcp = len(inv.get("mcp_endpoints") or [])
        n_dsh = len(inv.get("dsh_plugins") or [])

        n_managed = 0
        n_installed = 0
        try:
            from management_snapshot import build_management_snapshot
            from scanner import load_config as _load_cfg
            _snap = build_management_snapshot(_load_cfg()) or {}
            _ags = _snap.get("agents") or []
            n_managed = len(_ags)
            n_installed = len([a for a in _ags if a.get("installed")])
        except Exception:  # noqa: BLE001
            pass

        # 判定用「受管客户端或已装客户端或技能」——单看「有技能目录的客户端」
        # 会把「客户端都装了但还没装任何技能」误判成异常。
        lvl = OK if (n_managed or n_installed or n_skills) else WARN
        out.append(_check(
            "biz.inventory", "本机探测", lvl,
            f"受管客户端 {n_managed}（已装 {n_installed}，其中有技能目录 "
            f"{n_clients_with_skills}）· 技能 {n_skills} · MCP {n_mcp} · DSH {n_dsh}",
            "" if lvl == OK else
            "一个都没发现：确认本机确实装了 IDE / AI Agent；"
            "或在设置里打开「自动发现」并检查扫描路径",
        ))
    except Exception as e:
        out.append(_check("biz.inventory", "本机探测", FAIL, str(e),
                          "把这份诊断报告反馈给我们"))
    return out


# ── L5 AI ─────────────────────────────────────────────────────────────

def _ai_checks() -> List[Dict[str, Any]]:
    out: List[Dict[str, Any]] = []
    try:
        from ai_config import is_ready, load_config
        cfg = load_config()
        ready = is_ready()
        model = str(cfg.get("model") or "")
        base = str(cfg.get("base_url") or "")
        if ready:
            out.append(_check("ai.ready", "AI 接入", OK,
                              f"{model} @ {base}"))
        else:
            missing = []
            if not cfg.get("api_key"):
                missing.append("API Key")
            if not model:
                missing.append("模型")
            if not base:
                missing.append("端点地址")
            out.append(_check("ai.ready", "AI 接入", WARN,
                              "缺：" + "、".join(missing) if missing else "未启用",
                              "在设置页「AI 接入」填写后保存"))
    except Exception as e:
        out.append(_check("ai.ready", "AI 接入", WARN, str(e), ""))

    # 模型容量规格（只读，不消耗 token）
    try:
        from model_specs import discover
        from ai_config import load_config
        cfg = load_config()
        spec = discover(str(cfg.get("base_url") or ""),
                        str(cfg.get("api_key") or ""),
                        str(cfg.get("model") or ""), allow_probe=False)
        lvl = OK if spec.context_window >= 32000 else WARN
        out.append(_check("ai.spec", "模型容量", lvl,
                          f"上下文 {spec.context_window:,} · "
                          f"输出 {spec.max_output:,}  ({spec.source})",
                          "" if lvl == OK else
                          "容量未识别：运行 --ai-probe-model 探测，"
                          "或在设置里手动填写"))
    except Exception as e:
        out.append(_check("ai.spec", "模型容量", WARN, str(e), ""))
    return out


# ── 汇总 ──────────────────────────────────────────────────────────────

def run() -> Dict[str, Any]:
    """跑完所有分层检查，返回结构化结果 + 一句结论。"""
    layers = [
        ("L1 环境", _env_checks),
        ("L2 资源", _resource_checks),
        ("L3 配置", _config_checks),
        ("L4 业务", _business_checks),
        ("L5 AI", _ai_checks),
    ]
    checks: List[Dict[str, Any]] = []
    for name, fn in layers:
        try:
            items = fn()
        except Exception as e:
            # 单层崩了不影响其余层 —— 这正是「任何情况下都能诊断」的关键
            items = [_check(name, name, FAIL, f"该层检查自身失败：{e}",
                            "把这份报告反馈给我们")]
        for it in items:
            it["layer"] = name
            checks.append(it)

    n_fail = sum(1 for c in checks if c["level"] == FAIL)
    n_warn = sum(1 for c in checks if c["level"] == WARN)

    if n_fail:
        summary = f"发现 {n_fail} 个严重问题，{n_warn} 个提醒"
        verdict = FAIL
    elif n_warn:
        summary = f"没有严重问题，{n_warn} 个提醒"
        verdict = WARN
    else:
        summary = "全部正常"
        verdict = OK

    # 第一优先修复项：让用户知道「先修哪个」
    first = next((c for c in checks if c["level"] == FAIL), None) or \
            next((c for c in checks if c["level"] == WARN), None)

    return {
        "ok": True,
        "verdict": verdict,
        "summary": summary,
        "first_action": (
            {"title": first["title"], "fix": first["fix"]} if first else None
        ),
        "checks": checks,
    }
