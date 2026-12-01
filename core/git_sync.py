"""
Git 同步模块
功能：
1. 验证主 skills 目录路径是否为允许的路径（~/.skills 或 ~/.skills-manager/skills）
2. 检查主 skills 目录是否为 git 仓库，若是则在扫描前执行 git pull 保持同步
"""

import os
import subprocess
from typing import Dict, Any, Optional


# 允许的主 skills 目录路径列表
ALLOWED_UNIFIED_DIRS = [
    "~/.skills",
    "~/.skills-manager/skills",
]


def validate_unified_dir(config: Dict[str, Any]) -> Dict[str, Any]:
    """
    验证 unified_skills_dir 是否为允许的路径。

    Args:
        config: 配置字典

    Returns:
        dict: {
            "valid": bool,          # 是否允许
            "current": str,         # 当前配置值
            "recommended": str,     # 推荐值
            "needs_fix": bool,      # 是否需要修复
            "message": str,         # 状态描述
        }
    """
    unified_dir = config.get("unified_skills_dir", "")
    expanded = os.path.expanduser(unified_dir)
    normalized = os.path.normpath(expanded)

    # 检查是否在允许列表中
    allowed_expanded = [
        os.path.normpath(os.path.expanduser(p))
        for p in ALLOWED_UNIFIED_DIRS
    ]

    recommended = os.path.normpath(os.path.expanduser("~/.skills-manager/skills"))

    result = {
        "current": unified_dir,
        "expanded": normalized,
        "recommended": "~/.skills-manager/skills",
        "recommended_expanded": recommended,
        "valid": False,
        "needs_fix": False,
        "message": "",
    }

    if normalized in allowed_expanded:
        result["valid"] = True
        result["message"] = f"✅ 主 skills 目录路径正确: {unified_dir}"
        return result

    # 不是允许的路径
    if os.path.exists(normalized):
        result["needs_fix"] = True
        result["message"] = (
            f"⚠️ 主 skills 目录路径不在允许列表中: {unified_dir}\n"
            f"   允许的路径: {', '.join(ALLOWED_UNIFIED_DIRS)}\n"
            f"   推荐修复到: ~/.skills-manager/skills"
        )
    else:
        result["needs_fix"] = True
        result["message"] = (
            f"❌ 主 skills 目录路径不存在或不允许: {unified_dir}\n"
            f"   推荐修复到: ~/.skills-manager/skills"
        )

    return result


def fix_unified_dir(config_path: Optional[str] = None) -> Dict[str, Any]:
    """
    修复 unified_skills_dir 配置，指向 ~/.skills-manager/skills。

    Args:
        config_path: 配置文件路径

    Returns:
        dict: {"fixed": bool, "message": str}
    """
    import yaml

    if config_path is None:
        config_path = os.path.join(
            os.path.dirname(os.path.abspath(__file__)),
            "..", "config.yaml"
        )
    config_path = os.path.normpath(config_path)

    try:
        # 读 trunk 只为拿到「旧值」用于汇报 —— **本函数不再改写它**。
        old_dir = ""
        if os.path.isfile(config_path):
            with open(config_path, "r", encoding="utf-8") as f:
                old_dir = (yaml.safe_load(f) or {}).get("unified_skills_dir", "")

        # 值写进 gitignored overlay 才是正确路径 —— config_store.set_unified_dir
        # 的 docstring 明写「Never edits the version-controlled trunk config.yaml」。
        # 此前这里用 yaml.dump 整文件回写 config.yaml：既把个人机器路径写进
        # 版本受控文件，又因 yaml.dump 丢掉全部注释与键序。
        from config_store import set_unified_dir

        outcome = set_unified_dir("~/.skills-manager/skills", config_path=config_path)
        if outcome.get("status") == "error":
            return {"fixed": False, "message": f"❌ 修复失败: {outcome.get('message', '')}"}

        target = outcome.get("path", "")
        return {
            "fixed": True,
            "old_dir": old_dir,
            "new_dir": "~/.skills-manager/skills",
            "overlay_path": target,
            "message": (
                f"✅ 已修复: {old_dir} → ~/.skills-manager/skills\n"
                f"   写入 overlay: {target}（trunk config.yaml 未被改动）"
            ),
        }
    except Exception as e:
        return {
            "fixed": False,
            "message": f"❌ 修复失败: {str(e)}",
        }


def is_git_repo(path: str) -> bool:
    """
    检查指定路径是否为 git 仓库。

    Args:
        path: 目录路径（已展开）

    Returns:
        bool
    """
    git_dir = os.path.join(path, ".git")
    return os.path.isdir(git_dir)


