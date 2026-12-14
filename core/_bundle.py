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


# ── 首次运行：注册主流客户端 ──────────────────────────────────────────
#
# ## 为什么需要
# 打包后 `data/discovered_tools.yaml`（已发现客户端）是空的 ——
# 它是**用户数据**，不能打包进 App。
#
# 而 `config.yaml` 只有 10 个 tools、7 个 mcp_tools。于是新用户装上 App
# 看到的是：
#
# | 场景 | IDE / Agent |
# |---|---|
# | 老用户（pipx 装过，有 discovered 文件）| 23 |
# | **新用户（刚装 App）** | **4**（且是 `.agents` / `.vscode` 这类垃圾名）|
#
# 用户直接反馈「Agent 和 MCP 都应该是有的，为什么你没有检测到」。
#
# ## 做法
# 首次启动时从 `mainstream_registry.MAINSTREAM_TOOLS`（19 个主流 IDE/Agent）
# 批量注册到 discovered 持久化。用户之后可在界面里增删。
#
# ## 为什么只做一次
# 用 `discovered_tools.yaml` 是否存在作判据。用户如果刻意删掉某个客户端，
# 下次启动不会被强行加回来。

_SEEDED_CLIENTS = False


def seed_mainstream_clients() -> None:
    """首次运行注册主流客户端（幂等）。

    ## 判据改了（2026-12-14 用户反馈）

    > 当前在另外的设备上第一次打开的时候，连什么信息都没有获取到

    截图：所有计数为 0，设置页空白。

    ## 上一版为什么失效

    ```python
    target = data_dir("discovered_tools.yaml")
    if target.exists():
        return      # ← 认为「已初始化过」
    ```

    但那个文件**可能是自动发现刚创建的**。新设备上 CLI 先跑一次
    `discover`，扫到 4 个垃圾名（`.agents` / `.vscode` /
    `.antumi` / `.qoder-cn`），写出 `discovered_tools.yaml`。
    之后再调本函数，看到文件存在就直接 return ——
    **19 个主流客户端一个都没注册**。

    用户看到的就是「有个位数但全是没见过的名字」。

    ## 现在：按**内容**判，不看文件在不在

    读出现有条目，取已登记名字集合；只要主流注册表里有
    **任何一个没登记**，就补进去（`add_default_clients` 内部按
    归一化名去重，重复调用安全）。

    这样：
    · 新设备首次运行 → 补上 19 个
    · 老用户已注册过 → 全部命中，什么都不做
    · 用户手动删掉某个 → 下次启动会被加回来（这个取舍是错的，
      所以用 `_SEEDED_CLIENTS` 保证**一个进程只补一次**，
      同一台机器上反复启动不会反复加）
    """
    global _SEEDED_CLIENTS
    if _SEEDED_CLIENTS or not is_frozen():
        return
    _SEEDED_CLIENTS = True

    try:
        from mainstream_registry import MAINSTREAM_TOOLS
        from config_store import load_discovered
    except Exception:  # noqa: BLE001
        return

    try:
        existing = load_discovered() or []
    except Exception:  # noqa: BLE001
        existing = []

    have = set()
    for c in existing:
        if isinstance(c, dict):
            nm = str(c.get("name") or "").strip()
            if nm:
                have.add(nm)
        elif isinstance(c, str):
            have.add(c.strip())

    want = {str(t.get("name") or "").strip() for t in MAINSTREAM_TOOLS}
    want.discard("")
    missing = want - have
    if not missing:
        return          # 全都在，不必动

    try:
        from config_store import add_default_clients
        add_default_clients(dry_run=False)
    except Exception:
        # 播种失败不该让程序起不来；用户仍可在界面里手动「添加 IDE / API」
        pass


