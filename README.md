# Skill MCP Studio

<p align="center">
  <img src="https://img.shields.io/badge/version-v1.0.2-blue" alt="version">
  <img src="https://img.shields.io/badge/build-250-lightgrey" alt="build">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="license">
  <img src="https://img.shields.io/badge/Rust-1.98.1-orange" alt="rust">
  <img src="https://img.shields.io/github/actions/workflow/status/oswaldhill/skill-mcp-studio/test.yml?branch=master&label=CI" alt="CI">
  <img src="https://img.shields.io/github/v/release/oswaldhill/skill-mcp-studio?label=release" alt="release">
</p>

**Skill MCP Studio** 是本地多客户端 **Skill / MCP 合规审计与修复工具**。
v1.0 将桌面后端、领域引擎、共享编排和命令行全部迁移到 Rust，发布物不再包含
Python 运行时、旧打包器或旧扫描脚本。

当前版本示例：如 `v1.0.2`。

当前工程规模：

- Rust workspace：<!--stats:workspace-crates-->13<!--/stats--> 个 crate
- Rust 源码模块：<!--stats:rust-modules-->128<!--/stats--> 个（兼容标记
  <!--stats:core-modules-->128<!--/stats-->）
- Rust 测试文件：<!--stats:test-files-->109<!--/stats--> 个，测试函数
  <!--stats:rust-tests-->814<!--/stats--> 项
- CLI 参数：<!--stats:cli-options-->235<!--/stats--> 个（230 个兼容参数 + 5 个清理参数）
- 管理台：<!--stats:gui-pages-sidebar-->8<!--/stats--> 个侧栏页面，
  <!--stats:gui-pages-total-->8<!--/stats--> 个页面容器

## 功能概览

### 统一审计与修复

- **客户端管理**：声明、自动发现、手动添加三来源；安装态、仅配置态、幽灵条目分离。
- **Skills 管理**：统一目录、逐客户端 symlink、启停三态、迁移、合并、升级备份与回滚。
- **未使用技能清理**：按会话使用记录计算覆盖度，默认只勾选覆盖充分的候选，支持
  `7/14/30/90/never` 筛选、提醒 snooze、revision 绑定与部分失败回执。
- **MCP 端点库**：端点 CRUD、客户端多挂载、凭据引用、连通性探活、风险分级、条目移除
  与配置原文保留式修复。
- **DSH 插件管理**：DeepSeek Harness profile 清单、三态检查、受控安装卸载、敏感备份
  与本机恢复。
- **DeepSeek ACP 纳管**：主写入 `~/.dsh/profiles/acp/cordis.patch.yml`，保留注释、
  `!!js` 与无关配置，其他 profile 和旧配置只读参与检查。

### 数据、恢复与安全

- **快照与变更追踪**：三维度快照对比、优先队列、显式生成快照、忽略清单。
- **备份与恢复**：技能升级备份、配置备份、DSH 本机敏感备份、iCloud 加密备份与
  WebDAV 同步；写前备份、原子写、校验和失败回滚。
- **凭据边界**：系统钥匙串、受保护凭据文件、环境变量引用；凭据只回传元数据。
- **隐私门禁**：`cargo xtask privacy` 与 `cargo xtask verify` 使用 SHA-256 摘要规则
  拦截私有域名、账户标识、个人邮箱、非占位主目录和凭据。
- **AI 外发确认**：模型与联网工具调用先登记内存 pending，用户确认后单次执行；
  dry-run 零网络、零消费；持久化历史不保留可确认凭据。

### 全新的桌面体验

- 8 页信息架构：概览、客户端、技能、MCP、DSH 插件、AI 顾问、数据与恢复、设置。
- 概览五个显式动作：刷新数据、运行审计、生成快照并对比、探测全部端点、开始诊断；
  进入概览只读，不写快照。
- MCP 单入口，聚合端点库、客户端挂载、市场与连通性；安装后直接给出挂载引导。
- 数据与恢复页由后端来源矩阵驱动，空态也展示全部来源、敏感级别、云同步与恢复能力。
- AI 页统一展示权限开关、外发同意、工具确认、运行回执与脱敏历史。
- 设置页瘦身，保留外观、语言、巡检、工具环境、使用统计自动刷新与关于。

## 架构

```text
sms-contracts
    ↓
sms-foundation → sms-config
    ↓              ↓
sms-skills / sms-mcp / sms-dsh / sms-data / sms-ai
    ↓
sms-audit → sms-engine → sms-cli / src-tauri
                          └── HTML / CSS / JavaScript WebView
```

- `crates/sms-*`：Rust 领域库与共享编排，保持严格 DAG。
- `src-tauri/`：Tauri 2 桌面壳，167 个类型化命令与兼容边界；业务逻辑全部委托
  `sms-engine`。
- `crates/sms-cli/`：独立 CLI 二进制 `skill-mcp-studio-cli` 与兼容别名 `scan`。
- `gui/`：管理台源文件；`cargo xtask build-gui` 生成 `gui/dist/`。
- `xtask/`：构建、契约、隐私、发布、性能与三平台门禁。
- `parity/` 与 `fixtures/`：冻结的行为基线、黄金夹具和性能语料。

## 构建与安装

前置工具：Rust 1.98.1（MSRV 1.90）、Node 20、Tauri CLI 2.12.2；功能运行期按需
使用 `git >= 2.30.0`、`npx skills@1.12.1`、`pnpm >= 8.0.0`。

