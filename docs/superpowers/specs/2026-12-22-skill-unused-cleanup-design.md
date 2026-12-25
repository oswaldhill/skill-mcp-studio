# v1.0.0 未使用技能清理设计与 Rust 实现契约

| 项 | 内容 |
|---|---|
| 日期 | 2026-12-22 |
| 状态 | 设计定稿；已按多轮多智能体评审修订，五组最终复评 `0 open`，评审通过 |
| 目标版本 | v1.0.0（build 248） |
| 需求来源 | PRD §6.2.1 R1 至 R8 |
| 所属整体规划 | [`2026-12-22-v1.0-overall-product-plan.md`](./2026-12-22-v1.0-overall-product-plan.md)（WS-A） |
| 技术方案 | [`2026-12-22-v1.0-rust-architecture-design.md`](./2026-12-22-v1.0-rust-architecture-design.md) |
| 实施计划 | [`2026-12-22-v1.0-rust-implementation.md`](../plans/2026-12-22-v1.0-rust-implementation.md) |

## 0. v1.0.0 相对 v0.60.0 的交付重点

v1.0.0 在 Rust 全量切换中一次性实现未使用技能清理，把已有使用统计与逐技能开关能力收束成一条完整、可解释、可回滚的本地工作流。应用版本执行 `0.60.0 -> 1.0.0`，build 从 `247` 增至 `248`。产品需求文档修订号保持独立序列，记录为 v1.11。本文件只定义 WS-A，即未使用技能清理。

### 0.1 新增了哪些功能

| 功能 | 相对 v0.60.0 的新增内容 |
|---|---|
| 清理预览命令 | 新增 `--skill-cleanup-preview` 与 `--cleanup-filter`，返回候选、阈值资格、启用客户端数、可操作链接数、日志覆盖度和迁移/手工指引 |
| 批量关闭命令 | 新增 `--skill-cleanup-apply` 与 `--cleanup-skills`，执行前重新读取使用统计与客户端状态，逐个技能、逐个客户端复用 `disable_skill`，支持 `--dry-run` 零副作用预览 |
| 可信日志覆盖度 | `scan_usage` 增加 `coverage`：扫描文件、成功解析文件、有效时间戳记录、坏行、扫描错误、时间范围与覆盖质量；证据不足时默认不勾选 |
| 本地提醒节流 | 新增 `--skill-cleanup-snooze dismiss|restore` 与 `skill_cleanup_state.yaml`，支持关闭/恢复提醒、备份、校验和失败回滚 |
| Skills 页清理工作流 | 新增可关闭提示条、清理面板、五段筛选、候选勾选、手工/自动迁移指引、确认执行、逐项结果与 N/M 自动刷新 |
| 多语言与可访问性 | 新增完整中英文清理文案、内置骨架兜底、键盘可达的筛选与复选框、可读的逐客户端状态 |
| 客户端形态数据契约 | 管理快照客户端行新增 `skill_link_form`；清理预览复用同一链接形态判定与扫描结果 |
| 时间戳统一解析 | 统一解析 ISO 8601 为 UTC，跨时区日志按同一口径计算未使用天数与覆盖范围 |

### 0.2 修复了什么问题

| 原问题 | v0.60.0 现状 | v1.0.0 修复结果 |
|---|---|---|
| 缺口 #5 技能关闭缺少批量编排 | 只有逐技能、逐客户端开关 | 提供完整预览、筛选、确认、批处理、逐项回报与提醒节流 |
| 缺口 #7 `root`/`mixed` 无引导 | 执行时才返回 `skip`；错误给出不可执行的自动迁移命令 | 预览阶段列出阻塞客户端；仅 `root` 提供自动迁移命令，`mixed`/未知给出手工步骤 |
| 缺口 #8 使用统计缺少可信度 | `never_used` 无覆盖度说明；仅有文件数不足以证明有效 | 返回完整覆盖度；空文件/坏 JSON/无有效时间戳均视为覆盖不足并默认不勾选 |
| 部分成功无法追责 | 缺少逐客户端结果 | 每个技能、每个客户端分别返回状态、原因、路径与恢复/撤销提示 |
| 关键天数区间未定义 | 设计只覆盖恰为 7/14/30/90 天 | 使用单调阈值 `idle_days >= threshold`，定义全部区间 |
| 清理结果与备份口径矛盾 | 误称保留持久备份 | 明确链接移除使用事务性备份并在成功后清理；撤销方式是重新启用；结果不含虚假的持久 `backup` 字段 |
| 提醒参数语义模糊 | `on|off` 未说明对应真/假 | 改为 `dismiss|restore`，明确 `dismissed` 状态、幂等与返回值 |
| 执行前未重新读取 | API 接受旧统计与旧客户端快照 | 服务层通过 `UsageSource`/`ClientStateSource` 重读并校验版本，状态变化时重新计算或拒绝过期请求 |

### 0.3 有哪些全新的体验

1. **Skills 页内完成全部清理决策。** 进入 Skills 页后才懒加载提示条，启动时不弹窗，不打断当前工作。
2. **筛选即时切换，无重复等待。** 后端一次返回全部候选、`eligible_filters` 与 `summary_by_filter`，切换仅从未使用、7、14、30、90 天时立即更新列表与计数。
3. **覆盖不足会明确警告。** 无日志、空文件、损坏 JSON、无有效时间戳或部分行不可读时显示覆盖质量，默认不勾选任何技能，用户仍可在知情后手动选择。
4. **阻塞客户端在执行前可见。** `root` 客户端给出可执行的 `--migrate-skill-links` 命令；`mixed` 或未知形态给出手工处理步骤，不显示无法执行的命令。
5. **默认选择更安全。** 只在覆盖质量充分且存在有效时间戳记录时默认勾选可操作候选；全部关闭的技能不进入候选。
6. **执行过程与结果原地保留。** 面板不自动关闭，逐个技能展示结果与每个客户端状态；技能页 N/M 徽标同步刷新。
7. **可撤销、可恢复的语义清楚。** 关闭只移除客户端链接，技能本体保留在共享库，可逐项重新启用；提醒关闭后可在面板恢复。
8. **技能与 MCP 保持清晰边界。** 清理面板只统计技能与客户端链接，不读取 `SNAP.mcp`，不生成技能与 MCP 合并数字。

