# 排障笔记

## 界面数据全为 0 / 改动不生效 —— 先清 WebKit 缓存

### 症状

| 表现 | 说明 |
|---|---|
| 侧栏计数全是 0（IDE/Agent 0、Skills 0、MCP 0）| 数据没加载 |
| 改了前端但界面纹丝不动 | 新代码没跑 |
| 加了诊断代码（`document.title = "XXX"`）也不生效 | 同上 |
| CLI 直接跑 `--management` 完全正常 | **说明不是代码问题** |

### 根因

Tauri 用系统 WebKit 承载 webview，它会缓存前端资源到：

```
~/Library/WebKit/io.skillmcp.studio
~/Library/Caches/io.skillmcp.studio
~/Library/WebKit/skill-mcp-studio
~/Library/Caches/skill-mcp-studio
```

**重新构建 + 重装 App 都不会清这个缓存**。App 继续加载缓存的旧 `app.js`。

2026-12-05 实测：改了 285 处 i18n、重装 App 5 次、`cargo clean` 过，
界面仍是旧版 —— 全部时间都花在错误的方向上。

### 修法

```bash
pkill -9 -f 'skill-mcp-studio'; sleep 2
rm -rf ~/Library/WebKit/io.skillmcp.studio \
       ~/Library/Caches/io.skillmcp.studio \
       ~/Library/WebKit/skill-mcp-studio \
       ~/Library/Caches/skill-mcp-studio
open -a /Applications/skill-mcp-studio.app
```

清完立刻恢复（实测 IDE/Agent 5、Skills 171、MCP 2）。

### 判据：如何快速区分「代码问题」与「缓存问题」

**先跑探针**：

```bash
cargo xtask test-ui          # Node helper + Chrome 131 交互测试
```

| 探针结果 | 结论 |
|---|---|
| 探针里数据正常（如 5/171/2）| **代码没问题 → 清缓存** |
| 探针里也是 0 | 代码有问题 → 查代码 |

探针跑的是 `gui/dist` 里的真实产物，不经过 WebKit 缓存，所以它能区分两者。

### 为什么容易误判

- `cargo tauri build` 每次都"成功"，误导你以为已更新
- `/Applications` 里的二进制 hash 确实是新的（内嵌资源也换了）
- 但 WebKit 根本不去读内嵌资源，它读自己的缓存

**唯一可靠的验证**：改一处必然可见的文案（如窗口标题），重装后看是否生效。
不生效就是缓存问题。
