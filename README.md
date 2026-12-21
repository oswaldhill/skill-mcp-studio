# Skill MCP Studio

<p align="center">
  <img src="https://img.shields.io/badge/version-v0.60.0-blue" alt="version">
  <img src="https://img.shields.io/badge/build-247-lightgrey" alt="build">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="license">
  <img src="https://img.shields.io/badge/python-%3E%3D3.11-3776AB" alt="python">
  <img src="https://img.shields.io/github/actions/workflow/status/oswaldhill/skill-mcp-studio/build-macos.yml?branch=master&label=CI%20(macOS)" alt="CI">
  <img src="https://img.shields.io/github/v/release/oswaldhill/skill-mcp-studio?label=release" alt="release">
</p>

**Skill MCP Studio** 是一套本地多客户端 **Skill / MCP 合规审计与修复工具**，由一个
Python 审计 CLI、一个纯前端 <!--stats:gui-pages-sidebar-->7<!--/stats--> 页管理台（Tauri 桌面壳，另 <!--stats:gui-pages-total-->8<!--/stats--> 个页面容器）和 <!--stats:core-modules-->85<!--/stats--> 个领域模块组成。

它回答**三类合规问题**，并把这三类结论之外的东西也做成可查的能力：

1. **IDE / Agent** → 本机装了哪些客户端（声明 + 自动发现 + 手动三来源），配置是否
   正确（App / CLI / 配置文件三态证据）；
2. **Skills** → 统一目录里有哪些技能，各客户端的 Skills 目录是「统一目录」还是
   独立目录，能否**一键合并**（对齐到共享仓库 symlink）；
3. **MCP** → 本机有哪些 MCP（手动指定 + 自动识别），各客户端挂了哪些，支不支持
   多 endpoint（端点库 + 每客户端多挂载 + 逐端点探活与能力验证）。

在此之上还有三块**横切能力**（对应管理台的另外几页）：

4. **变更追踪** → 后台巡检快照 diff（3 个维度），变更可接受 / 忽略，忽略清单幂等；
5. **DSH 插件** → DeepSeek Harness 各 profile 的插件清单、`enabled` / `installed` /
   `broken` 三态与 patch 层结构（只读，明文密钥绝不回显）；
6. **通用配置** → 统一技能目录、MCP 端点库、自动发现、备份与恢复（iCloud 完整备份 +
   脱敏导入导出）、WebDAV 跨设备同步、版本信息。

每条判断独立报告，互不混为一谈：

> **MCP 配置 ≠ 连通性 ≠ 技能启停一致性 ≠ DSH 插件启用状态**。

---

## 特性一览

- **三源客户端**：`config.yaml` 声明 · 自动发现 · 手动添加（`discovered_tools.yaml`）。
- **三态安装判定**：`installed`（有 App/CLI）/ `config_only`（仅配置）/ `none`（幽灵
  条目自动过滤，不进管理/审计）。
- **统一 Skills 仓库**：`unified_skills_dir` 聚合所有技能，逐客户端对齐 symlink，
  一键合并带 dry-run 预览、备份、原子写、校验、回滚。
- **endpoint profile 抽象**：端点库 CRUD + 每客户端多挂载 + 逐端点活体探活
  （`initialize` + `tools/list` + 能力组验证），个人真实端点隔离在仓库外。
- **按需加载与启停（L5）**：每「客户端 × 技能」三态启停矩阵、漂移审计、回滚幂等。
- **技能版本与市场**：`SKILL.md` 版本展示、**五态**更新检查（有更新 / 最新 / 未知 /
  登记失效 / 仓库待同步）、按 `owner/repo` 搜索安装与升级，升级前自动备份、可回滚。
- **使用画像**：`load` / `browse` / `edit` / `last_used` / `never_used` 四类行为统计，
  用于回答「哪些技能长期没被用过」。
- **Git 技能源**：把「一个 Git 目录」作为技能来源登记（可来自远端 clone，也可以是本地已有
  仓库，登记后是同一类对象）；递归发现技能、检查领先/落后、安全拉取（默认仅快进）、推送。
- **变更追踪**：后台巡检快照 diff（3 维度），变更可接受/忽略，忽略清单幂等。
- **DSH 插件（只读）**：各 profile 的 cordis bundle 清单与载入顺序、三态判定、
  patch 层结构统计；`cordis.patch.yml` 的明文密钥**绝不回显**。
- **DeepSeek Harness ACP 配置纳管**：MCP 主写入目标为
  `~/.dsh/profiles/acp/cordis.patch.yml`，其他 profile 与旧 `~/.dsh/mcp.json`
  作为只读候选参与检查；Cordis 写入保持幂等，并保留注释、`!!js` 与无关配置。
- **打包态数据隔离**：打包版将日志、状态、缓存、备份和 WebDAV 数据写入
  `~/.local/share/skill-mcp-studio`，不再修改已签名 App 包体；源码运行继续使用
  仓库内 `data/`。
