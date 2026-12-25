# 桌面 App 构建与调试

v1.0 的桌面 App 由 Rust workspace 与 Tauri 2 构建。WebView 继续使用
`gui/dashboard.html`、`gui/popover.html` 与生成的 `gui/dist/`；后端、领域引擎与 CLI
全部为 Rust。

## 前置工具

| 工具 | 版本 | 说明 |
| --- | --- | --- |
| Rust | 1.98.1（MSRV 1.90） | `rustup` 安装，包含 `rustfmt` 与 `clippy` |
| Node | 20 | 前端构建与 UI 测试 |
| Tauri CLI | 2.12.2 | `@tauri-apps/cli` 或 `cargo tauri` |
| Chrome for Testing | 131.0.6778.204 | UI 套件固定版本 |
| Git | >= 2.30.0 | 功能运行期外部工具 |
| pnpm | >= 8.0.0 | DSH 插件管理，始终使用 `--ignore-scripts` |

## 快速构建

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo xtask prepare
cargo tauri build --target aarch64-apple-darwin
```

`cargo xtask prepare` 执行两步：

1. `cargo xtask build-gui`：从 `gui/dashboard.html` 生成 `gui/dist/dashboard.html` 与
   `gui/dist/app.js`；
2. `cargo xtask stage-cli`：构建 `sms-cli`，把 `skill-mcp-studio-cli` 复制到
   `src-tauri/binaries/` 与 `dist/`。

编译 `src-tauri` 之前必须先运行 `cargo xtask prepare`，否则 `tauri-build` 会因缺少
内置 CLI 资源而失败。

## 开发模式

```bash
cargo xtask dev
cargo xtask dev -- --no-watch
```

`cargo xtask dev` 先构建前端，再自动注入 `src-tauri/tauri.dev.conf.json` 启动 Tauri。
该配置加载 `default` 与 `dev-remote` 两个 capability；`dev-remote` 只允许
`http://127.0.0.1:*` 与 `http://localhost:*`。调用方自行传 `--config` 会被拒绝。

开发服务器只绑定回环地址、只服务 `gui/` 目录、拒绝路径穿越，并仅响应 GET/HEAD。

## 前端产物与测试

```bash
cargo xtask build-gui --check
cargo xtask test-ui
node --test ui-tests/gui_helpers.test.mjs
```

`cargo xtask test-ui` 使用 `ui-tests/lib/chrome.mjs` 启动固定版本 Chrome，强制
`--use-mock-keychain`、临时 `--user-data-dir`、`--disable-background-networking`、
`--no-first-run` 与 `--disable-sync`。Chrome 缺失或版本不符直接失败，不会静默跳过。

## 后端与命令边界

- `src-tauri/src/app_state.rs` 持有 `AppServices`、`TauriJobManager` 与 AI 会话上下文。
- `src-tauri/src/commands/` 是 167 个类型化命令的薄适配层，业务逻辑全部在
  `crates/sms-engine`。
- `src-tauri/build.rs`、`src-tauri/src/lib.rs`、`capabilities/*.json` 与
  `parity/tauri_commands.json` 由契约测试比对，新增命令必须同步更新。
- `run_cli` 最终只允许固定只读命令；路径、URL、凭据、规则与市场写操作必须走类型化命令。

## 签名、公证与发布

公开 macOS 产物必须使用 Developer ID 签名、公证并装订：

```bash
codesign --verify --deep --strict --verbose=4 skill-mcp-studio.app
spctl --assess --type execute --verbose=4 skill-mcp-studio.app
xcrun stapler validate skill-mcp-studio.app
```

发布流程由 `.github/workflows/build-macos.yml` 与 `release.yml` 完成：

1. 构建并签名主程序、内置 CLI 与独立 CLI；
2. 公证、装订 `.app`；
3. 通过 `cargo xtask release-dmg` 与 `cargo xtask release-zip` 从同一已签名 `.app` 打包；
4. 生成 `SHA256SUMS.macos`；
5. 运行 `cargo xtask audit-artifacts --path <dir> --platform macos-arm64`；
6. 三平台全部通过后由 `release.yml` 生成 draft Release。

CI 同时支持明确的内部自签名路径：`build-macos.yml` 会检查导入证书的 subject 与
issuer，若为自签名证书则跳过 Apple 公证，在临时 runner 中信任该证书并验证
`codesign` 签名与 Authority；`release-status.json` 固定写入 `mode=internal`、
`distribution=internal`、`signing=self-signed`、`notarized=false` 与
`release_eligible=false`。该产物只能进入 draft Release，不得标为已公证或公开可用。

未签名候选只能显式带 `--allow-unsigned-internal` 做内部预检，输出固定
`release_eligible=false`，不能进入公开 Release。

## 冷启动与诊断

```bash
cargo xtask cold-start --app /path/to/skill-mcp-studio.app --timeout 120
skill-mcp-studio-cli --diagnose --format json
```

内置 CLI 会从可执行文件位置推导安装态 `resource_dir`：`<resource_dir>/binaries/` 下的 CLI
回推到 `<resource_dir>`，macOS 主程序 `Contents/MacOS/` 回推到 `Contents/Resources/`。
`--diagnose` 优先读取该资源目录下的 `locale/zh.json`；独立 CLI 没有同级语言包时使用编译期
内嵌语言包，并在 `res.locale` 中注明 `embedded`，不会回退到构建机的源码路径。

冷启动使用隔离的临时 HOME，验证页脚渲染出版本号且不读写真实用户目录。环境不支持
GUI 时返回专用状态，不在普通 CI 中静默跳过。

## 常见问题

### 构建前缺少 CLI 资源

运行 `cargo xtask prepare`，确认 `src-tauri/binaries/skill-mcp-studio-cli` 存在。

### 前端修改未生效

先运行 `cargo xtask build-gui`，确认 `cargo xtask build-gui --check` 通过；安装后仍
显示旧内容时清理 WebKit 缓存，见 `docs/TROUBLESHOOTING.md`。

### Windows MSI 安装报 Error 1925

WiX MSI 是机器级安装，需要管理员权限并经 UAC 确认；`Error 1925` 是权限不足的
预期边界，不应绕过 UAC。请在管理员终端中安装 MSI，或改用 NSIS `.exe` 的
per-user 安装包。NSIS 与 MSI 的权限口径不同，不能把 MSI 的权限错误当作普通
用户安装失败。

### 签名或公证失败

确认钥匙串中的证书名与 CI secrets 一致，并检查 `APPLE_CERTIFICATE`、
`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、
`APPLE_PASSWORD` 与 `APPLE_TEAM_ID`。详见 `docs/CODE-SIGNING-HANDOFF.md`。
