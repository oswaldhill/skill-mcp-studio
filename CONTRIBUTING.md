# 贡献指南

感谢你对 skill-mcp-studio 的关注。本文说明如何搭建开发环境、运行测试、提交代码。

## 环境要求

- **Python ≥ 3.11**（运行时依赖 `PyYAML` 与 `certifi`）
- **Rust ≥ 1.77** + **Tauri v2**（仅桌面 App 构建需要）
- **Node.js**（渲染护栏测试需要；缺失时相关用例会静默跳过，见「运行测试」）
- **npm**（仅构建 Tauri 壳的 tauri-cli 需要）

## 开发环境

```bash
git clone <repo> && cd skill-mcp-studio
scripts/install-hooks.sh        # 启用提交门禁，见下节（只需一次）

# 推荐：项目内 venv（解释器固定为 3.11，不污染系统、不依赖 PATH 顺序）
python3.11 -m venv .venv
.venv/bin/python -m pip install -e .
.venv/bin/skill-mcp-studio --version

# 或：用已确认的解释器从源码直接运行
python3.11 scan.py --help
python3.11 scan.py --full          # 只读审计
```

> **macOS 注意**：`/usr/bin/python3` 是 Apple **Command Line Tools 自带**的 3.9.6，
> 与本项目要求的 Python ≥ 3.11 不符。它随 CLT 一起分发（和 `git`、`clang` 同一个包），
> **无法单独卸载**，也不应手动删除 —— 请让它不要在 PATH 里胜出即可：
> Homebrew 的 `python@3.11` 把**不带版本号**的 `python3` 放在
> `/opt/homebrew/opt/python@3.11/libexec/bin`（而不是 `.../python@3.11/bin`，
> 后者只有 `python3.11`），PATH 需要指向 `libexec/bin` 才能让 `python3` 是 3.11。

### 启用提交门禁（clone 后必做一次）

仓库自带一个 `pre-push` 门禁：**默认拦截**推送到 GitHub 的请求，只有显式设置
`GITHUB_PUSH_ALLOW=1` 时才放行。

`.git/hooks/` 不随仓库提交，所以门禁脚本放在 `scripts/git-hooks/`，并用
`core.hooksPath` 让 git 直接从仓库内加载：

```bash
scripts/install-hooks.sh
```

该脚本会设置 `core.hooksPath=scripts/git-hooks` 并补上可执行位。

> **不执行这一步，门禁不会生效，而且不会有任何提示。**
> 新克隆的仓库、换机器、或 `.git` 目录被重建后，都需要重新执行一次。

放行某次推送（仅在确实需要提交 GitHub 时）：

```bash
GITHUB_PUSH_ALLOW=1 git push github master
```

GitHub 远端只允许 `master` 分支，pre-push 钩子会拒绝创建或更新任何其他分支，
也会拒绝在额外分支尚未清理时推送。

### 远端的既定形状（不要破坏）

本仓库同时推两个远端，职责不同：

| 远端 | 分支 | 用途 |
|---|---|---|
| `origin`（codeup） | `master` + `develop` | 日常开发与发布 |
| `github` | **只有 `master`** | 发布镜像，**任何额外分支都违规** |

- **GitHub 上只允许 `master`。** 历史清理时明确只保留 master；`develop`、
  `dependabot/*`、`feature/*` 等任何额外分支都会在本地 pre-push、
  `tests/test_remote_branch_consistency.py` 与 CI 的 `remote-branch-shape`
  job 上报红。也可单独运行只读检查：

  ```bash
  python3 scripts/check_github_branch_policy.py --remote github
  ```

- **Dependabot 不再自动建分支。** 默认分支不保留 `.github/dependabot.yml`，
  依赖升级由人工在 `master` 上完成。

- **GitHub 允许落后**（它是镜像）。想知道差多少，跑只读检查：

  ```bash
  python3 scripts/check_remote_drift.py          # 报告漂移，落后不算失败
  python3 scripts/check_remote_drift.py --strict # 发版前用：落后也判失败
  ```

- **不许分叉。** 若 GitHub 与 codeup 的同名分支各有对方没有的提交，
  脚本与测试都会失败，需要人工 merge 或 reset 后再推。

## 运行测试

测试使用标准库 `unittest`，无需额外安装 pytest。**请使用与 CI 完全一致的命令**：

```bash
python3 -m unittest discover -s tests -p 'test_*.py'
```