- **AI 顾问**：推荐与整理共用一页，结合本机技能、MCP、DSH 等快照生成建议；
  支持流式对话和经确认的本地工具调用，默认关闭「允许动手」。
- **配置搬运与备份**：本地 + iCloud 导入导出（脱敏，用于换机与分享）；iCloud
  **完整备份**（含密钥、按时间戳版本化、默认只留最新 1 份，`--keep N` 可保留多份
  供逐版本恢复）；WebDAV 跨设备同步（只搬 3 个个人配置文件，冲突留档不自动合并）。
- **一致性 gate**：GUI 结论与 CLI 结论可脚本化交叉验证。

---

## 架构

![Skill MCP Studio 架构](skill-mcp-studio-architecture.svg)

```
scan.py                  CLI 入口（多阶段主流程 + 各子命令早返回）
├── core/                Python 领域逻辑（<!--stats:core-modules-->85<!--/stats--> 模块）
│   ├── checker/fixer          Skills 检查与修复（symlink 对齐）
│   ├── mcp_checker/mcp_fixer/mcp_probe   MCP 配置检查、修复、活体探测
│   ├── combined_checker       每客户端综合审计（Skills + MCP）
│   ├── profile_loader         endpoint profile 加载与三来源合并
│   ├── management_snapshot     管理台快照（IDE/Skills/MCP 三面板）
│   ├── endpoint_library/store  端点库 CRUD 与持久化
│   ├── skill_state/toggle/auditor/migrator   启停三态 + 迁移
│   └── ...                     scanner/reporter/change_tracker/git_sync 等
├── gui/dashboard.html   管理台**源文件**（单文件：内联 CSS + 内联 JS）
└── src-tauri/           Tauri v2 桌面壳（frontendDist=../gui/dist，cargo tauri build → .app）
```

**构建期拆分**：`scripts/build_gui.py` 在打包前把 `gui/dashboard.html` 拆成发布产物
`gui/dist/dashboard.html`（不含内联脚本，改为 `<script src="app.js" defer>`）+ 
`gui/dist/app.js`（原内联脚本全文）。`tauri.conf.json` 的 `beforeBuildCommand` 会先跑它，
所以 `gui/dist/` 是构建产物、不入库（`.gitignore` 已排除）。源文件之所以保持单文件，是
因为 20 余个测试直接读它并正则抽函数体，拆到仓库内会一次性打掉上百条断言。

前端通过 `run_audit`（只读快照）与 `run_cli`（管理/写命令透传）两个桥接函数消费 CLI；
通用配置（统一目录、端点库）与业务动作分离，通用层在「设置」页、业务层在对应管理页。
写操作统一走「备份 → 原子写 → 校验 → 回滚」安全链。

### 仓库结构

```
skill-mcp-studio/
├── scan.py                    CLI 入口（多阶段主流程 + 各子命令早返回）
├── core/                      Python 领域逻辑（<!--stats:core-modules-->85<!--/stats--> 模块）
├── gui/                       管理台前端（源文件单文件；dist/ 为构建产物）
├── src-tauri/                 Tauri v2 桌面壳（cargo tauri build → .app）
├── scripts/                   构建 / 校验 / 网关辅助脚本
├── tests/                     单元测试（unittest，共 <!--stats:test-files-->176<!--/stats--> 个文件）
├── docs/                      产品 / 设计 / 决策 / 评审文档（分类归档）
│   ├── product/               产品需求 · 定位 · 形态
│   ├── design/                阶段一~五设计 · 跨平台矩阵
│   ├── decisions/             决策记录 · 立项评估
│   └── reviews/               评审报告
├── config.yaml                主干注册表（tools / mcp_tools / profiles 占位）
├── version.json               版本号与构建号
├── README.md / LICENSE / CONTRIBUTING.md / CHANGELOG.md / SECURITY.md
└── pyproject.toml / setup.py  打包配置（pipx install .）
```

---

## 安装（单命令）

```bash
pipx install .
# 或从源码直接运行（无需安装）
pipx run --spec . skill-mcp-studio --version 2>/dev/null || python3 scan.py --help
```

> 运行时依赖为 `PyYAML` 与 `certifi`。安装后得到控制台命令 `skill-mcp-studio`
> （等价于 `python3 scan.py`）。

---

## 快速开始

### 1. 最小配置 `config.yaml`

```yaml
schema_version: 1
active_profile: my-mcp
profile_sources: []
profiles:
  my-mcp:
    name: my-mcp
    url: https://example.internal/mcp
    transport: streamable-http
    url_policy: strict
    required_capabilities: {}   # 空 = 只验证 initialize + tools/list
```

`mcp_tools` / `tools` / `auto_discover` 是客户端侧注册表，可先留空或按需补充。

### 2. 查看可用 profile 并选定

```bash
skill-mcp-studio --list-profiles
skill-mcp-studio --profile my-mcp --skills --mcp
```

### 3. 首次只读审计（活体探测 + 报告）