## 1. 背景与目标

v0.60.0 已具备 Codex 会话日志使用统计与单客户端技能链接移除能力。v1.0.0 将这两项迁入 Rust `sms-skills`，并直接补齐候选判定、阈值筛选、勾选确认、逐项关闭、提醒节流、可信覆盖度提示和链接形态迁移引导。

本版本交付一条完整路径：用户在 Skills 页看到可关闭提示条，进入清理面板后按从未使用或 7、14、30、90 天筛选，确认候选清单，勾选技能，逐客户端关闭，查看每个技能的真实结果，同时可关闭或恢复提醒。

## 2. 范围

### 2.1 本版本包含

| 编号 | 能力 | 落点 |
|---|---|---|
| R1 | 长期未使用检测 | `sms-skills::cleanup` 分离 `never_used`、`stale`、`used_unknown_time` |
| R2 | 阈值可配 | 支持 `never`、`7`、`14`、`30`、`90`，默认 `14` |
| R3 | 候选清单与勾选 | 显示技能名、最后使用时间、启用 N/M、可操作链接数；覆盖充分才默认勾选 |
| R4 | 批量关闭 | 逐技能逐客户端调用 `sms_skills::toggle::disable_skill`，逐项回报 |
| R5 | 关闭前预览与代价说明 | 说明只移除符号链接，技能本体与共享库保留 |
| R6 | 提醒节流 | `cleanup_state` 管理 `skill_cleanup_state.yaml`，支持 `dismiss`/`restore` |
| R7 | 入口与触发时机 | Skills 页“更多”菜单固定入口；进页后懒加载可关闭提示条，启动不弹窗 |
| R8 | 与 MCP 的边界 | 只统计技能与客户端链接，不读取或合并 MCP 数量 |
| 缺口 #7 | `root`/`mixed` 引导 | 仅 `root` 自动迁移，`mixed`/未知提供手工步骤 |
| 缺口 #8 | 日志覆盖度自检 | 返回解析文件数、有效时间戳记录、坏行、错误、质量与警告 |

### 2.2 本版本不包含

- 不自动关闭任何技能。所有写入必须由用户确认触发。
- 不删除共享技能库中的技能目录或文件。
- 不新增云端使用统计同步。
- 不新增 Codex 以外的日志解析器；保留 `source` 字段供扩展。
- 不处理 MCP、插件或 DSH 条目的清理。
- 不自动迁移 `mixed`/未知形态客户端；仅展示手工步骤。

## 3. 现有实现与约束

### 3.1 Rust 职责边界

| Rust 模块 | v0.60.0 对照 | 职责 |
|---|---|---|
| `sms-skills::usage` | `core/skill_usage.py` | 解析 Codex 会话日志、覆盖度、UTC 时间戳 |
| `sms-skills::links`、`toggle` | `core/skill_state.py`、`skill_toggle.py` | 链接形态、启停、迁移与回滚 |
| `sms-skills::cleanup` | 新增 | 预览、筛选、批处理与结果模型 |
| `sms-skills::cleanup_state` | 新增 | 提醒状态读写、备份、校验与回滚 |
| `sms-contracts::cleanup` | 新增 | 清理 DTO、筛选枚举、操作回执 |
| `sms-audit::snapshot` | `core/management_snapshot.py` | 管理快照客户端状态与链接形态 |
| `sms-engine::cleanup` | 新增 | 重读状态、调用服务、组装 `post_preview` |
| `sms-engine::cli` | 原清理参数分发 | 参数解析、输出格式、退出码 |
| `src-tauri::commands::cleanup` | 原白名单 | 类型化命令、任务进度与取消 |
| `gui/dashboard.html`、`locale/*.json` | 原管理台 | 提示条、面板、结果、多语言与可访问性 |
| `sms-foundation` | `core/file_atomic.py` 等 | 原子写、锁、路径、权限与事务 |

### 3.2 必须守住的判定前提

1. 清理预览执行全历史扫描；不接受 `--usage-since`，不复用窗口过滤结果。
2. 有使用记录但缺少有效时间戳归入 `used_unknown_time`，不进入候选。
3. 全部客户端已关闭的技能不进入候选。
4. `root`、`mixed`、未知形态计入当前启用数，但不计入可操作链接数。
5. 技能清理与 MCP 清理永久分栏。
6. 默认勾选只有在覆盖质量充分时才成立，不能仅凭 `scanned_files > 0`。

## 4. 数据契约

### 4.1 使用统计覆盖度

```rust
pub fn parse_timestamp(value: Option<&str>) -> Option<DateTime<Utc>>;

pub struct UsageCoverage {
    pub earliest: Option<DateTime<Utc>>,
    pub latest: Option<DateTime<Utc>>,
    pub scanned_files: usize,
    pub parsed_files: usize,
    pub valid_timestamp_records: usize,
    pub missing_timestamp_records: usize,
    pub invalid_lines: usize,
    pub scan_errors: usize,
    pub total_records: usize,
    pub invalid_line_ratio: f64,
    pub dirs: Vec<String>,
    pub quality: CoverageQuality,
}

pub enum CoverageQuality { Sufficient, Partial, Insufficient }

pub struct StateRevision {
    pub usage: String,    // 64 位小写 SHA-256
    pub clients: String,  // 64 位小写 SHA-256
}
```

`earliest`/`latest` 使用 `chrono::DateTime<Utc>`，JSON 序列化为 RFC 3339 UTC 字符串（示例中的 `Z` 后缀），并与 Tauri schema 的 `Option<DateTime>` 保持同一契约。

`parsed_files` 为成功打开并遍历完成的 `.jsonl` 文件数，**包含空文件**；`valid_timestamp_records` 为带可解析 `timestamp` 的合法记录数（包括非技能工具调用）；`missing_timestamp_records` 为合法 JSON 对象但缺 `timestamp` 或时间无法解析的记录数；`invalid_lines` 为无法解析或非对象行数；`scan_errors` 为目录/文件读取错误数。同一文件中坏行与合法行分别计数，合法行不会因同文件存在坏行而被丢弃。

确定性计算公式（忽略空行）：

```text
total_records = valid_timestamp_records + missing_timestamp_records + invalid_lines
invalid_line_ratio = if total_records == 0 { 0.0 } else { invalid_lines / total_records }
```