def git_pull_if_needed(path: str, auto: bool = False) -> Dict[str, Any]:
    """
    如果路径是 git 仓库且有远程更新，执行 git pull。

    Args:
        path: skills 目录路径（已展开）
        auto: 是否自动执行 pull（True=直接pull, False=先检查更新）

    Returns:
        dict: {
            "is_git_repo": bool,
            "has_updates": bool,
            "pulled": bool,
            "message": str,
            "before_commit": str,
            "after_commit": str,
            "changed_files": list,
        }
    """
    result = {
        "is_git_repo": False,
        "has_updates": False,
        "pulled": False,
        "message": "",
        "before_commit": "",
        "after_commit": "",
        "changed_files": [],
    }

    if not is_git_repo(path):
        result["message"] = "⏭️ 非 git 仓库，跳过同步"
        result["is_git_repo"] = False
        return result

    result["is_git_repo"] = True

    try:
        # 获取当前 commit
        before = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=path, capture_output=True, text=True, timeout=30
        )
        result["before_commit"] = before.stdout.strip()

        # 获取远程仓库信息
        remote_check = subprocess.run(
            ["git", "remote", "-v"],
            cwd=path, capture_output=True, text=True, timeout=30
        )
        has_remote = bool(remote_check.stdout.strip())

        if not has_remote:
            result["message"] = "⏭️ git 仓库无远程配置，跳过同步"
            return result

        # 检查是否有更新
        fetch_result = subprocess.run(
            ["git", "fetch", "--dry-run"],
            cwd=path, capture_output=True, text=True, timeout=60
        )

        if fetch_result.returncode != 0:
            # fetch 失败（离线 / 无凭据 / 远端不可达）时**无法判断**是否有更新，
            # 不能沿用「stderr 非空即有更新」—— 那会把错误信息读成「有更新」。
            lines = (fetch_result.stderr or fetch_result.stdout or "").strip().splitlines()
            result["message"] = (
                f"git fetch 失败（退出码 {fetch_result.returncode}），无法判断是否有更新"
                + (f"：{lines[0]}" if lines else "")
            )
            result["fetch_failed"] = True
            return result

        # `git fetch --dry-run` 把「将会更新哪些 ref」写到 stderr
        # （形如 `abc1234..def5678  main -> origin/main`），已是最新时为空。
        # 但 warning、凭据提示同样走 stderr，所以只认形如 ref 更新的行。
        update_lines = [
            ln for ln in (fetch_result.stderr or "").splitlines()
            if " -> " in ln or "[new branch]" in ln or "[new tag]" in ln or "[new ref]" in ln
        ]
        # 只认形如 ref 更新的行。原判断还 OR 了 `stdout.strip()` ——
        # 与上方注释「只认形如 ref 更新的行」自相矛盾：任何 stdout 输出
        # （进度提示、凭据交互 echo）都会误判成「有更新」并触发一次真 pull。
        if update_lines:
            result["has_updates"] = True

            if auto:
                # 直接 pull
                pull = subprocess.run(
                    ["git", "pull"],
                    cwd=path, capture_output=True, text=True, timeout=120
                )
                if pull.returncode == 0:
                    # 获取 pull 后的 commit
                    after = subprocess.run(
                        ["git", "rev-parse", "--short", "HEAD"],
                        cwd=path, capture_output=True, text=True, timeout=30
                    )
                    result["after_commit"] = after.stdout.strip()
                    result["pulled"] = True

                    # 获取变更文件列表
                    log = subprocess.run(
                        ["git", "log", f"{result['before_commit']}..HEAD", "--oneline", "--stat"],
                        cwd=path, capture_output=True, text=True, timeout=30
                    )
                    result["changed_files"] = log.stdout.strip().split("\n") if log.stdout.strip() else []

                    result["message"] = (
                        f"✅ git pull 成功\n"
                        f"   变更: {result['before_commit']} → {result['after_commit']}"
                    )
                else:
                    result["message"] = f"❌ git pull 失败:\n   {pull.stderr.strip()}"
            else:
                # 仅报告有更新，不执行 pull
                result["message"] = "📡 检测到远程更新，请执行 --sync 参数同步"
        else:
            result["message"] = "✅ 已是最新，无需同步"

    except subprocess.TimeoutExpired:
        result["message"] = "⏰ git 操作超时"
    except Exception as e:
        result["message"] = f"❌ git 操作异常: {str(e)}"

    return result


def git_status(path: str) -> Dict[str, Any]:
    """
    检查 git 仓库是否有未提交的变更。

    Args:
        path: 仓库路径

    Returns:
        dict: {
            "has_changes": bool,
            "is_clean": bool | None,  # None = 检查失败/不可知，绝非「干净」
            "untracked": list,
            "modified": list,
            "staged": list,
        }
    """
    result = {
        "has_changes": False,
        "is_clean": True,
        "untracked": [],
        "modified": [],
        "staged": [],
    }

    if not is_git_repo(path):
        return result

    try:
        probes = (
            ("modified", ["git", "diff", "--name-only"]),
            ("untracked", ["git", "ls-files", "--others", "--exclude-standard"]),
            ("staged", ["git", "diff", "--cached", "--name-only"]),
        )
        for key, argv in probes:
            proc = subprocess.run(argv, cwd=path, capture_output=True, text=True, timeout=30)
            if proc.returncode != 0:
                # subprocess.run 不带 check=True，所以「git 报错」在这里**不抛异常**。
                # 此前非 0 直接被忽略，is_clean 照样是 True —— 与 except: pass 同一个
                # 后果：把「查不了」报告成「没问题」。必须显式识别。
                lines = (proc.stderr or proc.stdout or "").strip().splitlines()
                result["is_clean"] = None
                result["error"] = (
                    f"{' '.join(argv)} 退出码 {proc.returncode}: "
                    f"{lines[0] if lines else '(无输出)'}"
                )
                return result
            if proc.stdout.strip():
                result[key] = proc.stdout.strip().split("\n")
                result["has_changes"] = True

        result["is_clean"] = not result["has_changes"]

    except Exception as exc:
        # 「检查失败」绝不能被当成「工作区干净」—— 这是安全结论反向。
        # git 不存在、超时、仓库损坏都会走到这里；此前 `pass` 让函数按初始默认值
        # 返回 is_clean=True，于是对外报告「没有未提交变更」，而实际上根本没查成。
        # 现在置 None（未知）并记录 error，调用方无法把「查不了」误读为「没问题」。
        result["is_clean"] = None
        result["error"] = f"{type(exc).__name__}: {exc}"

    return result