```bash
skill-mcp-studio --profile my-mcp --skills --mcp --probe-mcp --report
```

无参数执行是 **只读** 的；`--full` = 全部只读检查 + 报告，**绝不隐含** git pull /
cleanup / commit / push / 修复。

---

## 常用命令速查

> 下表是**按主题分组的常用项**，不是全量清单。完整参数（当前 <!--stats:cli-options-->230<!--/stats--> 个）见
> `python3 scan.py --help`；每个参数的权威说明以 argparse 的 help 文本与代码为准。

**只读审计**

```text
--skills / --mcp               分项只读检查
--probe-mcp                    执行 MCP initialize + tools/list
--full                         全部只读检查 + 端点探测 + 报告
--scan-only                    仅基础扫描 + 路径验证 + 变更追踪
```

**修复（写操作，均支持 --dry-run）**

```text
--fix-skills       修复 Skills 路径 —— 各客户端目录统一对齐 symlink（带备份回滚）
--fix-mcp          写入统一 Hermes MCP 配置（带备份）
--setup-all        一键设置并检查所有已安装 IDE/Agent 的 Skills + 统一 MCP
--remove-legacy-mcp  备份并移除旧 Hermes/legacy MCP 条目
--set-unified-dir PATH   写入 unified_skills_dir
```

**设置（通用配置）**

```text
--get-setting KEY                         只读：读取 config.yaml 的 settings 键
--set-setting KEY=VALUE                   写入 settings 键（备份→原子写→校验→回滚）
--set-active-profile KEY                  切换活动端点（写 overlay，早返回不跑审计）
--set-auto-discover enabled=true|false    开关自动发现（写 overlay）
```

**配置导入 / 导出（v0.30.0）**

```text
--export-config PATH|icloud               导出配置为单 JSON（端点密钥自动脱敏；icloud 别名仅 macOS）
--import-config PATH|icloud               合并导入（导入值优先、不删除本地项；导入前自动备份）
--skip-discovered                         配合 --export-config：省略自动发现清单
```

**iCloud 完整备份（v0.49.0，macOS）**

与上面「脱敏导出」语义相反：备份用于**完整恢复**，含明文密钥（文件权限 `0600`，
请勿分享），版本化存于 iCloud Drive 的 `skill-mcp-studio/backups/`。

```text
--icloud-backup                           立即备份（config.yaml + data/ 下的 overlay、
                                          discovered、Git/市场源、github_token）
--icloud-backup-status                    只读：最新备份状态（时间 / 体积 / 是否可用）
--list-icloud-backups                     只读：列出全部备份版本
--restore-icloud-backup <ID|PATH>         按版本恢复（只写白名单文件，写前逐文件生成 .bak-<ts>）
--prune-icloud-backups [--keep N]         清理旧备份（默认保留最近 1 份）
```

**endpoint profile 与能力组**

```text
--profile NAME / --list-profiles
--all-profiles --format csv|json|md|table   跨 profile 汇总
```

**按需加载与启停（L5）**

```text
--list-skill-states [--client C]      只读：各客户端技能启停矩阵
--audit-skill-states                  只读：跨客户端启停一致性审计
--enable-skill SKILL [--client C]     启用某技能
--disable-skill SKILL [--client C]    禁用某技能
--migrate-skill-links [--client C]    root 形态 → 逐技能 symlink 迁移
--strict-skill-state                  把启停一致性纳入 result_ok
```

**端点库 / 管理台（阶段五）**

```text
--list-endpoints / --add-endpoint KEY / --remove-endpoint KEY / --update-endpoint KEY
--endpoint-auth-mode token|env|keychain|file   端点凭据来源（默认 token=明文）
--endpoint-auth-env VAR / --endpoint-auth-keychain SERVICE / --endpoint-auth-file PATH
                                    引用型来源的变量名 / 钥匙串服务名 / 文件路径
--auth-secret-status KEY|all [--check-credential]   凭据来源与可用性（脱敏，默认不读内容）
--set-auth-secret KEY [--endpoint-auth-token VALUE]  把凭据写进来源（keychain/file；空值=移除）
--test-endpoint KEY                 探测某端点（initialize + tools/list）
--attach-endpoints KEY,... --client C   设置客户端 mcp_attach
--list-mcp-inventory                逐客户端 MCP 条目分类（attached/legacy/unmanaged）
--remove-mcp-entry KEY[,KEY...] --client C   删除指定 MCP 条目（含未纳管；高风险需 --force-high-risk）
--remove-mcp-class attached|legacy|unmanaged --client C   按分类批量清理（默认跳过高风险，需 --include-high-risk 才纳入）
--list-config-backups --client C    只读列出该客户端配置的历史备份（<配置文件名>.bak-<时间戳>）
--restore-config-backup PATH --client C   用指定备份还原该客户端配置（整文件覆盖，还原前自动再备份当前）
--management --format json          管理台管理快照（GUI 数据源）
--version                           输出版本 JSON
```