> **不要加 `-t .`**：`tests/` 目录不含 `__init__.py`，一旦指定顶层目录，`discover` 会直接抛
> `ImportError: Start directory is not importable`。省略 `-t`（顶层目录默认即 `tests/`）才能正常收集，
> 这也正是 CI 的用法。

### 必须让 `node` 在 PATH 上

约 35 个「渲染护栏」用例依赖 `node`。找不到 `node` 时它们会 **skip 而不是 failed**，
于是会出现「本地全绿、CI 变红」的假象。跑完请核对汇总行：

- 双远端本地环境（`origin` + `github`）等价基线 → `OK (skipped=4)`
- 仅单远端 CI 形态的跳过基线由 `scripts/ci_parity.sh` 按环境维护（当前为 10）
- 若 skipped 数明显偏大 → `node` 多半不在 PATH。Homebrew 安装的 node 位于
  `/opt/homebrew/bin`，该前缀常不在非登录 shell 的 PATH 中：

```bash
export PATH="/opt/homebrew/bin:$PATH"
node --version
python3 -m unittest discover -s tests -p 'test_*.py'
```

更省事的方式是直接跑一键脚本，它会自动补齐前置条件（含解释器版本与 node）
并与 CI 基线对照：

```bash
scripts/ci_parity.sh
```

## 构建桌面 App（macOS）

```bash
cd src-tauri
cargo tauri build              # 产出 target/release/bundle/macos/skill-mcp-studio.app
```

详细步骤见 [`src-tauri/BUILD.md`](src-tauri/BUILD.md)。

### 磁盘占用：`src-tauri/target/` 会长到 ~10 GB

实测（2026-11-29）：`target/` **9.8 GB**，而源码本体仅约 13 MB。

| 子目录 | 体积 | 说明 |
|---|---|---|
| `target/debug` | 7.0 GB | `cargo build`（非 `--release`）的调试产物 |
| `target/release` | 2.2 GB | `cargo tauri build` 的发布产物 |
| `target/aarch64-apple-darwin` | 682 MB | 交叉编译目标缓存 |

它已在 `.gitignore` 里（不会进版本库），只占本机磁盘。需要回收时：

```bash
cargo clean --manifest-path src-tauri/Cargo.toml   # 全清，下次构建会重新编译（约 30 秒起）
rm -rf src-tauri/target/debug                      # 只清调试产物，保留已构建的 App
```

> 只跑 `cargo tauri build`（不带 `--debug`）时，`target/debug` 的 7 GB 是历史遗留 ——
> 它来自早前某次 `cargo build` / `cargo test`。清掉不影响 App 构建产物。

> ⚠️ **构建前必须跑 `scripts/bump_version.py`** —— 包括只是本地验证用的构建。
>
> `version.json` 是版本单一真源，bump 会同步 11 处（`tauri.conf.json` /
> `Cargo.toml` / `Cargo.lock` / `pyproject.toml` / README 徽章 / 架构图 /
> CHANGELOG 链接块等）。两条规则：
>
> - `version`：按提交类型推断（`feat` → minor，`fix` → patch，破坏性 → major）；
> - `build`：**每次构建必增**，monotonic 永不回落。
>
> ```bash
> scripts/bump_version.py --dry-run   # 先看会升成什么
> scripts/bump_version.py             # 按 git 提交类型自动推断并落盘
> ```
>
> 为什么「本地验证构建也算」：`build` 号的意义是**区分产物**。同一个 build 号
> 对应多份不同二进制时，它就不再能回答「这台机器上装的是哪一份」。
> 2026-11-16 实际发生过一次：`build 218` 被用于三份产物（0.48.1 发版、iCloud
> 功能验证、卡片合并验证），事后只能靠 commit 时间倒推。

### 改 GUI 不必重建：开发态热加载

生产构建会把 `gui/` 整体嵌入二进制（`tauri.conf.json` 的 `frontendDist`），
所以默认情况下改一行 `dashboard.html` 都要重新 build + 重装。

开发时可以设 `SMS_GUI_DEV=1`：桌面壳启动后在 `127.0.0.1` 的随机端口起一个**只读**
静态服务，并把主窗口导航到 `http://127.0.0.1:<port>/dashboard.html`（源树里的那份），
于是改完只需在窗口里刷新（macOS 上 `Cmd+R`）。

```bash
cd src-tauri
SMS_GUI_DEV=1 cargo tauri dev
```

