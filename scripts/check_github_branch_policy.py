#!/usr/bin/env python3
"""GitHub 远端分支门禁：只允许唯一分支 ``refs/heads/master``。

用法::

    python3 scripts/check_github_branch_policy.py --remote github
    python3 scripts/check_github_branch_policy.py --remote github --push-stdin

``--push-stdin`` 读取 Git pre-push 传入的 ref 行
（``local_ref local_sha remote_ref remote_sha``），并按推送后的分支集合校验。
删除非 master 分支属于清理操作，可以执行；创建或更新任何非 master 分支、
在额外分支仍存在时推送 master/标签、删除 master 都会被拒绝。
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path
from typing import Iterable, List, Sequence

ROOT = Path(__file__).resolve().parents[1]
ALLOWED_BRANCH = "refs/heads/master"
ALLOWED_BRANCHES = frozenset({ALLOWED_BRANCH})


def _short(ref: str) -> str:
    prefix = "refs/heads/"
    return ref[len(prefix):] if ref.startswith(prefix) else ref


def _parse_push_lines(lines: Iterable[str]) -> List[tuple[str, bool]]:
    """提取 pre-push stdin 中的分支操作 ``(remote_ref, is_delete)``。"""
    ops: List[tuple[str, bool]] = []
    for line in lines:
        parts = line.split()
        if len(parts) < 4:
            continue
        local_ref, local_sha, remote_ref, _remote_sha = parts[:4]
        if not remote_ref.startswith("refs/heads/"):
            continue
        is_delete = local_ref == "(delete)" or set(local_sha) == {"0"}
        ops.append((remote_ref, is_delete))
    return ops


def branch_policy_problems(
    current_refs: Iterable[str],
    push_lines: Sequence[str] = (),
) -> List[str]:
    """返回违反 GitHub 分支策略的问题列表；空列表表示通过。"""
    current = {r for r in current_refs if r.startswith("refs/heads/")}
    ops = _parse_push_lines(push_lines)
    resulting = set(current)
    for ref, is_delete in ops:
        if is_delete:
            resulting.discard(ref)
        else:
            resulting.add(ref)

    problems: List[str] = []
    if any(ref == ALLOWED_BRANCH and is_delete for ref, is_delete in ops):
        problems.append(f"禁止删除 GitHub 的 {ALLOWED_BRANCH}")

    bad_updates = sorted({
        ref for ref, is_delete in ops
        if not is_delete and ref != ALLOWED_BRANCH
    })
    if bad_updates:
        problems.append(
            f"GitHub 只允许更新 {ALLOWED_BRANCH}，禁止推送分支: "
            + ", ".join(_short(r) for r in bad_updates)
        )

    # 巡检（无 push 行）、推送 master 或推送 tag 时，要求最终分支集合恰好只有 master。
    # 纯删除操作只用于清理违规分支，允许在外围分支尚未清完时逐步执行。
    check_inventory = not ops or any(not is_delete for _, is_delete in ops)
    if check_inventory:
        if ALLOWED_BRANCH not in resulting:
            problems.append(f"GitHub 缺少必需分支 {ALLOWED_BRANCH}")
        extras = sorted(resulting - ALLOWED_BRANCHES)
        if extras:
            problems.append(
                "GitHub 只允许 master 分支，发现额外分支: "
                + ", ".join(_short(r) for r in extras)
            )
    return problems


def remote_branch_refs(remote: str) -> List[str]:
    """读取远端全部 heads 的完整 ref 名；读取失败抛 ``RuntimeError``。"""
    proc = subprocess.run(
        ["git", "-C", str(ROOT), "ls-remote", "--heads", remote],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout or "").strip()
        raise RuntimeError(
            detail or f"git ls-remote --heads {remote} 退出码 {proc.returncode}"
        )
    return sorted(
        line.split("\t", 1)[1]
        for line in proc.stdout.splitlines()
        if "\t" in line and line.split("\t", 1)[1].startswith("refs/heads/")
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="校验 GitHub 远端只允许 master 分支")
    parser.add_argument(
        "--remote",
        default="github",
        help="要检查的 Git 远端名，默认 github",
    )
    parser.add_argument(
        "--push-stdin",
        action="store_true",
        help="读取 git pre-push 传入的 ref 行并按推送后的分支集合校验",
    )
    args = parser.parse_args(argv)

    try:
        current = remote_branch_refs(args.remote)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as exc:
        print(f"✗ 无法读取远端 {args.remote} 的分支列表: {exc}", file=sys.stderr)
        return 2

    push_lines = sys.stdin.read().splitlines() if args.push_stdin else []
    problems = branch_policy_problems(current, push_lines)
    if problems:
        for problem in problems:
            print(f"✗ {problem}", file=sys.stderr)
        shown = ", ".join(_short(r) for r in current) or "(无)"
        print(f"  {args.remote} 当前分支: {shown}", file=sys.stderr)
        return 1

    if push_lines:
        print("✓ GitHub 分支门禁通过：master 保留，未创建或更新其他分支")
    else:
        print(f"✓ GitHub 分支门禁通过：仅存在 {ALLOWED_BRANCH}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