`quality` 规则：

- `Insufficient`：`parsed_files == 0 || valid_timestamp_records == 0`。
- `Partial`：有有效时间戳，但 `scan_errors > 0`、`missing_timestamp_records > 0` 或 `invalid_line_ratio >= 0.05`。
- `Sufficient`：`parsed_files > 0 && valid_timestamp_records > 0 && scan_errors == 0 && missing_timestamp_records == 0 && invalid_line_ratio < 0.05`。

边界按 `4.9%`（Sufficient）、`5.0%`（Partial）、`5.1%`（Partial）固定测试；`default_selection_allowed` 严格等于 `quality == Sufficient`。

`warnings` 规则：

- `no_session_logs`：`scanned_files == 0 || parsed_files == 0`。
- `no_valid_usage_timestamps`：`parsed_files > 0 && valid_timestamp_records == 0`（包括空文件、全坏 JSON、只有无时间戳记录）。
- `partial_usage_logs`：`quality == Partial || invalid_lines > 0 || scan_errors > 0`。
- `missing_usage_timestamps`：存在 `used_unknown_time`。

`since` 只过滤使用画像，不改变覆盖度对已扫描日志范围的描述；清理预览从不传 `since`。

### 4.2 管理快照客户端行

```rust
pub fn link_form_for_paths(paths: &[PathBuf], unified_dir: Option<&Path>) -> SkillLinkForm;
pub fn build_skill_client_rows(
    config: &ConfigView,
    scan_result: &ScanResult,
    unified_dir: Option<&Path>,
) -> Vec<SkillClientRow>;
```

`link_form_for_paths` 返回值：`per_skill`、`root`、`mixed`、`unknown`、`n/a`。没有路径或没有统一目录时为 `n/a`；同一客户端多个路径形态一致时返回该形态，出现多种时为 `mixed`，无法判定时为 `unknown`。

`SkillClientRow` 包含 `name`、`states`、`skill_link_form`、`skills_paths`、`fix_supported`。传入已完成的 `ScanResult` 时不得再次扫描。管理快照 `skills.clients_states` 保留 `name`、`states` 并增加 `skill_link_form`，不加入绝对路径。

### 4.2.1 预览版本令牌 `StateRevision`

`UsageSource::scan_full` 与 `ClientStateSource::load_clients` 各自返回 `StateRevision`，由 `sms-contracts` 定义：

- `usage` = SHA-256（UTF-8 十六进制小写）覆盖规范化 JSON：排序后的扫描目录、文件相对路径/大小/修改时间、`UsageCoverage` 计数与排序后的技能使用摘要；不包含进度文件时间戳或日志原文。
- `clients` = SHA-256 覆盖规范化 JSON：按名称排序的客户端 `name/enabled/skill_link_form/fix_supported/skills_paths`；绝对路径先替换为稳定占位或规范化哈希，不写入返回值。
- 先按预览当前 `now` 计算规范化 `eligible_item_digest = SHA-256(canonical_json(items))`，其中 `items` 按名称排序，仅保留 `name/reason/last_used/idle_days/eligible_filters/actionable_clients/blocked_clients/actionable_links`。随后计算 `preview_revision = SHA-256("skill-cleanup-preview:v1\n" + usage + "\n" + clients + "\n" + snoozed + "\n" + eligible_item_digest)`，输出 64 位小写十六进制字符串。相同底层状态必须得到相同值；即使日志和客户端未变，跨过 7/14/30/90 天边界导致候选资格变化也会改变 revision，持久化 `snoozed` 变化同样改变 revision。视图 `filter` 是前端本地筛选维度，不进入 revision；从 14 天预览切换到 7 天无需重取预览，原 revision 仍有效，执行时按请求 `filter` 校验所选技能。

### 4.3 清理预览

```rust
pub const FILTER_VALUES: [CleanupFilter; 5] = [
    CleanupFilter::Never,
    CleanupFilter::Days7,
    CleanupFilter::Days14,
    CleanupFilter::Days30,
    CleanupFilter::Days90,
];
pub const DEFAULT_FILTER: CleanupFilter = CleanupFilter::Days14;

pub fn normalize_filter(value: Option<&str>) -> CleanupFilter;

pub fn build_cleanup_preview(
    usage: &UsageReport,
    clients: &[SkillClientRow],
    options: &CleanupPreviewOptions,
) -> CleanupPreview;

pub fn eligible_items<'a>(
    preview: &'a CleanupPreview,
    filter: CleanupFilter,
) -> Vec<&'a CleanupItem>;
```

`CleanupPreviewOptions` 是后端内部选项，包含 `now: DateTime<Utc>`、`filter: CleanupFilter`、`snoozed: bool`。其中 `snoozed` 必须由后端调用 `cleanup_state::load_state(&paths)` 注入，来源于持久化的 `CleanupState.dismissed`，不由前端或 Tauri 请求传入。预览 JSON 示例：

