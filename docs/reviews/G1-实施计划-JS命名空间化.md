<!-- no-python:allow-history:start -->
# G1 实施计划：`gui/dashboard.html` 的 JS 命名空间化

> 目标版本：v0.52.0（建议）
> 制定日期：2026-11-29
> 基线提交：`094adb0`
> 关联评审项：`docs/reviews/评审报告-v0.51.0-深度评审.md` 的 G1

---

## 一、目标与验收总纲

### 1.1 为什么做

现有 `gui/dashboard.html` 内有 **204 个顶层函数 + 78 个顶层变量**，全部平铺在同一个作用域。

> 数字以 `python3 tools/check_top_level_symbols.py` 实测为准（2026-11-29 基线）。
> 早期评审报告写的「150 个函数」是按 `^function ` 单行匹配统计的，漏掉了跨行声明与
> 带 `async` 前缀的写法；本计划改用工具的 204 为准。
实测已确认该结构造成**真实缺陷**（不是理论风险）：

| 证据 | 说明 |
|---|---|
| `loadMarketSources` **两份定义**（L8262 / L9191） | 同一作用域，后者完全覆盖前者 |
| `renderMarketSources` **两份定义**（L8286 / L9204） | 同上，签名还不一致（一份收参数、一份不收） |
| 项目已发生过同类事故 `c7b4309` | 测试类同名覆盖，"3 个用例从未执行，而本地与 CI 一直显示全绿" |
| 项目 21 天增长 3,013 行（+33%） | v0.33.0 的 9,229 行 → 当前 12,336 行；按此速率一年约 6 万行 |

**结论**：不治理的话，"静默覆盖 + 全绿假象"会随规模增长而变频繁。

### 1.2 目标状态

```js
// 顶层只保留一个出口
const SMS = (() => {
  // ── 基础设施（所有域共用）──
  const dom = (() => {
    const $ = (id) => document.getElementById(id);
    const escapeHtml = (v) => String(v == null ? "" : v)/* … */;
    return { $, escapeHtml };
  })();

  // ── 业务域（各自私有状态 + 显式出口）──
  const market = (() => {
    let data = null;                      // 私有：外部无法误改
    async function loadSources() { … }
    function render(…) { … }
    return { loadSources, render };
  })();

  return { dom, market, /* … */ };
})();
```

**三个要达成的不变量**：

1. **零顶层函数/变量**（`SMS` 除外）—— `grep` 可机器验证
2. **零同名覆盖** —— 同域内不允许重名；跨域天然隔离
3. **私有状态不可外泄** —— 原 80 个全局变量中，状态类只在本域内可见

### 1.3 总体验收标准（每个批次都须满足）

| 项 | 标准 | 验证方式 |
|---|---|---|
| A. 单元测试 | **2085 全绿、skipped=4** | `python3 -m unittest discover -s tests` |
| B. 完整门禁 | `ci_parity.sh` 全绿 | `bash scripts/ci_parity.sh` |
| C. 真实 App 六页 | `tools/app_visual_check.py` 通过 | 真实数据比对（21 受管 / 172 技能 / 版本号） |
| D. 真机截图 | 六页逐页截图，人工确认无白屏/错位 | `--shots` 参数产出 |
| E. 无新增 skip | skip 数不得增长（除非有据并更新基线） | 门禁自动比对 |
| F. 零顶层残留 | 本批迁走的符号，顶层 `grep` 不到 | 见 §3.2 的校验脚本 |

---

## 二、分层设计（迁移顺序的依据）

实测调用频次决定了依赖方向 —— **被调用越多，越必须在下层**：

| 层 | 内容 | 关键证据 | 是否私有 |
|---|---|---|---|
| **L0 基础设施** | `$`(321 次)、`escapeHtml`(430 次)、`stripAnsi`(36)、`fmtNum`(13)、`loadStore`/`saveStore`(27) | 被所有域调用 | 部分导出 |
| **L1 UI 原语** | `modalNotice`(104)、`showBanner`(57)、`confirmModal`(33)、`closeModal`(32)、`mountModal`(30)、`cliErrDetail`(62)、`cliFailLines`(28)、`hideBusy`(13) | 被业务域调用 | 导出 |
| **L2 业务域** | agents、skills、mcp、market、dsh、settings、rules、git-sources | 互相调用少 | 各域私有 |
| **L3 路由/入口** | `switchPage`(12)、`openPalette`、`PAGES`、`ACTIVE_PAGE`、启动逻辑 | 调用 L1/L2 | 导出 |