以上 6 个新参数（`--remove-mcp-entry` / `--remove-mcp-class` / `--force-high-risk` /
`--include-high-risk` / `--list-config-backups` / `--restore-config-backup`）：

- **`--client` 要求**：全部需要配合 `--client <客户端名>`，缺失即报错退出（码 2）。
  `--force-high-risk` / `--include-high-risk` 是修饰 flag，不单独使用。
- **`--dry-run` 支持**：`--remove-mcp-entry` / `--remove-mcp-class` /
  `--restore-config-backup` 均支持 `--dry-run`（只算不写）；
  `--list-config-backups` 本身只读。
- **`--format json` 支持**：全部支持，stdout 为纯 JSON 结构
  （`status` / `message` / `path` / `backup` / `removed` / `skipped_high_risk` /
  `attach_updated`），GUI 据此判定结果而非做字符串匹配。
- **高风险门**：疑似客户端自带（命令落在该客户端 app bundle 内、或条目名与客户端同名）
  的条目默认**拒绝删除**并返回 `status=refused`、退出码 `2`；确需删除必须显式加
  `--force-high-risk`（单条）或 `--include-high-risk`（批量）。
- **回滚**：写操作都先落一份 `<配置文件名>.bak-<时间戳>` 备份；
  还原是**整文件覆盖**（该配置文件的全部后续改动都会回退，不只是 MCP 段落）。
- **删除 `attached` 条目会同步摘除挂载声明**；若摘除后声明将变空则整体拒绝
  （本项目语义中「空声明」==「挂载全部端点」）。

**客户端发现与生命周期**

```text
--add-client NAME --client-skills-path P [--client-type T]   手动添加客户端
--add-defaults                     一键默认添加所有主流 IDE/Agent
--remove-client NAME               移除客户端（停用 + 条目 + 残留 + 链接）
--cleanup-config [--client C]      清理 config_only 残留配置文件
--discover                         启用自动发现新工具
```

**skill 级文件操作（均支持 --dry-run）**

```text
--backup-skill SKILL / --export-skill SKILL
--rename-skill SKILL --new-name N --new-description D
--delete-skill SKILL   软删除（先备份再移入 _trash/）
```

**DSH 插件（v0.31.4，管理台「DSH 插件」页的数据出口）**

```text
--dsh-plugins --format json               只读：扫 ~/.dsh/profiles/*，输出各 profile 的
                                          插件清单（enabled / installed / broken 三态不合并）
--dsh-home PATH                           指定 DSH 配置根（默认 ~/.dsh），便于测试与多实例
```

**技能市场与版本（v0.31.0–v0.31.3）**

```text
--market sources|list|search|check        市场源 / 列表 / 搜索 / 只读更新检查
--market-install PKG [--yes]              安装技能包（带备份）
--market-install URL --market-skills NAMES 从 GitHub 仓库安装（NAMES 逗号分隔，`*` 为全部）
--market-preview URL                      只读：执行 add -l 并解析出技能清单（可勾选）
--market-upgrade NAME [--yes]             升级已装技能
--list-market-sources                     只读：列出市场源
--set-market-source ID [KEY=VALUE ...]    新增/修改市场源
--remove-market-source ID                 移除市场源
--set-github-token TOKEN / --get-github-token   GitHub token（写入凭据库，不落明文配置）
--list-skill-backups NAME / --skill-rollback NAME   技能备份列表与回滚
--rollback-to PATH                        回滚到指定备份
--merge-advice                            只读：给出重复/相似技能的合并建议
--skill-usage [--usage-since ISO_DATE]    技能使用统计（调用次数、最后使用）
--skill-insight                           使用洞察（长期未使用、冗余候选）
```

**WebDAV 跨设备配置同步（v0.31.1）**

```text
--set-webdav-url URL / --set-webdav-credential USER:PASS
--webdav-status                           只读：连通性与远端状态
--sync-webdav-push / --sync-webdav-pull   推送 / 拉取「个人配置」这一小层（非资产、非实时）
```

**Git 技能源（v0.34.0）**

```text
--list-git-sources                        只读：列出已登记的 Git 源与状态（分支/提交/领先落后/技能数）
--add-git-source PATH                     登记已存在的 Git 目录（不 clone、不移动；配 --git-source-id / --git-source-label）
--remove-git-source ID                    从登记表移除（只移除登记，磁盘目录保留）
--clone-git-source URL --git-source-target PATH   从远端 clone 一个新源（支持 --dry-run / --git-branch）
--git-discover PATH                       只读：递归发现该目录下的技能（顶层计入数量，嵌套单独列出）
--check-git-sources                       只读：fetch 后报告各源领先/落后（不改工作区）
--pull-git-sources                        拉取各源（**默认仅快进**；脏工作区或已分叉时拒绝）
--pull-git-sources --git-merge            允许合并（会产生合并提交；冲突时保留现场并报告）
--push-git-sources                        推送各源本地提交（落后远端时拒绝）
```

