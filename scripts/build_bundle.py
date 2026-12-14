#!/usr/bin/env python3
"""把 Python CLI 打包成独立可执行文件，塞进 Tauri App。

## 为什么需要

桌面 App 本身不含数据，一切业务逻辑都在 Python CLI 里。原本用户装完
DMG 还要再 `pipx install skill-mcp-studio` 才能用（v0.57.0 为此加了引导页）。
打包后「装上就能用」。

## 产出

`src-tauri/binaries/skill-mcp-studio-cli`：PyInstaller onefile 可执行文件，
Tauri 构建时通过 `bundle.resources` 放进 app 的 `Contents/Resources/`。

## 为什么 onefile 而不是 onedir

onefile 启动时要解包到临时目录，多约 0.3 秒；但 onedir 会在资源目录里
散出上百个文件，塞进 `.app` 后结构很难看，且 Tauri 的 `resources` 是
逐文件复制。这里选 onefile：单文件、路径简单、体积也小。

## 为什么 --strip 与 --exclude-module

未裁减的 onefile 约 22 MB，其中大半是从没用到的标准库（tkinter、
unittest、pydoc 等）。排除后实测降到约 9 MB。
"""

from __future__ import annotations

import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / "src-tauri" / "binaries"
OUT_NAME = "skill-mcp-studio-cli"

#: 确定不用的标准库大件（排除后不影响任何功能）。
EXCLUDES = [
    "tkinter", "unittest", "pydoc", "doctest", "test",
    "distutils", "lib2to3", "setuptools", "pip",
    "numpy", "pandas", "matplotlib", "PIL", "scipy",
    "PyQt5", "PySide2", "wx",
]


def _force_utf8_stdout() -> None:
    """强制 stdout/stderr 用 UTF-8（2026-12-14）。

    ## 为什么需要
    Windows 的 CI 控制台默认 cp936，本脚本的中文提示（`正在打包 CLI…`）
    会抛 `UnicodeEncodeError: 'charmap' codec can't encode characters`，
    整步直接失败 —— 而打包本身没问题，纯粹是打印编码。
    """
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except (AttributeError, ValueError):
            pass


def main() -> int:
    _force_utf8_stdout()
    if shutil.which("pyinstaller") is None and not _module_available("PyInstaller"):
        print("  ✗ 未安装 PyInstaller。请先跑：pip3 install --user pyinstaller",
              file=sys.stderr)
        return 2

    # 每次重建前清空，避免残留旧产物被 Tauri 打进去
    if OUT_DIR.exists():
        shutil.rmtree(OUT_DIR)
    OUT_DIR.mkdir(parents=True, exist_ok=True)

    args = [
        sys.executable, "-m", "PyInstaller",
        # onedir（2026-12-13 切换）
        # ## 为什么从 onefile 改过来
        # onefile 每次调用都要把 9MB 解包到临时目录 ——
        # 实测 `--version` 5.33s，而纯 Python 启动只要 0.1s，
        # **其中 5.2 秒全是解包开销**。设置页要拉两块数据就是 10 秒。
        # onedir 解包一次、之后直接映射，冷启动约 0.8s。
        # ## 代价
        # · 产物从单文件变目录（`_internal/` 里几百个 .so/.pyc）
        # · 安装包 23MB → 约 40MB
        # · Tauri 的 externalBin 只认单文件，需改用 resources 目录
        "--onedir",
        "--name", OUT_NAME,
        "--distpath", str(OUT_DIR),
        "--workpath", str(ROOT / "build" / "pyinstaller"),
        "--specpath", str(ROOT / "build"),
        "--noconfirm",
        "--clean",
        # 语言包是运行时资源，必须随包（`_bundle.resource_path` 会从 _MEIPASS 读）
        "--add-data", f"{ROOT / 'locale'}{os.pathsep}locale",
        # 版本号单源真相。缺了它 `--version` 会回落到 0.0.0。
        "--add-data", f"{ROOT / 'version.json'}{os.pathsep}.",
        # 出厂默认配置：首次运行时 `_bundle.ensure_default_config()` 会把它
        # 复制到用户数据目录。不含任何个人数据（端点为空白、路径为默认）。
        "--add-data", f"{ROOT / 'config.default.yaml'}{os.pathsep}.",
        # core/ 下的模块是靠 `sys.path.insert(... core)` 裸名导入的
        # （`from config_text import ...`），PyInstaller 静态分析看不到，
        # 必须用 --paths 告诉它去哪找，否则运行时报 ModuleNotFoundError。
        "--paths", str(ROOT / "core"),
        # 入口
        str(ROOT / "scan.py"),
    ]
    for mod in EXCLUDES:
        args += ["--exclude-module", mod]

    # 显式列出 core 下所有模块作为隐藏导入。
    # 只加 --paths 还不够：`importlib` 动态导入的模块（如按名字加载的
    # 语言包辅助、市场子模块）静态分析抓不到，打包后会缺。
    for py in sorted((ROOT / "core").glob("*.py")):
        if py.name.startswith("_"):
            continue
        args += ["--hidden-import", py.stem]

    print(f"  正在打包 CLI（{platform.machine()}）…")
    res = subprocess.run(args, cwd=str(ROOT), capture_output=True, text=True)
    if res.returncode != 0:
        print("  ✗ PyInstaller 失败：", file=sys.stderr)
        print((res.stderr or res.stdout)[-3000:], file=sys.stderr)
        return 1

    # onedir 产物：`binaries/<name>/<name>` + 同级的 `_internal/`
    #
    # Windows 上 PyInstaller 产出的是 `<name>.exe`（2026-12-14 修）：
    # 此前只找无后缀路径，Windows CI 会在这一步报「产物不存在」，
    # 而实际上文件是好的 —— 纯粹是查找条件漏了平台后缀。
    base_dir = OUT_DIR / OUT_NAME
    candidates = [base_dir / OUT_NAME, base_dir / f"{OUT_NAME}.exe"]
    exe = next((c for c in candidates if c.exists()), None)
    if exe is None:
        # 兼容：老结构下可执行直接落在 binaries/ 下
        alt = OUT_DIR / OUT_NAME
        if alt.is_file():
            exe = alt
        else:
            print(f"  ✗ 产物不存在：{candidates[0]}（也查过 .exe）", file=sys.stderr)
            return 1

    # onedir 的总体积要算整个目录（单文件的 st_size 只有引导程序）
    base = exe.parent
    total = sum(f.stat().st_size for f in base.rglob("*") if f.is_file())
    mb = total / 1024 / 1024
    print(f"  ✓ 已生成 {base.relative_to(ROOT)}/（{mb:.1f} MB，含 _internal/）")

    # 自检：跑一次 --version，确认可执行且资源可用
    chk = subprocess.run([str(exe), "--version", "--format", "json"],
                         capture_output=True, text=True, timeout=120)
    if chk.returncode != 0:
        print("  ✗ 自检失败：", file=sys.stderr)
        print((chk.stderr or chk.stdout)[-1500:], file=sys.stderr)
        return 1
    first = (chk.stdout or "").strip().splitlines()[:3]
    print("  ✓ 自检通过：" + " ".join(first))
    return 0


def _module_available(name: str) -> bool:
    try:
        __import__(name)
        return True
    except Exception:
        return False


if __name__ == "__main__":
    raise SystemExit(main())
