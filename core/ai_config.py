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
import urllib.error
import urllib.request
import os
import stat
import subprocess
from pathlib import Path
from typing import Any, Dict, List, Optional, Callable

#: 配置文件相对仓库根。与 github_token 同级，同样 gitignored。
CONFIG_RELPATH = ("data", "ai_config.json")

#: 默认值。用户不填 base_url 时用它（DeepSeek 官方）。
DEFAULT_BASE_URL = "https://api.deepseek.com/v1"
DEFAULT_MODEL = "deepseek-chat"

#: 请求超时（秒）。LLM 生成推荐要读完 160 个技能的元数据，给足时间。
REQUEST_TIMEOUT = 120


def _config_path() -> Path:
    # 打包后必须写到用户数据目录，否则写进临时解包目录、退出即丢。
    from _bundle import data_dir
    if CONFIG_RELPATH and CONFIG_RELPATH[0] == "data":
        return data_dir(*CONFIG_RELPATH[1:])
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
    # context_window / max_output_tokens：让用户能给「规格表里没有的模型」
    # 显式声明容量（2026-12-08）。规格表见 core/model_specs.py。
    allowed = {"enabled", "base_url", "api_key", "model", "max_tokens",
               "temperature", "context_window", "max_output_tokens"}
    clean = {k: v for k, v in (cfg or {}).items() if k in allowed}

    # base_url / model 空值时回落默认，避免调用时拼出非法 URL
    if not clean.get("base_url"):
        clean["base_url"] = DEFAULT_BASE_URL
    if not clean.get("model"):
        clean["model"] = DEFAULT_MODEL
    # 填了 key 就默认启用 —— 但**不得覆盖显式停用**。
    #
    # 为什么要自动启用：2026-12-06 用户实测卡在这里 —— key/model 都填了，
    # 但 `enabled` 仍是 False，界面显示「未就绪」，测试连接报「配置不完整」。
    # 用户不知道还要再点一次「启用」。
    #
    # 为什么不能无条件覆盖：用户停用后若再保存（key 还在配置里），
    # 无条件自动启用会把「停用」这个明确意图吃掉 —— 表现为「点了停用，下次保存又变启用」。
    # 判据是「调用方有没有显式给 enabled」：给了就尊重，没给才自动。
    if "enabled" not in clean:
        clean["enabled"] = bool(clean.get("api_key"))
    # 8192 而非 4096（2026-12-06 实测）：推理模型做「160 技能冗余分析」
    # 这类复杂任务时，reasoning_tokens 实测可达 4830 —— 4096 会全被思考吃光，
    # 正文一个 token 都不剩，表现为「AI 返回空文本」。
    # 输出预算按模型规格算（2026-12-08）。
    #
    # ## 上一版的问题
    # 硬编码 8192 —— 当时是为「4096 被思考链吃光」做的补丁。
    # 但当前模型最大输出 384K，8192 只是它的 2%。
    #
    # ## 现在
    # 从 model_specs 取规格，按 `pick_output_budget()` 给预算
    # （推理场景 16K，且不超过模型上限的 1/8）。
    # 用户显式配置 max_tokens 时优先用配置值。
    # 用 discover 而不是 get_spec（2026-12-08）：
    # 表里没有的新模型也能通过「缓存 → 名称推断」拿到合理预算，
    # 而不是一律回落到 8192。探测不在默认路径上（会烧 token）。
    try:
        from model_specs import discover as _discover
        _spec = _discover(
            str(clean.get("base_url") or ""),
            str(clean.get("api_key") or ""),
            str(clean.get("model") or ""),
            allow_probe=False,
        )
        clean.setdefault("max_tokens", _spec.pick_output_budget())
    except Exception:
        clean.setdefault("max_tokens", 8192)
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