> **安全边界**：`--pull-git-sources` 遇到未提交改动**直接拒绝**，不 stash、不覆盖；
> 已与远端分叉时快进模式拒绝并提示 `--git-merge`；合并冲突**不自动 abort**，保留现场。
> 所有写操作都支持 `--dry-run`。
>
> **技能发现口径**与统一库一致：仓库根下的直接子目录（含 `SKILL.md`）计入顶层数量，
> 更深的目录进 `nested` 单独列出、不计入数量；`.git` / `node_modules` / `_trash`
> 等目录一律跳过。配置文件 `data/git_sources.yaml`（本机个人配置，不入库）。

**变更追踪的忽略清单**

```text
--snapshot                                生成快照（变更 diff 的基线）
--ignore-change DIM:NAME:TYPE             把某条变更加入忽略
--unignore-change DIM:NAME:TYPE           移出忽略
--list-ignored [--format json]            只读：列出已忽略项
--prune-ignored                           清理失效的忽略项
```

**其它**

```text
--report          生成 Markdown 报告 scan-report.md
--sync / --analyze / --clean / --push / --update
--config PATH / --unified-dir PATH / --dry-run / --no-interactive
```

退出码：`0` 全绿；`1` 存在不合规项；`2` 配置 / profile / 模板加载或**写操作执行**错误。

---

## 一键合并

「一键合并」把各客户端各自的 Skills 目录统一对齐到同一个共享技能仓库（软链
`symlink` 指向 `unified_dir`）。GUI 点击先弹 **dry-run 预览**（只读，绝不落盘）：

- **合并清单**只纳入「已安装 / 仅配置」的客户端，与 IDE/Agent 页口径一致，
  过滤掉无 App/CLI/配置的幽灵条目；
- 「当前状态」列标出每台客户端现状（正确 / 缺失 / 真实目录 / 错误指向 / 断链 /
  跳过），「合并后」列给出动作（保持不动 / 创建·改为 symlink / 重建 symlink）；
- 图例区说明各标记含义；清单每页 8 行、变更报告默认折叠，避免默认滚动条；
- 确认「实写」才走 `--fix-skills` 主流程。

对应 CLI：

```text
skill-mcp-studio --fix-skills --dry-run --format json   预览（结构化为表格）
skill-mcp-studio --fix-skills                          真实写入（备份回滚）
```

---

## 按需加载与启停（阶段四，L5）

在 L1–L4 之外新增第 5 层：每个「已安装客户端 × 仓库内技能」归一为
`enabled` / `disabled` / `not_in_repo` 三态（`not_in_repo` 不计入漂移）。

- **形态限制**：单技能启停仅支持「逐技能 symlink」（per_skill）形态；root 形态
  只整体审计，`--client` 强启停返回退出码 2（需先 `--migrate-skill-links`）。
- **安全模型**：写操作复用 `mcp_fixer` 的备份 → 原子写 → 写后校验 → 失败回滚；
  symlink 用 `os.symlink(temp)+os.replace` 原子替换，无删除窗口；审计通道严格只读。
- **数据契约**：`records` 只增字段（`skill_states` / `skills_enabled_count` /
  `skills_total` / `skill_link_form`）；结果层新增 `skill_state_drift`，`summary`
  新增 `skill_state_consistent`。
- **启停退出码**：`0` 全绿；`1` 写后校验失败（已回滚）；`2` 技能不在仓库 / 形态
  不支持 / 回滚失败。

---

## endpoint profile 与能力组模板

`required_capabilities` 可直接手写工具名，也可通过 `extends` 引用 `templates:` 里的
命名模板：

```yaml
templates:
  memory-basic:
    capabilities:
      memory: [memory_search, memory_add, memory_get]

profiles:
  my-mcp:
    name: my-mcp
    url: https://example.internal/mcp
    required_capabilities:
      extends: [memory-basic]
      custom_group: [extra_tool]   # 手写组覆盖同名模板组
```

模板三来源按「后装载覆盖同名」合并，优先级从低到高：

1. 内置：`config.yaml` 的 `templates:` 段；
2. 项目级：`<config 目录>/.skill-mcp-studio/templates/*.yaml`；
3. 用户级：`~/.config/skill-mcp-studio/templates/*.yaml`。

目录内任一文件无法解析时，加载期直接报错点名问题文件（退出码 2），不静默跳过。

### 本地 profile 覆盖（`profile_sources`）

主干 `config.yaml` 保持零个人拓扑：真实端点放仓库外文件，经 `profile_sources` 合并
（内联值先、各源按序覆盖，后者赢）。

```yaml
# config.yaml（受版本控制，只放通用占位）
profile_sources:
  - ~/.skills-manager/profiles.local.yaml
```

```yaml
# ~/.skills-manager/profiles.local.yaml（仓库外，不进版本库）
active_profile: hermes-home
profiles:
  hermes-home:
    name: hermes
    url: https://your-real-endpoint.example/mcp
    transport: streamable-http
    url_policy: strict
    required_capabilities: {}
```