```json
{
  "kind": "skill-cleanup-preview",
  "ok": true,
  "preview_revision": "7c1d8f3e4a5b6c7d8e9f00112233445566778899aabbccddeeff001122334455",
  "filter": "14",
  "default_filter": "14",
  "source": "codex",
  "now": "2026-12-22T04:00:00Z",
  "coverage": {
    "earliest": "2026-04-02T00:00:00Z",
    "latest": "2026-12-22T01:02:03.000Z",
    "scanned_files": 2403,
    "parsed_files": 2398,
    "valid_timestamp_records": 18220,
    "missing_timestamp_records": 1,
    "invalid_lines": 7,
    "scan_errors": 0,
    "total_records": 18228,
    "invalid_line_ratio": 0.00038402457757296465,
    "dirs": ["~/.codex/archived_sessions", "~/.codex/sessions"],
    "quality": "partial"
  },
  "warnings": ["partial_usage_logs", "missing_usage_timestamps"],
  "used_unknown_time": ["legacy-skill"],
  "snoozed": false,
  "default_selection_allowed": false,
  "summary": {
    "never": 171,
    "stale": 5,
    "total": 176,
    "actionable_skills": 160,
    "actionable_links": 431,
    "blocked_skills": 16
  },
  "summary_by_filter": {
    "never": { "never": 171, "stale": 0, "total": 171, "actionable_skills": 158, "actionable_links": 420, "blocked_skills": 13 },
    "7": { "never": 171, "stale": 11, "total": 182, "actionable_skills": 164, "actionable_links": 451, "blocked_skills": 18 },
    "14": { "never": 171, "stale": 5, "total": 176, "actionable_skills": 160, "actionable_links": 431, "blocked_skills": 16 },
    "30": { "never": 171, "stale": 2, "total": 173, "actionable_skills": 158, "actionable_links": 423, "blocked_skills": 15 },
    "90": { "never": 171, "stale": 1, "total": 172, "actionable_skills": 158, "actionable_links": 421, "blocked_skills": 14 }
  },
  "items": [
    {
      "name": "never-used",
      "reason": "never_used",
      "last_used": null,
      "idle_days": null,
      "eligible_filters": ["never", "7", "14", "30", "90"],
      "enabled_clients": ["Codex", "DeepSeek Harness"],
      "actionable_clients": ["Codex"],
      "blocked_clients": ["DeepSeek Harness"],
      "enabled_count": 2,
      "actionable_links": 1,
      "total_clients": 5
    }
  ],
  "clients": [
    {
      "name": "Codex",
      "skill_link_form": "per_skill",
      "fix_supported": true,
      "actionable": true,
      "migrate_command": null,
      "manual_steps": []
    },
    {
      "name": "DeepSeek Harness",
      "skill_link_form": "root",
      "fix_supported": true,
      "actionable": false,
      "migrate_command": "skill-mcp-studio-cli --migrate-skill-links --client \"DeepSeek Harness\"",
      "manual_steps": []
    },
    {
      "name": "Legacy Mixed Client",
      "skill_link_form": "mixed",
      "fix_supported": true,
      "actionable": false,
      "migrate_command": null,
      "manual_steps": [
        "先备份该客户端的技能目录",
        "把逐技能链接与共享目录链接整理为单一 per-skill 形态",
        "重新运行清理预览确认可操作链接"
      ]
    },
    {
      "name": "Readonly Root Client",
      "skill_link_form": "root",
      "fix_supported": false,
      "actionable": false,
      "migrate_command": null,
      "manual_steps": [
        "该客户端不支持自动迁移，请在客户端外手工整理为 per-skill 链接",
        "重新运行清理预览确认可操作链接"
      ]
    }
  ]
}
```

字段约束：

| 字段 | 语义 |
|---|---|
| `preview_revision` | 由 `StateRevision`、后端读取的持久化 snoozed 与全量候选人摘要确定性计算，不包含视图 filter；执行时必须回传 |
| `items` | 至少满足一个筛选值的全部候选，排序：从未使用在前、未使用天数降序、名称升序 |
| `eligible_filters` | 后端计算；`never_used` 为全部五项；`stale` 为所有满足 `threshold <= idle_days` 的数值阈值 |
| `actionable_clients` | 已启用且 `skill_link_form == per_skill` 的客户端 |
| `blocked_clients` | 已启用但形态为 `root`、`mixed` 或 `unknown` 的客户端 |
| `total_clients` | 参与技能链接管理的客户端数：`install_state != "none"` 且有 `skills_paths`；与 Skills 页的客户端分母一致 |
| `migrate_command` | 仅 `root` 且 `fix_supported == true` 时非空；`root` 不支持自动迁移、`mixed`/`unknown` 必须为 `null` |
| `manual_steps` | `mixed`/`unknown` 或 `root` 且 `fix_supported == false` 的人工处理步骤；其他形态为空数组 |
| `default_selection_allowed` | `coverage.quality == Sufficient`；为 false 时前端默认不勾选 |
| `summary_by_filter` | 每个筛选键的 `never`、`stale`、`total`、`actionable_skills`、`actionable_links`、`blocked_skills` |

`eligible_items` 只按 `eligible_filters` 过滤已生成项，不重新解析日志或比较天数。

### 4.4 清理执行服务与结果

执行服务必须通过端口重新读取真实状态，不信任调用方传入的旧统计：

```rust
use sms_contracts::AppError;
use sms_foundation::CancellationToken; // 唯一取消令牌来源：tokio_util 的透明重导出

pub trait UsageSource {
    fn scan_full(&self, cancel: &CancellationToken) -> Result<(UsageReport, StateRevision), AppError>;
}

pub trait ClientStateSource {
    fn load_clients(&self) -> Result<(Vec<SkillClientRow>, StateRevision), AppError>;
}

pub trait CleanupExecutor {
    fn apply_cleanup(
        &self,
        usage_source: &dyn UsageSource,
        client_source: &dyn ClientStateSource,
        unified_dir: &Path,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError>;
}
```

完整请求/结果契约位于 `sms-contracts::cleanup`：

```rust
pub struct PreviewRequest {
    pub filter: CleanupFilter,
    pub now: chrono::DateTime<chrono::Utc>,
}

pub struct ApplyCleanupRequest {
    pub skill_names: Vec<String>,
    pub filter: CleanupFilter,
    pub dry_run: bool,
    pub expected_preview_revision: Option<String>,
}

pub struct SetSnoozeRequest {
    pub action: SnoozeAction,
    pub dry_run: bool,
}
pub enum SnoozeAction { Dismiss, Restore }

pub struct CleanupState {
    pub version: u32,
    pub dismissed: bool,
    pub dismissed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

pub struct UndoAction {
    pub kind: String,              // "enable_skill"
    pub skill: String,
    pub clients: Vec<String>,
}

pub struct ClientCleanupResult {
    pub client: String,
    pub status: String,            // updated|unchanged|dry-run|blocked|skip|unsupported|error
    pub reason: String,
    pub message: String,
    pub path: String,              // 展示用规范路径，不回传凭据
    pub verification: String,      // verified|planned|failed|skipped
    pub migrate_command: Option<String>,
    pub manual_steps: Vec<String>,
}

pub struct SkillCleanupResult {
    pub name: String,
    pub status: String,            // updated|unchanged|dry-run|skipped|blocked|partial|error
    pub reason: String,
    pub message: String,
    pub actionable_clients: Vec<String>,
    pub blocked_clients: Vec<String>,
    pub skill_body_retained: bool,
    pub verification: String,
    pub undo_action: Option<UndoAction>,
    pub clients: Vec<ClientCleanupResult>,
}

pub struct ApplyCleanupResult {
    pub kind: String,              // "skill-cleanup-apply"
    pub ok: bool,
    pub dry_run: bool,
    pub filter: CleanupFilter,
    pub preview_revision: String,
    pub requested: Vec<String>,
    pub summary: serde_json::Value,
    pub results: Vec<SkillCleanupResult>,
    pub coverage: UsageCoverage,
    pub warnings: Vec<String>,
    pub post_preview: Option<CleanupPreview>,
    pub state_changed_since_preview: Option<bool>,
    pub receipt: OperationReceipt,
}

pub struct CleanupStateReceipt {
    pub status: String,
    pub message: String,
    pub path: String,
    pub backup: Option<BackupRecord>,
    pub state: CleanupState,
    pub previous_dismissed: bool,
    pub changed: bool,
    pub rolled_back: bool,
}
```

