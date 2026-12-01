// 对**真实运行的 Skill MCP Studio.app** 做视觉与交互检查。
//
// ## 为什么不是浏览器
//
// 本项目此前用 Playwright/chromium 类方案的想法被否掉，理由充分：
//   · 浏览器里跑的是 `dashboard.html`，**没有** Tauri 的 `invoke` 桥，
//     取不到真实快照 —— 只能塞 mock 数据，而 mock 通不过的断言没有意义；
//   · 真实缺陷曾在「CSP 与 IPC 的交互」上出现过（issue #26：file:// 下
//     Origin 为 null，全部 invoke 被拒），浏览器环境根本复现不了；
//   · 用户要求的是「看着真 App 对不对」，不是「DOM 结构对不对」。
//
// 所以本工具驱动的是 `/Applications/skill-mcp-studio.app` 本身，数据来自
// App 自己实跑的 `run_audit`（真实扫描结果），不是伪造的 fixture。
//
// ## 它做什么
//
//   list                     列出 App 窗口（id / 尺寸 / 位置）
//   text   <pid>             导出当前页面的可见文本（AX 树扁平化，`|` 分隔）
//   press  <pid> <label>     按可访问名称点击一个「页面/按钮」（复用 switchPage）
//   resize <pid> <w> <h>     设置窗口尺寸
//   pages  <pid>             依次切到六个导航页，各取一次文本
//
// ## 依赖
//
// 需要「辅助功能」权限（系统设置 → 隐私与安全性 → 辅助功能）。
// 未授权时 `AXIsProcessTrusted()` 为 false，本工具直接报错退出，
// 不会静默给出空结果 —— 那样最容易被误读成「页面是空的」。
//
// 用法：
//   swift tools/app_ax_probe.swift list
//   swift tools/app_ax_probe.swift text 12345
//   swift tools/app_ax_probe.swift press 12345 "IDE / Agent"
//   swift tools/app_ax_probe.swift pages 12345

import ApplicationServices
import CoreGraphics
import Foundation

// MARK: - 基础

func requireTrust() {
    guard AXIsProcessTrusted() else {
        FileHandle.standardError.write(
            "✗ 未获得「辅助功能」权限。请到 系统设置 → 隐私与安全性 → 辅助功能 勾选本终端/宿主后重跑。\n"
                .data(using: .utf8)!
        )
        exit(3)
    }
}

func attr(_ el: AXUIElement, _ name: String) -> AnyObject? {
    var v: AnyObject?
    return AXUIElementCopyAttributeValue(el, name as CFString, &v) == .success ? v : nil
}

func children(_ el: AXUIElement) -> [AXUIElement] {
    (attr(el, kAXChildrenAttribute) as? [AXUIElement]) ?? []
}

/// 深度优先收集可见文本。跳过 aria-hidden 与空串。
func collectText(_ el: AXUIElement, _ depth: Int = 0, into out: inout [String]) {
    if depth > 60 { return }
    let role = attr(el, kAXRoleAttribute) as? String ?? ""
    // 只看有语义的节点，避免把容器层级也吐出来
    let textual: Set<String> = [
        "AXStaticText", "AXButton", "AXHeading", "AXCell",
        "AXRadioButton", "AXTab", "AXCheckBox",
    ]
    if textual.contains(role) {
        let value = attr(el, kAXValueAttribute) as? String
        let title = attr(el, kAXTitleAttribute) as? String
        let desc = attr(el, kAXDescriptionAttribute) as? String
        for candidate in [value, title, desc] {
            if let s = candidate, !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                out.append(s)
                break
            }
        }
    }
    for c in children(el) { collectText(c, depth + 1, into: &out) }
}

// MARK: - 子命令