- 不设该变量时完全走原有嵌入资源路径，**生产行为不变**。
- **为什么不用 `file://`**：`file://` 页面的 `Origin` 是 `null`，Tauri 2 的 IPC 校验
  要求 Origin 是合法 URL，所有 `invoke` 都会被拒（界面报「Origin header is not a
  valid URL」），表现为「能看见页面、看不见数据」。改用回环 HTTP 后 Origin 合法，
  IPC 恢复正常。实现见 `src-tauri/src/dev_server.rs`。
- **为什么还要改 ACL**：回环地址属 **remote** 上下文，自定义命令默认不可见。
  命令须在 `src-tauri/build.rs` 里用 `AppManifest::commands` 登记，并在
  `src-tauri/capabilities/default.json` 中以 `allow-<command>` 引用（连字符形式），
  同时用 `remote.urls` 放行回环地址。三者缺一，命令会被拒。
- 异常（未找到窗口 / 静态服务启动失败 / 地址解析失败 / 导航失败）都会在 stderr
  打印 `[SMS_GUI_DEV]` 前缀的告警并回退嵌入资源，便于排查。
- 服务仅绑定回环、只服务 `gui/` 目录下的文件、拒绝路径穿越、只响应 GET/HEAD。
- 这是「直读磁盘」，不是文件监听：改完仍需手动刷新一次，但无需重新编译。


## 发布新版本

发布流程已固化为 `scripts/release.sh`。**不要手敲那一串步骤** ——
它把顺序与前置校验写死，让「漏一步」在本地就暴露，而不是等 release workflow
触发后才发现。

```bash
scripts/release.sh --bump minor                      # 预演：跑校验 + bump 预览，不改任何东西
scripts/release.sh --bump minor --apply             # 执行本地部分（bump + 提交）
scripts/release.sh --bump minor --apply --tag       # 额外打 tag
scripts/release.sh --bump minor --apply --tag --push  # 额外推送
```

三条设计约束，知道了才不会误用：

- **默认预演**：发布不可逆（tag 与远端历史），必须显式 `--apply` 才动手。
- **默认不推送**：本仓库有「未经允许不得 push」的门禁 hook（P0-6），
  脚本不绕过它；`--push` 是显式授权，且推送前会再确认一次。
- **CHANGELOG 正文不自动生成**：脚本只校验「新版本段落存在且非空」，
  缺失就停下让你去写 —— 变更内容需要人写，不该编。

与 CI 的关系：CI 的 `tag-version-consistency` job 会在 tag 与 `version.json`
不一致时**事后**拦下；本脚本做的是**事前**同源校验（要打的 tag 必须等于
`version.json` 里的 version）。两者构成双保险，不是重复。

## 项目结构

- `scan.py` — CLI 入口
- `core/` — 领域逻辑（扁平顶层模块）
- `gui/dashboard.html` — 前端管理台（单文件静态页）
- `src-tauri/` — Tauri 桌面壳
- `scripts/git-hooks/` — 随仓库分发的 git hooks（用 `scripts/install-hooks.sh` 启用）
- `docs/` — 产品 / 设计 / 决策 / 评审文档（见 [`docs/README.md`](docs/README.md)）

## 提交规范

- 提交信息采用 Conventional Commits 风格：`fix:` / `feat:` / `docs:` / `refactor:` /
  `chore:` / `test:`。
- 一个提交只做一件事，避免混合无关改动。
- 涉及写操作的代码路径必须遵循既有的「备份 → 原子写 → 校验 → 回滚」安全链范式。

## 提交 PR 前检查

1. `scripts/ci_parity.sh` 通过（等价于 CI 的
   `python3 -m unittest discover -s tests -p 'test_*.py'`，并会核对 skipped 数）；
2. 若改动影响 GUI/CLI 结论，运行 `scripts/verify_gui_consistency.sh` 保证一致性；
3. 不向仓库提交个人拓扑 / 真实端点 / 密钥，并通过 `scripts/check_privacy_leaks.py`
   隐私门禁（保持 `config.yaml` 通用化、个人端点放仓库外；历史清理不在此门禁范围内）。

## 上报问题

- Bug / 功能请求 → 新建 [Issue](https://github.com/oswaldhill/skill-mcp-studio/issues)
- 安全漏洞 → 按 [`SECURITY.md`](SECURITY.md) 非公开上报