执行规则：

1. 重新调用 `scan_full` 和 `load_clients`，并从 `cleanup_state::load_state(&paths)` 重读当前提醒状态；以当前 `now` 与持久化 `snoozed` 重建全量候选及 `eligible_item_digest`，按 §4.2.1 计算不受视图 `filter` 影响的 `preview_revision`。
   - 提醒状态变化同样会使 `preview_revision` 失效；请求不能提供 `snoozed`，前端缓存也不能替代持久化状态。`filter` 只用于按请求视图校验 `eligible_items(filter)`，不参与 revision。
2. 如果请求带 `expected_preview_revision` 且与最新值不同，返回错误码 `StalePreview`（退出码 1，无任何写入），前端提示重新预览；匹配时 `state_changed_since_preview = Some(false)`。CLI 没有 revision 传递参数，不传该字段时以最新状态执行且 `state_changed_since_preview = None`（JSON `null`），不伪造比较结果。
3. 在写入前逐名校验 `skill_names` 均存在于最新 `eligible_items(filter)` 且 `actionable_links > 0`；任一不在当前可执行集合则零写入并返回 `InvalidArgument`。只要底层状态未变化，用户在预览后切换筛选（例如 14 天后切到 7 天）仍保留同一 revision，并按请求 `filter=7` 校验后正常执行；只有状态变化导致 revision 不匹配时才返回 `StalePreview`。
4. 逐技能、逐客户端调用 `sms_skills::toggle::disable_skill`；`dry_run` 时不写盘、不创建备份，仅返回将执行的动作。
5. 单个客户端失败不中断其余项；写入走原子写/事务与失败回滚。
6. 执行后复用同一次新扫描与刷新后的客户端状态生成 `post_preview`，避免再次扫描日志。
7. `ApplyCleanupResult` 作为领域顶层结果保留，并始终带 `receipt: OperationReceipt`（`action = "skill_cleanup_apply"`）；清理关闭的 `receipt.backup` 必须为 `None`，`recovery` 指向重新启用动作，dry-run 时 `status = planned`。链接移除的临时事务备份只用于失败回滚，成功后清理。

技能级状态：`updated`、`unchanged`、`dry-run`、`skipped`、`blocked`、`partial`、`error`。客户端级状态：`updated`、`unchanged`、`dry-run`、`blocked`、`skip`、`unsupported`、`error`。

示例结果：

```json
{
  "name": "never-used",
  "status": "partial",
  "reason": "",
  "actionable_clients": ["Codex", "Cursor"],
  "blocked_clients": ["DeepSeek Harness"],
  "skill_body_retained": true,
  "verification": "verified",
  "undo_action": {
    "kind": "enable_skill",
    "skill": "never-used",
    "clients": ["Codex"]
  },
  "clients": [
    {
      "client": "Codex",
      "status": "updated",
      "reason": "",
      "message": "disabled never-used",
      "path": "~/.codex/skills",
      "verification": "verified"
    },
    {
      "client": "Cursor",
      "status": "error",
      "reason": "permission_denied",
      "message": "disable failed: permission denied",
      "path": "~/.cursor/skills",
      "verification": "failed"
    },
    {
      "client": "DeepSeek Harness",
      "status": "blocked",
      "reason": "root_form",
      "message": "root form: migrate to per-skill links first",
      "path": "~/.dsh/skills",
      "migrate_command": "skill-mcp-studio-cli --migrate-skill-links --client \"DeepSeek Harness\"",
      "manual_steps": []
    }
  ]
}
```

技能结果不包含声称持久保留的 `backup` 字段；顶层 `receipt.backup` 也必须为 `null`。链接移除使用 `disable_skill` 的事务性临时备份：失败时用于回滚，成功后清理；持久恢复方式是重新启用。`cleanup_state` 写入的兄弟备份是真实持久备份，在状态回执中返回并验证存在。

整体返回字段：`kind`、`ok`、`dry_run`、`filter`、`preview_revision`、`requested`、`summary`、`results`、`coverage`、`warnings`、`post_preview`、`state_changed_since_preview`、`receipt`。`ok` 为真当且仅当请求非空且所有技能状态属于 `updated`、`unchanged`、`dry-run`、`skipped`。

### 4.5 提醒状态

状态文件由 `AppPaths::cleanup_state_path()` 解析（源码 `<repo>/data/skill_cleanup_state.yaml`，安装态 `<data>/skill_cleanup_state.yaml`），不写入 `config.yaml`，不进入 WebDAV、iCloud 备份或导出。

```yaml
version: 1
dismissed: false
dismissed_at: null
updated_at: "2026-12-22T04:00:00Z"
```

接口：

```rust
pub fn load_state(paths: &AppPaths) -> Result<CleanupState, AppError>;

pub fn set_dismissed(
    store: &AtomicFileStore,
    paths: &AppPaths,
    request: &SetSnoozeRequest,
) -> Result<CleanupStateReceipt, AppError>;

pub enum SnoozeAction { Dismiss, Restore }
```

`Dismiss` 写入 `dismissed: true` 与 `dismissed_at`；`Restore` 写入 `dismissed: false` 与 `dismissed_at: null`。两者都幂等：已经是目标状态时返回 `changed: false`，不重写文件。`request.dry_run == true` 时只读取并校验当前状态，返回 `status: "dry-run"`、`state` 为原状态、`backup: None`、`changed: false`、`rolled_back: false`，不创建备份、不创建目录也不写状态文件；与 `apply` 一样，dry-run 优先于任何确认或自动执行标志。

