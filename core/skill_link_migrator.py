"""Stage-4 follow-up: root -> per_skill link migration (design §14.1 P2).

Single-skill enable/disable needs the per-skill symlink form, but real clients
are root-form (whole-dir symlink) today. ``migrate_client_links`` converts one
client with the mcp_fixer safety shape (ADR-18):

    staging build -> backup root link -> atomic swap -> validate -> rollback

Both swap steps are ``os.replace`` on one filesystem, so the client is never
left without a skills dir except between the two renames; a failed validate
restores the original root symlink exactly.
"""

from __future__ import annotations

import os
import shutil
import uuid
import tempfile
from typing import Any, Dict, List

from mcp_fixer import _backup_path
from skill_state import read_skill_states, repo_skill_names, skill_link_form

#: staging 目录的身份标记（2026-12-14）。
#:
#: ## 为什么不再只靠 (st_dev, st_ino)
#: 原实现用 inode 比对判断「skills_dir 还是不是我刚放上去的那个目录」。
#: 但 ext4 会**复用刚释放的 inode**：外部进程删掉目录再立即重建，很可能
#: 拿到同一个 inode，于是回滚逻辑误判成「还是我的 staging」并 rmtree ——
#: 正好删掉用户真实数据（S4 要防的就是这个）。APFS 不复用，所以本机测不出来，
#: CI 的 Linux runner 上必现。
#:
#: 改为写入一个随机 token 文件：外部重建的目录里不会有这个 token，
#: 与 inode 是否复用无关。
STAGING_MARKER = ".sms-staging-token"


def _result(name: str, skills_dir: str, status: str, message: str) -> Dict[str, str]:
    return {"name": name, "path": skills_dir, "status": status, "message": message}


def _first_skills_dir(tool: Dict[str, Any]) -> str | None:
    paths = tool.get("skills_paths") or []
    if not paths:
        return None
    return os.path.expanduser(paths[0])


def _validate_migration(skills_dir: str, unified_dir: str, expected_skills: List[str]) -> bool:
    """Post-write check: per_skill form and every repo skill enabled."""
    if skill_link_form(skills_dir, unified_dir) != "per_skill":
        return False
    states = read_skill_states(skills_dir, unified_dir)
    if len(states) != len(expected_skills):
        return False
    return all(state == "enabled" for state in states.values())