# ── 首次运行：迁移旧位置的用户数据 ────────────────────────────────────
#
# ## 为什么需要
# 打包后 `data_dir()` 从「仓库 data/」改成「~/.local/share/skill-mcp-studio」。
# 对**老用户**来说，他以前的配置（AI 接入、偏好、端点）都在旧位置，
# App 升级后突然「全部丢失」—— 实测用户反馈「我之前配置的接入信息丢失了」。
#
# ## 迁移哪些
# 只迁移**用户手工配置/有状态**的文件。不迁移缓存：
#
# | 迁移 | 原因 |
# |---|---|
# | `ai_config.json` | API Key / 端点 / 模型，丢了要重新填 |
# | `ai_prefs.json` | 对话历史与约束，丢了得重说 |
# | `model_specs_cache.json` | 探测结果，重探要花 token |
# | `discovered_tools.yaml` | 已发现客户端（含用户手动加的）|
#
# 不迁移：`market_check_cache.json`、`dsh_market_catalog.json`、
# `last_snapshot.yaml`、`operations.log` —— 都是可再生成的缓存/日志。
#
# ## 安全性
# · **只复制、不删除、不覆盖**：目标已存在就跳过
# · 失败静默：迁移失败不该让 App 起不来
# · 幂等：用 `_MIGRATED` 标志 + 目标存在性双重保护

_MIGRATED_LEGACY = False

#: 需要从旧位置迁到新位置的文件（用户数据，不是缓存）。
_MIGRATE_FILES = (
    "ai_config.json",
    "ai_prefs.json",
    "model_specs_cache.json",
    "discovered_tools.yaml",
)


def migrate_legacy_user_data() -> None:
    """把仓库 `data/` 里的用户配置迁到打包后的用户目录（幂等、只增不改）。"""
    global _MIGRATED_LEGACY
    if _MIGRATED_LEGACY or not is_frozen():
        return
    _MIGRATED_LEGACY = True

    import shutil

    # ## 旧位置的候选（2026-12-09 修正）
    #
    # 第一版只推导 `__file__/../data` —— 打包后那是
    # `/var/folders/.../_MEIxxx/data`（PyInstaller 解包目录），
    # **永远不含用户的旧配置**，所以迁移从未生效：
    # 实测用户的 `ai_config.json`（API Key/端点/模型）一直没迁过去，
    # AI 接入显示未就绪、对话返回空。
    #
    # 现在按**用户机器上真实可能存在的位置**依次找：
    candidates: list[Path] = []

    # ① pipx / pip --user 装过 CLI 的机器：数据在 ~/.local/share/
    candidates.append(Path.home() / ".local" / "share" / "skill-mcp-studio")

    # ② 开发机 / 从源码跑过的机器：常见放仓库的位置
    #
    # 2026-12-14 清理：这里原本还有一条 `~/oswaldhill/skill-mcp-studio/data`
    # —— 那是某台开发机的个人目录布局，换机器或换用户名必然失效，属于
    # 「写死路径导致无法通用」。下面三条是通用约定；「直接从源码目录运行」
    # 这一场景另由 ③（`__file__` 推导）兜底，所以删掉它不影响迁移能力。
    for guess in (
        Path.home() / "Projects" / "skill-mcp-studio" / "data",
        Path.home() / "code" / "skill-mcp-studio" / "data",
        Path.home() / "src" / "skill-mcp-studio" / "data",
    ):
        candidates.append(guess)

    # ③ 源码运行时的仓库 data/（打包后这个路径无效，但保留以防万一）
    candidates.append(Path(__file__).resolve().parents[1] / "data")

    for legacy in candidates:
        if not legacy.is_dir():
            continue
        # 目的目录与源相同 → 无需迁移（pipx 场景：新位置就是它自己）
        try:
            same = legacy.resolve() == data_dir().resolve()
        except OSError:
            same = False
        if same:
            continue
        for name in _MIGRATE_FILES:
            src = legacy / name
            if not src.is_file():
                continue
            try:
                dst = data_dir(name)
            except OSError:
                continue
            if dst.exists():
                continue
            try:
                shutil.copy2(src, dst)
            except OSError:
                pass