源文件可携带 `profiles` / `templates` / `active_profile` 三类键；文件不存在时静默跳过，
损坏则按配置错误退出（2）。

### 未纳管豁免与按客户端 legacy 声明

- **`unmanaged_exempt`**（顶层，可选）：已知非技能消费客户端的归一化名单，审计不报
  UNMANAGED、不判不合规，但保留扫描可见性。
- **工具级 `legacy_names`**（`mcp_tools` 条目）：某客户端独有的遗留条目正典名（如
  OpenCode 的 stdio 桥名 `hermes` vs 正典 `hermes-unified`）。审计计入
  `legacy_channels`，`--remove-legacy-mcp` 负责清理；只读客户端不计入安全门门槛。

### DeepSeek Harness ACP 配置

DeepSeek Harness 的 MCP 主写入目标是 ACP profile 的
`~/.dsh/profiles/acp/cordis.patch.yml`（Orca 等 ACP 宿主以 `dsh --profile acp`
启动时读取该 profile）。`desktop`、`web` 的 `cordis.patch.yml` 与旧的
`~/.dsh/mcp.json` 仅作为只读 `config_candidates` 参与检查和挂载清单合并，不作为
`--fix-mcp` 写入目标。写入仍走备份 → 原子写 → 校验 → 回滚，并只新增或替换受管的
`mcp-<name>` 条目，保留无关配置、注释与 `!!js` 表达式。

### 汇总 CSV 空值语义

`--all-profiles --format csv` 的能力组列是所有 profile 能力组的**并集**：

- `True` / `False`：该 profile **声明了**此能力组，且满足 / 未满足；
- 空串：该 profile **未要求**此能力组（消费方按 `N/A` 处理，非失败）；
- `legacy_channels` 空串：无遗留 MCP 通道。

---

## 管理台 GUI（阶段五）

![Skill MCP Studio 管理台](docs/images/dashboard.png)

`gui/dashboard.html` 是管理台（**概览 · IDE/Agent · Skills · MCP · AI 顾问 ·
DSH 插件 · 设置**）：侧边栏为**七页导航**，变更详情从概览页「最近变更 → 查看详情」
进入（`page-changes` 页面本体保留，是第八个页面容器，承载忽略清单与完整变更清单）。
数据来自管理快照（`--management --format json`）：

1. **概览**：六项配置侧 KPI（受管客户端 / 已安装 / 仅发现配置 / 未安装 / 统一技能 /
   主流已纳入）+ 快捷操作；端点连通性在下方**独立「端点状态」区**，不与配置合规混算；
2. **IDE / Agent**：各客户端安装状态、Skills 路径合规、挂载端点（含 MCP「N/M」图例）；
   **N/M 的分母 M 取「端点库全集」，不是该客户端的申报列表** —— 客户端未显式声明
   `mcp_attach` 时按「挂全部端点」处理（管理台标「自动」）。这样漏申报不会把分母缩成
   0 而显示「无端点」，也不会因为只申报 1 个就显示满分 `1/1`；
3. **Skills**：统一目录、技能清单、每客户端启用状态、一键合并（含预览与图例）、
   版本与五态更新检查、使用画像；
4. **MCP**：每客户端挂载与条目分类（已挂载 / 旧通道 / 未纳管）+ 覆盖矩阵；
5. **AI 顾问**：推荐与整理共用一页；展示本机技能、MCP、DSH 等清单洞察，
   对话支持流式输出与工具调用明细；默认关闭「允许动手」，破坏性操作逐次确认；
6. **DSH 插件**：各 profile 的插件清单、`enabled`/`installed`/`broken` 三态、
   patch 层结构（只读；明文密钥脱敏，不提供启用/禁用入口）；
7. **设置**：按「通用 / Skill / IDE·Agent / MCP」四个子页组织 ——
   通用（外观主题与缩放、后台巡检、备份与恢复、关于）、
   Skill（统一技能目录与 Git 源、使用统计、市场源、技能备份、GitHub token、
   WebDAV 同步）、IDE·Agent（共享约束、客户端配置）、
   MCP（active profile、自动发现、端点库与凭据）。

另外，**变更详情**不占左侧导航，从概览页「最近变更 → 查看详情」进入，
展示后台巡检快照 diff（3 维度）与变更接受 / 忽略 / 取消忽略。

通用 / 业务分离：通用配置在「设置」页、业务动作在对应管理页。产品需求单一权威见
[`docs/product/PRD-产品需求文档.md`](docs/product/PRD-产品需求文档.md)。写操作经
`run_cli` 转发 CLI，沿用备份 → 原子写 → 校验 → 回滚
安全链；浏览器直开渲染内置示例（写按钮提示需桌面壳）。

- 端点库管理：`--list-endpoints` / `--add-endpoint` / `--remove-endpoint` /
  `--update-endpoint`（均支持 `--dry-run`）