func cmdList() {
    guard let list = CGWindowListCopyWindowInfo(
        [.optionAll, .excludeDesktopElements], kCGNullWindowID
    ) as? [[String: Any]] else { return }
    for w in list {
        let owner = (w[kCGWindowOwnerName as String] as? String) ?? ""
        guard owner.lowercased().contains("skill") else { continue }
        let name = (w[kCGWindowName as String] as? String) ?? ""
        guard !name.isEmpty else { continue }
        let num = (w[kCGWindowNumber as String] as? Int) ?? -1
        let b = (w[kCGWindowBounds as String] as? [String: Any]) ?? [:]
        let on = (w[kCGWindowIsOnscreen as String] as? Int) ?? 0
        print("id=\(num) onscreen=\(on) title=\(name) "
              + "X=\(b["X"] ?? "") Y=\(b["Y"] ?? "") "
              + "W=\(b["Width"] ?? "") H=\(b["Height"] ?? "")")
    }
}

func cmdText(pid: pid_t) {
    let app = AXUIElementCreateApplication(pid)
    var out: [String] = []
    collectText(app, into: &out)
    print(out.joined(separator: " | "))
}

func cmdPress(pid: pid_t, label: String) -> Bool {
    let app = AXUIElementCreateApplication(pid)

    func walk(_ el: AXUIElement, _ depth: Int) -> Bool {
        if depth > 40 { return false }
        let role = attr(el, kAXRoleAttribute) as? String ?? ""
        let title = attr(el, kAXTitleAttribute) as? String ?? ""
        let value = attr(el, kAXValueAttribute) as? String ?? ""
        let desc = attr(el, kAXDescriptionAttribute) as? String ?? ""
        let hay = [title, value, desc].joined(separator: " ")
        let pressable = ["AXButton", "AXRadioButton", "AXTab", "AXLink"].contains(role)
        if pressable && hay.contains(label) {
            let r = AXUIElementPerformAction(el, kAXPressAction as CFString)
            print("命中 [\(title.isEmpty ? value : title)] press=\(r.rawValue)")
            return r == .success
        }
        for c in children(el) { if walk(c, depth + 1) { return true } }
        return false
    }

    return walk(app, 0)
}

func cmdResize(pid: pid_t, w: Double, h: Double) {
    let app = AXUIElementCreateApplication(pid)
    guard let wins = attr(app, kAXWindowsAttribute) as? [AXUIElement],
          let win = wins.first else {
        FileHandle.standardError.write("✗ 找不到窗口\n".data(using: .utf8)!)
        exit(4)
    }
    var size = CGSize(width: w, height: h)
    if let v = AXValueCreate(.cgSize, &size) {
        let e = AXUIElementSetAttributeValue(win, kAXSizeAttribute as CFString, v)
        print("resize → \(Int(w))x\(Int(h)) result=\(e.rawValue)")
    }
}

func cmdPages(pid: pid_t) {
    // 与侧栏六页一致；概览在启动时即当前页。
    let pages = ["概览", "IDE / Agent", "Skills", "MCP", "DSH 插件", "设置"]
    for p in pages {
        let ok = cmdPress(pid: pid, label: p)
        if !ok {
            print("## \(p) → 未能切换（未找到可按下元素）")
            continue
        }
        Thread.sleep(forTimeInterval: 1.2)
        let app = AXUIElementCreateApplication(pid)
        var out: [String] = []
        collectText(app, into: &out)
        print("## \(p) → \(out.prefix(24).joined(separator: " | "))")
    }
}

// MARK: - 入口

let args = CommandLine.arguments
guard args.count >= 2 else {
    print("用法: app_ax_probe.swift <list|text|press|resize|pages> [参数...]")
    exit(2)
}

switch args[1] {
case "list":
    cmdList()
case "text":
    requireTrust()
    guard args.count >= 3, let pid = pid_t(args[2]) else { exit(2) }
    cmdText(pid: pid)
case "press":
    requireTrust()
    guard args.count >= 4, let pid = pid_t(args[2]) else { exit(2) }
    exit(cmdPress(pid: pid, label: args[3]) ? 0 : 1)
case "resize":
    requireTrust()
    guard args.count >= 5, let pid = pid_t(args[2]),
          let w = Double(args[3]), let h = Double(args[4]) else { exit(2) }
    cmdResize(pid: pid, w: w, h: h)
case "pages":
    requireTrust()
    guard args.count >= 3, let pid = pid_t(args[2]) else { exit(2) }
    cmdPages(pid: pid)
default:
    print("未知子命令: \(args[1])")
    exit(2)
}