def chat(messages: List[Dict[str, Any]],
         max_tokens: Optional[int] = None,
         temperature: Optional[float] = None,
         tools: Optional[List[Dict[str, Any]]] = None) -> Dict[str, Any]:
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
        "max_tokens": int(max_tokens or cfg.get("max_tokens") or 8192),
        "temperature": float(temperature if temperature is not None
                             else cfg.get("temperature", 0.3)),
    }
    # 工具调用（2026-12-10）：模型据此决定「动手」还是「只回话」。
    if tools:
        payload["tools"] = tools
        payload["tool_choice"] = "auto"
    res = _post_json(url, payload, api_key)
    if not res.get("ok"):
        return res

    data = res.get("data") or {}
    if isinstance(data, dict) and data.get("error"):
        err = data["error"]
        msg = err.get("message") if isinstance(err, dict) else str(err)
        return {"ok": False, "reason": f"上游报错：{msg}"}

    try:
        msg = data["choices"][0]["message"]
        text = msg["content"]
    except (KeyError, IndexError, TypeError):
        return {"ok": False, "reason": f"响应结构异常：{json.dumps(data)[:200]}"}

    # 推理模型的思考过程在 `reasoning_content`（2026-12-06 实测该端点有）。
    # 此前只取 `content`，思考过程被整个丢掉 —— 用户看不到 AI 在想什么。
    # 同时把 tokens 明细算好，供界面显示「用量」。
    usage = data.get("usage") or {}
    details = usage.get("completion_tokens_details") or {}
    return {
        "ok": True,
        "text": text,
        "reasoning": str(msg.get("reasoning_content") or ""),
        # 工具调用协议需要原始 message（含 tool_calls）。
        # 只回 text 的话上层拿不到「模型想调什么」，循环就断了。
        "raw_message": msg,
        "usage": usage,
        "tokens": {
            "in": int(usage.get("prompt_tokens") or 0),
            "out": int(usage.get("completion_tokens") or 0),
            "total": int(usage.get("total_tokens") or 0),
            "reasoning": int(details.get("reasoning_tokens") or 0),
        },
    }