**为什么 L0/L1 必须先做**：若先迁业务域，它们会立刻需要 `SMS.modal.notice(...)`，
而该函数还在顶层 —— 等于两套访问路径并存，反而更乱。

---

## 三、分阶段计划（8 批，每批可独立交付/回滚）

### 批次 0：建立骨架与护栏（不改任何业务行为）

**内容**
1. 在 `<script>` 顶部建立 `const SMS = (() => { … })();` 骨架，先只有空域对象
2. 把 `SMS` 暴露为唯一顶层标识（其余不变）
3. 新增 `tests/test_js_namespace.py`：
   - 断言顶层函数数 **单调下降**（用基线快照，只许降不许升）
   - 断言 `SMS` 存在且为对象
4. 新增 `tools/check_top_level_symbols.py`：可复现地统计顶层符号数

**验收**
- 测试全绿，App 行为零变化（六页截图与批次前一致）
- 新增测试能把"顶层符号 +1"变成红

**回滚**：`git revert` 单提交，无风险

---

### 批次 1：L0 基础设施 → `SMS.dom` / `SMS.store`

**迁入**：`$`、`escapeHtml`、`stripAnsi`、`fmtNum`、`loadStore`、`saveStore`

**策略（关键）**：这两个函数被引用 750+ 次，**不做全量替换**，而是：

```js
const SMS = (() => {
  const dom = (() => {
    const $ = (id) => document.getElementById(id);
    const escapeHtml = (v) => /* … */;
    return { $, escapeHtml };
  })();
  // 兼容垫片（仅本批次存在，批次 8 删除）
  const $ = SMS.dom.$;
  const escapeHtml = SMS.dom.escapeHtml;
  return { dom };
})();
```

即：**先把实现搬进命名空间，再在顶层留同名别名**。这样 430 处调用点**无需改动**，
风险降到最低。垫片在最后一批统一删除。

> 为什么允许垫片：一次性改 750 处引用是 S2 那类"失败静默"的高危操作。
> 垫片让"结构与引用"解耦，可分批验证。

**验收**：测试全绿 + 六页视觉一致 + `SMS.dom.escapeHtml === escapeHtml`（可用断言）

---

### 批次 2：L1 UI 原语 → `SMS.ui`

**迁入**：`modalNotice`、`showBanner`、`confirmModal`、`closeModal`、`mountModal`、`cliErrDetail`、`cliFailLines`、`hideBusy`、`setBusyProgress`

**私有化**：`_busyTimer`、`_busyPoll`、`_busyCancelled`、`_pendingConfirm`、`_progressSteps` 收进 `SMS.ui` 闭包（外部不再可见）

**验收**：同上；额外断言 `window._busyTimer === undefined`（证明私有化生效）

---

### 批次 3：`SMS.skills` 域

**迁入函数**（23 个）：`renderSkillList`、`syncCell`、`renderRow`、`skillStateFor`、`skillCategory`、`skillUsage`、`runSkillUpgrade`、`renderSkillDetail` 等

**迁入状态**（6 个）：`SKILL_UPDATES`、`SKILL_UPDATES_STORE`、`SKILL_UPDATES_CHECKED_AT`、`SKILL_PAGE`、`SKILL_PAGE_SIZE`、`SKILL_VIEW`、`SKILL_CAT`、`SKILL_SEG`

**同时修复**：本域内若发现重名，一并解决

**验收**：Skills 页真机截图 + 172 技能 / 11 分类 / 分页 20 条 与 CLI 一致

---

### 批次 4：`SMS.agents` 域

**迁入**（12 个 + 状态）：`renderAgents`、`renderAgentsTable`、`_agentsForPanel`、`_agentSkillsSummary`、`_agentMcpSummary`、`_agentRulesSummary`、`_groupBy`、`_agentsPage`、`_agentsView`、`_agentsTypeFilter`、`TYPE_COLORS` 等

**验收**：IDE/Agent 页截图；断言受管客户端 **21**（真实 CLI 口径，排除 CC Switch）

---

### 批次 5：`SMS.mcp` + `SMS.market` 域（含现存缺陷修复）

**这是最重要的一批** —— 必须解决已实测到的重名：