`load_state` 在状态文件不存在时返回内存默认值 `CleanupState { version: 1, dismissed: false, dismissed_at: None, updated_at: 1970-01-01T00:00:00Z }`，不创建文件也不回写；状态文件存在但 YAML 损坏、版本未知或字段类型错误时返回 `AppError(ConfigError)` 并零写入。`preview_skill_cleanup` 与 `apply_skill_cleanup` 都通过该函数读取真实提醒状态，因此应用重启后仍能恢复 `dismissed`，前端无法伪造 `snoozed`。损坏状态文件阻断预览与执行，UI 提示用户修复或移走 `skill_cleanup_state.yaml` 后重试，不能静默当作未提醒。

写入使用 `AtomicFileStore`（真实实现，不使用未定义的自由函数）创建兄弟备份、原子替换、重新解析校验；失败时用旧内容原子恢复，新建文件则删除。回执字段：`status`、`message`、`path`、`backup`（仅确认存在时返回）、`state`、`previous_dismissed`、`changed`、`rolled_back`。

## 5. 判定口径

### 5.1 候选资格

1. 从 `usage.summary.installed_names` 与客户端启用状态取得候选名称；缺失 `installed_names` 时取两者并集。
2. 只保留至少一个客户端为 `enabled` 的技能。
3. `usage.skills[name]` 不存在或 `used` 为假，归为 `never_used`。
4. `used` 为真但 `last_used` 为空或无法解析，归为 `used_unknown_time`，不进入候选。
5. `used` 为真且时间有效时：

```text
idle_days = max(0, int((now_utc - last_used_utc).total_seconds() // 86400))
```

未来时间钳制为 0。未满 7 天的近期技能不进入候选。

### 5.2 筛选资格（单调阈值）

对 `stale` 候选，`eligible_filters` 包含所有满足 `threshold <= idle_days` 的数值阈值，按 `["7", "14", "30", "90"]` 顺序：

| `idle_days` 区间 | `eligible_filters` |
|---|---|
| `0..=6` | 不进入候选 |
| `7..=13` | `["7"]` |
| `14..=29` | `["7", "14"]` |
| `30..=89` | `["7", "14", "30"]` |
| `>= 90`（包括 91 及更大） | `["7", "14", "30", "90"]` |

`never_used` 为 `["never", "7", "14", "30", "90"]`。选择“14 天”包含从未使用与达到 14 天的已用技能，`summary` 中分别计入 `never` 和 `stale`；选择“从未使用”只显示 `never_used`。

### 5.3 覆盖质量与未知时间

- `quality == Insufficient` 时，`default_selection_allowed` 为 false，面板不得自动勾选；用户仍可在看到警告后手动选择。
- `quality == Partial` 时 `default_selection_allowed` 同样固定为 false，面板默认不勾选，不提供“忽略缺失强行默认全选”覆盖项；用户只能在看到警告后逐项或显式全选手动选择。
- `root` 且 `fix_supported == false` 时，`actionable=false`、`migrate_command=null`、`manual_steps` 非空，不能永久阻塞而无指引。
- 存在 `used_unknown_time` 时增加 `missing_usage_timestamps` 警告，列出数量，不将该类计入 `never` 或 `stale`。
- 零日志、空文件、坏 JSON、无时间戳、部分可读各自有独立测试用例与不同警告组合。

## 6. CLI 契约

### 6.1 参数

| 参数 | 取值 | 语义 |
|---|---|---|
| `--skill-cleanup-preview` | 开关 | 只读输出清理预览；支持 `--format json` |
| `--skill-cleanup-apply` | 开关 | 重读状态后关闭 `--cleanup-skills` 中的技能 |
| `--cleanup-skills` | 逗号分隔技能名 | 仅配合 `--skill-cleanup-apply`；去重、保序、拒绝空项 |
| `--cleanup-filter` | `never`、`7`、`14`、`30`、`90` | 默认 `14`；`never` 为独立筛选项，不是数值阈值 |
| `--skill-cleanup-snooze` | `dismiss`、`restore` | 写入 `dismissed: true` 或 `false`；不再是 `on|off` |
| `--dry-run` | 开关 | 全局最高优先；清理 apply/snooze 预览零副作用 |

组合规则：

- 三类清理动作 `preview`、`apply`、`snooze` 互斥；`--cleanup-skills`、`--cleanup-filter`、`--skill-cleanup-snooze` 不能脱离对应动作使用。
- `--cleanup-filter` 可配合 `preview` 或 `apply`；`never` 只筛 `never_used`；缺省 `14` 按阈值筛选。
- `--usage-since` 与任何清理动作同用返回退出码 2 `incompatible_usage_since`。
- `--dry-run` 可与 `apply`、`snooze` 同用，返回计划且不写状态、不创建备份；`--dry-run` 与 `--yes`/`--no-interactive`/`--push` 同用时 dry-run 优先。
- 输出格式：默认文本、`--format json` 始终支持；`--format csv|md` 对清理命令返回 2 `unsupported_format`，不得被单 profile 快照路由截获。
- 退出码：预览成功、执行全成功或安全跳过、dry-run 成功为 0；部分成功/阻塞/失败为 1，stdout 仍完整输出结果；参数/配置/不支持格式/运行失败为 2。

### 6.2 分发与安全边界

- `sms-engine::cli` 的显式清理路由先于通用报告/快照路由；通用 `--format` 不得覆盖清理动作。
- 预览与执行均通过 `UsageSource::scan_full`，不传 `since`。
- 类型化 Tauri 命令 `preview_skill_cleanup`、`apply_skill_cleanup`、`set_skill_cleanup_snooze` 调用同一组 `sms-engine` 用例。
- `preview_skill_cleanup(PreviewRequest { filter, now })` 不接收 `snoozed`；后端从 `CleanupState` 读取并回填 `CleanupPreview.snoozed`，重启后读取同一文件。`apply_skill_cleanup` 重读同一状态并参与 revision 校验。
- 预览与执行进入 `JobRegistry`，返回进度事件并支持取消；`run_cli` 只把允许的清理参数映射到同一引擎。
- GUI 新流程直接调用类型化命令，写入不自动重试；预览可按用户操作重试。未知写入结果保留错误并刷新状态。