def chat_stream(messages: List[Dict[str, str]],
                on_delta: Optional[Callable[[str, str], None]] = None,
                max_tokens: Optional[int] = None,
                temperature: Optional[float] = None) -> Dict[str, Any]:
    """流式调用 /chat/completions，把增量交给 `on_delta(kind, text)`。

    ## 为什么需要（2026-12-10 用户要求「真流式」）
    一次性等待 60-100 秒什么都不显示，用户不知道模型在思考还是卡死。
    流式后首字通常 1-3 秒就到，其余文字逐步出现。

    ## `kind` 有哪两种
    · `"reasoning"` —— 思考过程
    · `"content"` —— 正文

    ## 推理内容的位置（实测）
    该端点**不用** `delta.reasoning_content`，而是把思考过程直接包在
    `content` 里的 ` thinking...` 中。所以本函数维护一个状态机：
    · 遇到 `" start` 之后 → 后续增量归 `reasoning`
    · 遇到 `" end` 之后 → 后续增量归 `content`
    标签本身不外发（前端不需要看到标记）。

    ## 返回
    与 `chat()` 同构：`{ok, text, reasoning, usage, tokens}`。
    `text` 是去掉 think 块之后的正文。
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
        "max_tokens": int(max_tokens or cfg.get("max_tokens") or 8192),
        "temperature": float(temperature if temperature is not None
                             else cfg.get("temperature", 0.3)),
        "stream": True,
    }

    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(url, data=body, headers={
        "Content-Type": "application/json",
        "Authorization": f"Bearer {api_key}",
        "Accept": "text/event-stream",
    })

    text_parts: List[str] = []
    reason_parts: List[str] = []
    usage: Dict[str, Any] = {}
    # think 状态机：0 = 还没遇到，1 = 在 think 内，2 = think 结束
    mode = 0
    # 处理跨增量被切断的标签（例如增量边界正好落在 "<th" 与 "ink>" 之间）
    pending = ""

    # 实测标记（2026-12-10）：`<` + `think` + `>`，闭合是</`think`>
    # 第一版写成 `" think"`（空格开头），状态机从未命中 —— 整个思考过程
    # 被当成正文输出，界面看到的就是以 ` think` 开头的乱码。
    THINK_OPEN = "<think>"
    THINK_CLOSE = "</think>"

    def _emit(kind: str, chunk: str) -> None:
        if not chunk:
            return
        if kind == "reasoning":
            reason_parts.append(chunk)
        else:
            text_parts.append(chunk)
        if on_delta:
            try:
                on_delta(kind, chunk)
            except Exception:
                pass

    def _feed(raw_chunk: str) -> None:
        """把一段增量按 think 状态机切开并分发。"""
        nonlocal mode, pending
        buf = pending + raw_chunk
        pending = ""
        while buf:
            if mode == 0:
                idx = buf.find(THINK_OPEN)
                if idx >= 0:
                    _emit("content", buf[:idx])
                    buf = buf[idx + len(THINK_OPEN):]
                    mode = 1
                    continue
                # 可能是被切断的标签开头，留住尾巴等下一段
                keep = 0
                for k in range(min(len(THINK_OPEN) - 1, len(buf)), 0, -1):
                    if buf.endswith(THINK_OPEN[:k]):
                        keep = k
                        break
                if keep:
                    _emit("content", buf[:-keep])
                    pending = buf[-keep:]
                else:
                    _emit("content", buf)
                return
            if mode == 1:
                idx = buf.find(THINK_CLOSE)
                if idx >= 0:
                    _emit("reasoning", buf[:idx])
                    buf = buf[idx + len(THINK_CLOSE):]
                    mode = 2
                    continue
                keep = 0
                for k in range(min(len(THINK_CLOSE) - 1, len(buf)), 0, -1):
                    if buf.endswith(THINK_CLOSE[:k]):
                        keep = k
                        break
                if keep:
                    _emit("reasoning", buf[:-keep])
                    pending = buf[-keep:]
                else:
                    _emit("reasoning", buf)
                return
            # mode == 2：think 之后再出现的内容都算正文
            _emit("content", buf)
            return

    try:
        with urllib.request.urlopen(req, timeout=300) as resp:
            for raw in resp:
                line = raw.decode("utf-8", "replace").strip()
                if not line.startswith("data:"):
                    continue
                data = line[5:].strip()
                if data == "[DONE]":
                    break
                try:
                    j = json.loads(data)
                except Exception:
                    continue
                if j.get("usage"):
                    usage = j["usage"]
                choices = j.get("choices") or []
                if not choices:
                    continue
                delta = choices[0].get("delta") or {}
                # 少数实现会给标准的 reasoning_content，一并收
                rc = delta.get("reasoning_content")
                if rc:
                    _emit("reasoning", str(rc))
                piece = delta.get("content")
                if piece:
                    _feed(str(piece))
    except urllib.error.HTTPError as exc:
        try:
            detail = exc.read().decode("utf-8", "replace")[:300]
        except Exception:
            detail = str(exc)
        return {"ok": False, "reason": f"HTTP {exc.code}：{detail}"}
    except Exception as exc:  # noqa: BLE001
        return {"ok": False, "reason": f"请求失败：{exc}"}

    if pending:
        _emit("reasoning" if mode == 1 else "content", pending)

    text = "".join(text_parts)
    reasoning = "".join(reason_parts)
    details = usage.get("completion_tokens_details") or {}
    return {
        "ok": True,
        "text": text,
        "reasoning": reasoning,
        "usage": usage,
        "tokens": {
            "in": int(usage.get("prompt_tokens") or 0),
            "out": int(usage.get("completion_tokens") or 0),
            "total": int(usage.get("total_tokens") or 0),
            "reasoning": int(details.get("reasoning_tokens") or 0),
        },
    }


def list_models() -> Dict[str, Any]:
    """拉取端点支持的模型列表（`GET {base}/models`）。

    ## 为什么必须有
    用户不知道端点上有哪些模型名，手填 `deepseek-chat` 这类**旧名**会直接
    失败（端点实际只有 `deepseek-v4.1-flash-1017` 等新名）。让用户从真实
    列表里选，比让他猜一个名字可靠得多。

    ## 失败时返回空列表而非报错
    不是所有 OpenAI 兼容端点都实现 `/models`。拿不到就让用户手填，
    不该因此阻断配置。
    """
    cfg = load_config()
    api_key = str(cfg.get("api_key") or "").strip()
    if not api_key:
        return {"ok": False, "reason": "请先填写 API Key", "models": []}

    base = str(cfg.get("base_url") or DEFAULT_BASE_URL).rstrip("/")
    url = f"{base}/models"
    cmd = [
        "curl", "-sS", url,
        "-H", f"Authorization: Bearer {api_key}",
        "--max-time", "30",
    ]
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=40)
    except (subprocess.SubprocessError, OSError) as exc:
        return {"ok": False, "reason": f"请求失败：{exc}", "models": []}

    text = (proc.stdout or "").strip()
    if proc.returncode != 0:
        return {"ok": False,
                "reason": f"curl 退出 {proc.returncode}：{(proc.stderr or '')[:150]}",
                "models": []}
    try:
        data = json.loads(text)
    except json.JSONDecodeError:
        return {"ok": False, "reason": f"返回非 JSON：{text[:150]}", "models": []}

    if isinstance(data, dict) and data.get("error"):
        err = data["error"]
        msg = err.get("message") if isinstance(err, dict) else str(err)
        return {"ok": False, "reason": f"上游报错：{msg}", "models": []}

    items = data.get("data") if isinstance(data, dict) else None
    if not isinstance(items, list):
        return {"ok": False, "reason": "响应里没有 data 数组", "models": []}

    models = []
    for it in items:
        mid = it.get("id") if isinstance(it, dict) else None
        if mid:
            models.append(str(mid))
    models.sort()
    return {"ok": True, "models": models, "count": len(models)}


def test_connection() -> Dict[str, Any]:
    """连通性自检：发一条最小请求，验证 key / base_url / model 三者可用。

    ## 为什么不能只看「有没有拿到文本」
    推理模型（deepseek-v4.1-flash-1017 等）会先消耗 reasoning tokens。
    实测 max_tokens=16 时 16 个 token **全用在 reasoning**，`content` 是空串 ——
    但请求其实成功了（usage 正常返回）。若把空文本判成失败，用户会看到
    「测试失败」而实际上配置完全正确。

    ## 判定依据
    只要拿到 choices[0].message 就说明端点、鉴权、模型三者都对；
    `content` 为空则补一条说明，不判失败。
    """
    if not is_ready():
        return {"ok": False, "reason": "配置不完整（需要 api_key + model + 启用）"}
    # 给足 token：推理模型要先花一批 token 思考，16 太小会只剩空 content
    res = chat([{"role": "user", "content": "回复 OK 两个字"}], max_tokens=200)
    if not res.get("ok"):
        return res
    text = str(res.get("text") or "").strip()
    usage = res.get("usage") or {}
    reasoning = (usage.get("completion_tokens_details") or {}).get("reasoning_tokens") or 0
    reply = text[:100] if text else (
        f"（模型已响应，但输出为空；reasoning_tokens={reasoning}）" if reasoning
        else "（模型已响应，但输出为空）")
    return {"ok": True, "reply": reply, "usage": usage}


def describe() -> Dict[str, Any]:
    """给设置页用的现状描述（密钥脱敏）。

    含模型容量规格（2026-12-08）：上下文窗口、输出上限、输入/输出预算。
    这些值从 `model_specs` 读，不是拍脑袋的常量 ——
    设置页把它们显示出来，用户才能判断「当前配置是否用满了模型能力」。
    """
    cfg = load_config()
    out: Dict[str, Any] = {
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
    try:
        from model_specs import discover as _discover
        _sp = _discover(
            str(cfg.get("base_url") or ""),
            str(cfg.get("api_key") or ""),
            str(cfg.get("model") or ""),
            allow_probe=False,
        )
        out["spec"] = {
            "model": str(cfg.get("model") or ""),
            "context_window": _sp.context_window,
            "max_output": _sp.max_output,
            "output_budget": _sp.pick_output_budget(),
            "input_budget": _sp.pick_input_budget(),
            "source": _sp.source,
            "note": _sp.note,
        }
        out["max_tokens"] = int(cfg.get("max_tokens") or 0)
    except Exception as e:
        out["spec"] = None
        out["spec_error"] = str(e)
    return out