```bash
# 准备前端产物与暂存 CLI
cargo xtask prepare

# 构建独立 CLI
cargo build --release --locked -p sms-cli --bin skill-mcp-studio-cli

# 构建桌面 App（macOS 示例）
cargo tauri build --target aarch64-apple-darwin
```

发布物中桌面 App 名为 `skill-mcp-studio`，CLI 名为 `skill-mcp-studio-cli`。
`scan` 仅作为兼容别名存在，不再依赖旧版脚本解释器。

Windows 安装包按权限边界区分：NSIS `.exe` 为 per-user 安装，通常无需管理员；
WiX `.msi` 为机器级安装（写入 Program Files / HKLM），需要管理员权限并经 UAC
确认。MSI 报 `Error 1925` 表示当前用户无权执行机器级安装，请在“以管理员身份
运行”的终端中安装，或改用 NSIS per-user 包；不要绕过 UAC。

技能目录链接在 Windows 使用 NTFS junction（`mklink /J`，必要时回退到 PowerShell
`New-Item -ItemType Junction`），普通用户无需管理员权限。CLI 在 Windows 控制台使用
Unicode 宽字符输出；重定向到管道或文件时固定输出 UTF-8，Windows PowerShell 5.1
读取中文输出时请先将 `[Console]::OutputEncoding` 和 `$OutputEncoding` 设为 UTF-8。

## 快速开始

```bash
# 查看版本（五字段 JSON）
skill-mcp-studio-cli --version

# 只读管理快照
skill-mcp-studio-cli --management --format json

# 分层诊断
skill-mcp-studio-cli --diagnose --format json

# 只读完整审计（不会提交、推送或修改配置）
skill-mcp-studio-cli --full

# 写入类命令统一支持 dry-run
skill-mcp-studio-cli --skill-cleanup-preview --format json
skill-mcp-studio-cli --skill-cleanup-apply --cleanup-skills demo --dry-run
skill-mcp-studio-cli --fix-mcp --dry-run
```

无参数运行为只读模式。`--dry-run` 对所有写操作生效，并优先于 `--yes`、
`--no-interactive`、`--push`。

## 配置与数据

| 路径 | 说明 |
| --- | --- |
| `config.yaml` | 主干注册表：工具、MCP、profile 与通用占位 |
| `data/local_overrides.yaml` | 本机覆盖，不入库 |
| `data/discovered_tools.yaml` | 手动添加与自动发现的客户端 |
| `data/operation_journal.jsonl` | 操作回执与恢复证据 |
| `data/skill_cleanup_state.yaml` | 清理提醒状态与 revision 来源 |
| `data/ai_config.json` | AI 配置（密钥不进入前端） |
| `~/.dsh/profiles/acp/cordis.patch.yml` | DeepSeek ACP 主写入目标 |
| `~/.local/share/skill-mcp-studio/` | 打包态用户数据目录 |
| `~/.skills-manager/profiles.local.yaml` | 个人端点覆盖，仓库外保存 |

完整路径矩阵与迁移规则见 `docs/design/跨平台路径矩阵-Windows-Linux.md` 与
`docs/release/v1.0-rust-cutover.md`。

## 开发与验证

```bash
cargo xtask prepare          # 构建 gui/dist 并暂存 CLI
cargo xtask verify           # 隐私、版本、文档、契约、夹具、构建同步、无旧运行时检查
cargo xtask parity           # 黄金夹具、模块映射与断言契约
cargo xtask ci               # fmt、clippy、workspace tests、UI/Chrome 与 skip 基线
cargo xtask test-ui          # Node helper + Chrome 131 UI 套件
cargo xtask benchmark --baseline parity/performance/macos-arm64.json --json
```

本地完整门禁与 CI 同源。发布前需要同时通过三平台构建、签名/公证审计与
`docs/release/v1.0-smoke-checklist.md`。

## CI 与发布

| 工作流 | 行为 |
| --- | --- |
| `.github/workflows/test.yml` | tag/version 校验、GitHub 分支约束、Rust/UI/Chrome/契约门禁 |
| `.github/workflows/build-macos.yml` | macOS arm64 App、内置 CLI、签名/公证、DMG 与 ZIP |
| `.github/workflows/build-windows.yml` | Windows x64 NSIS/MSI、内置 CLI、Authenticode |
| `.github/workflows/build-linux.yml` | Linux x64 deb/rpm/AppImage、内置 CLI、包结构审计 |
| `.github/workflows/release.yml` | 三平台产物汇总、校验、生成草稿 Release |

GitHub 远端只保留 `master` 分支；开发分支不推送。公开 Release 必须使用三平台同一
tag commit 的签名产物，先创建 draft，完成真实安装冒烟后再由授权操作解除草稿。

## 文档

- [文档索引](docs/README.md)
- [v1.0 Rust 切换说明](docs/release/v1.0-rust-cutover.md)
- [v1.0 三平台冒烟清单](docs/release/v1.0-smoke-checklist.md)
- [产品需求文档](docs/product/PRD-产品需求文档.md)
- [设计文档](docs/DESIGN.md)
- [安全策略](SECURITY.md)
- [贡献指南](CONTRIBUTING.md)
- [故障排查](docs/TROUBLESHOOTING.md)