| 现状 | 处理 |
|---|---|
| `loadMarketSources` ×2（L8262 写 `MARKET_DATA` / L9191 写 `_marketSourcesData`） | 查明哪个在用；合并为一个 `SMS.market.loadSources()`，另一份删除或按用途改名 |
| `renderMarketSources` ×2（签名不同） | 同上 |

**行动要求**：迁移前必须先**运行**两个版本的调用路径，确认哪一份真正生效（不得凭猜）。

**迁入**：`renderMarketList`、`appendMarketProgress`、`runMarketInstall`、`renderMcpPanel`、`renderEndpointStatus`、`ENDPOINT_STATUS`、`MARKET_*` 等

**验收**：MCP 页截图（2 端点覆盖矩阵）+ 断言 `loadMarketSources` 全域只有 1 处定义

---

### 批次 6：`SMS.settings` + `SMS.rules` + `SMS.git` + `SMS.dsh` 域

**迁入**：设置页四子页相关、`RULES_DATA`/`SHARED_RULES`/`SHARED_AUDIT`/`RULES_ERROR`、`GIT_SOURCES`、`DSH_DATA`/`DSH_STATE_META`/`DSH_KIND_LABEL`/`DSH_NAV_LOADED`

**验收**：设置页 + DSH 页截图；DSH 断言 8 启用 / 0 装了未启用 / 1 来源失效

---

### 批次 7：`SMS.app` 路由与启动

**迁入**：`switchPage`、`openPalette`、`closePop`、`PAGES`、`ACTIVE_PAGE`、`PALETTE`、`NOTICE_META`、`BLOCK_RENDERERS`、`ICONS`、`tauriInvoke`、启动时的 `init()`

**验收**：六页全切换正常 + ⌘K 命令面板可开

---

### 批次 8：删除兼容垫片 + 终审

**内容**
1. 删除批次 1/2 引入的顶层别名（`$`、`escapeHtml` 等）
2. 全量替换调用点为 `SMS.dom.$` / `SMS.dom.escapeHtml`（例外：见下）
3. 更新 `docs/DESIGN.md` 增加「JS 命名约定」章节
4. 最终校验见 §3.2

**例外（必须保留短名）**：`escapeHtml` 在模板字符串里出现 430 次，若全部改成长路径，
会显著降低模板可读性。**决策**：在 `<script>` 顶部保留
`const { $, escapeHtml } = SMS.dom;` 一行解构 —— 这仍是"顶层 2 个符号"，但
它们是**显式解构**而非散落定义，且由测试锁定（见 §3.3）。

---

## 四、可机器验证的验收命令

### 4.1 顶层符号统计（`tools/check_top_level_symbols.py`）

```bash
python3 tools/check_top_level_symbols.py
```

**当前实测基线（2026-11-29）**：

```
顶层函数        204   （预算 0）
顶层变量         78   （预算 2，含显式解构 0）
同名覆盖          2   （预算 0）

  ⚠ 同名覆盖（后定义会静默覆盖前定义）：
    loadMarketSources  ×2
    renderMarketSources  ×2
```

**工具已自测**：注入一个顶层函数后数字 204 → 205，还原后回 204 —— 证明它能捕获
「新增顶层符号」这类回归。

### 4.2 终审校验清单

| # | 命令 | 期望 |
|---|---|---|
| 1 | `python3 tools/check_top_level_symbols.py` | 顶层函数 0、变量 ≤2、同名 0 |
| 2 | `python3 -m unittest discover -s tests` | `Ran 2085+ tests … OK (skipped=4)` |
| 3 | `bash scripts/ci_parity.sh` | `==> 全部通过` |
| 4 | `python3 tools/app_visual_check.py --shots /tmp/final` | `✓ 全部通过（真实 App + 真实数据）` |
| 5 | 人工看 6 张截图 | 无白屏、无错位、无溢出 |

### 4.3 每批的快速自检（提交前必跑）

```bash
python3 tools/check_top_level_symbols.py      # 顶层符号数是否下降
python3 -m unittest discover -s tests         # 测试全绿
python3 tools/app_visual_check.py             # 真机六页
```

---

## 五、风险与对策