- 端点凭据来源：端点可声明 `auth_mode`（`token` 明文 / `env` 环境变量 / `keychain`
  系统钥匙串 / `file` 凭据文件）。引用型只把**引用**写进客户端配置（变量名 / 服务名 /
  文件路径），明文不落盘；钥匙串经 macOS `security` 或 Linux `secret-tool` 读写。
  状态查询与写入经 `--auth-secret-status` / `--set-auth-secret`，管理台在
  「设置 → MCP」的「MCP 端点凭据」卡片里
  - 客户端若声明了 `mcp_root_env_style`（`env` / `process_envs`，取值为真实键名），
    `--fix-mcp` 会把真值写进该配置根的 env 块，`${env:VAR}` 插值随之生效；
    引用型统一使用由端点名派生的合法变量名（`hermes-home` → `HERMES_MCP_TOKEN`）
  - 钥匙串读取会触发系统授权对话框；无人值守环境下请改用 `keychain` 之外的来源，
    或用 `--auth-secret-status <key> --check-credential` 在交互终端里完成一次授权
- MCP 自动识别：`--list-mcp-inventory`
- 一致性 gate：`scripts/verify_gui_consistency.sh`（验证 GUI 结论 == CLI 结论）

Tauri 壳在 `src-tauri/`（`cargo tauri build` 产出 `.app`），构建步骤见
`src-tauri/BUILD.md`。

---

## 配置与数据文件

| 文件 | 是否入库 | 用途 |
| --- | --- | --- |
| `config.yaml` | ✅ 入库 | 主干注册表（tools / mcp_tools / profiles / 通用占位） |
| `version.json` | ✅ 入库 | 版本 `X.Y.Z` + `build` |
| `data/discovered_tools.yaml` | ❌ 忽略 | 手动添加 / 自动发现的客户端持久化 |
| `data/local_overrides.yaml` | ❌ 忽略 | 本机覆盖 |
| `~/.dsh/profiles/acp/cordis.patch.yml` | ❌ 仓库外 | DeepSeek Harness ACP 的 MCP 主写入目标（仅受管 `mcp-*` 条目） |
| `~/.local/share/skill-mcp-studio/` | ❌ 仓库外 | 打包态用户数据（日志、状态、缓存、备份、WebDAV 等） |
| `~/.skills-manager/profiles.local.yaml` | ❌ 仓库外 | 个人真实端点（经 `profile_sources` 合并） |
| `~/Library/Mobile Documents/com~apple~CloudDocs/skill-mcp-studio/backups/` | ❌ 仓库外 | iCloud 完整备份（**含明文密钥**，文件权限 `0600`） |

---

## 开发

```bash
# 单元测试（与 CI 完全一致；本项目统一用 unittest，不引入 pytest）
python3 -m unittest discover -s tests -p 'test_*.py'

# 或一键脚本：自动补齐解释器与 node 前置条件，并与 CI 基线对照
scripts/ci_parity.sh

# 桌面 App 构建（macOS，本机架构）
cargo tauri build --target aarch64-apple-darwin
```

`scripts/ci_parity.sh` 同时运行密钥扫描与 `scripts/check_privacy_leaks.py` 隐私门禁，
用于拦截明文凭据、私有域名、账户标识、个人邮箱、非占位用户主目录和内部标识进入当前版本。
该隐私门禁只检查当前工作树与待提交文件，不扫描或改写 Git 历史。

当前桌面端发布覆盖 **macOS arm64（Apple Silicon）**、**Windows x64** 和
**Linux x64**。macOS 内置 CLI 由 PyInstaller 按当前 runner 架构打包，暂不提供
Intel mac 的现成产物。如需 Intel 包，应在 `x86_64` runner 单独构建并配套
x86_64 内置 CLI，不能把 arm64 CLI 混入 universal `.app`。

### CI / 发布（GitHub Actions）

发布流水线由以下工作流组成：

| 工作流 | 触发 | 行为 |
| --- | --- | --- |
| [`test.yml`](.github/workflows/test.yml) | push / PR 到 `master`，`v*` tag | Ruff、文本卫生、JS、Python、Rust、GitHub 分支策略、tag 与 `version.json` 一致性 |
| [`build-linux.yml`](.github/workflows/build-linux.yml) | push / PR 到 `master`，`v*` tag，手动触发 | 构建 `.deb` / `.rpm` / `.AppImage`；非 tag 运行仅上传 workflow artifact |
| [`build-windows.yml`](.github/workflows/build-windows.yml) | push / PR 到 `master`，`v*` tag，手动触发 | 构建 NSIS `.exe` 与 MSI `.msi`；非 tag 运行仅上传 workflow artifact |
| [`build-macos.yml`](.github/workflows/build-macos.yml) | push / PR 到 `master`，`v*` tag，手动触发 | 构建 macOS arm64 `.app`、`.dmg` 与 `.app.zip`；非 tag 运行仅上传 workflow artifact |
| [`release-notes.yml`](.github/workflows/release-notes.yml) | 三个构建工作流完成后 | 从 `CHANGELOG.md` 抽取对应 `vX.Y.Z` 段落写入 Release 正文，并补 `Full Changelog` 链接 |

