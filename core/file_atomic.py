"""Leaf file-safety helpers: backup path + atomic write (A-5 cycle break).

``mcp_fixer``, ``config_store`` and ``skill_toggle`` all need the same backup →
atomic write → fsync → chmod → replace safety shape.  Historically those two
functions lived in ``mcp_fixer``, so importing them pulled ``mcp_fixer``'s
``tool_registry``/``mcp_checker``/``profile_loader`` dependency chain into
``config_store``/``skill_toggle`` and forced a web of lazy imports to hide the
resulting cycle.

This module depends only on the standard library, so any module may import it at
top level without re-introducing a cycle.
"""

import os
import tempfile
from datetime import datetime


#: 同进程内的备份序号。**不能只靠时间戳**（2026-12-01 发现 flaky）：
#:
#: 实测本机 `time_ns()` 分辨率粗糙 —— 连续 50 次调用只得到 6 个不同值。
#: 原实现用 `%f`（微秒）恰好在多数情况能凑出唯一值，但那是**侥幸**：
#: 时钟被调整（NTP 回拨）或分辨率更差的环境下会重名，进而
#: `atomic_write` **静默覆盖上一份备份** —— 用户以为有备份，实际已被覆盖。
#:
#: 修法：时间戳负责「可读排序」，进程内单调序号负责「唯一性保证」。
#: 两者都不依赖时钟精度。
_backup_seq = 0


def backup_path(path: str) -> str:
    """备份路径 ``<path>.bak-YYYYMMDD-HHMMSS-ffffff-<seq>``。

    末段 ``seq`` 是进程内单调递增序号，保证同一时刻多次调用**必然**不同名
    （见模块内 ``_backup_seq`` 的说明）。
    """
    global _backup_seq
    _backup_seq += 1
    timestamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    return f"{path}.bak-{timestamp}-{_backup_seq:04d}"


def _resolve_write_target(path: str) -> str:
    """Return the path that should actually receive the bytes.

    ## 为什么需要它（2026-11-30 评审 S2）

    `os.replace(temp, path)` **不跟随符号链接** —— 它把链接本身替换成普通
    文件。实测：

        link -> real.json；atomic_write(link)
        写后 islink(link) == False，real.json 仍是旧内容

    本项目自身就用 symlink 管理 Skills（「一键合并」把各客户端目录软链到同一
    仓库），用户也可能用 dotfiles 把 `mcp.json` 做成共享链接。此时一次
    `--fix-mcp` 会静默切断共享：链接变普通文件，其他客户端读到的是旧配置。

    规则：

    * 普通路径 → 原样返回
    * 链接且目标存在 → 解析到真实目标（写到目标，链接保留）
    * 链接但悬空 → 返回链接路径本身（无处可写，只能替换成普通文件）
    * 链接成环 → 返回链接路径本身（`realpath` 对环返回原样，不会死循环）
    """
    if not os.path.islink(path):
        return path
    resolved = os.path.realpath(path)
    # realpath 对悬空链接与环返回"看起来合法但不存在"的路径
    if os.path.exists(resolved) and not os.path.islink(resolved):
        return resolved
    return path


def atomic_write(path: str, content: str, mode: int) -> None:
    """Write ``content`` to ``path`` atomically (mkstemp + fsync + chmod + replace).

    若 ``path`` 是符号链接，写入落在**真实目标**上，链接本身保留
    （见 :func:`_resolve_write_target`）。
    """
    target = _resolve_write_target(path)
    directory = os.path.dirname(target) or "."
    descriptor, temp_path = tempfile.mkstemp(
        dir=directory, prefix=f".{os.path.basename(target)}.", suffix=".tmp"
    )
    try:
        try:
            handle_ctx = os.fdopen(descriptor, "w", encoding="utf-8")
        except OSError:
            # fdopen 失败时 descriptor 尚未交给任何人，必须显式关闭，
            # 否则 finally 只 unlink 了路径、fd 泄漏（评审「轻微」项）。
            os.close(descriptor)
            raise
        with handle_ctx as handle:
            handle.write(content)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temp_path, mode)
        os.replace(temp_path, target)
    finally:
        if os.path.exists(temp_path):
            os.unlink(temp_path)


def restore_backup(backup: str, path: str, mode: int) -> None:
    """Copy ``backup`` back over ``path`` via an atomic write."""
    with open(backup, "r", encoding="utf-8") as handle:
        original = handle.read()
    atomic_write(path, original, mode)