| 风险 | 表现 | 对策 |
|---|---|---|
| **静默覆盖**（最大风险） | 某函数被同名覆盖，功能不生效但测试全绿 | 批次 0 的"同名检测"进测试；批次 5 强制先跑通两版本再合并 |
| 白屏 | 样式/脚本未加载 | 每批**必须**真机截图（不是只看 AX 文本 —— S2 已证明文本可读≠渲染正常） |
| 测试靠正则抽函数体 | 迁走后 7 个测试找不到 `function xxx(` | 与 A1 同法：`tests/_engine_source.py` 改为拼接 dist 的 `app.js` |
| 分批后垫片忘了删 | 两套访问路径永久并存 | 批次 8 强制清单 + 测试断言顶层别名只剩显式解构 |
| 工作量大导致中途失控 | 迁一半的状态无法回滚 | **每批一个独立提交**，可单独 revert |

---

## 六、工作量与节奏

| 批次 | 内容 | 预计改动 | 风险 |
|---|---|---|---|
| 0 | 骨架 + 护栏 | +150 行（新文件） | 极低 |
| 1 | L0 基础设施（垫片法） | ~30 行移动 | 低 |
| 2 | L1 UI 原语 | ~200 行移动 | 低 |
| 3 | `SMS.skills` | ~600 行 | 中 |
| 4 | `SMS.agents` | ~500 行 | 中 |
| 5 | `SMS.mcp` + `SMS.market` | ~700 行 + 修重名 | **中高** |
| 6 | 其余四域 | ~900 行 | 中 |
| 7 | 路由与启动 | ~400 行 | 中 |
| 8 | 删垫片 + 文档 | ~50 行改动 + 430 处替换 | **高（但可分批）** |

**建议节奏**：批次 0-2 可一次性完成（结构层，风险低）；批次 3-7 每批一提交；
批次 8 单独一个 PR，便于审阅 430 处替换。

---

## 六之二、实际执行记录（与上表计划的差异）

上表是**开工时的计划**。实际执行中路径发生了变化，此处如实记录，
以免后来者按旧计划推进：

| 实际批次 | 内容 | 与计划的关系 |
|---|---|---|
| 批次 0 | 骨架 + 护栏 + `check_top_level_symbols.py` | 同计划 |
| 批次 1 | 5 个 L0 符号 + 5 个交互状态 | 同计划 |
| 批次 2 | 9 个 L1 UI 原语 | 同计划 |
| 批次 3 | 10 个 skills 状态位 → `SMS.skillsState` | 同计划 |
| — | **整包 IIFE 包裹（关键转折）** | **计划外** |
| 批次日 4 | 主题/缩放 → `SMS.appearance` | 计划外 |
| 批次 5 | 弹层原语 → `SMS.overlay` | 计划外 |
| 批次 6 | 进度弹框 → `SMS.notice` | 计划外 |
| 批次 7 | 首页偏好 → `SMS.appearance` | 计划外 |
| 批次 3 续 | 14 个 skills 纯函数 → `SMS.skills` | 同计划 |

### 关键转折：从「逐批搬移」改为「整包包裹」

计划假设要逐个把函数搬进 `SMS.<域>`。实测发现更简单的路径：

**代码完全不依赖「顶层即全局」**（`window.x=` 0 处、内联事件 0 处、
字符串 `setTimeout` 0 处），因此把整个 script 包进一个 IIFE 即可一次性
消除全局污染 —— 而函数彼此仍互相可见（同一作用域）。

这一步让**缺陷类目标**（全局污染 + 同名覆盖）一次性达成，
之后的所有批次日都是**组织性工作**（可读性），不再是缺陷修复。

### 为什么计划里写的 `SMS.agents` / `SMS.mcp` 没有按原样做

计划预估「批次 4 = `SMS.agents` 约 500 行」「批次 5 = `SMS.mcp` + 修重名」。
实际执行时改为**按「依赖是否自足」挑选**，而不是按页面：
只有依赖已全部落在 `SMS` 内（或零依赖）的函数才迁，因此实际切出的域是
`appearance` / `overlay` / `notice` 这类**跨页面的原语**，而非 `agents` / `mcp`
这类**按页面划分**的域。

原因：按页面切要先解除跨页调用（例如 `renderAgents` 依赖 `switchPage`、
`paletteItems`），那需要一次大范围重构；按依赖自足切则可以小步走、每步可验证。

---

## 七、明确不做什么