## 7. GUI 设计

### 7.1 入口与懒加载

Skills 页“更多”菜单新增固定入口“清理未使用”，使用 `data-action="open-skill-cleanup"`。进入 Skills 页时才首次发起预览，启动流程不触发扫描或弹窗。

Skills 页增加可关闭提示条 `#skill-cleanup-banner`，显示默认 14 天口径下“从未使用”和“达到阈值未使用”两个数字，并标注“按本机 Codex 会话日志统计”。提示条提供“查看并清理”和“不再提醒”；关闭后隐藏，清理面板内提供“恢复提醒”。

### 7.2 清理面板

面板沿用 `<dialog class="insight-backdrop">` 与 `.insight-dialog`，编号 `#skill-cleanup-panel`。

| 元素 | 内容 |
|---|---|
| `#skill-cleanup-status` | 加载、刷新、错误提示 |
| `#skill-cleanup-overview` | 日志来源、扫描/解析文件数、有效时间戳记录、时间范围、从未使用数、达到阈值数、覆盖质量徽标 |
| `#skill-cleanup-filter` | `never`、`7`、`14`、`30`、`90` 五段筛选 |
| `#skill-cleanup-notice` | 零日志、无有效时间戳、部分日志、未知时间、代价说明与迁移/手工指引 |
| `#skill-cleanup-list` | 候选表格 |
| `#skill-cleanup-results` | 逐技能与逐客户端结果 |
| `#skill-cleanup-selection` | 将关闭 N 个技能、涉及 M 个链接、阻塞数 |
| `#skill-cleanup-apply` | 打开确认框 |

候选表格列：勾选、技能名、使用记录、已启用客户端、可关闭链接、提示。`已启用客户端`
显示 `enabled_count / total_clients`，分母与 Skills 页一致，只统计有技能目录且本机
可识别的客户端；列头 `title` 与面板说明明确该口径。所有用户数据用 `escapeHtml` 输出。

### 7.3 默认选择与筛选

前端只按后端 `eligible_filters` 过滤，不解析日志、不计算 `86400`、不比较阈值。切换筛选不重新调用 `preview_skill_cleanup`，也不改变 `preview_revision`；`preview_revision` 只绑定底层使用统计、客户端状态、持久化提醒与全量候选资格。切换筛选后按当前可见项重建默认选择：

```javascript
const canDefaultSelect = preview.default_selection_allowed === true;
defaultSelected = canDefaultSelect
  ? visibleItems.filter((item) => item.actionable_links > 0).map((item) => item.name)
  : [];
```

覆盖不足时禁用“全选”默认行为并显示警告；用户仍可逐个手动勾选，确认框再次显示覆盖不足提示。

### 7.4 迁移与手工指引

- 对 `skill_link_form === "root"` 且 `fix_supported === true`、`migrate_command` 非空的客户端，展示完整命令。
- 对 `skill_link_form === "root"` 且 `fix_supported === false` 的客户端，`migrate_command` 为 `null`，展示 `manual_steps` 与阻塞原因。
- 对 `skill_link_form === "mixed"` 或 `"unknown"`，`migrate_command` 为 `null`，只展示 `manual_steps`，不得显示无法执行的自动迁移命令。
- 确认框显示“另有 N 条链接需先处理”；执行结果对阻塞客户端标注 `blocked`，不把它统计为写入失败。

### 7.5 确认与执行

点击 `#skill-cleanup-apply` 使用 `confirmModal(title, body, false, confirmText)`。正文显示技能数、可操作链接数、阻塞数、覆盖质量与“只移除符号链接，技能本体与共享库内容不删除”。

确认后调用 `apply_skill_cleanup`，携带当前选中视图的 `filter` 与初始预览返回的 `preview_revision`。执行期间保留面板；结果在 `#skill-cleanup-results` 逐技能和逐客户端显示。仅切换视图筛选不会触发 `stale_preview`；若底层状态或提醒状态已变化返回 `stale_preview`，提示状态已变化并自动刷新预览，不执行写入。随后刷新 `skills`/`agents` 区块并用 `post_preview` 更新面板与徽标。

### 7.6 提醒关闭与恢复

“不再提醒”调用 `set_skill_cleanup_snooze({ action: "dismiss", dry_run: false })`；面板“恢复提醒”调用 `set_skill_cleanup_snooze({ action: "restore", dry_run: false })`。CLI 等价参数为 `--skill-cleanup-snooze dismiss|restore --format json`。成功后更新本地 `snoozed` 与提示条，不重启，不修改 `config.yaml`。应用重启后首次预览重新读取 `skill_cleanup_state.yaml`，以 `CleanupPreview.snoozed` 初始化提示条与“恢复提醒”入口；前端不得缓存跨重启的提醒状态作为唯一依据。

### 7.7 多语言与可访问性

所有新增静态文案使用 `data-i18n`、`data-i18n-aria` 或 `t()`；新增键同步进入 `locale/zh.json`、`locale/en.json` 与 `I18N_BUILTIN` 骨架。不得使用 em-dash/en-dash 作为可见占位符。圆角使用 `--r-*` 令牌，不写内联颜色或 `style`。筛选、复选框、面板关闭与结果行支持键盘 Enter/Space/Esc，焦点返回触发元素。

## 8. 安全、隐私与性能

1. 清理全部本地执行，不访问网络，不写共享技能内容。
2. 写入只经 `disable_skill`，走锁、原子写/事务、真实备份、复验与失败回滚。
3. `--dry-run` 不创建备份、回收站项或状态文件。
4. 提醒状态只写 `skill_cleanup_state.yaml`，不进入版本库、WebDAV、iCloud 备份或导出。
5. 预览在 Skills 页懒加载；扫描在 `JobRegistry` 中运行并响应取消。
6. 预览一次扫描产出全部候选与 `summary_by_filter`；筛选不重扫。
7. 执行前通过 `UsageSource`/`ClientStateSource` 重读状态：请求携带 `expected_preview_revision` 且不匹配时返回 `StalePreview` 且零写入；CLI 不携带 revision 时使用最新状态且 `state_changed_since_preview` 为 `null`。
8. 执行后复用新扫描与刷新后的客户端状态生成 `post_preview`，避免二次日志扫描。
9. 写入响应未知或取消时，GUI 保留错误提示并刷新预览与技能页，不隐藏已发生的部分写入。

