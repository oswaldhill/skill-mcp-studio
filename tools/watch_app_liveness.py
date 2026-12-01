"""长时间观察 App 是否自行退出，并收集进程日志作为证据。

## 为什么需要（2026-12-01）

观测到一次「`open -a` 启动后 App 消失、但无崩溃报告」。之后再没复现，
于是需要一种**长期、低干扰**的观测方式：定期采样进程是否还在，
退出时立刻抓取现场（进程日志、系统日志、崩溃报告）。

## 它做什么

每 `--interval` 秒采样一次：

1. App 进程是否存活（`pgrep`）
2. 窗口是否可见（AX 探针 `list`）
3. 页面是否还能读到内容（AX 探针 `text`）

一旦发现「上一轮还在、这一轮不在」，立刻：

* 打印存活时长与最后一次正常采样时间
* 转储 `~/Library/Logs/SkillMCPStudio/process.log`（Rust 侧进程日志）
* 抓取最近 1 分钟的系统日志（含 signal / crash 关键词）
* 检查新出现的崩溃报告

## 使用

    python3 tools/watch_app_liveness.py --minutes 30 --interval 30

结论写进 `--report`（默认 `data/app-liveness-watch.json`），
包含：总轮次、存活时长、是否观察到退出、每次采样的时间戳。
"""

from __future__ import annotations

import argparse
import json
import subprocess
import time
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP_BIN = Path("/Applications/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio")
AX_PROBE = ROOT / "tools" / "app_ax_probe.swift"
PROCESS_LOG = Path.home() / "Library" / "Logs" / "SkillMCPStudio" / "process.log"


def app_pid() -> int | None:
    """当前 App 主进程 PID（无则 None）。"""
    proc = subprocess.run(
        ["pgrep", "-f", str(APP_BIN)], capture_output=True, text=True
    )
    pids = [int(x) for x in proc.stdout.split() if x.strip().isdigit()]
    return pids[0] if pids else None


def ax(*args: str, timeout: int = 30) -> str:
    proc = subprocess.run(
        ["swift", str(AX_PROBE), *args],
        capture_output=True, text=True, timeout=timeout,
    )
    return proc.stdout or ""


def window_visible() -> bool:
    return "Skill MCP Studio" in ax("list")


def page_chars(pid: int) -> int:
    try:
        return len(ax("text", str(pid)).strip())
    except (subprocess.TimeoutExpired, ValueError):
        return 0


def dump_process_log() -> list[str]:
    if not PROCESS_LOG.exists():
        return []
    try:
        return PROCESS_LOG.read_text(encoding="utf-8").splitlines()
    except OSError:
        return []


def dump_system_log(minutes: int = 2) -> list[str]:
    proc = subprocess.run(
        ["log", "show", "--predicate", 'process == "skill-mcp-studio"',
         "--last", f"{minutes}m", "--style", "compact"],
        capture_output=True, text=True, timeout=120,
    )
    hits = []
    for line in (proc.stdout or "").splitlines():
        low = line.lower()
        if any(k in low for k in ("crash", "signal", "abort", "terminat", "exit")):
            hits.append(line.strip()[:200])
    return hits


def crash_reports() -> list[str]:
    base = Path.home() / "Library" / "Logs" / "DiagnosticReports"
    if not base.is_dir():
        return []
    return sorted(
        p.name for p in base.glob("skill-mcp-studio*")
        if p.stat().st_mtime > time.time() - 3600
    )


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--minutes", type=float, default=30.0, help="观察总时长（分钟）")
    ap.add_argument("--interval", type=float, default=30.0, help="采样间隔（秒）")
    ap.add_argument("--report", default=str(ROOT / "data" / "app-liveness-watch.json"))
    ap.add_argument("--restart-on-exit", action="store_true",
                    help="发现退出后自动重启继续观察（默认不重启，保留现场）")
    args = ap.parse_args(argv)

    deadline = time.time() + args.minutes * 60
    samples: list[dict] = []
    deaths: list[dict] = []
    started_at = datetime.now().isoformat(timespec="seconds")
    first_seen: float | None = None
    last_alive: float | None = None

    print(f"观察开始 {started_at}  时长 {args.minutes} 分钟  间隔 {args.interval}s")
    print(f"  进程日志: {PROCESS_LOG}")
    print()

    try:
        while time.time() < deadline:
            now = time.time()
            pid = app_pid()
            row = {
                "at": datetime.now().isoformat(timespec="seconds"),
                "pid": pid,
                "alive": pid is not None,
            }
            if pid is not None:
                row["window"] = window_visible()
                row["chars"] = page_chars(pid)
                if first_seen is None:
                    first_seen = now
                last_alive = now
                print(
                    f"  [{row['at']}] ✓ pid={pid} "
                    f"window={row['window']} chars={row['chars']} "
                    f"uptime={int(now - (first_seen or now))}s"
                )
            else:
                row["window"] = False
                row["chars"] = 0
                print(f"  [{row['at']}] ✗ 进程不存在")
                if samples and samples[-1]["alive"]:
                    death = {
                        "detected_at": row["at"],
                        "last_alive_at": samples[-1]["at"],
                        "uptime_seconds": int((last_alive or now) - (first_seen or now)),
                        "process_log_tail": dump_process_log()[-20:],
                        "system_log": dump_system_log(3),
                        "crash_reports": crash_reports(),
                    }
                    deaths.append(death)
                    print()
                    print("  ⚠ 检测到 App 退出！现场已记录：")
                    print(f"    存活 {death['uptime_seconds']} 秒")
                    if death["process_log_tail"]:
                        print("    进程日志尾部:")
                        for line in death["process_log_tail"][-6:]:
                            print(f"      {line}")
                    else:
                        print("    进程日志为空 —— 说明连 init 都没跑到，或被 SIGKILL")
                    if death["system_log"]:
                        print("    系统日志命中:")
                        for line in death["system_log"][:4]:
                            print(f"      {line}")
                    print()
                    if args.restart_on_exit:
                        subprocess.run(["open", "-a",
                                        "/Applications/skill-mcp-studio.app"],
                                       check=False)
                        time.sleep(5)

            samples.append(row)
            time.sleep(max(1.0, args.interval))
    except KeyboardInterrupt:
        print("\n  被中断，保存已有采样")

    # 汇总
    alive_count = sum(1 for s in samples if s["alive"])
    result = {
        "started_at": started_at,
        "ended_at": datetime.now().isoformat(timespec="seconds"),
        "duration_minutes": args.minutes,
        "interval_seconds": args.interval,
        "samples_total": len(samples),
        "samples_alive": alive_count,
        "deaths_observed": len(deaths),
        "deaths": deaths,
        "process_log_lines": len(dump_process_log()),
        "samples": samples,
    }
    out = Path(args.report)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n",
                   encoding="utf-8")

    print()
    print("=" * 60)
    print(f"  采样 {len(samples)} 次，存活 {alive_count} 次")
    print(f"  观察到退出: {len(deaths)} 次")
    print(f"  报告: {out}")
    return 1 if deaths else 0


if __name__ == "__main__":
    raise SystemExit(main())
