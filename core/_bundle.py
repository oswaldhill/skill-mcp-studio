"""打包环境适配：区分「只读资源」与「可写数据」。

## 为什么需要这一层

项目原本假设「代码目录 === 数据目录」：

```python
Path(__file__).resolve().parents[1] / "data" / "ai_config.json"
```

源码运行时成立。但 PyInstaller 打包后 `__file__` 指向
`/tmp/_MEIxxxxx/core/...`（每次启动都换），于是：

| 类型 | 打包后位置 | 正确做法 |
|---|---|---|
| 语言包 `locale/` | 包内只读资源，随 `_MEIPASS` 解包 | 从包内读 |
| 图标、规格表 | 同上 | 从包内读 |
| `data/ai_config.json` | **写进临时目录 → 退出即丢** | 写到用户目录 |
| 备份、缓存 | 同上 | 写到用户目录 |

## 约定

- `resource_path(...)`：只读资源（`locale/`、随包数据）。打包后从 `_MEIPASS` 读。
- `data_dir()`：可写数据。打包后统一落在
  `~/Library/Application Support/SkillMCPStudio`（macOS）/
  `~/.local/share/skill-mcp-studio`（Linux）/ `%LOCALAPPDATA%`（Windows）。

## 向后兼容

源码运行时（未打包）两者都指回项目根目录，行为与改造前**完全一致** ——
现有测试、CI、开发流程都不受影响。
"""

from __future__ import annotations

import os
import sys
from pathlib import Path


def is_frozen() -> bool:
    """是否运行在 PyInstaller 打包产物里。"""
    return bool(getattr(sys, "frozen", False))


def resource_path(*parts: str) -> Path:
    """只读资源的绝对路径。

    · 打包后：`sys._MEIPASS`（PyInstaller 的解包目录）
    · 源码运行：项目根目录
    """
    if is_frozen():
        base = Path(getattr(sys, "_MEIPASS", Path(sys.executable).parent))
    else:
        base = Path(__file__).resolve().parents[1]
    return base.joinpath(*parts)


def _app_data_root() -> Path:
    """可写数据目录（仅打包后使用）。

    ## 为什么不用 `~/Library/Application Support/<AppName>`
    那个位置是「App 私有数据」的惯例，但这里的 `data/` 是**用户数据**：
    配置、备份、偏好。用户可能同时用 pipx 版 CLI 和桌面 App，
    两者必须读写同一份文件，否则「在 App 里配的端点，命令行看不到」。

    所以统一放在 pipx 的标准数据位置 `~/.local/share/skill-mcp-studio`，
    与 `pipx install` 的 CLI 完全互通，也不需要任何迁移逻辑。

    Windows 用 `%LOCALAPPDATA%`（该平台没有 `~/.local/share` 惯例）。
    """
    home = Path.home()
    if sys.platform.startswith("win"):
        local = os.environ.get("LOCALAPPDATA")
        return (Path(local) / "skill-mcp-studio") if local else (
            home / "AppData" / "Local" / "skill-mcp-studio")
    return home / ".local" / "share" / "skill-mcp-studio"


def data_dir(*parts: str) -> Path:
    """可写数据的目录（配置、备份、缓存）。

    · 打包后：用户数据目录（跨版本保留）
    · 源码运行：项目 `data/`（与改造前一致）
    """
    if is_frozen():
        base = _app_data_root()
    else:
        base = Path(__file__).resolve().parents[1] / "data"
    target = base.joinpath(*parts)
    if parts:
        # 目录形态的调用（如 data_dir("locales")）顺手建好
        target.parent.mkdir(parents=True, exist_ok=True)
    else:
        target.mkdir(parents=True, exist_ok=True)
    return target


# ── 首次运行：播种出厂配置 ────────────────────────────────────────────
#
# ## 为什么需要
# 打包后 `config.yaml` 写在用户数据目录。首次运行时那里是空的，
# CLI 会退回**代码里的硬编码默认值**（`unified_skills_dir = ~/.skills`），
# 而那些默认值未必匹配这台机器的实际情况 —— 实测：内置 CLI 报
# `clients: 0`，而带上出厂配置后能正确发现客户端。
#
# ## 策略
# · 只播种一次：目标已存在就跳过（用户改过的配置不会被覆盖）
# · 失败静默：配置缺失该降级，不该让程序起不来
# · 出厂配置不含任何个人数据（端点为空白、路径为默认）

_SEEDED = False


def ensure_default_config() -> None:
    """若用户数据目录没有 config.yaml，从包内复制出厂默认（幂等）。"""
    global _SEEDED
    if _SEEDED or not is_frozen():
        return
    _SEEDED = True

    import shutil

    try:
        target = data_dir("config.yaml")
    except OSError:
        return
    if target.exists():
        return

    src = resource_path("config.default.yaml")
    if not src.is_file():
        return
    try:
        shutil.copy2(src, target)
    except OSError:
        pass