## 9. 测试与验收

| 需求 | 主要断言 |
|---|---|
| R1 | `never_used`、`stale`、`used_unknown_time` 分开计数；缺时间戳不归入从未使用 |
| R2 | 6/7/8/13/14/15/29/30/31/89/90/91 天与未来时间边界准确；默认 14 |
| R3 | 候选字段完整；覆盖充分默认全选可操作项；不足默认不选；N/M 与技能页同源 |
| R4 | 逐技能逐客户端执行，部分失败继续其余项，逐项原因与路径完整 |
| R5 | 面板与确认框包含关闭不等于删除、可重新启用说明 |
| R6 | dismiss/restore 幂等、反向切换、持久化、写失败回滚；不写 `config.yaml` |
| R7 | 固定入口与提示条；启动不弹出；进页懒加载 |
| R8 | 清理数据/CLI/GUI 不引用 MCP 计数，不出现合并总数 |
| 缺口 #7 | 仅 `root` 且 `fix_supported=true` 有自动命令；`root` 不支持自动迁移、`mixed`/未知为手动步骤；均不进入可操作链接 |
| 缺口 #8 | 空文件、坏 JSON、无时间戳、部分可读分别触发正确覆盖质量与警告 |
| 覆盖边界 | 4.9% Sufficient、5.0%/5.1% Partial；缺时间戳使 Partial；`default_selection_allowed` 只由 quality 决定 |
| 竞争一致性 | 预览返回不依赖视图 filter 的 `preview_revision`；执行携带并校验，日志/客户端/提醒/跨阈值变化时 `stale_preview` 零写入；14 天预览后切到 7 天不重新预览仍可按当前 filter 成功 apply；CLI 缺 revision 返回 `null`；`post_preview` 复用扫描 |
| 重启恢复 | dismiss/restore 后重建服务，`preview_skill_cleanup(PreviewRequest { filter, now })` 从 `skill_cleanup_state.yaml` 恢复 `snoozed`；缺文件不落盘；损坏文件返回 `ConfigError`；提醒状态变化使旧 revision 返回 `StalePreview` 零写入 |
| dry-run | apply/snooze 前后文件树哈希、权限、备份与状态完全不变 |

必须通过：

```bash
cargo xtask prepare
cargo test -p sms-skills --test usage --test cleanup --test cleanup_state
cargo test -p sms-audit --test snapshot
cargo test -p sms-engine --test cleanup --test cli_cleanup
cargo test -p skill-mcp-studio --test command_contract --test typed_commands --test ipc_flows
cargo test --workspace
cargo xtask test-ui --filter skill-cleanup
cargo xtask parity
cargo xtask verify
git diff --check
```

## 10. 文档与发布口径

实现完成后同步更新：

| 文档 | 更新 |
|---|---|
| `docs/product/PRD-产品需求文档.md` | 版本升至 v1.11，§6.2.1 标记完成，缺口 #5/#7/#8 关闭，记录 Rust 事实实现 |
| `docs/product/prd_impl_matrix.json` | `6.2.1-R1` 至 `R8` 改 `done`，证据指向 Rust 符号、CLI 参数或 GUI 选择器 |
| `docs/product/PRD-实现对照清单.md` | 同步总览、逐条状态与缺口表 |
| `docs/DESIGN.md`、`docs/DESIGN.html` | 新增清理弹窗规范与覆盖度/手工指引状态 |
| `README.md` | 增加清理与 Rust 运行时说明，运行 `cargo xtask sync-readme-stats --fix` |
| `CHANGELOG.md` | 新增 v1.0.0 段落（新增功能、修复问题、全新体验） |
| `version.json` 与构建元数据 | `cargo xtask bump-version --bump major`，目标 v1.0.0/build 248 |

## 11. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 日志不完整导致误判 | 覆盖质量字段、充分性门禁、默认不勾选与独立警告 |
| `root`/`mixed` 批量失败 | 预览阶段区分自动/手工指引，阻塞项不计为写入失败 |
| 单客户端失败中断全批 | 逐项执行与收集结果，单项回滚 |
| 预览后状态变化 | 执行前重读、版本校验、`stale_preview` 与 `post_preview` |
| 长扫描阻塞首屏 | 进页懒加载、任务注册表、取消与进度 |
| 二次日志扫描 | 同一次扫描生成 `post_preview` |
| 误认为关闭会删除 | 面板、确认框、结果区重复说明并展示 `undo_action` |
| 技能与 MCP 混算 | 数据结构不含 MCP 字段，静态门禁禁止引用 `SNAP.mcp` |

## 12. 已定决策

| 编号 | 决策 |
|---|---|
| D1 | 预览固定扫描全历史日志，不接受 `--usage-since` |
| D2 | 从未使用与达到阈值未使用分开计数，默认 14 天 |
| D3 | 已使用但无有效时间戳归 `used_unknown_time`，不进入候选 |
| D4 | 仅当前至少一个客户端启用的技能进入候选 |
| D5 | `root`/`mixed`/未知计入启用数，排除于可操作链接；只有 `root` 生成自动迁移命令，`mixed`/未知给手工步骤 |
| D6 | 提醒状态使用独立 `skill_cleanup_state.yaml`，不写 `config.yaml`，不进备份/同步/导出 |
| D7 | 提醒动作改为 `dismiss|restore`，写入 `dismissed` 布尔值，幂等 |
| D8 | 覆盖质量非 `Sufficient` 时默认不勾选，仍允许知情后手动选择 |
| D9 | 批量关闭复用 `disable_skill`，不新增链接写入实现 |
| D10 | 执行后不自动关闭面板，原位展示逐技能与逐客户端结果 |
| D11 | 清理面板不显示 MCP 计数或合并数字 |
| D12 | 清理结果不声称持久备份；事务性临时备份仅用于失败回滚，持久恢复通过重新启用 |
| D13 | 执行前由服务层重新读取使用统计与客户端状态，校验 `preview_revision` 并返回 `post_preview` |
| D14 | `mixed`/未知形态不提供不可执行的自动命令 |
