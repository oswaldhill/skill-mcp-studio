# 贡献指南

感谢你对 Skill MCP Studio 的关注。v1.0 起，桌面后端、领域引擎、共享编排、CLI 与
构建工具全部使用 Rust；WebView 继续使用 HTML、CSS 和 JavaScript。

## 环境要求

- Rust 1.98.1（MSRV 1.90），包含 `rustfmt` 与 `clippy`
- Node 20
- Chrome for Testing 131.0.6778.204（UI 套件固定版本，缺失或版本不符直接失败）
- Tauri CLI 2.12.2（桌面 App 构建）
- 功能运行期外部工具：`git >= 2.30.0`、`npx skills@1.12.1`、`pnpm >= 8.0.0`

发布物不包含 Python 运行时、旧打包器或旧扫描脚本。开发期也不要重新引入它们。

## 开发环境

```bash
git clone <repo> && cd skill-mcp-studio
scripts/install-hooks.sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo xtask prepare
cargo xtask verify
```

`cargo xtask prepare` 会生成 `gui/dist/` 并构建、暂存 `skill-mcp-studio-cli`。
任何编译 `src-tauri` 的命令都应先运行它。

## 仓库与远端约束

| 远端 | 允许分支 | 说明 |
| --- | --- | --- |
| `origin`（Codeup） | `master`、`develop` | 主开发与镜像源 |
| `github` | 仅 `master` | 公开发布镜像；禁止推送开发分支 |

GitHub 只允许 `master` 分支与发布 tag。`scripts/git-hooks/pre-push` 会执行：

1. GitHub 推送需显式设置 `GITHUB_PUSH_ALLOW=1`；
2. `cargo xtask branch-policy` 校验目标引用；
3. `cargo xtask verify` 执行离线契约、隐私、文档与无旧运行时门禁；
4. `cargo xtask ci` 执行格式、Clippy、Rust 测试、UI/Chrome 与 skip 基线门禁。

远端漂移检查：

```bash
cargo xtask verify-remote --strict --json
```

## 运行测试

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask parity
cargo xtask verify --json
cargo xtask test-ui
cargo xtask ci
```

`cargo xtask ci` 会解析 Rust/Node/Chrome 的 skip 计数并与
`parity/skip_baselines/<platform>.json` 精确比较；缺失或增长均失败，临时豁免只能通过
带过期时间的 `SMS_SKIP_WAIVER_JSON` 提供。

## 构建桌面 App

```bash
cargo xtask prepare
cargo xtask dev
cargo tauri build --target aarch64-apple-darwin
```

`cargo xtask dev` 会先构建前端，再强制加载 `src-tauri/tauri.dev.conf.json` 的开发
capability；调用方不能覆盖 `--config`。

详细步骤见 [`src-tauri/BUILD.md`](src-tauri/BUILD.md)。

## 版本与发布

```bash
cargo xtask bump-version --bump patch --dry-run
cargo xtask bump-version --bump patch
cargo xtask sync-readme-stats --check
cargo xtask release-notes --tag v1.0.0
```

公开版本通过 `.github/workflows/build-*.yml` 与 `release.yml` 生成 draft Release。
发布资产必须来自同一 tag commit，三平台签名/公证/审计通过后再由明确授权解除草稿。
脚本与 Agent 不自动 commit、push、打 tag 或发布。

## 项目结构

- `crates/sms-*`：Rust 领域库与共享引擎
- `crates/sms-cli/`：`skill-mcp-studio-cli` 与兼容别名 `scan`
- `src-tauri/`：Tauri 桌面壳与 167 个类型化命令
- `gui/`：管理台源文件与构建产物
- `xtask/`：构建、契约、隐私、发布、性能门禁
- `parity/`、`fixtures/`：长期回归契约与黄金夹具
- `ui-tests/`：Node helper 与 Chrome 131 交互测试
- `docs/`：产品、设计、决策与历史归档

## 提交规范

- 提交信息使用 Conventional Commits：`fix:`、`feat:`、`docs:`、`refactor:`、
  `chore:`、`test:`。
- 一个提交只做一件事。
- 写操作遵循“备份 → 原子写 → 校验 → 回滚”安全链。
- 不在仓库内提交真实端点、个人路径、密钥或私有域名；提交前运行
  `cargo xtask privacy`。

## 提交 PR 前

1. `cargo xtask verify` 与 `cargo xtask ci` 通过；
2. 涉及 GUI 时运行 `cargo xtask test-ui`；
3. 涉及契约/映射时运行 `cargo xtask parity`；
4. 不提交个人拓扑、真实凭据或历史重写产物。
