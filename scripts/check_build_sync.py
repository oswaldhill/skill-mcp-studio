#!/usr/bin/env python3
"""检查「源码 / dist / 已安装 App」三者是否一致（2026-12-11）。

## 为什么需要这个脚本

同一个失误出现了**三次**：

| 轮次 | 症状 |
|---|---|
| 1 | 改了 `dashboard.html` 没跑 `build_gui.py`，验证的是旧前端 |
| 2 | 跑了 `build_gui.py` 但 `cargo tauri build` 用的是更早的 dist |
| 3 | 改完 + 构建 dist，但**忘了重新打包 App** |

每次都表现为「我改的代码好像没生效」，实际是**跑的还是旧产物**。
排查一次要十几分钟 —— 而检查只需要 1 秒。

## 判据

按修改时间两两比较：

```
dashboard.html（源码）  ≤  dist/app.js + dist/dashboard.html（前端产物）
dist/*                  ≤  App 二进制（打包产物）
```

任何一层「源码比产物新」就报错并给出该跑的命令。

## 用法

```
python3 scripts/check_build_sync.py          # 只检查
python3 scripts/check_build_sync.py --fix    # 自动重建缺的那层
```
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = Path("/Applications/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio")

SOURCES = [ROOT / "gui" / "dashboard.html", ROOT / "gui" / "popover.html"]
DIST = [ROOT / "gui" / "dist" / "dashboard.html", ROOT / "gui" / "dist" / "app.js"]


def mtime(p: Path) -> float:
    try:
        return p.stat().st_mtime
    except OSError:
        return 0.0


def fmt(ts: float) -> str:
    import datetime
    return datetime.datetime.fromtimestamp(ts).strftime("%m-%d %H:%M:%S") if ts else "缺失"


def main(argv: list[str]) -> int:
    do_fix = "--fix" in argv

    src = max((mtime(p) for p in SOURCES), default=0.0)
    dist = min((mtime(p) for p in DIST), default=0.0)
    app = mtime(APP)

    print("  源码:      ", fmt(src))
    print("  dist 产物: ", fmt(dist))
    print("  App 二进制:", fmt(app))
    print()

    problems = []

    if not dist:
        problems.append(("dist 不存在", "python3 scripts/build_gui.py"))
    elif src > dist:
        problems.append(("源码比 dist 新（前端没重新构建）",
                         "python3 scripts/build_gui.py"))

    if not app:
        problems.append(("App 未安装", "cargo tauri build --bundles app"))
    elif dist and app < dist:
        problems.append(("dist 比 App 新（没重新打包）",
                         "cargo tauri build --bundles app"))

    if not problems:
        print("  ✓ 三层一致（源码 ≤ dist ≤ App）")
        return 0

    for msg, cmd in problems:
        print(f"  ✗ {msg}")
    print()
    print("  该跑的命令：")
    seen = []
    for _, cmd in problems:
        if cmd not in seen:
            seen.append(cmd)
    for cmd in seen:
        print(f"    {cmd}")
    print()
    print("  完整顺序（缺一不可）：")
    print("    python3 scripts/build_gui.py")
    print("    python3 scripts/build_bundle.py")
    print("    cargo tauri build --bundles app")
    print("    ditto src-tauri/target/release/bundle/macos/*.app /Applications/")

    if do_fix:
        print("\n  --fix：只打印命令，不自动执行（构建耗时长，交给调用方决定）")

    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