def migrate_client_links(
    tool: Dict[str, Any], unified_dir: str, *, dry_run: bool = False
) -> Dict[str, str]:
    """Migrate one client from root-symlink form to per-skill symlinks."""
    name = tool.get("name", "Unknown")
    skills_dir = _first_skills_dir(tool)
    if skills_dir is None:
        return _result(name, "", "error", "tool has no skills_paths; cannot migrate")
    if not tool.get("fix_supported", True):
        return _result(
            name, skills_dir, "unsupported", "link migration is not supported for this client"
        )

    form = skill_link_form(skills_dir, unified_dir)
    if form == "per_skill":
        return _result(name, skills_dir, "unchanged", "already in per-skill symlink form")
    if form == "mixed":
        return _result(name, skills_dir, "skip", "mixed form needs manual cleanup before migration")

    skills = repo_skill_names(unified_dir)
    if not skills:
        return _result(name, skills_dir, "error", "repo has no skills; refusing to migrate")

    if dry_run:
        return _result(
            name, skills_dir, "dry-run",
            f"would migrate root symlink to {len(skills)} per-skill symlinks",
        )

    # form == "root": skills_dir itself is a symlink at the repo. Build the
    # per-skill directory in a sibling staging dir first (same filesystem), so
    # the root link only moves aside once everything is ready.
    repo = os.path.expanduser(unified_dir)
    staging = tempfile.mkdtemp(
        prefix=".skill-migrate-", dir=os.path.dirname(skills_dir) or "."
    )
    try:
        for skill in skills:
            # realpath on both sides: the OS resolves relative symlinks from
            # the link's physical dir; logical paths miss the repo whenever an
            # intermediate symlink adds depth (macOS /var -> /private/var).
            target = os.path.relpath(
                os.path.realpath(os.path.join(repo, skill)), os.path.realpath(staging)
            )
            os.symlink(target, os.path.join(staging, skill))
    except OSError as exc:
        shutil.rmtree(staging, ignore_errors=True)
        return _result(name, skills_dir, "error", f"staging build failed: {exc}")

    # 身份标记：回滚时用它确认 skills_dir 仍是**我们放上去的那个目录**。
    staging_token = uuid.uuid4().hex
    try:
        with open(os.path.join(staging, STAGING_MARKER), "w", encoding="utf-8") as fh:
            fh.write(staging_token)
    except OSError as exc:
        shutil.rmtree(staging, ignore_errors=True)
        return _result(name, skills_dir, "error", f"staging marker failed: {exc}")

    backup_name = _backup_path(skills_dir)
    # 身份改由 staging_token 记录（见 STAGING_MARKER）：inode 在 ext4 上会被
    # 复用，不再作为判据。
    try:
        os.replace(skills_dir, backup_name)  # atomic unlink of the root symlink
        os.replace(staging, skills_dir)      # atomic placement of the per-skill dir
    except OSError as exc:
        try:
            if os.path.lexists(backup_name) and not os.path.lexists(skills_dir):
                os.replace(backup_name, skills_dir)
            shutil.rmtree(staging, ignore_errors=True)
        except OSError:
            pass
        return _result(name, skills_dir, "error", f"migration swap failed: {exc}")

    if _validate_migration(skills_dir, unified_dir, skills):
        # success: drop the root-link backup (state is fully re-expressed)
        try:
            if os.path.lexists(backup_name):
                os.unlink(backup_name)
        except OSError:
            pass
        # 身份标记只在 staging 期间有意义，成功落地后必须清掉，
        # 否则会残留在用户的 skills 目录里。
        try:
            os.unlink(os.path.join(skills_dir, STAGING_MARKER))
        except OSError:
            pass
        return _result(
            name, skills_dir, "migrated",
            f"migrated root symlink to {len(skills)} per-skill symlinks",
        )

    # validate failed -> rollback: drop the per-skill dir, restore the root link
    #
    # ## 为什么必须校验 inode（2026-11-30 评审 S4）
    #
    # 原写法直接 `shutil.rmtree(skills_dir)`，依据是「它应该是上一步刚放上去的
    # staging 目录」。但这个假设从未被验证：若 validate 失败的原因是
    # `skills_dir` 被外部（另一个实例、用户的 Finder 操作）重建为**真实技能
    # 目录**，这里会递归删除真实用户数据。
    #
    # 改为先比对 (st_dev, st_ino)：一致才删；不一致说明已不是我们的目录，
    # 只做备份回填、不删除任何内容，并如实报告冲突。
    # 以 token 为准（inode 在 ext4 上会被复用，见 STAGING_MARKER 的说明）。
    try:
        with open(os.path.join(skills_dir, STAGING_MARKER), encoding="utf-8") as fh:
            same_as_staging = fh.read().strip() == staging_token
    except OSError:
        # skills_dir 已不存在（被外部删除）：直接回填备份，无需 rmtree
        same_as_staging = False

    try:
        if same_as_staging:
            shutil.rmtree(skills_dir)
        elif os.path.lexists(skills_dir):
            # 不是我们放上去的目录 —— 拒绝删除，保留现场供人工判断
            return _result(
                name, skills_dir, "error",
                "validate failed; skills_dir was replaced by another process, "
                f"refusing to delete it (backup at {backup_name})",
            )
        os.replace(backup_name, skills_dir)
    except OSError as rollback_exc:
        return _result(
            name, skills_dir, "error",
            f"validate failed; rollback failed (backup at {backup_name}): {rollback_exc}",
        )
    return _result(name, skills_dir, "error", "post-write validate failed; rolled back")