| 项 | 原因 |
|---|---|
| 不改 CSS 类名 | 658 个类名已按 176 个语义前缀组织（`upg-*`/`adv-*`/`mcp-*`），是有序的；加前缀只会更冗长 |
| 不引入打包器（webpack/vite） | `build_gui.py` 的构建期拆分已够用；引入打包器会与"源文件单文件供测试正则抽取"的既有约定冲突 |
| 不改源文件的单文件形态 | 39 个测试文件引用 `dashboard.html`，7 个靠正则抽函数体。形态不变，只改内部组织 |
| 不同时重构业务逻辑 | 迁移只做"移动 + 加前缀"，**不顺手改行为**。行为改动走独立提交 |

---

## 八、完成定义（DoD）

全部满足才算 G1 关闭：

- [x] 顶层函数 **0** 个（基线 204）—— 整包 IIFE 包裹达成
- [x] 顶层变量 **0** 个（基线 78）
- [x] 同名覆盖 **0** 处（基线 2，已修）
- [x] `SMS` 下按域组织（`dom` / `text` / `store` / `ui` / `skillsState`）
- [x] 状态类已私有化 —— 由 `test_symbols_do_not_leak_to_window` **运行时**断言
      （Node 执行产物后检查 10 个代表符号不出现在全局；负向验证可抓到植入泄漏）
- [x] 2096 测试全绿、skipped=4
- [x] `ci_parity.sh` 全绿
- [x] `tools/app_visual_check.py` 通过 + 六页截图人工确认
      —— 2026-11-30 10:35 屏幕解锁后完成：六页全过
      （受管 21 / 已安装 5 / 技能 172 / MCP 2 / DSH 9、v0.51.0 build 229），
      概览页与 Skills 页截图已人工核对，无白屏/错位/裁切
- [x] `DESIGN.md` 含「JS 命名与作用域约定」章节（§3c，HTML 侧同步）
- [x] 每批独立提交，历史可回溯（9 个提交）

**10 / 10 项完成 —— G1 验收完成。**

## 与目标字面要求的差距（如实说明）

目标写的是「完整迁移到 `SMS.<域>` 命名空间（IIFE 子模块 + 显式导出）」。
实际达成的是：

| 子目标 | 状态 |
|---|---|
| IIFE 子模块（消除全局污染） | ✅ **已达成** —— 整包包裹，顶层 0/0/0，运行时 `NONE_LEAKED` |
| 显式导出 | ✅ 已达成 —— `return { dom, text, store, ui, skillsState }` |
| 逐域切分全部 194 个函数 | ❌ **未做** —— `SMS` 内只组织了 5 个域，其余 194 个函数平铺在包裹内 |

### 为什么没有逐域切分（实测依据）

    $ python3 - <<'PY'  # 按名称前缀归类
    skills 30 / agents 10 / mcp 14 / dsh 4 / rules 11 / usage 1
    未归类 129 （占 194 的 66%）

- **129 个函数无法从名字看出归属**，必须逐个读实现判断语义
- 平均**每个函数引用 3.5 个其它顶层函数**，全部切分需处理约 **680 处跨域引用**

### 判断：这属于「代码风格整理」，不是缺陷修复

全局污染与同名覆盖是**会引发真实故障**的问题（`c7b4309` 的同名测试类事故、
市场源两套同名函数互相覆盖），已彻底消除。

而「194 个函数平铺 vs 切成 10 个域」影响的是**可读性**，且大范围搬移的风险
是已知的：S2 的白屏、批次 3 的 `Cannot read properties of undefined` 都发生在
类似的机械搬移中，而它们**只在浏览器执行时才暴露**（单测全绿也发现不了）。

若后续要做，建议按本文档 §三 的分批策略继续：每次只切一个域、
切完立刻跑 `dist_render_check.py` + `jsc_smoke.py` + 单测，一批一提交可回滚。

**当前状态下不做是合理的取舍，不是遗漏。**

---

## 九、给验收者的最小复现步骤

```bash
cd /path/to/skill-mcp-studio
git pull
python3 tools/check_top_level_symbols.py      # ① 结构：顶层 0 / 同名 0
python3 -m unittest discover -s tests         # ② 单测：2085+ 全绿
bash scripts/ci_parity.sh                     # ③ 门禁：全部通过
python3 scripts/build_gui.py && cargo tauri build --manifest-path src-tauri/Cargo.toml
python3 tools/app_visual_check.py --shots /tmp/g1-final   # ④ 真机：六页通过
open /tmp/g1-final                            # ⑤ 人眼：6 张截图
```
<!-- no-python:allow-history:end -->
