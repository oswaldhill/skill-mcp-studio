#!/usr/bin/env python3
"""用 **JavaScriptCore**（WKWebView 的真实引擎）执行 `gui/dist/app.js`，验证无异常。

## 为什么需要它（而不是只用 Chrome 无头）

`tools/dist_render_check.py` 用系统 Chrome 渲染，跑的是 **Blink** 引擎。
而 App 内嵌的是 **WKWebView**，跑的是 **JavaScriptCore + WebKit**。
两个引擎在语法覆盖、内置对象行为上有差异 —— Blink 通过不代表 JSC 也通过。

真机验证（`tools/app_visual_check.py`）是最权威的，但它依赖屏幕可用。
2026-11-30 遇到屏幕锁定时，真机验证被阻断，而 Chrome 验证又缺了「JSC 引擎」这一环。
本工具补上这一环：**不依赖屏幕，直接调用系统 JavaScriptCore 执行脚本**。

## 能力边界（务必理解）

- ✅ 能证明：脚本在 JSC 里**能解析、能执行到结束、不抛未捕获异常**
- ❌ 不能证明：DOM 渲染效果、CSS 应用、与 Tauri IPC 的交互
  （这些仍需真机或 Chrome 渲染）

因此它是「引擎级语法/运行时检查」，与 `dist_render_check.py`（渲染检查）
和 `app_visual_check.py`（真机验收）三者互补，不可互相替代。

## 用法

    python3 tools/jsc_smoke.py
    python3 tools/jsc_smoke.py --keep-harness /tmp/harness.swift
"""

from __future__ import annotations

import argparse
import subprocess
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP_JS = ROOT / "gui" / "dist" / "app.js"

HARNESS = r'''
import JavaScriptCore
import Foundation

let args = CommandLine.arguments
guard args.count > 1 else { print("用法: <harness> <js文件>"); exit(2) }
guard let src = try? String(contentsOfFile: args[1], encoding: .utf8) else {
    print("READ_FAIL"); exit(2)
}

let ctx = JSContext()!
var errors: [String] = []
ctx.exceptionHandler = { _, e in errors.append(e?.toString() ?? "?") }

// 最小宿主桩：只提供脚本启动时会碰到的浏览器对象。
// 刻意做得"薄"——桩越厚，越可能在掩盖真实问题；
// 这里的目标是让脚本跑到结束，从而暴露引擎级问题。
let stub = """
var window = this;
addEventListener = function () {};
removeEventListener = function () {};
window.addEventListener = addEventListener;
window.removeEventListener = removeEventListener;
var document = {
  getElementById: function (id) {
    return { id: id, style: {},
      classList: { add:function(){}, remove:function(){}, toggle:function(){}, contains:function(){return false} },
      dataset: {}, children: [], childNodes: [],
      appendChild:function(){}, removeChild:function(){}, insertBefore:function(){},
      setAttribute:function(){}, getAttribute:function(){return null}, removeAttribute:function(){},
      addEventListener:function(){}, removeEventListener:function(){},
      querySelectorAll:function(){return []}, querySelector:function(){return null},
      getBoundingClientRect:function(){return {top:0,left:0,right:0,bottom:0,width:0,height:0}},
      focus:function(){}, blur:function(){}, click:function(){},
      showModal:function(){}, close:function(){},
      innerHTML:'', textContent:'', value:'', checked:false };
  },
  querySelectorAll: function () { return []; },
  querySelector: function () { return null; },
  addEventListener: function(){}, removeEventListener: function(){},
  createElement: function(){ return document.getElementById('x'); },
  createDocumentFragment: function(){ return document.getElementById('x'); },
  body: null, head: null, documentElement: null, readyState: 'complete'
};
document.body = document.getElementById('body');
document.head = document.getElementById('head');
document.documentElement = document.getElementById('html');
var localStorage = { getItem:function(){return null}, setItem:function(){}, removeItem:function(){} };
var navigator = { userAgent: 'jsc-smoke' };
var location = { hash: '' };
var CSS = { supports: function(){return false} };
function matchMedia(){ return { matches:false, addEventListener:function(){}, removeEventListener:function(){} }; }
var setTimeout = function(){ return 0; };
var setInterval = function(){ return 0; };
var clearInterval = function(){};
var clearTimeout = function(){};
var requestAnimationFrame = function(){ return 0; };
function IntersectionObserver(){ this.observe=function(){}; this.unobserve=function(){}; this.disconnect=function(){}; }
function ResizeObserver(){ this.observe=function(){}; this.unobserve=function(){}; this.disconnect=function(){}; }
function MutationObserver(){ this.observe=function(){}; this.disconnect=function(){}; }
var console = { log:function(){}, error:function(){}, warn:function(){} };
"""

ctx.evaluateScript(stub)
ctx.evaluateScript(src)

if errors.isEmpty {
    print("JSC_OK")
} else {
    for e in errors.prefix(6) { print("JSC_ERR:" + e) }
    exit(1)
}
'''


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--keep-harness", default=None, help="保留生成的 swift 宿主到该路径")
    args = ap.parse_args(argv)

    if not APP_JS.exists():
        print(f"✗ 找不到 {APP_JS}；先跑 python3 scripts/build_gui.py", file=sys.stderr)
        return 2
    # 用 which 而不是硬编码 /usr/bin/swift：swift 也可能装在
    # /usr/local/bin 或 Xcode toolchain 下（2026-12-14）。
    if not shutil.which("swift"):
        print("✗ 未找到 swift（本工具依赖系统 Swift 调用 JavaScriptCore）", file=sys.stderr)
        return 2

    if args.keep_harness:
        harness = Path(args.keep_harness)
        harness.write_text(HARNESS, encoding="utf-8")
        cleanup = False
    else:
        fd = tempfile.NamedTemporaryFile("w", suffix=".swift", delete=False)
        fd.write(HARNESS)
        fd.close()
        harness = Path(fd.name)
        cleanup = True

    try:
        proc = subprocess.run(
            ["swift", str(harness), str(APP_JS)],
            capture_output=True, text=True, timeout=300,
        )
    except subprocess.TimeoutExpired:
        print("✗ JavaScriptCore 执行超时（300s）", file=sys.stderr)
        return 2
    finally:
        if cleanup:
            harness.unlink(missing_ok=True)

    out = (proc.stdout or "").strip()
    err = (proc.stderr or "").strip()

    if "READ_FAIL" in out:
        print(f"✗ Swift 宿主读不到 {APP_JS}", file=sys.stderr)
        return 2

    if "JSC_OK" in out:
        print("✓ JavaScriptCore 执行通过（与 WKWebView 同一引擎）")
        print(f"  脚本: {APP_JS.relative_to(ROOT)}（{APP_JS.stat().st_size // 1024} KB）")
        print("  注：本检查只覆盖引擎级执行，不含 DOM 渲染与 IPC。")
        return 0

    errs = [ln[len("JSC_ERR:"):] for ln in out.splitlines() if ln.startswith("JSC_ERR:")]
    print(f"✗ JavaScriptCore 报出 {len(errs)} 个异常：", file=sys.stderr)
    for e in errs:
        print(f"   {e}", file=sys.stderr)
    if err:
        print(f"   (swift stderr: {err[:300]})", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