文档类改动（`docs/**`、`**.md`、`LICENSE`）会跳过三个平台的分支构建，`v*` tag
触发不受影响。推送与 `version.json` 一致的 `v*` tag（例如 `v0.60.0`）时，三个
平台构建完成后分别执行 `Publish GitHub Release` 作业，创建或更新同一个非草稿、
非预发布的 GitHub Release：

| 平台 | Release 资产 |
| --- | --- |
| Linux x64 | `*.deb`、`*.rpm`、`*.AppImage`、`SHA256SUMS.linux` |
| macOS arm64 | `Skill-MCP-Studio-arm64.dmg`、`skill-mcp-studio-arm64.app.zip`、`SHA256SUMS.macos` |
| Windows x64 | `*-setup.exe`、`*-en-US.msi`、`SHA256SUMS.windows` |

三个平台各自生成独立校验和文件，互不覆盖，每个清单只列本平台产物。`CHANGELOG.md`
中必须存在与 tag 对应的 `## [vX.Y.Z]` 非空段落，否则 `Test` 的
`Tag matches version.json` 与 `Release notes` 会失败。

**分支与依赖更新策略**：GitHub 远端只保留 `master` 分支，四个工作流的分支过滤
均为 `[master]`，本地 pre-push、CI 与远端漂移检查会拒绝任何额外分支。Dependabot
自动创建分支和 PR 已关闭，依赖升级由人工提交到 `master`。仓库当前只保留最新正式版
Release 及其对应 tag（`v0.60.0`），旧版本 Release 与旧版本 tag 已清理。

**签名与公证（可选）**：未配置证书时自动回退 ad-hoc 签名（本机可运行，未公证，
分发他人需右键打开）。截至 `v0.60.0`，发布流水线未配置 Apple 正式签名与公证
secrets，发布产物为 ad-hoc 签名。要启用正式签名 + 公证，在仓库
Settings → Secrets and variables → Actions 配置以下 secrets：

| Secret | 说明 |
| --- | --- |
| `APPLE_CERTIFICATE` | `Developer ID Application` 证书导出 `.p12` 的 base64（`openssl base64 -A -in cert.p12`） |
| `APPLE_CERTIFICATE_PASSWORD` | 上述 `.p12` 的密码 |
| `APPLE_SIGNING_IDENTITY` | 签名身份（如 `Developer ID Application: Name (TEAMID)`） |
| `APPLE_ID` | Apple ID 邮箱（公证用） |
| `APPLE_PASSWORD` | App 专用密码（公证用，非 Apple ID 登录密码） |
| `APPLE_TEAM_ID` | 团队 ID（公证用） |

Windows 签名同样为可选项：配置 `WINDOWS_CERTIFICATE` 与
`WINDOWS_CERTIFICATE_PASSWORD` 后，workflow 会用 `signtool` 签名 `.exe` 与 `.msi`；
未配置时跳过签名。`v0.60.0` 发布流水线未配置 Windows 证书，因此安装包未签名，
可能触发 SmartScreen 提示。

部署相关的 endpoint 细节（网络可达性、DNS、反代路由）属于各 profile 独立仓库
（`profile_sources`），不属于本工具本体。

### 文档

完整文档索引见 [`docs/README.md`](docs/README.md)，按层级分类：

| 层级 | 路径 | 说明 |
| --- | --- | --- |
| 产品 | [`docs/product/`](docs/product/) | PRD（唯一需求来源）、产品定位与路线图、产品形态与开发计划、PRD↔实现对照清单 |
| 实现 | [`docs/design/`](docs/design/) | 阶段一~五设计文档、跨平台路径矩阵 |
| 决策 | [`docs/decisions/`](docs/decisions/) | 待决问题定案（D1–D22）、阶段四立项评估 |
| 评审 | [`docs/reviews/`](docs/reviews/) | 评审整改清单与评审报告（均为时点留档） |
| 交接与计划 | [`docs/superpowers/`](docs/superpowers/) | HANDOFF、实施计划、功能设计 |
| 取证 | [`docs/research/`](docs/research/) | 客户端能力调研取证 |

各文档的有效性状态（当前有效 / 历史归档 / 已被取代）以 [`docs/README.md`](docs/README.md)
为准；版本号以 `version.json` 为单一事实源，PRD 实现矩阵以
`docs/product/prd_impl_matrix.json` 为单一事实源。

---

## 贡献

欢迎提交 Issue 与 Pull Request。开发环境准备、测试与提交规范见
[`CONTRIBUTING.md`](CONTRIBUTING.md)。安全漏洞请按 [`SECURITY.md`](SECURITY.md)
的流程非公开上报。

## 许可

[MIT](LICENSE) © 2026 oswaldhill

## 变更

历史变更见 [`CHANGELOG.md`](CHANGELOG.md)。
