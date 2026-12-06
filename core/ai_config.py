#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""AI 接入配置与调用（2026-12-06）。

## 为什么必须有这一层

设置页要提供「接入 AI」的配置，供两个功能使用：
1. **推荐**（该装什么）
2. **整理**（现有 skill/MCP/插件该怎么剪）

## 三个硬约束

### 1. 前端不能直连 LLM

CSP 是 `connect-src 'none'`（见 `src-tauri/tauri.conf.json`），
前端**发不出任何 HTTP 请求**。所以 AI 调用必须走 Python 后端：
前端 → `runCli(["--ai-advise", ...])` → 本模块 → LLM。

这不是限制，是设计：密钥只存在本机文件，前端连它都看不到。

### 2. 密钥存储复用 `data/github_token` 的模式

文件通道而非环境变量，原因同 GitHub token：
GUI 从 Finder 启动时是 launchd 最小环境，**读不到 shell 的 ~/.zshrc**。

配置文件 `data/ai_config.json`，权限 0600。**不进备份**（同 github_token）。

### 3. 只支持 OpenAI 兼容协议

一套适配覆盖 DeepSeek / 智谱 / Kimi / Ollama / vLLM / one-api 等所有
OpenAI 兼容端点。不做多厂商原生适配 —— 维护成本不值得。
"""

from __future__ import annotations

import json
import os
import stat
import subprocess
from pathlib import Path
from typing import Any, Dict, List, Optional

#: 配置文件相对仓库根。与 github_token 同级，同样 gitignored。
CONFIG_RELPATH = ("data", "ai_config.json")

#: 默认值。用户不填 base_url 时用它（DeepSeek 官方）。
DEFAULT_BASE_URL = "https://api.deepseek.com/v1"
DEFAULT_MODEL = "deepseek-chat"

#: 请求超时（秒）。LLM 生成推荐要读完 160 个技能的元数据，给足时间。
REQUEST_TIMEOUT = 120


def _config_path() -> Path:
    return Path(__file__).resolve().parents[1].joinpath(*CONFIG_RELPATH)


def load_config() -> Dict[str, Any]:
    """读取 AI 配置。文件不存在时返回空壳（enabled=False）。"""
    try:
        raw = _config_path().read_text(encoding="utf-8")
        data = json.loads(raw)
        if not isinstance(data, dict):
            return {"enabled": False}
        return data
    except (OSError, json.JSONDecodeError):
        return {"enabled": False}


def save_config(cfg: Dict[str, Any]) -> Dict[str, Any]:
    """写入 AI 配置（0600 权限）。

    只接受白名单字段，避免前端塞任意键进配置文件。
    """
    allowed = {"enabled", "base_url", "api_key", "model", "max_tokens", "temperature"}
    clean = {k: v for k, v in (cfg or {}).items() if k in allowed}

    # base_url / model 空值时回落默认，避免调用时拼出非法 URL
    if not clean.get("base_url"):
        clean["base_url"] = DEFAULT_BASE_URL
    if not clean.get("model"):
        clean["model"] = DEFAULT_MODEL
    clean.setdefault("enabled", False)
    clean.setdefault("max_tokens", 4096)
    clean.setdefault("temperature", 0.3)

    path = _config_path()
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(clean, ensure_ascii=False, indent=2) + "\n",
                        encoding="utf-8")
        os.chmod(path, stat.S_IRUSR | stat.S_IWUSR)   # 0600
    except OSError as exc:
        return {"ok": False, "reason": str(exc)}
    return {"ok": True, "config": redact(clean)}


def redact(cfg: Dict[str, Any]) -> Dict[str, Any]:
    """返回可安全展示的配置：api_key 只留尾 4 位。

    **为什么必须有**：设置页要显示当前配置，日志/截图可能外泄。
    完整 key 永远不出本机。
    """
    out = dict(cfg or {})
    key = str(out.get("api_key") or "")
    if key:
        # 短 key（≤4 字符）不能「整段 + 0 个星号」原样返回 —— 那是明文泄漏。
        # 实测 `"ab"` 会原样显示成 `ab`，这个分支就是修它：不足 8 字符时全遮。
        if len(key) <= 8:
            out["api_key"] = "*" * 8
        else:
            out["api_key"] = ("*" * (len(key) - 4)) + key[-4:]
        out["api_key_set"] = True
    else:
        out["api_key"] = ""
        out["api_key_set"] = False
    return out


def is_ready() -> bool:
    """配置是否可用于调用。"""
    cfg = load_config()
    return bool(cfg.get("enabled") and cfg.get("api_key") and cfg.get("model"))


def _post_json(url: str, payload: Dict[str, Any], api_key: str,
               timeout: int = REQUEST_TIMEOUT) -> Dict[str, Any]:
    """POST JSON。用 curl 而非 urllib —— 同 skill_market 的原因：
    本机 Python 的 urllib 拿不到根证书（CERTIFICATE_VERIFY_FAILED）。
    """
    body = json.dumps(payload, ensure_ascii=False)
    cmd = [
        "curl", "-sS", "-X", "POST", url,
        "-H", "Content-Type: application/json",
        "-H", f"Authorization: Bearer {api_key}",
        "--max-time", str(timeout),
        "--data-binary", "@-",
    ]
    try:
        proc = subprocess.run(cmd, input=body, capture_output=True,
                              text=True, timeout=timeout + 10)
    except (subprocess.SubprocessError, OSError) as exc:
        return {"ok": False, "reason": f"请求失败：{exc}"}

    text = (proc.stdout or "").strip()
    if proc.returncode != 0:
        return {"ok": False, "reason": f"curl 退出 {proc.returncode}："
                                       f"{(proc.stderr or '')[:200]}"}
    try:
        return {"ok": True, "data": json.loads(text)}
    except json.JSONDecodeError:
        return {"ok": False, "reason": f"返回非 JSON：{text[:200]}"}


def chat(messages: List[Dict[str, str]],
         max_tokens: Optional[int] = None,
         temperature: Optional[float] = None) -> Dict[str, Any]:
    """调用 OpenAI 兼容的 /chat/completions。

    Returns:
        {"ok": True, "text": str, "usage": {...}} 或 {"ok": False, "reason": str}
    """
    cfg = load_config()
    if not cfg.get("enabled"):
        return {"ok": False, "reason": "AI 未启用，请先在设置里配置"}
    api_key = str(cfg.get("api_key") or "").strip()
    if not api_key:
        return {"ok": False, "reason": "缺少 API key"}

    base = str(cfg.get("base_url") or DEFAULT_BASE_URL).rstrip("/")
    url = f"{base}/chat/completions"
    payload = {
        "model": cfg.get("model") or DEFAULT_MODEL,
        "messages": messages,
        "max_tokens": int(max_tokens or cfg.get("max_tokens") or 4096),
        "temperature": float(temperature if temperature is not None
                             else cfg.get("temperature", 0.3)),
    }
    res = _post_json(url, payload, api_key)
    if not res.get("ok"):
        return res

    data = res.get("data") or {}
    if isinstance(data, dict) and data.get("error"):
        err = data["error"]
        msg = err.get("message") if isinstance(err, dict) else str(err)
        return {"ok": False, "reason": f"上游报错：{msg}"}

    try:
        text = data["choices"][0]["message"]["content"]
    except (KeyError, IndexError, TypeError):
        return {"ok": False, "reason": f"响应结构异常：{json.dumps(data)[:200]}"}
    return {"ok": True, "text": text, "usage": data.get("usage") or {}}


def test_connection() -> Dict[str, Any]:
    """连通性自检：发一条最小请求，验证 key 与 base_url 可用。"""
    if not is_ready():
        return {"ok": False, "reason": "配置不完整（需要 api_key + model + 启用）"}
    res = chat([{"role": "user", "content": "回复 OK 两个字"}], max_tokens=16)
    if res.get("ok"):
        return {"ok": True, "reply": str(res.get("text") or "")[:100],
                "usage": res.get("usage") or {}}
    return res


def describe() -> Dict[str, Any]:
    """给设置页用的现状描述（密钥脱敏）。"""
    cfg = load_config()
    return {
        "configured": bool(cfg.get("api_key")),
        "enabled": bool(cfg.get("enabled")),
        "base_url": cfg.get("base_url") or DEFAULT_BASE_URL,
        "model": cfg.get("model") or DEFAULT_MODEL,
        "api_key": redact(cfg).get("api_key") or "",
        "api_key_set": redact(cfg).get("api_key_set") or False,
        "ready": is_ready(),
        "default_base_url": DEFAULT_BASE_URL,
        "default_model": DEFAULT_MODEL,
    }
