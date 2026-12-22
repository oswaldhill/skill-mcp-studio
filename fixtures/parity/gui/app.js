

"use strict";
/* ═══════════════════════════════════════════════════════════════════════
   全量作用域包裹（G1 收敛，2026-11-30）

   原先本文件把 194 个函数与 61 个变量全部声明在顶层 —— 它们实际都成了
   `window` 上的全局成员。这个 IIFE 把它们一次性收进私有作用域：

      顶层可见：无（本 IIFE 不向外导出任何东西）
      内部可见：原有的一切，彼此照旧互相调用

   ## 为什么可以安全包裹（已逐项验证）

   | 检查项 | 结果 |
   |---|---|
   | `window.x = ...` 主动赋值 | 0 处 |
   | 依赖全局函数名的 `setTimeout("foo()")` | 0 处 |
   | HTML 里的内联事件属性（`onclick="..."`） | 0 处 |
   | 其它文件引用本文件的全局符号 | 无（popover.html 独立） |

   三者皆零，说明没有代码依赖「顶层即全局」这一事实。

   ## 为什么这条路径比逐个搬函数更稳

   逐批把函数搬进 `SMS.<域>` 的方案需要处理「函数之间互相调用」的可见性
   以及「访问器与闭包初始化顺序」等细节，每一批都可能踩到 TDZ 或作用域问题
   （批次 3 就因此失败过一次）。整体包裹把这些问题一次性消掉：
   **所有代码仍在同一个作用域里，只是那个作用域从「全局」变成了「函数内」**。

   `SMS` 命名空间（下方）继续作为内部的组织手段保留 —— 它让「哪块代码属于
   哪个域」一目了然，只是不再承担「隔离全局」的职责，因为包裹已经做到了。
   ═══════════════════════════════════════════════════════════════════════ */
(function () {

  /* ═══ CLI 缺失检测（2026-12-08）═══
     ## 为什么必须放在 <script> 最前面
     这些声明被 `runCli`（定义在文件中部）与启动流程（文件末尾）共用。
     起初放在 `tauriInvoke` 旁边（文件后段），而 `runCli` 定义在更前面 ——
     `let` / `function` 声明有**暂时性死区**，`runCli` 执行时尚未初始化，
     真机连续报三次 `Can't find variable`（变量、判定函数、渲染函数各一次）。
     ## 保证
     放在所有函数定义之前 → 任何调用点都已就绪。 */

  /* CLI 是否缺失（2026-12-08）。
     ## 为什么放在最外层
     它同时被 `runCli`（深层 IIFE）和启动流程（浅层）读写。
     起初声明在 `showCliMissing` 旁边（嵌套深度 4），而 `runCli` 在深度 2 ——
     `runCli` 里的赋值写到了未声明的变量上，真机报
     `Can't find variable: _CLI_MISSING`。
     ## 用途
     记录「一次失败是因为 CLI 没装」，让启动流程据此渲染引导页，
     而不是对每次失败都弹一个模态框。 */
  let _CLI_MISSING = false;
  let _CLI_MISSING_MSG = "";

  /* 从各种错误文本里认出「CLI 未安装」。
     与上面的标志同层：`runCli`（深层）与启动流程（浅层）都要用。 */
  function _looksLikeMissingCli(s) {
    return /无法启动|请先安装 CLI|pipx install|No such file or directory/i.test(String(s || ""));
  }

    /* CLI 缺失时的专属引导页（2026-12-08）。
       ## 用户实测的困惑
       > 在其他设备上打开提示什么？没有任何提示，也没有任何数据，
       > 是什么情况？需要怎么做？

       真实情况：这个 App 是**管理界面**，所有数据都来自 Python CLI
       （`skill-mcp-studio`）。新设备上没装 CLI，于是：
       · 所有列表为空
       · 语言包也取不到（也走 CLI）→ 界面变成裸键名
       · 只弹一个塞满 `No such file or directory (os error 2)` 的模态框

       用户既不知道发生了什么，也不知道该做什么。

       ## 现在
       识别出「CLI 未安装」这一类失败，渲染一屏**可执行的引导**：
       原因一句话 + 三条安装命令（可复制）+ 装完后的重试按钮。
       技术细节收进 `<details>`，需要排查时才展开。 */
    function showCliMissing(reason) {
      /* 只用原生 API（2026-12-08）。
         本函数被提到 <script> 最前面以解决 TDZ，此时 `$` / `escapeHtml`
         都还没定义（它们在里层 IIFE 里）。全部改用原生实现，
         保证「CLI 缺失」这条最坏路径也能渲染。

         ## 为什么不能直接写 main.innerHTML
         上一版这么写过，后果是**把整个 <main> 换掉**，`#agents-list` /
         `#skills-list` 等容器全部消失。用户装好 CLI 点「已安装，重新检测」时，
         `renderAgents()` 找不到容器 → 抛
         `TypeError: null is not an object (evaluating 'el.innerHTML = ...')`。
         ## 现在
         引导页放进独立浮层，原有 DOM 完全不动；检测成功后只需移除浮层。 */
      const esc = (s) => String(s == null ? "" : s)
        .replace(/&/g, "&amp;").replace(/</g, "&lt;")
        .replace(/>/g, "&gt;").replace(/"/g, "&quot;");

      // 已有就替换内容，避免重复叠加
      let host = document.getElementById("cli-setup-root");
      if (!host) {
        host = document.createElement("div");
        host.id = "cli-setup-root";
        const main = document.querySelector("main");
        if (!main) return;
        main.appendChild(host);
      }

      const raw = String(reason || "");
      const cmds = [
        { label: "pipx（推荐）", cmd: "pipx install skill-mcp-studio" },
        { label: "pip 用户级", cmd: "pip3 install --user skill-mcp-studio" },
        { label: "Homebrew", cmd: "brew install skill-mcp-studio" },
      ];
      const cards = cmds.map((c) => `
        <div class="cli-setup-row">
          <span class="cli-setup-label">${esc(c.label)}</span>
          <code class="cli-setup-cmd">${esc(c.cmd)}</code>
          <button class="ghost sm" data-copy="${esc(c.cmd)}">复制</button>
        </div>`).join("");

      host.innerHTML = `
        <div class="cli-setup">
          <h2 class="cli-setup-title">需要先安装命令行工具</h2>
          <p class="cli-setup-lead">
            Skill MCP Studio 是一个管理界面，所有数据都来自
            <code>skill-mcp-studio</code> 命令行工具。这台机器上还没有安装它，
            所以看不到任何内容。
          </p>
          <div class="cli-setup-block">
            <div class="cli-setup-head">任选一种方式安装（在「终端」里执行）</div>
            ${cards}
          </div>
          <div class="cli-setup-actions">
            <button class="primary" data-action="recheck-cli">已安装，重新检测</button>
            <button class="ghost" data-action="open-cli-docs">查看安装文档</button>
          </div>
          <details class="cli-setup-more">
            <summary>技术细节（排查用）</summary>
            <pre class="cli-setup-raw">${esc(raw.slice(0, 800))}</pre>
          </details>
        </div>`;
    }

    /* 移除引导浮层（CLI 就绪后调用）。 */
    function hideCliSetup() {
      const host = document.getElementById("cli-setup-root");
      if (host) host.remove();
    }

/* ═══════════════════════════════════════════════════════════════════════
   SMS 命名空间（G1）

   目标：把原先散落的顶层函数与变量收进 `SMS.<域>`，消除全局污染与
   「同名静默覆盖」。验收标准见 docs/reviews/G1-实施计划-JS命名空间化.md。

   批次 1（本批）：L0 基础设施 —— 纯函数与 localStorage 包装。
   垫片说明：本批先在顶层保留同名别名（`const $ = SMS.dom.$`），
   使 817 处既有调用点**零改动**。别名将在批次 8 统一收敛为显式解构，
   并由 tests/test_js_namespace_budget.py 锁定「顶层符号只减不增」。
   ═══════════════════════════════════════════════════════════════════════ */
/* 自动统计配置：**必须**在 SMS 骨架之前声明 ——
   SMS 内的 renderSettings 会读它，const 有 TDZ，
   声明若在其后，页面加载即抛 ReferenceError。 */

const USAGE_AUTO_KEY = "skill-mcp-usage-auto-min";
const USAGE_AUTO_DEFAULT = 15;          // 分钟；0 = 关闭自动统计
const USAGE_AUTO_OPTS = [0, 5, 15, 30, 60];
const SMS = (() => {
  /* ── L0-a dom：DOM 查询与转义（纯函数，无状态）── */
  const dom = (() => {
    const $ = (id) => document.getElementById(id);
    const escapeHtml = (v) => String(v == null ? "" : v)
      .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;").replace(/'/g, "&#39;");
    return { $, escapeHtml };
  })();

  /* ── L0-b text：终端输出清洗（纯函数）── */
  const text = (() => {
    /** 去掉 ANSI 颜色/控制序列与回车符，供把 CLI 输出贴进 DOM 前使用。 */
    function stripAnsi(s) {
      if (s == null) return "";
      return String(s)
        .replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "")
        .replace(/\x1b\][^\x07]*(?:\x07|\x1b\\)/g, "")
        .replace(/\r/g, "");
    }
    /* ── 路径缩写与相对时间（批次 10）──
       `_shortPath` 只缩写带 `…` 的固定长前缀（`/Applications/…` 这类替换会改变
       路径字面含义，用户会以为真实路径就是缩写后的样子）；
       `backupTimeAgo` 把「2026-11-29 14:03」转成「3 小时前」。 */
    function _shortPath(p) {
      if (!p) return "";
      return String(p)
        .replace(/^~\/Library\/Application Support\//, "~/Library/…/")
        .replace(/^~\/AppData\/Roaming\//, "~/AppData/…/");
      // 只缩写带 `…` 的固定长前缀：`/Applications/…` 这类替换会改变路径字面含义，
      // 用户会以为真实路径就是缩写后的样子。
    }

    function backupTimeAgo(text) {
      const ts = Date.parse(String(text || "").replace(" ", "T"));
      if (!Number.isFinite(ts)) return "";
      const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
      if (diff < 60) return "刚刚";
      if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
      if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
      return t("time.daysAgo", { n: Math.floor(diff / 86400) });
    }

    /* 状态/枚举 → 中文文案（批次 11）：
       `_sharedStateLabel` 共享约束的同步状态；`linkFormText` 符号链接形态。 */
    function _sharedStateLabel(state) {
      return {
        current: ["ok", "已同步"],
        covered: ["ok", "语义已一致"],
        stale: ["warn", "内容过期"],
        absent: ["", "未包含"],
        missing: ["warn", "文件不存在（可写入）"],
        dir: ["", "目录跳过"],
      }[state] || ["", state || "未知"];
    }

    function linkFormText(f) {
      return f === "root" ? "整目录链接" : (f === "per_skill" ? "逐技能链接" : (f === "mixed" ? "未链接（独立目录）" : "无数据"));
    }

    // `t` 一并导出：IIFE 外（如 DSH_KIND_LABEL 的 getter）需要它取翻译。
    // `t` 是 IIFE 顶层的 function 声明，声明提升保证了此处引用有效。
    return { stripAnsi, _shortPath, backupTimeAgo, _sharedStateLabel, linkFormText, t };
  })();

  /* ── L0-c store：localStorage 包装（隐私模式下静默降级）── */
  const store = (() => {
    /** 读；不可用或未设置时返回 def。 */
    function loadStore(key, def) {
      try { const v = localStorage.getItem(key); return v == null ? def : v; }
      catch (e) { return def; }
    }
    /** 写；隐私模式抛异常时忽略（持久化失败不该中断交互）。 */
    function saveStore(key, val) {
      try { localStorage.setItem(key, val); }
      catch (e) { /* 隐私模式忽略 */ }
    }
    return { loadStore, saveStore };
  })();

  /* ── L1-a ui：交互层私有状态（批次 2，逐步迁入）──
     当前为**空壳**：状态仍留在顶层，遵循「先建容器、验证无恙、再搬引用」
     的小步策略。批次 2 完成时这些访问器将接管全部读写。 */
  const ui = (() => {
    let pendingConfirm = null;
    let progressSteps = [];
    let busyTimer = null;
    let busyPoll = null;
    let busyCancelled = false;

    /* ── 通用渲染小件（批次 11）──
       `statusTag` 把 SKILL_STATUS 映射成带色标签；`statCard` 是概览页统计卡。 */
    function statusTag(status) {
      const st = SKILL_STATUS[status] || { label: status || "未知", cls: "" };
      return `<span class="tag ${st.cls}">${escapeHtml(st.label)}</span>`;
    }

    function statCard(num, lbl, cls, accent, tip) {
      return `<div title="${escapeHtml(tip || "")}" class="stat-card${accent ? " accent" : ""}">`
        + `<div class="num ${cls || ""}">${num}</div><div class="lbl">${escapeHtml(lbl)}</div></div>`;
    }

    /* ── L1-f 类型配色与状态点（批次 9）──
       `TYPE_COLORS` 是三种客户端类型的主色；`_typeColor` 按包含关系取色，
       `dotFor` 把安装状态映射成圆点色（ok/warn/faint）。 */
    const TYPE_COLORS = {
      "AI IDE": "#2563EB",
      "IDE Plugin": "#7C3AED",
      "AI Agent": "#059669",
    };

    function _typeColor(type) {
      for (const [k, v] of Object.entries(TYPE_COLORS)) if ((type||"").includes(k)) return v;
      return "var(--muted)";
    }

    function dotFor(installed, state) {
      if (state === "config_only") return "warn";
      return installed ? "ok" : "faint";
    }

    function showBanner(kind, text) {
      const k = NOTICE_META[kind] ? kind : "info";
      modalNotice(k, NOTICE_META[k].label, text);
    }

    function mountModal(html) {
      const modal = $("modal-root");
      modal.innerHTML = html;
      _normalizeFormModal(modal);
      _ensureDialogA11y(modal);
      _bindBackdropClose(modal);
      // 必须走 showModal()：结果面板（使用分析）本身是 top layer 的 <dialog>，
      // 而 top layer 内的元素一律绘制在所有普通浮层之上。确认框若还留在普通文档流里，
      // 被面板整个盖住——用户点了按钮却"什么都没发生"。
      openOverlay(modal);
      const focusEl = modal.querySelector("input, select, textarea, button");
      if (focusEl) focusEl.focus();
    }

    function closeModal() {
      if (_pendingConfirm) { const settle = _pendingConfirm; _pendingConfirm = null; settle(); }
      const modal = $("modal-root");
      modal.innerHTML = "";
      closeOverlay(modal);
    }

    function modalNotice(kind, title, message, opts) {
      const meta = NOTICE_META[kind] || NOTICE_META.info;
      const safeTitle = escapeHtml(title || meta.label);
      const body = message == null ? "" : String(message);
      const o = opts || {};
      // 结论 / 下一步分开渲染（见 _splitNotice）
      const parts = _splitNotice(body);
      const splitHtml = parts.next
        ? `<div class="notice-action"><span class="notice-action-icon" aria-hidden="true">›</span>${escapeHtml(parts.next)}</div>`
        : "";
      const statsHtml = _noticeStatsHtml(o.stats);
      const actionHtml = o.action
        ? `<div class="notice-action"><span class="notice-action-icon" aria-hidden="true">›</span>${escapeHtml(String(o.action))}</div>`
        : "";
      // 可点的附加动作：o.action 只是文字，用户常照着找却找不到入口。
      const ex = o.extraAction;
      const extra = ex && ex.action
        ? `<div class="notice-extra"><button class="btn-soft" data-action="${escapeHtml(ex.action)}">${escapeHtml(ex.label || "处理")}</button></div>`
        : "";
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card notice-card notice-${kind}" role="dialog" aria-modal="true" aria-label="${safeTitle}" tabindex="-1">
        <div class="cfm-icon notice-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="20" height="20">${meta.path}</svg></div>
        <div class="cfm-title">${safeTitle}</div>
        ${parts.lead ? `<div class="cfm-msg notice-msg">${renderNoticeBody(parts.lead)}</div>` : ""}
        ${splitHtml}
        ${statsHtml}
        ${actionHtml}
        ${extra}
        <div class="actions">
          <button class="cfm-btn-cancel" id="notice-ok" data-i18n="btn.close">${t("btn.close")}</button>
        </div>
      </div></div>`);
      const btn = $("notice-ok");
      if (btn) {
        btn.onclick = closeModal;
        // 焦点落到出口按钮：键盘用户按回车即可关闭，不必先 Tab 过去
        try { btn.focus(); } catch (e) {}
      }
    }

    function confirmModal(title, message, danger, confirmText) {
      return new Promise((resolve) => {
        let settled = false;
        const settle = (val) => { if (!settled) { settled = true; _pendingConfirm = null; resolve(val); } };
        _pendingConfirm = () => settle(false);
        // 图标统一走 NOTICE_META 的描边 SVG（与 modalNotice 同一套），
        // 不再用字面 "!" 字符——各系统字体下磅值不一，且与通知弹框的图标风格割裂。
        const iconPath = danger ? NOTICE_META.warn.path : NOTICE_META.info.path;
        const iconHtml = `<div class="cfm-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="20" height="20">${iconPath}</svg></div>`;
        // v0.31.0：danger 只是视觉强调（红色按钮），确认文案可自定义——
        // 升级是覆盖性写操作该用红色，但按钮写死「确认删除」会误导
        // （用户截图反馈「升级服务为什么是确认删除」）。
        const yesText = confirmText || (danger ? "删除" : "确定");
        // 走 mountModal 而不是直接写 innerHTML：必须 showModal() 进入 top layer，
        // 否则会被同为 top layer 的结果面板整个盖住（用户看不到确认框）。
        mountModal(`<div class="modal-backdrop"><div class="modal cfm-card ${danger ? "cfm-danger" : "cfm-info"}" role="dialog" aria-modal="true" aria-label="${escapeHtml(title)}" tabindex="-1">
          ${iconHtml}
          <div class="cfm-title">${escapeHtml(title)}</div>
          <div class="cfm-msg">${escapeHtml(message)}</div>
          <div class="actions">
            <button class="cfm-btn-cancel" id="cfm-no" data-i18n="btn.cancel">${t("btn.cancel")}</button>
            <button class="${danger ? "cfm-btn-danger" : "cfm-btn-primary"}" id="cfm-yes">${escapeHtml(yesText)}</button>
          </div>
        </div></div>`);
        $("cfm-no").onclick = () => { settle(false); closeModal(); };
        $("cfm-yes").onclick = () => { settle(true); closeModal(); };
      });
    }

    function cliErrDetail(res) {
      if (!res) return "run_cli 无返回";
      const err = stripAnsi(res.stderr || "").trim();
      if (err) return err;
      const out = stripAnsi(res.stdout || "").trim();
      return out ? out.slice(0, 1600) : `退出码 ${res.code}`;
    }

    function cliFailLines(res) {
      // 从 stdout 里挑出仅有的失败/拒绝行，去掉符号噪音，供失败态精简展示。
      if (!res) return "";
      const out = stripAnsi(res.stdout || "");
      if (!out.trim()) return stripAnsi(res.stderr || "").trim();
      const lines = out.split("\n")
        .map((l) => l.trim())
        .filter((l) => l && /❌|Refused|failed|error|失败|拒绝/i.test(l))
        .map((l) => l.replace(/[\u2600-\u27BF\uFE0F\uD83C-\uDBFF\uDC00-\uDFFF]/g, "").trim());
      return lines.join("\n").slice(0, 1600) || stripAnsi(res.stderr || "").trim().slice(0, 1600);
    }

    function setBusyProgress(p) {
      const wrap = $("busy-progress");
      const fill = $("busy-bar-fill");
      const pctEl = $("busy-pct");
      if (!wrap) return;
      if (!p || !p.total) { wrap.classList.add("hidden"); return; }
      wrap.classList.remove("hidden");
      if (fill) fill.style.width = (p.pct || 0) + "%";
      if (pctEl) pctEl.textContent = `${p.phase || "处理中"} ${p.done}/${p.total} · ${p.pct || 0}%`;
    }

    function hideBusy() {
      clearInterval(_busyTimer); _busyTimer = null;
      clearInterval(_busyPoll); _busyPoll = null;
      const el = $("busy-root"); if (el) closeOverlay(el);
    }
    function applyNavGroup(g, collapsed) {
      const lbl = document.querySelector('.nav-group-label[data-group="' + g + '"]');
      if (!lbl) return;
      lbl.classList.toggle("collapsed", collapsed);
      lbl.setAttribute("aria-expanded", String(!collapsed));
      let n = lbl.nextElementSibling;
      while (n && !n.classList.contains("nav-group-label")) {
        if (n.classList.contains("nav-item")) n.classList.toggle("hidden-by-group", collapsed);
        n = n.nextElementSibling;
      }
    }

    /* 侧栏分组初始化（批次 13）：读保存的折叠态并绑定点击。 */
    function initNavGroups() {
      document.querySelectorAll(".nav-group-label").forEach((lbl) => {
        const g = lbl.dataset.group;
        applyNavGroup(g, loadStore("navgroup-" + g, "0") === "1");
        lbl.addEventListener("click", () => {
          const cur = loadStore("navgroup-" + g, "0") === "1";
          saveStore("navgroup-" + g, cur ? "0" : "1");
          applyNavGroup(g, !cur);
        });
      });
    }

    /* ── 首页视图与路径气泡的小工具（第⑤步）──
       `_groupBy` 按 key 分组；`_hexToRgba` 把 #RRGGBB 转 rgba()；
       `showThTip` 表头说明气泡；`togglePathPop` 路径弹层；
       `copyTextToClipboard` 复制到剪贴板（带降级）。 */
    function _groupBy(list, fn) {
      const m = new Map();
      list.forEach(item => { const k = fn(item); if (!m.has(k)) m.set(k, []); m.get(k).push(item); });
      return [...m.entries()];
    }

    function _hexToRgba(hex, alpha) {
      if (!hex || hex[0] !== "#") return null;
      let h = hex.slice(1);
      if (h.length === 3) h = h.split("").map((c) => c + c).join("");
      const n = parseInt(h, 16);
      if (Number.isNaN(n) || h.length !== 6) return null;
      return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${alpha})`;
    }

    function showThTip(th) {
      const root = $("pop-root");
      if (!root || !th.dataset.help) return;
      const r = th.getBoundingClientRect();
      const rows = th.dataset.help.split("|")
        .map((line) => {
          if (line.startsWith("#")) {
            const items = line.slice(1).split(";").map((item) => {
              const ci = item.indexOf(":");
              const spec = ci < 0 ? "" : item.slice(0, ci);
              const label = ci < 0 ? item : item.slice(ci + 1);
              const di = spec.indexOf(".");
              const icon = di < 0 ? spec : spec.slice(0, di);
              const color = di < 0 ? "" : spec.slice(di + 1);
              const glyph = icon
                ? `<span class="al-ico ${color}" aria-hidden="true">${ICONS[icon] || ""}</span>`
                : `<span class="tt-dot ${color}" aria-hidden="true"></span>`;
              return `<span class="tt-item">${glyph}<span>${escapeHtml(label)}</span></span>`;
            }).join("");
            return `<div class="tt-legend">${items}</div>`;
          }
          const i = line.indexOf("=");
          if (i < 0) return `<div class="tt-row"><span>${escapeHtml(line)}</span></div>`;
          return `<div class="tt-row"><span class="tt-k">${escapeHtml(line.slice(0, i + 1))}</span>`
               + `<span>${escapeHtml(line.slice(i + 1).trim())}</span></div>`;
        }).join("");
      root.innerHTML = `<div class="th-tip" id="th-tip" role="tooltip" style="left:${Math.round(r.left)}px;top:${Math.round(r.bottom + 6)}px">${rows}</div>`;
      // 超出右边界时左移，避免被窗口裁掉
      const tip = $("th-tip");
      if (tip) {
        const over = tip.getBoundingClientRect().right - window.innerWidth + 12;
        if (over > 0) tip.style.left = `${Math.round(r.left - over)}px`;
      }
    }

    function togglePathPop(btnEl, kindOverride) {
      const root = $("pop-root");
      if (!root) return;
      if (root.innerHTML) { root.innerHTML = ""; return; }
      const kind = kindOverride || btnEl.dataset.popkind;
      const name = btnEl.dataset.name;
      const a = (SNAP && SNAP.agents || []).find((x) => x.name === name);
      if (!a) return;
      const labelMap = {
        app: "APP 应用", cli: "CLI 命令", config: "CONFIG 配置", mcp: "MCP 端点",
        install: "安装证据", skills: "技能目录", rules: "约束文件",
      };
      const title = `${name} · ${labelMap[kind] || kind.toUpperCase()}`;
      let items;
      let hint = "点击路径复制到剪贴板";
      if (kind === "mcp") {
        items = (a.mcp_attach && a.mcp_attach.length) ? a.mcp_attach : [];
      } else if (kind === "install") {
        // 安装证据 = 三组证据并集：判「为什么算已安装 / 为什么算未安装」时看这里。
        items = [...(a.app_paths || []), ...(a.cli_paths || []), ...(a.config_paths || [])];
        hint = "应用包 / CLI / 配置文件，命中任一即视为已安装";
      } else if (kind === "skills") {
        items = a.skills_paths || a.expanded_paths || [];
        hint = a.installed
          ? "点击在访达中显示；右侧图标复制路径"
          : "该客户端未安装，以下为注册表声明位置（不可打开）";
      } else if (kind === "rules") {
        // 约束文件：逐条列出路径 + 是否存在，点一条直接打开只读预览。
        const row = ((typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || [])
          .find((r) => r.name === name);
        const paths = (row && row.paths) || [];
        items = paths.map((x) => x.path);
        hint = "点击路径打开只读预览";
        const listHtml2 = paths.length
          ? paths.map((x, i) => `<button type="button" class="pp-item" data-action="view-rules"
              data-client="${escapeHtml(name)}" data-index="${i}">${ICONS.info}<span>${escapeHtml(_shortPath(x.path))}${x.exists ? "" : t("state.notConfigured")}</span></button>`).join("")
          : '<div class="pp-empty">' + t("auto.865ef5bd") + '</div>';
        const rect2 = btnEl.getBoundingClientRect();
        $("pop-root").innerHTML = `<div class="path-pop" style="left:${Math.min(Math.max(12, rect2.left), window.innerWidth - 332)}px;top:${rect2.bottom + 6}px">
          <div class="pp-head"><span class="pp-title">${escapeHtml(title)}</span><span class="pp-sub">${paths.length}</span></div>
          <div class="pp-body">${listHtml2}</div>
          <div class="pp-hint">${escapeHtml(hint)}</div>
        </div>`;
        return;
      } else {
        items = { app: a.app_paths, cli: a.cli_paths, config: a.config_paths }[kind] || [];
      }
      /* 路径项（2026-12-02 用户要求「目录按钮需要支持直接打开跳转」）。
         ## 行为变更
         原来点一下只是**复制**到剪贴板，提示写着「复制后可粘贴到访达」——
         用户明确说不该这样，要能直接跳过去。
         ## 现在
         主按钮 = 在访达里显示（`reveal_path`）；右侧小按钮 = 复制路径。
         两个动作分开，因为「打开」是常用路径，「复制」是备用。
         ## 为什么要区分「目录」与「文件」
         目录用 `reveal_path` 会**选中该目录本身**；文件则是在其所在目录里选中它。
         两者都用 `open -R`，语义都对。 */
      const listHtml = (items && items.length)
        ? items.map((p) => `<div class="pp-row">`
            + `<button type="button" class="pp-item" data-reveal="${escapeHtml(p)}" title="在访达中显示">${ICONS.reveal}<span>${escapeHtml(p)}</span></button>`
            + `<button type="button" class="pp-copy" data-copy="${escapeHtml(p)}" title="复制路径" aria-label="复制路径 ${escapeHtml(p)}">${ICONS.copy}</button>`
            + `</div>`).join("")
        : '<div class="pp-empty" data-i18n="empty.notDetected">' + t("empty.notDetected") + '</div>';
      const rect = btnEl.getBoundingClientRect();
      const left = Math.min(Math.max(12, rect.left), window.innerWidth - 332);
      const top = rect.bottom + 6;
      root.innerHTML = `<div class="path-pop" style="left:${left}px;top:${top}px">
        <div class="pp-head"><span class="pp-title">${escapeHtml(title)}</span><span class="pp-sub">${items ? items.length : 0}</span></div>
        <div class="pp-body">${listHtml}</div>
        <div class="pp-hint">${escapeHtml(hint)}</div>
      </div>`;
    }

    /* 在系统文件管理器里显示一个本地路径（2026-12-02）。
       ## 为什么不是 window.open
       本地路径不是 URL，`window.open('file:///...')` 会被浏览器安全策略拦掉，
       Tauri 的 `open_url` 也刻意只允许 http(s)。
       走专门的 `reveal_path` 命令：它只接受**已存在的绝对路径**，
       且 macOS 上用的是 `open -R`（在访达里选中）而**不是** `open`（会执行）。
       ## 失败处理
       路径不存在时给出明确提示而不是静默 —— 技能目录被删过是常见情况。 */
    async function revealPath(path) {
      let target = String(path || "").trim();
      if (!target) return;
      // `~` 展开：Rust 侧只接受绝对路径（相对路径会以进程 cwd 解析，不可预期）。
      // 快照里的路径是 `~/.dsh/skills` 这类写法，必须先展开成绝对路径。
      // 用既有的 `_homeDir()`（内部缓存了 home_dir 调用），不重复发 IPC。
      if (target === "~" || target.startsWith("~/")) {
        const home = await _homeDir();
        if (!home) {
          modalNotice("err", "无法定位主目录", "请在桌面 App 内重试，或直接复制路径后手动打开");
          return;
        }
        target = target === "~" ? home : home + target.slice(1);
      }
      if (!tauriInvoke) {
        modalNotice("warn", "请注意", "浏览器预览模式无法打开本地目录，请在桌面 App 内操作");
        return;
      }
      try {
        await tauriInvoke("reveal_path", { path: target });
      } catch (err) {
        const msg = String((err && err.message) || err || "");
        // Rust 侧把「不存在」写成固定前缀，这里转成人话
        const reason = /不存在/.test(msg) ? "路径不存在（可能已被删除或移动）" : msg || "未知错误";
        modalNotice("err", "打开失败", `${reason}\n\n${target}`);
      }
    }


    function copyTextToClipboard(text) {
      const done = (ok) => showBanner(ok ? "ok" : "err", ok ? `已复制：${text}` : "复制失败，请检查剪贴板权限");
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(() => done(true)).catch(() => {
          try {
            const ta = document.createElement("textarea");
            ta.value = text; document.body.appendChild(ta); ta.select();
            document.execCommand("copy"); document.body.removeChild(ta); done(true);
          } catch (_) { done(false); }
        });
      } else done(false);
    }

    /* ── 第 1 轮批量（12 个零依赖函数）── */
    function closePop() { PALETTE.open = false; $("pop-root").innerHTML = ""; }

    function hideThTip() {
      const root = $("pop-root");
      if (root && root.querySelector(".th-tip")) root.innerHTML = "";
    }

    function setInlineBusy(label) {
      showBusy(label);
    }

    function showSkeleton() {
      const skCard = (n) => Array.from({ length: n }, () =>
        '<div class="card card-skeleton"><div class="sk-line" style="width:45%"></div>'
        + '<div class="sk-line" style="width:65%"></div><div class="sk-line"></div>'
        + '<div class="sk-line" style="width:80%"></div></div>').join("");
      // 表格骨架：形状对齐技能表（名称 / 分类 / 同步 / 用途 / 启用 / 操作）
      const skRow = (n) => Array.from({ length: n }, () =>
        '<tr class="sk-row"><td colspan="6"><div class="sk-line"></div></td></tr>').join("");
      const set = (id, html) => { const el = $(id); if (el) el.innerHTML = html; };
      set("agents-list", '<div class="cards">' + skCard(6) + "</div>");
      set("skills-list", '<table class="skill-table"><tbody>' + skRow(5) + "</tbody></table>");
      set("mcp-clients", '<div class="cards">' + skCard(3) + "</div>");
      set("dsh-body", '<div class="cards">' + skCard(3) + "</div>");
    }

    /* 骨架加载失败时的落地态（2026-11-30 评审 M3）。

       原来 `showSkeleton()` 之后的所有失败分支只 `showBanner` + `return`，
       **不重绘** —— 而骨架已经把 4 个容器写满，于是 CLI 未装或超时时，
       概览/技能/MCP/DSH 四页停在不动的骨架，视觉上等同「一直在加载」，
       用户无从判断是慢还是坏了。

       这里把骨架替换成明确的失败提示。刻意**不做重试按钮**：顶部横幅已有
       诊断信息，重试由用户点「刷新」即可，不再造一套状态。 */
    function showLoadFailure(reason) {
      const card = (title, hint) =>
        `<div class="card"><div class="empty"><strong>${title}</strong>`
        + `<div class="hint" style="margin-top:var(--gap-1)">${hint}</div></div></div>`;
      const msg = reason ? `（${String(reason).slice(0, 120)}）` : "";
      const set = (id, html) => { const el = $(id); if (el) el.innerHTML = html; };
      set("agents-list", card("未能加载 Agent 列表", "数据未取到" + msg + "，点右上角「刷新」重试。"));
      set("skills-list", card("未能加载技能列表", "数据未取到" + msg + "，点右上角「刷新」重试。"));
      set("mcp-clients", card("未能加载 MCP 客户端", "数据未取到" + msg + "，点右上角「刷新」重试。"));
      set("dsh-body", card("未能读取 DSH 插件", "数据未取到" + msg + "，点「重新读取」重试。"));
    }

    function showToast(kind, text, opts = {}) {
      const root = $("toast-root");
      if (!root) return;
      const el = document.createElement("div");
      el.className = "toast " + kind;
      const ico = opts.loading
        ? '<span class="t-ico t-spin">' + ICONS.info + '</span>'
        : '<span class="t-ico">' + (ICONS[kind] || ICONS.info) + '</span>';
      el.innerHTML = ico + '<span class="t-msg"></span>';
      el.querySelector(".t-msg").textContent = text;
      root.appendChild(el);
      if (!opts.persist) {
        const ttl = kind === "err" ? 6000 : 3200;
        setTimeout(() => {
          el.style.transition = "opacity .2s var(--ease), transform .2s var(--ease)";
          el.style.opacity = "0"; el.style.transform = "translateY(6px)";
          setTimeout(() => el.remove(), 200);
        }, ttl);
      }
      return el;
    }

    function confirmTypedKeyModal(title, message, keyName) {
      return new Promise((resolve) => {
        mountModal(`<div class="modal-backdrop"><div class="modal cfm-card cfm-danger">
          <div class="cfm-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="20" height="20">${NOTICE_META.warn.path}</svg></div>
          <div class="cfm-title">${escapeHtml(title)}</div>
          <div class="cfm-msg">${escapeHtml(message)}</div>
          <div class="cfm-typed"><input id="cfm-typed-input" type="text" autocomplete="off" spellcheck="false"
            placeholder="输入 ${escapeHtml(keyName)} 以确认" aria-label="输入条目名以确认" /></div>
          <div class="actions">
            <button class="cfm-btn-cancel" id="cfm-no" data-i18n="btn.cancel">${t("btn.cancel")}</button>
            <button class="cfm-btn-danger" id="cfm-yes" disabled data-i18n="btn.delete">${t("btn.delete")}</button>
          </div>
        </div></div>`);
        const input = $("cfm-typed-input");
        const yes = $("cfm-yes");
        input.oninput = () => { yes.disabled = input.value.trim() !== keyName; };
        $("cfm-no").onclick = () => { closeModal(); resolve(false); };
        yes.onclick = () => { if (yes.disabled) return; closeModal(); resolve(true); };
      });
    }

    async function openExternal(url) {
      if (!url) return;
      // S5：scheme 白名单必须在**回退之前**。原来 open_url 被拒时不 return，而是继续
      // 落到 window.open(url)；而 url 来自 SKILL.md frontmatter（第三方内容），
      // escapeHtml 只解决 HTML 转义、不解决 scheme —— javascript:/file: 会走到平台。
      if (!/^https?:\/\//i.test(url)) {
        modalNotice("err", "操作失败", "仅支持 http(s) 链接");
        return;
      }
      if (tauriInvoke) {
        try { await tauriInvoke("open_url", { url }); return; }
        catch (err) {
          // 安全边界拒了它就不该再交给平台 —— 直接提示，不回退。
          console.error("open_url error:", err);
          modalNotice("err", "操作失败", "打开链接失败（已被安全边界拒绝或系统调用失败）");
          return;
        }
      }
      window.open(url, "_blank", "noopener");
    }

    function setDshNavCount(d) {
      const el = $("count-dsh");
      if (!el) return;
      const ok = d && !d.error && Array.isArray(d.profiles) && d.profiles.length > 0;
      el.textContent = ok ? String((d.summary || {}).plugins || 0) : "-";
    }

    /* 「更多」溢出菜单（2026-12-02）：把技能页 5 个低频入口从页头收进来。
       ## 为什么用菜单而不是继续平铺
       原来 8 个按钮同排：只读查看（来源视图/使用分析）、安装（市场/GitHub）、
       写操作（修复链接）混在一起，没有视觉优先级，也挤占表格宽度。
       ## 分组
       用 `pm-sep` 把「安装」「只读查看」「写操作」隔开 —— 修复链接会重写
       各客户端链接，不该和只读项挨着让人误点。 */

    function toggleSkillMenu(btnEl, skill) {
      const root = $("pop-root");
      if (!root) return;
      if (root.innerHTML) { root.innerHTML = ""; return; }
      const rect = btnEl ? btnEl.getBoundingClientRect() : null;
      const left = rect ? Math.max(12, rect.right - 176) : window.innerWidth - 200;
      const top = rect ? rect.bottom + 6 : 120;
      // v0.31.0：outdated 技能的 kebab 加「升级」项（升级入口之二；入口之一是
      // 更新列的可点击 tag——用户反馈「升级按钮融合到扩展按钮中」）
      const upgradable = SKILL_UPDATES && (SKILL_UPDATES[skill] || {}).state === "outdated";
      const upgradeItem = upgradable
        ? `<button class="pm-item" data-spm="upgrade" data-skill="${escapeHtml(skill)}">${ICONS.refresh}<span>${t("auto.b1b448ac")}</span></button>`
        : "";
      root.innerHTML = `<div class="pop-menu" style="left:${left}px;top:${top}px">
        <button class="pm-item" data-spm="detail" data-skill="${escapeHtml(skill)}">${ICONS.info}<span data-i18n="btn.viewDetail">${t("btn.viewDetail")}</span></button>
        ${upgradeItem}
        <button class="pm-item" data-spm="backup" data-skill="${escapeHtml(skill)}">${ICONS.box}<span>${t("auto.2aadd3e0")}</span></button>
        <button class="pm-item" data-spm="rollback" data-skill="${escapeHtml(skill)}">${ICONS.refresh}<span>${t("auto.6eda2df2")}</span></button>
        <button class="pm-item" data-spm="export" data-skill="${escapeHtml(skill)}">${ICONS.download}<span>${t("auto.f26cf335")}</span></button>
        <button class="pm-item" data-spm="rename" data-skill="${escapeHtml(skill)}">${ICONS.edit}<span>${t("auto.b10699ad")}</span></button>
        <div class="pm-sep"></div>
        <button class="pm-item danger" data-spm="delete" data-skill="${escapeHtml(skill)}">${ICONS.cross}<span>${t("auto.d70ab127")}</span></button>
        <!-- 「卸载」与「删除」并列但语义不同（2026-12-01）：
             · 删除 = 软删除，目录移入 _trash/，可找回，npx 的安装记录不动
             · 卸载 = 调 npx skills remove，撤掉各客户端链接并删目录
             两者风险等级不同，必须让用户明确区分，不能合并成一个按钮。 -->
        <button class="pm-item danger" data-spm="uninstall" data-skill="${escapeHtml(skill)}">${ICONS.cross}<span>${t("auto.bb3fb352")}</span></button>
      </div>`;
      setupMenuA11y(root);
    }

    function bindSharedRulesBox() {
      const box = $("shared-rules-text");
      if (!box || box.dataset.bound) return;
      box.dataset.bound = "1";
      box.addEventListener("input", () => { box.dataset.dirty = "1"; });
      loadSharedRules();
    }

    function readAuthFields(prefix) {
      const mode = document.querySelector(`input[name="${prefix}-auth-mode"]:checked`).value;
      const args = ["--endpoint-auth-mode", mode];
      if (mode !== "token") {
        const value = ($(`${prefix}-auth-source-input`) || {}).value;
        const v = (value || "").trim();
        if (!v) return { mode, error: `请填写${AUTH_SOURCE_FIELDS[mode].label}` };
        args.push(AUTH_SOURCE_FIELDS[mode].arg, v);
      }
      return { mode, args };
    }

    async function checkAuthSource(prefix, mode) {
      const statusEl = $(`${prefix}-auth-status`);
      if (!statusEl) return;
      const value = ($(`${prefix}-auth-source-input`).value || "").trim();
      if (!value) { statusEl.className = "cred-status warn"; statusEl.textContent = "请先填写来源"; return; }
      statusEl.className = "cred-status";
      statusEl.textContent = "检测中…";
      const flag = mode === "env" ? "--endpoint-auth-env" : mode === "keychain" ? "--endpoint-auth-keychain" : "--endpoint-auth-file";
      // 借用 --test-endpoint 的内联参数入口做探测：端点可能尚未入库，直接给声明。
      const res = await runCli(["--test-endpoint", "__auth_probe__", flag, value, "--endpoint-auth-mode", mode]);
      let data = {};
      try { data = JSON.parse((res && res.stdout) || "{}"); } catch (e) { data = {}; }
      if (data.ok) { statusEl.className = "cred-status ok"; statusEl.textContent = "可用"; return; }
      const err = String(data.error || "").replace(/^凭据不可用（\w+）：/, "");
      statusEl.className = "cred-status err";
      statusEl.textContent = err || "不可用";
    }

    /* ── 第 2 轮批量（3 个）── */
    async function cancelBusy() {
      _busyCancelled = true;
      if (tauriInvoke) {
        try { await tauriInvoke("cancel_cli"); } catch (e) { /* 无任务在跑，忽略 */ }
      }
      hideBusy();
      showBanner("warn", "已取消当前任务，正在运行的扫描已被终止。");
    }

    function runPaletteItem(i) {
      const it = PALETTE.items[i];
      if (!it) return;
      closePop();
      it.run();
    }

    async function _pickerStartDir(kind, current) {
      const raw = String(current || "").trim();
      if (!raw) return null;
      if (kind === "exec" && !raw.includes("/")) return null;
      let p = raw;
      if (p.startsWith("~")) {
        const home = await _homeDir();
        if (!home) return null;
        p = home + p.slice(1);
      }
      if (!p.startsWith("/")) return null;
      return kind === "dir" ? p.replace(/\/+$/, "") : (p.replace(/\/[^/]*$/, "") || "/");
    }

    /* 级联第 5 轮（3 个）── */
    function openToolPathEditor(name) {
      const a = (SNAP && SNAP.mainstream_tools || []).find((x) => x.name === name);
      if (!a) { modalNotice("err", "未找到客户端", name); return; }
      const rows = [
        ["app_bundles", "APP 路径", a.app_bundles || []],
        ["commands", "CLI 命令", a.commands || []],
        ["config_paths", "CONFIG 路径", a.config_paths || []],
        ["skills_path", "SKILLS 目录", a.skills_paths || []],
        ["mcp_config_path", "MCP 配置", a.config_path ? [a.config_path] : []],
        ["rules_paths", "约束文件", a.rules_paths || []],
      ];
      const body = rows.map(([field, label, vals]) => `
        <div class="form-field">
          <label for="tp-${field}">${label}</label>
          <textarea id="tp-${field}" rows="2" spellcheck="false"
            placeholder="留空 = 使用内置默认值" data-i18n-placeholder="ph.blankUsesDefault">${escapeHtml((vals || []).join("\n"))}</textarea>
        </div>`).join("");
      mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
        <div class="form-title">${escapeHtml(name)} · 路径</div>
        <div class="form-sub">${t("auto.9f386a9c")}</div>
        ${body}
        <div class="form-actions">
          <span class="note" style="margin-right:auto">${t("auto.349d37eb")}</span>
          <button class="btn-cancel" id="tp-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="btn-save" id="tp-save" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div></div>`);
      $("tp-cancel").onclick = closeModal;
      $("tp-save").onclick = async () => {
        const changed = [];
        rows.forEach(([field, label, vals]) => {
          const el = $(`tp-${field}`);
          const value = ((el && el.value) || "").trim();
          const original = (vals || []).join("\n").trim();
          if (value !== original) changed.push({ field, label, value });
        });
        if (!changed.length) { closeModal(); return; }
        closeModal();
        await runTaskModal(`保存 ${name} 路径`, async () => {
          for (const item of changed) {
            const args = item.value
              ? ["--set-tool-path", name, item.field, item.value, "--format", "json"]
              : ["--reset-tool-path", name, item.field, "--format", "json"];
            const r = await runCli(args);
            let x = null;
            try { x = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { x = null; }
            if (!x || !x.ok) {
              return { ok: false, message: `保存「${item.label}」失败`,
                       detail: (x && x.reason) || cliErrDetail(r) };
            }
          }
          return { ok: true, message: `已更新 ${changed.length} 个字段`, detail: "" };
        }, () => loadManagement());
      };
    }

    function paletteItems() {
      const skills = (SNAP && SNAP.skills && SNAP.skills.list) || [];
      return [
        { kind: "页面", label: "概览", sub: "客户端、技能、MCP 总览", run: () => switchPage("overview") },
        { kind: "页面", label: "IDE / Agent", sub: "客户端纳入与安装", run: () => switchPage("agents") },
        { kind: "页面", label: "Skills", sub: "技能清单与启用状态", run: () => switchPage("skills") },
        { kind: "页面", label: "MCP", sub: "每客户端挂载与清单", run: () => switchPage("mcp") },
        { kind: "页面", label: "DSH 插件", sub: "DeepSeek Harness 插件与启用状态", run: () => switchPage("dsh") },
        { kind: "页面", label: "设置", sub: "目录、端点库、外观", run: () => switchPage("settings") },
        { kind: "操作", label: "刷新快照", sub: "重新读取管理快照", run: () => loadManagement() },
        { kind: "操作", label: "重新扫描", sub: "执行 discover 探测", run: () => doRescan() },
        { kind: "操作", label: "修复链接", sub: "--fix-skills", run: () => openMergePreview() },
        { kind: "操作", label: "添加 IDE / API", sub: "纳入新客户端", run: () => renderAddPanel() },
        { kind: "操作", label: "管理 MCP 端点", sub: "打开设置页端点库", run: () => switchPage("settings") },
        { kind: "操作", label: "修改统一技能目录", sub: "--set-unified-dir", run: () => openUnifiedDirModal() },
        { kind: "主题", label: "浅色", sub: "light", run: () => applyTheme("light", true) },
        { kind: "主题", label: "深色", sub: "dark", run: () => applyTheme("dark", true) },
        { kind: "主题", label: "跟随系统", sub: "system", run: () => applyTheme("system", true) },
      ].concat(skills.map((s) => ({ kind: "技能", label: s, sub: "查看详情", run: () => showSkillDetail(s) })));
    }

    async function refreshWithBtn(btnEl) {
      if (LOADING) {
        // 不能静默 return（评审 M1）：用户点的是**另一个**按钮时，
        // 那个按钮没被禁用，点了毫无反应 —— 用户会以为「点坏了」。
        // 明确告诉他正在忙，并说明该等哪个操作。
        showBanner("warn", "上一个操作仍在进行中，请等它完成后再试。");
        return;
      }
      LOADING = true;
      const btn = btnEl;
      const orig = btn ? btn.textContent : "";
      const label = (orig || "").replace(/^刷新/, "") || "数据";
      if (btn) { btn.disabled = true; btn.textContent = "刷新中…"; }
      setInlineBusy(`正在刷新${label}…`);
      let ok = false;
      try {
        ok = await loadManagement();
      } finally {
        LOADING = false;
        if (btn) { btn.disabled = false; btn.textContent = orig; }
        hideBusy();   // 必须关：全屏 dialog 漏关会锁死界面
      }
      modalNotice(ok ? "ok" : "err", ok ? "刷新完成" : "刷新失败", ok ? `${label}已刷新` : "请查看页面横幅了解原因");
    }

    /* 级联第 6 轮（1 个）── */
    function paletteFiltered() {
      const q = PALETTE.q.trim().toLowerCase();
      return paletteItems()
        .filter((it) => !q || it.label.toLowerCase().includes(q) || (it.sub || "").toLowerCase().includes(q))
        .sort((a, b) => (KIND_RANK[a.kind] ?? 9) - (KIND_RANK[b.kind] ?? 9));
    }

    /* 级联第 7 轮（1 个）── */
    function renderPaletteList() {
      const list = $("pal-list");
      if (!list) return;
      const flat = paletteFiltered();
      PALETTE.items = flat;
      let html = "", lastKind = null;
      flat.forEach((it, idx) => {
        if (it.kind !== lastKind) { html += '<div class="pal-group-label">' + escapeHtml(it.kind) + '</div>'; lastKind = it.kind; }
        html += '<button class="pal-item' + (idx === PALETTE.active ? " active" : "") + '" data-pi="' + idx + '">' +
          iconForKind(it.kind) + '<span class="pi-label">' + escapeHtml(it.label) + '</span>' +
          (it.sub ? '<span class="pi-sub">' + escapeHtml(it.sub) + '</span>' : '') + '</button>';
      });
      if (!flat.length) html = '<div class="empty" style="margin:var(--sp-4)">' + t("agent.noMatch") + '</div>';
      list.innerHTML = html;
      list.querySelectorAll(".pal-item").forEach((b) => {
        b.addEventListener("click", () => runPaletteItem(parseInt(b.dataset.pi, 10)));
        b.addEventListener("mousemove", () => { const i = parseInt(b.dataset.pi, 10); if (i !== PALETTE.active) { PALETTE.active = i; renderPaletteList(); } });
      });
      const act = list.querySelector(".pal-item.active");
      if (act) act.scrollIntoView({ block: "nearest" });
    }

    /* 级联第 8 轮（1 个）── */
    function openPalette() {
      PALETTE = { open: true, q: "", active: 0, items: [] };
      const root = $("pop-root");
      root.innerHTML = '<div class="palette">' +
        '<div class="pal-input-wrap">' + ICONS.search + '<input class="pal-input" id="pal-input" placeholder="搜索页面、操作或技能…" data-i18n-placeholder="ph.searchPalette" aria-label="命令搜索" /></div>' +
        '<div class="pal-list" id="pal-list"></div></div>';
      const inp = $("pal-input");
      inp.addEventListener("input", () => { PALETTE.q = inp.value; PALETTE.active = 0; renderPaletteList(); });
      setTimeout(() => inp.focus(), 0);
      renderPaletteList();
    }

    return {
      get pendingConfirm() { return pendingConfirm; },
      set pendingConfirm(v) { pendingConfirm = v; },
      get progressSteps() { return progressSteps; },
      set progressSteps(v) { progressSteps = v; },
      get busyTimer() { return busyTimer; },
      set busyTimer(v) { busyTimer = v; },
      get busyPoll() { return busyPoll; },
      set busyPoll(v) { busyPoll = v; },
      get busyCancelled() { return busyCancelled; },
      set busyCancelled(v) { busyCancelled = v; },

      showBanner, mountModal, closeModal, modalNotice, confirmModal,
      cliErrDetail, cliFailLines, setBusyProgress, hideBusy,
      _groupBy, _hexToRgba, showThTip, togglePathPop, copyTextToClipboard,
      _typeColor, dotFor, TYPE_COLORS, statusTag, statCard, applyNavGroup, initNavGroups,
      closePop,
      hideThTip,
      setInlineBusy,
      showSkeleton,
      showLoadFailure,
      showToast,
      confirmTypedKeyModal,
      openExternal,
      revealPath,
      setDshNavCount,
      toggleSkillMenu,
      bindSharedRulesBox,
      readAuthFields,
      checkAuthSource,
      cancelBusy,
      runPaletteItem,
      _pickerStartDir,
      openToolPathEditor,
      paletteItems,
      refreshWithBtn,
      paletteFiltered,
      renderPaletteList,
      openPalette,
    };
  })();

  /* ── L2-b skillsState（批次 3 试点：4 个筛选状态）── */
  const skillsState = (() => {
    let SKILL_SEG = null;
    let SKILL_VIEW = null;
    let SKILL_CAT = null;
    let SKILL_PAGE = null;
    let SKILL_UPDATES = null;
    const SKILL_UPDATES_STORE = "sms-skill-updates";
    let SKILL_UPDATES_CHECKED_AT = "";
    const SKILL_CATEGORIES = [
  // label 是键名，显示时经 t() 翻译（getter 保证切语言后重新取值）。
  { re: /^(lark|feishu|wecom|wecomcli|weixin|tencent|ima|qw|tencent-docs)/, label: "cat.office" },
  { re: /^(grafana|prometheus|docker|k8s|kubernetes|safeline|trim-cli|verify-dns)/, label: "cat.ops" },
  { re: /^(apple|macos|findmy|imessage|imsg|homebrew|terminal)/, label: "cat.macos" },
  { re: /^(agent-browser|xbrowser|playwright|browser)/, label: "cat.browser" },
  { re: /^(api|code|codebase|codeql|code-intelligence|code-simplifier|python|maven|gradle|database|test-driven|systematic|sensteed|understand|subagent|executing-plans|writing-plans|finishing-a|receiving-code|requesting-code|claude-code|tdd)/, label: "cat.dev" },
  { re: /^(email|imap|himalaya|agent-email)/, label: "cat.mail" },
  { re: /^(docx|pptx|xlsx|pdf|notion|aippt|ardot|doc-coauthoring|documentation)/, label: "cat.docs" },
  { re: /^(frontend|design-taste|ui-ux|v0|figma|web-design|web-artifacts|vercel|prd)/, label: "cat.frontend" },
  { re: /^(memory|hermes|qclaw|llm-wiki|native-mcp|brainstorming|using-superpowers|find-skills|create-skill|plugin-|skill-vetter|skills-|graphify|writing-skills|skill-)/, label: "cat.memory" },
];
    const SKILL_CAT_ORDER = ["cat.office", "cat.ops", "cat.macos", "cat.browser",
      "cat.dev", "cat.mail", "cat.docs", "cat.frontend", "cat.memory", "cat.general"];
    const SKILL_STATUS = {
  correct:     { label: "正确",        cls: "ok" },
  real_dir:    { label: "真实目录",    cls: "err" },
  missing:     { label: "缺失",        cls: "err" },
  wrong_link:  { label: "错误指向",    cls: "warn" },
  broken_link: { label: "断链",        cls: "warn" },
  skipped:     { label: "跳过",        cls: "" },
};

    return {
      get SKILL_SEG() { return SKILL_SEG; }, set SKILL_SEG(v) { SKILL_SEG = v; },
      get SKILL_VIEW() { return SKILL_VIEW; }, set SKILL_VIEW(v) { SKILL_VIEW = v; },
      get SKILL_CAT() { return SKILL_CAT; }, set SKILL_CAT(v) { SKILL_CAT = v; },
      get SKILL_PAGE() { return SKILL_PAGE; }, set SKILL_PAGE(v) { SKILL_PAGE = v; },
      get SKILL_UPDATES() { return SKILL_UPDATES; }, set SKILL_UPDATES(x) { SKILL_UPDATES = x; },
      get SKILL_UPDATES_STORE() { return SKILL_UPDATES_STORE; }, set SKILL_UPDATES_STORE(x) { SKILL_UPDATES_STORE = x; },
      get SKILL_UPDATES_CHECKED_AT() { return SKILL_UPDATES_CHECKED_AT; }, set SKILL_UPDATES_CHECKED_AT(x) { SKILL_UPDATES_CHECKED_AT = x; },
      get SKILL_CATEGORIES() { return SKILL_CATEGORIES; }, set SKILL_CATEGORIES(x) { SKILL_CATEGORIES = x; },
      get SKILL_CAT_ORDER() { return SKILL_CAT_ORDER; }, set SKILL_CAT_ORDER(x) { SKILL_CAT_ORDER = x; },
      get SKILL_STATUS() { return SKILL_STATUS; }, set SKILL_STATUS(x) { SKILL_STATUS = x; },
    };
  })();

  /* ── L2-a skills：技能页纯整形函数（批次 3 续）──
     原先散在「Skills」分区里的三个纯整形函数现集中于此：
       · skillCategory —— 按目录名前缀确定性映射到大类（无分类字段，前缀是唯一可靠信号；
         未命中任何前缀的归入「通用」，不靠描述关键字硬猜）
       · skillDisplayName —— 提取「一句话用途」，去掉触发词尾巴与标题前缀，
         清洗 em-dash/en-dash 为 hyphen
       · skillTriggers —— 从 SKILL.md 描述里提取引号/书名号内的短语（仅详情页展示）
     只迁「不依赖 runCli / refreshBlocks」的纯函数；
     涉及写操作与跨域刷新的仍在包裹内，后续批次处理。

     注意：本域必须定义在 return 语句**之前** —— 放在 return 之后会形成 TDZ，
     垫片 `const skillCategory = SMS.skills.skillCategory` 取值时会抛
     `Cannot access 'skills' before initialization`。 */
  const skills = (() => {
    function skillCategory(name) {
      const key = String(name || "").toLowerCase();
      const pfx = key.split(/[-_]/)[0];
      // 返回**键名**而非显示文案：调用方可能用它做分组键 / 比较，
      // 返回已翻译的字符串会让切语言后分组对不上（键变了两边不一致）。
      for (const c of SKILL_CATEGORIES) if (c.re.test(key)) return c.label;
      return "cat.general";
    }

    function skillDisplayName(skill) {
      const meta = (SNAP && SNAP.skills && SNAP.skills.skill_meta) || {};
      const nm = (meta[skill] && meta[skill].name || "").trim();
      return nm || skill;
    }

    function nestedSkillName(relPath) {
      const segs = String(relPath).split("/").filter(Boolean);
      return segs.length ? segs[segs.length - 1] : relPath;
    }

    function _agentSkillsSummary(tool) {
      // 参数原名 `t`，与 i18n 的 `t()` **撞名**（参数会遮蔽函数）。
      // 改名 `tool`，函数体里直接调 `t()` 取文案。
      const dirs = (tool.skills_paths || []).filter(Boolean);
      // 未安装 → 目录只是注册表的「默认位置」，不是本机状态：用淡化变体（.is-dim），
      // 与右侧「不适用」标签一起表达「这条路径尚未在本机生效」。仍可点击复制。
      const dimCls = tool.installed ? "" : " is-dim";
      const dirTag = dirs.length
        ? `<span class="ac-path-val${dimCls}" title="${escapeHtml(dirs.join("\n"))}（${escapeHtml(t("tip.clickToCopy"))}）">${escapeHtml(dirs[0])}${dirs.length > 1 ? ` +${dirs.length - 1}` : ""}</span>`
        : `<span class="ac-path-none">${escapeHtml(t("state.noDirRecorded"))}</span>`;
      if (!tool.installed) return dirTag + `<span class="tag" title="${escapeHtml(t("tip.notInstalled"))}">${escapeHtml(t("state.na"))}</span>`;
      const total = tool.skills_total || 0;
      const linked = tool.skills_enabled_count || 0;
      let st;
      if (!tool.skills_dir_found) st = `<span class="tag err" title="${escapeHtml(t("tip.noSkillsDir"))}">${escapeHtml(t("state.noDir"))}</span>`;
      else if (total > 0 && linked === total) st = `<span class="tag ok" title="${escapeHtml(t("tip.allUnified"))}">${escapeHtml(t("state.unifiedRatio", { linked, total }))}</span>`;
      else if (linked > 0) st = `<span class="tag warn" title="${escapeHtml(t("tip.partUnified"))}">${escapeHtml(t("state.unifiedRatio", { linked, total }))}</span>`;
      else st = `<span class="tag err" title="${escapeHtml(t("tip.notLinked"))}">${escapeHtml(t("state.notUnified"))}</span>`;
      return dirTag + st;
    }

    function deriveSkillCategories(list) {
      const count = {};
      list.forEach((s) => { const c = skillCategory(s); count[c] = (count[c] || 0) + 1; });
      return SKILL_CAT_ORDER.filter((c) => count[c]).map((c) => ({ value: c, label: c, count: count[c] }));
    }

    function needFixSkillsFor(a) {
      const fixable = !!(a && a.installed && a.fix_supported);
      if (!fixable) return false;
      const linked = a.skills_enabled_count || 0;
      const total = a.skills_total || 0;
      return (a.skills_dir_found && total > 0) ? linked !== total : true;
    }

    function syncUpgradeAllButton() {
      const btn = $("skill-upgrade-all-btn");
      if (!btn) return;
      const updates = SKILL_UPDATES || {};
      const hasOutdated = Object.keys(updates).some((k) => (updates[k] || {}).state === "outdated");
      btn.classList.toggle("hidden", !hasOutdated);
    }

    function restoreSkillUpdates() {
      try {
        const raw = loadStore(SKILL_UPDATES_STORE, "");
        if (!raw) return;
        const parsed = JSON.parse(raw);
        if (!parsed || typeof parsed !== "object" || !parsed.map) return;
        SKILL_UPDATES = parsed.map;
        SKILL_UPDATES_CHECKED_AT = parsed.checkedAt || "";
        syncUpgradeAllButton();
      } catch (e) { /* 旧格式/损坏：忽略，走「未检查」 */ }
    }

    function skillCat() { if (SKILL_CAT == null) SKILL_CAT = loadStore("skill-cat", "all"); return SKILL_CAT; }

    function skillPage() { if (SKILL_PAGE == null) SKILL_PAGE = parseInt(loadStore("skill-page", "1"), 10) || 1; return SKILL_PAGE; }

    function skillSeg() { if (SKILL_SEG == null) SKILL_SEG = loadStore("skill-seg", "all"); return SKILL_SEG; }

    function skillStateFor(skill, cs) {
      const on = [], off = [];
      cs.forEach((c) => {
        const st = (c.states || {})[skill];
        if (st === "enabled") on.push(c.name);
        else if (st === "disabled") off.push(c.name);
      });
      return { on, off };
    }

    function skillTriggers(desc) {
      if (!desc) return [];
      const s = String(desc);
      // 只提取「当用户/触发/Trigger/Use when」等引导语之后的内容，避免误抓正文引号。
      const parts = s.split(/当用户|Trigger|Triggers|use\s+when|Use\s+when|触发/);
      if (parts.length < 2) return [];
      const tail = parts.slice(1).join(" ");
      const words = [];
      const re = /['"「『\x60]([^'"」』\x60]{1,24})['"」』\x60]/g;
      let m;
      while ((m = re.exec(tail)) && words.length < 8) {
        const w = m[1].trim();
        if (w && !words.includes(w)) words.push(w);
      }
      return words;
    }

    function skillUsage(desc) {
      if (!desc) return "";
      let s = String(desc).replace(/[—–]/g, "-");
      s = s.split(/当用户|当用户.*?时|Use\s+when|use\s+when|Triggers|Trigger|when\s+the\s+user|触发/)[0];
      s = s.trim();
      const idx = s.indexOf("-");
      if (idx > 0 && idx < 24) s = s.slice(idx + 1).trim();
      s = s.replace(/^[：:，,。.、\s]+/, "");
      if (s.length > 96) s = s.slice(0, 96).replace(/\s+\S*$/, "") + "…";
      return s;
    }

    function skillView() { if (SKILL_VIEW == null) SKILL_VIEW = loadStore("skill-view", "list"); return SKILL_VIEW; }

    /* ── 技能列表渲染链（第③步）──
       syncCell（同步状态格）→ renderSkillList（表格）→
       renderSkillCatChips（分类 chips）→ renderSkillPager（分页条）。
       四者递归闭包互相覆盖，一起迁才不会留半截。 */
    function syncCell(upd, meta) {
      // 框内显示**版本号或提交日期**，一致性交给框色（2026-11-06 用户要求：
      // 「不应该直接显示一致，而是显示最新版本信息；没有版本的显示最新提交日期」；
      // 「是否一致应该用框的颜色展示，框和文字同一个内容太累赘」）。
      //
      // 状态 → 框色：
      //   一致      → tag ok（绿）
      //   远端较新  → tag warn（黄），可点击升级
      //   未知      → 中性 tag
      //   未检查    → 中性 tag
      const localVer = (meta && meta.version) || "";
      const localTime = (meta && meta.updated_at) || "";
      const fmt = (iso) => new Date(iso).toLocaleString("zh-CN", {
        year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit",
      });
      const localText = localVer || (localTime ? fmt(localTime) : "未知");
      if (!upd) {
        return `<span class="tag" title="还没有执行过更新检查：点工具栏「检查更新」后这里会显示版本或提交日期" data-i18n="state.unchecked">${t("state.unchecked")}</span>`;
      }
      const remoteText = upd.remote || (upd.remoteTime ? fmt(upd.remoteTime) : "未知");
      const what = upd.sourceForm === "repo" ? "上游仓库基准" : "上游该技能路径";
      // 后端标记 stale = 本轮没拉到真实远端，结论基于可能过期的本地基准
      const staleNote = upd.stale ? "\n注意：本轮未拉到真实远端，基准可能过期" : "";
      const tip = `本地：${localText}\n${what}：${remoteText}${staleNote}${upd.note ? "\n" + upd.note : ""}`;
      // 框内文字：优先版本号，其次提交日期。
      //
      // 日期**不能**用 MM/DD（2026-11-28 评审 U1）：该格式与「启用」列的 `N/M`
      // 比分**同形不同义**。实测中 `11/17` 被读成「17 个客户端里 11 个已启用」，
      // 而它其实是上游提交日期（11 月 17 日）。这与 v0.50 之前「本地 07/17、远端
      // 11/02 并排被读成新旧」是同一类误解（见 test_dashboard_no_toast 的用例说明）。
      //
      // 改为中文「月-日」并前置中性标记，既保留「无版本号时看得见提交时间」的
      // 信息量，又与分数形态拉开距离。完整时间仍在 title 里。
      const shortDate = upd.remoteTime
        ? new Date(upd.remoteTime).toLocaleDateString("zh-CN", { month: "long", day: "numeric" })
        : "";
      // "11月17日" 本身就与「启用」列的 `5/5` 形态完全不同，无需再加前缀词。
      // 早先加过「提交 」两字，实测使标签超出 10% 的列宽约 12px，把「用途」列的开头
      // 文字压住（2026-11-29 用户截图报障）—— 语义足够时不该用长度换。
      const label = upd.remote || shortDate || "未知";
      if (upd.state === "outdated") {
        return `<span class="tag warn tag-upgradable" data-skill-upgrade="${escapeHtml((meta && meta.name) || "")}" role="button" tabindex="0" title="${escapeHtml(tip + "\n远端有新提交，点击升级")}">${escapeHtml(label)}</span>`;
      }
      if (upd.state === "repo_outdated") {
        return `<span class="tag warn" title="${escapeHtml(tip + "\n上游有新提交，请在仓库里同步（不走市场升级）")}">${escapeHtml(label)}</span>`;
      }
      if (upd.state === "current") {
        return `<span class="tag ok" title="${escapeHtml(tip)}">${escapeHtml(label)}</span>`;
      }
      return `<span class="tag" title="${escapeHtml(tip)}" data-i18n="common.unknown">${t("common.unknown")}</span>`;
    }

    function renderSkillList() {
      const skills = (SNAP && SNAP.skills) || {};
      const list = skills.skills || [];
      const cs = skills.clients_states || [];
      const meta = skills.skill_meta || {};
      const nesting = skills.skill_nesting || {};
      const nestedMeta = skills.nested_meta || {};
      const clientNames = cs.map((c) => c.name);
      const total = clientNames.length;
      const lel = $("skills-list");
      const legendEl = $("skill-legend");
      if (legendEl) {
        const hasData = total > 0 && list.length > 0;
        legendEl.classList.toggle("hidden", !hasData);
        legendEl.textContent = hasData
          ? t("skill.mountHint", { n: total })
          : "";
      }
      const q = ($("skill-filter") && $("skill-filter").value || "").trim().toLowerCase();
      const seg = skillSeg();
      const cat = skillCat();

      const matchSeg = (s) => {
        const { on } = skillStateFor(s, cs);
        const enabled = on.length;
        if (seg === "on") return enabled === total && total > 0;
        if (seg === "partial") return enabled > 0 && enabled < total;
        if (seg === "off") return enabled === 0;
        // v0.31.0：可升级筛选（检查更新后 outdated 的技能；未检查时该段为空）
        if (seg === "updatable") return !!(SKILL_UPDATES && (SKILL_UPDATES[s] || {}).state === "outdated");
        // 依赖 CLI：判据在快照的 skill_meta[s].is_cli，前端不做二次推断
        // （否则两处规则会漂移 —— 与「检查更新」那次 hint 被丢弃同类问题）。
        if (seg === "cli") return !!(meta[s] && meta[s].is_cli);
        return true;
      };
      const matchCat = (s) => cat === "all" || skillCategory(s) === cat;

      const shown = list.filter((s) => (!q || String(s).toLowerCase().includes(q)) && matchSeg(s) && matchCat(s));
      const fcount = $("skill-filter-count");
      if (fcount) fcount.textContent = q ? `匹配 ${shown.length} / ${list.length}` : `${shown.length} / ${list.length}`;

      // 渲染分类筛选 chips（数据变化时刷新计数）
      renderSkillCatChips(list);

      // 分页：筛选条件变化时回到第 1 页，否则若超出页数则收敛。
      const filterSig = `${q}|${seg}|${cat}`;
      if (_skillFilterSig !== undefined && _skillFilterSig !== filterSig) SKILL_PAGE = 1;
      _skillFilterSig = filterSig;
      const pageCount = Math.max(1, Math.ceil(shown.length / SKILL_PAGE_SIZE));
      if (skillPage() > pageCount) SKILL_PAGE = pageCount;
      const pageStart = (skillPage() - 1) * SKILL_PAGE_SIZE;
      const pageItems = shown.slice(pageStart, pageStart + SKILL_PAGE_SIZE);

      if (!shown.length) {
        // v0.31.0：「可升级」段的空态要区分两种（否则误导）：
        // 未检查 → 引导先检查；检查过但无 outdated → 明确说没有
        if (skillSeg() === "updatable" && !SKILL_UPDATES) {
          lel.innerHTML = `<div class="empty">${escapeHtml(t("skill.notCheckedYet"))}</div>`;
          return;
        }
        lel.innerHTML = '<div class="empty">' + (skillSeg() === "updatable" && SKILL_UPDATES
          ? t("skill.noneUpdatable")
          : t("skill.noMatch")) + `<div class="empty-cta"><button class="primary sm" data-action="merge">${escapeHtml(t("btn.fixLinks"))}</button></div></div>`;
        renderSkillPager(0, 0, 0);
        return;
      }

      // 官网链接（统一：蓝色域名 + 外链图标，放描述前面，可点击）。
      const homeLink = (r) => r.home
        ? `<button type="button" class="st-home-link" data-open-url="${escapeHtml(r.home)}" title="${escapeHtml(t("skill.openHome", { url: r.home }))}">${ICONS.external}<span>${escapeHtml(r.homeHost || r.home)}</span></button>`
        : "";
      // 用途列内容：官网在前，描述在后；无官网时描述允许两行换行。
      const usageCell = (s, r) => {
        const desc = `<span class="st-usage-text">${escapeHtml(r.usage) || escapeHtml(t("skill.noDescription"))}</span>`;
        return (r.home ? homeLink(r) : "") + desc;
      };

      const renderRow = (s) => {
        const { on } = skillStateFor(s, cs);
        const enabled = on.length;
        const countCls = enabled === total && total ? "ok" : (enabled > 0 ? "warn" : "err");
        const md = meta[s] || {};
        const usage = skillUsage(md.description || "");
        const c = skillCategory(s);
        const home = (md.homepage || "").trim();
        const homeHost = (() => { try { return new URL(home).host.replace(/^www\./, ""); } catch (e) { return home; } })();
        const children = nesting[s] || [];
        return { s, enabled, total, countCls, usage, cat: c, home, homeHost, isContainer: children.length > 0, children };
      };

      // 子 skill 折叠内容：隶属头 + 子技能条目（只读，未纳入启用管理）
      const nestHtml = (s) => {
        const children = nesting[s] || [];
        const items = children.map((rel) => {
          const nm = nestedSkillName(rel);
          const nd = nestedMeta[rel] || {};
          const desc = skillUsage(nd.description || "");
          const fullDesc = (nd.description || "").trim();
          return `<div class="nest-item" title="${escapeHtml(rel)}">
            <span class="nest-item-name" title="${escapeHtml(nd.name || nm)}">${escapeHtml(nd.name || nm)}</span>
            <span class="nest-item-cat"></span>
            <span class="nest-item-desc" title="${escapeHtml(fullDesc)}">${escapeHtml(desc) || escapeHtml(t("skill.noDescription"))}</span>
            <span class="nest-item-state"></span>
            <span class="nest-item-ops"></span>
          </div>`;
        }).join("");
        const hint = `<div class="nest-hint">${escapeHtml(t("skill.nestedHint"))}</div>`;
        return items + hint;
      };
      const nestToggle = (s) => `<button type="button" class="nest-toggle" data-toggle-nest="${escapeHtml(s)}" aria-label="${escapeHtml(t("aria.expandNested"))}" aria-expanded="false">${ICONS.chev}</button>`;
      // 非容器行也用等宽占位，保证名称列与容器行严格对齐
      const nestSlot = '<span class="nest-toggle nest-slot" aria-hidden="true"></span>';
      const skillKebab = (s) => `<button type="button" class="kebab skill-kebab" data-skill="${escapeHtml(s)}" aria-label="${escapeHtml(t("aria.skillActions"))}">${ICONS.kebab}</button>`;
      const nestCountBadge = (n) => `<span class="nest-count" title="${escapeHtml(t("skill.nChildren", { n }))}">${n}</span>`;

      if (skillView() === "list") {
        lel.className = "skill-list";
        lel.innerHTML = `<div class="table-scroll"><table class="skill-table">
            <thead><tr>
              <th class="st-name" data-i18n="skill.colName">${t("skill.colName")}</th>
              <th class="st-cat" data-i18n="filter.category">${t("filter.category")}</th>
              <th class="st-sync" data-i18n-title="skill.colSyncTip" data-i18n="skill.colSync">${t("skill.colSync")}</th>
              <th class="st-usage" data-i18n="skill.colUsage">${t("skill.colUsage")}</th>
              <th class="st-status" data-i18n="state.enabled">${t("state.enabled")}</th>
              <th class="st-ops" data-i18n="skill.colOps">${t("skill.colOps")}</th>
            </tr></thead>
            <tbody>` + pageItems.map((s) => {
          const r = renderRow(s);
          // 「依赖 CLI」标记（2026-12-01）：标出**用之前得先有某个命令行工具**的 skill。
          // 注意措辞：CLI 型 skill 本身就是 skill 的一种标准形态（官方规范把
          // scripts/ 列为可选目录），不是 skills 之外的另一类东西 ——
          // 所以这里说「依赖 CLI」而不是「CLI 类技能」。
          // 放**名称后面**而不是独立一列 —— 多一列会把 6 列表挤到需要横向滚动（v0.51.0
          // 踩过 DSH 表那个坑），而这个信息是「补充说明」性质，跟在名字后最自然。
          // title 带上判定依据（basis），避免一个说不清来源的标签。
          const _cliMeta = (meta[s] || {});
          const cliBadge = _cliMeta.is_cli
            ? `<span class="st-cli" title="${escapeHtml(
                t("skill.cliTitle") + (_cliMeta.cli ? " (" + _cliMeta.cli + ")" : "")
                + " · " + t("skill.cliBasis") + " " + (_cliMeta.cli_basis || t("common.unknown"))) }">CLI</span>`
            : "";
          const nameCell = (r.isContainer ? nestToggle(s) : nestSlot)
            + `<span class="st-name-text" title="${escapeHtml(s)}">${escapeHtml(skillDisplayName(s))}</span>`
            + cliBadge
            + (r.isContainer ? nestCountBadge(r.children.length) : "");
          const nestRow = r.isContainer
            ? `<tr class="nest-tr" data-nest-of="${escapeHtml(s)}" hidden><td colspan="6"><div class="nest-list">${nestHtml(s)}</div></td></tr>`
            : "";
          // S6：不在 <tr> 上写 role="button" —— 那会把行从表格语义里摘出去，
          // 读屏丢失「第几行/对应哪个表头」的行列关联（该表 6 列）。
          // 保留 tabindex 与 Enter/Space 键盘补丁，可聚焦性不变。
          // v0.31.0：版本列（SKILL.md frontmatter）+ 更新列（检查后三态 tag）
          // v0.31.0：无 version 显示最后更新时间（lock 的 updatedAt，MM-DD 短格式，
          // title 悬停全时间）——用户需求「对于没有版本的请显示最后的更新时间」
          const m = (meta[s] || {});
          const upd = SKILL_UPDATES ? (SKILL_UPDATES[s] || null) : null;
          // 「本地 / 远端」两列已合并为单列「同步」（DESIGN.md §2.3e，2026-11-06）。
          // 原两列是**两个不同的量**：本地是 SKILL.md 的 mtime、远端是上游仓库基准
          // 的提交时间（仓库形态技能全部同一个值）。并排显示成同样的 MM/DD，
          // 读者必然把「07/17 vs 11/02」读成「本地旧、远端新」，而它们根本不可比。
          // 现在只给关系结论，具体时间降级到 title 悬停可查。
          const ver = m.version || (m.updated_at
            ? new Date(m.updated_at).toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" })
            : "");
          return `<tr class="skill-row" data-skill="${escapeHtml(s)}" tabindex="0" aria-label="${escapeHtml(t("aria.viewDetail", { name: s }))}" title="${escapeHtml(t("skill.viewDetail"))}">
            <td class="st-name"><div class="st-name-cell">${nameCell}</div></td>
            <td class="st-cat"><span class="sk-cat">${escapeHtml(t(r.cat))}</span></td>
            <td class="st-sync">${syncCell(upd, m)}</td>
            <td class="st-usage" title="${escapeHtml((meta[s] && meta[s].description) || "")}"><div class="st-usage-in">${usageCell(s, r)}</div></td>
            <td class="st-status"><span class="st-count ${r.countCls}" title="${escapeHtml(t("skill.enabledOf", { e: r.enabled, t: r.total }))}">${r.enabled}/${r.total} ${escapeHtml(t("skill.enabledShort"))}</span></td>
            <td class="st-ops">${skillKebab(s)}</td>
          </tr>${nestRow}`;
        }).join("") + `</tbody></table></div>`;
      } else {
        lel.className = "skill-cards";
        lel.innerHTML = pageItems.map((s) => {
          const r = renderRow(s);
          const homeBtn = r.home
            ? `<button type="button" class="sk-home" data-open-url="${escapeHtml(r.home)}" title="${escapeHtml(t("skill.openHome", { url: r.home }))}">${ICONS.external}<span>${escapeHtml(r.homeHost || r.home)}</span></button>`
            : "";
          const nameLine = `<span class="sk-name-text" title="${escapeHtml(s)}">${escapeHtml(skillDisplayName(s))}</span>` + (r.isContainer ? nestCountBadge(r.children.length) : "");
          return `<div class="skill-card" data-skill="${escapeHtml(s)}" role="button" tabindex="0" title="${escapeHtml(t("skill.viewDetail"))}">
            <div class="sk-top"><span class="sk-cat">${escapeHtml(t(r.cat))}</span><span class="sk-top-right"><span class="sk-count ${r.countCls}" title="${r.enabled} / ${r.total} 个客户端已启用">${r.enabled}/${r.total} 启用</span>${skillKebab(s)}</span></div>
            <div class="sk-name">${nameLine}</div>
            ${homeBtn}
            <div class="sk-usage">${escapeHtml(r.usage) || "（无描述）"}</div>
          </div>`;
        }).join("");
      }
      renderSkillPager(shown.length, pageCount, skillPage());
    }

    function renderSkillCatChips(list) {
      const el = $("skill-cat-chips");
      if (!el) return;
      const cats = deriveSkillCategories(list);
      const cur = skillCat();
      el.innerHTML = `<button type="button" class="cat-chip ${cur === "all" ? "active" : ""}" data-cat="all"><span data-i18n="filter.all">${t("filter.all")}</span><span class="cat-n">${list.length}</span></button>` +
        cats.map((c) => `<button type="button" class="cat-chip ${cur === c.value ? "active" : ""}" data-cat="${escapeHtml(c.value)}">${escapeHtml(t(c.label))}<span class="cat-n">${c.count}</span></button>`).join("");
      el.querySelectorAll("[data-cat]").forEach((b) => {
        b.addEventListener("click", () => {
          SKILL_CAT = b.dataset.cat; saveStore("skill-cat", SKILL_CAT);
          el.querySelectorAll("[data-cat]").forEach((x) => x.classList.toggle("active", x.dataset.cat === SKILL_CAT));
          renderSkillList();
        });
      });
    }

    function renderSkillPager(totalCount, pageCount, page) {
      const el = $("skills-pagination");
      if (!el) return;
      if (pageCount <= 1) { el.innerHTML = ""; el.classList.add("hidden"); return; }
      el.innerHTML = paginationBar(page - 1, pageCount, { total: totalCount, perPage: SKILL_PAGE_SIZE });
      el.classList.remove("hidden");
      el.querySelectorAll("[data-sp]").forEach((b) => {
        b.onclick = () => { SKILL_PAGE = parseInt(b.dataset.sp, 10) + 1; renderSkillList(); };
      });
      const sel = el.querySelector(".pg-size-sel");
      if (sel) {
        sel.onchange = () => {
          const v = parseInt(sel.value, 10);
          if (!PAGE_SIZE_OPTIONS.includes(v)) return;
          SKILL_PAGE_SIZE = v;
          savePageSize("skills", v);
          // 换每页条数后回到第 1 页：否则可能停在越界页（原来第 13 页、改成 100 条后只剩 3 页）
          SKILL_PAGE = 1;
          saveStore("skill-page", "1");
          renderSkillList();
        };
      }
    }

    /* 技能页整体重绘（第⑤步）：闭包只剩自己，下游已被前几步迁走。 */


    function renderSkills() {
      const skills = (SNAP && SNAP.skills) || {};
      /* 侧栏用**实际总数**（2026-12-13）：与概览卡一致，
         否则侧栏 165、概览 255，看起来像两套数据。 */
      $("count-skills").textContent =
        (skills.skill_counts && skills.skill_counts.total) || skills.skill_count || 0;
      /* 摘要行同时给顶层与实际总数（2026-12-13）。 */
      const _sc = skills.skill_counts || {};
      $("skills-summary").textContent = t("skill.summaryFull", {
        top: _sc.top_level || skills.skill_count || 0,
        nested: _sc.nested || 0,
        total: _sc.total || skills.skill_count || 0,
        dir: skills.unified_dir || t("state.notSet"),
      });
      syncUpgradeAllButton();
      renderSkillList();
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    /* 「一键升级」只在**确有可升级技能**时出现（2026-12-02 页头精简）。
       ## 为什么
       它是写操作且低频 —— 没东西可升级时挂在那里，既占位置又暗示「有个
       待办」。收起来后页头日常只有 5 个按钮，检查更新后真有更新才多一个。
       ## 不用 hidden 属性而用 class
       与页内其它条件元素一致，走 `.hidden`（display:none），
       避免 `hidden` 属性被某些 flex 容器的 `display` 覆盖。 */


    /* ── 第 1 轮批量（3 个零依赖函数）── */
    /* 真卸载（2026-12-01）：走 `npx skills remove`，撤掉各客户端链接并删目录。
       与 confirmDeleteSkill（软删除，移入 _trash 可找回）刻意分开两个入口 ——
       风险等级不同，用户必须明确选择。 */
    async function uninstallSkill(skill) {
      const ok = await confirmModal(
        "卸载技能",
        `将执行 npx skills remove ${skill}：撤掉各客户端对该技能的链接，并删除统一库里的目录。`
          + `\n\n这一步不可用「删除（软删除）」的方式找回（那是移入 _trash/）。确定继续？`,
        true, "卸载");
      if (!ok) return;
      if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
      await runTaskModal(`卸载 ${skill}`, async () => {
        const res = await runCli(["--uninstall-skill", skill, "--format", "json"]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          // 后端已在命令内做过 verify_removed，这里只取它的结论呈现
          let payload = null;
          try { payload = JSON.parse(stripAnsi(res.stdout || "")); } catch (e) { payload = null; }
          const remain = (payload && payload.verify && payload.verify.remaining) || [];
          if (remain.length) {
            return { ok: false, message: "命令成功但目录仍在",
                     detail: "仍存在：" + remain.join("、") };
          }
          return { ok: true, message: `${skill} 已卸载（各客户端链接已撤）` };
        }
        return { ok: false, message: "卸载失败", detail: cliErrDetail(res) };
      }, () => refreshBlocks(["skills", "agents"]));
    }

    async function confirmDeleteSkill(skill) {
      const ok = await confirmModal("删除技能", `将把 ${skill} 移到统一目录的 _trash/ 回收目录（删除前自动备份到 _backup/，可恢复）。确定继续？`, true, "删除");
      if (!ok) return;
      if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
      await runTaskModal(`删除 ${skill}`, async () => {
        const res = await runCli(["--delete-skill", skill]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) return { ok: true, message: `${skill} 已移入 _trash/（备份在 _backup/）` };
        return { ok: false, message: "删除失败", detail: cliErrDetail(res) };
      }, () => refreshBlocks(["skills", "agents"]));
    }

    function initSkillToolbar() {
      const seg = $("skill-seg");
      if (seg) {
        seg.querySelectorAll("[data-seg]").forEach((b) => {
          b.classList.toggle("active", b.dataset.seg === skillSeg());
          b.addEventListener("click", () => {
            SKILL_SEG = b.dataset.seg; saveStore("skill-seg", SKILL_SEG);
            seg.querySelectorAll("[data-seg]").forEach((x) => x.classList.toggle("active", x.dataset.seg === SKILL_SEG));
            renderSkillList();
            // v0.31.0：切到「可升级」但从未检查过（SKILL_UPDATES=null，重开
            // 应用即归零）→ 自动触发检查更新——否则该段恒空，用户误以为
            // 「没有可升级的」（实测踩过：CLI 23 outdated，GUI 空列表）。
            if (SKILL_SEG === "updatable" && !SKILL_UPDATES) {
              runSkillCheckUpdates(null);
            }
          });
        });
      }
      const sc = document.querySelector(".view-toggle");
      if (sc) {
        sc.querySelectorAll("[data-view]").forEach((b) => {
          b.classList.toggle("active", b.dataset.view === skillView());
          b.addEventListener("click", () => {
            SKILL_VIEW = b.dataset.view; saveStore("skill-view", SKILL_VIEW);
            sc.querySelectorAll("[data-view]").forEach((x) => x.classList.toggle("active", x.dataset.view === SKILL_VIEW));
            renderSkillList();
          });
        });
      }
    }

    async function runSkillRollback(name) {
      const res = await runCli(["--list-skill-backups", name, "--format", "json"]);
      let backups = [];
      if (res && res.code === 0) {
        try { backups = (JSON.parse(res.stdout || "{}").backups) || []; } catch (_) { backups = []; }
      }
      if (!backups.length) {
        mountModal(`<div class="modal-backdrop"><div class="modal cfm-card">
          <div class="cfm-title">${t("auto.10ad06f9")}</div>
          <div class="cfm-msg">${escapeHtml(name)} 没有升级前备份。备份只在升级时自动生成；若该技能从未升级过，或备份已清理，就没有可回滚的版本。</div>
          <div class="actions"><button class="cfm-btn-cancel" id="rb-close" data-i18n="btn.close">${t("btn.close")}</button></div>
        </div></div>`);
        const c = $("rb-close");
        if (c) c.onclick = closeModal;
        return;
      }

      const latest = backups[0];
      const when = latest.mtime_text || latest.name || "最近一次";
      const sizeText = latest.size ? `${Math.max(1, Math.round(latest.size / 1024))} KB` : "";
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card">
        <div class="cfm-title">${t("auto.43e82395")}</div>
        <div class="cfm-msg">将把 ${escapeHtml(name)} 替换为备份版本（${escapeHtml(when)}${sizeText ? ` · ${sizeText}` : ""}）。
    当前版本会先另存为 ${escapeHtml(name)}.before-restore-&lt;时间戳&gt;，回滚本身也可撤销。</div>
        <div class="actions">
          <button class="cfm-btn-cancel" id="rb-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="cfm-btn-danger" id="rb-ok">${t("auto.8a2c437b")}</button>
        </div>
      </div></div>`);

      $("rb-cancel").onclick = closeModal;
      $("rb-ok").onclick = async () => {
        const btn = $("rb-ok");
        if (btn) { btn.disabled = true; btn.textContent = "回滚中…"; }
        const r = await runCli(["--skill-rollback", name, "--yes", "--format", "json"]);
        let payload = {};
        try { payload = JSON.parse((r && r.stdout) || "{}"); } catch (_) { payload = {}; }
        const ok = r && r.code === 0 && payload.ok;
        closeModal();
        modalNotice(ok ? "ok" : "err", ok ? "回滚完成" : "回滚失败",
          ok ? `${name} 已回滚到升级前版本` : (payload.reason || (r && r.stderr) || "未知错误"));
        if (ok) await refreshBlocks(["skills"]);
      };
    }

    /* ── 第 2 轮批量（3 个）── */
    async function backupSkill(skill) {
      if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
      setInlineBusy(`备份 ${skill}…`);
      let res = null;
      try { res = await runCli(["--backup-skill", skill]); } finally { hideBusy(); }
      if (res && res.code === 0) modalNotice("ok", t("msg.done"), t("msg.skillBackedUp", { n: skill }));
      else modalNotice("err", "操作失败", cliErrDetail(res));
    }

    async function exportSkill(skill) {
      if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
      setInlineBusy(`导出 ${skill}…`);
      let res = null;
      try { res = await runCli(["--export-skill", skill]); } finally { hideBusy(); }
      if (res && res.code === 0) modalNotice("ok", "已完成", `${skill} 已导出 zip`);
      else modalNotice("err", "操作失败", cliErrDetail(res));
    }

    function renderAddPanel(filter) {
      const tools = (SNAP && SNAP.mainstream_tools) || [];
      const eps = (SNAP && SNAP.mcp && SNAP.mcp.endpoints) || [];
      const q = (filter || "").trim().toLowerCase();
      const shown = q ? tools.filter((t) => (t.name || "").toLowerCase().includes(q) || (t.aliases || []).some((a) => String(a).toLowerCase().includes(q))) : tools;

      const present = (t) => (t.install_state || "none") !== "none";
      const item = (tool) => {
        const key = (tool.name || "").replace(/[^a-zA-Z0-9_-]/g, "_");
        const paths = [...(tool.app_bundles || []), ...(tool.commands || []), ...(tool.config_paths || [])].join(" · ") || "无检测路径";
        const idSafe = escapeHtml(tool.name);
        const isPresent = present(tool);
        const managed = tool.registered && isPresent;
        const checked = managed ? "checked" : "";
        const onCls = managed ? " on" : "";
        const disabled = isPresent ? "" : "disabled";
        // 三态：已纳入（已安装 + 已登记）/ 未纳入（已安装 + 未登记）/ 未安装（本机未检测到）
        const label = !isPresent ? "未安装" : (managed ? "已纳入" : "未纳入");
        const chkCls = !isPresent ? " off ghost" : (managed ? "" : " off");
        return `<div class="mainstream-item${onCls}${isPresent ? "" : " dim"}" data-mt="${idSafe}">
          <input type="checkbox" id="mt-${key}" ${checked} ${disabled} data-name="${idSafe}" data-registered="${tool.registered ? "1" : "0"}" data-present="${isPresent ? "1" : "0"}" aria-label="纳入管理 ${idSafe}" />
          <div class="mt-info">
            <div><span class="mt-title">${idSafe}</span><span class="mt-type">${escapeHtml(t.type || "")}</span></div>
            <div class="mt-path" title="${escapeHtml(paths)}">${escapeHtml(paths)}</div>
          </div>
          <label for="mt-${key}" class="chk-label${chkCls}">${label}</label>
          <button class="ghost sm btn-mt-settings" data-name="${idSafe}" data-i18n="nav.settings">${t("nav.settings")}</button>
        </div>`;
      };

      let MT_EXPANDED = false;
      const DISCLOSE_CAP = 12;
      const renderMtList = (list, disclosable) => {
        const cap = (disclosable && !MT_EXPANDED) ? DISCLOSE_CAP : list.length;
        const visible = list.slice(0, cap);
        const hidden = disclosable ? (list.length - visible.length) : 0;
        return visible.map(item).join("") + (hidden > 0
          ? `<button type="button" class="more-row" id="mt-more">更多（${hidden} 项）</button>`
          : "");
      };

      mountModal(`<div class="modal-backdrop"><div class="modal modal-form modal-xl">
        <div class="form-title" data-i18n="btn.addAgent">${t("btn.addAgent")}</div>
        <div class="form-hint">${t("auto.97a62ff2")}</div>
        <div class="mt-toolbar">
          <input type="text" class="mt-search" id="mt-filter" placeholder="过滤主流（如 deepseek / cursor）" data-i18n-placeholder="ph.filterMainstream" />
          <span class="mt-sum" id="mt-sum"></span>
          <span class="mt-spacer"></span>
          <button type="button" class="ghost sm" id="mt-all">${t("auto.3e44b2a9")}</button>
          <button type="button" class="ghost sm" id="mt-none">${t("auto.84fcd70d")}</button>
        </div>
        <div id="mt-list" class="mainstream-list">${renderMtList(shown, !q)}</div>

        <div class="modal-section">
          <h4>${t("auto.9d3c2b7e")}</h4>
          <div class="rows">
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.bc655caa")}</span><input type="text" id="ac-name" placeholder="FooAgent" style="flex:1" /></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("dsh.colType")}</span>
              <select id="ac-type" style="flex:1">
                <option value="">${t("auto.31826e77")}</option>
                <option value="AI IDE">AI IDE</option>
                <option value="IDE Plugin">IDE Plugin</option>
                <option value="AI Agent">AI Agent</option>
              </select></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.8fcb6d88")}</span><input type="text" id="ac-path" placeholder="~/.foo/skills（可选）" data-i18n-placeholder="ph.scanPath" style="flex:1" /></div>
          </div>
          <div class="note" style="margin:var(--sp-6) 0 var(--sp-3);color:var(--accent)">${t("auto.f603c73f")}</div>
          <div class="rows">
            <div class="row"><span class="k" style="flex:0 0 110px">App Bundle</span><input type="text" id="ac-app" placeholder="/Applications/Foo.app" style="flex:1" /></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.aa3a33fe")}</span><input type="text" id="ac-cli" placeholder="foo" style="flex:1" /></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.c876a725")}</span><input type="text" id="ac-configs" placeholder="~/.foo/mcp.json,~/.foo/settings.json" style="flex:1" /></div>
          </div>
          <div class="note" style="margin:var(--sp-6) 0 var(--sp-3);color:var(--accent)">${t("auto.c0fe7afd")}</div>
          <div class="rows">
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.4c06c62b")}</span><input type="text" id="ac-cfg" placeholder="~/.foo/mcp.json" style="flex:1" /></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.c63fb982")}</span>
              <select id="ac-fmt" style="flex:1">
                <option value="json" selected>${t("auto.546fa438")}</option>
                <option value="jsonc">jsonc</option>
                <option value="toml">toml</option>
                <option value="yaml">yaml</option>
                <option value="reasonix_toml">reasonix_toml</option>
                <option value="cordis_yaml">cordis_yaml</option>
              </select></div>
            <div class="row"><span class="k" style="flex:0 0 110px">${t("auto.2530cd58")}</span>
              <select id="ac-key" style="flex:1">
                <option value="mcpServers" selected>${t("auto.84b08be3")}</option>
                <option value="mcp_servers">mcp_servers</option>
                <option value="mcp">mcp</option>
                <option value="plugins">plugins</option>
                <option value="hermes">hermes</option>
              </select></div>
          </div>
          <div class="row" style="margin-top:var(--sp-6);align-items:flex-start;font-size:var(--fs-sm)">
            <span class="k" style="flex:0 0 110px;padding-top:var(--sp-3)">${t("auto.e78457f6")}</span>
            <div class="attach-pick" id="ac-attach" style="flex:1">
              ${eps.length ? eps.map((e) => `<label class="attach-opt"><input type="checkbox" data-ep="${escapeHtml(e.key)}" /><span class="mono">${escapeHtml(e.key)}</span></label>`).join("")
                : '<span class="muted" style="font-size:var(--fs-xs)">' + t("auto.ade44bb4") + '</span>'}
              <div style="margin-top:var(--sp-1)"><button type="button" class="ghost sm" data-attach-all>${t("auto.3e44b2a9")}</button>
              <button type="button" class="ghost sm" data-attach-none>${t("auto.84fcd70d")}</button>
              <span class="muted" style="font-size:var(--fs-2xs)">${t("auto.e0bed269")}</span></div>
            </div>
          </div>
          <div class="form-actions">
            <button class="btn-cancel" id="ac-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
            <button id="ac-save" class="btn-save">${t("auto.94191ce2")}</button>
          </div>
        </div>
      </div></div>`);

      $("mt-filter").addEventListener("input", (e) => {
        const qq = e.target.value;
        const all = (SNAP && SNAP.mainstream_tools) || [];
        const shown2 = qq.trim() ? all.filter((t) => (t.name || "").toLowerCase().includes(qq.trim().toLowerCase()) || (t.aliases || []).some((a) => String(a).toLowerCase().includes(qq.trim().toLowerCase()))) : all;
        $("mt-list").innerHTML = shown2.map(item).join("");
        bindMtHandlers();
      });

      bindMtHandlers();

      // 主流列表汇总 + 全选 / 清空（只作用于「已安装」的项；未安装项禁选）。
      function mtAddArgs(mt) {
        const args = ["--add-client", mt.name];
        if (mt.type) args.push("--client-type", mt.type);
        const skills = (mt.skills_paths || [])[0];
        if (skills) args.push("--client-skills-path", skills);
        if (mt.config_path) args.push("--client-config-path", mt.config_path);
        if (mt.format && mt.format !== "json") args.push("--client-mcp-format", mt.format);
        if (mt.mcp_key_path && mt.mcp_key_path.length && mt.mcp_key_path.join(",") !== "mcpServers") args.push("--client-mcp-key-path", mt.mcp_key_path.join(","));
        const apps = (mt.app_bundles || []).join(",");
        const cmds = (mt.commands || []).join(",");
        const cfgs = (mt.config_paths || []).join(",");
        if (apps) args.push("--client-app-bundle", apps);
        if (cmds) args.push("--client-command", cmds);
        if (cfgs) args.push("--client-config-paths", cfgs);
        return args;
      }
      function updateMtSum(list) {
        const p = list.filter((t) => present(t));
        const managed = p.filter((t) => t.registered).length;
        const installable = p.filter((t) => !t.registered).length;
        $("mt-sum").textContent = `已纳入 ${managed} · 未纳入 ${installable} · 未安装 ${list.length - p.length}`;
      }
      updateMtSum(tools);
      // 批量纳入 / 移出：**一个进度弹框贯穿全程**，每条客户端作为一行进度，
      // 全部跑完才转成结果；用户点「关掉」才关闭（DESIGN.md §2.5b-2）。
      //
      // 此前是循环里累加计数、结束后弹一次结果框 —— 过程完全不可见，用户只能
      // 盯着一个没有动静的界面等。改动后既保留「一次操作一个框」，又让每一步
      // 都看得见。
      async function batchToggleMts(checked) {
        const boxes = Array.from(document.querySelectorAll(".mainstream-item input[type=checkbox]")).filter((cb) => !cb.disabled && cb.checked !== checked);
        if (!boxes.length) { modalNotice("info", "提示", checked ? "没有可纳入的已安装客户端" : "没有已勾选的项目"); return; }
        const verb = checked ? "纳入" : "移出";
        progressBegin(`${verb} ${boxes.length} 个客户端`);
        let ok = 0, fail = 0;
        for (const cb of boxes) {
          const name = cb.dataset.name;
          const mt = tools.find((t) => t.name === name) || {};
          const args = checked ? mtAddArgs(mt) : ["--remove-client", name];
          const res = await runCli(args);
          const done = !!(res && res.code === 0);
          progressStep(`${name} · ${done ? `已${verb}` : "失败"}`, done);
          if (done) {
            ok++;
            cb.checked = checked;
            cb.parentElement.classList.toggle("on", checked);
            const lbl = cb.parentElement.querySelector(".chk-label");
            if (lbl) { lbl.textContent = checked ? "已纳入" : "未纳入"; lbl.className = "chk-label" + (checked ? "" : " off"); }
          } else fail++;
        }
        await refreshBlocks(["agents", "mainstream"]);
        updateMtSum((SNAP && SNAP.mainstream_tools) || []);
        progressFinish(fail ? `${verb}完成（有失败）` : `${verb}完成`,
          fail === 0, `${ok} 个成功${fail ? `，${fail} 个失败` : ""}`);
      }
      $("mt-all").onclick = () => batchToggleMts(true);
      $("mt-none").onclick = () => batchToggleMts(false);

      const moreBtn = $("mt-more");
      if (moreBtn) moreBtn.addEventListener("click", () => {
        MT_EXPANDED = true;
        $("mt-list").innerHTML = renderMtList(tools, true);
        bindMtHandlers();
      });

      function bindMtHandlers() {
        document.querySelectorAll(".mainstream-item input[type=checkbox]").forEach((cb) => {
          cb.addEventListener("change", async () => {
            const name = cb.dataset.name;
            const willRegister = cb.checked;
            cb.disabled = true;
            const mt = tools.find((t) => t.name === name) || {};
            const args = willRegister ? mtAddArgs(mt) : ["--remove-client", name];
            const res = await runCli(args);
            if (res && res.code === 0) {
              cb.parentElement.classList.toggle("on", willRegister);
              const lbl = cb.parentElement.querySelector(".chk-label");
              if (lbl) { lbl.textContent = willRegister ? "已纳入" : "未纳入"; lbl.className = "chk-label" + (willRegister ? "" : " off"); }
              modalNotice("ok", "已完成", willRegister ? `${name} 已纳入管理` : `${name} 已移出管理`);
              await refreshBlocks(["agents", "mainstream"]);
              updateMtSum((SNAP && SNAP.mainstream_tools) || []);
            } else {
              modalNotice("err", "操作失败", (res && res.stderr) || "操作失败");
              cb.disabled = false;
              cb.checked = !willRegister;
            }
          });
        });
        document.querySelectorAll(".btn-mt-settings").forEach((btn) => {
          btn.addEventListener("click", (e) => {
            e.stopPropagation();
            const name = btn.dataset.name;
            const mt = tools.find((t) => t.name === name) || {};
            const existing = document.getElementById("mt-editor-" + name.replace(/[^a-zA-Z0-9_-]/g, "_"));
            if (existing) { existing.remove(); return; }
            const row = btn.closest(".mainstream-item");
            const editor = document.createElement("div");
            editor.className = "mt-editor";
            editor.id = "mt-editor-" + name.replace(/[^a-zA-Z0-9_-]/g, "_");
            const apps = (mt.app_bundles || []).join(", ");
            const cmds = (mt.commands || []).join(", ");
            const cfgs = (mt.config_paths || []).join(", ");
            const skills = (mt.skills_paths || []).join(", ");
            editor.innerHTML = `<div class="row"><span class="k">App Bundle</span><input type="text" data-f="app" value="${escapeHtml(apps)}" placeholder="/Applications/App.app" style="flex:1" /></div>
              <div class="row"><span class="k">${t("auto.aa3a33fe")}</span><input type="text" data-f="cli" value="${escapeHtml(cmds)}" placeholder="cli" style="flex:1" /></div>
              <div class="row"><span class="k">${t("auto.c876a725")}</span><input type="text" data-f="cfg" value="${escapeHtml(cfgs)}" placeholder="~/.x/mcp.json" style="flex:1" /></div>
              <div class="row"><span class="k">${t("auto.8fcb6d88")}</span><input type="text" data-f="skills" value="${escapeHtml(skills)}" placeholder="~/.x/skills" style="flex:1" /></div>
              <div class="row"><span class="k">${t("auto.4c06c62b")}</span><input type="text" data-f="mcpcfg" value="${escapeHtml(mt.config_path || "")}" placeholder="~/.x/mcp.json" style="flex:1" /></div>
              <div class="actions" style="margin-top:var(--sp-3)">
                <button class="ghost" data-role="cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
                <button class="primary" data-role="save">${t("auto.c73a0bc5")}</button>
              </div>`;
            row.insertAdjacentElement("afterend", editor);
            editor.querySelector('[data-role="cancel"]').onclick = () => editor.remove();
            editor.querySelector('[data-role="save"]').onclick = async () => {
              const v = (f) => editor.querySelector(`[data-f="${f}"]`).value.trim();
              const args = ["--add-client", name];
              if (mt.type) args.push("--client-type", mt.type);
              const sk = v("skills"); if (sk) args.push("--client-skills-path", sk);
              const mcfg = v("mcpcfg"); if (mcfg) args.push("--client-config-path", mcfg);
              if (mt.format && mt.format !== "json") args.push("--client-mcp-format", mt.format);
              const app = v("app"); if (app) args.push("--client-app-bundle", app);
              const cli = v("cli"); if (cli) args.push("--client-command", cli);
              const cfg = v("cfg"); if (cfg) args.push("--client-config-paths", cfg);
              const res = await runCli(args);
              if (res && res.code === 0) { showBanner("ok", `${name} 设置已保存并纳入`); closeModal(); refreshBlocks(["agents", "mainstream"]); }
              else showBanner("err", (res && res.stderr) || "保存失败");
            };
          });
        });
      }

      $("ac-cancel").onclick = closeModal;
      // 挂载端点：全选 / 清空快捷操作
      $("ac-attach").querySelectorAll("[data-attach-all], [data-attach-none]").forEach((b) => {
        b.addEventListener("click", () => {
          const want = b.dataset.attachAll !== undefined ? true : false;
          $("ac-attach").querySelectorAll("input[data-ep]").forEach((c) => { c.checked = want; });
        });
      });
      $("ac-save").onclick = async () => {
        const name = $("ac-name").value.trim();
        if (!name) { $("ac-name").focus(); modalNotice("err", "操作失败", "请填写名称（必填）"); return; }
        const btn = $("ac-save");
        btn.disabled = true;
        btn.textContent = "添加中…";
        const path = $("ac-path").value.trim();
        const type = $("ac-type").value;
        const cfg = $("ac-cfg").value.trim();
        const fmt = $("ac-fmt").value;
        const key = $("ac-key").value;
        const attach = Array.from($("ac-attach").querySelectorAll("input[data-ep]:checked")).map((c) => c.dataset.ep).join(",");
        const app = $("ac-app").value.trim();
        const cli = $("ac-cli").value.trim();
        const configs = $("ac-configs").value.trim();
        const args = ["--add-client", name];
        if (path) args.push("--client-skills-path", path);
        if (type) args.push("--client-type", type);
        if (cfg) args.push("--client-config-path", cfg);
        if (fmt && fmt !== "json") args.push("--client-mcp-format", fmt);
        if (key && key !== "mcpServers") args.push("--client-mcp-key-path", key);
        if (attach) args.push("--client-mcp-attach", attach);
        if (app) args.push("--client-app-bundle", app);
        if (cli) args.push("--client-command", cli);
        if (configs) args.push("--client-config-paths", configs);
        const res = await runCli(args);
        if (res && res.code === 0) {
          closeModal();
          modalNotice("ok", "已完成", `已添加客户端「${name}」`);
          refreshBlocks(["agents", "mainstream"]);
        } else {
          btn.disabled = false;
          btn.textContent = "添加";
          modalNotice("err", "操作失败", (res && res.stderr) || "添加失败");
        }
      };
    }

    /* 第 5 轮（1 个，已解环）── */
    async function setSkillState(skill, client, enable) {
      if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
      setInlineBusy(`${enable ? "启用" : "禁用"} ${skill} @ ${client}…`);
      let res = null;
      try {
        res = await runCli([enable ? "--enable-skill" : "--disable-skill", skill, "--client", client]);
      } finally {
        hideBusy();   // 必须关：showBusy 是全屏 dialog，漏关会锁死界面
      }
      if (res && res.code === 0) {
        modalNotice("ok", "已完成", `${enable ? "已启用" : "已禁用"} ${skill} @ ${client}`);
        await refreshBlocks(["skills", "agents"]);
        runUiSink("skillDetail", skill);   // 解环：不直接认 showSkillDetail
      } else {
        modalNotice("err", "操作失败", (res && res.stderr) || "操作失败");
      }
    }

    /* 级联第 1 轮（1 个）── */
    function showSkillDetail(skill) {
      const skills = (SNAP && SNAP.skills) || {};
      const cs = skills.clients_states || [];
      const meta = skills.skill_meta || {};
      const nesting = skills.skill_nesting || {};
      const d = meta[skill] || {};
      const desc = d.description || "（无描述）";
      const dispName = (d.name || "").trim() || skill;
      const srcPath = (skills.unified_dir || "无") + "/" + skill;
      const triggers = skillTriggers(d.description || "");
      const triggerChips = triggers.length
        ? `<div class="sh-triggers">${triggers.map((t) => `<span class="tag">${escapeHtml(t)}</span>`).join("")}</div>`
        : "";
      const homeLink = (d.homepage || "").trim()
        ? `<button type="button" class="sh-home" data-open-url="${escapeHtml(d.homepage)}">${ICONS.external}<span>${escapeHtml(d.homepage)}</span></button>`
        : "";
      const children = nesting[skill] || [];
      const nestHtml = children.length
        ? `<h4 class="sheet-section-title">子技能（${children.length}）</h4>
           <div class="sheet-nest">` + children.map((rel) => {
             const nm = nestedSkillName(rel);
             return `<div class="sheet-nest-item" title="${escapeHtml(rel)}"><span class="sn-name">${escapeHtml(nm)}</span><span class="sn-path">${escapeHtml(rel)}</span></div>`;
           }).join("") + `</div>`
        : "";
      const rows = cs.length
        ? cs.map((c) => {
            const st = (c.states || {})[skill];
            const isOn = st === "enabled";
            const label = st === "enabled" ? "已启用" : (st === "disabled" ? "已禁用" : "未挂载");
            const labelCls = st === "enabled" ? "ok-true" : (st === "disabled" ? "ok-false" : "ok-na");
            return `<div class="client-state-row" data-skill="${escapeHtml(skill)}" data-client="${escapeHtml(c.name)}">
              <span class="cr-name" title="${escapeHtml(c.name)}">${escapeHtml(c.name)}</span>
              <span class="cr-state" style="${st === "disabled" ? "color:var(--warn)" : ""}">${escapeHtml(label)}</span>
              <button type="button" class="switch" role="switch" aria-checked="${isOn ? "true" : "false"}" aria-label="切换 ${escapeHtml(skill)} 在 ${escapeHtml(c.name)} 的启用状态">
                <span class="sw-track"></span><span class="sw-knob"></span>
              </button>
            </div>`;
          }).join("")
        : '<div class="empty" style="margin:0">' + t("auto.a5fcdb5c") + '</div>';
      mountModal(`<div class="sheet-backdrop"><div class="sheet" role="dialog" aria-modal="true" aria-label="技能详情 ${escapeHtml(skill)}">
        <div class="sheet-head">
          <div class="sh-wrap"><h3>${escapeHtml(dispName)}</h3><div class="sh-mono mono">${escapeHtml(skill)}</div><div class="sh-desc">${escapeHtml(desc)}</div>${triggerChips}${homeLink}</div>
          <button class="sheet-close" id="sk-close" aria-label="关闭">${ICONS.cross}</button>
        </div>
        <div class="sheet-body">
          <div class="sheet-actions">
            <button type="button" class="btn-soft sm" data-action="skill-backup" data-skill="${escapeHtml(skill)}">${ICONS.box}<span>${t("auto.2aadd3e0")}</span></button>
            <button type="button" class="btn-soft sm" data-action="skill-export" data-skill="${escapeHtml(skill)}">${ICONS.download}<span data-i18n="btn.export">${t("btn.export")}</span></button>
            <button type="button" class="btn-soft sm" data-action="skill-rename" data-skill="${escapeHtml(skill)}">${ICONS.edit}<span>${t("auto.b8036203")}</span></button>
            <button type="button" class="btn-soft sm danger" data-action="skill-delete" data-skill="${escapeHtml(skill)}">${ICONS.cross}<span data-i18n="btn.delete">${t("btn.delete")}</span></button>
          </div>
          <div class="sheet-meta">
            <div class="row"><span class="k">${t("auto.696a053c")}</span><span class="v mono" title="${escapeHtml(srcPath)}">${escapeHtml(srcPath)}</span></div>
          </div>
          ${nestHtml}
          <h4 class="sheet-section-title">${t("auto.f027c1d7")}</h4>
          <div id="sk-clients">${rows}</div>
        </div>
      </div></div>`);
      $("sk-close").onclick = closeModal;
      document.querySelectorAll("#sk-clients .switch").forEach((sw) => {
        sw.addEventListener("click", () => {
          const row = sw.closest(".client-state-row");
          if (!row) return;
          setSkillState(row.dataset.skill, row.dataset.client, sw.getAttribute("aria-checked") !== "true");
        });
      });
    }

    /* 级联第 2 轮（1 个）── */
    function openRenameSkillModal(skill) {
      const meta = (SNAP && SNAP.skills && SNAP.skills.skill_meta) || {};
      const d = meta[skill] || {};
      const curName = (d.name || "").trim() || skill;
      const curDesc = d.description || "";
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card">
        <div class="cfm-title">编辑 ${escapeHtml(skill)} 的名称与描述</div>
        <div class="cfm-msg" style="white-space:normal">${t("auto.97616b91")}</div>
        <div class="form-field" style="margin-top:var(--sp-6)">
          <label class="ff-label" for="sk-rename-name">${t("ph.displayName")}</label>
          <input id="sk-rename-name" class="input" value="${escapeHtml(curName)}" placeholder="显示名" data-i18n-placeholder="ph.displayName">
        </div>
        <div class="form-field">
          <label class="ff-label" for="sk-rename-desc">${t("auto.9531a8ae")}</label>
          <textarea id="sk-rename-desc" class="input" rows="4" placeholder="一句话说明这个 skill 干什么" data-i18n-placeholder="ph.skillDesc">${escapeHtml(curDesc)}</textarea>
        </div>
        <div class="actions">
          <button class="cfm-btn-cancel" id="sk-rn-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="cfm-btn-danger" id="sk-rn-ok" style="background:var(--accent);border-color:var(--accent)" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div></div>`);
      $("sk-rn-cancel").onclick = closeModal;
      $("sk-rn-ok").onclick = async () => {
        if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); closeModal(); return; }
        const newName = $("sk-rename-name").value.trim();
        const newDesc = $("sk-rename-desc").value.trim();
        if (!newName && !newDesc) { modalNotice("warn", "请注意", "名称与描述至少填一项"); return; }
        closeModal();
        setInlineBusy(`保存 ${skill} 元数据…`);
        const args = ["--rename-skill", skill];
        if (newName) args.push("--new-name", newName);
        if (newDesc) args.push("--new-description", newDesc);
        let res = null;
        try { res = await runCli(args); } finally { hideBusy(); }
        if (res && res.code === 0) {
          modalNotice("ok", "已完成", `${skill} 元数据已保存`);
          await refreshBlocks(["skills", "agents"]);
          showSkillDetail(skill);
        } else modalNotice("err", "操作失败", cliErrDetail(res));
      };
    }

    /* 级联第 3 轮（1 个）── */
    function runSkillMenu(pm, skill) {
      closePop();
      if (pm === "detail") showSkillDetail(skill);
      else if (pm === "upgrade") runSkillUpgrade(skill);
      else if (pm === "backup") backupSkill(skill);
      else if (pm === "rollback") runSkillRollback(skill);
      else if (pm === "export") exportSkill(skill);
      else if (pm === "rename") openRenameSkillModal(skill);
      else if (pm === "delete") confirmDeleteSkill(skill);
      else if (pm === "uninstall") uninstallSkill(skill);
    }

    /* 级联第 4 轮（1 个）── */
    async function fixAllSkillsMcp() {
      console.info("[ops] fix-all skills+mcp+rules");
      const ok = await confirmModal("一键修复所有", "将对所有已安装客户端的 Skills 链接、MCP 配置与共享约束执行修复（带备份，未安装/无需修复的自动跳过；约束文件不存在时会新建）。继续？", false);
      if (!ok) return;
      // 逐条真实进度（2026-11-06）：每个「客户端 × 维度」跑一次 CLI，跑完才报一行。
      //
      // 为什么不沿用「--fix-skills / --fix-mcp 各跑一次」：那样整个过程只有两个
      // 真实动作，用户看不出修了哪些客户端、哪个失败；之前的 stages 数组只是按
      // 时间点亮的动画。改动后每一步都对应一次真实 CLI 调用，成败来自退出码。
      const agents = ((SNAP && SNAP.agents) || []).filter((a) => a.installed && a.mcp_config_path !== undefined);
      const clients = agents.filter((a) => a.installed);
      if (!clients.length) {
        modalNotice("info", "提示", "没有已安装的客户端需要修复。");
        return;
      }
      // 修复前先把约束类数据拉齐（2026-11-16 用户实测缺陷）。
      //
      // 为什么必须现拉：needFixRulesFor 依赖 SHARED_RULES.content 与 SHARED_AUDIT，
      // 而这两个都是启动时异步加载的模块级变量。任一为空时 needFixRulesFor 会
      // **静默 return false** —— 该客户端的约束维度被整个跳过，既不修复也不报错，
      // 最终却显示「已完成 N 项修复」。用户看到的正是「提示全部成功但约束没修」。
      // 现拉一份再判定，把「缓存没到时误判为无需修复」这条路堵死。
      await Promise.all([
        refreshRulesData().catch(() => {}),
      ]);
      const rulesReady = typeof SHARED_RULES !== "undefined"
        && !!(SHARED_RULES && (SHARED_RULES.content || "").trim());
      await runTaskModal("一键修复所有 Skills / MCP / 约束", async (step) => {
        const errs = [];
        let done = 0;
        for (const a of clients) {
          const name = a.name;
          // Skills 维度：只有声明了技能目录的客户端才修（否则 CLI 会报 unsupported）
          if (Array.isArray(a.skills_paths) && a.skills_paths.length) {
            const r = await runCli(["--fix-skills", "--client", name]);
            const good = !!(r && r.code === 0);
            step(`${name} · Skills ${good ? "已修复" : "失败"}`, good);
            if (good) done++;
            else errs.push(`${name} Skills：${(r && (cliFailLines(r) || cliErrDetail(r))) || "run_cli 无返回"}`);
          }
          // MCP 维度：只有声明了 MCP 配置路径的客户端才修
          if (a.mcp_config_path) {
            const r = await runCli(["--fix-mcp", "--client", name]);
            const good = !!(r && r.code === 0);
            step(`${name} · MCP ${good ? "已修复" : "失败"}`, good);
            if (good) done++;
            else errs.push(`${name} MCP：${(r && (cliFailLines(r) || cliErrDetail(r))) || "run_cli 无返回"}`);
          }
          // 约束维度（v0.46.7）：此前「一键修复」完全不含共享约束，用户按了之后
          // 约束列还是黄的。只有**确实需要写**的客户端才调用 CLI，避免每个客户端
          // 都白跑一次进程（那正是刷新慢的来源之一）。
          //
          // v0.50.3：不再让「共享约束内容读不到」变成静默跳过。内容为空是**全局**
          // 前置条件，不属于某个客户端 —— 直接记一条错误，让最终结论是「未完成」，
          // 而不是假装成功。
          if (!rulesReady) {
            errs.push("共享约束：读不到约束内容，未能修复任何客户端（请到「设置 → 共享约束」确认内容已保存）");
            step("约束 · 跳过（读不到共享约束内容）", false);
            break;
          }
          const needRules = needFixRulesFor(a);
          if (needRules) {
            const rr = await fixRulesFor(name, { silent: true });
            const good = !!(rr && rr.ok);
            step(`${name} · 约束 ${good ? "已写入" : (rr && rr.message) || "失败"}`, good);
            if (good) done++;
            else errs.push(`${name} 约束：${(rr && (rr.detail || rr.message)) || "未返回结果"}`);
          }
        }
        // 修复后回读校验（v0.50.3）：CLI 的 ok 只代表「写入动作没抛错」，
        // 不代表文件里真的已是当前内容（例如内容含无法识别的旧块、或写到了
        // 不参与审计的路径）。以审计结果收尾才是用户真正关心的答案。
        let stillBad = [];
        if (rulesReady) {
          const audit = await runCli(["--shared-rules-audit", "--format", "json"]);
          let payload = null;
          try { payload = JSON.parse(stripAnsi((audit && audit.stdout) || "{}")); } catch (e) { payload = null; }
          const rows = (payload && payload.rows) || [];
          const touched = new Set(clients.map((c) => c.name));
          stillBad = rows
            .filter((r) => touched.has(r.name) && r.enabled !== false)
            .filter((r) => !(r.state === "current" || r.state === "covered"))
            .map((r) => `${r.name} 约束：${(r.paths || []).map((p) => p.state).join(" / ") || r.state}`);
          stillBad.forEach((s) => errs.push(s));
        }
        if (errs.length) {
          return { ok: false, message: `已完成 ${done} 项，${errs.length} 项未完成`, detail: errs.join("\n") };
        }
        return { ok: true, message: `已完成 ${done} 项修复` };
      }, () => Promise.all([
        refreshBlocks(["agents", "skills", "mcp"]),
        refreshRulesData("一键修复"),
      ]));
    }

    return {
      renderSkills,
      syncCell, renderSkillList, renderSkillCatChips, renderSkillPager,
      skillCategory, skillDisplayName, nestedSkillName,
      _agentSkillsSummary,
      deriveSkillCategories,
      needFixSkillsFor,
      restoreSkillUpdates, syncUpgradeAllButton,
      skillCat,
      skillPage,
      skillSeg,
      skillStateFor,
      skillTriggers,
      skillUsage,
      skillView,
      confirmDeleteSkill,
      initSkillToolbar,
      runSkillRollback,
      backupSkill,
      exportSkill,
      renderAddPanel,
      setSkillState,
      showSkillDetail,
      openRenameSkillModal,
      runSkillMenu,
      fixAllSkillsMcp,
    };
  })();

  /* ── L2-b appearance：主题与缩放（批次 4）──
     原先这 4 个函数与 3 个常量散落在文件各处；收进同一个域后，
     「外观」相关的读写集中在一处，`THEME_KEY` / `SCALE_KEY` 也只在本域可见。 */
  const appearance = (() => {
    const THEME_KEY = "sms-theme";
    const SCALE_KEY = "sms-scale";
    const SCALE_OPTIONS = [0.9, 1, 1.1, 1.25];

    function applyTheme(mode, persist) {
      try { if (persist) localStorage.setItem(THEME_KEY, mode); } catch (e) { /* 隐私模式忽略 */ }
      const dark = mode === "dark" || (mode === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
      document.documentElement.classList.toggle("dark", dark);
      const meta = document.querySelector('meta[name="theme-color"]');
      if (meta) meta.setAttribute("content", dark ? "#0C0C0F" : "#FAFAFA");
      document.querySelectorAll("[data-theme-btn]").forEach((b) => b.classList.toggle("active", b.dataset.themeBtn === mode));
    }

    function currentThemeMode() {
      try { return localStorage.getItem(THEME_KEY) || "system"; } catch (e) { return "system"; }
    }

    function applyScale(scale, persist) {
      try { if (persist) localStorage.setItem(SCALE_KEY, String(scale)); } catch (e) { /* 隐私模式忽略 */ }
      document.documentElement.style.zoom = String(scale);
      document.querySelectorAll("[data-scale-btn]").forEach((b) => b.classList.toggle("active", parseFloat(b.dataset.scaleBtn) === scale));
    }

    function currentScale() {
      try {
        const v = parseFloat(localStorage.getItem(SCALE_KEY));
        return SCALE_OPTIONS.includes(v) ? v : 1;
      } catch (e) { return 1; }
    }

    /* 首页的视图/类型偏好（同为「用户显示偏好」，与主题缩放同域）：
       都是单行的 localStorage 键值读写。 */
    function homeView() { return loadStore("home-agent-view", "cards"); }
    function setHomeView(v) { saveStore("home-agent-view", v); }
    function homeType() { return loadStore("home-agent-type", "all"); }
    function setHomeType(v) { saveStore("home-agent-type", v); }

    return {
      applyTheme, currentThemeMode, applyScale, currentScale,
      THEME_KEY, SCALE_KEY, SCALE_OPTIONS,
      homeView, setHomeView, homeType, setHomeType,
    };
  })();

  /* ── L1-c overlay：弹层的显隐原语（批次 5）──
     这 4 个都是无状态、零内部依赖的工具函数：
       · openOverlay / closeOverlay —— 走 <dialog> 的 showModal/close，
         并维护 .hidden 类（两套机制并存是为了兼容不同容器）
       · setupMenuA11y —— 「⋯」菜单的键盘可达性
       · clearBanner —— 清除页头提示条 */
  const overlay = (() => {
    function openOverlay(el) {
      if (!el) return;
      if (typeof el.showModal === "function" && !el.open) el.showModal();
      el.classList.remove("hidden");
    }

    function closeOverlay(el) {
      if (!el) return;
      el.classList.add("hidden");
      if (typeof el.close === "function" && el.open) el.close();
    }

  /* `<dialog>` 的原生 ESC 会触发 `cancel` 事件并**直接关闭**，绕过我们的
     `closeOverlay` —— 于是 `hidden` 类没加上，下次 `openOverlay` 判断
     `!el.open` 为真会再 showModal 一次，状态错乱。
     统一在 cancel 里 preventDefault 再走 closeOverlay（2026-12-04）。 */
  function _bindDialogCancel() {
    ["dsh-market-panel", "mcp-market-panel", "market-panel",
     "provenance-panel", "insight-panel", "modal-root", "busy-root"].forEach((id) => {
      const el = $(id);
      if (!el || el.dataset.cancelBound) return;
      el.dataset.cancelBound = "1";
      el.addEventListener("cancel", (e) => {
        e.preventDefault();   // 阻止原生关闭，统一走 closeOverlay
        closeOverlay(el);
      });
    });
  }

    function setupMenuA11y(root) {
      const menu = root.querySelector(".pop-menu");
      if (!menu) return;
      menu.setAttribute("role", "menu");
      const items = root.querySelectorAll(".pm-item");
      items.forEach((b) => b.setAttribute("role", "menuitem"));
      if (items.length) items[0].focus();
    }

    function clearBanner() {}

    /* ── 弹层的无障碍与表单规范化（批次 10）──
       `_ensureDialogA11y` 补齐 aria-modal / aria-labelledby / 初始焦点；
       `_bindBackdropClose` 点遮罩关闭（走 closeModal，不自己掰 DOM）；
       `_normalizeFormModal` 把「单击即提交」的表单改成回车提交、Esc 取消，
       避免误触。这三个原先散落在文件各处，凡是新弹层都得想起它们 ——
       现在与 openOverlay/closeOverlay 同域，新弹层照着用即可。 */
    function _bindBackdropClose(root) {
      const bd = root.querySelector(".modal-backdrop");
      if (!bd) return;
      bd.addEventListener("click", (e) => {
        if (e.target === bd) closeModal();
      });
    }

    function _ensureDialogA11y(root) {
      const card = root.querySelector(".modal, .sheet");
      if (!card) return;
      if (!card.hasAttribute("role")) card.setAttribute("role", "dialog");
      if (!card.hasAttribute("aria-modal")) card.setAttribute("aria-modal", "true");
      if (!card.hasAttribute("aria-label")) {
        const t = card.querySelector(
          ".form-title, .cfm-title, .ad-name, .sheet-head h3, .prog-title, h3, h4"
        );
        const label = String((t && t.textContent) || "").trim().slice(0, 60);
        card.setAttribute("aria-label", label || "对话框");
      }
      if (!card.hasAttribute("tabindex")) card.setAttribute("tabindex", "-1");
    }

    function _normalizeFormModal(root) {
      const card = root.querySelector(".modal.modal-form");
      if (!card || card.querySelector(":scope > .form-body")) return;
      const actions = card.querySelector(":scope > .form-actions");
      if (!actions) return;
      const head = document.createElement("div");
      head.className = "form-head";
      const body = document.createElement("div");
      body.className = "form-body";
      [...card.children].forEach((el) => {
        if (el === actions) return;
        if (el.classList.contains("form-title") || el.classList.contains("form-sub")) head.appendChild(el);
        else body.appendChild(el);
      });
      card.insertBefore(head, card.firstChild);
      card.insertBefore(body, actions);
    }

    return { openOverlay, closeOverlay, setupMenuA11y, clearBanner,
             _bindBackdropClose, _ensureDialogA11y, _normalizeFormModal };
  })();

  /* ── L1-d notice：提示文案与进度弹框（批次 6）──
     `NOTICE_META` 是四种提示类型（ok/err/warn/info）的文案与图标表；
     4 个 progress* 函数负责进度弹框的开、逐步、收。

     （`showToast` 暂不迁入：它依赖 `ICONS` 常量表，留待后续批次。） */
  const notice = (() => {
    const NOTICE_META = {
      ok:   { label: "已完成",   path: '<path d="M20 6 9 17l-5-5"/>' },
      err:  { label: "操作失败", path: '<path d="M18 6 6 18M6 6l12 12"/>' },
      warn: { label: "请注意",   path: '<path d="M12 8v5M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z"/>' },
      info: { label: "提示",     path: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>' },
    };

    function progressBegin(title) {
      _progressSteps = [];
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card progress-card" role="dialog" aria-modal="true" aria-label="${escapeHtml(title)}" tabindex="-1">
        <div class="prog-spinner" aria-hidden="true"></div>
        <div class="cfm-title">${escapeHtml(title)}</div>
        <div class="prog-body" id="prog-body">${_progressInner()}</div>
        <div class="cfm-msg prog-count" id="prog-count">${t("auto.1a030d14")}</div>
      </div></div>`);
    }

    function progressStep(text, ok) {
      _progressSteps.push({ text: String(text), ok: ok === undefined ? null : !!ok });
      const body = $("prog-body");
      if (body) body.innerHTML = _progressInner();
      const cnt = $("prog-count");
      if (cnt) {
        const done = _progressSteps.filter((s) => s.ok !== null).length;
        cnt.textContent = done ? `已完成 ${done} / ${_progressSteps.length}` : "正在进行…";
      }
    }

    function progressFinish(title, ok, detail, detailHtml) {
      const badCount = _progressSteps.filter((s) => s.ok === false).length;
      const meta = ok ? NOTICE_META.ok : NOTICE_META.err;
      const kind = ok ? "ok" : "err";
      const stepsHtml = _progressSteps.length
        ? `<details class="prog-fold" ${ok ? "" : "open"}><summary>查看过程（${_progressSteps.length} 步${badCount ? `，失败 ${badCount}` : ""}）</summary><div class="prog-body">${_progressInner()}</div></details>`
        : "";
      const detailBlock = detailHtml
        ? `<div class="cfm-msg prog-detail">${detailHtml}</div>`
        : (detail ? `<div class="cfm-msg prog-detail">${escapeHtml(String(detail))}</div>` : "");
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card notice-card notice-${kind}" role="dialog" aria-modal="true" aria-label="${escapeHtml(title)}" tabindex="-1">
        <div class="cfm-icon notice-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" width="20" height="20">${meta.path}</svg></div>
        <div class="cfm-title">${escapeHtml(title)}</div>
        <div data-progress-replace="${kind}"></div>
        ${detailBlock}
        ${stepsHtml}
        <div class="actions"><button class="cfm-btn-cancel" id="prog-ok" data-i18n="btn.close">${t("btn.close")}</button></div>
      </div></div>`);
      const btn = $("prog-ok");
      if (btn) { btn.onclick = closeModal; try { btn.focus(); } catch (e) {} }
    }

    function _progressInner() {
      const rows = _progressSteps.map((st) => {
        const cls = st.ok === false ? "bad" : (st.ok === true ? "good" : "run");
        return `<div class="prog-step ${cls}"><span class="prog-dot"></span><span>${escapeHtml(st.text)}</span></div>`;
      }).join("");
      return `<div class="prog-list">${rows}</div>`;
    }

    /* ── 通知正文的拆句与统计（批次 10）──
       `_splitNotice` 把一句话拆成「结论 + 后续动作」两段（长句直铺读不下去）；
       `_noticeStatsHtml` 渲染「N 项已处理 / M 项待处理」的摘要行；
       `renderNoticeBody` 把二者拼成弹框正文。 */
    function _splitNotice(text) {
      const t = String(text || "").trim();
      const m = t.match(/^([\s\S]{0,200}?[。；;!?！？])([\s\S]+)$/);
      if (!m) return { lead: t, next: "" };
      const next = m[2].trim();
      // 后半句像「动作」才拆：含"请/需要/可/运行/执行/点击/到"或以命令行开头
      // 不用 \b：JS 的 \b 只认 ASCII 单词字符，中文前后永不构成词边界（实测「运行」匹配失败）
      const looksLikeAction = /^(请|需要|可|运行|执行|点击|打开|到|用)/.test(next)
        || /^--?\w/.test(next)
        || /(请|需要|可以|可)?.{0,8}(运行|执行|点击|打开|添加|配置)/.test(next);
      return looksLikeAction ? { lead: m[1].trim(), next } : { lead: t, next: "" };
    }

    function _noticeStatsHtml(stats) {
      if (!Array.isArray(stats) || !stats.length) return "";
      return `<div class="notice-stats">${stats.map((st) =>
        `<div class="notice-stat${st.tone ? " " + st.tone : ""}">
           <span class="notice-stat-v">${escapeHtml(String(st.value))}</span>
           <span class="notice-stat-k">${escapeHtml(String(st.label))}</span>
         </div>`).join("")}</div>`;
    }

    function renderNoticeBody(body) {
      const text = String(body == null ? "" : body);
      if (!text) return "";
      const lines = text.split("\n");
      if (lines.length <= 1) return escapeHtml(text);
      const head = escapeHtml(lines[0]);
      const rest = lines.slice(1).filter((l) => l.trim());
      if (!rest.length) return head;
      const items = rest.map((l) => `<li>${escapeHtml(l.replace(/^\s*[-•]\s*/, ""))}</li>`).join("");
      return `<div class="notice-lead">${head}</div><ul class="notice-list">${items}</ul>`;
    }

    return { progressBegin, progressStep, progressFinish, _progressInner, NOTICE_META,
             _splitNotice, _noticeStatsHtml, renderNoticeBody };
  })();

  /* ── L1-e paging：分页（批次 8）──
     `PAGE_SIZE_OPTIONS` / `PAGE_SIZE_DEFAULT` 是本域共享的两个常量；
     `loadPageSize`/`savePageSize` 按 key 读写每页条数（各页可独立记忆），
     `paginationBar` 渲染页码条。

     调用方 `SKILL_PAGE_SIZE = loadPageSize("skills")`（L~4910）在本域之后，
     `let` 初始化按源码顺序执行，因此这里的定义必须先于它 —— 已确认如此。 */
  const paging = (() => {
    const PAGE_SIZE_OPTIONS = [10, 20, 50, 100];
    const PAGE_SIZE_DEFAULT = 20;

    function loadPageSize(key) {
      const v = parseInt(loadStore("page-size-" + key, String(PAGE_SIZE_DEFAULT)), 10);
      return PAGE_SIZE_OPTIONS.includes(v) ? v : PAGE_SIZE_DEFAULT;
    }

    function savePageSize(key, v) { saveStore("page-size-" + key, String(v)); }

    function paginationBar(page, pages, opts) {
      const o = opts || {};
      if (!pages || pages <= 1) {
        // 单页时页码部分不渲染，但**结果范围与每页条数选择器仍要出现**
        // （2026-11-06）：只有 1 页时用户更需要知道「共几个」和能调大每页条数。
        if (o.total == null) return "";
        const per0 = o.perPage || 0;
        const tail = per0 > 0
          ? `<span class="pg-range">${escapeHtml(t("page.total", { n: o.total }))}</span><label class="pg-size">${escapeHtml(t("page.perPage"))} <select class="pg-size-sel" aria-label="${escapeHtml(t("page.perPageAria"))}">${PAGE_SIZE_OPTIONS.map((n) => `<option value="${n}"${n === per0 ? " selected" : ""}>${escapeHtml(t("page.perPageOpt", { n }))}</option>`).join("")}</select></label>`
          : `<span class="pg-range">${escapeHtml(t("page.total", { n: o.total }))}</span>`;
        return `<div class="pagination">${tail}</div>`;
      }
      const cur = Math.min(Math.max(0, page | 0), pages - 1);
      const out = [];
      out.push(`<button type="button" class="ghost sm pg-prev" data-sp="${cur - 1}" ${cur === 0 ? "disabled" : ""} aria-label="${escapeHtml(t("page.prev"))}"><span class="pg-arrow">‹</span> ${escapeHtml(t("page.prev"))}</button>`);

      const nums = [];
      for (let i = 0; i < pages; i++) {
        if (i === 0 || i === pages - 1 || (i >= cur - PAGINATION_WINDOW && i <= cur + PAGINATION_WINDOW)) nums.push(i);
        else if (nums[nums.length - 1] !== "…") nums.push("…");
      }
      for (const n of nums) {
        if (n === "…") out.push('<span class="pg-ellipsis" aria-hidden="true">…</span>');
        else out.push(`<button type="button" class="ghost sm pg-num${n === cur ? " current" : ""}" data-sp="${n}" ${n === cur ? 'aria-current="page"' : ""} aria-label="${escapeHtml(t('page.nth', { n: n + 1 }))}">${n + 1}</button>`);
      }

      out.push(`<button type="button" class="ghost sm pg-next" data-sp="${cur + 1}" ${cur >= pages - 1 ? "disabled" : ""} aria-label="${escapeHtml(t("page.next"))}">${escapeHtml(t("page.next"))} <span class="pg-arrow">›</span></button>`);

      // 结果范围：让用户知道「这一页到底是哪几条」（2026-11-06 用户要求）。
      // 例：第 41-60 条 / 共 248 条。total 可为 0，此时显示 0-0。
      if (o.total != null) {
        const per = o.perPage || 0;
        const from = Math.min(o.total, cur * per + 1);
        const to = Math.min(o.total, (cur + 1) * per);
        const rangeText = per > 0
          ? t("page.range", { s: from, e: to, t: o.total })
          : t("page.total", { n: o.total });
        out.push(`<span class="pg-range">${rangeText}</span>`);
        // 每页条数选择器：只在调用方提供 onPageSize（即可持久化）时渲染，
        // 避免在只读场景（如升级确认框）出现改了不生效的控件。
        if (per > 0) {
          const opts = PAGE_SIZE_OPTIONS.map((n) => `<option value="${n}"${n === per ? " selected" : ""}>${n} 条/页</option>`).join("");
          out.push(`<label class="pg-size">${escapeHtml(t("page.perPage"))} <select class="pg-size-sel" aria-label="${escapeHtml(t('page.perPageAria'))}">${opts}</select></label>`);
        }
      }
      return `<div class="pagination">${out.join("")}</div>`;
    }

    return { loadPageSize, savePageSize, paginationBar,
             PAGE_SIZE_OPTIONS, PAGE_SIZE_DEFAULT };
  })();

  /* ── L2-c mcp：MCP 端点判定与写操作结果整形（批次 9）──
     `AUTH_MODES` 是四种凭据来源（token/env/keychain/file）的文案表；
     其余 4 个函数负责「客户端是否支持 MCP」「端点覆盖范围」「是否需要修复」
     以及把 CLI 的写操作结果整形成可展示的任务记录。 */
  const mcp = (() => {
    const AUTH_MODES = {
      token: { label: "明文 Token", hint: "填在下面的输入框，会写进各客户端配置的 Authorization 头。" },
      env: { label: "环境变量", hint: "配置只写变量名，由客户端自己从环境变量取值。GUI 由 launchd 启动，读不到 shell profile。" },
      keychain: { label: "系统钥匙串", hint: "凭据存 macOS 登录钥匙串（或 Linux Secret Service），配置里只写服务名。" },
      file: { label: "凭据文件", hint: "凭据存本机 0600 文件，配置里只写文件路径。" },
    };

    function _supportsMcp(c) {
      if (!c) return false;
      if (c.supports_mcp === undefined) return !!c.config_path;
      return !!c.supports_mcp;
    }

    function _mcpEndpointScope(c) {
      const all = ((SNAP && SNAP.mcp && SNAP.mcp.endpoint_keys) || []).filter((k) => typeof k === 'string' && k);
      const declared = (c && Array.isArray(c.mcp_attach)) ? c.mcp_attach.filter((k) => typeof k === 'string' && k) : [];
      // 快照没有 endpoint_keys 时退回申报列表：宁可回到旧口径，也不能让分母变 0
      // 把所有客户端显示成「无端点」。
      const denominators = all.length ? all : declared;
      return { all, declared, denominators };
    }

    function needFixMcpFor(a) {
      const fixable = !!(a && a.installed && a.fix_supported);
      if (!fixable) return false;
      if (!a.mcp_config_path) return false;
      const eps = (SNAP && SNAP.mcp && SNAP.mcp.endpoint_status) || {};
      const attachKeys = (a.mcp_attach && a.mcp_attach.length) ? a.mcp_attach : [];
      if (!attachKeys.length) return false;
      let configured = 0;
      for (const key of attachKeys) {
        const s = eps[key];
        const rec = (s && s.records || []).find((r) => r.name === a.name) || null;
        if (rec && rec.mcp_configured) configured++;
      }
      return configured < attachKeys.length;
    }

    function mcpResultToTask(res, okMessage) {
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "")); } catch (e) { payload = null; }
      if (!payload || typeof payload !== "object" || !payload.status) {
        return { ok: false, message: "未识别到结构化结果", detail: cliFailLines(res) || cliErrDetail(res) };
      }
      const skippedList = payload.skipped_high_risk || [];
      const skippedText = skippedList.length
        ? `已跳过 ${skippedList.length} 条疑似客户端自带：${skippedList.map((s) => s.key).join("、")}` : "";
      const skippedDetail = skippedList.map((s) => `- ${s.key}：${s.reason || "疑似客户端自带"}`).join("\n");
      const attach = (payload.attach_updated || []).length
        ? `（已同步摘除挂载声明：${payload.attach_updated.join("、")}）` : "";
      switch (payload.status) {
        case "updated": {
          const count = (payload.removed || []).length;
          return { ok: true, message: okMessage + (count > 1 ? `（共 ${count} 条）` : "") + attach + (skippedText ? `（${skippedText}）` : "") };
        }
        case "unchanged":
          // 命中 0 条且确有被跳过高危的条目时，不能报「成功」——用户看到的应是「没清掉」。
          if (skippedDetail) {
            return { ok: false, message: "未清理任何条目（疑似客户端自带的条目默认不清理）", detail: skippedDetail };
          }
          return { ok: true, message: "没有匹配到要移除的条目" };
        case "dry-run":
          return { ok: true, message: "预演完成（未改动配置）", detail: payload.message || "" };
        case "refused":
          return {
            ok: false,
            message: "已拒绝" + (skippedText ? `（${skippedText}）` : ""),
            detail: [payload.message, ...(payload.high_risk || []).map((h) => `- ${h.key}：${h.risk_reason || ""}`)].join("\n"),
          };
        case "missing":
          return { ok: false, message: "配置文件缺失，未做改动", detail: payload.message };
        case "unsupported":
          return { ok: false, message: "该客户端不支持配置写入", detail: payload.message };
        case "error":
          return { ok: false, message: "操作未完成", detail: payload.message || cliErrDetail(res) };
        default: // 未知状态（CLI 新增 status 时兜底）
          return { ok: false, message: "操作未完成（" + payload.status + "）", detail: payload.message || cliErrDetail(res) };
      }
    }

    /* 「IDE/Agent」面板的条目：排除 is_agent === false 的供应商切换器
       （如 CC Switch —— 它有技能管理但不跑 agent）。统计与列表共用这一份口径。 */
    function toggleSkillsMoreMenu(btnEl) {
      const root = $("pop-root");
      if (!root) return;
      if (root.innerHTML) { root.innerHTML = ""; return; }
      const rect = btnEl ? btnEl.getBoundingClientRect() : null;
      const left = rect ? Math.max(12, rect.right - 200) : window.innerWidth - 220;
      const top = rect ? rect.bottom + 6 : 120;
      if (btnEl) btnEl.setAttribute("aria-expanded", "true");
      // 菜单项直接用 `data-action`，与页面其他按钮走**同一个**分发契约 ——
      // 这样不需要中间层，也不会漏掉 `delegation_contract` 要求的可识别按钮。
      root.innerHTML = `<div class="pop-menu" style="left:${left}px;top:${top}px" role="menu">
        <button class="pm-item" role="menuitem" data-action="open-provenance">${ICONS.info}<span>${t("btn.provenance")}</span></button>
        <button class="pm-item" role="menuitem" data-action="open-insight">${ICONS.info}<span>${t("auto.dc5374e0")}</span></button>
        <div class="pm-sep"></div>
        <button class="pm-item" role="menuitem" data-action="merge">${ICONS.refresh}<span data-i18n="btn.fixLinks">${t("btn.fixLinks")}</span></button>
      </div>`;
      setupMenuA11y(root);
    }

    function _agentsForPanel() {
      return ((SNAP && SNAP.agents) || []).filter((a) => a.is_agent !== false);
    }
    function probeVerdict(probe) {
      const p = probe || {};
      const err = String(p.error || "").trim();
      if (err === "not probed") return "unknown";
      const init = !!p.initialize_ok;
      const tools = !!p.tools_list_ok;
      // 既没有成功标记、也没有任何错误信息 => 快照没带探活结果
      if (!init && !tools && !err) return "unknown";
      return init && tools && !err ? "ok" : "fail";
    }
    function probeVerdictFromRecord(rec) {
      if (!rec) return "unknown";
      return rec.mcp_initialize_ok && rec.mcp_tools_list_ok ? "ok" : "fail";
    }
    function _autoConfigurable(c) {
      if (!c) return false;
      if (c.auto_configurable === undefined) return !!c.config_path;
      return !!c.auto_configurable;
    }
    function _acPathVals(arr) {
      if (!arr || !arr.length) return '<span class="ac-path-none" title="注册表未收录该默认项">' + t("auto.d2070deb") + '</span>';
      return arr.map((p) => `<span class="ac-path-val" title="${escapeHtml(p)}（点击复制）">${escapeHtml(_shortPath(p))}</span>`).join("");
    }
    function endpointAuthMode(ep) {
      const mode = String((ep && ep.auth_mode) || "token").toLowerCase();
      return AUTH_MODES[mode] ? mode : "token";
    }

    /* ── MCP 认证形态（批次 13）──
       `_manualOnly` 判断「支持 MCP 但不能自动写配置」（需用户手动配）；
       `authBadge` 渲染已配置/未配置的小徽标；
       `authModeBlock` 渲染认证方式的单选组。 */
    function _manualOnly(c) {
      return _supportsMcp(c) && !_autoConfigurable(c);
    }

    function authBadge(ep) {
      const mode = endpointAuthMode(ep);
      const configured = mode === "token"
        ? Boolean(ep && ep.auth_token)
        : Boolean(ep && (ep.auth_token_env || ep.auth_keychain || ep.auth_file));
      const source = mode === "env" ? (ep.auth_token_env || "")
        : mode === "keychain" ? (ep.auth_keychain || "")
        : mode === "file" ? (ep.auth_file || "") : "";
      const text = mode === "token" ? (configured ? "token" : "token · 未配置")
        : (configured ? source : `${mode} · 未声明来源`);
      const cls = mode === "token" ? "auth-badge" : "auth-badge is-ref";
      return `<span class="${cls}" title="${escapeHtml(AUTH_MODES[mode].label)}">${escapeHtml(text)}</span>`;
    }

    function authModeBlock(prefix, ep) {
      const mode = endpointAuthMode(ep);
      const opts = Object.entries(AUTH_MODES).map(([key, meta]) =>
        `<label class="auth-mode-opt"><input type="radio" name="${prefix}-auth-mode" value="${key}" ${key === mode ? "checked" : ""} /> ${meta.label}</label>`
      ).join("");
      const sourceValue = mode === "env" ? (ep.auth_token_env || "")
        : mode === "keychain" ? (ep.auth_keychain || "")
        : mode === "file" ? (ep.auth_file || "") : "";
      return `<div class="form-field">
          <label id="${prefix}-auth-mode-label">${t("auto.e9492d44")}</label>
          <div class="auth-mode-row" role="radiogroup" aria-labelledby="${prefix}-auth-mode-label">${opts}</div>
          <div class="note" id="${prefix}-auth-hint" style="margin-top:var(--sp-2)">${escapeHtml(AUTH_MODES[mode].hint)}</div>
        </div>
        <div id="${prefix}-auth-source" class="form-field" style="display:none">
          <label id="${prefix}-auth-source-label" for="${prefix}-auth-source-input">${t("auto.c63f79e6")}</label>
          <div class="cred-source-row"><input type="text" id="${prefix}-auth-source-input" placeholder="" /></div>
          <div class="cred-source-actions" id="${prefix}-auth-source-actions"></div>
        </div>
        <div class="form-field" id="${prefix}-token-field">
          <label for="${prefix}-token">${t("auto.f52de9df")}</label>
          <div class="token-row">
            <input type="password" id="${prefix}-token" placeholder="Bearer token 或 API key" data-i18n-placeholder="ph.token" autocomplete="off" />
            <button type="button" class="token-toggle" id="${prefix}-token-toggle" aria-label="显示或隐藏 Token">${t("auto.71b6771b")}</button>
          </div>
        </div>`;
    }

    /* 「∑」摘要：一个 Agent 的 MCP 配置路径与已挂端点计数（批次 13）。 */
    function _agentMcpSummary(tool) {
      const path = tool.mcp_config_path || "";
      // 未安装时该路径只是注册表默认值，与 Skills 目录同性质 → 一并淡化，三行保持一致
      const dimCls = tool.installed ? "" : " is-dim";
      const pathTag = path
        ? `<span class="ac-path-val${dimCls}" title="${escapeHtml(path)}（点击复制）">${escapeHtml(path)}</span>`
        : '<span class="ac-path-none">' + t("auto.be259505") + '</span>';
      const attach = (tool.mcp_attach || []).filter(Boolean);
      const n = attach.length;
      const countTag = n
        ? `<span class="tag" title="${tool.has_explicit_attach ? "手动指定端点" : "自动挂载全部可用端点"}">${n} 个端点</span>`
        : '<span class="tag" title="未声明挂载端点（非故障）">' + t("auto.8ddc1207") + '</span>';
      return pathTag + countTag;
    }

    /* ── MCP 客户端渲染链（第③步）──
       → renderMcpClients（客户端矩阵）。 */


    function renderMcpClients(mcp, endpoints) {
      const el = $("mcp-clients");
      if (!el) return;
      const clients = mcp.clients || [];
      if (!clients.length) {
        el.innerHTML = '<div class="empty">' + t("auto.30918068") + '<div class="empty-cta">${t("auto.2038ed39")}</div></div>';
        return;
      }

      // 单表覆盖矩阵：端点名只在表头出现一次，单元格只表达状态。
      // 此前「端点挂载状态」列（端点键 + ✓/⚠ + 来源长文案）与下方矩阵是同一份数据的
      // 两种写法，行内还要重复端点名，既宽又难纵向扫读；合并后纵向对齐、无重复。
      const epOrder = endpoints.map((e) => e.key);
      const seenEp = new Set(epOrder);
      clients.forEach((c) => {
        [].concat(c.mcp_attach || [], c.observed_attach || [], c.missing_attach || [], c.undeclared_attach || [])
          .forEach((k) => { if (k && !seenEp.has(k)) { seenEp.add(k); epOrder.push(k); } });
      });
      const epUrl = {};
      endpoints.forEach((e) => { epUrl[e.key] = e.url || ""; });

      // 四态语义在图例里解释一次，行内不再重复长文案。注意「不支持」与「缺失」
      // 是两件不同的事：缺失 = 声明要挂却没挂（异常）；不支持 = 客户端没有 MCP 能力
      // （不适用）。后者不计入异常数。
      //
      // 第五态（2026-11-12）：**支持 MCP 但只能手动接入**——有 MCP 能力，却没有
      // 本工具可写入的配置文件（如 ima.copilot 的 MCP 广场）。它既不是「不支持」，
      // 也不是「缺失」，单独计数、单独说明，避免把能力误报成缺陷。
      const nAnomaly = clients.filter((c) => (c.missing_attach || []).length).length;
      const nUnsupported = clients.filter((c) => !_supportsMcp(c)).length;
      const nManual = clients.filter((c) => _manualOnly(c)).length;
      const nDrift = clients.filter((c) => (c.drift || {}).suspected).length;
      const legend = '<div class="skill-legend mcp-legend">' +
        `<span class="legend-label">${escapeHtml(t("mcp.legend"))}</span>` +
        `<span class="legend-item"><span class="mcp-dot ok"></span>${escapeHtml(t("mcp.attached"))}</span>` +
        `<span class="legend-item"><span class="mcp-dot warn"></span>${escapeHtml(t("mcp.missingLong"))}</span>` +
        `<span class="legend-item"><span class="mcp-dot na"></span>${escapeHtml(t("mcp.notExpected"))}</span>` +
        `<span class="legend-item"><span class="mcp-dot manual"></span>${escapeHtml(t("mcp.manualLong"))}</span>` +
        `<span class="legend-item"><span class="mcp-dot off"></span>${escapeHtml(t("mcp.unsupportedLong"))}</span>` +
        `<span class="legend-note">${escapeHtml(t("mcp.summary", { c: clients.length, e: epOrder.length }))}` +
        (nManual ? escapeHtml(t("mcp.nManual", { n: nManual })) : "") +
        (nUnsupported ? escapeHtml(t("mcp.nUnsupported", { n: nUnsupported })) : "") +
        (nDrift ? ` · <span class="mcp-anomaly">${escapeHtml(t("mcp.nDrift", { n: nDrift }))}</span>` : "") +
        (nAnomaly ? ` · <span class="mcp-anomaly">${escapeHtml(t("mcp.nAnomaly", { n: nAnomaly }))}</span>` : "") +
        '</span></div>';

      const head = `<tr><th class="mcp-c-client">${escapeHtml(t("mcp.colClient"))}</th>` +
        epOrder.map((k) => {
          const t = epUrl[k] ? `${k}：${epUrl[k]}` : k;
          return `<th class="mcp-c-ep" title="${escapeHtml(t)}">${escapeHtml(k)}</th>`;
        }).join("") +
        `<th>${escapeHtml(t("mcp.colEntries"))}</th></tr>`;

      const rows = clients.map((c) => {
        // 四态依据**实际观测**：声明要挂却缺失 = 异常。此前只看 mcp_attach（未显式声明
        // 时等于端点库全集），未配置的客户端也会显示「已配置」，且 attached 被误标为「未纳管」。
        const unsupported = !_supportsMcp(c);
        const observed = new Set(c.observed_attach || []);
        const missing = new Set(c.missing_attach || []);
        const undeclared = new Set(c.undeclared_attach || []);
        const byEntry = {};
        (c.inventory || []).forEach((e) => {
          if (e.endpoint_key && !byEntry[e.endpoint_key]) byEntry[e.endpoint_key] = e.key;
        });

        // 端点列每个「已挂载」都是「该客户端已挂载端点」明细的入口，
        // 共用同一份 dataset 属性，点击后由 showMcpClass 打开清单。
        const epDetailAttrs = `data-action="show-mcp-class" data-name="${escapeHtml(c.name)}" data-class="attached"`;
        // 不支持 MCP：每个端点列给「不适用」横杠，而不是伪装成缺失。
        // 手动接入（支持但无配置文件）同样没有期望值，各端点列一律「不适用」，
        // 但原因不同——文案要区分开，否则又变成「把能力说成缺陷」。
        const manualOnly = _manualOnly(c);
        const cells = epOrder.map((k) => {
          if (unsupported) {
            return `<td class="mcp-c-ep"><span class="mcp-st off" title="${escapeHtml(t("mcp.unsupportedTip"))}">` +
              `<span class="mcp-dot off"></span>${escapeHtml(t("state.na"))}</span></td>`;
          }
          if (manualOnly) {
            return `<td class="mcp-c-ep"><span class="mcp-st manual" title="${escapeHtml(t("mcp.manualTip"))}">` +
              `<span class="mcp-dot manual"></span>${escapeHtml(t("mcp.manual"))}</span></td>`;
          }
          if (observed.has(k)) {
            const via = byEntry[k];
            let tip = via && via !== k ? t("mcp.providedBy", { via }) : t("mcp.existsInConfig");
            if (undeclared.has(k)) tip += t("mcp.notDeclared");
            // 「已挂载」自己就是明细入口：点开看该客户端挂了哪些端点。
            return `<td class="mcp-c-ep"><button type="button" class="mcp-st ok mcp-ep-btn" ${epDetailAttrs} ` +
              `title="${escapeHtml(tip + "；点击查看该客户端已挂载的端点")}">` +
              `<span class="mcp-dot ok"></span>${escapeHtml(t("mcp.attached"))}</button></td>`;
          }
          if (missing.has(k)) {
            return '<td class="mcp-c-ep"><span class="mcp-st warn" title="${escapeHtml(t("mcp.missingTip"))}">' +
              `<span class="mcp-dot warn"></span>${escapeHtml(t("mcp.missing"))}</span></td>`;
          }
          return '<td class="mcp-c-ep"><span class="mcp-st na" title="${escapeHtml(t("mcp.notExpectedTip"))}">' +
            `<span class="mcp-dot na"></span>${escapeHtml(t("mcp.notIncluded"))}</span></td>`;
        }).join("");

        // 支持 MCP 时标签说明期望来源；不支持时该槽位改说明能力缺失（来源无意义）。
        // 有端点丢失时，这个槽位优先说明「丢失的原因」并给出回流入口：
        // 有备份 = 本工具写入确实成功过、之后被别人改掉了（疑似外部改写）；
        // 无备份 = 只是尚未应用。两者都只需一次回流，但用户该不该警觉完全不同。
        const drift = c.drift || {};
        const lost = (drift.lost || []).length ? drift.lost : Array.from(missing);
        const src = unsupported
          ? '<span class="mcp-src off" title="客户端注册表未声明 MCP 能力，判定为不支持 MCP">' + t("auto.b88c57cc") + '</span>'
          : manualOnly
          ? `<span class="mcp-src manual" title="${escapeHtml(t("mcp.manualFixTip", { hint: c.manual_hint || t("mcp.manualAddInApp") }))}">${escapeHtml(t("mcp.needsManual"))}</span>`
          : (lost.length
            ? (drift.suspected
                ? `<span class="mcp-src drift" title="疑似被外部工具改写：本工具曾成功写入（最近备份 ${escapeHtml(drift.last_backup_at)}，共 ${drift.backup_count} 份），其后 ${escapeHtml(lost.join("、"))} 被移除。常见来源：CC Switch 切换通道、客户端自身升级重写配置。">${t("auto.6f9fbb1e")}</span>`
                : `<span class="mcp-src auto" title="尚未应用：期望挂载 ${escapeHtml(lost.join("、"))}，该配置文件里还没有">${t("auto.6cad6a68")}</span>`) +
              `<button type="button" class="mcp-fix" data-action="fix-mcp" data-name="${escapeHtml(c.name)}" title="按端点库把 ${escapeHtml(lost.join("、"))} 写回该客户端（写入前自动备份）">${t("auto.1816af9e")}</button>`
            : `<span class="mcp-src${c.has_explicit_attach ? "" : " auto"}" title="${escapeHtml(c.has_explicit_attach ? "来源：在 config.yaml 中显式声明了 mcp_attach" : "来源：未显式声明 mcp_attach，按端点库全集期望（自动）")}">` +
              `${c.has_explicit_attach ? escapeHtml(t("mcp.manual")) : escapeHtml(t("mcp.auto"))}</span>`);

        // 最后一列只承载端点列表达不了的信息：端点列已逐列给出「已挂载」，
        // 「挂载」列又给了 N/M 汇总，这里再列一遍同一事实只会让行变宽。
        // 故过滤掉「已挂载且端点已在表头」的条目，只留旧通道 / 未纳管 / 带风险标记
        // （疑似客户端自带）的条目；顺序固定为 旧通道 -> 未纳管 -> 其他，避免行与行
        // 之间顺序随 inventory 原始顺序抖动。
        const _clsRank = { legacy: 0, unmanaged: 1, attached: 2 };
        const invItems = (c.inventory || [])
          .filter((e) => {
            const cls = e.classification || "unmanaged";
            if (cls !== "attached" || e.high_risk) return true;
            // 端点库之外的附带条目（表头里没有这一列）不算重复，保留以免静默丢失。
            return !(e.endpoint_key && seenEp.has(e.endpoint_key));
          })
          .sort((a, b) => {
            const ra = _clsRank[a.classification || "unmanaged"];
            const rb = _clsRank[b.classification || "unmanaged"];
            const ca = ra === undefined ? 9 : ra;
            const cb = rb === undefined ? 9 : rb;
            if (ca !== cb) return ca - cb;
            return String(a.key).localeCompare(String(b.key));
          });
        const inv = invItems.map((e) => {
          const cls = e.classification || "unmanaged";
          const label = CLASS_TRANSLATE[cls] || cls;
          const color = CLASS_COLOR[cls] || "";
          const risk = e.high_risk
            ? `<span class="mcp-dot warn" title="${escapeHtml(e.risk_reason || "疑似客户端自带")}"></span>`
            : "";
          const bits = [];
          if (e.endpoint_key) bits.push(`端点：${e.endpoint_key}`);
          if (e.url) bits.push(e.url);
          if (e.command) bits.push(e.command);
          if (e.high_risk) bits.push(e.risk_reason || "疑似客户端自带");
          /* 重复端点（2026-12-04）：同一 URL 被两个键名写入配置时，
             用户在「已挂载」列（端点名）与这一列（配置键名）各看到一次，
             以为「删了又出现」。这里把「与 X 同 URL」摆在按钮上，
             两个键名的关系一眼可见。 */
          const dupOf = e.duplicate_of || [];
          if (dupOf.length) {
            bits.push(t("mcp.dupTip", {
              a: e.key, b: dupOf.join(", "), url: e.duplicate_url || "",
            }));
          }
          const tip = bits.join(" · ");
          const dupBadge = dupOf.length
            ? `<span class="tag-mini" aria-hidden="true">${escapeHtml(t("mcp.dupShort"))}</span>` : "";

          /* 旧通道标记要能被点开处理（2026-12-08 用户两次问「还是存在怎么办」）。
             ## 上一版的问题
             标记是 `<button>`，但只打开一个只读详情弹窗；真正的「清理」
             按钮在那个弹窗的最下面。用户看到「旧通道」三个字，点了没反应，
             以为功能坏了 —— 实测连续两轮反馈同一问题。
             ## 现在
             `legacy` 分类的标记末尾加一个明确的「清理」提示，
             `title` 也直说「点击清理」，用户知道该点它。 */
          const legacyHint = cls === "legacy"
            ? `<span class="tag-mini tag-act" aria-hidden="true">清理</span>` : "";
          const fullTip = cls === "legacy"
            ? `${tip} · 点击打开详情，可在其中清理该旧通道`
            : tip;
          return `<button type="button" class="tag tag-btn ${color}${dupOf.length ? " is-dup" : ""}" data-action="show-mcp-class" data-name="${escapeHtml(c.name)}" data-class="${escapeHtml(cls)}" title="${escapeHtml(fullTip)}">${risk}${escapeHtml(e.key)} · ${escapeHtml(label)}${dupBadge}${legacyHint}</button>`;
        }).join(" ") || '<span class="ok-na" data-i18n="state.none">' + t("state.none") + '</span>';

        const rowCls = unsupported ? ' class="is-unsupported"' : (missing.size ? ' class="is-anomaly"' : "");
        return `<tr${rowCls}>` +
          `<td class="mcp-c-client"><span class="mcp-client"><span class="mcp-client-name">${escapeHtml(c.name)}</span>${src}</span></td>` +
          cells +
          `<td>${inv}</td></tr>`;
      }).join("");

      el.innerHTML = legend + '<div class="table-scroll"><table class="mcp-table"><thead>' + head +
        '</thead><tbody>' + rows + '</tbody></table></div>';
    }


    /* MCP 页整体重绘（第⑤步）：闭包只剩自己。 */
    function renderMcp() {
      const mcp = (SNAP && SNAP.mcp) || {};
      const endpoints = mcp.endpoints || [];
      $("count-mcp").textContent = endpoints.length;
      renderMcpClients(mcp, endpoints);
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    /* ── 第 1 轮批量（12 个零依赖函数）── */
    async function cleanLegacyMcp(name) {
      const ok = await confirmModal("清理旧 MCP", `将直接移除 ${name} 的旧 Hermes/legacy 通道条目（旧通道），原配置会先备份。若该旧通道是它当前唯一的连接，删除后可用「修复 MCP」重新接入。未纳管条目不会被删除。继续？`, true, "清理");
      if (!ok) return;
      await runTaskModal(`清理 ${name} 的旧 MCP`, async () => {
        const res = await runCli(["--remove-legacy-mcp", "--client", name]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        const out = res.stdout || "";
        if (out.includes("旧通道条目已移除")) {
          return { ok: true, message: `${name} 的旧通道已清理` };
        } else if (out.includes("没有残留的旧通道条目")) {
          return { ok: true, message: `${name} 已无旧通道，无需清理` };
        } else if (out.includes("未安装") || out.includes("not-installed")) {
          return { ok: false, message: `${name} 未安装，无法清理` };
        }
        return { ok: false, message: "清理未完成", detail: cliFailLines(res) || "未识别到清理结果标记" };
      }, () => refreshBlocks(["agents", "mcp"]));
    }

    async function confirmRemoveClient(name) {
      const ok = await confirmModal("移出管理", `确认将 ${name} 移出管理？将在本机停用该客户端（不删共享注册表）、删除其残留配置文件与 skills 链接（统一仓库内容不受影响，配置会先备份）。`, true, "移出");
      if (!ok) return;
      await runTaskModal(`移出 ${name}`, async () => {
        const res = await runCli(["--remove-client", name]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) return { ok: true, message: `${name} 已移出管理` };
        return { ok: false, message: "移出失败", detail: cliErrDetail(res) };
      }, () => refreshBlocks(["agents", "skills", "mainstream"]));
    }

    async function removeEndpoint(key) {
      const ok = await confirmModal("删除端点", `确认删除端点 ${key}？此操作不可撤销。`, true, "删除");
      if (!ok) return;
      showBanner("warn", "正在删除端点…");
      runCli(["--remove-endpoint", key]).then((res) => {
        if (res && res.code === 0) { modalNotice("ok", "已完成", "端点已删除"); refreshBlocks(["endpoints"]); }
        else modalNotice("err", "操作失败", (res && res.stderr) || "删除失败");
      }).catch((err) => {
        modalNotice("err", "操作失败", "删除失败：" + (err && err.message || err));
      });
    }

    async function removeMcpClassEntries(name, cls) {
      // 必须在弹窗被 confirmModal 覆盖之前读取勾选框状态。
      const box = $("mcpcls-include-high");
      const include = !!(box && box.checked);
      const label = { legacy: "旧通道", unmanaged: "未纳管", attached: "已挂载" }[cls] || cls;
      const ok = await confirmModal(
        `清理全部${label}`,
        `将移除 ${name} 的全部「${label}」MCP 条目${include ? "（含疑似客户端自带）" : "（默认跳过疑似客户端自带的条目）"}。\n原配置会先备份。继续？`,
        true,
      );
      if (!ok) return;
      await runTaskModal(`清理 ${name} 的${label}`, async () => {
        const args = ["--remove-mcp-class", cls, "--client", name, "--format", "json"];
        if (include) args.push("--include-high-risk");
        const res = await runCli(args);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        return mcpResultToTask(res, `${label}已清理`);
      }, () => refreshBlocks(["agents", "mcp"]));
    }


    async function showConfigBackups(name) {
      const res = await runCli(["--list-config-backups", "--client", name, "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "")); } catch (e) { payload = null; }
      // 必须 Array.isArray 校验：后端字段缺失/形状变化时若直接 `.map`
      // 会抛 `backups.map is not a function` —— 探针实测抓到的真实缺陷
      // （2026-12-01）。空数组兜底让弹框显示「无备份」，而不是整页报错。
      const backups = Array.isArray(payload && payload.backups) ? payload.backups : [];
      const rows = backups.map((b) => `<div class="ad-entry">
          <span class="ad-e-key">${escapeHtml(b.mtime_text)}</span>
          <span class="ad-e-loc" title="${escapeHtml(b.path)}">${escapeHtml(b.suffix || b.path)}</span>
          <span class="ad-e-loc">${b.size} B</span>
          <button class="ad-clean" type="button" data-action="restore-config-backup"
            data-name="${escapeHtml(name)}" data-path="${escapeHtml(b.path)}">${t("auto.a0c6ec36")}</button>
        </div>`).join("");
      const emptyNote = (res && payload)
        ? '<div class="ad-none">' + t("auto.535e39cb") + '</div>'
        : `<div class="ad-none">无法读取备份列表：${escapeHtml(cliFailLines(res) || cliErrDetail(res))}</div>`;
      mountModal(`<div class="modal-backdrop"><div class="modal ad-modal">
        <div class="ad-head"><div class="ad-head-top"><span class="ad-type">${escapeHtml(name)}</span></div>
          <div class="ad-name">配置备份（${backups.length}）</div></div>
        <div class="ad-body"><div class="ad-section"><div class="ad-entries">${rows || emptyNote}</div></div></div>
        <div class="ad-foot"><button class="btn-cancel close-push" id="cfgbak-close" data-i18n="btn.close">${t("btn.close")}</button></div>
        <div class="ad-foot-note">${t("auto.9a329874")}</div>
      </div></div>`);
      $("cfgbak-close").onclick = closeModal;
    }

    function showMcpClass(name, cls) {
      const mcpCl = (SNAP && SNAP.mcp && SNAP.mcp.clients || []).find((c) => c.name === name);
      const inv = (mcpCl && mcpCl.inventory) || [];
      const items = inv.filter((e) => (e.classification || "unmanaged") === cls);
      const titleMap = { legacy: "旧通道（已失效）", unmanaged: "未纳管条目", attached: "已挂载端点" };
      const title = titleMap[cls] || "MCP 条目";
      const a = (SNAP && SNAP.agents || []).find((x) => x.name === name);
      const fixable = !!(a && a.fix_supported);
      const highCount = items.filter((e) => e.high_risk).length;

      const rows = items.map((e) => {
        const locType = e.url ? "URL" : (e.command ? "命令" : "");
        const locDetail = e.url ? escapeHtml(e.url) : (e.command ? escapeHtml(e.command) : "");
        const risk = e.high_risk
          ? `<span class="tag warn" title="${escapeHtml(e.risk_reason || "")}">${t("auto.1ddd565b")}</span>` : "";
        // 重复端点：同一 URL 的其它键名（2026-12-04）
        const dup = (e.duplicate_of || []).length
          ? `<span class="tag warn" title="${escapeHtml(t("mcp.dupTip", {
              a: e.key, b: (e.duplicate_of || []).join(", "), url: e.duplicate_url || "" }))}">${escapeHtml(t("mcp.dupWith", { b: (e.duplicate_of || []).join(", ") }))}</span>` : "";
        const del = fixable
          ? `<button class="ad-clean" type="button" data-action="remove-mcp-entry"
               data-name="${escapeHtml(name)}" data-key="${escapeHtml(e.key)}"
               data-high="${e.high_risk ? "1" : "0"}"
               data-reason="${escapeHtml(e.risk_reason || "")}" data-i18n="btn.delete">${t("btn.delete")}</button>`
          : "";
        return `<div class="ad-entry mcp-entry">
          <span class="ad-e-key">${escapeHtml(e.key)}</span>
          <span class="tag ${cls === "legacy" ? "warn" : ""}">${escapeHtml(CLASS_TRANSLATE[cls] || title)}</span>
          ${risk}
          ${dup}
          <span class="ad-e-loc" title="${locDetail}">${locType ? `<span class="mcp-loc-type">${locType}</span> ${locDetail}` : `<span class="ad-none">${t("auto.2de77227")}</span>`}</span>
          ${del}
        </div>`;
      }).join("");

      // 批量清理：默认跳过高风险条目，勾选后才纳入（checkbox 只在确有条目可勾时出现）
      const bulk = (fixable && items.length)
        ? `<div class="ad-cleanbar">
             <span class="ad-clean-note">共 ${items.length} 条${highCount ? `，其中 ${highCount} 条疑似客户端自带` : ""}</span>
             ${highCount ? `<label class="note" style="display:inline-flex;align-items:center;gap:var(--gap-2)">
               <input type="checkbox" id="mcpcls-include-high" />
               包含疑似客户端自带（${highCount}）
             </label>` : ""}
             <button class="ad-clean-btn" type="button" data-action="remove-mcp-class"
               data-name="${escapeHtml(name)}" data-class="${escapeHtml(cls)}">清理全部${escapeHtml(title)}</button>
           </div>`
        : "";

      const footNote = fixable
        ? "删除前会自动备份到 <配置文件名>.bak-<时间戳>；需要时可用「从备份恢复」还原（还原为整文件覆盖）。"
        : "该客户端不支持配置写入（fix_supported=false），因此不提供删除。";

      mountModal(`<div class="modal-backdrop"><div class="modal ad-modal">
        <div class="ad-head">
          <div class="ad-head-top"><span class="ad-type">${escapeHtml(name)}</span><span class="tag ${cls === "legacy" ? "warn" : ""}">${escapeHtml(title)}</span></div>
          <div class="ad-name">${escapeHtml(title)}</div>
        </div>
        <div class="ad-body">
          <div class="ad-section">
            <div class="ad-entries">${rows || '<div class="ad-none">' + t("auto.37dc918c") + '</div>'}</div>
            ${bulk}
          </div>
        </div>
        <div class="ad-foot">
          ${fixable ? `<button class="btn-soft" type="button" data-action="show-config-backups" data-name="${escapeHtml(name)}">${t("auto.89694108")}</button>` : ""}
          <button class="btn-cancel close-push" id="mcpcls-close" data-i18n="btn.close">${t("btn.close")}</button>
        </div>
        <div class="ad-foot-note">${escapeHtml(footNote)}</div>
      </div></div>`);
      $("mcpcls-close").onclick = closeModal;
    }

    async function testEndpointConnection(key, url, token, transport, command, authArgs) {
      const panel = $("ep-test-panel") || $("ee-test-panel");
      if (!panel) return;
      panel.className = "test-panel show loading";
      panel.innerHTML = '<div class="tp-head">' + t("auto.c08c3471") + '</div>';
      try {
        // 探测「尚未入库」的新端点：内联传 url / transport / token，后端据此组装临时条目，
        // 不再要求 key 已存在于端点库（否则新增端点时测试会误报「端点不存在」）。
        const args = ["--test-endpoint", key, "--endpoint-transport", transport];
        const isStdio = transport === "stdio";
        if (isStdio) {
          const cmd = (command || "").trim();
          if (!cmd) { panel.className = "test-panel show err"; panel.innerHTML = '<div class="tp-head">' + t("auto.1e2b42cb") + '</div><div class="tp-err">${t("auto.2db3b009")}</div>'; return; }
          args.push("--endpoint-command", cmd);
        } else if (!url) {
          panel.className = "test-panel show err";
          panel.innerHTML = '<div class="tp-head">' + t("auto.1e2b42cb") + '</div><div class="tp-err">${t("auto.1c8d229c")}</div>';
          return;
        } else {
          args.push("--endpoint-url", url);
        }
        // 认证：引用型只传声明（后端按引用取真值探测），明文型传 token。
        if (authArgs && authArgs.length) args.push(...authArgs);
        else if (token) args.push("--endpoint-auth-token", token);
        const res = await runCli(args);
        if (!res || res.code === undefined) {
          panel.className = "test-panel show err";
          panel.innerHTML = '<div class="tp-head">' + t("auto.1e2b42cb") + '</div><div class="tp-err">${t("auto.6d5fa745")}</div>';
          return;
        }
        const data = JSON.parse(res.stdout || "{}");
        if (data.ok) {
          const tools = (data.tool_names || []).map(t => `<span class="tp-tool">${escapeHtml(t)}</span>`).join("");
          panel.className = "test-panel show ok";
          panel.innerHTML = `<div class="tp-head">连接成功 - ${data.tool_names ? data.tool_names.length : 0} 个工具（${escapeHtml(data.transport || "streamable-http")}）</div>
            ${tools ? '<div class="tp-tools">'+tools+'</div>' : ''}`;
        } else {
          panel.className = "test-panel show err";
          panel.innerHTML = `<div class="tp-head">${t("auto.1e2b42cb")}</div><div class="tp-err">${escapeHtml(data.error || "未知错误")}</div>`;
        }
      } catch (e) {
        panel.className = "test-panel show err";
        panel.innerHTML = `<div class="tp-head">${t("auto.9aa5289e")}</div><div class="tp-err">${escapeHtml(e.message || String(e))}</div>`;
      }
    }

    async function testStoredEndpoint(key) {
      // 从快照取端点摘要（name / url / command / transport / 认证方式；凭据已脱敏）
      const mcp = (SNAP && SNAP.mcp) || {};
      const ep = (mcp.endpoints || []).find(e => e.key === key) || {};
      const isStdio = (ep.transport || "streamable-http") === "stdio";
      const address = isStdio ? (ep.command || "-") : (ep.url || "-");

      mountModal(`<div class="modal-backdrop"><div class="modal modal-form test-modal">
        <div class="form-title">测试连接 - ${escapeHtml(key)}</div>
        <div class="form-sub">${t("auto.be109170")}</div>
        <div class="ts-body" id="ts-body">
          <div class="ts-loading"><div class="ts-spinner"></div>${t("auto.ddf1a7d0")}</div>
        </div>
        <div class="form-actions">
          <button class="btn-cancel" id="ts-close" data-i18n="btn.close">${t("btn.close")}</button>
        </div>
      </div></div>`);

      $("ts-close").onclick = closeModal;

      try {
        const res = await runCli(["--test-endpoint", key]);
        if (!res || res.code === undefined) throw new Error("无法连接 CLI");
        const data = JSON.parse(res.stdout || "{}");
        const body = $("ts-body");
        const summary = `<div class="ts-summary">
            <span class="k">${t("auto.2a1cad5f")}</span><span class="v">${escapeHtml(key)}</span>
            <span class="k">${t("skill.colName")}</span><span class="v">${escapeHtml(ep.name || "-")}</span>
            <span class="k">${t("auto.14b6b3a2")}</span><span class="v">${escapeHtml(data.transport || ep.transport || "streamable-http")}</span>
            <span class="k">${t("auto.67d2d797")}</span><span class="v">${escapeHtml(address)}</span>
          </div>`;
        if (data.ok) {
          const tools = data.tool_names || [];
          body.innerHTML = `<div class="ts-result ok">
              <div class="ts-badge">${t("auto.eb066358")}</div>
              ${summary}
              <div class="ts-tools-label">发现 ${tools.length} 个工具</div>
              ${tools.length
                ? '<div class="ts-tools">' + tools.map(t => `<span class="ts-tool">${escapeHtml(t)}</span>`).join("") + '</div>'
                : '<div class="ts-empty">' + t("auto.9bcf4af0") + '</div>'}
            </div>`;
        } else {
          body.innerHTML = `<div class="ts-result err">
              <div class="ts-badge">${t("auto.2c056f18")}</div>
              ${summary}
              <div class="ts-error">${escapeHtml(data.error || "未知错误")}</div>
            </div>`;
        }
      } catch (e) {
        $("ts-body").innerHTML = `<div class="ts-result err">
            <div class="ts-badge">${t("auto.9aa5289e")}</div>
            <div class="ts-error">${escapeHtml(e.message || String(e))}</div>
          </div>`;
      }
    }

    function openUnifiedDirModal() {
      const current = (SNAP && SNAP.skills && SNAP.skills.unified_dir) || "";
      const hasDialog = !!(window.__TAURI_PLUGIN_DIALOG__ && window.__TAURI_PLUGIN_DIALOG__.open);

      mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
        <div class="form-title">${t("auto.45f23c04")}</div>
        <div class="form-sub">${t("auto.b2fde568")}</div>
        <div class="form-row">
          <div class="form-field" style="flex:1">
            <input type="text" id="ud-path" placeholder="~/.skills-manager/skills" value="${escapeHtml(current)}" />
          </div>
          ${hasDialog ? '<button type="button" id="ud-pick" class="btn-cancel" style="padding: var(--sp-3) var(--sp-6);font-size:var(--fs-sm);border-radius:var(--r-control)">' + t("auto.ed358091") + '</button>' : ''}
        </div>
        <div class="form-actions">
          <button class="btn-cancel" id="ud-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button id="ud-save" class="btn-save" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div></div>`);
      $("ud-cancel").onclick = closeModal;
      $("ud-save").onclick = async () => {
        const dir = $("ud-path").value.trim();
        if (!dir) { showBanner("err", "目录不能为空"); return; }
        const res = await runCli(["--set-unified-dir", dir]);
        closeModal();
        if (res && res.code === 0) { showBanner("ok", "统一目录已更新"); refreshBlocks(["agents", "mainstream"]); }
        else showBanner("err", (res && res.stderr) || "设置失败");
      };
      if (hasDialog) {
        $("ud-pick").onclick = async () => {
          try {
            const selected = await window.__TAURI_PLUGIN_DIALOG__.open({ directory: true, multiple: false, title: "选择统一技能目录" });
            if (selected && typeof selected === "string") $("ud-path").value = selected;
          } catch (e) { console.error("folder picker error:", e); }
        };
      }
    }

    function renderMergeRows(rows) {
      const tbody = $("merge-tbody");
      const pager = $("merge-pager");
      if (!tbody) return;
      const pageCount = Math.max(1, Math.ceil(rows.length / MERGE_PAGE_SIZE));
      if (_mergePage > pageCount) _mergePage = pageCount;
      const start = (_mergePage - 1) * MERGE_PAGE_SIZE;
      const items = rows.slice(start, start + MERGE_PAGE_SIZE);

      if (rows.length === 0) {
        tbody.innerHTML = '<tr><td colspan="5" class="empty-cell">' + t("auto.2ac2efba") + '</td></tr>';
      } else {
        tbody.innerHTML = items.map((r) => {
          const st = SKILL_STATUS[r.status] || { label: r.status || "未知", cls: "" };
          const act = mergeActionOf(r);
          return `<tr>
            <td>${escapeHtml(r.tool_name || "-")}</td>
            <td class="mono muted">${escapeHtml(r.type || "-")}</td>
            <td class="mono path-cell" title="${escapeHtml(r.path || "")}">${escapeHtml(r.path || "-")}</td>
            <td><span class="tag ${st.cls}">${escapeHtml(st.label)}</span></td>
            <td class="wrap-cell"><span class="tag ${act.cls}">${escapeHtml(act.label)}</span></td>
          </tr>`;
        }).join("");
      }

      if (pager) {
        // 单页时也要渲染：每页条数选择器在只有一页时仍需可改（否则用户没法调整）。
        // 这依赖 paginationBar 的「pages<=1 返回空串」——所以单页这里改用它，
        // 让 total/perPage 照常输出，只由 paginationBar 决定页码部分为空。
        pager.innerHTML = paginationBar(_mergePage - 1, pageCount, { total: rows.length, perPage: MERGE_PAGE_SIZE })
          || `<div class="pagination"><span class="pg-range">共 ${rows.length} 条</span><label class="pg-size">${t("auto.pagePerSize")}<select class="pg-size-sel" aria-label="${escapeHtml(t('page.perPageAria'))}">${PAGE_SIZE_OPTIONS.map((n) => `<option value="${n}"${n === MERGE_PAGE_SIZE ? " selected" : ""}>${n} 条/页</option>`).join("")}</select></label></div>`;
        pager.querySelectorAll("[data-sp]").forEach((b) => {
          b.onclick = () => {
            _mergePage = parseInt(b.dataset.sp, 10) + 1;
            renderMergeRows(rows);
          };
        });
        const sel = pager.querySelector(".pg-size-sel");
        if (sel) {
          sel.onchange = () => {
            const v = parseInt(sel.value, 10);
            if (!PAGE_SIZE_OPTIONS.includes(v)) return;
            MERGE_PAGE_SIZE = v;
            savePageSize("merge", v);
            _mergePage = 1;
            renderMergeRows(rows);
          };
        }
      }
    }

    async function _homeDir() {
      if (_homeCache !== null) return _homeCache;
      try {
        const core = (window.__TAURI__ && window.__TAURI__.core) || null;
        _homeCache = core && typeof core.invoke === "function" ? String(await core.invoke("home_dir") || "") : "";
      } catch (_) {
        _homeCache = "";
      }
      return _homeCache;
    }

    /* ── 第 2 轮批量（6 个）── */


    async function removeMcpEntry(name, key, high, reason) {
      const msg = high
        ? `「${key}」疑似客户端自带${reason ? `（${reason}）` : ""}，删除可能破坏该客户端的功能。\n原配置会先备份。确认继续？`
        : `将从 ${name} 的 MCP 配置中移除条目「${key}」。\n原配置会先备份，可用「从备份恢复」还原。继续？`;
      const ok = high
        ? await confirmTypedKeyModal("删除疑似客户端自带条目", msg, key)
        : await confirmModal("删除 MCP 条目", msg, true, "删除");
      if (!ok) return;
      await runTaskModal(`删除 ${name} 的 ${key}`, async () => {
        const args = ["--remove-mcp-entry", key, "--client", name, "--format", "json"];
        if (high) args.push("--force-high-risk");
        const res = await runCli(args);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        return mcpResultToTask(res, `已删除 ${key}`);
      }, () => refreshBlocks(["agents", "mcp"]));
    }

    async function reprobeEndpoints(btnEl) {
      if (LOADING) {
        // 不能静默 return（评审 M1）：用户点的是**另一个**按钮时，
        // 那个按钮没被禁用，点了毫无反应 —— 用户会以为「点坏了」。
        // 明确告诉他正在忙，并说明该等哪个操作。
        showBanner("warn", "上一个操作仍在进行中，请等它完成后再试。");
        return;
      }
      LOADING = true;
      // 新一轮检查开始：清掉上一轮的错误横幅。showBanner 无自动消失机制，
      // 不清会永久残留——用户修好配置后旧横幅还挂着「端点检查失败」，看起来
      // 像问题还在（实测误导，2026-10-22 用户反馈「好像还是存在」即此）。
      clearBanner();
      const btn = btnEl;
      const orig = btn ? btn.textContent : "";
      if (btn) { btn.disabled = true; btn.textContent = "检查中…"; }
      setInlineBusy("正在全量检查（3 维度对比 + 端点探活）…");
      let ok = false;
      try {
        // 1. 3 维度快照对比（与托盘巡检同一条命令；退出码 0=执行成功，
        //    has_changes 字段才是「有无变更」的判据——与托盘 snapshot_has_changes 同源）
        const snapRes = await runCli(["--snapshot", "--format", "json"]);
        let diff = null;
        if (snapRes && snapRes.code === 0) {
          diff = JSON.parse(snapRes.stdout);
        } else if (snapRes) {
          showBanner("err", "快照对比失败：" + (snapRes.stderr || cliErrDetail(snapRes) || `退出码 ${snapRes.code}`));
        }
        // 2. 端点库整体探活。退出码 1 = 探活了但端点不通。**这是有效结论而非执行失败**：
        //    把结果照样呈现出来，让用户看到具体错误（与托盘巡检的退出码语义一致）。
        const res = await runCli(["--endpoint-status", "--format", "json"]);
        if (res && (res.code === 0 || res.code === 1)) {
          ENDPOINT_STATUS = JSON.parse(res.stdout);
          ENDPOINT_CHECKED_AT = Date.now();
          SNAPSHOT_DIFF_CACHE = diff;
          renderEndpointStatus();
          ok = !!diff;   // 快照对比失败（diff=null）不算整体成功
        } else if (res) {
          // stderr 可能为空（如纯退出码失败）——空时回退到 stdout 详情或退出码，
          // 不拼出「检查失败:」这种无信息横幅。
          showBanner("err", "端点检查失败：" + (res.stderr || cliErrDetail(res) || `退出码 ${res.code}`));
        }
      } catch (err) {
        showBanner("err", "全量检查失败（非审计结论）：" + err);
      } finally {
        LOADING = false;
        if (btn) { btn.disabled = false; btn.textContent = orig; }
        hideBusy();   // 必须关：全屏 dialog 漏关会锁死界面
      }
      modalNotice(ok ? "ok" : "err", ok ? "全量检查完成" : "全量检查失败", ok ? "3 维度对比与端点探活均已完成，结果见下方「端点状态」区。" : "检查未能完成，请查看页面横幅了解原因。");
    }

    async function loadDshPlugins() {
      const el = $("dsh-body");
      if (!el) return;
      el.innerHTML = '<div class="hint">' + t("auto.9ea7ba94") + '</div>';
      try {
        const res = await runCli(["--dsh-plugins", "--format", "json"], "读取 DSH 插件清单（只读）");
        if (!res || res.code !== 0) {
          setDshNavCount(null);
          el.innerHTML = `<div class="empty"><b>${t("auto.d9f607a2")}</b>${escapeHtml(((res && cliErrDetail(res)) || "未知错误"))}</div>`;
          return;
        }
        DSH_DATA = JSON.parse(res.stdout || "{}");
        setDshNavCount(DSH_DATA);
        DSH_NAV_LOADED = true;   // 进页拉到的是同一份数据，标记已加载避免重复拉
        renderDshPlugins();
      } catch (e) {
        setDshNavCount(null);
        el.innerHTML = `<div class="empty"><b>${t("auto.451752ed")}</b>${escapeHtml(String(e))}</div>`;
      }
    }

    async function loadDshNavCount(force) {
      if (!tauriInvoke) return;                 // 浏览器预览模式：保持示例态
      if (DSH_NAV_LOADED && !force) return;     // 每次刷新快照只拉一次
      try {
        const res = await runCli(["--dsh-plugins", "--format", "json"], "读取 DSH 插件计数（只读）");
        setDshNavCount(res && res.code === 0 ? JSON.parse(res.stdout || "{}") : null);
        if (res && res.code === 0) DSH_NAV_LOADED = true;
      } catch (e) {
        setDshNavCount(null);                   // 失败显示 "-"，不谎报 0
      }
    }

    function toggleAgentMenu(btnEl, name) {
      const root = $("pop-root");
      if (!root) return;
      if (root.innerHTML) { root.innerHTML = ""; return; }
      const rect = btnEl ? btnEl.getBoundingClientRect() : null;
      const left = rect ? Math.max(12, rect.right - 176) : window.innerWidth - 200;
      const top = rect ? rect.bottom + 6 : 120;
      const a = (SNAP && SNAP.agents || []).find((x) => x.name === name);
      const isConfigOnly = !!(a && a.install_state === "config_only");
      const needSkills = needFixSkillsFor(a);
      const needMcp = needFixMcpFor(a);
      const needRules = needFixRulesFor(a);
      const fixItems = (needSkills || needMcp || needRules)
        ? `<div class="pm-sep"></div>
           ${needSkills ? `<button class="pm-item" data-pm="fix-skills" data-name="${escapeHtml(name)}">${ICONS.check}<span>${t("auto.30554db4")}</span></button>` : ""}
           ${needMcp ? `<button class="pm-item" data-pm="fix-mcp" data-name="${escapeHtml(name)}">${ICONS.check}<span>${t("auto.b0b64f58")}</span></button>` : ""}
           ${needRules ? `<button class="pm-item" data-pm="fix-rules" data-name="${escapeHtml(name)}">${ICONS.check}<span>${t("auto.636ab7fe")}</span></button>` : ""}`
        : "";
      const cleanupItem = isConfigOnly
        ? `<div class="pm-sep"></div>
           <button class="pm-item danger" data-pm="cleanup-config" data-name="${escapeHtml(name)}">${ICONS.cross}<span>${t("auto.b50e3ce3")}</span></button>`
        : "";
      root.innerHTML = `<div class="pop-menu" style="left:${left}px;top:${top}px">
        <button class="pm-item" data-pm="detail" data-name="${escapeHtml(name)}">${ICONS.info}<span data-i18n="btn.viewDetail">${t("btn.viewDetail")}</span></button>
        <button class="pm-item" data-pm="rescan" data-name="${escapeHtml(name)}">${ICONS.search}<span data-i18n="btn.rescan">${t("btn.rescan")}</span></button>
        ${fixItems}${cleanupItem}
        <div class="pm-sep"></div>
        <button class="pm-item danger" data-pm="remove" data-name="${escapeHtml(name)}">${ICONS.cross}<span>${t("auto.36955e9f")}</span></button>
      </div>`;
      setupMenuA11y(root);
      // 自检（v0.44.2）：判定依据落到控制台，出现「格子黄但菜单没有修复项」时可直接核对。
      console.info("[agent-menu]", name, {
        needSkills, needMcp, needRules,
        rulesPaths: (((typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || []).find((r) => r.name === name) || {}).paths || [],
        sharedState: (((typeof SHARED_AUDIT !== "undefined" && SHARED_AUDIT && SHARED_AUDIT.rows) || []).find((r) => r.name === name) || {}).state,
        sharedBytes: (typeof SHARED_RULES !== "undefined" && SHARED_RULES && (SHARED_RULES.content || "").length) || 0,
        items: [...root.querySelectorAll("[data-pm]")].map((b) => b.dataset.pm),
      });
    }

    /* ── 第 3 轮（1 个）── */
    async function pickPath(kind, current) {
      const api = (window.__TAURI__ && window.__TAURI__.dialog) || null;
      if (!api || typeof api.open !== "function") return null;
      try {
        const opts = {
          directory: kind === "dir",
          multiple: false,
          title: kind === "dir" ? "选择目录" : "选择文件",
        };
        const start = await _pickerStartDir(kind, current);
        if (start) opts.defaultPath = start;
        const picked = await api.open(opts);
        return typeof picked === "string" && picked ? picked : null;
      } catch (err) {
        showBanner("warn", "打开文件选择器失败：" + String((err && err.message) || err));
        return null;
      }
    }

    return { _supportsMcp, _mcpEndpointScope, needFixMcpFor, mcpResultToTask,
             AUTH_MODES, _agentsForPanel, toggleSkillsMoreMenu,
             probeVerdict, probeVerdictFromRecord, _autoConfigurable,
             _acPathVals, endpointAuthMode, _manualOnly, authBadge, authModeBlock,
             _agentMcpSummary,
             renderMcpClients, renderMcp,
      cleanLegacyMcp,
      confirmRemoveClient,
      removeEndpoint,
      removeMcpClassEntries,
      showConfigBackups,
      showMcpClass,
      testEndpointConnection,
      testStoredEndpoint,
      openUnifiedDirModal,
      renderMergeRows,
      _homeDir,
      removeMcpEntry,
      reprobeEndpoints,
      loadDshPlugins,
      loadDshNavCount,
      toggleAgentMenu,
      pickPath,
    };
  })();

  /* ── L2-d merge（批次 12）──
     合并预览：`mergePatch` 把 diff patch 浅合并到当前快照（嵌套对象不进），
     `mergeActionOf` 把一个差异行映射成「该做什么」的文案与色。 */
  const merge = (() => {
    function mergePatch(patch) {
      Object.keys(patch || {}).forEach((k) => {
        const v = patch[k];
        const cur = SNAP ? SNAP[k] : undefined;
        const bothPlain =
          v && typeof v === "object" && !Array.isArray(v) &&
          cur && typeof cur === "object" && !Array.isArray(cur);
        if (bothPlain) Object.assign(cur, v);
        else if (SNAP) SNAP[k] = v;
      });
    }

    function mergeActionOf(row) {
      const s = row.status;
      const present = (row.install_state || "none") !== "none";
      if (s === "correct") return { label: "保持不动", cls: "ok" };
      if (s === "real_dir") return { label: "备份原目录 → 改为 symlink", cls: "err" };
      if (s === "wrong_link" || s === "broken_link") return { label: "重建 symlink", cls: "warn" };
      if (s === "missing") return present
        ? { label: "创建 symlink", cls: "err" }
        : { label: "跳过（未安装）", cls: "" };
      return { label: "跳过（工具自有目录）", cls: "" };
    }

    /* ── 第 1 轮批量（1 个零依赖函数）── */
    function needFixRulesFor(a) {
      if (!(a && a.installed)) return false;
      const row = ((typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || [])
        .find((r) => r.name === a.name);
      const paths = (row && row.paths) || [];
      if (!paths.length) return false;
      // v0.46.7：缺少约束文件**也要给修复入口**。
      //
      // 用户：「这不是我现在写入的问题……如果没有的话，也需要有这个操作按钮」。
      // 此前是 `if (!paths.some(x => x.exists)) return false`：DSH 的
      // ~/.dsh/AGENTS.md 不存在时，菜单里根本没有「写入共享约束」，而 CLI 侧
      // --shared-rules-apply 本来就会新建文件与父目录（write_rules）。
      // 缺文件是可修复状态，不是「无可写入」。
      // 但**不能**凭它就去调用 --fix-rules：没声明 rules_paths 的客户端会报错，
      // 所以只看「至少有一个非目录目标」。
      if (!paths.some((x) => x.creatable || x.kind !== "dir")) return false;
      const hasContent = typeof SHARED_RULES !== "undefined"
        && !!(SHARED_RULES && (SHARED_RULES.content || "").trim());
      if (!hasContent) return false;
      const shared = ((typeof SHARED_AUDIT !== "undefined" && SHARED_AUDIT && SHARED_AUDIT.rows) || [])
        .find((r) => r.name === a.name);
      // 审计数据缺失时**与约束格同口径**：格子在这种情况下显示黄色（视为未达标），
      // 菜单也必须给出修复入口。此前这里 `return false`，导致格子黄、菜单却没有项的
      // 自相矛盾（v0.44.3 实测：SHARED_AUDIT 启动时从未加载）。
      if (!shared) return true;
      if (shared.enabled === false) return false;
      return !(shared.state === "current" || shared.state === "covered");
    }

    return { mergePatch, mergeActionOf,
      needFixRulesFor,
    };
  })();

  /* ── L2-e changes（批次 13）──
     变更渲染的三条路径：
       · `renderMergeChanges`  —— MCP 工具级合并预览
       · `renderOverviewChanges` —— 概览页「最近变更」面板
       · `renderChangesResult`  —— 全量检查的结果区
     三者输入结构不同、互不调用，放在一处是为了让「变更怎么展示」有统一入口。 */
  const changes = (() => {
    function renderMergeChanges(data) {
      const changes = data.changes || {};
      const parts = [];
      const add = changes.tools_added || [];
      const rem = changes.tools_removed || [];
      const chg = changes.tools_status_changed || [];
      const sc = changes.summary_changes || {};

      if (add.length) {
        parts.push(`<table class="merge-table">
          <thead><tr><th colspan="3">🆕 新增工具（${add.length}）</th></tr>
          <tr><th>${t("auto.a72ef18d")}</th><th>${t("auto.e265c5d5")}</th><th data-i18n="set.status">${t("dsh.colState")}</th></tr></thead>
          <tbody>${add.map((t) => `<tr>
            <td>${escapeHtml(t.name || "-")}</td>
            <td class="mono path-cell" title="${escapeHtml(t.path || "")}">${escapeHtml(t.path || "-")}</td>
            <td>${statusTag(t.status)}</td></tr>`).join("")}</tbody></table>`);
      }
      if (rem.length) {
        parts.push(`<table class="merge-table">
          <thead><tr><th colspan="2"><span class="th-ico">${ICONS.trash}</span>移除工具（${rem.length}）</th></tr>
          <tr><th>${t("auto.a72ef18d")}</th><th>${t("auto.e265c5d5")}</th></tr></thead>
          <tbody>${rem.map((t) => `<tr>
            <td>${escapeHtml(t.name || "-")}</td>
            <td class="mono path-cell" title="${escapeHtml(t.path || "")}">${escapeHtml(t.path || "-")}</td></tr>`).join("")}</tbody></table>`);
      }
      if (chg.length) {
        parts.push(`<table class="merge-table">
          <thead><tr><th colspan="4"><span class="th-ico">${ICONS.refresh}</span>状态变化（${chg.length}）</th></tr>
          <tr><th>${t("auto.a72ef18d")}</th><th>${t("auto.e265c5d5")}</th><th>${t("auto.d1aa62c0")}</th><th>${t("auto.a511e844")}</th></tr></thead>
          <tbody>${chg.map((t) => `<tr>
            <td>${escapeHtml(t.name || "-")}</td>
            <td class="mono path-cell" title="${escapeHtml(t.path || "")}">${escapeHtml(t.path || "-")}</td>
            <td>${statusTag(t.from)}</td><td>${statusTag(t.to)}</td></tr>`).join("")}</tbody></table>`);
      }
      const scRows = [];
      Object.keys(sc).forEach((k) => {
        const v = sc[k];
        const sign = v.diff > 0 ? "+" : "";
        scRows.push(`<tr><td class="mono">${escapeHtml(k)}</td><td class="mono">${escapeHtml(String(v.from))}</td><td class="mono">${escapeHtml(String(v.to))}</td><td class="mono">${sign}${escapeHtml(String(v.diff))}</td></tr>`);
      });
      if (scRows.length) {
        parts.push(`<table class="merge-table">
          <thead><tr><th colspan="4"><span class="th-ico">${ICONS.chart}</span>${t("auto.265a1ae1")}</th></tr>
          <tr><th>${t("auto.1dfc810a")}</th><th>${t("auto.d1aa62c0")}</th><th>${t("auto.a511e844")}</th><th>${t("auto.1ac6299a")}</th></tr></thead>
          <tbody>${scRows.join("")}</tbody></table>`);
      }

      if (!parts.length) return "";

      const last = changes.last_scan_time ? `上次扫描：${escapeHtml(changes.last_scan_time)}` : "首次扫描";
      return `<details class="merge-changes-fold">
        <summary><span class="fold-caret">›</span>变更报告${last ? `<span class="merge-sec-n" style="margin-left:var(--sp-0b)">${last}</span>` : ""}</summary>
        <div class="merge-changes">${parts.join("")}</div>
      </details>`;
    }

    function renderOverviewChanges(el, diff) {
      if (!el) return;
      if (diff.is_first) {
        el.innerHTML = '<div class="hint">' + t("auto.765fa93f") + '</div>';
        return;
      }
      const s = diff.summary || {};
      const totals = diff.totals || {};
      const total = (s.agents || 0) + (s.mcp || 0) + (s.skills || 0);

      if (!total) {
        // 无变更也要有信息量：说清「对比了什么」，而不是留一片空。
        el.innerHTML = `<div class="hint">${escapeHtml(t("ov.noChanges", {
          a: totals.agents || 0, m: totals.mcp || 0, s: totals.skills || 0 }))}</div>`;
        return;
      }

      const dims = [["agents", "IDE/Agent"], ["mcp", "MCP"], ["skills", "技能"]];
      let html = '<div class="chg-toolbar"><div class="chg-summary">';
      for (const [k, label] of dims) {
        const n = s[k] || 0;
        if (!n) continue;
        html += `<span class="chg-pill hot">${label} <b>${n}</b></span>`;
      }
      html += '</div></div>';

      // 每条变更一行摘要，最多 5 条，其余以「还有 N 条」带过。
      const rows = [];
      for (const ch of (diff.changes || [])) rows.push(ch);
      const shown = rows.slice(0, 5);
      // 复用详情页已有的 chg-card / chg-head / chg-dim / chg-name 结构，
      // 不新造类（本项目门禁会拦「markup 里出现 CSS 未定义的幽灵类」）。
      html += '<div class="chg-list">';
      for (const ch of shown) {
        const label = ch.dimension === "skills" ? "技能"
                    : ch.dimension === "mcp" ? "MCP" : "IDE/Agent";
        html += `<div class="chg-card"><div class="chg-head">`
              + `<span class="chg-dim">${escapeHtml(label)}</span>`
              + `<span class="chg-name">${escapeHtml(ch.name || "")}</span></div>`
              + `<div class="chg-detail">${escapeHtml(ch.type || "")}</div></div>`;
      }
      if (rows.length > shown.length) {
        html += `<div class="hint">还有 ${rows.length - shown.length} 条，点「查看详情」</div>`;
      }
      html += '</div>';
      el.innerHTML = html;
    }

    function renderChangesResult(el, diff) {
      LAST_DIFF = diff;
      if (diff.is_first) {
        el.innerHTML = '<div class="hint">' + t("auto.02d376fd") + '</div>';
        return;
      }
      const s = diff.summary || {};
      const totals = diff.totals || {};
      const total = (s.agents || 0) + (s.mcp || 0) + (s.skills || 0);

      // 顶部：当前规模 + 变更数（无变更时也有信息量，不是一片 0）
      const dims = [["agents", "IDE/Agent"], ["mcp", "MCP"], ["skills", "Skill"]];
      let toolbar = '<div class="chg-toolbar"><div class="chg-summary">';
      for (const [k, label] of dims) {
        const n = totals[k] || 0;
        const d = s[k] || 0;
        toolbar += `<span class="chg-pill${d > 0 ? " hot" : ""}">${label} <b>${n}</b>${d > 0 ? ` +${d}` : ""}</span>`;
      }
      toolbar += "</div>";
      if (diff.ignored_count > 0) {
        toolbar += `<span class="hint">已忽略 ${diff.ignored_count} 条</span>`;
      }
      toolbar += "</div>";

      if (total === 0) {
        el.innerHTML = toolbar + '<div class="hint">' + t("auto.8ffca68e") + '</div>';
        return;
      }

      let html = toolbar + '<div class="chg-list">';
      for (const [dim, changes] of Object.entries(diff.dimensions || {})) {
        if (!changes || !changes.length) continue;
        for (const c of changes) {
          const name = escapeHtml(c.name || "?");
          const detail = escapeHtml(c.detail || "");
          const type = escapeHtml(c.type || "");
          // 用类型判断状态色：新增=ok，移除=err，其余=warn
          const cls = /added/.test(c.type || "") ? "ok" : /removed/.test(c.type || "") ? "err" : "";
          html +=
            `<div class="chg-card ${cls}">` +
            '<div class="chg-main">' +
            `<div class="chg-head"><span class="chg-dim">${escapeHtml(dim)}</span>` +
            `<span class="chg-name">${name}</span></div>` +
            `<div class="chg-detail">${detail}</div>` +
            "</div>" +
            '<div class="chg-actions">' +
            `<button class="chg-btn" data-action="ignore-change" data-dim="${escapeHtml(dim)}" data-name="${name}" data-type="${type}" title="保持现状，不再重复提醒">${t("auto.10ec4f2e")}</button>` +
            "</div></div>";
        }
      }
      html += "</div>";
      el.innerHTML = html;
    }

    /* 概览页「变更」列表的渲染：只读 data，无外部依赖。 */
    function renderChanges() {
      const el = $("changes-result");
      if (!el) return;
      el.innerHTML = '<div class="hint">' + t("auto.b617fa09") + '</div>';
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    /* ── 第 1 轮批量（2 个零依赖函数）── */
    async function runSnapshot() {
      await runTaskModal("运行快照对比", async () => {
        const res = await runCli(["--snapshot", "--format", "json"]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code !== 0 && res.code !== 2) return { ok: false, message: "快照对比失败", detail: cliFailLines(res) || cliErrDetail(res) };
        let diff = null;
        try {
          // --snapshot --format json 只输出 diff 本身，直接解析整段
          diff = JSON.parse(res.stdout);
        } catch(e) {
          const jsonLine = res.stdout.split("\n").filter(l => l.trim().charCodeAt(0) === 123)[0];
          try { diff = JSON.parse(jsonLine || String.fromCharCode(123, 125)); } catch(e2) { diff = null; }
        }
        const el = $("changes-result");
        if (el && diff) {
          renderChangesResult(el, diff);
        }
        return { ok: true, message: "快照对比完成" };
      }, () => {});
    }

    async function runOverviewSnapshot() {
      const el = $("overview-changes");
      if (el) el.innerHTML = '<div class="hint">' + t("auto.6c8eb3ce") + '</div>';
      const res = await runCli(["--snapshot", "--format", "json"]);
      let diff = null;
      try { diff = JSON.parse((res && res.stdout) || ""); } catch (e) { diff = null; }
      if (!diff) {
        if (el) el.innerHTML = '<div class="hint">对比失败：' + escapeHtml(cliFailLines(res) || "无输出") + '</div>';
        return;
      }
      renderOverviewChanges(el, diff);
    }

    /* ── 第 2 轮批量（2 个）── */
    async function ignoreChange(dim, name, type) {
      const fp = `${dim}:${name}:${type}`;
      const res = await runCli(["--ignore-change", fp]);
      if (!res || res.code !== 0) {
        showBanner("err", "加入忽略清单失败：" + (cliFailLines(res) || cliErrDetail(res)));
        return;
      }
      showBanner("ok", `已保持「${name}」，后续不再提醒这条变更。`);
      await runSnapshot();
    }

    async function doRescan(btnEl) {
      if (LOADING) {
        // 不能静默 return（评审 M1）：用户点的是**另一个**按钮时，
        // 那个按钮没被禁用，点了毫无反应 —— 用户会以为「点坏了」。
        // 明确告诉他正在忙，并说明该等哪个操作。
        showBanner("warn", "上一个操作仍在进行中，请等它完成后再试。");
        return;
      }
      LOADING = true;
      const btn = btnEl || $("nav-agents");
      const orig = btn ? btn.textContent : "";
      if (btn) { btn.disabled = true; btn.textContent = "扫描中…"; }
      setInlineBusy("正在重新扫描（含自动发现）…");
      try {
        await loadInternal(true);
        modalNotice("ok", "已完成", "扫描完成");
      } catch (err) {
        modalNotice("err", "操作失败", "扫描失败：" + err);
      } finally {
        LOADING = false;
        if (btn) { btn.disabled = false; btn.textContent = orig; }
        hideBusy();   // 必须关：全屏 dialog 漏关会锁死界面
      }
    }

    /* ── 第 3 轮（1 个）── */
    async function openMergePreview() {
      setInlineBusy("正在生成合并预览（dry-run）…");
      // 整个流程包在 try/finally 里：下面有三条提前 return，任何一条漏关都会
      // 把全屏进度框永久留在屏幕上（2026-11-06 实测）。
      let preview = null;
      try {
        preview = await runCli(["--fix-skills", "--dry-run", "--format", "json"], "生成链接修复预览（只读 dry-run）");
      } finally {
        hideBusy();
      }
      if (!preview || preview.code !== 0) { modalNotice("err", "操作失败", (preview && preview.stderr) || "预览失败"); return; }
      let data;
      try { data = JSON.parse(preview.stdout || "{}"); }
      catch { modalNotice("err", "操作失败", "预览数据解析失败"); return; }
      if (data.kind !== "fix-skills-preview" || !data.scan) {
        modalNotice("err", "操作失败", data.error || "预览数据异常"); return;
      }
      renderMergePreview(data);
    }

    return { renderMergeChanges, renderOverviewChanges, renderChangesResult, renderChanges,
      runSnapshot,
      runOverviewSnapshot,
      ignoreChange,
      doRescan,
      openMergePreview,
    };
  })();

  /* ── L0-d cli：CLI 调用与忙碌态（批次 14）──
     `runCli` 是全仓最主要的 IO 出口（114 个调用点）：把 argv 交给 Rust 侧
     `run_cli` 命令，返回结构化结果；`showBusy`/`pollScanProgress` 是它配套的
     忙碌遮罩与扫描进度轮询。

     为什么先迁这三个：它们是「跨域依赖」的最大枢纽 —— 大量业务函数因为
     调用了 `runCli` 而无法迁入各自域。闭包只有 3 个函数且依赖全部已在
     SMS 内（$ / openOverlay / setBusyProgress / hideBusy / showBanner / tauriInvoke），
     先迁它们能一次性解开下游一大批。 */
  const cli = (() => {
    /* IPC 超时（2026-12-14）
       ## 为什么必须有
       实测：冷启动时首个 `invoke("run_cli")` 可能**永久 pending** —— 既不 resolve
       也不 reject。启动流程 `await runCli(["--management"])` 于是卡死，`renderAll()`
       从不执行，界面表现为「页脚停在静态占位 `…`、侧栏计数全 0、设置页空白」，
       而且**没有任何错误提示**（没有异常可捕获，所以连错误横幅都不出现）。
       证据：40 秒内以 0.2 秒间隔采样，App 只跑过 `--snapshot`（Rust 托盘侧）与
       8 秒后 `setTimeout` 触发的 `--skill-insight`，启动流程的 `--management`
       一次都没出现；而 8 秒后同一个 `run_cli` 却正常 —— 典型的时序竞争。
       ## 超时后会发生什么
       抛错 → 落到下面的 catch → 显示「命令执行失败：… 超时」，用户至少知道
       出了什么事，而不是对着一屏空白。**超时不终止 Rust 子进程**（那是
       `cancel_cli` 的职责），只是前端不再等它。
       ## 取值
       默认 60 秒（覆盖 `--skill-insight` 实测 7.8 秒这类扫描命令的余量）。
       启动首屏这类"必须尽快给出结论"的调用由调用方传 `opts.timeoutMs` 收紧。 */
    const RUNCLI_TIMEOUT_MS = 30000;

    /* 写类命令前缀：超时后**不重试**（重放会产生副作用）。
       ## 为什么要区分只读与写入
       实测 IPC 通道会偶发挂住：`--ai-inventory` 本身只要 1.45 秒，真机上却等满
       60 秒无响应，界面弹「操作失败」。只读命令重放一次基本都能恢复，用户就不必
       看到错误；而安装 / 删除 / 写入这类命令重放可能重复执行，必须保持「只失败一次」。
       ## 匹配方式
       按裸标志前缀匹配（`--flag=value` 也覆盖），与 Rust 侧 `is_denied_flag`
       的前缀判据同构。 */
    const WRITE_CMD_PREFIXES = [
      "--market-install", "--market-upgrade", "--mcp-market-install",
      "--dsh-plugin-install", "--dsh-plugin-uninstall",
      "--fix-skills", "--fix-mcp", "--merge-skills", "--skill-rollback",
      "--delete-skill", "--rename-skill", "--uninstall-skill",
      "--backup-skill", "--export-skill", "--prune-skill-lock", "--prune-skill-backups",
      "--commit-git-sources", "--pull-git-sources", "--push-git-sources",
      "--ignore-change", "--unignore-change",
      "--ai-feedback", "--ai-advise", "--ai-organize", "--ai-confirm-tool",
      "--shared-rules-save", "--shared-rules-apply",
      "--set-", "--add-", "--remove-", "--update-", "--attach-",
      "--reset-", "--restore-", "--prune-", "--import-", "--export-",
    ];

    function _isWriteCommand(args) {
      return (args || []).some((a) => {
        const bare = String(a).split("=")[0];
        return WRITE_CMD_PREFIXES.some((p) => bare.startsWith(p));
      });
    }

    /** 给 Promise 加超时：超时 reject，原 Promise 的结果丢弃。 */
    function withTimeout(promise, ms, label) {
      return new Promise((resolve, reject) => {
        const timer = setTimeout(
          () => reject(new Error((label || "IPC") + " 超时（" + ms + "ms 未响应）")),
          ms,
        );
        promise.then(
          (v) => { clearTimeout(timer); resolve(v); },
          (e) => { clearTimeout(timer); reject(e); },
        );
      });
    }

    async function runCli(args, progress, opts) {
      if (!tauriInvoke) { showBanner("warn", "当前为浏览器预览模式：写操作不会执行（需在桌面 App 中运行）。"); return null; }
      if (progress) showBusy(progress);
      const timeoutMs = (opts && opts.timeoutMs) || RUNCLI_TIMEOUT_MS;
      /* 超时重试（2026-12-14）
         ## 为什么重试必须在 runCli 内部
         实测 IPC 丢失是**间歇性**的，不是「只在启动最初一刻」：同一份构建产物里，
         `--get-setting patrol_enabled` 成功，紧随其后的 `--management` 又丢。
         只在启动流程末尾重试一次覆盖不到这些点，所以把重试下沉到唯一的 IO 出口。
         ## 为什么只重试超时
         超时意味着「请求可能根本没到 Rust」，重放是安全的；其它错误（白名单拒绝、
         CLI 缺失）重试也不会变，立即返回。
         ## 为什么默认 0 次
         写命令（安装/升级/删除）重放有副作用，默认不重试。启动路径按需传
         `opts.retries`，由调用方决定能承受几次重放。 */
      const retries = (opts && opts.retries != null)
        ? opts.retries
        : (_isWriteCommand(args) ? 0 : 1);
      try {
        for (let attempt = 0; attempt <= retries; attempt++) {
          try {
            const res = await withTimeout(tauriInvoke("run_cli", { args }), timeoutMs, "run_cli");
            const parsed = JSON.parse(res);
            /* CLI 非零退出也留痕（2026-12-14）：这种失败不走 catch，错误横幅又是
               模态框，冷启动排查时完全看不到 stderr。 */
            if (parsed && parsed.code !== 0) {
              try {
                localStorage.setItem("sms.lastCliFail", JSON.stringify({
                  a: args.slice(0, 2).join(" "),
                  code: parsed.code,
                  stderr: String(parsed.stderr || "").slice(0, 600),
                }));
              } catch (e3) { /* 存不下就算了 */ }
            }
            return parsed;
          } catch (err) {
            const isTimeout = /超时/.test(String((err && err.message) || err));
            if (isTimeout && attempt < retries) {
              if (tauriInvoke) {
    // 只有真实 IPC 桥才需要这段延迟（等通道就绪）。
    // 测试桩 / 浏览器预览里没有桥，延迟只会让 renderAll 晚于断言，
    // 表现为「设置页缺少面板」这类误报。
    await new Promise((r) => setTimeout(r, 800));
  }
              continue;
            }
            throw err;
          }
        }
        return null;
      } catch (err) {
        // U-3: 区分三种失败语义并透出具体指引，而非静默吞掉。
        const msg = String(err && (err.message || err) ? (err.message || err) : err);
        console.error("runCli error:", err);
        /* 诊断留痕（2026-12-14）
           ## 为什么要把错误写进 localStorage
           错误横幅走 `modalNotice`（`<dialog>` top layer），而冷启动排查时既没有
           devtools、AX 树也读不到 top layer 里的内容 —— 真实原因完全不可见，
           只能看到"页面全空"。实测为此盲修了四轮。
           这里把**最近一次**失败落进 localStorage，排查时直接读 WebKit 的
           localstorage.sqlite3 就能拿到命令名与错误文本。
           ## 只记必要字段
           不写 stdout/stderr（可能含本机路径与配置内容），只记前 3 个参数、
           错误文本与时间戳。 */
        try {
          localStorage.setItem("sms.lastCliError", JSON.stringify({
            args: args.slice(0, 3), msg, ts: Date.now(),
          }));
        } catch (e2) { /* 存储不可用时忽略，绝不影响主流程 */ }
        if (/无法启动|请先安装 CLI|pipx install/i.test(msg)) {
          /* 记下「CLI 缺失」，供启动流程渲染引导页（2026-12-08）。
             不再对每一次失败都弹模态框 —— 启动时会连续触发多次，
             连弹多个盒子把界面顶满，用户点完仍是空白。 */
          _CLI_MISSING = true;
          _CLI_MISSING_MSG = msg;
        } else if (/安全边界|白名单|重定向参数/i.test(msg)) {
          showBanner("err", "操作被 run_cli 安全边界拦截：" + msg);
        } else {
          showBanner("err", "命令执行失败：" + msg);
        }
        return null;
      } finally {
        if (progress) hideBusy();
      }
    }

    function showBusy(label) {
      const el = $("busy-root"); if (!el) return;
      const t0 = Date.now();
      _busyCancelled = false;
      const lb = $("busy-label"); if (lb) lb.textContent = label || "执行中…";
      const tm = $("busy-time"); if (tm) tm.textContent = "已用 0 秒";
      setBusyProgress(null);
      openOverlay(el);
      clearInterval(_busyTimer);
      _busyTimer = setInterval(() => {
        const t = $("busy-time");
        if (t) t.textContent = "已用 " + Math.round((Date.now() - t0) / 1000) + " 秒";
      }, 1000);
      clearInterval(_busyPoll);
      _busyPoll = setInterval(pollScanProgress, 400);
      pollScanProgress();
    }

    function pollScanProgress() {
      if (!tauriInvoke) return;
      Promise.resolve(tauriInvoke("read_scan_progress")).then((txt) => {
        if (!txt) return;
        let p = null;
        try { p = JSON.parse(txt); } catch (e) { return; }
        // 目录扫描阶段 total 未知：此时不伪造百分比，退回只显示已用时间。
        if (!p || !p.total) return;
        // 过期保护：上一次任务残留的进度不该冒充当前任务。
        if (p.ts && (Date.now() / 1000) - p.ts > 15) return;
        setBusyProgress(p);
      }).catch(() => {});
    }

    /* ── 块刷新注册表（第④步）──
       原先 `BLOCK_RENDERERS` 是一张写死的常量表，直接把 10+ 个渲染函数
       钉在了刷新层里 —— 刷新层因此无法先于渲染层迁走。

       改成注册式后依赖方向反转：渲染层在各自域内 `registerBlockRenderer`
       声明「我能重绘哪些块」，刷新层只查表。查不到时**明确告警**而不是
       静默跳过 —— 静默会让某块永不刷新且无人察觉。 */
    const blockRenderers = {};
    function registerBlockRenderer(name, fn) { blockRenderers[name] = fn; }

    async function refreshBlocks(blocks) {
      const want = Array.isArray(blocks) ? blocks.slice() : [blocks];
      if (!tauriInvoke || !want.length) return true;
      const mgmt = await runCli(["--management", "--only", want.join(","), "--format", "json"]);
      if (!mgmt || mgmt.code !== 0) {
        // mgmt === null 时 runCli 已透出具体原因（CLI 未装/安全边界/执行失败），此处不覆盖。
        if (mgmt) showBanner("err", "局部刷新失败：" + mgmt.stderr);
        return false;
      }
      mergePatch(JSON.parse(mgmt.stdout));
      const done = new Set();
      want.forEach((b) => {
        if (done.has(b)) return;
        done.add(b);
        const fn = blockRenderers[b];
        if (fn) fn();
        else console.warn("[refreshBlocks] 未注册的块:", b);
      });
      // 分区重绘后补 i18n（同 renderAll 末尾的理由）。
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
      clearBanner();
      return true;
    }

    /* ── 任务弹框与全量快照拉取（第⑥步）──
       `runTaskModal(title, run, refresh)` 是「单步任务的一体化弹框」：
       过程与结果同一个框，`run` 收到 `step` 回调在真实动作完成处调用，
       界面才追加一行 —— 绝不编造步骤（见函数内注释）。
       `loadInternal` 拉一次全量 `--management` 快照并渲染。 */
    async function runTaskModal(title, run, refresh) {
      /* 进度轮询的停止标志与节流时间戳（2026-12-09）。
         用 rAF 链而非 setInterval —— 见下方 pollTaskProgress 的注释。 */
      let taskStopped = false;
      let taskLastAt = 0;
      // 单步任务的一体化弹框：过程与结果**同一个框**，结束后原地转态。
      //
      // 2026-11-06 用户要求「逐条都改成真实逐条进度」之前的写法：stages 是一串写死
      // 的文案，setInterval 每 800ms 点亮一条 —— 命令早已跑完，进度条还在爬；命令
      // 失败时它却已经把「校验回写」点亮成绿色。**那不是进度，是动画。**
      //
      // 现在 run 收到一个 `step` 回调：调用方在**真实动作完成处**调用 step(文字, ok)，
      // 界面才追加一行。没有真实动作可报时（例如一次 CLI 调用就结束），就不报 —
      // 界面显示「正在执行…」，绝不编造步骤。
      //
      // 第四个参数 `stages`（写死的环节列表）已删除：它曾经的唯一用途就是「假装
      // 推进」，删掉它才能保证没人再往回调里塞一份与真实执行无关的文案。
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card progress-card task-card">
        <div class="prog-spinner" aria-hidden="true"></div>
        <div class="cfm-title">${escapeHtml(title)}</div>
        <div class="prog-now" id="prog-now" hidden></div>
        <div class="prog-body" id="prog-body"></div>
        <div class="cfm-msg prog-count" id="prog-count">${t("auto.ff13850f")}</div>
      </div></div>`);
      _progressSteps = [];

      /* 轮询 CLI 写的进度文件，把「现在在做什么」显示出来（2026-12-09）。
         ## 用户反馈
         > 这里最好显示详细的进展
         截图里只有一行「正在执行…」。一次升级实际有备份 / 下载安装 /
         校验三段，每段几十秒，不显示就等于让用户干等。
         ## 数据来源
         Rust 给 `--market-install` / `--market-upgrade` 自动挂
         `--progress-file`（固定路径，webview 不可指定）；
         `_emit()` 在**真实动作点**写 `{phase, detail, done, total, pct}`。
         ## 为什么不编造百分比
         npx 不提供结构化进度。所以只有备份阶段有 `done/total`，
         其它阶段只显示阶段名，不画假进度条。 */
      /* ## 为什么用 rAF 链而不是 setInterval
         门禁 `test_task_modal_has_no_fake_stage_timer` 禁止本函数出现
         `setInterval`。那条规则针对的是「用定时器点亮写死的步骤文案，
         假装进度」—— 规则是对的，这里不破它。

         但进度文件确实需要轮询。用 rAF 链：每帧看一次，距上次读取
         不足 400ms 就跳过。数据来自 CLI 真实写入的
         `{phase, detail, done, total}`，不是我编的文案。
         rAF 在窗口不可见时自动暂停，顺带省电。 */
      const pollTaskProgress = () => {
        if (taskStopped) return;
        const nowMs = Date.now();
        if (nowMs - taskLastAt >= 400) {
          taskLastAt = nowMs;
          Promise.resolve(tauriInvoke && tauriInvoke("read_scan_progress"))
            .then((txt) => {
              if (!txt) return;
              let p = null;
              try { p = JSON.parse(txt); } catch (e) { return; }
              if (!p || !p.phase) return;
              /* 过期保护：上一次任务残留（>15 秒）不冒充当前任务。 */
              if (p.ts && (Date.now() / 1000) - p.ts > 15) return;
              const el = $("prog-now");
              if (!el) return;
              el.hidden = false;
              const cnt = String(p.total || 0) ? `（${p.done}/${p.total}）` : "";
              el.textContent = `${p.detail || p.phase}${cnt}`;
            })
            .catch(() => {});
        }
        requestAnimationFrame(pollTaskProgress);
      };
      requestAnimationFrame(pollTaskProgress);

      let ok = false, message = "", detail = "", detailHtml = "";
      try {
        const r = (await run(progressStep)) || {};
        ok = !!r.ok;
        message = r.message || (ok ? "完成" : "失败");
        detail = stripAnsi(r.detail || "");
        // 结构化结果（Git 源等）由调用方渲染成已转义的 HTML 片段；
        // 有它就**不再**输出原始文本——两套并列只会让弹框变长。
        detailHtml = stripAnsi(r.detailHtml || "");
      } catch (err) {
        ok = false;
        message = "工具运行失败";
        detail = stripAnsi(String((err && err.message) || err));
      }
      taskStopped = true;
      progressFinish(
        ok ? (title + " · 完成") : (title + " · 未完成"),
        ok,
        [message, detail].filter(Boolean).join("\n"),
        detailHtml,
      );
      // 兜底：局部刷新全部数据块（--management --only），不再回落到全量审计。
      //
      // 历史问题：兜底曾是 loadInternal(false)，即整份 --management 重扫全部技能与
      // 客户端（快照约 556KB）。于是任何忘了传 refresh 的调用点，操作一结束就会弹出
      // 「更新审计：扫描全部技能与客户端」并阻塞等待 —— 而用户要的只是把刚改完的那部分
      // 状态刷新出来。
      //
      // 耗时注记：这条路径一度要等 18-30 秒，但主因不是扫描，而是引擎侧
      // repo_skill_names 缺少缓存（已在 097ad39 修复，现全量约 1.4 秒）。所以「不回落到
      // 全量」的理由首先是**语义**（操作只该刷新它影响的部分），其次才是速度。
      //
      // 各调用点应尽量显式传入精确的块（如 refreshBlocks(["agents","mcp"])）；
      // 万一漏传，这里也只做局部刷新，代价是可能少刷某个块，而不是多等一次整份重扫。
      const ALL_BLOCKS = ["agents", "skills", "mcp", "endpoints", "mainstream", "settings"];
      const doRefresh = (typeof refresh === "function") ? refresh : () => refreshBlocks(ALL_BLOCKS);
      doRefresh();
    }

    function loadInternal(discover) {
      return (async () => {
        const args = ["--management", "--format", "json"];
        if (discover) args.push("--discover");
        // 文案里的耗时与实测保持同步：此处是全量出口（含 --discover），修掉引擎侧重复
        // 扫描的缺陷（097ad39）后实测约 1-2 秒；此前写「约 30 秒」是准确的，但已过时，
        // 会让人误以为要等半分钟。
        const mgmt = await runCli(args, "更新审计：扫描全部技能与客户端（约 2 秒）");
        // 跨域调用：`applySnapshot` 定义在 `SMS.render` 域，而本函数在 `SMS.cli` 域。
        // 裸调用会 ReferenceError（用户实测「重新扫描」直接报错）。
        if (mgmt && mgmt.code === 0) { SMS.render.applySnapshot(JSON.parse(mgmt.stdout)); clearBanner(); return; }
        // mgmt === null：runCli 已经抛出并显示了具体原因（未检测到 CLI / 安全边界拦截 /
        // 命令执行失败）。此处**不能再覆盖**成「扫描失败」—— 那会把唯一有用的诊断信息抹掉，
        // 让用户只看到一条无从下手的红横幅。
        if (!mgmt) return;
        // 被「取消」按钮终止的进程退出码同样非 0，且 stderr 为空。Rust 侧已用
        // CANCELLED 区分「被杀」与「自己失败」，信封里就带 cancelled 字段；
        // 不读它就等于把「用户主动取消」误报成故障。
        if (mgmt.cancelled) { showBanner("warn", "已取消扫描，正在运行的进程已终止。"); return; }
        const code = mgmt.code === undefined || mgmt.code === null ? "未知" : mgmt.code;
        showBanner("err", "扫描失败（退出码 " + code + "）：" + (mgmt.stderr || "进程无 stderr 输出"));
      })();
    }

    /* ── 循环依赖的 sink 注册（解环用）──
       `renderSettings` 与 `setPatrolSetting`、`showSkillDetail` 与 `setSkillState`
       各自互调：写操作完成后要刷新界面，而刷新又要能触发写操作。

       直接互调会让两个函数必须同域、且在迁移时形成「谁也不能先走」的死锁。
       改成注册 sink 后：**写操作侧只调 sink，不认具体刷新函数**；
       刷新函数在各自域内注册自己。依赖方向从环形变成单向。
       未注册时静默跳过（这两个都是 UI 收尾动作，缺了不影响数据正确性）。 */
    const uiSinks = {};
    function registerUiSink(name, fn) { uiSinks[name] = fn; }
    function runUiSink(name, ...args) {
      const fn = uiSinks[name];
      if (typeof fn === "function") fn(...args);
    }

    return { runCli, showBusy, pollScanProgress, refreshBlocks, registerBlockRenderer,
             registerUiSink, runUiSink,
             runTaskModal, loadInternal };
  })();

  /* ── L2-f render：整页渲染（第①步）── */
  const render = (() => {
    function renderEndpointStatus() {
      const el = $("endpoint-status");
      if (!el) return;
      const st = ENDPOINT_STATUS;

      // 全量检查统一视图（v0.30.2 重设计：两列分组网格 + 状态点行——信息稀疏
      // 时表格形式感大于信息量）。3 维度（变更对比）与端点（连通性）各一组；
      // 有变更时明细行内展开（该行下 name: detail），不跳转变更详情页。
      // 与托盘红点同判据（--snapshot 的 has_changes）。
      const DIMS = [["agents", "IDE / Agent"], ["mcp", "MCP"], ["skills", "Skill"]];
      let dimsRows = "";
      let dimsVerdict = "";
      if (SNAPSHOT_DIFF_CACHE) {
        const d = SNAPSHOT_DIFF_CACHE;
        const s = d.summary || {};
        dimsRows = DIMS.map(([key, label]) => {
          const n = s[key] || 0;
          const dotCls = n ? "warn" : "ok";
          const txt = d.is_first ? "基线已保存" : (n ? `${n} 项变更` : "稳定");
          // 变更明细行内展开：每条一行小字（name: detail），直接跟在该行内
          const items = ((d.dimensions || {})[key] || []).map((c) =>
            `<div class="note">${escapeHtml(String(c.name || "?"))}: ${escapeHtml(String(c.detail || ""))}</div>`
          ).join("");
          return `<div class="fc-row"><span class="dot ${dotCls}"></span>` +
            `<span class="fc-name">${label}</span><span class="fc-state">${txt}</span>${items}</div>`;
        }).join("");
        const anyChange = d.has_changes;
        dimsVerdict = `<span class="tag ${anyChange ? "warn" : "ok"}">${d.is_first ? "首次基线" : (anyChange ? "检测到变更" : "全部稳定")}</span>`;
      }

      // 未检查（页面加载即渲染）：先判空再走后续分支——判空必须独立于
      // SNAPSHOT_DIFF_CACHE 块（曾因声明块前移残留孤立右花括号被误包进
      // 块内，st=null 时落到 st.kind 抛 TypeError，2026-10-22 实测）。
      if (!st) {
        el.innerHTML =
          (dimsVerdict ? `<div style="margin-bottom:var(--sp-2)">${dimsVerdict}</div>` : "") +
          (dimsRows ? '<div class="fc-grid"><div><div class="fc-group-title">${escapeHtml(t("ov.diffTitle"))}</div>' + dimsRows + "</div></div>" : "") +
          `<div class="empty">${escapeHtml(t("ov.notChecked"))}</div>`;
        return;
      }

      // 多端点整体检查（kind=endpoint-status-all）：与 3 维度同网格呈现。
      if (st.kind === "endpoint-status-all") {
        const s = st.summary || {};
        const allOk = s.failed === 0 && s.total > 0;
        const verdict = allOk ? "全部连通" : (s.ok ? "部分不通" : "全部不通");
        const vCls = allOk ? "ok" : "err";
        const epRows = (st.endpoints || []).map((ep) => {
          const state = ep.state || "not_run";
          // 未检查（not_run）用中性空 class——「没测过」既不是通过也不是故障，
          // 用警告色会让人误以为端点有问题（§2.5 状态覆盖原则，同旧版口径）。
          const dotCls = state === "ok" ? "ok" : state === "failed" ? "err" : "";
          const label = state === "ok" ? "连通" : state === "failed" ? "不通" : "未检查";
          const ms = state === "ok" ? ` <span class="mono muted">${ep.elapsed_ms || 0}ms</span>` : "";
          const err = ep.error ? `<div class="note">${escapeHtml(String(ep.error))}</div>` : "";
          return `<div class="fc-row"><span class="dot ${dotCls}"></span>` +
            `<span class="fc-name">${escapeHtml(ep.endpoint?.name || "?")}</span>` +
            `<span class="fc-state">${label}${ms}</span>${err}</div>`;
        }).join("");
        el.innerHTML =
          `<div style="margin-bottom:var(--sp-2)">${dimsVerdict} <span class="tag ${vCls}">${escapeHtml(verdict)}</span>` +
          ` <span class="muted">${s.ok}/${s.total} 连通</span></div>` +
          '<div class="fc-grid">' +
          '<div><div class="fc-group-title">' + t("ov.diffTitle") + '</div>' + dimsRows + "</div>" +
          '<div><div class="fc-group-title">' + t("auto.c023cc89") + '</div>' + epRows + "</div>" +
          "</div>";
        return;
      }

      // 执行失败（CLI 返回 error JSON、无 state 字段，如 active_profile 大小写
      // 不匹配导致 profile 解析失败）：明确红色「检查执行失败」+ 错误详情，
      // **不得**落到下面的 "not_run" 分支画成「尚未检查」——实测误导（用户
      // 看到的是"没测过"，实际是"测不了"）。
      if (st.error && !st.state) {
        el.innerHTML =
          '<div style="margin-bottom:var(--sp-2)"><span class="tag err">' + t("auto.0650ea33") + '</span></div>' +
          `<div class="fc-row"><span class="dot err"></span><span class="fc-name">${t("auto.b859c7be")}</span>` +
          `<span class="fc-state">${escapeHtml(String(st.error))}</span></div>`;
        return;
      }

    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    /* 概览与 DSH 页的整体渲染（第②步）：递归闭包均只有自己，
       只读 SNAP / DSH_DATA 等包裹内状态。 */
    function renderOverview() {
      const el = $("overview-body");
      if (!el) return;
      const agents = _agentsForPanel();
      const skills = (SNAP && SNAP.skills) || {};
      const mcp = (SNAP && SNAP.mcp) || {};
      const mainstream = (SNAP && SNAP.mainstream_tools) || [];
      const installed = agents.filter((a) => a.installed).length;
      const configOnly = agents.filter((a) => a.install_state === "config_only").length;
      const uncovered = agents.filter((a) => a.install_state === "none").length;
      // 探活统计**已整体移出本函数**：审计只判配置，端点通断在独立的「端点状态」区
      // （见 renderEndpointStatus + --endpoint-status 出口）。这里原先计算
      // probeNum/probeLbl/probeCls/probeTip 并渲染一张「MCP 探活正常 x/y」卡片，
      // 那会让用户以为总览的颜色包含了端口通断 —— 正是本次要消除的误解。
      const registered = mainstream.filter((t) => t.registered).length;
      const card = statCard;  // S9：统一到顶层的 statCard
      // 统计卡口径（2026-11-04 用户反馈「概览说未安装 12，MCP 页却有 5 个客户端」）：
      //
      // 两个数字在数据上一致 —— 17 = 已安装 5 + 仅配置 0 + 未安装 12，而 MCP 页只渲染
      // install_state !== "none" 的客户端。读起来像矛盾，是两个表达问题：
      //   ① 「未安装」原用 err 红。在别处 err 表示「需要处理的问题」，而这里没装某个
      //      客户端是**正常状态**（注册表收录 ≠ 你该装它）。同一个红被两种含义共用，
      //      用户自然会去找「哪里出错了」。故改用中性色（不传 cls）。
      //   ② 「受管客户端」不带说明，读者默认 17 个都在用。补 tip 写明它含未安装项。
      // 三张卡的 tip 必须互相呼应：看任何一张都能自己推出口径，不用再问。
      el.innerHTML =
        '<div class="stat-grid">' +
        card(agents.length, t("stat.managedClients"), "", false,
          "注册表里收录、由本工具统一管理的客户端总数，含本机未安装的")
        + card(installed, t("state.installed"), "", true,
          "本机检测到可执行文件 / App / 配置文件证据的客户端")
        + card(configOnly, t("stat.configOnly"), "warn", false,
          "只找到配置文件、没有可执行文件的客户端（多为已卸载残留）")
        + card(uncovered, t("filter.notInstalled"), "", false,
          "本机未安装的客户端：只在注册表中存在，不参与 Skills / MCP 页的运行时列表")
        + card(
            /* 显示**实际总数**，副标题说明构成（2026-12-13 用户要求）。
               ## 用户的原话
               > 除了显示顶层数量，实际的全部数量也应该显示出来

               之前这里只有 `skill_count`（顶层目录数 165）。
               而 `~/.skills` 下还有 90 个嵌套技能（`apple/apple-notes` 这类），
               实际能用的是 255 个 —— 「技能总数」和「顶层目录数」不是一回事。 */
            (skills.skill_counts && skills.skill_counts.total) || skills.skill_count || 0,
            t("stat.unifiedSkills"),
            (skills.skill_counts
              ? t("stat.unifiedSkillsSub", {
                  top: skills.skill_counts.top_level,
                  nested: skills.skill_counts.nested,
                })
              : ""),
            false)
        + card(`${registered}/${mainstream.length}`, t("stat.mainstreamIncluded"), "", false)
        + "</div>" +
        '<div class="quickbox"><span class="quickbox-label" data-i18n="ov.quickActions">' + t("ov.quickActions") + '</span>' +
        '<button class="btn-soft" data-action="add-agent" data-i18n="btn.addAgent">' + t("btn.addAgent") + '</button>' +
        '<button class="btn-soft" data-action="merge" data-i18n="btn.fixLinks">' + t("btn.fixLinks") + '</button>' +
        '<button class="btn-soft" data-action="endpoint-check" data-i18n="ov.fullCheck">' + t("ov.fullCheck") + '</button>' +
        '<button class="btn-soft" data-goto="settings" data-i18n="ov.manageMcp">' + t("ov.manageMcp") + '</button>' +
        "</div>";
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    function renderDshPlugins() {
      const el = $("dsh-body");
      if (!el) return;
      if (!DSH_DATA) {
        el.innerHTML = `<div class="hint">${escapeHtml(t("dsh.clickReload"))}</div>`;
        return;
      }
      const d = DSH_DATA;
      if (d.error) {
        el.innerHTML = `<div class="empty"><b>${escapeHtml(t("dsh.readFailed"))}</b>${escapeHtml(d.error)}</div>`;
        return;
      }
      const s = d.summary || {};
      if (!(d.profiles || []).length) {
        el.innerHTML = `<div class="empty"><b>${t("auto.8555c3d4")}</b>${escapeHtml(d.reason || ("未在 " + (d.profiles_dir || "~/.dsh/profiles") + " 下找到 profile"))}</div>`;
        return;
      }

      // 顶部：三个计数（已启用 / 未启用 / 来源失效），口径各自独立、不合并成总数
      const stat = (num, label, cls) =>
        `<div class="upg-stat"><span class="upg-stat-num ${cls}">${num}</span><span class="upg-stat-label">${label}</span></div>`;
      /* 顶部两层信息（2026-12-05 重排）。
        ## 原来的问题
        统计条 → 元信息 → 卡片标题三层视觉权重接近、间距相同（sp-2 / sp-4），
        读起来像一坨。加上元信息那行塞了**绝对路径**
        （形如 `/Users/<用户>/.dsh/profiles`）把一行撑满。
        ## 现在
        统计条与元信息合成一组（同一视觉块，间隔收紧），
        与下方卡片之间拉大间距（sp-8）形成明确分节。
        路径改 basename + title 全文：相对路径对「哪个目录」这件事信息量相同，
        但省掉 20 多个字符的横向占用。 */
      const _pdir = d.profiles_dir || "";
      const _pdirShort = _pdir ? _pdir.replace(/^.*\//, "") : "";
      const summaryBar = `<div class="dsh-summary">
        <div class="upg-stats">
          ${stat(s.enabled || 0, t("dsh.enabled"), "ok")}
          ${stat(s.installed_only || 0, t("dsh.installedOff"), "warn")}
          ${stat(s.broken || 0, t("dsh.broken"), "err")}
        </div>
        <div class="dsh-meta">
          <span>${escapeHtml(t("dsh.summary", { p: s.plugins || 0, f: s.profiles || 0 }))}</span>
          ${_pdirShort ? `<span class="mono" title="${escapeHtml(_pdir)}">${escapeHtml(_pdirShort)}</span>` : ""}
          ${d.secrets_redacted ? `<span class="tag" title="${escapeHtml(t("dsh.redactedTip"))}">${escapeHtml(t("dsh.redacted"))}</span>` : ""}
        </div>
      </div>`;

      // 跨 profile 聚合：同一插件常被多个 profile 同时声明（如 @deepseek-ai/dsh-base、
      // @deepseek-ai/dsh-web-app 在 desktop 与 web 里都出现）。按 profile 逐卡片列出会让
      // 同一插件重复出现、看起来像装了多份，也不便于横向比较。这里按**插件名**去重：
      // 一行一个插件，各 profile 的状态收进同一行的状态列。
      // 副作用：去重后「每 profile 的插件数 / patch 结构」不再由卡片承载，改由上方
      // 一行 profile 摘要保留，信息不减量。
      const SEVERITY = { enabled: 1, installed: 2, broken: 3 };
      const byName = new Map();
      (d.profiles || []).forEach((p) => {
        (p.plugins || []).forEach((plug) => {
          let row = byName.get(plug.name);
          if (!row) {
            row = {
              name: plug.name,
              kind: plug.kind,
              version: plug.version || "",
              source_path: plug.source_path || "",
              states: [],
            };
            byName.set(plug.name, row);
          }
          row.states.push({ profile: p.name, state: plug.state });
          // 版本与来源取首次出现的非空值（同一插件在不同 profile 版本可能缺失）
          if (!row.version && plug.version) row.version = plug.version;
          if (!row.source_path && plug.source_path) row.source_path = plug.source_path;
        });
      });
      const plugins = Array.from(byName.values());

      // profile 摘要：原卡片头部的「N 个插件 / 启用 M」与 patch 结构在这里保留
      /* Profile 摘要（2026-12-05 重做）。
       ## 原来的问题
       5 行纯文本堆叠，每行 `antumi · 1 个插件 / 启用 1 · patch 条目 1`：
         · 与下方表格的 PROFILE 列**重复**（那列已逐个插件标出所属 profile）
         · `patch 条目 N` 不可理解（用户不知道 patch 是什么）
         · `web · 0 个插件 / 启用 0 · patch 条目 4` 这类**零插件**行也占一行
       ## 现在
       只列**有插件**的 profile，用「名字 + 数量」两段式，patch 收进 title 悬停。
       一个 profile 都没插件时整块不渲染（不显示空壳）。 */
      const _activeProfs = (d.profiles || []).filter((p) => (p.plugin_count || 0) > 0);
      const profileBrief = _activeProfs.map((p) => {
        const patch = p.patch || {};
        const patchBits = [
          patch.exists ? t("dsh.patchEntries", { n: patch.entries || 0 }) : t("dsh.noPatch"),
          patch.disables ? t("dsh.patchDisables", { n: patch.disables }) : "",
          patch.inserts ? t("dsh.patchInserts", { n: patch.inserts }) : "",
        ].filter(Boolean).join(" · ");
        const tip = escapeHtml(`${p.name}：${patchBits || t("dsh.noPatch")}`);
        return `<span class="dsh-prof-chip" title="${tip}">` +
          `<b>${escapeHtml(p.name)}</b>` +
          `<span class="dsh-prof-n">${escapeHtml(String(p.plugin_count || 0))}</span>` +
          `</span>`;
      }).join("");

      // 「来源」列此前恒为空（16 个插件都没 source_path），却固定占一列宽度 ——
      // 改为并入「类型」列：有值时跟在类型标签后面，无值时不占位，表格因此更紧凑。
      /* 列可见性（2026-12-05 自适应布局）。
        ## 为什么
        实测本机 4 个插件**全是 builtin、版本全为空**，于是：
          · 「类型」列永远只有「内置」→ 零信息
          · 「版本」列完全空白 → 浪费 13% 宽度
          · 「操作」列永远只有「不适用」→ 零信息
        三列合计占了近一半宽度，把「插件」「PROFILE」挤窄了。
        ## 判据
          · 版本：有任一插件带版本才显示
          · 类型：种类多于 1 种才显示（全是同一类没有比较价值）
          · 操作：有任一插件可卸载才显示
        隐藏后表格自动摊开，剩下的列获得更多空间（table-layout: auto）。 */
      const _showVersion = plugins.some((r) => !!r.version);
      const _kinds = new Set(plugins.map((r) => r.kind || ""));
      const _showKind = _kinds.size > 1;
      const _showOps = plugins.some((r) => r.kind !== "builtin");

      const rows = plugins.map((r) => {
        const uniq = [...new Set(r.states.map((x) => x.state))];
        const worst = uniq.reduce((a, b) => (SEVERITY[b] > SEVERITY[a] ? b : a), uniq[0]);
        const meta = DSH_STATE_META[worst] || { label: worst, cls: "", hint: "" };
        const detail = r.states
          .map((x) => `${x.profile}: ${(DSH_STATE_META[x.state] || {}).label || x.state}`)
          .join(" / ");
        // 状态不一致时不静默取其一：显示最严重的那个（安全优先）并显式标注不一致
        const stateCell = uniq.length === 1
          ? `<span class="tag ${meta.cls}" title="${escapeHtml(detail)}">${escapeHtml(meta.label)}</span>`
          : `<span class="tag ${meta.cls}" title="${escapeHtml(detail)}">${escapeHtml(meta.label)}</span>` +
            `<span class="muted" title="${escapeHtml(detail)}" style="margin-left:var(--sp-2)">${escapeHtml(t("dsh.inconsistent"))}</span>`;
        const profCell = r.states
          .map((x) => `<span class="tag">${escapeHtml(x.profile)}</span>`)
          .join(" ");
        const ver = r.version ? `<span class="mono muted">v${escapeHtml(r.version)}</span>` : "";
        const kindCell = `<span class="tag">${escapeHtml(DSH_KIND_LABEL[r.kind] || r.kind)}</span>` +
          (r.source_path
            ? ` <span class="mono muted dsh-src" title="${escapeHtml(r.source_path)}">${escapeHtml(r.source_path)}</span>`
            : "");
        /* 操作列（2026-12-03 用户需求「DSH 插件删除」）。
           ## 哪些给卸载按钮
           · `builtin`（@deepseek-ai/dsh-*）**不给** —— 后端也会拒绝，
             这里先不渲染按钮，避免用户点了才被拒
           · 其余（registry / local）给按钮，profile 取该行涉及的第一个
           ## 为什么按钮文案区分「移除」与「卸载」
           local 类型是 `link:` 依赖，删的只是链接、不删源码目录；
           registry 才是真正 pnpm remove。用同一个词会让用户误判后果。 */
        const uninstallable = r.kind !== "builtin";
        const rowProfile = (r.states && r.states[0] && r.states[0].profile) || "";
        const opsCell = uninstallable
          ? `<button type="button" class="btn-soft sm list-act-danger"
               data-action="dsh-plugin-uninstall" data-name="${escapeHtml(r.name)}"
               data-profile="${escapeHtml(rowProfile)}"
               title="${escapeHtml(t("dsh.uninstallTip"))}">${escapeHtml(r.kind === "local" ? t("dsh.unlink") : t("btn.uninstall"))}</button>`
          : `<span class="muted">${escapeHtml(t("state.na"))}</span>`;
        return `<tr>
            <td class="mono dsh-c-plugin">${escapeHtml(r.name)}${_showKind ? "" : ` <span class="tag dsh-kind-inline">${escapeHtml(DSH_KIND_LABEL[r.kind] || r.kind)}</span>`}</td>
            ${_showKind ? `<td class="dsh-c-kind">${kindCell}</td>` : ""}
            <td class="dsh-c-state">${stateCell}</td>
            ${_showVersion ? `<td class="dsh-c-ver">${ver}</td>` : ""}
            <td class="dsh-c-profile">${profCell}</td>
            ${_showOps ? `<td class="dsh-op-cell">${opsCell}</td>` : ""}
          </tr>`;
      }).join("");

      const tableHtml = `<div class="settings-card">
          <h4>${escapeHtml(t("dsh.allPlugins"))} <span class="muted" style="font-weight:400">· ${escapeHtml(t("dsh.uniqueCount", { n: plugins.length, raw: s.plugins || 0 }))}</span></h4>
          <div class="hint dsh-prof-brief">${profileBrief}</div>
          ${/* PROFILE 列语义说明（2026-12-05）。
                ## 为什么必须有这一句
                PROFILE 列展示的是「这个包被哪些 profile 装了」——**横向归属**，
                不是「你当前在用哪个」。实测 4 个 profile 都装了 dsh-base，
                于是每一行都出现 4 个 profile 标签。用户在用 desktop 时看到
                antumi 会困惑「为什么会有它」。
                ## 为什么不做「当前 profile」高亮
                查证后做不到：`dsh` CLI 必须显式 --profile（无默认值），
                `--profile` 不落盘；DSH 桌面 App 用的是自己打包的运行时，
                根本不加载 ~/.dsh/profiles/*（该目录最后修改停在 12-02）。
                既然没有可靠数据源，就不标状态 —— 只把语义说清楚。 */""}
          <div class="hint dsh-profile-note">${escapeHtml(t("dsh.profileNote"))}</div>
          ${rows
            ? `<div class="table-scroll"><table class="mcp-table dsh-table"><thead><tr>
                 <th>${escapeHtml(t("dsh.colPlugin"))}</th>${_showKind ? `<th>${escapeHtml(t("dsh.colType"))}</th>` : ""}<th>${escapeHtml(t("dsh.colState"))}</th>${_showVersion ? `<th>${escapeHtml(t("dsh.colVersion"))}</th>` : ""}<th>profile</th>${_showOps ? `<th class="dsh-op-cell">${escapeHtml(t("dsh.colOps"))}</th>` : ""}
               </tr></thead><tbody>${rows}</tbody></table></div>`
            : `<div class="hint">${escapeHtml(t("dsh.noneDeclared"))}</div>`}
        </div>`;

      el.innerHTML = summaryBar + tableHtml;
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    /* ── 第 3 轮（1 个）── */
    function switchPage(page) {
      ACTIVE_PAGE = page;
      document.querySelectorAll(".nav-item").forEach((b) => b.classList.toggle("active", b.dataset.page === page));
      Object.entries(PAGES).forEach(([k, id]) => {
        const el = $(id);
        if (el) el.classList.toggle("hidden", k !== page);
      });
      // DSH 插件页的数据不在主快照里（DSH 与本站是两套模型），进页时按需拉一次；
      // 已拉过则不重拉，避免每次切页都起一次子进程。
      if (page === "dsh" && !DSH_DATA) loadDshPlugins();
      // AI 顾问页：只渲染壳（空态/已有结果），**不自动调 AI** ——
      // 一次调用 30-60 秒且花钱，不能每次切页都触发。
      /* 进顾问页必须先渲染壳（2026-12-09 用户反馈「进页一片空白，
         输入框都没有」）。
         ## 上一版的问题
         `advisorLoadPrefs().then(renderAdvisor)` —— 渲染**排在拉数据之后**。
         `--ai-status` + `--ai-prefs` 各起一次子进程（内置 CLI 首次启动
         要解包，实测 7 秒），这期间页面是全空的：没有输入框、没有按钮，
         用户以为功能坏了。
         ## 现在
         先同步渲染一次壳（立刻有输入框和「读取现状」按钮），
         数据回来后再重绘一次补齐内容。 */
      /* 进顾问页：先渲染壳（立刻有输入框），数据回来再补内容（2026-12-09）。
         ## 为什么不直接渲染两次
         上一版就是这样，但两次内容不同 —— 先空历史、后带历史，
         用户看到「一开始没有，操作之后旧记录冒出来」。
         启动时已清空历史（见 startup 段），所以两态一致都是空，
         这个闪动也就消失了。保留先壳后数据的顺序，只为让输入框立刻可用。 */
      if (page === "advisor") {
        /* 进页先复位加载态（2026-12-11）。
           ## 为什么
           `ADVISOR_LOADED` 是模块级变量，第二次进顾问页时它还是 true ——
           于是骨架不显示，界面直接呈现「旧数据」，看起来像没在加载。
           而实际上 `advisorLoadPrefs()` 正在跑（要 6-11 秒）。
           ## 现在
           每次进页先置 false 并立刻渲染骨架，数据到了再切真实内容。 */
        ADVISOR_LOADED = false;
        renderAdvisor();
        advisorLoadPrefs().then(renderAdvisor).catch(() => renderAdvisor());
      }
      if (page === "agents") loadRules();
      // 概览的「最近变更」进页即取：纯本地对比（读一份 yaml + 生成当前快照），
      // 不发网络请求。用户进概览就是为了看「现在什么情况」，卡片不该是空壳。
      if (page === "overview") runOverviewSnapshot();
      // 埋点：页面切换（analyze「哪些页没人用」）
      try { trackEvent("nav", { target: page }); } catch (e) {}
    }

    /* 级联第 1 轮（1 个）── */
    function renderSettings() {
      const el = $("settings-body");
      if (!el) return;
      const sk = (SNAP && SNAP.skills) || {};

      // 「外观」：主题 + 界面缩放（纯显示偏好，独立分区以便未来扩展）
      const scaleBtns = SCALE_OPTIONS
        .map(s => `<button type="button" class="seg-btn" data-scale-btn="${s}">${Math.round(s * 100)}%</button>`)
        .join("");
      const appearanceCard = `<div class="settings-card">
        <h4 data-i18n="set.appearance">${t("set.appearance")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.theme">${t("set.theme")}</span><span class="v"><span class="segmented" role="group" aria-label="主题模式">
            <button type="button" class="seg-btn" data-theme-btn="light" data-i18n="set.light">${t("set.light")}</button>
            <button type="button" class="seg-btn" data-theme-btn="dark" data-i18n="set.dark">${t("set.dark")}</button>
            <button type="button" class="seg-btn" data-theme-btn="system" data-i18n="set.followSystem">${t("set.followSystem")}</button>
          </span></span></div>
          <div class="row"><span class="k" data-i18n="set.zoom">${t("set.zoom")}</span><span class="v"><span class="segmented" role="group" aria-label="界面缩放">
            ${scaleBtns}
          </span></span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" data-i18n="set.appearanceNote">${t("set.appearanceNote")}</div>
      </div>`;

      // 「通用」：后台巡检（定时检查）—— 数据源是 config.yaml 的 settings 段，
      // 与托盘「后台巡检」勾选项同源；不在 localStorage。
      const patrolBtns = PATROL_INTERVAL_OPTS
        .map(m => `<button type="button" class="seg-btn${m === _patrolInterval ? " active" : ""}" data-patrol-interval="${m}">${escapeHtml(t("unit.minN", { n: m }))}</button>`)
        .join("");
      const patrolCard = `<div class="settings-card">
        <h4 data-i18n="set.patrol">${t("set.patrol")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.patrolEnable">${t("set.patrolEnable")}</span><span class="v">
            <button type="button" class="switch" role="switch"
              aria-checked="${_patrolEnabled ? "true" : "false"}"
              data-patrol-switch aria-label="${escapeHtml(t('set.patrolEnable'))}">
              <span class="sw-track"></span><span class="sw-knob"></span>
            </button>
            <span class="patrol-state" aria-hidden="true">${_patrolEnabled ? escapeHtml(t("state.on")) : escapeHtml(t("state.off"))}</span>
          </span></div>
          <div class="row"><span class="k" data-i18n="set.patrolInterval">${t("set.patrolInterval")}</span><span class="v"><span class="segmented" id="patrol-interval-seg" role="group" aria-label="${escapeHtml(t('set.patrolInterval'))}">
            ${patrolBtns}
          </span></span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)"><span data-i18n="set.patrolNote">${t("set.patrolNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="${escapeHtml(t("tip.patrolAria"))}" data-tip="${escapeHtml(t("tip.patrolDetail"))}" title="${escapeHtml(t("tip.patrolDetail"))}">?</span></div>
      </div>`;

      // 「通用」：关于（版本 / 许可 / 说明）—— 数据源是快照 SNAP.app.full（与页脚同源）。
      // 叠加 .about-card 类以引用已预留的样式（避免死 CSS）。
      const _aboutCard = `<div class="settings-card about-card">
        <h4 data-i18n="set.about">${t("set.about")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="btn.apply">${t("btn.apply")}</span><span class="v">Skill MCP Studio</span></div>
          <div class="row"><span class="k" data-i18n="set.version">${t("dsh.colVersion")}</span><span class="v"><code class="mono">${(SNAP && SNAP.app && SNAP.app.full) || "预览模式"}</code></span></div>
          <div class="row"><span class="k" data-i18n="set.license">${t("set.license")}</span><span class="v">MIT</span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" data-i18n="set.aboutBlurb">${t("set.aboutBlurb")}</div>
      </div>`;

      // 「通用」：备份与恢复（v0.30.0 #3 导出导入 + 2026-11-16 iCloud 备份合并）。
      //
      // 为什么只有一张卡、三段平铺：三者在用户脑子里是同一件事 —— 「把配置存下来，
      // 以后能拿回来」。此前用两个 settings-group 分「iCloud 备份」「导出/导入」，
      // 读起来像两个拼在一起的模块（用户截图反馈「割裂」）。现在按**动作**分三段
      // （备份 / 导出 / 导入），共享同一套 .rows 行结构，不再有分组横线切开。
      //
      // 「iCloud 备份」段落瘦身（用户要求）：只保留最新一份，所以「备份 1 · 11 小时前」
      // 这样的列表没有信息量 —— 改成一行状态胶囊，三档语义：
      //   有备份 → 绿色「已备份」+ 相对时间 + 恢复按钮
      //   没备份 → 中性「尚无备份」+ 提示点「立即备份」
      //   不可用 → 警示「不可用」+ 原因（非 macOS / iCloud 未开启）
      //
      // 恢复入口跟着状态走：只有「有备份」时才出现。没有备份时给一个能点的恢复按钮
      // 是无意义的死路，用户点下去只会得到一句报错。
      //
      // 读写一律经 CLI；行内控件容器用 flex（v0.29.1 教训：不写 inline width:100%）。
      const configPortCard = `<div class="settings-card" id="cfg-port-card">
        <h4 data-i18n="set.backup">${t("set.backup")}</h4>
        <div class="settings-group" style="margin-top:0;padding-top:0;border-top:none">
          <h4 data-i18n="set.icloud">${t("set.icloud")}</h4>
          <div class="rows" style="font-size:var(--fs-sm)">
            <div class="row"><span class="k" data-i18n="set.status">${t("dsh.colState")}</span><span class="v" id="icloud-backup-status-line" style="display:flex;align-items:center;gap:var(--gap-2);flex-wrap:wrap" data-i18n="empty.loading">${t("empty.loading")}</span></div>
          </div>
        </div>
        <div class="settings-group">
          <h4 data-i18n="set.exportShare">${t("set.exportShare")}</h4>
          <div class="rows" style="font-size:var(--fs-sm)">
            <div class="row"><span class="k" data-i18n="btn.export">${t("auto.3d05c8ad")}</span><span class="v" style="display:flex;align-items:center;gap:var(--gap-2);flex-wrap:wrap">
              <input type="text" id="cfg-export-path" placeholder="导出路径（绝对路径或 icloud）" data-i18n-placeholder="ph.exportPath">
              <button type="button" class="ghost sm" data-action="export-config" data-i18n="btn.export">${t("btn.export")}</button>
            </span></div>
          </div>
        </div>
        <div class="settings-group">
          <h4 data-i18n="set.importMerge">${t("set.importMerge")}</h4>
          <div class="rows" style="font-size:var(--fs-sm)">
            <div class="row"><span class="k" data-i18n="btn.import">${t("auto.280779a5")}</span><span class="v" style="display:flex;align-items:center;gap:var(--gap-2);flex-wrap:wrap">
              <input type="text" id="cfg-import-path" placeholder="导入包路径（绝对路径或 icloud）" data-i18n-placeholder="ph.importPath">
              <button type="button" class="ghost sm" data-action="import-config" data-i18n="btn.import">${t("btn.import")}</button>
            </span></div>
          </div>
        </div>
        <div class="note" style="margin-top:var(--sp-5)"><strong data-i18n="set.backupWarn">${t("set.backupWarn")}</strong><span data-i18n="set.backupTail">${t("set.backupTail")}</span><span class="hint-q" role="img" tabindex="0" aria-label="${escapeHtml(t("tip.backupAria"))}" data-tip="${escapeHtml(t("tip.backupDetail"))}" title="${escapeHtml(t("tip.backupDetail"))}">?</span></div>
      </div>`;

      // 统一技能目录已并入「Git 技能源」卡片（2026-11-08）：二者本是同一目录，
      // 分两张卡维护必然漂移。统一目录 = 登记表里标 primary 的那个源。

      // 「Skill」：统计是后台定时任务，间隔可配（0 = 关闭，只在手动点重新统计时跑）
      // 按钮先算好再插值（与上面 scaleBtns 同一写法）：模板里嵌 .map() 会让
      // tests 的「字符串/注释剥离」失准，连带把后续真实声明也当成模板内容剥掉。
      const usageAutoBtns = USAGE_AUTO_OPTS
        .map(m => `<button type="button" class="seg-btn${m === usageAutoMinutes() ? " active" : ""}" data-usage-auto="${m}">${m === 0 ? "关闭" : m + " 分钟"}</button>`)
        .join("");
      const usageCard = `<div class="settings-card">
        <h4 data-i18n="set.usage">${t("set.usage")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.usageInterval">${t("set.usageInterval")}</span><span class="v"><span class="segmented" id="usage-auto-seg" role="group" aria-label="自动统计间隔">
            ${usageAutoBtns}
          </span></span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)">${t("auto.5ad0e63d")}</div>
      </div>`;

      // 「Skill」：市场源（v0.31.0 #4）——可配置源列表（默认 skills.sh 可删改）。
      // 读写一律经 CLI（--list/set/remove-market-source）；异步加载渲染。
      /* 界面语言（2026-12-02）。
         ## 为什么放设置页
         它是纯展示偏好，不影响任何客户端配置 —— 与「统一技能目录」这类
         会改文件的设置区分开，避免让人以为改语言会动配置。
         ## 下拉内容由 loadLanguageOptions() 异步填充
         语言列表来自后端（含 `data/locales/` 下的自定义包），不在前端写死。 */
      /* 界面语言（2026-12-03 移入「通用」面板）。
         **之前放在 Skill 面板里，默认看不见** —— 用户反馈「设置里没有切换语言」。
         语言属于外观偏好，与主题 / 缩放同组更合理。 */
      const languageCard = `<div class="settings-card" id="language-card">
        <h4 data-i18n="settings.language.title">${t("settings.language.title")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row">
            <span class="k" data-i18n="settings.language.label">${t("settings.language.label")}</span>
            <span class="v"><select id="ui-language" aria-label="界面语言"></select></span>
          </div>
        </div>
        <div class="note" id="language-note" style="margin-top:var(--sp-3)"></div>
        <div class="card-link" style="margin-top:var(--sp-4)">
          <button class="ghost" data-action="locale-import" title="导入第三方语言包 JSON" data-i18n="btn.importLocale">${t("btn.importLocale")}</button>
          <button class="ghost" data-action="locale-template" title="下载可翻译的 JSON 模板" data-i18n="btn.exportTemplate">${t("btn.exportTemplate")}</button>
        </div>
        <div class="note" style="margin-top:var(--sp-3)" data-i18n="set.localeHint">
          语言包是纯 JSON：键与 locale/zh.json 一致，可以只翻你想翻的键，其余自动回退中文。
        </div>
      </div>`;

      const marketSourcesCard = `<div class="settings-card" id="market-sources-card">
        <h4 data-i18n="btn.marketSources">${t("btn.marketSources")}</h4>
        <div id="market-sources-body"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.marketSourcesNote">${t("set.marketSourcesNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于市场源的说明" data-tip="更新检查按 latest release 比对版本。源配置存本机 data/market_sources.yaml。" title="更新检查按 latest release 比对版本。源配置存本机 data/market_sources.yaml。">?</span></div>
        <div class="settings-group">
          <h4 data-i18n="set.registryMaintain">${t("set.registryMaintain")}</h4>
          <div class="note" ><span data-i18n="set.cleanStaleNote">${t("set.cleanStaleNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于清理已卸载登记" data-tip="技能目录被手工删除后，来源登记表里会留下「已卸载但仍有登记」的条目：它们没有内容可升级，却会让检查结果比技能列表多出若干条。清理只删磁盘上确实不存在的条目，改前自动备份整份登记表。" title="技能目录被手工删除后，来源登记表里会留下「已卸载但仍有登记」的条目：它们没有内容可升级，却会让检查结果比技能列表多出若干条。清理只删磁盘上确实不存在的条目，改前自动备份整份登记表。">?</span></div>
          <div class="form-actions" style="margin-top:var(--sp-4)">
            <button class="btn-soft" data-action="prune-skill-lock" data-i18n="btn.cleanStale">${t("btn.cleanStale")}</button>
          </div>
        </div>
      </div>`;

      // 「Skill」：技能备份（v0.37.6）——升级前自动备份的维护入口。
      // 只读统计经 --skill-backup-stats；清理经 --prune-skill-backups（先 dry-run 再确认）。
      // 规则：内容与上一份完全相同不重复备份；每技能最多保留 10 份不同内容。
      const backupCard = `<div class="settings-card" id="skill-backups-card">
        <h4 data-i18n="set.skillBackup">${t("set.skillBackup")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.backupTotal">${t("set.backupTotal")}</span><span class="v" id="backup-stats-line" data-i18n="empty.loading">${t("empty.loading")}</span></div>
        </div>
        <div class="form-actions" style="margin-top:var(--sp-4)">
          <button class="btn-soft" data-action="prune-skill-backups" data-i18n="btn.cleanBackup">${t("btn.cleanBackup")}</button>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.backupNote">${t("set.backupNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于技能备份策略" data-tip="内容与上一份完全相同的不会重复备份；每个技能最多保留 10 份不同内容。清理只删重复副本与超出上限的旧版本，不同内容的历史版本保留。" title="内容与上一份完全相同的不会重复备份；每个技能最多保留 10 份不同内容。清理只删重复副本与超出上限的旧版本，不同内容的历史版本保留。">?</span></div>
      </div>`;

      // 「Skill」：GitHub API Token（v0.31.0）——更新检查的配额提升通道。
      // 读写经 CLI（--get/set-github-token）；脱敏显示（前4后4）。
      const githubTokenCard = `<div class="settings-card" id="github-token-card">
        <h4>GitHub API Token</h4>
        <div id="github-token-body"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.githubNote">${t("set.githubNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于 GitHub API 配额" data-tip="技能包本体在 GitHub 仓库。token 存本机 data/github_token（不进 git）。" title="技能包本体在 GitHub 仓库。token 存本机 data/github_token（不进 git）。">?</span></div>
      </div>`;

      /* 「AI 接入」（2026-12-06）。
         ## 为什么配置必须在后端
         CSP 是 `connect-src 'none'`，前端**发不出任何 HTTP 请求**，
         所以 AI 调用链是：前端 runCli(["--ai-advise"]) → 后端 HTTP 客户端 → LLM。
         好处：api_key 只存在 data/ai_config.json（0600），前端连它都看不到，
         这里显示的永远是脱敏后的尾 4 位。

         ## 实现要点
         · 端点用**分项输入**（baseURL / apiKey / model），不塞一个 JSON 框
           —— 普通用户看不懂 JSON
         · 提供「测试连接」按钮：配置对不对必须能当场验证，否则用户只能猜 */
      const aiCard = `<div class="settings-card" id="ai-card">
        <h4 data-i18n="set.aiTitle">AI 接入</h4>
        <div class="hint ai-intro" title="${escapeHtml(t("set.aiIntroTip"))}">
          <span data-i18n="set.aiIntro">配置后可用「AI 推荐」与「AI 整理」分析当前安装</span>
          <span class="hint-q" role="img" tabindex="0" aria-label="${escapeHtml(t("set.aiIntroTip"))}" data-tip="${escapeHtml(t("set.aiIntroTip"))}" title="${escapeHtml(t("set.aiIntroTip"))}">?</span>
        </div>
        <div id="ai-body"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
      </div>`;

      // 「Skill」：Git 技能源（2026-11-07）——把「一个 Git 目录」当技能来源。
      // 目录既可以从远端 clone，也可以是本地已存在的仓库，登记后是同一类对象。
      // 读写一律经 CLI（--list/add/remove/check/pull/push-git-sources）；异步加载渲染。
      const gitSourcesCard = `<div class="settings-card" id="git-sources-card">
        <h4 data-i18n="set.unifiedDirGit">${t("set.unifiedDirGit")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.unifiedDir">${t("set.unifiedDir")}</span><span class="v"><code class="mono" id="git-unified-dir">${escapeHtml(sk.unified_dir || "未设置")}</code></span></div>
          ${(() => {
            /* 显示主源的 Git remote（2026-12-13 用户反馈）。
               ## 用户的疑问
               > 为什么你这个登记的 skill 地址变成了这个，
               > 而不是之前输入的 git 仓库地址

               统一目录显示的是**本地路径**（`~/.skills`），
               而用户记住的是**仓库地址**。两者是同一件事的两个面：
               本地路径是这个仓库的工作区。
               ## 现在
               主源有 remote 就补一行，直接显示仓库地址。 */
            const primary = (GIT_SOURCES.items || []).find((x) => x.primary);
            const remote = primary && primary.remote;
            if (!remote) return "";
            return `<div class="row"><span class="k" data-i18n="set.gitRemote">${t("set.gitRemote")}</span><span class="v"><code class="mono" id="git-unified-remote">${escapeHtml(remote)}</code></span></div>`;
          })()}
        </div>
        <div id="git-sources-body" style="margin-top:var(--sp-4)"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
        <div class="form-actions" style="margin-top:var(--sp-4)">
          <button class="btn-soft" data-action="git-source-add" data-i18n="btn.registerDir">${t("btn.registerDir")}</button>
          <button class="btn-soft" data-action="git-source-check" data-i18n="btn.checkUpdates">${t("btn.checkUpdates")}</button>
          <button class="btn-soft" data-action="git-source-pull" data-i18n="btn.pullShort">${t("btn.pullShort")}</button>
          <button class="btn-soft" data-action="git-source-commit" data-i18n="btn.commit">${t("btn.commit")}</button>
          <button class="btn-soft" data-action="git-source-push" data-i18n="btn.pushShort">${t("btn.pushShort")}</button>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.unifiedDirNote">${t("set.unifiedDirNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于统一技能目录与拉取策略" data-tip="要换统一目录，把另一个源设为主源即可；它同时参与检查与同步。拉取默认只做快进：工作区有未提交改动或已与远端分叉时会拒绝，不 stash、不覆盖你的改动；确需合并时用「合并拉取」。配置存本机 data/git_sources.yaml。" title="要换统一目录，把另一个源设为主源即可；它同时参与检查与同步。拉取默认只做快进：工作区有未提交改动或已与远端分叉时会拒绝，不 stash、不覆盖你的改动；确需合并时用「合并拉取」。配置存本机 data/git_sources.yaml。">?</span></div>
      </div>`;

      // 远程同步（WebDAV，v0.31.1）：个人配置跨设备同步。
      // 安全纪律：同步范围固定为个人配置层（local_overrides / market_sources /
      // discovered_tools / skill_versions），**凭据与技能包本体永不同步**。
      // 凭据走文件通道（与 github_token 同因：GUI 从 launchd 启动读不到 shell env），
      // 界面只显示脱敏状态，不回显明文。
      const webdavCard = `<div class="settings-card" id="webdav-sync-card">
        <h4 data-i18n="set.webdav">${t("set.webdav")}</h4>
        <div id="webdav-body"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
        <div id="webdav-form" class="hidden">
          <div class="rows" style="font-size:var(--fs-sm);margin-top:var(--sp-4)">
            <div class="row"><span class="k"><label for="webdav-url" data-i18n="set.remoteUrl">${t("set.remoteUrl")}</label></span>
              <span class="v"><input id="webdav-url" type="text" aria-label="WebDAV 远端 URL"
                placeholder="https://dav.example.com/remote.php/dav/files/me/studio"></span></div>
            <div class="row"><span class="k"><label for="webdav-cred" data-i18n="set.credential">${t("set.credential")}</label></span>
              <span class="v"><input id="webdav-cred" type="password" aria-label="WebDAV 凭据（user:pass）"
                placeholder="user:password" autocomplete="off"></span></div>
          </div>
          <div class="form-actions" style="margin-top:var(--sp-4)">
            <button class="btn-soft" id="webdav-save" data-i18n="btn.save">${t("btn.save")}</button>
            <button class="btn-soft" id="webdav-clear" data-i18n="btn.clearConfig">${t("btn.clearConfig")}</button>
          </div>
        </div>
        <div class="form-actions" style="margin-top:var(--sp-4)">
          <button class="btn-soft" id="webdav-push" data-i18n="set.push">${t("set.push")}</button>
          <button class="btn-soft" id="webdav-pull" data-i18n="set.pull">${t("set.pull")}</button>
          <button class="btn-soft" id="webdav-toggle-form" data-i18n="btn.editConfig">${t("btn.editConfig")}</button>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.syncNote">${t("set.syncNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于同步范围与冲突处理" data-tip="同步范围：个人覆盖配置、市场源、自动发现清单、技能版本基准。推 / 拉均为覆盖语义，但两端旧值各自留档（.remote- / .bak- 时间戳），冲突时可手工比对后重推重拉。" title="同步范围：个人覆盖配置、市场源、自动发现清单、技能版本基准。推 / 拉均为覆盖语义，但两端旧值各自留档（.remote- / .bak- 时间戳），冲突时可手工比对后重推重拉。">?</span></div>
      </div>`;

      // 「IDE / Agent」：内置注册表清单（数据来自内置数据库），支持卡片/列表视图
      const agentsCard = `<div class="settings-card">
        <h4 data-i18n="set.agentPaths">${t("set.agentPaths")}</h4>
        <div class="card-link"><div class="grow note" data-i18n="set.agentPathsNote">${t("set.agentPathsNote")}</div>
          <button class="ghost" data-action="add-agent" data-i18n="btn.addManual">${t("btn.addManual")}</button>
        </div>
        <div id="settings-agents-table" style="margin-top:var(--sp-4)"></div>
      </div>`;

      // 「MCP」：活动端点 + 端点库 CRUD + 端点凭据
      // （自动发现属于技能目录扫描，已移到 Skill 标签，见下方 panel 装配）
      // PRD §10 #1：此前仅有只读展示，缺少 --set-active-profile / --set-auto-discover
      // 后端写命令与 GUI 编辑。现补齐（2026-10-15）。
      const _eps = (SNAP && SNAP.settings && SNAP.settings.endpoints) || [];
      const _activeProfile = (SNAP && SNAP.settings && SNAP.settings.active_profile) || "";
      const _adEnabled = (SNAP && SNAP.settings && SNAP.settings.auto_discover && SNAP.settings.auto_discover.enabled) || false;
      const _adPaths = (SNAP && SNAP.settings && SNAP.settings.auto_discover && SNAP.settings.auto_discover.scan_paths) || [];
      const _epOpts = _eps.map(e => `<option value="${escapeHtml(e.key)}" ${e.key === _activeProfile ? "selected" : ""}>${escapeHtml(e.name || e.key)} (${escapeHtml(e.key)})</option>`).join("");
      const _activeProfileCard = `<div class="settings-card">
        <h4 data-i18n="set.activeEndpoint">${t("set.activeEndpoint")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.currentActive">${t("set.currentActive")}</span><span class="v">
            <select id="settings-active-profile" style="width:auto;min-width:200px" aria-label="活动端点">
              <option value="" ${!_activeProfile ? "selected" : ""} data-i18n="set.noActiveEndpoint">${t("set.noActiveEndpoint")}</option>
              ${_epOpts}
            </select>
          </span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" data-i18n="set.activeEndpointNote">${t("set.activeEndpointNote")}</div>
      </div>`;
      const _adPathsHtml = _adPaths.length
        ? _adPaths.map(p => `<code class="mono" style="display:block;padding:var(--sp-0a) 0">${escapeHtml(p)}</code>`).join("")
        : '<span class="muted" data-i18n="state.unconfigured">' + t("state.unconfigured") + '</span>';
      // 「自动发现新工具」归属 IDE / Agent 标签（2026-12-05 定案）。
      //
      // ## 证据链（代码事实，不是猜测）
      //   发现依据: ~/.config/*/skills 等技能目录
      //   发现产物: {name, type, skills_paths}, auto_discovered: True
      //   数据流向: scan_for_new_tools -> scan_result.new_tools
      //             -> management_snapshot.discovered_candidates
      //   界面消费: renderAgents()（IDE/Agent 页）
      //             「自动发现 N 个新客户端（尚未纳入注册表），
      //              点右上角『添加 IDE / API』纳入」
      //   与 MCP 的关系: 零
      //
      // ## 为什么要记录这段
      // 这张卡先后被放在 MCP tab（规范原文）和 Skill tab（按目录名猜），两次都错。
      // 判据只能是「产物最终被哪个界面消费」，不是目录长什么样，也不是规范怎么写。
      // 规范已同步修正。
      //
      // ## 为什么放在 agentsCard 之前
      // 先「发现」再「管理清单」，阅读顺序与操作顺序一致。
      const _autoDiscoverCard = `<div class="settings-card">
        <h4 data-i18n="set.autoDiscover">${t("auto.c86f2cf0")}</h4>
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k" data-i18n="set.status">${t("dsh.colState")}</span><span class="v">
            <button type="button" class="seg-btn${_adEnabled ? " active" : ""}" data-ad-toggle="true" data-i18n="btn.on">${t("btn.on")}</button>
            <button type="button" class="seg-btn${!_adEnabled ? " active" : ""}" data-ad-toggle="false" data-i18n="btn.close">${t("btn.close")}</button>
          </span></div>
          <div class="row"><span class="k" data-i18n="set.scanPaths">${t("auto.a2ba22a4")}</span><span class="v" style="flex:1;min-width:0">${_adPathsHtml}</span></div>
        </div>
        <div class="note" style="margin-top:var(--sp-4)" data-i18n="set.autoDiscoverNote">${t("auto.180f5c1e")}</div>
      </div>`;
      // 「MCP 端点凭据」：把凭据存进它声明的来源（钥匙串 / 文件），
      // 并列出各端点的来源状态。此前 token 只能明文存进端点库、再抄进每个客户端配置；
      // 钥匙串里已存的凭据无处可用。本卡片承担「存进来源」这一步：端点配置本身只写引用。
      //
      // 安全纪律：凭据值只从 password 输入框读出、当次传给 CLI，不回显、不进 DOM 属性、
      // 不进快照；状态行只显示「模式 / 来源 / 是否存在」（脱敏）。
      const credCard = `<div class="settings-card" id="endpoint-cred-card">
        <h4 data-i18n="set.mcpCred">${t("set.mcpCred")}</h4>
        <div id="endpoint-cred-body"><div class="empty" data-i18n="empty.loading">${t("empty.loading")}</div></div>
        <div class="note" style="margin-top:var(--sp-4)" ><span data-i18n="set.credNote">${t("set.credNote")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于凭据引用的机制" data-tip="端点库只记录来源（环境变量名 / 钥匙串服务名 / 文件路径），客户端配置里写的也是引用。检测与存储经 CLI（--auth-secret-status / --set-auth-secret）。" title="端点库只记录来源（环境变量名 / 钥匙串服务名 / 文件路径），客户端配置里写的也是引用。检测与存储经 CLI（--auth-secret-status / --set-auth-secret）。">?</span></div>
      </div>`;
      const mcpCard = `${_activeProfileCard}<div class="settings-card">
        <h4 data-i18n="set.mcpLib">${t("set.mcpLib")}</h4>
        <div class="card-link"><div class="grow note" data-i18n="set.mcpLibNote">${t("set.mcpLibNote")}</div><button class="primary" data-action="add-endpoint" data-i18n="btn.addEndpoint">${t("btn.addEndpoint")}</button></div>
        <div id="settings-endpoints" style="margin-top:var(--sp-4)"></div>
      </div>${credCard}`;

      /* 诊断卡片（2026-12-08 用户要求「任何情况下都能快速诊断」）。
         ## 三层数据源，任一层挂了还有下一层
         1. Rust `diagnose_env` —— 不依赖 Python，能查内置 CLI 与权限
         2. CLI `--diagnose`    —— 能查配置、业务探测、AI 规格
         3. 前端自查            —— 能查 DOM 容器、i18n、JS 报错
         三层全部失败时，至少还能把「哪一层失败」告诉用户。 */
      /* 用 `settings-card` 而不是 `card`（2026-12-08 第二次修正）。
         ## 用户反馈
         「诊断的功能区和下面没有间隔，好像和其他的样式不一致」
         ## 根因
         设置页其它卡片都是 `.settings-card`（自带 `margin-bottom: var(--sp-6)`），
         而我用了通用 `.card`（无外边距）—— 于是它紧贴下一个卡片。
         ## 教训
         组件类要跟同页其它卡片一致，不能因为「都是卡片」而用通用类。 */
      const _diagnoseCard = `
        <div class="settings-card">
          <h4 data-i18n="diag.title">诊断</h4>
          <div class="card-link">
            <div class="grow note" data-i18n="diag.note">
              一键检查环境、内置工具、配置、本机探测与 AI 接入。不消耗 token，不改任何文件。
            </div>
            <button class="btn-soft" data-action="diag-run" data-i18n="diag.run">开始诊断</button>
            <button class="ghost" data-action="diag-copy" data-i18n="diag.copy">复制报告</button>
          </div>
          <div id="diag-body" class="diag-body"></div>
        </div>`;

      el.innerHTML =
        `<div class="settings-tab-panel" data-panel="general">${_diagnoseCard}${appearanceCard}${aiCard}${patrolCard}${languageCard}${configPortCard}${_aboutCard}</div>` +
        `<div class="settings-tab-panel hidden" data-panel="skill">${gitSourcesCard}${usageCard}${marketSourcesCard}${backupCard}${githubTokenCard}${webdavCard}</div>` +
        `<div class="settings-tab-panel hidden" data-panel="agents">${sharedRulesCard()}${_autoDiscoverCard}${agentsCard}</div>` +
        `<div class="settings-tab-panel hidden" data-panel="mcp">${mcpCard}</div>`;

      loadAiStatus();
      el.querySelectorAll("[data-theme-btn]").forEach((b) => {
        b.addEventListener("click", () => applyTheme(b.dataset.themeBtn, true));
      });
      if ($("shared-rules-text")) {
        const box = $("shared-rules-text");
        if (!box.dataset.bound) {
          box.dataset.bound = "1";
          box.addEventListener("input", () => { box.dataset.dirty = "1"; });
        }
        loadSharedRules();
      }
      applyTheme(currentThemeMode(), false);
      loadIcloudBackupStatus();  // iCloud 备份状态（异步，不阻塞设置页渲染）
      loadLanguageOptions();     // 界面语言下拉（语言列表来自后端，含自定义包）
      el.querySelectorAll("[data-scale-btn]").forEach((b) => {
        b.addEventListener("click", () => applyScale(parseFloat(b.dataset.scaleBtn), true));
      });
      el.querySelectorAll("[data-usage-auto]").forEach((b) => {
        b.addEventListener("click", () => setUsageAutoMinutes(b.dataset.usageAuto));
      });
      // 后台巡检开关（v0.47.0）：从「开启/关闭 两个 seg-btn」改为 .switch。
      // 同一设置页里布尔项必须只有一种形态 —— 共享约束同步用的是 .switch，
      // 这里原本是按钮对，用户要在两套交互之间切换心智（用户评审 P0-1）。
      const _patrolSw = el.querySelector("[data-patrol-switch]");
      if (_patrolSw) {
        _patrolSw.addEventListener("click", () => {
          const want = _patrolSw.getAttribute("aria-checked") !== "true";
          if (want === _patrolEnabled) return;   // 已是该状态，不产生无意义写操作
          setPatrolSetting("patrol_enabled", want ? "true" : "false", "启用后台巡检");
        });
      }
      el.querySelectorAll("[data-patrol-interval]").forEach((b) => {
        b.addEventListener("click", () => {
          const min = parseInt(b.dataset.patrolInterval, 10);
          if (min === _patrolInterval) return;
          setPatrolSetting("patrol_interval_minutes", String(min), "巡检间隔");
        });
      });
      // 活动端点切换：弹出确认（影响所有客户端的 MCP 配置），确认后写 overlay
      const _apSel = $("settings-active-profile");
      if (_apSel) {
        _apSel.addEventListener("change", async () => {
          const key = _apSel.value;
          const label = key ? `设为「${key}」` : "清除活动端点";
          const ok = await confirmModal("切换活动端点", `确认${label}？切换后所有客户端的 MCP 配置将指向新端点。`);
          if (!ok) { renderSettings(); return; }   // 取消则恢复原选中
          runTaskModal("切换活动端点", async () => {
            const res = await runCli(["--set-active-profile", key], label);
            if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
            if (res.code === 0) return { ok: true, message: `已${label}（写入 overlay）` };
            return { ok: false, message: "切换失败", detail: cliFailLines(res) || cliErrDetail(res) };
          }, () => refreshBlocks(["settings", "agents"]));
        });
      }
      // 自动发现开关
      el.querySelectorAll("[data-ad-toggle]").forEach((b) => {
        b.addEventListener("click", () => {
          const want = b.dataset.adToggle === "true";
          if (want === _adEnabled) return;
          runTaskModal("切换自动发现", async () => {
            const res = await runCli(["--set-auto-discover", `enabled=${want}`], `自动发现: ${want ? "开启" : "关闭"}`);
            if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
            if (res.code === 0) return { ok: true, message: `自动发现已${want ? "开启" : "关闭"}（写入 overlay）` };
            return { ok: false, message: "切换失败", detail: cliFailLines(res) || cliErrDetail(res) };
          }, () => refreshBlocks(["settings"]));
        });
      });
      applyScale(currentScale(), false);
      renderAgentsTable(0);
      renderEndpointLibrary();
      loadEndpointCredentials();
      // 重建面板后恢复用户当前所在的子页（否则 loadInternal 重新渲染会跳回「通用」）
      switchSettingsTab(_settingsTab);
    }

    /* 级联第 2 轮（1 个）── */
    /* 每次整页重绘后补一次 i18n（2026-12-03）。
     ## 为什么需要这一步
     各渲染函数用 innerHTML 重建 DOM，会把 data-i18n 元素的**原文**写回。
     只在 loadI18n / changeLanguage 里调 applyI18n 不够 —— 任何一次
     分区重绘（refreshBlocks / renderAll / 切视图）之后，那片区域就又变回中文。
     真机上表现为「切了英文，某些区域还是中文」。
     ## 为什么放这里而不是每个渲染函数里
     放一处，所有路径都覆盖；逐个函数加必然漏。 */
  function renderAll() {
      renderOverview();
      renderEndpointStatus();
      renderAgents();
      renderSkills();
      renderMcp();
      renderChanges();
      renderDshPlugins();
      renderSettings();
      const app = (SNAP && SNAP.app) || {};
      const fv = $("foot-version");
      if (fv) fv.textContent = app.full || "预览模式";
      // 整页重绘后补一次 i18n（2026-12-03）：上面的 render* 都用 innerHTML
      // 重建 DOM，会把 data-i18n 元素的**原文**写回。不补这一步，真机上会
      // 出现「切了英文，某些区域还是中文」—— 只在 loadI18n 里调不够，
      // 任何一次分区重绘之后那片区域就又回去了。
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
    }

    /* 级联第 3 轮（1 个）── */
    /* 应用一份管理快照并整页重绘。
       ## 为什么叫 applySnapshot 而不是 render（2026-12-02 修）
       原名 `render` 与本文件里的 `SMS.render` **域对象**同名。同名后
       IIFE 内的裸 `render(...)` 调用会解析到域对象（Object），
       于是「重新扫描」直接抛：

           TypeError: render is not a function. 'render' is an instance of Object

       改名后语义也更准：它做的是「应用快照」，重绘由 renderAll 负责。 */
    function applySnapshot(data) {
      SNAP = data;
      renderAll();
    }

    /* 级联第 4 轮（1 个）── */
    async function loadManagement() {
      if (!tauriInvoke) { applySnapshot(SAMPLE_MGMT); return true; }
      showSkeleton();
      try {
        /* 首屏快照：给足重试（2026-12-14）。
           ## 为什么这里要 retries
           冷启动时最早的几个 IPC 调用会间歇性丢失。实测同一份产物里
           `--get-setting` 成功、紧邻的 `--management` 却丢，所以单靠「末尾重试一次」
           不够 —— 这个调用本身必须能自愈。10 秒 × 3 次 ≈ 最坏 32 秒，之后要么
           拿到数据，要么给出明确的超时错误，不会停在静默空白。 */
        const mgmt = await runCli(["--management", "--format", "json"], null, { timeoutMs: 10000, retries: 2 });
        if (mgmt && mgmt.code === 0) {
          applySnapshot(JSON.parse(mgmt.stdout));
          clearBanner();
          /* 成功即撤掉引导浮层（用户可能刚装好 CLI 点了重新检测）。 */
          try { hideCliSetup(); } catch (e) { /* 早期调用时函数可能未定义 */ }
          // DSH 插件数据不在主快照里：顺手拉一次徽标计数，避免该项停在写死的 0。
          // 不 await —— 它是次要信息，不该拖慢主快照的呈现；失败只影响徽标本身。
          loadDshNavCount();
          // 约束数据同样不在主快照里：初始化时拉一次，主表「约束」列与设置页
          // Agent 卡片的「约束」行都靠它。不 await —— 次要信息，失败只影响那一行。
          loadRules();
          // 共享约束的审计结果也必须在启动时加载（v0.44.3）。
          // 此前只有手动点「检查同步状态」才会有 SHARED_AUDIT，而「⋯」菜单的
          // 「写入共享约束」判定依赖它 —— 结果菜单里永远没有这一项。
          loadSharedRules().then(() => auditSharedRules());
          return true;
        }
        /* 区分「CLI 未安装」与其它失败（2026-12-08）。
           CLI 缺失是最常见的首启失败，用户需要有引导，而不是技术堆栈。 */
        const why = (mgmt && mgmt.code !== 0) ? String(mgmt.stderr || "") : "";
        if (_looksLikeMissingCli(why) || (!mgmt && _CLI_MISSING)) {
          showCliMissing(why || _CLI_MISSING_MSG);
        } else if (mgmt && mgmt.code !== 0) {
          showBanner("err", "管理快照失败：" + mgmt.stderr);
          showLoadFailure(mgmt.stderr);
        } else {
          showLoadFailure(why || "CLI 未就绪或执行被拦截");
        }
        return false;
      } catch (err) {
        showBanner("err", "工具运行失败（非审计结论）：" + err);
        showLoadFailure(err);
        return false;
      }
    }

    return { renderEndpointStatus, renderOverview, renderDshPlugins,
      switchPage,
      renderSettings,
      renderAll,
      // 原 `render,` 已移除：那个函数改名为 applySnapshot（消除与域对象同名）。
      // 留在这里会让 return 求值时抛 ReferenceError。
      applySnapshot,
      loadManagement,
    };
  })();

  /* ── L2-g agents：IDE/Agent 面板（第⑤步）──
     首页卡片视图与列表视图的切换、卡片事件绑定，以及 renderAgents 分发。

     注：列表视图 `renderHomeListView` 尚依赖 `showAgentDetail`（它又依赖
     4 个写操作），待后续批次一起迁。 */
  const agents = (() => {
    function renderAgents() {
      const agents = _agentsForPanel();
      const visible = agents.filter((a) => a.install_state !== "none");
      $("count-agents").textContent = visible.length;
      const el = $("agents-list");

      const discovered = (SNAP && SNAP.discovered_candidates) || [];
      let discHtml = "";
      if (discovered.length) {
        discHtml = `<div class="agent-notice" role="status">
          <div class="an-body">自动发现 ${discovered.length} 个新客户端（尚未纳入注册表）：${discovered.map((d) => `<span class="tag">${escapeHtml(d.name)}</span>`).join(" ")}
            <div class="an-note">${t("auto.discoverHint")}<code>--add-client &lt;name&gt;</code>。</div>
          </div></div>`;
      }
      if (!visible.length) { el.innerHTML = discHtml + '<div class="empty">' + t("auto.c31dcd2a") + '</div>'; return; }

      // 顶部工具栏：搜索 + 分类筛选 chips（与设置页同名同序）+ 卡片/列表切换
      const typeCount = {};
      visible.forEach((a) => { const k = a.type || "其他"; typeCount[k] = (typeCount[k] || 0) + 1; });
      const typeOrder = ["AI Agent", "AI IDE", "IDE Plugin"];
      const chips = [`<button type="button" class="agent-chip ${homeType()==="all"?"active":""}" data-htype="all"><span data-i18n="filter.all">${t("filter.all")}</span><span class="chip-count">${visible.length}</span></button>`]
        .concat(typeOrder
          .filter((k) => typeCount[k])
          .map((k) => `<button type="button" class="agent-chip ${homeType()===k?"active":""}" data-htype="${escapeHtml(k)}">${escapeHtml(k)}<span class="chip-count">${typeCount[k]}</span></button>`))
        .join("");
      el.innerHTML = discHtml + `<div class="agent-toolbar">
          <input type="text" class="agent-search" id="agent-home-search" placeholder="搜索名称或路径…" data-i18n-placeholder="ph.searchNamePath" aria-label="搜索 IDE / Agent" />
          <span class="view-toggle" role="group" aria-label="视图切换" data-i18n-aria="aria.viewToggle">
            <button type="button" class="seg-btn" data-hview="cards" data-i18n="view.cards">${t("view.cards")}</button>
            <button type="button" class="seg-btn" data-hview="list" data-i18n="view.list">${t("view.list")}</button>
          </span>
        </div>
        <div class="agent-chips">${chips}</div>
        <div id="agent-home-body"></div>
    `;

      const body = $("agent-home-body");
      // 视图切换
      el.querySelectorAll("[data-hview]").forEach((b) => {
        b.classList.toggle("active", b.dataset.hview === homeView());
        b.addEventListener("click", () => {
          setHomeView(b.dataset.hview);
          el.querySelectorAll("[data-hview]").forEach((x) => x.classList.toggle("active", x.dataset.hview === homeView()));
          renderAgents();
        });
      });
      // 分类筛选
      el.querySelectorAll("[data-htype]").forEach((b) => {
        b.addEventListener("click", () => {
          setHomeType(b.dataset.htype);
          renderAgents();
        });
      });
      // 搜索输入
      const searchBox = $("agent-home-search");
      // 列表视图的搜索要防抖（评审「轻微」项）：renderHomeListView 会重建
      // 整张表并重绑监听，每次击键都跑会造成明显卡顿。Skills 页已有 120ms
      // 防抖，这里对齐同一时长 —— 两页行为不一致本身就是缺陷。
      let agentFilterTimer = null;
      searchBox.addEventListener("input", () => {
        const q = searchBox.value.trim().toLowerCase();
        if (homeView() === "list") {
          if (agentFilterTimer) clearTimeout(agentFilterTimer);
          agentFilterTimer = setTimeout(() => renderHomeListView(searchBox.value.trim().toLowerCase()), 120);
          return;
        }
        document.querySelectorAll("#agent-home-body .agent-card").forEach((card) => {
          card.style.display = !q || (card.dataset.search || "").includes(q) ? "" : "none";
        });
        document.querySelectorAll("#agent-home-body .agent-group").forEach((g) => {
          g.style.display = [...g.querySelectorAll(".agent-card")].some((c) => c.style.display !== "none") ? "" : "none";
        });
      });

      if (homeView() === "list") { renderHomeListView(""); return; }
      renderHomeCardsView("");
    
        try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }}

    function bindHomeCardEvents() {
      const body = $("agent-home-body");
      body.querySelectorAll(".ac-path-val").forEach((p) => {
        p.addEventListener("click", () => copyTextToClipboard(p.textContent));
      });
      body.querySelectorAll("[data-toggle]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const row = btn.closest(".ac-path-row");
          if (row) row.classList.toggle("is-expanded");
        });
      });
    }

    function renderHomeCardsView(q) {
      const agents = _agentsForPanel();
      let list = agents.filter((a) => a.install_state !== "none");
      const _hOrder = ["AI Agent", "AI IDE", "IDE Plugin", "其他"];
      list.sort((a, b) => {
        const ka = a.type && _hOrder.indexOf(a.type) !== -1 ? a.type : "其他";
        const kb = b.type && _hOrder.indexOf(b.type) !== -1 ? b.type : "其他";
        const d = _hOrder.indexOf(ka) - _hOrder.indexOf(kb);
        if (d !== 0) return d;
        return (a.name || "").localeCompare(b.name || "");
      });
      if (q) list = list.filter((a) =>
        [a.name, a.type, ...(a.app_paths||[]), ...(a.cli_paths||[]), ...(a.config_paths||[])]
          .join(" ").toLowerCase().includes(q));
      if (homeType() !== "all") list = list.filter((a) => (a.type || "其他") === homeType());
      const body = $("agent-home-body");

      const evRow = (kind, arr, versions) => {
        const paths = arr && arr.length ? arr : [];
        const vers = versions || [];
        const label = { app: "APP", cli: "CLI", config: "CONFIG" }[kind] || kind.toUpperCase();
        const dk = kind === "config" ? "cfg" : kind;
        const rowCls = paths.length ? "" : " is-empty";
        let content;
        if (!paths.length) {
          content = `<span class="ac-path-none" data-i18n="empty.notDetected">${t("empty.notDetected")}</span>`;
        } else {
          const all = paths.join(", ");
          const multi = paths.length > 1;
          const verBadge = (i) => (vers[i] ? `<span class="ac-path-ver" title="版本">${escapeHtml(vers[i])}</span>` : "");
          const pathVal = (p) => `<span class="ac-path-val" title="${escapeHtml(all)}（点击复制）">${escapeHtml(p)}</span>`;
          const collapsed = `<div class="ac-path-collapsed"><div class="ac-path-item">${pathVal(paths[0])}<span class="ac-path-badges">${verBadge(0)}${multi ? `<button type="button" class="ac-path-more" data-toggle aria-label="展开全部路径">+${paths.length - 1}</button>` : ""}</span></div></div>`;
          const expanded = multi
            ? `<div class="ac-path-expanded">${paths.map((p, i) => `<div class="ac-path-item">${pathVal(p)}<span class="ac-path-badges">${verBadge(i)}</span></div>`).join("")}<button type="button" class="ac-path-collapse" data-toggle>${t("auto.5d581564")}</button></div>`
            : "";
          content = `<div class="ac-path-list">${collapsed}${expanded}</div>`;
        }
        return `<div class="ac-path-row${rowCls}"><span class="ac-path-label" data-k="${dk}">${label}</span>${content}</div>`;
      };

      const cardFor = (a, i) => {
        const isConfigOnly = a.install_state === "config_only";
        // --- Skills 行：目录 + 统一目录接入（颜色由实际接入数量驱动）---
        let skillsHtml;
        if (!a.installed) {
          skillsHtml = `<span class="tag" title="${escapeHtml(t("tip.notInstalled"))}">${escapeHtml(t("state.na"))}</span>`;
        } else {
          const sp = [];
          sp.push(a.skills_dir_found
            ? `<span class="tag ok" title="${escapeHtml(t("tip.dirFound"))}">${escapeHtml(t("state.dirFound"))}</span>`
            : `<span class="tag err" title="${escapeHtml(t("tip.noSkillsDir"))}">${escapeHtml(t("state.noDir"))}</span>`);
          const linked = a.skills_enabled_count || 0;
          const total = a.skills_total || 0;
          if (!a.skills_dir_found || total === 0) {
            sp.push(`<span class="tag err" title="${escapeHtml(t("tip.notLinked"))}">${escapeHtml(t("state.notUnified"))}</span>`);
          } else if (linked === total) {
            sp.push(`<span class="tag ok" title="${escapeHtml(t("tip.allUnifiedN", { total }))}">${escapeHtml(t("state.fromUnified", { linked, total }))}</span>`);
          } else if (linked > 0) {
            sp.push(`<span class="tag warn" title="${escapeHtml(t("tip.partUnified"))}">${escapeHtml(t("state.fromUnified", { linked, total }))}</span>`);
            sp.push(`<span class="tag" title="未链接到统一仓库的独立技能">${total - linked} 独立</span>`);
          } else {
            sp.push('<span class="tag err" title="技能目录未链接到统一仓库，为独立目录">' + t("state.notUnified") + '</span>');
          }
          skillsHtml = sp.join("");
        }
        // --- MCP 行：端点数量/状态（颜色由已设置占比驱动）+ 每端点配置情况 ---
        const eps = (SNAP && SNAP.mcp && SNAP.mcp.endpoint_status) || {};
        // 从端点审计记录里取当前客户端的 record（record 名与 agent 名一致）
        const recordFor = (key, name) => {
          const s = eps[key];
          if (!s) return null;
          return (s.records || []).find((r) => r.name === name) || null;
        };
        const attachKeys = (a.mcp_config_path && a.mcp_attach && a.mcp_attach.length) ? a.mcp_attach : [];
        // 计数口径见 _mcpEndpointScope：分母取端点库全集，不是申报列表。
        const scope = _mcpEndpointScope(a);
        let mcpHtml;
        let mcpConfiguredCount = 0;
        let mcpTotal = 0;
        // 明细标签最多显示 1 枚，其余收敛成「+N」（v0.47.0）。
        // 此前一个客户端能同时出现 4 枚标签（计数 + 端点 + 旧通道 + 未纳管），
        // 每枚高度与内边各自决定，整列节奏跳动；明细本来就点得开，不必全铺在行里。
        const DETAIL_MAX = 1;
        const foldDetails = (items) => {
          if (items.length <= DETAIL_MAX) return items.join("");
          const rest = items.length - DETAIL_MAX;
          return items.slice(0, DETAIL_MAX).join("")
            + `<span class="mcp-more" title="另有 ${rest} 枚明细，点击该行查看">+${rest}</span>`;
        };
        if (!a.mcp_config_path) {
          // 没有配置文件不等于不支持：可能是「支持但在应用内手动接入」（如 ima.copilot）。
          // 只有显式判定为无能力时，才说「不支持」。
          mcpHtml = _supportsMcp(a)
            ? `<span class="tag" title="${escapeHtml(t("agent.manualTip"))}">${escapeHtml(t("agent.needsManual"))}</span>`
            : '<span class="tag" title="该客户端不支持 MCP（非故障）">不支持</span>';
        } else if (!scope.denominators.length) {
          mcpHtml = '<span class="tag">' + t("auto.8ddc1207") + '</span>';
        } else {
          const states = scope.denominators.map((k) => {
            const rec = recordFor(k, a.name);
            return { key: k, configured: !!(rec && rec.mcp_configured), rec };
          });
          mcpConfiguredCount = states.filter((s) => s.configured).length;
          mcpTotal = scope.denominators.length;
          const total = mcpTotal;
          const configuredCount = mcpConfiguredCount;
          // 有两种「没配满」：真没挂上，与「挂了但没申报」。后者按旧口径会显示满分，
          // 正是本次要修的问题，因此提示文案要能区分，否则用户仍然不知道该不该管。
          const undeclared = states.filter((s) => s.configured && !scope.declared.includes(s.key)).map((s) => s.key);
          const modeTitle = a.has_explicit_attach
            ? (undeclared.length
              ? `手动指定端点；其中 ${undeclared.join('、')} 已挂载但未申报，建议在「设置」中纳管`
              : "手动指定端点")
            : "自动挂载全部可用端点";
          let countTag;
          if (configuredCount === total) {
            countTag = `<span class="tag ok" title="${modeTitle}，${escapeHtml(t("tip.allEndpointsConfigured"))}">${escapeHtml(t("state.endpointsConfigured", { configured: configuredCount, total }))}</span>`;
          } else if (configuredCount > 0) {
            countTag = `<span class="tag warn" title="${modeTitle}${escapeHtml(t("mcp.partConfiguredSuffix"))}">${escapeHtml(t("state.endpointsConfigured", { configured: configuredCount, total }))}</span>`;
          } else {
            countTag = `<span class="tag err" title="${modeTitle}${escapeHtml(t("mcp.notConfiguredSuffix"))}">${escapeHtml(t("state.endpointsConfigured", { configured: configuredCount, total }))}</span>`;
          }
          const probeStates = (SNAP && SNAP.mcp && SNAP.mcp.endpoint_status) || {};
          const keyTags = states.map(({ key, configured, rec }) => {
            if (configured) {
              // 与总览卡同源同口径：优先用端点探活结果（含失败原因），记录字段仅兜底。
              // 之前这里恒为绿色 tag ok，探活未通过也显示「已设置」，与总览互相矛盾。
              const st = probeStates[key] || null;
              const probe = (st && st.probe) || null;
              const verdict = probe ? probeVerdict(probe) : probeVerdictFromRecord(rec);
              const probeTxt = verdict === "ok" ? "端点探活通过"
                : (verdict === "unknown" ? "端点尚未探活" : "端点探活未通过");
              const probeErr = probe && probe.error ? `：${probe.error}` : "";
              const probeCls = verdict === "ok" ? "ok" : (verdict === "unknown" ? "" : "warn");
              return `<span class="tag ${probeCls}" title="${escapeHtml(t("agent.keyConfiguredTip", { probe: probeTxt }))}${escapeHtml(probeErr)}">${escapeHtml(t("agent.keyConfigured", { key }))}</span>`;
            }
            const reason = rec ? "该端点未在设置中正确配置" : "该端点无此客户端审计记录";
            return `<span class="tag err" title="${reason}">${escapeHtml(key)} 未设置</span>`;
          });
          mcpHtml = countTag + foldDetails(keyTags);
        }
        // --- 其他 MCP 条目（旧通道/未纳管）提示：展示配置里真实存在的额外 MCP 条目 ---
        const mcpCl = (SNAP && SNAP.mcp && SNAP.mcp.clients || []).find((c) => c.name === a.name);
        const inv = (mcpCl && mcpCl.inventory) || [];
        const legN = inv.filter((e) => (e.classification || "unmanaged") === "legacy").length;
        const unmN = inv.filter((e) => (e.classification || "unmanaged") === "unmanaged").length;
        // 旧通道 / 未纳管：只用以计数收敛，不再逐枚铺满（它们本来就是「明细」）。
        const extraTags = [];
        if (legN > 0) extraTags.push(`<button type="button" class="tag warn tag-btn" data-action="show-mcp-class" data-name="${escapeHtml(a.name)}" data-class="legacy" title="点击查看旧通道详情">${legN} 旧通道</button>`);
        /* 重复端点提示（2026-12-04）。
           同一 URL 被两个键名写入配置时，用户在「已挂载」列（端点名）
           与「MCP 条目」列（配置键名）各看到一次，以为「删了又出现」。
           这里直接标出「与 X 重复」，把两个键名的关系摆明。 */
        const dupRow = inv.find((e) => (e.duplicate_of || []).length);
        if (dupRow) {
          const others = (dupRow.duplicate_of || []).join(", ");
          extraTags.push(`<button type="button" class="tag warn tag-btn"
            data-action="show-mcp-class" data-name="${escapeHtml(a.name)}" data-class="${escapeHtml(dupRow.classification || "unmanaged")}"
            title="${escapeHtml(t("mcp.dupTip", { a: dupRow.key, b: others, url: dupRow.duplicate_url || "" }))}">${escapeHtml(t("mcp.dupTag", { n: (dupRow.duplicate_of || []).length }))}</button>`);
        }
        if (unmN > 0) {
          /* 未纳管标签（2026-12-04 用户反馈「删了几次又出现」）。
             ## 真相
             `node_repl` 这类条目的命令在 `ChatGPT.app` 应用包内，被判定为
             **高风险**，`--remove-mcp-entry` 默认**拒绝**删除（需
             `--force-high-risk`）。用户点「清理」看不到效果，以为删不掉。
             ## 现在
             标签上直接标出「含 N 条需强确认」，点开详情能看到具体原因，
             不必先盲点一次清理再猜。 */
          const highUnm = inv.filter((e) => (e.classification || "unmanaged") === "unmanaged"
            && e.high_risk).length;
          const label = highUnm > 0
            ? `${t("mcp.nUnmanaged", { n: unmN })} · ${t("mcp.needForce", { n: highUnm })}`
            : t("mcp.nUnmanaged", { n: unmN });
          extraTags.push(`<button type="button" class="tag tag-btn${highUnm > 0 ? " warn" : ""}" data-action="show-mcp-class" data-name="${escapeHtml(a.name)}" data-class="unmanaged" title="${escapeHtml(t("mcp.unmanagedTip"))}">${escapeHtml(label)}</button>`);
        }
        mcpHtml = `<span class="mcp-items">${mcpHtml}${foldDetails(extraTags)}</span>`;
        const statusChip = a.installed
          ? `<span class="status ok"><span class="sdot"></span>${escapeHtml(t("filter.installed"))}</span>`
          : (isConfigOnly ? `<span class="status warn"><span class="sdot"></span>${escapeHtml(t("state.configOnly"))}</span>` : `<span class="status"><span class="sdot"></span>${escapeHtml(t("filter.notInstalled"))}</span>`);
        const fixable = !!(a.installed && a.fix_supported);
        const linked = a.skills_enabled_count || 0;
        const totalSkills = a.skills_total || 0;
        const needFixSkills = fixable && (a.skills_dir_found && totalSkills > 0 ? linked !== totalSkills : true);
        const needFixMcp = fixable && a.mcp_config_path && mcpTotal > 0 && mcpConfiguredCount < mcpTotal;
        const fixHtml = (needFixSkills || needFixMcp)
          ? `<div class="ac-fixbar">${needFixSkills ? `<button class="ac-fix" type="button" data-action="fix-skills" data-name="${escapeHtml(a.name)}">${ICONS.check}<span>${t("auto.30554db4")}</span></button>` : ""}${needFixMcp ? `<button class="ac-fix" type="button" data-action="fix-mcp" data-name="${escapeHtml(a.name)}">${ICONS.check}<span>${t("auto.b0b64f58")}</span></button>` : ""}</div>`
          : "";
        const cleanupHtml = isConfigOnly
          ? `<div class="ac-fixbar"><button class="ac-fix danger" type="button" data-action="cleanup-config" data-name="${escapeHtml(a.name)}">${ICONS.cross}<span data-i18n="btn.delete">${t("btn.delete")}</span></button></div>`
          : "";
        const hay = [a.name, a.type, ...(a.app_paths||[]), ...(a.cli_paths||[]), ...(a.config_paths||[])].join(" ").toLowerCase();
        return `<article class="agent-card home-card" data-search="${escapeHtml(hay)}"
          style="animation-delay:${Math.min(i * 40, 240)}ms">
          <div class="ac-head">
            <span class="ac-name">${escapeHtml(a.name)}</span>
            <span class="ac-type">${escapeHtml(a.type || "未标注")}</span>
            ${statusChip}
            <button class="kebab" type="button" data-name="${escapeHtml(a.name)}" aria-label="更多操作" aria-haspopup="menu">${ICONS.kebab}</button>
          </div>
          <div class="ac-paths">
            ${evRow("app", a.app_paths, a.app_versions)}${evRow("cli", a.cli_paths, a.cli_versions)}${evRow("config", a.config_paths)}
          </div>
          <div class="ac-meta">
            <div class="ac-meta-row"><span class="k" data-i18n="nav.skills">Skills</span><span class="v">${skillsHtml}</span></div>
            <div class="ac-meta-row"><span class="k" data-i18n="nav.mcp">MCP</span><span class="v">${mcpHtml}</span></div>
          </div>
          ${fixHtml}${cleanupHtml}
        </article>`;
      };

      const grouped = _groupBy(list, (a) => a.type || "其他");
      grouped.sort((a, b) => {
        const o = ["AI Agent", "AI IDE", "IDE Plugin", "其他"];
        return o.indexOf(a[0]) - o.indexOf(b[0]);
      });
      const sections = grouped.map(([type, items]) => {
        const color = _typeColor(type);
        const soft = _hexToRgba(color, 0.10) || "var(--accent-bg)";
        return `<div class="agent-group">
          <div class="agent-group-title" style="--tc:${color}; --tc-soft:${soft}">
            <span class="agt-caret"></span>
            <span class="agt-dot" style="background:${color}"></span>
            <span class="agt-label">${escapeHtml(type)}</span>
            <span class="agt-count">${items.length}</span>
            <span class="agt-rule"></span>
          </div>
          <div class="agent-cards">${items.map((a, i) => cardFor(a, i)).join("")}</div>
        </div>`;
      }).join("");

      body.innerHTML = `<div class="agent-grid">${sections}</div>
        <div class="note" style="margin-top:var(--sp-5)" ><span data-i18n="note.byInstallState">${t("note.byInstallState")}</span><span class="hint-q" role="img" tabindex="0" aria-label="关于主页展示规则" data-tip="分组与设置页注册表分类一致；APP / CLI / CONFIG 各自显示「有 / 无」。点击组标题可折叠，点击路径可复制，点「⋯」或「详情」查看操作。" title="分组与设置页注册表分类一致；APP / CLI / CONFIG 各自显示「有 / 无」。点击组标题可折叠，点击路径可复制，点「⋯」或「详情」查看操作。">?</span></div>`;
      body.querySelectorAll(".agent-group-title").forEach((g) => {
        g.addEventListener("click", () => g.closest(".agent-group").classList.toggle("collapsed"));
      });
      bindHomeCardEvents();
    }

    /* ── Agent 面板的写操作与列表视图（收尾）──
       cleanupConfigFor / fixMcpFor / fixSkillsFor 是「移出管理 / 修复 MCP /
       修复 Skills」三个写操作（都走 runTaskModal + refreshBlocks）；
       showAgentDetail 渲染详情弹框；renderHomeListView 渲染列表视图。 */
    async function cleanupConfigFor(name) {
      const ok = await confirmModal("删除客户端", `将在本机停用 ${name}（不删共享注册表）：删除残留配置与 skills 链接（统一仓库内容不受影响，配置会先备份）。仅适用于「仅配置」状态、无 app/cli 的客户端。继续？`, true, "删除");
      if (!ok) return;
      await runTaskModal(`删除 ${name}`, async () => {
        const res = await runCli(["--cleanup-config", "--client", name]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          const out = stripAnsi(res.stdout || "");
          if (out.includes("已移除") || out.includes("已删除") || out.includes("已清理") || out.includes("已停用")) return { ok: true, message: `${name} 已删除` };
          if (out.includes("unchanged") || out.includes("未找到")) return { ok: true, message: `${name} 已无残留痕迹` };
          return { ok: true, message: `${name} 删除完成` };
        }
        return { ok: false, message: "删除失败", detail: cliErrDetail(res) };
      }, () => refreshBlocks(["agents", "skills", "mainstream"]));
    }

    async function fixMcpFor(name) {
      const adapter = /^(workbuddy|codebuddy)$/i.test(name) ? "workbuddy" : /^(deepseek harness|dsh)$/i.test(name) ? "deepseek-harness" : null;
      console.info("[ops] fix-mcp target=", name, "from:", new Error().stack?.split("\n")[2]?.trim() || "unknown");
      const ok = await confirmModal("修复 MCP 配置", `将对 ${name} 写入统一 Hermes MCP 配置（带备份）。继续？`, false);
      if (!ok) return;
      await runTaskModal(`修复 ${name} 的 MCP`, async () => {
        const res = await runCli(["--fix-mcp", "--client", name]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) return { ok: true, message: `${name} 的 MCP 配置已修复` };
        return { ok: false, message: "MCP 配置修复失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["agents", "mcp"]));
    }

    async function fixSkillsFor(name) {
      console.info("[ops] fix-skills target=", name, "from:", new Error().stack?.split("\n")[2]?.trim() || "unknown");
      const ok = await confirmModal("修复 Skills 链接", `将对 ${name} 的 Skills 目录执行修复：把错误/缺失目录重建为指向统一仓库的链接（原目录会备份）。继续？`, false);
      if (!ok) return;
      await runTaskModal(`修复 ${name} 的 Skills`, async () => {
        const res = await runCli(["--fix-skills", "--client", name]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) return { ok: true, message: `${name} 的 Skills 链接已修复` };
        return { ok: false, message: "Skills 修复失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["agents", "skills"]));
    }

    function showAgentDetail(name) {
      const a = (SNAP && SNAP.agents || []).find((x) => x.name === name);
      if (!a) { showBanner("err", "未找到客户端 " + name); return; }
      const type = a.type || "未分类";
      const isConfigOnly = a.install_state === "config_only";
      const stateChip = a.installed
        ? '<span class="tag ok" data-i18n="filter.installed">已安装</span>'
        : (isConfigOnly ? '<span class="tag warn">仅配置</span>' : '<span class="tag" data-i18n="filter.notInstalled">' + t("filter.notInstalled") + '</span>');
      const skillChip = !a.installed
        ? '<span class="tag" data-i18n="filter.notInstalled">未安装</span>'
        : (a.skills_compliant
          ? `<span class="tag ok" title="已通过软链接/快捷方式链接到统一技能目录">${t("auto.0cfa7d08")}</span>`
          : (a.skills_dir_found
            ? '<span class="tag warn" title="使用客户端各自的独立 Skill 目录，未链接到统一技能目录">独立目录</span>'
            : '<span class="tag err" title="未找到 skills 目录">无目录</span>'));
      const aliases = Array.isArray(a.aliases) ? a.aliases : (a.aliases ? [a.aliases] : []);
      const aliasChips = aliases.length ? aliases.map((x) => `<span class="tag">${escapeHtml(x)}</span>`).join("") : "";

      const pill = (paths, vers) => {
        const arr = (paths && paths.length) ? paths : [];
        const v = vers || [];
        if (!arr.length) return '<span class="ad-none">' + t("state.none") + '</span>';
        return `<div class="ad-pills">${arr.map((p, i) => `<span class="ad-pill" title="${escapeHtml(p)}"><span class="ad-pill-path">${escapeHtml(p)}</span>${v[i] ? `<span class="ad-pill-ver" title="版本">${escapeHtml(v[i])}</span>` : ""}</span>`).join("")}</div>`;
      };
      const textVal = (v) => (v == null || v === "" || (Array.isArray(v) && !v.length))
        ? '<span class="ad-none">' + t("state.none") + '</span>'
        : `<span class="ad-v">${escapeHtml(Array.isArray(v) ? v.join(", ") : v)}</span>`;
      const kv = (k, v) => `<div class="ad-kv"><span class="ad-k">${escapeHtml(k)}</span>${v}</div>`;

      const mcpClient = (SNAP && SNAP.mcp && SNAP.mcp.clients || []).find((c) => c.name === name);
      const inventory = (mcpClient && mcpClient.inventory) || [];
      const legacyCount = inventory.filter((e) => (e.classification || "unmanaged") === "legacy").length;
      const unmanagedCount = inventory.filter((e) => (e.classification || "unmanaged") === "unmanaged").length;
      const canFixMcp = a.fix_supported && !!a.mcp_config_path;
      const invRows = inventory.map((e) => {
        const cls = e.classification || "unmanaged";
        const label = CLASS_TRANSLATE[cls] || cls;
        const color = CLASS_COLOR[cls] || "";
        const loc = e.url || e.command || "";
        const extra = (e.command && e.url) ? e.command : "";
        const delBtn = a.fix_supported
          ? `<button class="ad-clean" type="button" data-action="remove-mcp-entry"
               data-name="${escapeHtml(name)}" data-key="${escapeHtml(e.key)}"
               data-high="${e.high_risk ? "1" : "0"}"
               data-reason="${escapeHtml(e.risk_reason || "")}" data-i18n="btn.delete">${t("btn.delete")}</button>`
          : "";
        return `<div class="ad-entry"><span class="ad-e-key">${escapeHtml(e.key)}</span><span class="tag ${color}">${escapeHtml(label)}</span>${e.high_risk ? `<span class="tag warn" title="${escapeHtml(e.risk_reason || "")}">${t("auto.857716d4")}</span>` : ""}<span class="ad-e-loc" title="${escapeHtml(loc)}">${escapeHtml(loc)}</span>${delBtn}</div>`;
      }).join("") || '<div class="ad-none">无 MCP 条目</div>';

      mountModal(`<div class="modal-backdrop"><div class="modal ad-modal">
        <div class="ad-head">
          <div class="ad-head-top"><span class="ad-type">${escapeHtml(type)}</span>${stateChip}</div>
          <div class="ad-name">${escapeHtml(a.name)}</div>
          <div class="ad-chips">${skillChip}${aliasChips}</div>
        </div>
        <div class="ad-body">
          <div class="ad-section">
            <div class="ad-sec-label">${t("auto.7e156197")}</div>
            ${kv("App Bundle", pill(a.app_paths, a.app_versions))}
            ${kv("CLI 命令", pill(a.cli_paths, a.cli_versions))}
            ${kv("Config", pill(a.config_paths))}
          </div>
          <div class="ad-section">
            <div class="ad-sec-label" data-i18n="nav.skills">Skills</div>
            ${kv("链接形态", textVal(a.skill_link_form === "n/a" ? "无" : linkFormText(a.skill_link_form)))}
            ${kv("目录", pill(a.skills_paths))}
            ${kv("展开路径", pill(a.expanded_paths))}
          </div>
          <div class="ad-section">
            <div class="ad-sec-label">${t("auto.6f0b5353")}</div>
            ${kv("配置路径", textVal(a.mcp_config_path))}
            ${kv("挂载端点", textVal(a.mcp_attach))}
            <div class="ad-kv"><span class="ad-k">${t("auto.4e5f90ff")}</span><div class="ad-entries">${invRows}</div></div>
            ${a.fix_supported ? `<div class="ad-cleanbar">${legacyCount > 0 || unmanagedCount > 0 ? `<span class="ad-clean-note">${legacyCount > 0 ? `${legacyCount} 个旧通道` : ""}${legacyCount > 0 && unmanagedCount > 0 ? "，" : ""}${unmanagedCount > 0 ? escapeHtml(t("mcp.nUnmanaged", { n: unmanagedCount })) : ""}</span>` : ""}${legacyCount > 0 ? `<button class="ad-clean-btn" type="button" data-action="clean-legacy" data-name="${escapeHtml(name)}">${t("auto.6654580f")}</button>` : ""}${unmanagedCount > 0 ? `<button class="ad-clean-btn" type="button" data-action="remove-mcp-class" data-name="${escapeHtml(name)}" data-class="unmanaged">${t("auto.becd75cc")}</button>` : ""}<button class="ad-clean-btn" type="button" data-action="show-config-backups" data-name="${escapeHtml(name)}">${t("auto.89694108")}</button></div>` : ""}
          </div>
        </div>
        <div class="ad-foot"><button class="btn-soft" id="ad-edit-paths" title="本机路径与默认值不同时，在这里修正">${t("auto.8bdc444e")}</button>${isConfigOnly
          ? `<button class="btn-soft danger" id="ad-cleanup-config">${t("auto.adc7ed8e")}</button>`
          : (a.fix_supported
            ? `<button class="btn-soft" id="ad-fix-skills">${t("auto.30554db4")}</button>${canFixMcp ? `<button class="btn-soft" id="ad-fix-mcp">${t("auto.b0b64f58")}</button>` : ""}`
            : "")}<button class="btn-cancel close-push" id="ad-close" data-i18n="btn.close">${t("btn.close")}</button></div>
      </div></div>`);
      $("ad-close").onclick = closeModal;
      if ($("ad-edit-paths")) $("ad-edit-paths").onclick = () => openToolPathEditor(name);
      if (isConfigOnly) {
        $("ad-cleanup-config").onclick = () => { closeModal(); cleanupConfigFor(name); };
      } else if (a.fix_supported) {
        $("ad-fix-skills").onclick = () => { closeModal(); fixSkillsFor(name); };
        if (canFixMcp) $("ad-fix-mcp").onclick = () => { closeModal(); fixMcpFor(name); };
      }
    }

    function renderHomeListView(q) {
      const agents = _agentsForPanel();
      let list = agents.filter((a) => a.install_state !== "none");
      const _hOrder = ["AI Agent", "AI IDE", "IDE Plugin", "其他"];
      list.sort((a, b) => {
        const ka = a.type && _hOrder.indexOf(a.type) !== -1 ? a.type : "其他";
        const kb = b.type && _hOrder.indexOf(b.type) !== -1 ? b.type : "其他";
        const d = _hOrder.indexOf(ka) - _hOrder.indexOf(kb);
        if (d !== 0) return d;
        return (a.name || "").localeCompare(b.name || "");
      });
      if (q) list = list.filter((a) =>
        [a.name, a.type, ...(a.app_paths||[]), ...(a.cli_paths||[]), ...(a.config_paths||[])]
          .join(" ").toLowerCase().includes(q));
      if (homeType() !== "all") list = list.filter((a) => (a.type || "其他") === homeType());
      const body = $("agent-home-body");

      const cell = (kind, arr, name) => {
        const n = (arr && arr.length) ? arr.length : 0;
        // 0 值走 .dim（虚线 + 透明底）：此前 0 与 1 几乎同款，逐行读数字才知道有没有
        const cls = "al-metric" + (n ? " hit" : " dim") + " al-metric-btn" + (kind === "mcp" ? " mcp" : "");
        return `<button type="button" class="${cls}" data-popkind="${kind}" data-name="${escapeHtml(name)}" title="${n ? t("tip.clickDetail") : t("tip.noPaths")}">${n}</button>`;
      };
      const rows = list.map((a) => {
        const dot = dotFor(a.installed, a.install_state);
        const isConfigOnly = a.install_state === "config_only";
        // 安装 / 技能目录两列统一为**图标徽标**（.al-ico），与 APP/CLI/CONFIG 的数字徽标同量级。
    // 为什么不用文字（2026-10-14 用户反馈「绿色胶囊里的文字显得也比较突兀」）：
    //   ① 这两列在多数行上取值相同（"已安装"、"链接统一目录"），同一串中文逐行重复很抢眼；
    //   ② 同行其它列都是紧凑徽标（数字 / 短标签 "2/2"），长文字让这两列成了整行最重的元素。
    //   ③ 图标能一眼扫完，文字需要逐行读。
    // 语义不丢：每个徽标都有 title，并配 .sr-only 文本（WCAG 1.4.1 不以图形单独传达信息）。
    const statusText = a.installed ? "已安装" : (isConfigOnly ? "仅配置" : "未安装");
    const statusCls = a.installed ? "ok" : (isConfigOnly ? "warn" : "err");
    const statusIco = a.installed ? ICONS.check : (isConfigOnly ? ICONS.warn : ICONS.cross);
    const statusCell = `<button type="button" class="al-ico ${statusCls}" data-popkind="install" data-name="${escapeHtml(a.name)}" title="${t('tip.clickInstallEvidence')}" aria-label="${statusText}，点击查看安装证据">${statusIco}</button>`;
    // 技能目录：链接统一目录=link(ok) / 独立目录=folder(warn) / 无目录=cross(err) / 不适用=minus(中性)
    // 用三元 + 数组解构，**刻意不写 if/else 链**：本仓库测试用「换行 + 单个右花括号 + 换行」
    // 定位函数结尾（tests/test_dashboard_agents_panel.py::_fn），而 if/else 的收尾右花括号
    // 恰好会顶格出现在行首，被误判成函数结束 → 抽取出的脚本被截断、node 报
    // "Unexpected end of input"（实测踩过）。此处注释也刻意不含裸花括号字符。
    const [skillsText, skillsCls, skillsIco] = !a.installed
      ? ["技能目录不适用（客户端未安装）", "", ICONS.minus]
      : (!a.skills_dir_found
        ? ["未找到该客户端的 skills 目录", "err", ICONS.cross]
        : (a.skills_compliant
          ? [`已通过软链接/快捷方式链接到统一技能目录（${linkFormText(a.skill_link_form)}）`, "ok", ICONS.link]
          : ["使用客户端各自的独立 Skill 目录，未链接到统一技能目录", "warn", ICONS.folder]));
    const skillsCell = `<button type="button" class="al-ico ${skillsCls}" data-popkind="skills" data-name="${escapeHtml(a.name)}" title="${t('tip.clickSkillsDir')}" aria-label="${escapeHtml(skillsText)}，点击查看技能目录">${skillsIco}</button>`;
        // MCP 列与卡片页同口径（见 _mcpEndpointScope）：分母 = 端点库全集。
        // 旧实现用 mcp_attach 申报数当分母，Codex 申报 1 个而实际挂了 2 个时
        // 会显示绿色 1/1，把「漏申报」伪装成「全配好了」（2026-11-22 用户实测）。
        const eps = (SNAP && SNAP.mcp && SNAP.mcp.endpoint_status) || {};
        const scope = _mcpEndpointScope(a);
        const mcpTotal = scope.denominators.length;
        const mcpConfigured = scope.denominators.filter((k) => {
          const s = eps[k];
          const rec = s && (s.records || []).find((r) => r.name === a.name);
          return !!(rec && rec.mcp_configured);
        }).length;
        let mcpCell;
        if (!a.mcp_config_path) {
          // 同卡片口径：无配置文件 ≠ 不支持，先按能力判定再决定文案。
          mcpCell = _supportsMcp(a)
            ? '<span class="tag" title="该客户端支持 MCP，但没有可被本工具写入的配置文件，需在应用内手动添加">手动</span>'
            : '<span class="tag tag-none" title="该客户端不支持 MCP（非故障）">·</span>';
        } else if (!mcpTotal) {
          mcpCell = '<span class="tag" title="端点库中没有可用端点">0</span>';
        } else if (mcpConfigured === mcpTotal) {
          mcpCell = `<button type="button" class="tag tag-btn ok" data-popkind="mcp" data-name="${escapeHtml(a.name)}" title="${t('tip.clickEndpointDetail')}">${mcpConfigured}/${mcpTotal}</button>`;
        } else if (mcpConfigured > 0) {
          mcpCell = `<button type="button" class="tag tag-btn warn" data-popkind="mcp" data-name="${escapeHtml(a.name)}" title="${t('tip.partEndpointsConfigured')}">${mcpConfigured}/${mcpTotal}</button>`;
        } else {
          mcpCell = `<button type="button" class="tag tag-btn err" data-popkind="mcp" data-name="${escapeHtml(a.name)}" title="${t('tip.endpointsNotConfigured')}">${mcpConfigured}/${mcpTotal}</button>`;
        }
        // 约束文件（v0.37.9）：从 --list-rules 的结果里按客户端名匹配。
        // 合并进主表而不是单独一块——它就是「这个客户端配了什么」的又一行。
        // typeof 防御：渲染函数会被测试单独抽出执行，那时全局状态可能不存在。
        const rulesRow = ((typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || [])
          .find((r) => r.name === a.name);
        const rulesPaths = (rulesRow && rulesRow.paths) || [];
        let rulesCell;
        if (!rulesPaths.length) {
          // 无约定用中点占位（v0.39.7）：此前「无约定 / 未配置 / 1/1」三种形态并列，
          // 横向扫视没有节奏。统一成「N/M」后可一眼对齐，无约定与不支持共用同一种占位符。
          rulesCell = '<span class="tag tag-none" title="该客户端没有官方约定的用户级约束文件">·</span>';
        } else {
          const hit = rulesPaths.filter((x) => x.exists).length;
          const total = rulesPaths.length;
          // 至少有一个可新建的路径（文件缺失但可写）→ 可修复。
          const pathsCreatable = rulesPaths.some((x) => x.creatable || (!x.exists && x.kind !== "dir"));
          const tip = rulesPaths.map((x) => `${x.path}${x.exists ? "" : "（未配置）"}`).join("；");
          // 颜色语义（v0.40.5 用户要求）：
          //   无色（中性）= 没有约束文件
          //   黄（warn）  = 有文件，但里面没有设置好的共享约束内容
          //   绿（ok）    = 有文件，且已包含共享约束内容
          // 共享内容为空（没配置）时退回旧口径：有文件即算就绪。
          const sharedRow = ((typeof SHARED_AUDIT !== "undefined" && SHARED_AUDIT && SHARED_AUDIT.rows) || [])
            .find((r) => r.name === a.name);
          const hasSharedContent = typeof SHARED_RULES !== "undefined"
            && !!(SHARED_RULES && (SHARED_RULES.content || "").trim());
          let ruleCls;
          const sharedOk = sharedRow && sharedRow.enabled !== false
            && (sharedRow.state === "current" || sharedRow.state === "covered");   // v0.43.0：语义一致也算达标
          // v0.46.7：有共享内容可写、却一个文件都没有（如 DSH 的 ~/.dsh/AGENTS.md），
          // 也是「待修复」——它和「文件在但没写」一样，都能用「写入共享约束」修好。
          // 此前 hit===0 一律中性，用户看不出这个 Agent 还没拿到共享约束。
          if (sharedOk) {
            ruleCls = "ok";
          } else if (!hasSharedContent || !(sharedRow && sharedRow.enabled !== false)) {
            // 共享内容为空 / 该 Agent 已关闭同步：退回旧口径，有文件即算就绪。
            ruleCls = hit > 0 ? "ok" : "";
          } else if (hit === 0 && pathsCreatable) {
            ruleCls = "warn";
          } else if (hit === 0) {
            ruleCls = "";
          } else {
            ruleCls = "warn";
          }
          const ruleText = `${hit}/${total}`;
          // 单路径直接开只读预览；多路径（WorkBuddy 两个）先就地列出，再点进去看内容。
          // 两条路径都走 data-action：`view-rules` 是「打开预览」的唯一入口，多路径时
          // 由 openRulesModal 前的 pop 层先列出（delegation_contract 要求可识别按钮带 data-action）。
          const ruleAttrs = total > 1
            ? ` data-action="list-rules" data-client="${escapeHtml(a.name)}"`
            : ` data-action="view-rules" data-client="${escapeHtml(a.name)}" data-index="0"`;
          const sharedL = (typeof SHARED_AUDIT !== "undefined" && SHARED_AUDIT && SHARED_AUDIT.rows || [])
            .find((r) => r.name === a.name);
          const hasShared = typeof SHARED_RULES !== "undefined"
            && !!(SHARED_RULES && (SHARED_RULES.content || "").trim());
          // 共享块状态**只用数字标签的颜色**表达（v0.45.2）。
          //
          // 用户：「不需要额外的『已写入』『未写入』的框，只需要前面的数字中的颜色就可以
          // 展示了。多文字完全是多此一举」——此前同一个状态被表达了两次：N/M 的颜色
          // + 一枚文字徽标。颜色已经能一眼读出（绿=已含 / 黄=未含 / 中性=没文件），
          // 文字徽标纯属重复，还把约束列撑宽。
          // 具体差在哪仍可读到：并进数字标签的 title（悬停可见）。
          const SHARED_HINT = {
            current: "共享约束已写入",
            covered: "文件里已有同义内容（语义一致）",
            stale: "共享内容改过，这个文件还是旧版；点「⋯」→ 写入共享约束",
            absent: "文件里没有共享块；点「⋯」→ 写入共享约束",
            missing: "约束文件还不存在；点「⋯」→ 写入共享约束 会新建该文件并写入",
          };
          const sharedHint = (sharedL && sharedL.enabled !== false && hasShared)
            ? (SHARED_HINT[sharedL.state] || "") : "";
          const fullTip = sharedHint ? `${tip}｜${sharedHint}` : tip;
          rulesCell = `<button type="button" class="tag tag-btn ${ruleCls}"${ruleAttrs} title="${escapeHtml(fullTip)}" aria-label="${t("aria.rulesFile", { ratio: ruleText })}">${ruleText}</button>`;
        }
        // 整行可点（v0.39.7）：行本身成为「看详情」的主入口，不再要求瞄准右上角按钮。
        // 行内按钮（计数徽标 / 约束 / MCP）自己 stopPropagation，互不抢事件。
        return `<tr data-row-open="${escapeHtml(a.name)}" tabindex="0" role="button"
            aria-label="${escapeHtml(a.name)} 详情">
          <td><span class="dot ${dot}" aria-hidden="true"></span> <span class="sr-only">${escapeHtml(statusText)}</span> <span class="al-name">${escapeHtml(a.name)}</span></td>
          <td class="al-type-cell"><span class="al-type">${escapeHtml(a.type || "其他")}</span></td>
          <td>${statusCell}</td>
          <td>${cell("app", a.app_paths, a.name)}</td>
          <td>${cell("cli", a.cli_paths, a.name)}</td>
          <td>${cell("config", a.config_paths, a.name)}</td>
          <td>${skillsCell}</td>
          <td>${rulesCell}</td>
          <td>${mcpCell}</td>
          <td class="al-ops al-op-cell"><button class="kebab" type="button" data-name="${escapeHtml(a.name)}" aria-label="操作菜单（${escapeHtml(a.name)}）" aria-haspopup="menu" title="操作">${ICONS.kebab}</button></td>
        </tr>`;
      }).join("");

      body.innerHTML = `<div class="agent-list-wrap">
          <div class="agent-list-count">${escapeHtml(t("agent.listCount", { n: list.length, cat: homeType() === "all" ? t("filter.all") : homeType() }))}</div>
          <div class="table-scroll"><table class="agent-list-table">
            <thead><tr><th>${escapeHtml(t("agent.colName"))}</th><th>${escapeHtml(t("agent.colType"))}</th><th data-help="${escapeHtml(t('help.installCol'))}">${escapeHtml(t("btn.install"))}<span class="th-help" aria-hidden="true">${ICONS.help}</span></th><th>APP</th><th>CLI</th><th>CONFIG</th><th data-help="${escapeHtml(t('help.linkCol'))}">${escapeHtml(t("agent.colSkillsDir"))}<span class="th-help" aria-hidden="true">${ICONS.help}</span></th><th data-help="${escapeHtml(t('help.rulesCol'))}">${escapeHtml(t("agent.colRules"))}<span class="th-help" aria-hidden="true">${ICONS.help}</span></th><th data-help="${escapeHtml(t('help.mcpCol'))}">${escapeHtml(t("nav.mcp"))}<span class="th-help" aria-hidden="true">${ICONS.help}</span></th><th class="al-op-cell">${escapeHtml(t("agent.colOps"))}</th></tr></thead>
            <tbody>${rows || '<tr><td colspan="10" class="path-none">${escapeHtml(t("agent.noMatch"))}</td></tr>'}</tbody>
          </table></div>
        </div>`;
      body.querySelectorAll("[data-open]").forEach((b) => {
        b.addEventListener("click", (e) => { e.stopPropagation(); showAgentDetail(b.dataset.open); });
      });
      // 整行可点：点行内按钮时不触发（那些按钮已 stopPropagation 或由委托处理）
      body.querySelectorAll("tr[data-row-open]").forEach((tr) => {
        const open = () => showAgentDetail(tr.dataset.rowOpen);
        tr.addEventListener("click", (e) => {
          if (e.target.closest("button, .kebab")) return;   // 行内控件优先
          open();
        });
        tr.addEventListener("keydown", (e) => {
          if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(); }
        });
      });
      body.querySelectorAll("[data-popkind]").forEach((b) => {
        b.addEventListener("click", (e) => { e.stopPropagation(); togglePathPop(b); });
      });
      // 表头说明气泡：hover / 键盘 focus 都出，移开即隐（自绘，不依赖原生 title）
      body.querySelectorAll("th[data-help]").forEach((th) => {
        th.tabIndex = 0;                       // 键盘可达：能 focus 才能读到说明
        th.addEventListener("mouseenter", () => showThTip(th));
        th.addEventListener("mouseleave", hideThTip);
        th.addEventListener("focus", () => showThTip(th));
        th.addEventListener("blur", hideThTip);
      });
    }

    /* ── 端点凭据渲染 + 约束摘要（收尾）── */
    function renderEndpointCredentials(reports) {
      const body = $("endpoint-cred-body");
      if (!body) return;
      if (!reports.length) { body.innerHTML = '<div class="empty">' + t("auto.8ddc1207") + '<div class="empty-cta">' + t("auto.15561637") + '</div></div>'; return; }
      const rows = reports.map((r) => {
        const canStoreSource = r.mode === "keychain" || r.mode === "file";
        const stateBadge = !r.configured ? '<span class="cred-status warn" data-i18n="state.unconfigured">未配置</span>'
          : r.available ? '<span class="cred-status ok">可用</span>'
          : '<span class="cred-status err">取不到</span>';
        // 空来源占位用 "-"（规范禁止 em-dash，见 DESIGN.md §0 质量规则）
        const source = r.source ? `<code class="mono">${escapeHtml(r.source)}</code>` : '<span class="faint">-</span>';
        return `<tr>
          <td class="mono">${escapeHtml(r.endpoint_key)}</td>
          <td>${escapeHtml(AUTH_MODES[r.mode] ? AUTH_MODES[r.mode].label : r.mode)}</td>
          <td>${source}</td>
          <td>${stateBadge}${r.masked ? ` <code class="mono">${escapeHtml(r.masked)}</code>` : ""}</td>
          <td>
            <button class="ghost sm" data-action="check-credential" data-key="${escapeHtml(r.endpoint_key)}">${t("auto.b3ff0c73")}</button>
            ${canStoreSource ? `<button class="ghost sm" data-action="store-credential" data-key="${escapeHtml(r.endpoint_key)}">${t("auto.5fd96211")}</button>` : ""}
          </td>
        </tr>`;
      }).join("");
      body.innerHTML = `<div class="table-scroll"><table><thead><tr><th>${t("auto.d7449fa1")}</th><th>${t("auto.e9492d44")}</th><th>${t("auto.c63f79e6")}</th><th data-i18n="set.status">${t("dsh.colState")}</th><th style="width:132px">${t("skill.colOps")}</th></tr></thead><tbody>${rows}</tbody></table></div>`;
    }

    function _agentRulesSummary(tool) {
      const rows = (typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || [];
      const row = rows.find((r) => r.name === tool.name);
      const paths = (row && row.paths) || [];
      if (!paths.length) return "";
      const hit = paths.filter((p) => p.exists).length;
      const total = paths.length;
      const cls = hit === total ? "ok" : (hit > 0 ? "warn" : "");
      const tip = paths.map((p) => `${p.path}${p.exists ? "" : "（未配置）"}`).join("；");
      // 每个路径一枚 `.ac-path-val` 胶囊（与 APP/CLI/CONFIG 同款），点击打开只读预览；
      // 状态徽标贴在第一行右侧（`.ac-path-badges`，与 Skills 行同一位置）。
      const items = paths.map((p, idx) => {
        // 共享约束块状态（v0.40.3）：用户要求「从约束对应的框里能看出到底有没有加上
      // 我要求的那部分约束」。有审计结果时，把共享块的四态并进同一枚徽标。
      const shared = (typeof SHARED_AUDIT !== "undefined" && SHARED_AUDIT && SHARED_AUDIT.rows || [])
        .find((r) => r.name === tool.name);
      const sharedOn = shared ? shared.enabled !== false : true;
      const sharedState = shared && sharedOn ? shared.state : "";
      // 共享块状态只用 N/M 的颜色表达（v0.45.2，与主表一致）。
      // 此前同一状态被表达两次：颜色 + 一枚文字徽标，用户明确说「多文字完全是多此一举」。
      // 细节并进 title：悬停 N/M 就能看到差在哪里、下一步做什么。
      const sharedTip = {
        current: "已包含当前共享约束",
        covered: "文件里已有同义内容（语义一致）",
        stale: "共享内容改过，这里还是旧版；可用「写入共享约束」更新",
        absent: "文件里没有共享块；可用「写入共享约束」写入",
        missing: "约束文件还不存在",
      }[sharedState] || "";
      const fullTip = sharedTip ? `${tip}｜${sharedTip}` : tip;
      const badge = idx === 0
          ? `<span class="ac-path-badges">
              <span class="tag ${cls}" title="${escapeHtml(fullTip)}">${hit}/${total}</span>
            </span>`
          : "";
        return `<div class="ac-path-item">
          <button type="button" class="ac-path-val rules-path-btn" data-action="view-rules"
            data-client="${escapeHtml(tool.name)}" data-index="${idx}"
            title="预览 ${escapeHtml(p.path)}">${escapeHtml(_shortPath(p.path))}</button>${badge}
        </div>`;
      }).join("");
      return items;
    }

    /* ── 第 4 轮：Agent 设置与表格（2 个）── */
    function openAgentSettings(name) {
      const tools = (SNAP && SNAP.mainstream_tools) || [];
      const t = tools.find((x) => x.name === name);
      if (!t) { showBanner("err", "未找到 Agent: " + name); return; }

      const appBundles = [...(t.app_bundles || [])];
      const commands = [...(t.commands || [])];
      const configPaths = [...(t.config_paths || [])];
      const skillsPath = (t.skills_paths || [])[0] || "";
      const mcpConfigPath = t.config_path || "";
      const scanDir = t.scan_dir || "";
      // v0.39.1 用户反馈：这个编辑弹框里没有「约束文件」字段（只有 APP/CLI/CONFIG/目录），
      // 规则路径改不了。补成与其它路径同构的多值字段。
      const rulesPaths = [...(t.rules_paths || [])];

      // kind: "file" / "dir" / "exec"（命令名，选可执行文件后取文件名）
      function renderPathFields(id, arr, placeholder, kind) {
        const browse = kind
          ? `<button class="ghost sm pf-browse" data-kind="${kind}" title="${kind === "exec" ? "选择可执行文件" : "从本机选择"}">${t("auto.ef23ea67")}</button>`
          : "";
        // 空数组也要渲染一行空输入：此前只剩一个「+ 添加路径」，整块看起来像漏了字段
        const rows = arr.length ? arr : [""];
        return rows.map((v, i) => `<div class="path-field-row" data-idx="${i}">
          <input type="text" class="pf-${id}" value="${escapeHtml(v)}" placeholder="${placeholder}" />
          ${browse}
          <button class="ghost sm pf-rm" data-idx="${i}" title="移除这一行">×</button>
        </div>`).join("") + `<button class="path-field-add pf-add" data-pf="${id}" data-placeholder="${placeholder}" data-kind="${kind || ""}">${t("auto.f2aa0f17")}</button>`;
      }

      mountModal(`<div class="modal-backdrop"><div class="modal modal-form modal-md">
        <div class="form-title">${escapeHtml(name)} · 设置</div>
        <div class="form-sub">类型：${escapeHtml(t.type || "")}</div>

        <div class="agent-settings-section">
          <h4>${t("auto.1a2a5fa8")}</h4>
          <div class="agent-settings-hint">${t("auto.a351ff89")}</div>
          <div id="as-app">${renderPathFields("app", appBundles, "/Applications/App.app", "file")}</div>
        </div>

        <div class="agent-settings-section">
          <h4>${t("auto.aa3a33fe")}</h4>
          <div class="agent-settings-hint">${t("auto.b2dfa88c")}</div>
          <div id="as-cli">${renderPathFields("cli", commands, "command-name", "exec")}</div>
        </div>

        <div class="agent-settings-section">
          <h4>${t("auto.c876a725")}</h4>
          <div class="agent-settings-hint">${t("auto.2ec39f9e")}</div>
          <div id="as-cfg">${renderPathFields("cfg", configPaths, "~/.app/mcp.json", "file")}</div>
        </div>

        <div class="agent-settings-section">
          <h4>${t("auto.0f8d727b")}</h4>
          <div class="agent-settings-hint">${t("auto.9fb65b37")}</div>
          <div id="as-rules">${renderPathFields("rules", rulesPaths, "~/.app/RULES.md", "file")}</div>
        </div>

        <div class="agent-settings-section">
          <h4>${t("auto.2e186f04")}</h4>
          <div class="form-field"><label>${t("auto.e265c5d5")}</label>
            <div class="path-field-row">
              <input type="text" id="as-skills" value="${escapeHtml(skillsPath)}" placeholder="~/.app/skills" />
              <button class="ghost sm" id="as-skills-pick" data-kind="dir">${t("auto.ef23ea67")}</button>
            </div>
          </div>
          <div class="form-field"><label>${t("auto.2f62f368")}</label>
            <div class="path-field-row">
              <input type="text" id="as-mcp-cfg" value="${escapeHtml(mcpConfigPath)}" placeholder="~/.app/mcp.json" />
              <button class="ghost sm" id="as-mcp-cfg-pick" data-kind="file">${t("auto.ef23ea67")}</button>
            </div>
          </div>
          <div class="form-field"><label>${t("auto.26029978")}</label>
            <div class="path-field-row">
              <input type="text" id="as-scan" value="${escapeHtml(scanDir)}" placeholder="~/.config/app/skills" />
              <button class="ghost sm" id="as-scan-pick" data-kind="dir">${t("auto.ef23ea67")}</button>
            </div>
          </div>
        </div>

        <div class="form-actions">
          <button class="btn-cancel" id="as-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="btn-save" id="as-save" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div></div>`);

      const bindPf = (pfId) => {
        const container = document.getElementById("as-" + pfId);
        if (!container) return;
        container.querySelectorAll(".pf-rm").forEach(btn => {
          btn.onclick = () => btn.closest(".path-field-row").remove();
        });
        const wireBrowse = (scope) => {
          scope.querySelectorAll(".pf-browse").forEach(btn => {
            btn.onclick = async () => {
              const kind = btn.dataset.kind || "file";
              const input = btn.previousElementSibling;
              let picked = await pickPath(kind === "exec" ? "file" : kind, input && input.value);
              if (!picked) return;
              // 命令名只存 basename：detect_installation 用 shutil.which 查 PATH，
              // 塞完整路径会让「命令是否存在」的判定与用户预期不一致。
              if (kind === "exec") picked = picked.split(/[\\/]/).pop();
              input.value = picked;
            };
          });
        };
        wireBrowse(container);
        container.querySelectorAll(".pf-add").forEach(btn => {
          btn.onclick = () => {
            const pf = btn.dataset.pf;
            const ph = btn.dataset.placeholder;
            const kind = btn.dataset.kind || "";
            const row = document.createElement("div");
            row.className = "path-field-row";
            row.innerHTML = `<input type="text" class="pf-${pf}" placeholder="${ph}" />`
              + (kind ? `<button class="ghost sm pf-browse" data-kind="${kind}">${t("auto.ef23ea67")}</button>` : "")
              + `<button class="ghost sm pf-rm">×</button>`;
            row.querySelector(".pf-rm").onclick = () => row.remove();
            wireBrowse(row);
            btn.before(row);
          };
        });
      };
      bindPf("app");
      bindPf("cli");
      bindPf("cfg");
      bindPf("rules");

      [["as-skills-pick", "as-skills"], ["as-mcp-cfg-pick", "as-mcp-cfg"], ["as-scan-pick", "as-scan"]]
        .forEach(([btnId, inputId]) => {
          const btn = $(btnId);
          if (!btn) return;
          btn.onclick = async () => {
            const picked = await pickPath(btn.dataset.kind || "file", ($(inputId) || {}).value);
            if (picked) $(inputId).value = picked;
          };
        });

      $("as-cancel").onclick = closeModal;
      $("as-save").onclick = async () => {
        const collect = (pfId) => {
          const inputs = document.querySelectorAll(".pf-" + pfId);
          return Array.from(inputs).map(el => el.value.trim()).filter(Boolean);
        };
        const newApp = collect("app");
        const newCli = collect("cli");
        const newCfg = collect("cfg");
        const newSkills = $("as-skills").value.trim();
        const newMcpCfg = $("as-mcp-cfg").value.trim();
        const newScan = $("as-scan").value.trim();

        const args = ["--update-client", name];
        if (newApp.length) args.push("--app-bundles", newApp.join(","));
        if (newCli.length) args.push("--commands", newCli.join(","));
        if (newCfg.length) args.push("--config-paths", newCfg.join(","));
        if (newSkills) args.push("--skills-path", newSkills);
        if (newMcpCfg) args.push("--mcp-config-path", newMcpCfg);
        if (newScan) args.push("--scan-dir", newScan);

        const res = await runCli(args);
        if (!(res && res.code === 0)) {
          closeModal();
          showBanner("err", (res && res.stderr) || "更新失败");
          return;
        }
        // 约束文件走路径覆盖层（--set-tool-path），与「编辑路径」弹框同一条通道：
        // 注册表里的 rules_paths 是厂商默认值，--update-client 写的是 discovered_tools，
        // 两者不是同一份数据。清空则清除覆盖、回落到默认值。
        const newRules = collect("rules");
        const rulesChanged = newRules.join("\n") !== rulesPaths.join("\n");
        if (rulesChanged) {
          const rArgs = newRules.length
            ? ["--set-tool-path", name, "rules_paths", newRules.join("\n"), "--format", "json"]
            : ["--reset-tool-path", name, "rules_paths", "--format", "json"];
          const rres = await runCli(rArgs);
          let x = null;
          try { x = JSON.parse(stripAnsi((rres && rres.stdout) || "{}")); } catch (e) { x = null; }
          if (!x || !x.ok) {
            closeModal();
            showBanner("err", "约束文件保存失败：" + ((x && x.reason) || cliErrDetail(rres)));
            return;
          }
        }
        closeModal();
        showBanner("ok", name + " 配置已更新");
        refreshBlocks(["agents", "mainstream"]);
      };
    }

    function renderAgentsTable(page) {
      const el = $("settings-agents-table");
      if (!el) return;
      // 约束数据按需加载：用户可能直接进设置页 → IDE/Agent tab，从没走过
      // 主页的 switchPage("agents")。没数据时卡片里不会出现「约束」行（静默缺失），
      // 所以在这里补一次；失败有 RULES_ERROR 兜底，不会反复重试。
      if (typeof RULES_DATA !== "undefined" && !RULES_DATA && !RULES_ERROR
          && typeof loadRules === "function") {
        loadRules();
      }
      _agentsPage = page;
      const tools = (SNAP && SNAP.mainstream_tools) || [];
      const grouped = _groupBy(tools, t => t.type || "Other");

      // 顶部工具栏：搜索 + 视图切换（卡片 / 列表）
      el.innerHTML = `<div class="agent-toolbar">
          <input type="text" class="agent-search" id="agent-search" placeholder="搜索名称或路径…" data-i18n-placeholder="ph.searchNamePath" />
          <span class="view-toggle" role="group" aria-label="视图切换" data-i18n-aria="aria.viewToggle">
            <button type="button" class="seg-btn" data-aview="cards" data-i18n="view.cards">${t("view.cards")}</button>
            <button type="button" class="seg-btn" data-aview="list" data-i18n="view.list">${t("view.list")}</button>
          </span>
        </div>
        <div id="agent-view-body"></div>`;

      const body = $("agent-view-body");
      const bindToggle = () => {
        const sc = el.querySelector(".view-toggle");
        if (sc) sc.querySelectorAll("[data-aview]").forEach((b) => {
          b.classList.toggle("active", b.dataset.aview === _agentsView);
          b.addEventListener("click", () => {
            _agentsView = b.dataset.aview; saveStore("agent-view", _agentsView);
            sc.querySelectorAll("[data-aview]").forEach((x) => x.classList.toggle("active", x.dataset.aview === _agentsView));
            renderAgentsTable(_agentsPage);
          });
        });
      };
      bindToggle();

      // 搜索输入（统一起状态，交由两个视图各自处理）
      const searchBox = $("agent-search");
      searchBox.addEventListener("input", () => {
        const q = searchBox.value.trim().toLowerCase();
        if (_agentsView === "list") { renderListView(q); return; }
        document.querySelectorAll(".agent-card").forEach(card => {
          card.style.display = !q || (card.dataset.search || "").includes(q) ? "" : "none";
        });
        document.querySelectorAll(".agent-group").forEach(g => {
          g.style.display = [...g.querySelectorAll(".agent-card")].some(c => c.style.display !== "none") ? "" : "none";
        });
      });

      if (_agentsView === "list") { renderListView(""); return; }
      renderCardView();

      function renderCardView() {
        // 卡片视图：全量分组渲染，每组可折叠（默认全部展开）
        const sections = grouped.map(([type, items]) => {
          const color = _typeColor(type);
          const soft = _hexToRgba(color, 0.10) || "var(--accent-bg)";
          const bd = _hexToRgba(color, 0.30) || "var(--accent-border)";
          const cards = items.map((tool, i) => {
            const app = tool.app_bundles || [];
            const cli = tool.commands || [];
            const cfg = tool.config_paths || [];
            const totalPaths = app.length + cli.length + cfg.length;
            const hay = [tool.name, tool.type, ...app, ...cli, ...cfg].join(" ").toLowerCase();
            return `<article class="agent-card" data-search="${escapeHtml(hay)}"
              style="--tc:${color}; --tc-soft:${soft}; --tc-border:${bd}; animation-delay:${Math.min(i * 45, 270)}ms">
              <div class="ac-head">
                <span class="ac-name">${escapeHtml(tool.name)}</span>
                <span class="ac-type">${escapeHtml(tool.type || "Other")}</span>
              </div>
              <div class="ac-paths">
                <div class="ac-path-row"><span class="ac-path-label" data-k="app">APP</span><div class="ac-path-list">${_acPathVals(app)}</div></div>
                <div class="ac-path-row"><span class="ac-path-label" data-k="cli">CLI</span><div class="ac-path-list">${_acPathVals(cli)}</div></div>
                <div class="ac-path-row"><span class="ac-path-label" data-k="cfg">CONFIG</span><div class="ac-path-list">${_acPathVals(cfg)}</div></div>
                ${_agentRulesSummary(t) ? `<div class="ac-path-row"><span class="ac-path-label" data-k="rules">RULES</span><div class="ac-path-list">${_agentRulesSummary(t)}</div></div>` : ""}
              </div>
              <!-- 能力摘要（2026-10-12 用户要求）：详情里的内容要在**卡片上**直接可见，
                   不必点进弹窗。与主页卡片同构（.ac-meta / .ac-meta-row）。 -->
              <div class="ac-meta">
                <div class="ac-meta-row"><span class="k" data-i18n="nav.skills">Skills</span><span class="v">${_agentSkillsSummary(t)}</span></div>
                <div class="ac-meta-row"><span class="k" data-i18n="nav.mcp">MCP</span><span class="v">${_agentMcpSummary(t)}</span></div>

              </div>
              <div class="ac-foot">
                <span class="ac-count">${totalPaths} 条路径</span>
                <button class="ghost sm btn-agent-detail" data-name="${escapeHtml(tool.name)}" data-i18n="btn.details">${t("btn.details")}</button>
              </div>
            </article>`;
          }).join("");
          return `<div class="agent-group">
            <div class="agent-group-title" style="--tc:${color}; --tc-soft:${soft}">
              <span class="agt-caret"></span>
              <span class="agt-dot" style="background:${color}"></span>
              <span class="agt-label">${escapeHtml(type)}</span>
              <span class="agt-count">${items.length}</span>
              <span class="agt-rule"></span>
            </div>
            <div class="agent-cards">${cards}</div>
          </div>`;
        }).join("");
        body.innerHTML = `<div class="agent-grid">${sections}</div>
          <div class="note" style="margin-top:var(--sp-4)">共 ${tools.length} 个 Agent/IDE，${grouped.length} 个分组。<span class="hint-q" role="img" tabindex="0" aria-label="关于卡片视图的路径来源" data-tip="此处路径为内置注册表收录的默认安装位置 / 命令名 / 配置路径，非检测本机是否安装；「未收录」表示注册表未配置该默认项。点击组标题可折叠，点击路径可复制，点「详情」编辑完整配置。" title="此处路径为内置注册表收录的默认安装位置 / 命令名 / 配置路径，非检测本机是否安装；「未收录」表示注册表未配置该默认项。点击组标题可折叠，点击路径可复制，点「详情」编辑完整配置。">?</span></div>`;

        // 分组折叠：点击组标题切换 collapsed
        body.querySelectorAll(".agent-group-title").forEach((g) => {
          g.addEventListener("click", () => g.closest(".agent-group").classList.toggle("collapsed"));
        });
        bindCopy();
        bindDetail();
      }

      function renderListView(q) {
        // 列表视图：分类 chips 筛选 + 按分类分组表格（与卡片一致的分类语义）
        let list = tools;
        if (q) list = list.filter((t) =>
          [t.name, t.type, ...(t.aliases||[]), ...(t.app_bundles||[]), ...(t.commands||[]), ...(t.config_paths||[])]
            .join(" ").toLowerCase().includes(q));
        if (_agentsTypeFilter && _agentsTypeFilter !== "all") {
          list = list.filter((t) => (t.type || "Other") === _agentsTypeFilter);
        }

        // 分类 chips（全部 + 各分类计数）
        const typeCount = {};
        tools.forEach((t) => { const k = t.type || "Other"; typeCount[k] = (typeCount[k] || 0) + 1; });
        const typeOrder = ["AI Agent", "AI IDE", "IDE Plugin"];
        const chips = [`<button type="button" class="agent-chip ${_agentsTypeFilter==="all"?"active":""}" data-type-filter="all" data-i18n="filter.all">${t("filter.all")}<span class="chip-count">${tools.length}</span></button>`]
          .concat(typeOrder
            .filter((k) => typeCount[k])
            .map((k) => `<button type="button" class="agent-chip ${_agentsTypeFilter===k?"active":""}" data-type-filter="${escapeHtml(k)}">${escapeHtml(k)}<span class="chip-count">${typeCount[k]}</span></button>`))
          .join("");

        // 按分类分组（保留定义顺序）
        const groupedList = _groupBy(list, (t) => t.type || "Other");
        groupedList.sort((a, b) => {
          const ia = typeOrder.indexOf(a[0]); const ib = typeOrder.indexOf(b[0]);
          return (ia === -1 ? 99 : ia) - (ib === -1 ? 99 : ib);
        });

        const metric = (label, n, hit) => `<span class="al-metric${hit ? " hit" : ""}">${label} <b>${n}</b></span>`;
        const groupRows = groupedList.map(([type, items]) => {
          const rows = items.map((tool) => {
            const app = t.app_bundles || [];
            const cli = t.commands || [];
            const cfg = t.config_paths || [];
            return `<tr class="al-row" data-name="${escapeHtml(tool.name)}">
              <td><span class="al-name">${escapeHtml(tool.name)}</span>${(t.aliases||[]).length ? `<span class="al-type"> · ${escapeHtml(t.aliases.join(", "))}</span>` : ""}</td>
              <td><span class="al-type">${escapeHtml(tool.type || "Other")}</span></td>
              <td><div class="al-metrics">${metric("APP", app.length, app.length>0)}${metric("CLI", cli.length, cli.length>0)}${metric("CONFIG", cfg.length, cfg.length>0)}</div></td>
              <td><div class="al-metrics">${_agentSkillsSummary(t)}${_agentMcpSummary(t)}${_agentRulesSummary(t)}</div></td>
              <td class="al-op-cell"><button class="ghost sm btn-agent-detail" data-name="${escapeHtml(tool.name)}" data-i18n="btn.details">${t("btn.details")}</button></td>
            </tr>`;
          }).join("");
          return `<tr class="al-group-head" data-group="${escapeHtml(type)}">
              <td colspan="5"><span class="al-group-label"><span class="agt-caret"></span><span class="al-group-name">${escapeHtml(type)}</span><span class="al-group-count">${items.length}</span><span class="al-group-metric">${_agentsTypeFilter==="all" ? "" : ""}</span></span></td>
            </tr>${rows}`;
        }).join("");

        body.innerHTML = `<div class="agent-list-wrap">
            <div class="agent-chips" id="agent-chips">${chips}</div>
            <div class="agent-list-count">共 ${list.length} 个 Agent/IDE（分 ${groupedList.length} 类）${q ? `，匹配「${escapeHtml(q)}」` : ""}</div>
            <div class="table-scroll"><table class="agent-list-table">
              <thead><tr><th>${t("skill.colName")}</th><th>${t("dsh.colType")}</th><th>${t("auto.aeb12697")}</th><th>${t("auto.0497d2e0")}</th><th class="al-op-cell">${t("skill.colOps")}</th></tr></thead>
              <tbody>${groupRows || '<tr><td colspan="5" class="path-none">无匹配结果</td></tr>'}</tbody>
            </table></div>
          </div>`;

        bindChips();
        bindGroupCollapse();
        bindDetail();
      }

      function bindChips() {
        body.querySelectorAll("[data-type-filter]").forEach((b) => {
          b.addEventListener("click", () => {
            _agentsTypeFilter = b.dataset.typeFilter;
            saveStore("agent-type-filter", _agentsTypeFilter);
            renderAgentsTable(0);
          });
        });
      }

      function bindGroupCollapse() {
        body.querySelectorAll("tr.al-group-head").forEach((g) => {
          g.addEventListener("click", () => {
            g.classList.toggle("collapsed");
            let sib = g.nextElementSibling;
            while (sib && sib.classList.contains("al-row")) {
              sib.classList.toggle("collapsed", g.classList.contains("collapsed"));
              sib = sib.nextElementSibling;
            }
          });
        });
      }

      function bindCopy() {
        body.querySelectorAll(".ac-path-val").forEach((p) => {
          p.addEventListener("click", () => {
            const text = p.textContent;
            const done = (ok) => showBanner(ok ? "ok" : "err", ok ? `已复制：${text}` : "复制失败，请检查剪贴板权限");
            if (navigator.clipboard && navigator.clipboard.writeText) {
              navigator.clipboard.writeText(text).then(() => done(true)).catch(() => {
                try {
                  const ta = document.createElement("textarea");
                  ta.value = text; document.body.appendChild(ta); ta.select();
                  document.execCommand("copy"); document.body.removeChild(ta); done(true);
                } catch (_) { done(false); }
              });
            } else done(false);
          });
        });
      }

      function bindDetail() {
        body.querySelectorAll(".btn-agent-detail").forEach((b) => {
          b.addEventListener("click", () => openAgentSettings(b.dataset.name));
        });
      }
    }

    /* 级联第 4 轮（1 个）── */
    function runAgentMenu(pm, name) {
      closePop();
      if (pm === "detail") showAgentDetail(name);
      else if (pm === "rescan") doRescan();
      else if (pm === "fix-skills") fixSkillsFor(name);
      else if (pm === "fix-mcp") fixMcpFor(name);
      else if (pm === "fix-rules") fixRulesFor(name);
      else if (pm === "cleanup-config") cleanupConfigFor(name);
      else if (pm === "remove") confirmRemoveClient(name);
    }

    return { renderAgents, bindHomeCardEvents, renderHomeCardsView,
             cleanupConfigFor, fixMcpFor, fixSkillsFor, showAgentDetail, renderHomeListView,
             renderEndpointCredentials, _agentRulesSummary,
      openAgentSettings,
      renderAgentsTable,
      runAgentMenu,
    };
  })();

  /* ── L2-h settings：设置页（收尾，进行中）──
     已迁入：设置页的子视图切换、共享约束读写、iCloud 备份状态、端点库渲染、
     共享约束卡片。

     待迁：`renderSettings` 本体（2 万字符）依赖 `setPatrolSetting`，
     而后者又回调 `renderSettings` —— 这一对是设置页内部的环，
     需要单独设计（见 docs/reviews/G1-任务刷新环拆解方案.md）。 */
  const settings = (() => {
    async function loadIcloudBackupStatus() {
      const line = $("icloud-backup-status-line");
      if (!line) return;
      const res = await runCli(["--icloud-backup-status", "--format", "json"], "读取 iCloud 备份状态");
      let d = null;
      try { d = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { d = null; }
      // 动作按钮跟着状态走：只有「可用」时才出现备份按钮，只有「有备份」时才出现恢复。
      // 没有任何可执行动作时给一个点不动的按钮，比不给按钮更让人困惑。
      const backupBtn = `<button type="button" class="ghost sm" data-action="icloud-backup" data-i18n="btn.backupNow">${t("btn.backupNow")}</button>`;
      if (!d) {
        line.innerHTML = '<span class="tag err">' + t("auto.d9f607a2") + '</span>' + backupBtn;
        return;
      }
      if (!d.available) {
        line.innerHTML = '<span class="tag warn">' + t("auto.beff4a1c") + '</span>'
          + `<span class="muted" style="font-size:var(--fs-xs)">${escapeHtml(d.reason || "iCloud 备份不可用")}</span>`;
        return;
      }
      const items = d.items || [];
      if (!items.length) {
        // 空态：讲清「还没有」并把人推向唯一的下一步（立即备份）。
        line.innerHTML = '<span class="tag">' + t("auto.7091e3de") + '</span>'
          + '<span class="muted" style="font-size:var(--fs-xs)">' + t("auto.e48021e9") + '</span>'
          + backupBtn;
        return;
      }
      // 有备份：只保留最新一份，所以直接展示这一份的状态，不再列成清单。
      // 相对时间而非绝对时间戳（2026-11-16 用户要求：时间戳属可识别信息）。
      // 「清理旧备份」不是主操作（正常不会有旧份），放在最右作为兜底。
      const latest = items[0];
      const mb = ((d.bytes || 0) / 1024 / 1024).toFixed(2);
      line.innerHTML = '<span class="tag ok" data-i18n="state.backedUp">' + t("state.backedUp") + '</span>'
        + `<span style="font-size:var(--fs-sm)">${escapeHtml(backupTimeAgo(latest.mtime_text))}</span>`
        + `<span class="muted" style="font-size:var(--fs-xs)">${mb} MB</span>`
        + backupBtn
        + `<button type="button" class="btn-soft sm" data-action="restore-icloud-backup" data-id="${escapeHtml(latest.id)}" data-i18n="btn.restore">${t("btn.restore")}</button>`
        + (items.length > 1
          ? `<button type="button" class="tag tag-btn" data-action="prune-icloud-backups" title="删除除最新一份以外的旧备份">清理 ${items.length - 1} 份旧备份</button>`
          : "");
    
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
    }

    async function loadSharedRules() {
      const res = await runCli(["--shared-rules-get", "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      SHARED_RULES = payload && payload.ok ? payload : null;
      const box = $("shared-rules-text");
      if (box && !box.dataset.dirty) box.value = (SHARED_RULES && SHARED_RULES.content) || "";
    }

    function renderEndpointLibrary() {
      const el = $("settings-endpoints");
      if (!el) return;
      const mcp = (SNAP && SNAP.mcp) || {};
      const endpoints = mcp.endpoints || [];
      if (!endpoints.length) { el.innerHTML = '<div class="empty">' + t("auto.e4727bd8") + '</div>'; return; }
      // 「认证」列：显示凭据来源，**不回显任何凭据值**。
      // 此前「编辑」按钮把 auth_token 塞进 data-auth_token 属性 —— 等于把明文令牌
      // 写进 DOM 属性，快照/开发者工具/复制页面都能读到。现在明文不再离开后端
      // （快照已脱敏），编辑弹窗也按 auth_mode 只显示「已配置/未配置」。
      el.innerHTML = '<div class="table-scroll"><table><thead><tr><th>' + t("auto.d7449fa1") + '</th><th>name</th><th>' + t("auto.f3baa335") + '</th><th>transport</th><th>' + t("auto.32c808cb") + '</th><th style="width:168px">' + t("skill.colOps") + '</th></tr></thead><tbody>' +
        endpoints.map((ep) => {
          const isStdio = (ep.transport || "streamable-http") === "stdio";
          const address = isStdio ? (ep.command || "-") : (ep.url || "");
          return `<tr>
            <td class="mono">${escapeHtml(ep.key)}</td>
            <td class="mono">${escapeHtml(ep.name || "")}</td>
            <td class="mono" title="${escapeHtml(address)}">${escapeHtml(address)}</td>
            <td>${isStdio ? '<span class="tag">stdio</span>' : '<span class="tag tag-blue">http</span>'}</td>
            <td>${authBadge(ep)}</td>
            <td>
              <button class="ghost sm" data-action="edit-endpoint" data-key="${escapeHtml(ep.key)}">${t("auto.a7f814c0")}</button>
              <button class="ghost sm" data-action="test-endpoint" data-key="${escapeHtml(ep.key)}">${t("dir.test")}</button>
              <button class="danger sm" data-action="rm-endpoint" data-key="${escapeHtml(ep.key)}" data-i18n="btn.delete">${t("btn.delete")}</button>
            </td>
          </tr>`;
        }).join("") + "</tbody></table></div>";
    }

    function sharedRulesCard() {
      return `<div class="settings-card" id="shared-rules-card">
        <h4 data-i18n="set.sharedRules">${t("set.sharedRules")}</h4>
        <div class="rows">
          <div class="row row-block">
            <span class="k" data-i18n="set.rulesContent">${t("set.rulesContent")}</span>
            <span class="v"><textarea id="shared-rules-text" rows="5" spellcheck="false"
              aria-label="共享约束内容"
              placeholder="例如：- 所有回答使用简体中文&#10;- 提交前必须跑全量测试"></textarea></span>
          </div>
        </div>
        <div class="card-link">
          <div class="grow note">${t("auto.36a4e33b")}</div>
          <button class="primary" data-action="shared-rules-save" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div>`;
    }

let _skillTabLoaded = false;     // Skill tab 的按需数据是否已拉过（2026-12-05 改名）

    function switchSettingsTab(tab) {
      if (tab) _settingsTab = tab;
      const tabs = $("settings-tabs");
      if (tabs) {
        tabs.querySelectorAll(".settings-tab").forEach((t) => {
          const on = t.dataset.stab === _settingsTab;
          t.classList.toggle("active", on);
          t.setAttribute("aria-selected", on ? "true" : "false");
        });
      }
      document.querySelectorAll(".settings-tab-panel").forEach((p) => {
        p.classList.toggle("hidden", p.dataset.panel !== _settingsTab);
      });
      // 切到 Skill tab 时的按需加载（评审「轻微」项）。
      //
      // 原实现每次切 tab 都无条件重跑 5 个 CLI（每个都是一次子进程），
      // 且全部 fire-and-forget 无 catch —— 任一个失败会冒到全局
      // unhandledrejection，弹一个失去上下文的错误框。
      //
      // 两处改进：
      //  1. 只在本会话首次进入时拉一次（这些数据不会因切 tab 而变）
      //  2. 逐个 catch，失败只影响自己那一行，不炸整个页面
      if (_settingsTab === "skill" && !_skillTabLoaded) {
        _skillTabLoaded = true;
        for (const [label, fn] of [
          ["市场源", loadMarketSources],
          ["技能备份统计", loadSkillBackupStats],
          ["GitHub Token", loadGithubTokenStatus],
          ["WebDAV", loadWebdavStatus],
          ["Git 源", loadGitSources],
        ]) {
          Promise.resolve()
            .then(fn)
            .catch((e) => console.warn(`[settings] ${label} 加载失败：`, e));
        }
      }
      initWebdavActions();
    }

    /* ── 第 1 轮批量（10 个零依赖函数）── */
    function exportConfigAction() {
      const input = $("cfg-export-path");
      const path = (input && input.value || "").trim();
      if (!path) { modalNotice("err", "操作失败", "请先填写导出路径（绝对路径或 icloud）"); return; }
      // 回调必须返回 {ok, message, detail}：runTaskModal 判 ok=!!r.ok，而 runCli
      // 返回 {code, stdout, stderr}（无 ok 字段）——裸传会让成功也显示「失败」
      // （与「应用预设」的既有包装模式一致；v0.28.0 的两处裸传见同批修复）。
      runTaskModal("导出配置", async () => {
        const res = await runCli(["--export-config", path], `导出到 ${path}`);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) return { ok: true, message: `已导出到 ${path}` };
        return { ok: false, message: "导出失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, null);
    }

    async function importConfigAction() {
      const input = $("cfg-import-path");
      const path = (input && input.value || "").trim();
      if (!path) { modalNotice("err", "操作失败", "请先填写导入包路径（绝对路径或 icloud）"); return; }
      const ok = await confirmModal("导入配置",
        "将按「导入值优先、不删除本地已有项」合并导入（端点密钥若已脱敏则保留本地值）。\n写入前自动备份。继续？");
      if (!ok) return;
      // 同 exportConfigAction：包装 {ok, message, detail}；redacted 提示（「N 个
      // 端点的 auth_token 需手动补」）来自 CLI stdout，透传进任务结果（设计 §3.5）。
      runTaskModal("导入配置", async () => {
        const res = await runCli(["--import-config", path], `从 ${path} 导入`);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          const lines = (res.stdout || "").split("\n").map(s => s.trim())
            .filter(s => /已导入|无变更|auth_token/.test(s));
          return { ok: true, message: lines[0] || `已从 ${path} 导入`, detail: lines.slice(1).join("\n") || "" };
        }
        return { ok: false, message: "导入失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["settings", "agents"]));
    }

    function icloudBackupAction() {
      runTaskModal("备份到 iCloud", async () => {
        const res = await runCli(["--icloud-backup"], "备份配置到 iCloud");
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          const detail = (res.stdout || "").split("\n").map(s => s.trim()).filter(Boolean).join("\n");
          return { ok: true, message: "已备份到 iCloud", detail };
        }
        return { ok: false, message: "备份失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["settings"]));
    }

    async function pruneIcloudBackupsAction() {
      const ok = await confirmModal("清理 iCloud 旧备份",
        "备份已改为只保留最新一份，正常情况下不会有旧份。\n"
        + "本操作会再扫一遍 iCloud 目录，删除除最新一份以外的所有备份。继续？");
      if (!ok) return;
      runTaskModal("清理旧备份", async () => {
        const res = await runCli(["--prune-icloud-backups"], "清理 iCloud 旧备份");
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          const detail = (res.stdout || "").split("\n").map(s => s.trim()).filter(Boolean).join("\n");
          return { ok: true, message: "已清理", detail };
        }
        return { ok: false, message: "清理失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["settings"]));
    }

    async function restoreIcloudBackupAction(id) {
      if (!id) return;
      const ok = await confirmModal("从 iCloud 备份恢复",
        `将用备份 ${id} 覆盖当前的 config.yaml 与 data/ 配置。\n`
        + "恢复前会对每个将被覆盖的文件生成 .bak-<时间戳>，可回退。\n继续？",
        true, "恢复");
      if (!ok) return;
      runTaskModal("恢复 iCloud 备份", async () => {
        const res = await runCli(["--restore-icloud-backup", id], `恢复 ${id}`);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        if (res.code === 0) {
          const detail = (res.stdout || "").split("\n").map(s => s.trim()).filter(Boolean).join("\n");
          return { ok: true, message: "已从备份恢复", detail };
        }
        return { ok: false, message: "恢复失败", detail: cliFailLines(res) || cliErrDetail(res) };
      }, () => refreshBlocks(["settings", "agents"]));
    }

    async function saveSharedRules() {
      const box = $("shared-rules-text");
      const text = ((box && box.value) || "").replace(/\s+$/, "");
      const res = await runCli(["--shared-rules-set", text, "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      if (!payload || !payload.ok) {
        showBanner("err", "保存共享约束失败：" + ((payload && payload.reason) || cliErrDetail(res)));
        return;
      }
      if (box) box.dataset.dirty = "";
      if (!text) {
        showBanner("ok", "共享约束已清空（同步功能停用）");
        return;
      }
      // v0.40.8：设置页只保存，不再自动同步进各 Agent（同步是独立动作，走 CLI）
      showBanner("ok", `共享约束已保存（${payload.bytes} B）。写进各 Agent 请运行 --shared-rules-apply`);
    }

    function renderSharedAudit(payload, res) {
      const host = $("shared-rules-status");
      if (!payload || !payload.ok) {
        if (host) host.innerHTML = `<div class="empty">检查失败：${escapeHtml(cliErrDetail(res))}</div>`;
        return false;
      }
      SHARED_AUDIT = payload;
      const sum = payload.summary || {};
      // v0.40.2：这一段的职责收敛成「这个 Agent 参不参与检查 / 要不要同步进去」。
      // 具体是哪条路径缺、内容差在哪，放进 title（悬停可见），不再逐条铺满卡片——
      // 13 个 Agent × 每个两行按钮，会把设置页撑成一张待办清单。
      // 只读一览：每个 Agent 现在处于哪一态。逐 Agent 开关与逐行写入已按用户要求移除
      // （v0.40.5），要看某一条的具体路径就悬停状态标签。
      const rows = (payload.rows || []).map((row) => {
        const [cls, label] = _sharedStateLabel(row.state);
        const tip = (row.paths || []).map((x) => `${x.path}：${x.reason || x.state}`).join("；");
        return `<div class="row">
          <span class="k">${escapeHtml(row.name)}</span>
          <span class="v"><span class="tag ${cls}" title="${escapeHtml(tip)}">${label}</span></span>
        </div>`;
      }).join("");
      const summaryEl = $("shared-rules-summary");
      if (summaryEl) {
        const onCount = (payload.rows || []).filter((r) => r.enabled !== false).length;
        summaryEl.textContent = `${onCount}/${sum.clients || 0} 个 Agent 参与 · 已同步 ${sum.current || 0} · 过期 ${sum.stale || 0} · 未包含 ${sum.absent || 0} · 缺文件 ${sum.missing || 0}`;
      }
      // 状态区已随 v0.40.7 的卡片精简一并删除，这里必须**判空**：
      // 审计现在启动时也会跑（v0.44.3），无节点时直接写 innerHTML 会抛 TypeError，
      // 被全局兜底渲染成「操作失败」弹框（用户截图）。审计的真正消费方是
      // 主表「约束」列的颜色，状态区只是可选的可视化。
      if (host) {
        host.innerHTML = `<div class="rows">${rows || '<div class="row"><span class="v note">没有声明约束文件的客户端</span></div>'}</div>`;
      }
      return true;
    }

    async function loadPatrolSettings() {
      if (!tauriInvoke) return;             // 浏览器预览态：无 CLI，保持默认值
      try {
        const en = await runCli(["--get-setting", "patrol_enabled", "--format", "json"]);
        const it = await runCli(["--get-setting", "patrol_interval_minutes", "--format", "json"]);
        if (en && en.value !== undefined) _patrolEnabled = !!en.value;
        if (it && it.value !== undefined) _patrolInterval = parseInt(it.value, 10) || PATROL_INTERVAL_DEFAULT;
      } catch (err) {
        showBanner("warn", "读取后台巡检设置失败：" + String(err && (err.message || err) || err));
      }
    }

    async function loadEndpointCredentials() {
      const body = $("endpoint-cred-body");
      if (!body) return;
      const res = await runCli(["--auth-secret-status", "all", "--format", "json"]);
      if (!res || res.code !== 0) {
        body.innerHTML = '<div class="empty">' + t("auto.c2150508") + '<div class="empty-cta">' + escapeHtml(cliErrDetail(res)) + "</div></div>";
        return;
      }
      let data = {};
      try { data = JSON.parse(res.stdout || "{}"); } catch (e) { data = {}; }
      renderEndpointCredentials(data.endpoints || []);
    
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
    }

    async function restoreConfigBackup(name, path) {
      const ok = await confirmModal(
        "从备份还原",
        `将用该备份覆盖 ${name} 的整个配置文件（不只是 MCP 段落，全部后续改动都会回退）。\n还原前会把当前文件另存为新备份。\n\n备份：${path}\n\n继续？`,
        true,
      );
      if (!ok) return;
      await runTaskModal(`还原 ${name} 的配置`, async () => {
        const res = await runCli(["--restore-config-backup", path, "--client", name, "--format", "json"]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        return mcpResultToTask(res, `已还原 ${name} 的配置`);
      }, () => refreshBlocks(["agents", "mcp"]));
    }

    /* ── 第 2 轮批量（5 个）── */
    async function auditSharedRules() {
      const res = await runCli(["--shared-rules-audit", "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      return renderSharedAudit(payload, res);
    }

    function bindAuthModeBlock(prefix, ep, onModeChange) {
      const sourceField = $(`${prefix}-auth-source`);
      const tokenField = $(`${prefix}-token-field`);
      const sourceInput = $(`${prefix}-auth-source-input`);
      const hint = $(`${prefix}-auth-hint`);
      if (!sourceField || !tokenField || !sourceInput) return null;
      // 明文 token 只在「编辑」弹窗里可能已有值；快照脱敏后后端只告诉我们
      // auth_token 是否存在，弹窗不预填明文（提示占位符说明），避免回显。
      if (ep && ep.auth_token && ep.auth_token !== "<redacted>") $(`${prefix}-token`).value = ep.auth_token;
      const sync = () => {
        const mode = document.querySelector(`input[name="${prefix}-auth-mode"]:checked`).value;
        hint.textContent = AUTH_MODES[mode].hint;
        tokenField.style.display = mode === "token" ? "" : "none";
        sourceField.style.display = mode === "token" ? "none" : "";
        if (mode !== "token") {
          const field = AUTH_SOURCE_FIELDS[mode];
          $(`${prefix}-auth-source-label`).textContent = field.label;
          sourceInput.placeholder = field.placeholder;
          $(`${prefix}-auth-source-actions`).innerHTML =
            `<button type="button" class="ghost sm" id="${prefix}-auth-check">${t("auto.0d26b568")}</button>` +
            `<span class="cred-status" id="${prefix}-auth-status" role="status">${t("auto.90b74980")}</span>` +
            `<span class="note">${escapeHtml(field.hint)}</span>`;
          $(`${prefix}-auth-check`).onclick = () => checkAuthSource(prefix, mode);
        }
        if (onModeChange) onModeChange(mode);
      };
      document.querySelectorAll(`input[name="${prefix}-auth-mode"]`).forEach(r => r.addEventListener("change", () => {
        // 切换模式时清空上一模式的来源值，避免把变量名带到钥匙串服务名里
        sourceInput.value = "";
        sync();
      }));
      sync();
      return sync;
    }

    async function checkEndpointCredential(key) {
      const res = await runCli(["--auth-secret-status", key, "--check-credential", "--format", "json"]);
      let data = {};
      try { data = JSON.parse((res && res.stdout) || "{}"); } catch (e) { data = {}; }
      if (data.available) {
        modalNotice("ok", "已完成", `${key}：凭据可用${data.masked ? "（" + data.masked + "）" : ""}`);
      } else {
        modalNotice("err", "操作失败", `${key}：${data.error || "凭据不可用"}`);
      }
      loadEndpointCredentials();
    }

    function openStoreCredentialModal(key) {
      mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
        <div class="form-title">${t("auto.4f8e96e3")}</div>
        <div class="form-sub">把凭据写入端点 <code class="mono">${escapeHtml(key)}</code> 声明的来源。凭据只在本次操作中传入，不会存进端点库或页面。</div>
        <div class="form-field"><label for="cs-secret">${t("auto.f88e22ec")}</label>
          <div class="token-row">
            <input type="password" id="cs-secret" placeholder="Bearer token 或 API key" data-i18n-placeholder="ph.token" autocomplete="off" />
            <button type="button" class="token-toggle" id="cs-secret-toggle" aria-label="显示或隐藏凭据">${t("auto.71b6771b")}</button>
          </div>
        </div>
        <div class="note" id="cs-hint"></div>
        <div class="form-actions">
          <button class="btn-cancel" id="cs-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="btn-test" id="cs-clear">${t("auto.e409d62e")}</button>
          <button id="cs-save" class="btn-save">${t("auto.5fd96211")}</button>
        </div>
      </div></div>`);
      $("cs-secret-toggle").onclick = () => {
        const inp = $("cs-secret");
        const btn = $("cs-secret-toggle");
        if (inp.type === "password") { inp.type = "text"; btn.textContent = "隐藏"; }
        else { inp.type = "password"; btn.textContent = "显示"; }
      };
      const mcp = (SNAP && SNAP.mcp) || {};
      const ep = (mcp.endpoints || []).find(e => e.key === key) || {};
      const mode = endpointAuthMode(ep);
      $("cs-hint").textContent = mode === "keychain"
        ? "写入 macOS 登录钥匙串；同服务名已有条目会被覆盖更新。"
        : "写入本机文件（权限 0600）；同路径已有文件会被覆盖。";
      $("cs-cancel").onclick = closeModal;
      $("cs-save").onclick = async () => {
        const secret = $("cs-secret").value.trim();
        if (!secret) { showBanner("err", "请填写凭据值"); return; }
        const res = await runCli(["--set-auth-secret", key, "--endpoint-auth-mode", mode, "--endpoint-auth-token", secret]);
        closeModal();
        if (res && res.code === 0) { modalNotice("ok", "已完成", "凭据已写入来源"); loadEndpointCredentials(); }
        else modalNotice("err", "操作失败", cliErrDetail(res));
      };
      $("cs-clear").onclick = async () => {
        const res = await runCli(["--set-auth-secret", key, "--endpoint-auth-mode", mode, "--endpoint-auth-token", ""]);
        closeModal();
        if (res && res.code === 0) { modalNotice("ok", "已完成", "已从来源移除"); loadEndpointCredentials(); }
        else modalNotice("err", "操作失败", cliErrDetail(res));
      };
    }

    function renderMergePreview(data) {
      _mergePage = 1;
      const scan = data.scan || {};
      const changes = data.changes || {};
      const fix = data.fix || {};
      const rows = scan.results || [];

      // 从全量 results 自算汇总（覆盖 broken_link，保证与表格行数一致）
      const sum = { total: rows.length, correct: 0, real_dir: 0, missing: 0, wrong_link: 0, broken_link: 0, skipped: 0 };
      rows.forEach((r) => { if (sum[r.status] != null) sum[r.status]++; });
      const needAction = sum.real_dir + sum.wrong_link + sum.broken_link
        + rows.filter((r) => r.status === "missing" && (r.install_state || "none") !== "none").length;

      const statCards = [
        { n: sum.total, l: "总路径", c: "" },
        { n: sum.correct, l: "正确（symlink）", c: "ok" },
        { n: needAction, l: "待修复", c: "err" },
        { n: sum.missing, l: "缺失", c: "err" },
        { n: sum.wrong_link + sum.broken_link, l: "错误指向 / 断链", c: "warn" },
        { n: sum.skipped, l: "跳过（工具自有）", c: "" },
      // S9：复用上面 renderStats 用的同一份 card() —— 原来这里是第二份手写实现，
      // 两份的 class 组装与无障碍属性只能各自演化（card() 还带 title 提示）。
      ].map((s) => statCard(s.n, s.l, s.c)).join("");

      mountModal(`<div class="modal-backdrop"><div class="modal modal-form modal-lg">
        <div class="form-title">${t("auto.19acee19")}</div>
        <div class="form-sub">${t("auto.3dd5dcfe")}</div>

        <div class="merge-legend">
          <div class="skill-legend">
            <span class="legend-label">${t("auto.045859e7")}</span>
            <span class="legend-item"><span class="legend-swatch ok"></span>${t("auto.eeb458b7")}</span>
            <span class="legend-item"><span class="legend-swatch err"></span>${t("mcp.missing")}</span>
            <span class="legend-item"><span class="legend-swatch warn"></span>${t("auto.28cbaf6e")}</span>
            <span class="legend-item"><span class="legend-swatch err"></span>${t("auto.9af21c0f")}</span>
            <span class="legend-item"><span class="legend-swatch na"></span>${t("auto.31a98593")}</span>
          </div>
          <div class="skill-legend">
            <span class="legend-label">${t("auto.334cd99b")}</span>
            <span class="legend-item"><span class="legend-swatch ok"></span>${t("auto.2aefd303")}</span>
            <span class="legend-item"><span class="legend-swatch err"></span>${t("auto.0caa5c00")}</span>
            <span class="legend-item"><span class="legend-swatch warn"></span>${t("auto.45d8c5dc")}</span>
            <span class="legend-note">${t("auto.be31df9e")}</span>
          </div>
        </div>

        <div class="stat-grid" style="grid-template-columns:repeat(auto-fill,minmax(132px,1fr));gap:var(--gap-4)">${statCards}</div>

        <div class="merge-sec-title">合并清单 <span class="merge-sec-n">${sum.total} 个客户端</span></div>
        <div class="table-scroll"><table class="merge-table">
          <thead><tr>
            <th>${t("mcp.colClient")}</th><th>${t("dsh.colType")}</th><th>${t("auto.e265c5d5")}</th><th>${t("auto.045859e7")}</th><th>${t("auto.334cd99b")}</th>
          </tr></thead>
          <tbody id="merge-tbody"></tbody>
        </table></div>
        <div id="merge-pager"></div>

        ${renderMergeChanges(data)}

        <div class="form-actions">
          <button class="btn-cancel" id="mg-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button id="mg-apply" class="btn-save" ${needAction === 0 ? "disabled" : ""}>
            ${needAction === 0 ? "无需合并" : `确认实写（${needAction} 项）`}
          </button>
        </div>
      </div></div>`);

      $("mg-cancel").onclick = () => { closeModal(); showBanner("warn", "已取消合并。"); };
      $("mg-apply").onclick = async () => {
        closeModal();
        showBanner("warn", "正在执行合并（实写）…");
        const apply = await runCli(["--fix-skills"], "执行链接修复：自动备份，失败回滚");
        if (apply && apply.code === 0) { showBanner("ok", "合并完成：" + (apply.stdout || "").split("\n").slice(0, 2).join(" ")); refreshBlocks(["agents", "mainstream", "skills"]); }
        else showBanner("err", (apply && apply.stderr) || "合并失败（已回滚）");
      };

      renderMergeRows(rows);
    }

    /* ── 第 3 轮（4 个）── */
    async function applySharedRules(client) {
      const args = ["--shared-rules-apply"];
      if (client) args.push(client);
      args.push("--format", "json");
      const label = client || "全部 Agent";
      await runTaskModal(`同步共享约束到 ${label}`, async () => {
        const res = await runCli(args);
        let payload = null;
        try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
        if (!payload) return { ok: false, message: "工具未能执行", detail: cliErrDetail(res) };
        if (!payload.ok) {
          const failed = (payload.applied || []).filter((r) => !r.ok)
            .map((r) => `- ${r.client}：${r.reason || "写入失败"}`).join("\n");
          return { ok: false, message: "部分客户端未完成", detail: failed || "未知原因" };
        }
        const changed = (payload.applied || []).reduce((n, r) => n + (r.changed || 0), 0);
        return { ok: true, message: `${(payload.applied || []).length} 个客户端已处理（${changed} 处更新）` };
      }, () => auditSharedRules());
    }

    async function toggleSharedRules(client, on) {
      const res = await runCli(["--shared-rules-toggle", client, on ? "off" : "on", "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      if (!payload || !payload.ok) {
        showBanner("err", "切换失败：" + ((payload && payload.reason) || cliErrDetail(res)));
        return;
      }
      showBanner("ok", t("msg.ruleSync", { c: client, s: payload.enabled ? t("state.joined") : t("state.off") }));
      await auditSharedRules();
    }

    function openAddEndpointModal() {
      mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
        <div class="form-title" data-i18n="btn.addEndpoint">${t("btn.addEndpoint")}</div>
        <div class="form-sub">${t("auto.b59f43bf")}</div>
        <div class="form-field"><label>Key *</label><input type="text" id="ep-key" placeholder="endpoint key（如 my-endpoint）" data-i18n-placeholder="ph.endpointKey" /></div>
        <div class="form-field"><label>${t("skill.colName")}</label><input type="text" id="ep-name" placeholder="MCP server name（如 hermes）" data-i18n-placeholder="ph.mcpServerName" /></div>
        <div class="form-field"><label>${t("auto.f46aa008")}</label>
          <div class="transport-row" id="ep-transport-row">
            <label class="transport-opt"><input type="radio" name="ep-transport" value="streamable-http" checked /> 远程 HTTP</label>
            <label class="transport-opt"><input type="radio" name="ep-transport" value="stdio" /> 本地命令 (stdio)</label>
          </div>
        </div>
        <div class="form-field" id="ep-url-field"><label>URL *</label><input type="url" id="ep-url" placeholder="https://host/mcp" /></div>
        <div class="form-field" id="ep-cmd-field" style="display:none"><label>${t("auto.ddda2093")}</label><input type="text" id="ep-cmd" placeholder="npx -y @modelcontextprotocol/server-filesystem /path" /></div>
        ${authModeBlock("ep", { auth_mode: "token" })}
        <div id="ep-test-panel" class="test-panel"></div>
        <div class="form-actions">
          <button class="btn-cancel" id="ep-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="btn-test" id="ep-test">${t("auto.10b7d8ec")}</button>
          <button id="ep-save" class="btn-save">${t("auto.94191ce2")}</button>
        </div>
      </div></div>`);

      // Token 显示/隐藏切换（引用型的 token 输入框是隐藏的，按钮仍保留以兼容键盘流）
      $("ep-token-toggle").onclick = () => {
        const inp = $("ep-token");
        const btn = $("ep-token-toggle");
        if (inp.type === "password") { inp.type = "text"; btn.textContent = "隐藏"; }
        else { inp.type = "password"; btn.textContent = "显示"; }
      };
      bindAuthModeBlock("ep", { auth_mode: "token" });

      // 传输类型联动：stdio 显示命令框，HTTP 显示 URL
      const syncTransport = () => {
        const mode = document.querySelector('input[name="ep-transport"]:checked').value;
        const isStdio = mode === "stdio";
        $("ep-url-field").style.display = isStdio ? "none" : "";
        $("ep-cmd-field").style.display = isStdio ? "" : "none";
      };
      document.querySelectorAll('input[name="ep-transport"]').forEach(r => r.addEventListener("change", syncTransport));
      syncTransport();

      // 测试连接
      $("ep-test").onclick = async () => {
        const key = $("ep-key").value.trim();
        const url = $("ep-url").value.trim();
        const token = $("ep-token").value.trim();
        const transport = document.querySelector('input[name="ep-transport"]:checked').value;
        const command = $("ep-cmd").value.trim();
        if (!key) { showBanner("err", "请先填写 Key"); return; }
        if (transport === "streamable-http" && !url) { showBanner("err", "请先填写 URL"); return; }
        if (!key) { showBanner("err", "请先填写 Key"); return; }
        const auth = readAuthFields("ep");
        if (auth.error) { showBanner("err", auth.error); return; }
        $("ep-test").disabled = true;
        $("ep-test").textContent = "探测中…";
        await testEndpointConnection(key, url, token, transport, command, auth.args);
        $("ep-test").disabled = false;
        $("ep-test").textContent = "测试连接";
      };

      $("ep-cancel").onclick = closeModal;
      $("ep-save").onclick = async () => {
        const key = $("ep-key").value.trim();
        const name = $("ep-name").value.trim();
        const transport = document.querySelector('input[name="ep-transport"]:checked').value;
        const url = $("ep-url").value.trim();
        const command = $("ep-cmd").value.trim();
        const token = $("ep-token").value.trim();
        if (!key) { showBanner("err", "key 必填"); return; }
        if (transport === "streamable-http" && !url) { showBanner("err", "远程端点需要 URL"); return; }
        if (transport === "stdio" && !command) { showBanner("err", "stdio 端点需要本地命令"); return; }
        const auth = readAuthFields("ep");
        if (auth.error) { showBanner("err", auth.error); return; }
        const args = ["--add-endpoint", key, "--endpoint-name", name || key, "--endpoint-transport", transport];
        if (transport === "stdio") args.push("--endpoint-command", command);
        else args.push("--endpoint-url", url);
        args.push(...auth.args);
        if (auth.mode === "token") {
          if (token) args.push("--endpoint-auth-token", token);
        } else if (token) {
          // 引用型不存明文：用户在同一次操作里既填了 token 又选了引用来源时，
          // 解析成「把 token 存进该来源」，而不是丢掉或私存明文（后端同样会拒绝）。
          showBanner("warn", "已选引用型认证：Token 输入框的值不会被保存。需要入库请用设置页的「存储到该来源」。");
        }
        const res = await runCli(args);
        closeModal();
        if (res && res.code === 0) { modalNotice("ok", "已完成", "端点已添加"); refreshBlocks(["endpoints"]); }
        else modalNotice("err", "操作失败", (res && res.stderr) || "添加失败");
      };
    }

    function openEditEndpoint(ds) {
      // 快照里的端点条目（凭据已脱敏）。只用 key 从 data-* 取端点，避免把
      // auth_token 等敏感字段塞进 DOM 属性（见 renderEndpointLibrary 的说明）。
      const key = (ds && ds.key) || "";
      const mcp = (SNAP && SNAP.mcp) || {};
      const ep = (mcp.endpoints || []).find(e => e.key === key) || { key };
      const { name, url, transport, command } = ep;
      const trans = transport === "stdio" ? "stdio" : "streamable-http";
      const cmdVal = command || "";
      mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
        <div class="form-title">${t("auto.f6a7654c")}</div>
        <div class="form-sub">修改端点 <code class="mono">${escapeHtml(key)}</code> 的配置。</div>
        <div class="form-field"><label>${t("skill.colName")}</label><input type="text" id="ee-name" placeholder="name" value="${escapeHtml(name || "")}" /></div>
        <div class="form-field"><label>${t("auto.f46aa008")}</label>
          <div class="transport-row" id="ee-transport-row">
            <label class="transport-opt"><input type="radio" name="ee-transport" value="streamable-http" ${trans==="streamable-http"?"checked":""} /> 远程 HTTP</label>
            <label class="transport-opt"><input type="radio" name="ee-transport" value="stdio" ${trans==="stdio"?"checked":""} /> 本地命令 (stdio)</label>
          </div>
        </div>
        <div class="form-field" id="ee-url-field"><label>URL *</label><input type="url" id="ee-url" placeholder="url" value="${escapeHtml(url || "")}" /></div>
        <div class="form-field" id="ee-cmd-field" style="display:${trans==="stdio"?"":"none"}"><label>${t("auto.ddda2093")}</label><input type="text" id="ee-cmd" placeholder="npx -y ..." value="${escapeHtml(cmdVal)}" /></div>
        ${authModeBlock("ee", ep)}
        <div id="ee-test-panel" class="test-panel"></div>
        <div class="form-actions">
          <button class="btn-cancel" id="ee-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="btn-test" id="ee-test">${t("auto.10b7d8ec")}</button>
          <button id="ee-save" class="btn-save" data-i18n="btn.save">${t("btn.save")}</button>
        </div>
      </div></div>`);

      $("ee-token-toggle").onclick = () => {
        const inp = $("ee-token");
        const btn = $("ee-token-toggle");
        if (inp.type === "password") { inp.type = "text"; btn.textContent = "隐藏"; }
        else { inp.type = "password"; btn.textContent = "显示"; }
      };

      bindAuthModeBlock("ee", ep);
      // 预填已存的引用来源（变量名 / 服务名 / 路径 —— 都不是秘密，可以回显）
      (() => {
        const mode = endpointAuthMode(ep);
        const stored = mode === "env" ? (ep.auth_token_env || "")
          : mode === "keychain" ? (ep.auth_keychain || "")
          : mode === "file" ? (ep.auth_file || "") : "";
        if (stored && $("ee-auth-source-input")) $("ee-auth-source-input").value = stored;
      })();

      // 传输类型联动
      const syncTransport = () => {
        const mode = document.querySelector('input[name="ee-transport"]:checked').value;
        const isStdio = mode === "stdio";
        $("ee-url-field").style.display = isStdio ? "none" : "";
        $("ee-cmd-field").style.display = isStdio ? "" : "none";
      };
      document.querySelectorAll('input[name="ee-transport"]').forEach(r => r.addEventListener("change", syncTransport));
      syncTransport();

      // 测试连接（统一用辅助函数；面板 id 不同加载其内部回退）
      $("ee-test").onclick = async () => {
        const testUrl = $("ee-url").value.trim();
        const testToken = $("ee-token").value.trim();
        const testTransport = document.querySelector('input[name="ee-transport"]:checked').value;
        const testCommand = $("ee-cmd").value.trim();
        if (testTransport === "streamable-http" && !testUrl) { showBanner("err", "请先填写 URL"); return; }
        const auth = readAuthFields("ee");
        if (auth.error) { showBanner("err", auth.error); return; }
        $("ee-test").disabled = true;
        $("ee-test").textContent = "探测中…";
        await testEndpointConnection(key, testUrl, testToken, testTransport, testCommand, auth.args);
        $("ee-test").disabled = false;
        $("ee-test").textContent = "测试连接";
      };

      $("ee-cancel").onclick = closeModal;
      $("ee-save").onclick = async () => {
        const newName = $("ee-name").value.trim();
        const newTransport = document.querySelector('input[name="ee-transport"]:checked').value;
        const newUrl = $("ee-url").value.trim();
        const newCommand = $("ee-cmd").value.trim();
        const newToken = $("ee-token").value.trim();
        if (newTransport === "streamable-http" && !newUrl) { showBanner("err", "远程端点需要 URL"); return; }
        if (newTransport === "stdio" && !newCommand) { showBanner("err", "stdio 端点需要本地命令"); return; }
        const auth = readAuthFields("ee");
        if (auth.error) { showBanner("err", auth.error); return; }
        const args = ["--update-endpoint", key, "--endpoint-transport", newTransport];
        if (newName) args.push("--endpoint-name", newName);
        if (newTransport === "stdio") args.push("--set-command", newCommand);
        else args.push("--endpoint-url", newUrl);
        args.push(...auth.args);
        if (auth.mode === "token") {
          if (newToken) args.push("--endpoint-auth-token", newToken);
        } else if (newToken) {
          // 引用型不保存明文；提示用户改用设置页的「存进该来源」把值写进钥匙串 / 文件。
          const store = await runCli(["--set-auth-secret", key, ...auth.args, "--endpoint-auth-token", newToken]);
          if (!(store && store.code === 0)) {
            showBanner("err", "存入来源失败，端点配置未改动");
            return;
          }
        }
        const res = await runCli(args);
        closeModal();
        if (res && res.code === 0) { modalNotice("ok", "已完成", "端点已更新"); refreshBlocks(["endpoints"]); }
        else modalNotice("err", "操作失败", (res && res.stderr) || "更新失败");
      };
    }

    /* 第 5 轮（1 个，已解环）── */
    async function setPatrolSetting(key, value, label) {
      const res = await runCli(["--set-setting", `${key}=${value}`]);
      if (!res || res.code !== 0) {
        showBanner("err", `保存「${label}」失败：` + cliErrDetail(res));
        return false;
      }
      await loadPatrolSettings();
      runUiSink("settings");       // 解环：不直接认 renderSettings
      return true;
    }

    /* 级联第 2 轮（1 个）── */
    async function refreshRulesData(label) {
      const [rules, shared, audit] = await Promise.all([
        runCli(["--list-rules", "--format", "json"]),
        runCli(["--shared-rules-get", "--format", "json"]),
        runCli(["--shared-rules-audit", "--format", "json"]),
      ]);
      const parse = (r) => {
        try { return JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { return null; }
      };
      if (rules && rules.code === 0) { applyRulesPayload(parse(rules), rules); }
      const keepDirty = !!($("shared-rules-text") && $("shared-rules-text").dataset.dirty);
      const sp = parse(shared);
      if (shared && shared.code === 0 && sp && sp.ok) {
        SHARED_RULES = sp;
        const box = $("shared-rules-text");
        if (box && !keepDirty) box.value = sp.content || "";
      }
      renderSharedAudit(parse(audit));
      if (typeof renderAgents === "function") renderAgents();
      if (typeof renderSettings === "function") renderSettings();
      /* 设置页的两块数据要主动拉（2026-12-13 修「一直加载中」）。
         ## 问题
         `renderSettings()` 只渲染**骨架**（写着「加载中…」），
         真正去取数据的 `loadGitSources()` / `loadMarketSources()`
         只在「检查更新 / 拉取 / 提交」等按钮里被调 ——
         进设置页时没有任何人触发它们。
         于是「统一技能目录与 GIT 源」「市场源」永远停在「加载中…」。

         ## 为什么放这里
         这个 `refresh()` 是「刷新设置页数据」的统一入口，
         切页、点刷新、改设置后都会走到。
         ## 为什么并发
         两个命令各要 5-7 秒（PyInstaller 每次解包）。
         串行就是 12 秒；并发只等最慢那个。 */
      try {
        const jobs = [];
        if (typeof loadGitSources === "function" && $("git-sources-body")) {
          jobs.push(loadGitSources().catch(() => {}));
        }
        if (typeof loadMarketSources === "function" && $("market-sources-body")) {
          jobs.push(Promise.resolve(loadMarketSources()).catch(() => {}));
        }
        if (jobs.length) await Promise.all(jobs);
      } catch (e) { /* 加载失败不该让整页刷新失败 */ }
      console.info("[refresh]", label || "rules", { ok: true });
    }

    /* 级联第 3 轮（1 个）── */
    async function fixRulesFor(name, opts) {
      const silent = !!(opts && opts.silent);   // 一键修复复用它时不再逐个弹确认框
      const row = ((typeof RULES_DATA !== "undefined" && RULES_DATA && RULES_DATA.rows) || [])
        .find((r) => r.name === name);
      // v0.46.7：缺失的约束文件同样可写 —— write_rules 会新建文件与父目录。
      const writable = ((row && row.paths) || []).filter((x) => x.creatable || x.kind !== "dir");
      const paths = writable.map((x) => x.path);
      if (!paths.length) {
        if (silent) return { ok: false, message: `${name} 没有可写入的约束文件`, detail: "仅声明了规则目录，不支持整体写入" };
        modalNotice("warn", "无可写入的约束文件",
          `${name} 只声明了规则目录（不是单个文件），不支持整体写入共享块。请用「详情」里的路径进入目录，逐文件编辑。`);
        return { ok: false };
      }
      const hasContent = typeof SHARED_RULES !== "undefined"
        && !!(SHARED_RULES && (SHARED_RULES.content || "").trim());
      if (!hasContent) {
        // silent（一键修复）时也必须给出**结构化**失败原因：此前这里裸 return，
        // 调用方拿到 undefined，报成一句没信息的「失败」，用户无从判断该去做什么。
        if (!silent) {
          modalNotice("warn", "共享约束内容为空",
            "请先在「设置 → IDE / Agent → 共享约束」填写约束内容并保存，再来写入各客户端。");
          return { ok: false, cancelled: true };
        }
        return {
          ok: false,
          message: `${name} 的共享约束未写入`,
          detail: "共享约束内容为空。请到「设置 → 共享约束」填写并保存内容后重试。",
        };
      }
      // 多文件客户端按职责分流（v0.46.0）：把「哪个文件写什么、哪个跳过」直接列出来，
      // 否则用户看不出为什么不是每个文件都写。
      const toolMeta = ((SNAP && SNAP.mainstream_tools) || []).find((t) => t.name === name) || {};
      const roles = toolMeta.rules_roles || [];
      const roleName = { behavior: "行为准则", profile: "用户档案", preference: "偏好" };
      const isNew = (x) => !!x.creatable;
      const plan = (roles.length && roles.some((r) => r && r.length))
        ? writable.map((x, i) => {
            const r = roles[i] || [];
            const tag = isNew(x) ? "，将新建" : "";
            return r.length
              ? `· ${x.path}（${r.map((k) => roleName[k] || k).join(" / ")}${tag}）`
              : `· ${x.path}（不接收共享约束，将跳过）`;
          }).join("\n")
        : writable.map((x) => `· ${x.path}${isNew(x) ? "（文件不存在，将新建）" : ""}`).join("\n");
      if (!silent) {
        const ok = await confirmModal(
          `写入共享约束到 ${name}`,
          `将把共享约束写入以下文件的 shared-rules 标记块，并替换文件里「意思相同」的旧条目：\n\n`
            + plan
            + "\n\n写前自动备份，你自己的其它规则不动。继续？",
          false,
        );
        if (!ok) return { ok: false, cancelled: true };
      }
      const run = async (step) => {
        const res = await runCli(["--shared-rules-apply", name, "--format", "json"]);
        if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
        let payload = {};
        try { payload = JSON.parse(stripAnsi(res.stdout || "{}")); } catch (e) { payload = {}; }
        // 正确形状是 `applied[]`，不是 `rows[]`（那是 --shared-rules-audit 的结构）。
        // 读错字段时 rowOut 恒为 {}，`state` 为空 → 明明成功却报「未写入」（用户截图）。
        const entry = ((payload && payload.applied) || []).find((r) => r.client === name)
          || ((payload && payload.applied) || [])[0] || null;
        if (!entry) {
          return {
            ok: false,
            message: `${name} 的共享约束未写入`,
            detail: payload.reason || cliFailLines(res) || cliErrDetail(res) || "未返回结构化结果",
          };
        }
        const perPath = entry.results || [];
        const failed = perPath.filter((x) => !x.ok);
        const changed = Number(entry.changed || 0);
        const lines = perPath.map((x) => `${x.path}：${x.reason || x.state || (x.ok ? "已写入" : "失败")}`);
        if (entry.ok && res.code === 0) {
          return {
            ok: true,
            message: changed > 0
              ? `${name} 的共享约束已写入（${changed} 处更新）`
              : `${name} 的共享约束已是最新，无需改动`,
            detail: lines.join("\n"),
          };
        }
        return {
          ok: false,
          message: `${name} 的共享约束未写入`,
          detail: [entry.reason, ...lines, ...failed.map((x) => x.reason)].filter(Boolean).join("\n")
            || cliFailLines(res) || cliErrDetail(res) || "未知原因",
        };
      };
      if (silent) return run();
      await runTaskModal(`写入 ${name} 的共享约束`, run, () => refreshRulesData(`写入 ${name} 的共享约束`));
    }

    return { loadIcloudBackupStatus, loadSharedRules, renderEndpointLibrary,
             sharedRulesCard, switchSettingsTab,
      exportConfigAction,
      importConfigAction,
      icloudBackupAction,
      pruneIcloudBackupsAction,
      restoreIcloudBackupAction,
      saveSharedRules,
      renderSharedAudit,
      loadPatrolSettings,
      loadEndpointCredentials,
      restoreConfigBackup,
      auditSharedRules,
      bindAuthModeBlock,
      checkEndpointCredential,
      openStoreCredentialModal,
      renderMergePreview,
      applySharedRules,
      toggleSharedRules,
      openAddEndpointModal,
      openEditEndpoint,
      setPatrolSetting,
      refreshRulesData,
      fixRulesFor,
    };
  })();

  return { dom, text, store, ui, skillsState, skills, appearance, overlay, notice, paging, mcp, merge, changes, cli, render, agents, settings };
})();

/* ── 块刷新注册（第④步）──
   各块名 → 负责重绘它的渲染函数。原先这张表叫 BLOCK_RENDERERS，
   写死在刷新层里；现在由「谁渲染谁注册」，刷新层不再认识任何渲染函数。

   注册顺序不影响正确性（刷新是按键查表，不是顺序执行）。 */
SMS.cli.registerBlockRenderer("endpoints", () => { renderMcp(); renderEndpointStatus(); });
SMS.cli.registerBlockRenderer("mcp",       () => { renderMcp(); renderEndpointStatus(); });
SMS.cli.registerBlockRenderer("agents",    () => { renderOverview(); renderAgents(); });
SMS.cli.registerBlockRenderer("skills",    () => { renderOverview(); renderSkills(); });
SMS.cli.registerBlockRenderer("mainstream",() => { renderOverview(); });
SMS.cli.registerBlockRenderer("settings",  () => { loadPatrolSettings().then(renderSettings); });

/* ── 批次 1 垫片：既有调用点无需改动（批次 8 收敛）── */
const $ = SMS.dom.$;
const escapeHtml = SMS.dom.escapeHtml;
const revealPath = SMS.ui.revealPath;
const stripAnsi = SMS.text.stripAnsi;
const loadStore = SMS.store.loadStore;
const saveStore = SMS.store.saveStore;
/* 批次 10：text 域新增垫片 */
const _shortPath = SMS.text._shortPath;
const backupTimeAgo = SMS.text.backupTimeAgo;
const _sharedStateLabel = SMS.text._sharedStateLabel;
const linkFormText = SMS.text.linkFormText;
const statusTag = SMS.ui.statusTag;
const statCard = SMS.ui.statCard;
const _agentsForPanel = SMS.mcp._agentsForPanel;
const probeVerdict = SMS.mcp.probeVerdict;
const probeVerdictFromRecord = SMS.mcp.probeVerdictFromRecord;
const _autoConfigurable = SMS.mcp._autoConfigurable;
const _acPathVals = SMS.mcp._acPathVals;
const endpointAuthMode = SMS.mcp.endpointAuthMode;
const _manualOnly = SMS.mcp._manualOnly;
const authBadge = SMS.mcp.authBadge;
const authModeBlock = SMS.mcp.authModeBlock;
const initNavGroups = SMS.ui.initNavGroups;
const _agentMcpSummary = SMS.mcp._agentMcpSummary;
const renderMergeChanges = SMS.changes.renderMergeChanges;
const renderOverviewChanges = SMS.changes.renderOverviewChanges;
const renderChangesResult = SMS.changes.renderChangesResult;
const runCli = SMS.cli.runCli;
const showBusy = SMS.cli.showBusy;
// refreshBlocks 在迁移进 SMS.cli 时漏了这条垫片（2026-12-01 用户实测
// 「操作失败：Can't find variable: refreshBlocks」）。域内有 36 处裸调用，
// 没有垫片就全是 ReferenceError —— 而且只在**触发写操作时**才炸，
// 页面静态加载看不出来，所以 L2/L3/L4 全绿也没发现。
const refreshBlocks = SMS.cli.refreshBlocks;
const pollScanProgress = SMS.cli.pollScanProgress;
const renderEndpointStatus = SMS.render.renderEndpointStatus;
const renderChanges = SMS.changes.renderChanges;
const renderOverview = SMS.render.renderOverview;
const renderDshPlugins = SMS.render.renderDshPlugins;
const renderSkills = SMS.skills.renderSkills;
const renderMcp = SMS.mcp.renderMcp;
const _groupBy = SMS.ui._groupBy;
const _hexToRgba = SMS.ui._hexToRgba;
const showThTip = SMS.ui.showThTip;
const togglePathPop = SMS.ui.togglePathPop;
const copyTextToClipboard = SMS.ui.copyTextToClipboard;
const renderAgents = SMS.agents.renderAgents;
const runTaskModal = SMS.cli.runTaskModal;
const loadInternal = SMS.cli.loadInternal;
const cleanupConfigFor = SMS.agents.cleanupConfigFor;
const fixMcpFor = SMS.agents.fixMcpFor;
const fixSkillsFor = SMS.agents.fixSkillsFor;
const showAgentDetail = SMS.agents.showAgentDetail;
const renderHomeListView = SMS.agents.renderHomeListView;
const loadIcloudBackupStatus = SMS.settings.loadIcloudBackupStatus;
const loadSharedRules = SMS.settings.loadSharedRules;
const renderEndpointLibrary = SMS.settings.renderEndpointLibrary;
const sharedRulesCard = SMS.settings.sharedRulesCard;
const switchSettingsTab = SMS.settings.switchSettingsTab;
const openPalette = SMS.ui.openPalette;
const renderPaletteList = SMS.ui.renderPaletteList;
const paletteFiltered = SMS.ui.paletteFiltered;
const openToolPathEditor = SMS.ui.openToolPathEditor;
const paletteItems = SMS.ui.paletteItems;
const refreshWithBtn = SMS.ui.refreshWithBtn;
const fixAllSkillsMcp = SMS.skills.fixAllSkillsMcp;
const loadManagement = SMS.render.loadManagement;
const runAgentMenu = SMS.agents.runAgentMenu;
const fixRulesFor = SMS.settings.fixRulesFor;
const runSkillMenu = SMS.skills.runSkillMenu;
const openRenameSkillModal = SMS.skills.openRenameSkillModal;
const refreshRulesData = SMS.settings.refreshRulesData;
const renderAll = SMS.render.renderAll;
const renderSettings = SMS.render.renderSettings;
const showSkillDetail = SMS.skills.showSkillDetail;

const setPatrolSetting = SMS.settings.setPatrolSetting;
const setSkillState = SMS.skills.setSkillState;

const openAgentSettings = SMS.agents.openAgentSettings;
const renderAgentsTable = SMS.agents.renderAgentsTable;

/* ── 第 3 轮垫片 ── */
const applySharedRules = SMS.settings.applySharedRules;
const toggleSharedRules = SMS.settings.toggleSharedRules;
const openAddEndpointModal = SMS.settings.openAddEndpointModal;
const openEditEndpoint = SMS.settings.openEditEndpoint;
const pickPath = SMS.mcp.pickPath;
const openMergePreview = SMS.changes.openMergePreview;
const switchPage = SMS.render.switchPage;

/* ── 第 2 轮垫片 ── */
const cancelBusy = SMS.ui.cancelBusy;
const runPaletteItem = SMS.ui.runPaletteItem;
const _pickerStartDir = SMS.ui._pickerStartDir;
const auditSharedRules = SMS.settings.auditSharedRules;
const bindAuthModeBlock = SMS.settings.bindAuthModeBlock;
const checkEndpointCredential = SMS.settings.checkEndpointCredential;
const openStoreCredentialModal = SMS.settings.openStoreCredentialModal;
const renderMergePreview = SMS.settings.renderMergePreview;
const removeMcpEntry = SMS.mcp.removeMcpEntry;
const reprobeEndpoints = SMS.mcp.reprobeEndpoints;
const loadDshPlugins = SMS.mcp.loadDshPlugins;
const loadDshNavCount = SMS.mcp.loadDshNavCount;
const toggleAgentMenu = SMS.mcp.toggleAgentMenu;
const toggleSkillsMoreMenu = SMS.mcp.toggleSkillsMoreMenu;
const backupSkill = SMS.skills.backupSkill;
const exportSkill = SMS.skills.exportSkill;
const renderAddPanel = SMS.skills.renderAddPanel;
const ignoreChange = SMS.changes.ignoreChange;
const doRescan = SMS.changes.doRescan;

/* ── 第 1 轮批量垫片（40 个）── */
const closePop = SMS.ui.closePop;
const hideThTip = SMS.ui.hideThTip;
const setInlineBusy = SMS.ui.setInlineBusy;
const showSkeleton = SMS.ui.showSkeleton;
const showLoadFailure = SMS.ui.showLoadFailure;
const showToast = SMS.ui.showToast;
const confirmTypedKeyModal = SMS.ui.confirmTypedKeyModal;
const openExternal = SMS.ui.openExternal;
const setDshNavCount = SMS.ui.setDshNavCount;
const toggleSkillMenu = SMS.ui.toggleSkillMenu;
const bindSharedRulesBox = SMS.ui.bindSharedRulesBox;
const readAuthFields = SMS.ui.readAuthFields;
const checkAuthSource = SMS.ui.checkAuthSource;
const exportConfigAction = SMS.settings.exportConfigAction;
const importConfigAction = SMS.settings.importConfigAction;
const icloudBackupAction = SMS.settings.icloudBackupAction;
const pruneIcloudBackupsAction = SMS.settings.pruneIcloudBackupsAction;
const restoreIcloudBackupAction = SMS.settings.restoreIcloudBackupAction;
const saveSharedRules = SMS.settings.saveSharedRules;
const renderSharedAudit = SMS.settings.renderSharedAudit;
const loadPatrolSettings = SMS.settings.loadPatrolSettings;
const loadEndpointCredentials = SMS.settings.loadEndpointCredentials;
const restoreConfigBackup = SMS.settings.restoreConfigBackup;
const cleanLegacyMcp = SMS.mcp.cleanLegacyMcp;
const confirmRemoveClient = SMS.mcp.confirmRemoveClient;
const removeEndpoint = SMS.mcp.removeEndpoint;
const removeMcpClassEntries = SMS.mcp.removeMcpClassEntries;
const showConfigBackups = SMS.mcp.showConfigBackups;
const showMcpClass = SMS.mcp.showMcpClass;
const testEndpointConnection = SMS.mcp.testEndpointConnection;
const testStoredEndpoint = SMS.mcp.testStoredEndpoint;
const openUnifiedDirModal = SMS.mcp.openUnifiedDirModal;
const renderMergeRows = SMS.mcp.renderMergeRows;
const _homeDir = SMS.mcp._homeDir;
const confirmDeleteSkill = SMS.skills.confirmDeleteSkill;
const initSkillToolbar = SMS.skills.initSkillToolbar;
const runSkillRollback = SMS.skills.runSkillRollback;
const runSnapshot = SMS.changes.runSnapshot;
const runOverviewSnapshot = SMS.changes.runOverviewSnapshot;
const needFixRulesFor = SMS.merge.needFixRulesFor;

const renderEndpointCredentials = SMS.agents.renderEndpointCredentials;
const _agentRulesSummary = SMS.agents._agentRulesSummary;



const bindHomeCardEvents = SMS.agents.bindHomeCardEvents;
const renderHomeCardsView = SMS.agents.renderHomeCardsView;


const syncCell = SMS.skills.syncCell;
const renderSkillList = SMS.skills.renderSkillList;
const renderSkillCatChips = SMS.skills.renderSkillCatChips;
const renderSkillPager = SMS.skills.renderSkillPager;
const renderMcpClients = SMS.mcp.renderMcpClients;


const applyNavGroup = SMS.ui.applyNavGroup;
const mergePatch = SMS.merge.mergePatch;
const mergeActionOf = SMS.merge.mergeActionOf;
const showBanner = SMS.ui.showBanner;
const mountModal = SMS.ui.mountModal;
const closeModal = SMS.ui.closeModal;
const modalNotice = SMS.ui.modalNotice;
const confirmModal = SMS.ui.confirmModal;
const cliErrDetail = SMS.ui.cliErrDetail;
const cliFailLines = SMS.ui.cliFailLines;
const setBusyProgress = SMS.ui.setBusyProgress;
const hideBusy = SMS.ui.hideBusy;
/* 批次 3 续：skills 纯函数的垫片（调用点零改动） */
const skillCategory = SMS.skills.skillCategory;
const skillDisplayName = SMS.skills.skillDisplayName;
const nestedSkillName = SMS.skills.nestedSkillName;
/* 批次 3 续 2：更多 skills 纯函数 */
const _agentSkillsSummary = SMS.skills._agentSkillsSummary;
const deriveSkillCategories = SMS.skills.deriveSkillCategories;
const needFixSkillsFor = SMS.skills.needFixSkillsFor;
const restoreSkillUpdates = SMS.skills.restoreSkillUpdates;
const skillCat = SMS.skills.skillCat;
const skillPage = SMS.skills.skillPage;
const skillSeg = SMS.skills.skillSeg;
const skillStateFor = SMS.skills.skillStateFor;
const skillTriggers = SMS.skills.skillTriggers;
const skillUsage = SMS.skills.skillUsage;
const skillView = SMS.skills.skillView;
/* 批次 4：appearance 域垫片 */
const applyTheme = SMS.appearance.applyTheme;
const currentThemeMode = SMS.appearance.currentThemeMode;
const applyScale = SMS.appearance.applyScale;
const currentScale = SMS.appearance.currentScale;
const THEME_KEY = SMS.appearance.THEME_KEY;
const SCALE_KEY = SMS.appearance.SCALE_KEY;
const SCALE_OPTIONS = SMS.appearance.SCALE_OPTIONS;
/* 批次 7：首页偏好垫片 */
const homeView = SMS.appearance.homeView;
const setHomeView = SMS.appearance.setHomeView;
const homeType = SMS.appearance.homeType;
const setHomeType = SMS.appearance.setHomeType;
/* 批次 5：overlay 域垫片 */
const openOverlay = SMS.overlay.openOverlay;
const closeOverlay = SMS.overlay.closeOverlay;
const setupMenuA11y = SMS.overlay.setupMenuA11y;
const clearBanner = SMS.overlay.clearBanner;
const _bindBackdropClose = SMS.overlay._bindBackdropClose;
const _ensureDialogA11y = SMS.overlay._ensureDialogA11y;
const _normalizeFormModal = SMS.overlay._normalizeFormModal;
/* 批次 8：paging 域垫片 */
const loadPageSize = SMS.paging.loadPageSize;
const savePageSize = SMS.paging.savePageSize;
const paginationBar = SMS.paging.paginationBar;
const PAGE_SIZE_OPTIONS = SMS.paging.PAGE_SIZE_OPTIONS;
const PAGE_SIZE_DEFAULT = SMS.paging.PAGE_SIZE_DEFAULT;
/* 批次 9：mcp 域垫片 */
const _supportsMcp = SMS.mcp._supportsMcp;
const _mcpEndpointScope = SMS.mcp._mcpEndpointScope;
const needFixMcpFor = SMS.mcp.needFixMcpFor;
const mcpResultToTask = SMS.mcp.mcpResultToTask;
const AUTH_MODES = SMS.mcp.AUTH_MODES;

/* 批次 9：UI 辅助垫片 */
const _typeColor = SMS.ui._typeColor;
const dotFor = SMS.ui.dotFor;
const TYPE_COLORS = SMS.ui.TYPE_COLORS;
/* 批次 6：notice 域垫片 */
const progressBegin = SMS.notice.progressBegin;
const progressStep = SMS.notice.progressStep;
const progressFinish = SMS.notice.progressFinish;
const _progressInner = SMS.notice._progressInner;
const NOTICE_META = SMS.notice.NOTICE_META;
const _splitNotice = SMS.notice._splitNotice;
const _noticeStatsHtml = SMS.notice._noticeStatsHtml;
const renderNoticeBody = SMS.notice.renderNoticeBody;

/* 批次 3 状态垫片（试点：4 个）*/
Object.defineProperty(globalThis, "SKILL_SEG", {
  get() { return SMS.skillsState.SKILL_SEG; },
  set(x) { SMS.skillsState.SKILL_SEG = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_VIEW", {
  get() { return SMS.skillsState.SKILL_VIEW; },
  set(x) { SMS.skillsState.SKILL_VIEW = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_CAT", {
  get() { return SMS.skillsState.SKILL_CAT; },
  set(x) { SMS.skillsState.SKILL_CAT = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_PAGE", {
  get() { return SMS.skillsState.SKILL_PAGE; },
  set(x) { SMS.skillsState.SKILL_PAGE = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_UPDATES", {
  get() { return SMS.skillsState.SKILL_UPDATES; },
  set(x) { SMS.skillsState.SKILL_UPDATES = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_UPDATES_STORE", {
  get() { return SMS.skillsState.SKILL_UPDATES_STORE; },
  set(x) { SMS.skillsState.SKILL_UPDATES_STORE = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_UPDATES_CHECKED_AT", {
  get() { return SMS.skillsState.SKILL_UPDATES_CHECKED_AT; },
  set(x) { SMS.skillsState.SKILL_UPDATES_CHECKED_AT = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_CATEGORIES", {
  get() { return SMS.skillsState.SKILL_CATEGORIES; },
  set(x) { SMS.skillsState.SKILL_CATEGORIES = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_CAT_ORDER", {
  get() { return SMS.skillsState.SKILL_CAT_ORDER; },
  set(x) { SMS.skillsState.SKILL_CAT_ORDER = x; },
  configurable: true, enumerable: false,
});
Object.defineProperty(globalThis, "SKILL_STATUS", {
  get() { return SMS.skillsState.SKILL_STATUS; },
  set(x) { SMS.skillsState.SKILL_STATUS = x; },
  configurable: true, enumerable: false,
});

/* ── 弹层开合（原为 renderEndpointStatus() 的内部函数，v0.51.0 提到顶层）──
   为什么必须提上来：`closeModal()` 与 `hideBusy()` 在**顶层**调用
   `closeOverlay()`，而它此前只定义在 `renderEndpointStatus()` 的闭包里 ——
   顶层不可见，一调用就 `ReferenceError: closeOverlay is not defined`。

   后果很隐蔽：关闭弹框时 `modal.innerHTML = ""` 已执行，视觉上「关掉了」，
   随后抛错被全局 error 兜底捕获，用户只看到一条「操作失败」提示。
   单测查的是源码字符串、不执行代码，所以一直没暴露。

   这两个函数只依赖传入的 `el`，无外部状态，提到顶层是纯搬迁。 */

/* ── 批次 2 状态垫片：以访问器形式把 5 个交互状态转发到 SMS.ui ──
   为什么用访问器而不是直接改名：既有的 `clearInterval(_busyTimer)` /
   `_progressSteps.push(...)` 等 24 处读写点**全部无需改动**，
   而数据已经不在顶层裸变量里 —— 私有性由 SMS.ui 闭包保证。
   批次 8 会把这些读写点改为 `SMS.ui.xxx` 并删除本段。 */
["pendingConfirm", "progressSteps", "busyTimer", "busyPoll", "busyCancelled"]
  .forEach((name) => {
    const priv = "_" + name;
    Object.defineProperty(globalThis, priv, {
      get() { return SMS.ui[name]; },
      set(v) { SMS.ui[name] = v; },
      configurable: true,
      enumerable: false,
    });
  });

let SNAP = null;
  // GitHub 仓库预览结果（2026-11-15）：来源 + 技能清单，供勾选安装使用。
  let REPO_PREVIEW = { source: "", skills: [] };
// Git 技能源（2026-11-07）：登记表 + 最近一次检查结果。
let GIT_SOURCES = { loading: false, items: [], summary: null, error: "", adoptTried: false, autoAdopted: null, adoptError: "", loadedAt: 0 };
// 约束文件数据（v0.37.9）：主表的「约束」列与设置页逐 Agent 行共用。
let RULES_DATA = null;
let SHARED_RULES = null;
// 共享约束的逐 Agent 审计结果（cards / list 的「约束」列用它标出是否已含共享块）
let SHARED_AUDIT = null;
let RULES_ERROR = "";
// 端点连通性结果 —— **独立于审计快照 SNAP**。
// 审计只判配置（不探活），端点通断只由用户手动点「检查端点连通性」触发，
// 结果暂存在这里，不写回 SNAP，免得端点状态又渗回审计区的颜色。
let ENDPOINT_STATUS = null;
// 全量检查缓存的 3 维度 diff（--snapshot 输出，与托盘巡检同源；v0.30.0）
let SNAPSHOT_DIFF_CACHE = null;
// 技能更新检查结果（--market check；v0.31.0）：{skill: {state, local, remote, note}}
// 检查结果的持久化（2026-11-06 用户反馈「远端为什么又没有信息了」）。
//
// 原来 SKILL_UPDATES 只存在内存里，App 一重启就回到 null，整列变「-」。
// 用户只能凭记忆回想「我是不是没点过检查」。结果写入 localStorage，
// 启动时回填，并记住这份结果是什么时候查的。
let ENDPOINT_CHECKED_AT = 0;

// ---------------- theme（Light / Dark / System，参考 skills-manager 设置页） ----------------
window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
  if (currentThemeMode() === "system") applyTheme("system", false);
});
applyTheme(currentThemeMode(), false);

// ---------------- 界面缩放（scale）----------------
applyScale(currentScale(), false);

// 结果通知一律用弹框（v0.40.9 用户定案）：「整个项目都不允许使用这种吐司，
// 都必须使用弹框。弹框的样式必须按照统一的 UI 规范进行设置」。
//
// 保留 showBanner 这个名字与签名：57 个调用点全部不用改，语义也没变
// （「给用户一条结果通知」）。实现改为复用既有的 modalNotice —— 它已经是
// .cfm-card + .cfm-icon/.cfm-title/.cfm-msg/.cfm-btn-cancel 的规范弹框家族，
// 带 role="dialog"、焦点落到出口按钮，不需要再造一套。
//
// 为什么不再用顶部横幅：它是页面里的常驻元素，会顶开标题、在滚动时留在视野外，
// 而且没有关闭动作；规范里结果类反馈只有弹框一种形态（DESIGN.md §2.5b-2）。

// 通知正文拆分（v0.41.0）：把「发生了什么」与「接下来做什么」分开。
// 用户截图「信息太乱」的根源是两者写在同一句里，靠一个句号分隔——
//   「共享约束已保存（403 B）。写进各 Agent 请运行 --shared-rules-apply」
// 拆成：结论（.cfm-msg）+ 下一步（.notice-action，独立强调块）。
// 只在「第一个句号/分号后面还有内容」时拆，且后半句必须像动作。
// v0.40.9：横幅已移除，结果通知统一走弹框。保留空函数是为了让既有的
// 「操作前清掉上一次提示」调用点继续成立（弹框本来就是一次性、会自己关掉）。

// 把 `.modal-form` 的直接子节点重排成「头 / 身 / 尾」三段（v0.39.5）。
// 目的：操作按钮永远可见——此前整个弹框一起滚，按钮会被滚出视口。
// 只处理 `.modal-form`；`.ad-modal`（详情）与 `.cfm-card`（确认）有自己的骨架。

// 弹框无障碍语义统一补齐（v0.46.8）。
//
// 为什么放在这里而不是逐个模板手写：29 处弹框里只有 5 处手写了
// role/aria-modal/aria-label，其余 24 处是裸 <div class="modal">——屏幕阅读器
// 不会把它播报成对话框。新增弹框时抄旧模板就必然继续漏，和 _normalizeFormModal
// 同样的道理：结构性约束由 mountModal 统一保证，而不是靠每个调用点记得。
//
// 已手写的属性一律保留（不覆盖）：少数弹框的 aria-label 带具体名称，比兜底值更准。

// 点遮罩关闭（DESIGN.md §2.5b-4 的「关闭路径：Esc / 点遮罩 / 按钮」）。
//
// 此前只实现了 Esc（全局 keydown）与按钮，规范里承诺的「点遮罩」从未落地：
// 用户点空白处没有任何反应，只能去找 Esc 或按钮。
// 判定用 e.target === backdrop，点在弹框卡片内部不触发。

// U-5: Esc/backdrop 关闭确认框时须结算挂起的 confirm Promise，避免调用方 await 永久悬空。

/**
 * Custom confirmation dialog — replaces browser window.confirm().
 * Returns a Promise<boolean>. In browser preview mode, falls back to window.confirm().
 */
// 统一的信息弹框入口（DESIGN.md §2.5b-2，2026-11-05 用户要求）。
//
// 为什么不让各处继续用 showToast：本项目此前没有任何「信息用什么容器」的规定，
// 86 处反馈全靠**自动消失**的浮层。检查汇总、错误原因这类需要读完再判断的信息
// 几秒后就没，用户切回窗口时已错过，也无法复制回看。
//
// 与 runTaskModal / confirmModal 的分工：
//   - 结果通知（成功 / 失败 / 警告 / 汇总） → modalNotice（本函数，单出口）
//   - 需要用户做决定 → confirmModal
//   - 长任务过程 → runTaskModal / 行内状态（**不发 toast**）
//
// 走 mountModal 而不是直接写 innerHTML：必须 showModal() 进入 top layer，
// 否则会被同为 top layer 的其它层整个盖住（confirmModal 已有同样的教训）。
// 图标用内联 SVG，不用 emoji / 符号字（规范 3b：禁止 emoji 当 UI 图标；
// 符号字在不同字体下基线不一致，还会被 emoji 门禁判成图标）。
// 通知正文排版：多行文本按行渲染成列表，而不是一整块。
//
// 为什么：.cfm-msg 虽然带 white-space:pre-line，但当正文是「一句结论 + 一串
// 明细」（CLI 的 stderr、多源结果）时，整块读起来没有层次——用户分不清哪句是
// 结论、哪句是原因。这里把首行当引子，其余行做左缩进的小列表。

// 结构化通知（2026-11-08 用户截图反馈「没有排版」）。
//
// 规范 §2.9 早已写明结果弹框应是「结论 + 动作」，而不是一串计数；但调用方
// 把 `有更新 1 · 最新 149 · 未知 24 · 已卸载 7` 拼成一行塞进 message，视觉上
// 就是一片同权重的文字，扫不出重点，也看不出下一步做什么。
//
// 新增两个可选参数，把「数据」和「动作」从纯文本里拆出来：
//   opts.stats  = [{ label, value, tone? }]  → 渲染成 key/value 网格
//   opts.action = "一句可操作的下一步"        → 渲染成独立强调块
// 两者都不传时行为与从前完全一致（纯文本路径不变）。
/** 通知弹框里的统计卡 HTML（抽出来让 modalNotice 保持短小易读）。 */

// 「正在执行…」的过程反馈入口（DESIGN.md §2.5b-2 的例外项）。
//
// 不复用 toast：吐司会自动消失，长任务里用户既看不到进度也无法取消。
// 统一走已有的 showBusy —— 它是带计时与「取消」的进度层，比吐司更合适；
// 保留这个名字是为了让调用点语义清晰（「这里是过程反馈，不是结果通知」），
// 将来若换成按钮内的行内 spinner，只改这一处即可。
//
// 必须与 hideBusy() 成对使用：本函数打开的是**全屏 dialog**，忘了关就会锁死
// 整个界面（2026-11-06 用户实测：点刷新后进度框一直不走）。
// 调用约定：打开后立刻 try/finally，把 hideBusy() 放 finally —— 异常路径
// 同样要关，否则一次失败就永久锁屏。

// 进度弹框（DESIGN.md §2.5b-2，2026-11-05 用户要求）。
//
// 用户原话：「可以在弹框中进行进度的展示，每个操作都作为进度的一部分，只有
// 完整结束之后再关闭弹框」。
//
// 为什么不是「每次操作弹一次」：批量操作会连弹 N 个框，必须逐个关掉，而且弹框
// 本身就是结果 —— 过程仍然看不见。这里改成**一个框贯穿一次操作**：
//   progressBegin(标题)      → 打开，显示「0 / ?」
//   progressStep(文字, ok)   → 追加一条，可带 ok / err 标记
//   progressFinish(标题, ok, 明细) → **原地**把内容换成结果，同一个框，不关不重开
// 用户点「关掉」才关闭，所以「完整结束之后再关闭」成立。

// 结束：**原地**替换内容（progress-replace 是这条替换的落点标记），
// 绝不 closeModal 后再 mountModal —— 那样会闪两下，也违背「完整结束后再关闭」。

/**
 * 高风险条目强确认：必须逐字手输条目 key 才解锁删除按钮。
 * 复用 confirmModal 的样式类与 mountModal 挂载方式，不新造视觉与挂载机制。
 */

/**
 * 执行任务并用对话框展示「进度 → 结果」。
 * run: async () => ({ ok, message, detail })  其中 detail 可选，展示为等宽详情块。
 * 结束后调用 refresh 刷新快照。**调用点必须显式传入精确的 refreshBlocks([...])**；
 * 省略时的兜底也不再做全量审计（见下方 doRefresh），只做一次局部状态刷新。
 */


/* MCP 条目分类的中文标签（2026-12-03 i18n）。
   改 getter：本表在 IIFE 外，经 SMS.text.t 取翻译。 */
const CLASS_TRANSLATE = {
  get attached() { return SMS.text.t("mcp.attached"); },
  get legacy() { return SMS.text.t("mcp.legacy"); },
  get unmanaged() { return SMS.text.t("mcp.unmanaged"); },
};
const CLASS_COLOR = { attached: "ok", legacy: "err", unmanaged: "" };

// Skills 目录扫描状态：中文标签 + 色彩 class（correct=绿 / 需修复=红 / 指向异常=黄 / 跳过=灰）
// 每个 status 对应的「合并动作」说明（表格「合并后」列使用）

// ---------------- 图标库（内联 SVG，禁用 emoji 图标） ----------------
// 所有图标为装饰性（语义由相邻文本/aria-label 承担），统一 aria-hidden
// 避免读屏器把内联 SVG 当作独立可读节点播报。
const ICONS = {
  search: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="m21 21-4.3-4.3"/></svg>',
  // 统计行图标（2026-12-02）：star 与版本标签
  star: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="currentColor"><path d="m12 3 2.7 5.6 6.1.9-4.4 4.3 1 6.1-5.4-2.9-5.4 2.9 1-6.1L3.2 9.5l6.1-.9z"/></svg>',
  tag: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20.6 13.4 12 22l-9-9V4h9z"/><circle cx="7.5" cy="7.5" r="1.2"/></svg>',
  // 复制（2026-12-02）：路径项的次要动作
  copy: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>',
  // 在访达中显示：路径项的主动作
  reveal: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/></svg>',
  check: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 13 4 4L19 7"/></svg>',
  cross: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6l12 12M18 6 6 18"/></svg>',
  warn: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 9v4M12 17h.01"/><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0Z"/></svg>',
  info: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 8h.01M12 12v4"/></svg>',
  kebab: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="currentColor"><circle cx="5" cy="12" r="1.8"/><circle cx="12" cy="12" r="1.8"/><circle cx="19" cy="12" r="1.8"/></svg>',
  chev: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 6 6 6-6 6"/></svg>',
  box: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z"/><path d="m3.3 7 8.7 5 8.7-5"/><path d="M12 22V12"/></svg>',
  download: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="m7 10 5 5 5-5"/><path d="M12 15V3"/></svg>',
  edit: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/></svg>',
  grid: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>',
  external: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><path d="M15 3h6v6"/><path d="M10 14 21 3"/></svg>',
  // 合并结果表头用（替代此前的 emoji 🗑 / 🔄 / 📊 —— 规范 3b 禁用 emoji 当 UI 图标）
  trash: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M10 11v6M14 11v6"/></svg>',
  refresh: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-3-6.7"/><path d="M21 3v6h-6"/></svg>',
  chart: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 21h18"/><path d="M6 21V11M12 21V5M18 21v-7"/></svg>',
  // 列表行「技能目录」列用：已链接统一目录 / 独立目录 / 不适用。
  // 画法与来源沿用本文件既有图标（lucide 几何 + stroke-width 2 + round 端点），
  // 不自创路径 —— 规范 3b：UI 图标一律 SVG，不用 emoji。
  link: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>',
  folder: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>',
  minus: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/></svg>',
  // 「可悬停看说明」的可见提示标记（列头用）。
  // 为什么必须有它：`cursor: help` 在 macOS 的 WKWebView 里**不生效** —— WebKit 不渲染
  // help 光标（退化成普通箭头），用户实测反馈「问号没办法显示」。所以不能只靠光标暗示，
  // 要给一个真正画出来的问号图标。
  help: '<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M9.1 9a3 3 0 0 1 5.8 1c0 2-3 2.4-3 4"/><path d="M12 17h.01"/></svg>',
};
const iconForKind = (kind) => `<span class="pi-ico">${ICONS.grid}</span>`;

// ---------------- 本地存储辅助 ----------------

// 每页条数选项（全站统一，2026-11-06 用户要求「每一页显示几个这种配置」）。
//
// 位置很关键：必须定义在**第一个使用点之前**。本文件是单个顶层脚本，
// `const` 有暂时性死区 —— 第 3459 行的 `SKILL_PAGE_SIZE = loadPageSize(...)`
// 若跑在这些常量之前，会抛 ReferenceError 并让**整页脚本崩溃**
// （2026-11-06 实测踩中，E2E 测试抓出：所有按钮都失去响应）。
// 不提供「全部」：技能表可能数百行，全量渲染会让首屏卡住；如需看全部，用搜索/筛选。
// 持久化按「列表标识」分别记忆，避免改技能表把其他列表也改掉。

// ---------------- Toast 栈（参考 InstallToast：进度 → 完成） ----------------

// ---------------- ⌘K 命令面板（参考 CommandPalette：↑↓ Enter + 分组） ----------------
const KIND_RANK = { "页面": 0, "操作": 1, "技能": 2, "主题": 3 };
let PALETTE = { open: false, q: "", active: 0, items: [] };

// 全局键盘：⌘K 开关面板、Esc 逐级关闭、面板内 ↑↓/Enter
document.addEventListener("keydown", (e) => {
  const mod = e.metaKey || e.ctrlKey;
  if (mod && e.key.toLowerCase() === "k") {
    e.preventDefault();
    PALETTE.open ? closePop() : openPalette();
    return;
  }
  if (e.key === "Escape") {
    if (PALETTE.open || ($("pop-root") && $("pop-root").innerHTML)) { closePop(); return; }
    /* ESC 关闭所有浮层（2026-12-04）。
       ## 原来的 bug
       这里只 `closeModal()`，而它只管 `modal-root`。市场/来源/分析面板
       是**独立的 `<dialog>`**，ESC 不生效 —— 用户只能去点那个「关闭」按钮。
       ## 顺序：先关最上层的
       面板类（市场/分析/来源）> 通用 modal。否则 ESC 会先关掉底下那个， 
       而用户看到的是最上面那个没反应。 */
    const overlayIds = ["dsh-market-panel", "mcp-market-panel", "market-panel",
                        "provenance-panel", "insight-panel"];
    for (const id of overlayIds) {
      const el = $(id);
      if (el && (el.hasAttribute("open") || !el.classList.contains("hidden"))) {
        closeOverlay(el);
        return;
      }
    }
    closeModal();
    return;
  }
  if (PALETTE.open) {
    if (e.key === "ArrowDown") { e.preventDefault(); PALETTE.active = Math.min(PALETTE.active + 1, PALETTE.items.length - 1); renderPaletteList(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); PALETTE.active = Math.max(PALETTE.active - 1, 0); renderPaletteList(); }
    else if (e.key === "Enter") { e.preventDefault(); runPaletteItem(PALETTE.active); }
  }
});

// 弹出菜单为 position:fixed（视口定位），不随卡片滚动；滚动时立即收起，
// 避免菜单脱离所属卡片、悬空在错误位置。
window.addEventListener("scroll", () => {
  if ($("pop-root") && $("pop-root").innerHTML) closePop();
}, true);

// ---------------- 可折叠侧栏分组 ----------------


const kv = (k, v, mono) => `<div class="row"><span class="k">${escapeHtml(k)}</span><span class="v ${mono ? "mono" : ""}">${v}</span></div>`;
const settingsCard = (title, rowsHtml, extra) => `<div class="settings-card"><h4>${escapeHtml(title)}</h4><div class="rows" style="font-size:var(--fs-sm)">${rowsHtml}</div>${extra || ""}</div>`;

// ---------------- 概览 ----------------
// 端点探活的三态判定（总览卡与 MCP 面板共用，避免两处口径不一致）：
//   "ok"      —— initialize 与 tools/list 均通过，且没有错误
//   "fail"    —— 确实探活过但未通过（超时、鉴权、无工具等）
//   "unknown" —— 尚未探活（未开启 live_probe，或快照未携带 probe）
// 关键点：「未探活」不能算作「不正常」，否则会把没探测过的端点误报为故障。

// 从审计记录（per-record 的 mcp_initialize_ok / mcp_tools_list_ok）取同一套三态。
// 记录里没有错误文本，因此只区分「通过 / 未通过 / 无记录」。

// FEAT-6: IDE/Agent 面板的数据源。`is_agent === false` 的条目是「非 IDE/Agent 的
// 工具/管理器」（如 CC Switch：供应商切换器，同时是统一技能库的挂载点）——它们只在
// 技能审计里可见，不应被算进客户端数、类型分布或列表。旧快照无该字段，按「是 Agent」处理。

// S9：stat-card 的**唯一**实现。此前有两份手写：renderOverview 内的局部 card()
// 与 renderMergeChanges 内的字面量模板。必须放**顶层** —— 函数内的 const 对
// 其他顶层函数不可见，而 node --check 只查语法、查不出这种作用域错误。


// 共享约束（v0.40.7 定稿）：**只剩一个内容输入框**。
//
// 演进记录（每次都是用户纠正后的收敛方向）：
//   v0.40.0 全套面板（输入 + 逐 Agent 开关 + 逐行写入 + 状态表）
//   v0.40.5 整体删除 —— 删过头，输入框也没了
//   v0.40.6 找回输入框，但同步行 / 状态一览仍在
//   v0.40.7 只留红框里的部分：标题 + 约束内容输入框，归位到**设置页 IDE / Agent tab**
//
// v0.40.8 用户定案：「设置里应该只保存，不需要同步」。
// 设置页只负责**维护这段内容**；写进各 Agent 是一次独立动作，不在设置里做
// （同步能力仍在 CLI：--shared-rules-apply [CLIENT...]）。
// 各 Agent 是否已包含共享内容，看本页 Agent 列表「约束」列的颜色（绿 = 已含）。

// 概览渲染后初始化输入框（首次渲染才拉内容）

// ---------------- IDE / Agent ----------------

// 主页视图 / 分类筛选持久化（独立于设置页）
    // 主页卡片视图：按分类分组（与设置页同序同配色、组标题可折叠）

// 主页列表视图：紧凑表格（名称 / 类型 / 安装 / APP / CLI / CONFIG / Skills / MCP / 操作）

/** 显示表头说明气泡；内容按 `|` 分段，每段一行。
 *  以 `#` 开头的段是**图例行**：条目用 `;` 分隔，每条格式为
 *  「图标名.颜色类:标签」（图标名为空则渲染纯色点）。图例直接复用表内同款
 *  .al-ico 徽标与色点形态 —— 用户在气泡里看到的就是列里的真实渲染
 *  （2026-10-14 用户要求「弹出的内容中最好有图标作为图例」：
 *  文字描述"绿点 已安装"不如直接画出那枚图标直观，且能与列内一一对应）。 */


// 列表视图数字徽章气泡：按 kind（app/cli/config/mcp）取对应路径/端点展示，点击路径复制。

// 主页卡片：路径复制（kebab 菜单由全局委托 toggleAgentMenu 统一处理）
// 共享剪贴板复制：优先 async clipboard，失败回退 textarea+execCommand。


// ---------------- Skills ----------------

// 打开官网链接：桌面 App 走 open_url 命令，浏览器预览回退 window.open。


// 每页条数改为用户可配置（2026-11-06），按 "skills" 分别记住
let SKILL_PAGE_SIZE = loadPageSize("skills");
let _skillFilterSig;
// 分类固定顺序（与 SKILL_CATEGORIES 定义一致），用于筛选 chips 的稳定排序。
// 子 skill 相对路径 -> 展示名（取末段）+ 分类

// 同步状态格（DESIGN.md §2.3e，2026-11-06）。
//
// 代替原来的「本地 / 远端」两列日期。两列原本是**不同的量**
// （本地 = SKILL.md mtime，远端 = 上游仓库基准提交时间），并排显示会被读成
// 「本地旧、远端新」。这里只回答一个问题：**这个技能和上游谁新**。
//
// 三态（外加两态）：远端较新 / 本地较新 / 一致 / 未知 / 未检查。
// 具体日期降级到 title，需要时悬停可查。
// 启动时回填上次的检查结果（2026-11-06）。
//
// 不回填的表现是：每次重启 App，技能表「同步」列全变「未检查」，
// 用户以为工具又坏了。回填后至少能看到「上次查的结论」，并把时间放进 title。



// 技能表分页：统一走 paginationBar（2026-11-06）。page 传 0 基。





// ---------------- skill 级操作：备份 / 导出 / 重命名 / 软删除 ----------------





// ---------------- MCP 端点凭据（设置页 · v0.31.4 之后） ----------------
// 表格一屏列出所有端点：模式 / 来源 / 状态 / 操作（检测、存入、移除）。
// 只有 keychain / file 两种模式能「存入」——env 由用户自己的 shell 管，
// token 明文走端点编辑弹窗。

// 读取状态（不读凭据内容：钥匙串读取会弹授权，只在用户点「检测」时才读）

// 「检测」：真正读一次凭据（钥匙串会弹系统授权），把是否取得到反馈给用户

// 「存入」：把用户输入的凭据写进端点声明的来源（钥匙串 / 文件），再刷新状态

// ---------------- 端点库（设置页内嵌） ----------------

// ---------------- MCP（业务视图） ----------------








// 客户端是否具备 MCP 能力。
//
// 能力与「本工具能否自动写入其配置」是两件事（2026-11-12 拆分）：
//   * supports_mcp      产品是否支持 MCP —— 后端显式声明优先；
//   * auto_configurable 是否有可写配置文件 —— 决定能否「一键修复 / 回流」。
// 旧快照没有这两个字段时，按 config_path 是否为空回退（保持历史行为）。

// 能否由本工具自动写入配置。没有 config_path 的客户端只能由用户在应用内手动接入。

// 支持 MCP 但只能手动接入（如 ima.copilot 的 MCP 广场）。

// ---------------- MCP 端点计数口径（唯一真源） ----------------
//
// 判据是**端点库全集**，不是客户端申报的 mcp_attach 列表。
//
// 为什么（2026-11-22 实测事故）：Codex 申报 mcp_attach=['K8s']，但配置里
// 实际还挂着 hermes-home（条目名 hermes）。旧口径拿申报数当分母，于是
// 分母被缩成 1、分子也是 1 → 显示绿色 1/1，用户看到的结论是「全挂上了」，
// 而真实情况是少挂/漏报了一个端点。**漏报会让分母自己缩小，从而骗过检查。**
//
// 这与 2026-11-16 修的 VS Code 0/2 是同一设计缺陷的两个方向：
// 那次是「该算的没算进去」（分母偏大→恒 0/2），这次是「申报少了分母就缩小」
// （→恒满分）。两者都源于分母取自「人申报了什么」而非「端点库里有什么」。
//
// 申报列表仍然有用：它表达「这个客户端**期望**挂哪些」，用于区分「本来就
// 不该挂」与「该挂但没挂」。因此本函数返回的 denominator 是端点库全集，
// declared 单独保留，供提示文案说明差异。

// ---------------- 设置（通用配置） ----------------
// IDE/Agent 分页
let _agentsPage = 0;
let _agentsView = loadStore("agent-view", "cards"); // cards | list
let _agentsTypeFilter = loadStore("agent-type-filter", "all"); // all | 具体分类

// 全站唯一的分页组件（DESIGN.md §2.5d，2026-11-06 统一）。
//
// 改造前项目里有 4 处、3 种分页：`.pagination`（有页码）与另外两套只有
// 上一页/下一页的实现（已删除）。用户截图指出后者**没有页码可点**，
// 只能一页页翻。现在全部走这一个函数。
//
// 设计取舍（管理台，非落地页）：
// - 页码是最主要的跳转方式，永远可见；上一页/下一页只是补充；
// - 页码窗口：当前页前后各 2 页，两端保留，中间用省略号，避免 13 页铺满一行；
// - `page` 用 0 基（内部状态），`data-sp` 也传 0 基；显示时 +1；
// - 只有一页时不渲染（返回空串，调用方负责隐藏容器）；
// - 单个按钮的文字只有数字或箭头，不塞计数文案，计数单独放 `.pg-info`。
//
// 交互协议：调用方监听自己容器内 `[data-sp]` 的 click，读 dataset.sp 作为 0 基页码。
const PAGINATION_WINDOW = 2;



// "#RRGGBB" / "#RGB" -> "rgba(r,g,b,alpha)"；非 hex 返回 null（回退到默认软色）。

// 完整列出某类默认路径（不截断）；空数组显示占位（表示注册表未收录该默认项，而非检测本机）。
// 长路径在卡片里会被 ellipsis 截断（用户反馈「显示不全」）。
// 只缩写**固定前缀**，保留有辨识度的中段与文件名；完整路径仍在 title 里。



// ---- 设置页卡片的「能力摘要」构造（与详情弹窗同源字段） ----
// 用户要求（2026-10-12）：详情里的内容要在卡片/列表上直接可见，而不是必须点进去。
// 这里只做**摘要**（计数 + 关键路径 + 状态标签），完整清单仍在详情里，避免卡片过高。


// 约束文件摘要（v0.38.0）：合并进 Agent 卡片 / 列表行，不再单独开卡。
// 有官方约定的客户端显示「N/M」徽标 + 「查看」；无约定的返回空串（该行不出现）。


// 系统文件/目录选择器（v0.39.2）：路径字段此前只能手输，用户要求「加类似浏览的按钮，
// 通过 GUI 选电脑上的文件」。Tauri v2 的 dialog 插件已注册（lib.rs + capabilities），
// 且 withGlobalTauri=true，所以直接调 window.__TAURI__.dialog.open。
// 浏览器预览态没有该对象，返回 null，调用方保持原值不变。
let _homeCache = null;

// 从当前值推出「选择器该打开哪个目录」（v0.39.4 用户：不该每次都落到 Documents）。
// 目录字段直接用值本身；文件字段取所在目录；命令名（不含 /）推不出，返回 null。


// ---------------- Agent 设置子页面 ----------------

// 后台巡检状态：由 CLI --get-setting 填充（renderSettings 会读它渲染）。
//
// ⚠️ 这里**只用字面量初始化**，不要引用 PATROL_INTERVAL_DEFAULT —— 该常量声明在
// 下方（与 USAGE_AUTO_* 常量放一起），而 `let x = CONST` 会在**声明前**求值，
// 触发 TDZ：`Cannot access 'PATROL_INTERVAL_DEFAULT' before initialization`，
// 整个顶层脚本抛错、**所有按钮失效**（实测由 test_dashboard_scope 的 node harness
// 抓到；静态检查与 54 条设计门禁都看不出这类问题）。数值与常量保持一致即可。
let _patrolEnabled = false;
let _patrolInterval = 15;   // = PATROL_INTERVAL_DEFAULT（见下方常量）

// 从 CLI 拉取真实值（唯一事实来源）。失败时保留上次值并提示，不静默假装成功。

// 写入走 CLI（带备份 → 原子写 → 校验 → 回滚）；成功后重新拉取以确认落盘值，
// 而不是直接把本地变量当成已生效 —— 否则 CLI 钳位（如最小值 5）会被界面掩盖。

// 自动统计配置：声明必须在 renderSettings（会读它渲染设置项）之前。

// 后台巡检（定时检查）配置。与「自动统计」不同：它**不是** localStorage 偏好，
// 而是写进 config.yaml 的 settings 段（patrol_enabled / patrol_interval_minutes），
// 因为 Rust 托盘的「后台巡检」勾选项也是读同一份值 —— 两处必须同源，
// 否则托盘显示"已开"而实际没跑（或反之）。CLI 的 --get-setting/--set-setting
// 是唯一事实来源，GUI 只做透传（写操作仍走 CLI 的备份→原子写→校验链）。
const PATROL_INTERVAL_OPTS = [5, 15, 30, 60, 120];
const PATROL_INTERVAL_MIN = 5;      // CLI 侧同样钳到 >=5（见 scan.py --set-setting）
const PATROL_INTERVAL_DEFAULT = 15;


// ---------------- DSH 插件（v0.31.4） ----------------
// 数据来自 --dsh-plugins（只读）。三种状态必须分开显示，因为它们对应三件不同的
// 事：enabled（现在真的会被加载）/ installed（装了但没进 bundles，不会加载）/
// broken（本地 link 目标已不存在，DSH 启动会载入失败）。
// patch 层只显示结构统计：**config 值里有明文 apiKey，一律不渲染**。
let DSH_DATA = null;

/* DSH 插件状态（2026-12-03 i18n）。
   label / hint 改成 getter：本表在 IIFE 外定义，取不到 IIFE 内的 `t`，
   经 `SMS.text.t` 桥接。写死中文字面量会让切英文后状态列仍是中文。 */
const DSH_STATE_META = {
  get enabled() {
    return { label: SMS.text.t("dsh.enabled"), cls: "ok",
             hint: SMS.text.t("dsh.hintEnabled") };
  },
  get installed() {
    return { label: SMS.text.t("state.disabled"), cls: "warn",
             hint: SMS.text.t("dsh.hintInstalled") };
  },
  get broken() {
    return { label: SMS.text.t("dsh.broken"), cls: "err",
             hint: SMS.text.t("dsh.hintBroken") };
  },
};

const DSH_KIND_LABEL = {
  // 后端的 kind 是英文枚举（builtin / local / registry），这里翻译成界面文案。
  // 用 getter 而非字面量：映射表在 IIFE 外定义时字典还没加载，
  // 写死中文会让切英文后类型列仍是中文（真机实测过）。
  get builtin() { return SMS.text.t("dsh.kindBuiltin"); },
  get local() { return SMS.text.t("dsh.kindLocal"); },
  get registry() { return SMS.text.t("dsh.kindRegistry"); },
};

// 侧栏徽标：DSH 插件与其他四项口径一致 —— 显示「该页要管理的对象总数」，
// 即 summary.plugins（= 已启用 + 装了未启用 + 来源失效）。
// 与 Skills/MCP 不同的是：本页数据不在主快照里，进页才按需拉取，所以
// 未进页前徽标停在初始 0。读取失败或没有 profile 时显示普通连字符「-」而不是 0，
// 否则「0 个插件」会被误读成「装了但一个都没有」。
// 用「-」而非 em-dash：DESIGN.md §3 明确禁用 em-dash 作可见文案（正文、标签、
// 按钮一律用普通连字符）。这里虽只有一个字符，仍属可见文案，一并守规。
// DSH 徽标的「只取计数」入口：启动时与每次刷新快照后各拉一次。
//
// 为什么需要它（2026-11-05 用户反馈）：管理组五项里只有 DSH 插件显示 `0`，
// 其余四项启动即有数字 —— 因为徽标此前停在 HTML 里写死的初值上，而真实值是 16。
// `0` 不是「还没加载」的占位符，它明确声称「一个插件都没有」，是错误信息。
// 旧实现把这件事归为「可接受的过渡态」（DESIGN.md §2.3g 特例1），但同组四项
// 都在启动时就有值，一项显示假 0 只会让人以为数据没读到。
//
// 与 loadDshPlugins 的分工：本函数**不渲染整页**（没进页时画 DOM 是白费），
// 只取 summary 更新徽标；进页仍走 loadDshPlugins 拉全量并渲染。
let DSH_NAV_LOADED = false;





// 设置页子页切换
let _settingsTab = "general";   // 默认「通用」标签（2026-12-05 语义对齐）


// ---------------- page switching ----------------
const PAGES = {
  overview: "page-overview", agents: "page-agents", skills: "page-skills",
  mcp: "page-mcp", changes: "page-changes",
  dsh: "page-dsh", advisor: "page-advisor", settings: "page-settings",
};
let ACTIVE_PAGE = "overview";
document.querySelectorAll(".nav-item").forEach((btn) => {
  btn.addEventListener("click", () => switchPage(btn.dataset.page));
});
document.querySelectorAll("#settings-tabs .settings-tab").forEach((btn) => {
  btn.addEventListener("click", () => switchSettingsTab(btn.dataset.stab));
});

// ---------------- Tauri bridge ----------------
/* JS 运行期错误留档（2026-12-08）。
   诊断功能要能回答「界面为什么空白」—— 而模板字符串语法错、
   null 引用这类问题只在运行期暴露，控制台用户看不到。
   这里只留最近 8 条，且**自己绝不抛错**（否则会递归）。 */
/* 不挂 window：命名空间预算要求所有内部状态留在 IIFE 里。 */
let _JS_ERRORS = [];
/* 落盘（2026-12-14）：`_JS_ERRORS` 原本只在内存里，排查时看不到 —— 冷启动
   白屏时既无 devtools、模态框又在 top layer 里读不到。这里同步写进 localStorage，
   直接读 WebKit 的 localstorage.sqlite3 就能拿到真实的 JS 异常。 */
function _persistJsErrors() {
  try { localStorage.setItem("sms.jsErrors", JSON.stringify(_JS_ERRORS)); } catch (_) { /* 存不下就算了 */ }
}
window.addEventListener("error", (e) => {
  try {
    const msg = (e && (e.message || (e.error && e.error.message))) || "unknown";
    _JS_ERRORS.push(String(msg).slice(0, 200));
    if (_JS_ERRORS.length > 8) _JS_ERRORS.shift();
    _persistJsErrors();
  } catch (_) { /* 埋点本身不能失败 */ }
});
window.addEventListener("unhandledrejection", (e) => {
  try {
    const r = e && e.reason;
    const msg = (r && (r.message || r)) || "unknown";
    _JS_ERRORS.push("rejection: " + String(msg).slice(0, 180));
    if (_JS_ERRORS.length > 8) _JS_ERRORS.shift();
    _persistJsErrors();
  } catch (_) { /* 同上 */ }
});

const tauriInvoke = window.__TAURI__ && (
  (window.__TAURI__.core && window.__TAURI__.core.invoke) || window.__TAURI__.invoke
);

// 本次任务是否被「取消」按钮终止：runCli 的调用方据此给出"已取消"而不是"失败"。

// 进度条宽度一律走 CSSOM（el.style.width）：CSP 的 style-src 只管 HTML 里的
// style 属性，不管 CSSOM 赋值。反过来写 style="width:.." 会被静默丢掉，
// 表现就是"所有条一样长"——这个坑踩过一次，不再踩第二次。



// 关闭/取消进度框 = 立刻终止正在运行的子进程（不是"眼不见为净"）。
(function bindBusyCancel() {
  const bc = $("busy-cancel");
  if (bc) bc.addEventListener("click", cancelBusy);
  // <dialog> 原生支持 ESC 关闭。进度框的语义是"关闭即终止"，
  // 所以把 ESC 拦下来转成取消——否则 ESC 会收起进度框却让扫描继续跑。
  const root = $("busy-root");
  if (root && root.addEventListener) {
    root.addEventListener("cancel", (e) => {
      if (e && e.preventDefault) e.preventDefault();
      cancelBusy();
    });
  }
})();

  // ---------------- 使用统计的定时自动刷新（后台任务） ----------------
  // 统计要通读约 2400 个会话日志（实测 30 秒以上），所以它不该是"打开才跑"的
  // 前台动作，而应是常驻后台的定时任务：APP 开着就按间隔静默刷新，
  // 用户打开弹窗时看到的永远是最近一次结果。
  function usageAutoMinutes() {
    const n = parseInt(loadStore(USAGE_AUTO_KEY, String(USAGE_AUTO_DEFAULT)), 10);
    return USAGE_AUTO_OPTS.indexOf(n) >= 0 ? n : USAGE_AUTO_DEFAULT;
  }

  function setUsageAutoMinutes(min) {
    const v = parseInt(min, 10);
    saveStore(USAGE_AUTO_KEY, String(USAGE_AUTO_OPTS.indexOf(v) >= 0 ? v : USAGE_AUTO_DEFAULT));
    setSegActive($("usage-auto-seg"), usageAutoMinutes(), "usageAuto");
    scheduleUsageAutoRefresh();
  }

  let _usageAutoTimer = null;

  function scheduleUsageAutoRefresh() {
    if (_usageAutoTimer) { clearInterval(_usageAutoTimer); _usageAutoTimer = null; }
    const min = usageAutoMinutes();
    if (!min) return;                     // 0 = 关闭
    _usageAutoTimer = setInterval(() => {
      // 有前台任务在跑（进度框开着）就跳过这一轮：统计要读上千个文件，
      // 和用户正在等的操作抢 IO 只会让两边都变慢。
      const busyEl = $("busy-root");
      if (busyEl && !busyEl.classList.contains("hidden")) return;
      runSkillInsight(null, { silent: true, busy: false });
    }, min * 60 * 1000);
  }

  // 启动时先补一次，让"刚打开 APP"就有近数据；延迟避开启动扫描的 IO 高峰。
  setTimeout(() => {
    const busyEl = $("busy-root");
    if (!(busyEl && !busyEl.classList.contains("hidden"))) {
      runSkillInsight(null, { silent: true, busy: false });
    }
  }, 8000);

  // progress：给长耗时调用挂进度对话框。hideBusy 放 finally —— 异常路径也必须收，
// 否则对话框卡死全屏锁输入（没有比"关不掉的进度框"更糟的反馈）。

// 首屏骨架（v0.47.0 评审 P1-5）：此前只有 agents-list 有占位，
// skills / mcp / dsh 三个页面在 CLI 返回前是空白直出 —— 数据慢时用户看到的是
// 「页面坏了」而不是「正在加载」。现在四个数据页各自按自己的最终形状给占位。



// ---------------- write actions ----------------
let LOADING = false;
// ---------------- 局部刷新（只刷新该操作产生的内容） ----------------
//
// 用户要求：任何操作与「重新刷新整份审计」没有必然联系。操作结束之后，只需刷新
// **该操作所产生的那一块**。整份审计（--management 全量）要重扫全部技能与客户端
// （快照约 556KB，其中 skills+mcp 占 427KB）；而改一个端点只需取端点库本身
// （实测 0.26 秒）。
//
// 耗时的历史变化（2026-10-08 实测复核）：全量一度要 18 秒，其中绝大部分并非扫描
// 本身（``run_scan`` 只要 0.05 秒），而是 ``repo_skill_names`` 缺少缓存导致的重复
// 遍历 —— 该缺陷已在 097ad39 修复。现在全量约 1.4 秒、``--only agents,mcp`` 约
// 1.4 秒、``--only endpoints`` 约 0.9 秒。注意：**局部刷新至今仍省不下多少扫描
// 时间**，因为 ``core/management_snapshot.py`` 的 ``_ONLY_NO_SCAN`` 只含
// ``endpoints``，含 agents/skills/mcp 的 ``--only`` 依旧要完整扫描（那几块的数据
// 来源就是扫描结果，跳过会得到错误的空数据而非「更快」）。局部刷新的价值在于
// **不重扫语义**与更小的返回体，而非数量级的提速。
//
// 与后端的契约：``--management --only <blocks>`` 只返回被请求的块，
// **未请求的块不出现**（而不是出现空值），因此前端能区分「这块没刷新」与
// 「这块是空的」。
// 把局部快照合并进 SNAP。
//
// **必须是深合并**：``--only endpoints`` 只返回 ``mcp.endpoints``，若在此处整块
// 覆盖 ``SNAP.mcp``，就会把没请求的 ``endpoint_status`` / ``clients`` 一起抹掉，
// 面板会突然空掉。对象逐子键覆盖、数组整体替换，正好符合「只动返回的部分」。

// 只重取指定块并只重渲染受影响的面板；不触碰审计结论的其余部分。


// 刷新审计：按钮进入 loading 态 + 防重复点击，重新拉取管理快照。
// 快照是整份的（概览/IDE-Agent/Skills/MCP 同源），故各页共用此逻辑；toast 文案
// 直接复用按钮自身的标签（去掉「刷新」前缀后回填），避免写死「刷新审计」而在
// Skills 页对不上——也不做「刷新」+标签的拼接，否则「重新扫描」会变成
// 「正在刷新重新扫描…」这种病句。

// 端点连通性检查：走**独立出口** ``--endpoint-status``，不再借道 --management。
//
// v0.24.0 复审后修正：审计已改为**只判配置**（--management 的 live_probe 关闭），
// 所以原先「重新探活 = 重跑 loadManagement()」的做法已**不再探活** ——
// 按钮点了只刷新配置，用户会以为端点被检查过。这里改调独立的连通性命令，
// 它才是真正发起 initialize + tools/list 的那条路径。
//
// 结果只更新 ENDPOINT_STATUS 并重绘**端点状态区**，不触碰审计区的颜色：
// 全量检查（v0.30.0，用户反馈「首页的检查应该显示后台全量检查的内容，
// 和状态栏的功能统一」）：跑与托盘后台巡检**同一条** --snapshot 命令
// （3 维度变更对比，结果天然同源——概览页显示的变更 ⇔ 托盘红点），
// 再加端点库整体探活。端点通断与配置审计仍是两件独立的事（互不影响）。

// 渲染「端点状态」区。**只画端点连通性**，不碰审计区的任何元素。
//
// 三种呈现，全部以「未检查」为默认（绝不把「没测过」画成「正常」）：
//   ok      → 绿色，列出工具数/耗时/检查时间
//   failed  → 红色，列出具体错误
//   未检查  → 灰色，提示「尚未检查，点按钮开始」

  // ---------------- 技能使用统计（FEAT-10） ----------------
  // 判据全部在后端（core/skill_usage.py）：只认工具调用记录里的技能路径。
  // 前端只负责窗口选择与渲染，不重复实现任何判定逻辑。
  let USAGE_DATA = null;
  // 两份结论的状态必须一起声明在启动预热之前：预热会在顶层调用 applyInsight，
  // 声明若在预热之后，有缓存的用户一开 APP 就命中 TDZ 抛 ReferenceError。
  let ADVICE_DATA = null;
  let USAGE_DAYS = 30;

  // ---------------- 统计结果缓存 ----------------
  // 全量扫描要通读上千个会话文件（实测约 2400 个 / 30 秒）。每次打开弹窗都重扫
  // 是纯浪费，所以结果按「窗口天数」缓存：打开先秒出上次结果，后台再静默刷新，
  // 只有缓存过期（或用户点「重新统计」）才真的重新跑一遍。
  // 一次扫描的两份结论存在同一条缓存里：分开存会出现"统计是新的、建议是旧的"
  // 这种自相矛盾的状态，而它们本来就来自同一份会话日志汇总。
  const INSIGHT_CACHE_KEY = "sms.insight.cache.v1";
  const USAGE_TTL_MS = 10 * 60 * 1000;
  let INSIGHT_TAB = "usage";

  function readInsightCache(days) {
    try {
      const raw = window.localStorage && window.localStorage.getItem(INSIGHT_CACHE_KEY);
      if (!raw) return null;
      const all = JSON.parse(raw);
      const hit = all && all[String(days)];
      if (!hit || !hit.data) return null;
      return hit;
    } catch (e) { return null; }
  }

  function saveInsightCache(days, data) {
    try {
      if (!window.localStorage) return;
      const raw = window.localStorage.getItem(INSIGHT_CACHE_KEY);
      const all = raw ? JSON.parse(raw) : {};
      all[String(days)] = { ts: Date.now(), data: data };
      window.localStorage.setItem(INSIGHT_CACHE_KEY, JSON.stringify(all));
    } catch (e) { /* 隐私模式/超配额：缓存失败不影响本次展示 */ }
  }

  function insightCacheFresh(hit) {
    return !!hit && (Date.now() - (hit.ts || 0)) < USAGE_TTL_MS;
  }

  /* 2026-12-14 删除：启动时预热 insight 缓存。原代码是顶层立即执行：

         const _bootHit = readInsightCache(USAGE_DAYS);
         if (_bootHit) applyInsight(_bootHit.data, _bootHit.ts);

     ## 为什么必须删（真机根因）
     `applyInsight` 会经 `t()` 读 `I18N`，而 `let I18N` 的声明在文件后段
     （i18n 模块处）。只要本机 localStorage 里**有** insight 缓存，这里就抛：

         ReferenceError: Cannot access 'I18N' before initialization

     这是**顶层同步异常** —— 整个脚本当场中断，末尾的启动 IIFE 永不执行，
     于是页面停在静态占位：页脚 `…`、侧栏计数全 0、概览无统计卡、设置页空白，
     而且没有任何错误提示（错误横幅本身要靠 JS 才渲染得出来）。

     ## 为什么只有部分设备出现
     这行只在 `_bootHit` 非空时才调用 `applyInsight`。**用过一段时间、
     localStorage 里攒下 insight 缓存**的设备必现；全新安装、缓存为空的设备
     不会走到这里，所以看起来"其他设备是好的"。

     ## 为什么删掉不损失功能
     `toggleInsightPanel()` 打开面板时自己会 `readInsightCache(USAGE_DAYS)`
     并渲染，这里的预热本来就是冗余的。 */

  function usageSince(days) {
    if (!days) return null;
    const d = new Date(Date.now() - days * 86400000);
    return d.toISOString().slice(0, 10);
  }

  // 浮层统一开关。真实环境走原生 <dialog>.showModal()：元素进入 top layer，
  // 层级"永远在最前端"由规范保证，不依赖任何祖先的层叠上下文（.shell / main 都带 z-index）。
  // 没有 showModal 的环境（离线校验用的 DOM 桩）退回 .hidden 类切换；
  // .hidden 始终与 [open] 同步，两套路径行为一致。
  // 使用统计与整理建议合并为一个面板：两者的结论共用同一份会话日志汇总
  // （整理建议的保留者打分与零触达判定都来自它），拆成两个按钮等于把同一份
  // 上千个日志文件的扫描做两遍。现在只有一个入口、一个出口、一次扫描。
  function toggleInsightPanel(show) {
    const el = $("insight-panel");
    if (!el) return;
    const open = show === undefined ? el.classList.contains("hidden") : show;
    if (open) openOverlay(el); else closeOverlay(el);
    if (!open) return;
    setInsightTab(INSIGHT_TAB);
    setSegActive($("insight-seg"), USAGE_DAYS);
    // 打开即出结果：有缓存直接渲染（含整理建议），不发起任何扫描，
    // 用户点开就看得到，不需要先等 30 秒以上。
    const hit = readInsightCache(USAGE_DAYS);
    if (hit) {
      applyInsight(hit.data, hit.ts);
      // 过期只做后台静默补，不弹框、不打断阅读。
      if (!insightCacheFresh(hit)) runSkillInsight(null, { silent: true, busy: false });
      return;
    }
    // 首次无缓存：行内提示即可。这是后台定时任务负责的事，不该弹全屏框
    // 让用户先关掉一个对话框才能看数据。
    runSkillInsight(null, { silent: false, busy: false });
  }

  function setInsightTab(tab) {
    INSIGHT_TAB = tab === "advice" ? "advice" : "usage";
    const u = $("usage-results"), a = $("advice-results");
    if (u) u.classList.toggle("hidden", INSIGHT_TAB !== "usage");
    if (a) a.classList.toggle("hidden", INSIGHT_TAB !== "advice");
    document.querySelectorAll("[data-insight-tab]").forEach((b) => {
      b.classList.toggle("active", b.dataset.insightTab === INSIGHT_TAB);
    });
  }

  // 把一次扫描的两份结论落到位：渲染 + 记时间戳（面板顶部显示数据年龄）。
  function applyInsight(data, ts) {
    if (!data) return;
    const u = data.usage, a = data.advice;
    if (u && !u.error) { USAGE_DATA = u; renderUsage(u); }
    else if (u && u.error) {
      const out = $("usage-results");
      if (out) { out.innerHTML = ""; out.appendChild(usageLine("统计失败：" + u.error, "err")); }
      setInsightStatus("");
    }
    if (a && !a.error) { ADVICE_DATA = a; renderAdvice(a); }
    else if (a && a.error) {
      const out = $("advice-results");
      if (out) { out.innerHTML = ""; out.appendChild(usageLine("分析失败：" + a.error, "err")); }
      setInsightStatus("");
    }
    setInsightAge(ts || Date.now());
  }

  // 面板顶部显示"数据是多久前的"，让"直接看结果"这件事对用户可见，
  // 而不是让他怀疑看到的是不是旧的。
  function setInsightAge(ts) {
    const el = $("insight-age");
    if (!el) return;
    if (!ts) { el.textContent = ""; return; }
    const mins = Math.floor((Date.now() - ts) / 60000);
    el.textContent = mins < 1 ? "刚刚统计" : (mins < 60 ? mins + " 分钟前统计" : Math.floor(mins / 60) + " 小时前统计");
  }

  function setInsightStatus(text) {
    const el = $("insight-status");
    if (!el) return;
    if (el.textContent === text) return;
    el.textContent = text || "";
  }

  // 统一取数：一次 --skill-insight 同时拿到 usage 与 advice。
  // opts.force 只有"强制重新统计"才为真：其余情况一律走缓存，
  // 后台定时任务负责保持缓存新鲜。
  async function runSkillInsight(btn, opts) {
    const o = (typeof opts === "boolean") ? { silent: opts } : (opts || {});
    const silent = !!o.silent;
    const force = !!o.force;
    // 强制重算才显示可取消的进度框（用户主动发起、愿意等）；
    // 自动/打开面板时一律静默，避免"点开就要等 30 秒"。
    const withBusy = o.busy === undefined ? (force && !silent) : !!o.busy;
    if (btn) btn.disabled = true;
    if (!silent) setInsightStatus(force ? "正在重新统计…" : "统计中… 首次需要通读会话日志");
    const args = ["--skill-insight", "--format", "json"];
    // 冻结本次查询的窗口：await 期间用户可能切换 USAGE_DAYS。
    // 不冻结会把「7 天的结果」写进「30 天的缓存」并渲染，
    // 两个窗口的结论互相覆盖且不可自愈（评审 M2）。
    const windowDays = USAGE_DAYS;
    const since = usageSince(windowDays);
    if (since) args.push("--usage-since", since);
    const res = await runCli(args, withBusy
      ? "重新统计技能使用与整理建议：通读会话日志并配对（约 1 分钟）" : null);
    if (btn) btn.disabled = false;
    if (res && res.cancelled) {
      if (!silent) setInsightStatus("已取消本次统计");
      return;
    }
    if (!res || res.code !== 0) {
      if (silent) return;
      setInsightStatus("");
      const out = $("usage-results");
      if (out) out.appendChild(usageLine("统计失败：" + ((res && res.stderr) || "无返回").slice(0, 200), "err"));
      return;
    }
    let data = null;
    try { data = JSON.parse(res.stdout || "{}"); }
    catch (e) { data = null; }
    if (!data || data.error) {
      if (silent) return;
      setInsightStatus("");
      const out = $("usage-results");
      if (out) out.appendChild(usageLine("统计失败：" + ((data && data.error) || "返回数据无法解析"), "err"));
      return;
    }
    setInsightStatus("");
    saveInsightCache(windowDays, data);   // 用冻结值，不用全局
    applyInsight(data, Date.now());
  }

  function usageLine(text, kind) {
    const div = document.createElement("div");
    div.className = "market-line" + (kind ? " " + kind : "");
    div.textContent = text;
    return div;
  }

  function fmtNum(n) {
    return (Number(n) || 0).toLocaleString("en-US");
  }

  function usageCell(num, lbl, cls) {
    return `<div class="us-cell"><div class="us-num${cls ? " " + cls : ""}">${num}</div><div class="us-lbl">${lbl}</div></div>`;
  }

  // 分段控件高亮：按 data 属性名取值，默认 data-win（统计窗口）。
  // 新增分段控件时传 attr，避免为了复用再去写第二个几乎相同的函数。
  function setSegActive(container, value, attr) {
    if (!container) return;
    const key = attr || "win";
    Array.prototype.forEach.call(container.children, (b) => {
      const v = b.dataset ? b.dataset[key] : "";
      if (String(v) === String(value)) b.classList.add("active");
      else b.classList.remove("active");
    });
  }

  function renderUsage(data) {
    const summary = data.summary || {};
    const out = $("usage-results");
    if (!out) return;
    out.innerHTML = "";
    setInsightStatus("");
    const installed = summary.installed || 0;
    const loaded = summary.loaded || 0;
    const never = summary.never_used || [];
    const winLabel = data.since ? `自 ${data.since}` : "全部时间";

    const strip = document.createElement("div");
    strip.className = "usage-strip";
    strip.innerHTML = [
      usageCell(fmtNum(installed), "已装技能", ""),
      usageCell(fmtNum(loaded), "被加载", "ok"),
      usageCell(fmtNum(never.length), "零触达", never.length ? "err" : "ok"),
      usageCell(fmtNum(data.tool_calls), "技能相关调用（次）", ""),
    ].join("");
    out.appendChild(strip);

    const meta = document.createElement("div");
    meta.className = "usage-meta";
    // 扫描规模（读了多少会话日志）属于过程信息，不进指标条：它和技能数不是同一口径，
    // 并排摆会被读成"2000 多个技能记录"（202 个技能与 2393 个会话文件没有对应关系）。
    meta.textContent = `统计窗口：${winLabel}｜已通读 ${fmtNum(data.scanned_files)} 个会话日志`
      + `｜判据由后端 core/skill_usage.py 给出，前端只呈现`;
    out.appendChild(meta);

    const rows = data.ranking || [];
    if (!rows.length) {
      const e = document.createElement("div");
      e.className = "usage-empty";
      e.textContent = `统计窗口 ${winLabel} 内没有任何技能被调用的记录`;
      const sub = document.createElement("span");
      sub.className = "usage-empty-sub";
      sub.textContent = "切换到更长的窗口（90 天 / 全部时间），或点「重新统计」再试";
      e.appendChild(sub);
      out.appendChild(e);
      return;
    }

    const maxLoad = rows.reduce((mx, r) => Math.max(mx, r.load || 0), 1);
    const blk = document.createElement("div");
    blk.className = "usage-block";
    let html = `<div class="usage-block-head"><span class="ub-title">${t("auto.a80a3847")}</span>` +
      `<span class="ub-note">${t("auto.23f40622")}</span></div>` +
      `<div class="usage-head-row"><span>#</span><span>${t("auto.53da139b")}</span><span>${t("auto.2fa4c751")}</span><span>${t("auto.3363f372")}</span><span>${t("auto.ef23ea67")}</span><span>${t("auto.3e0b21d3")}</span><span>${t("auto.8c73d90e")}</span></div>` +
      `<div class="usage-list${rows.length > 30 ? " collapsed" : ""}" id="usage-list">`;
    rows.forEach((r, i) => {
      const pct = r.load ? Math.max(4, Math.round((r.load / maxLoad) * 100)) : 0;
      const when = (r.last_used || "").slice(5, 10) || "--";
      html += `<div class="usage-row">` +
        `<span class="ur-rank">${String(i + 1).padStart(2, "0")}</span>` +
        `<span class="ur-name" title="${escapeHtml(r.name)}">${escapeHtml(r.name)}</span>` +
        // 宽度不写成 style 属性：CSP 的 style-src 会把 style 属性静默丢掉，
        // 那样 <i> 退化成撑满整列，整列强度条就全长一个样（曾经的真实现象）。
        // 这里只带 data-pct，真实的宽度在下面用 CSSOM 赋。
        `<span class="ur-bar" aria-hidden="true"><i data-pct="${pct}"></i></span>` +
        `<span class="ur-num ok">${r.load || 0}</span>` +
        `<span class="ur-num">${r.browse || 0}</span>` +
        `<span class="ur-num dim">${r.edit || 0}</span>` +
        `<span class="ur-when">${when}</span>` +
        `</div>`;
    });
    html += `</div>`;
    if (rows.length > 30) {
      html += `<button type="button" class="chip more usage-more" data-action="usage-expand" data-target="usage-list" data-more="展开全部 ${rows.length} 条" data-less="收起，只看前 30 条">展开全部 ${rows.length} 条</button>`;
    }
    blk.innerHTML = html;
    // 强度条宽度在这里用 CSSOM 落地（见上面的注释：style 属性会被 CSP 丢掉）。
    Array.prototype.forEach.call(blk.querySelectorAll(".ur-bar i"), (fill) => {
      fill.style.width = (fill.dataset ? fill.dataset.pct : "0") + "%";
    });
    out.appendChild(blk);

    if (never.length) {
      const nb = document.createElement("div");
      nb.className = "usage-block";
      let nh = `<div class="usage-block-head"><span class="ub-title">零触达 ${fmtNum(never.length)}</span>` +
        `<span class="ub-note">${t("auto.3af6b368")}</span></div>` +
        `<div class="usage-chips${never.length > 24 ? " collapsed" : ""}" id="usage-never">` +
        never.map((n) => `<span class="chip na">${escapeHtml(n)}</span>`).join("") + `</div>`;
      if (never.length > 24) {
        nh += `<button type="button" class="chip more usage-more" data-action="usage-expand" data-target="usage-never" data-more="展开全部 ${never.length} 个" data-less="收起">展开全部 ${never.length} 个</button>`;
      }
      nb.innerHTML = nh;
      out.appendChild(nb);
    }
  }

  // ---------------- 技能整理建议（FEAT-11） ----------------
  // 只读判据：本面板不删除、不移动、不改写任何技能目录（执行能力属 FEAT-12）。
  // ADVICE_DATA 的声明已上移到 USAGE_DATA 旁：启动预热会在顶层调用
  // applyInsight，声明留在下面会命中 TDZ（实测直接抛 ReferenceError）。
  // 窗口口径只有 USAGE_DAYS 一个来源：统计与建议共用同一次扫描，
  // 再留一个 ADVICE_DAYS 会出现两处赋值、零处读取的冗余状态。

  function memberRow(d, keepName) {
    const tr = document.createElement("tr");
    const isKeep = keepName && d.name === keepName;
    if (isKeep) tr.className = "adv-keep-row";
    const tags = [];
    if (isKeep) tags.push('<span class="adv-tag keep">' + t("auto.d046ac70") + '</span>');
    if (!d.load) tags.push('<span class="adv-tag zero">' + t("auto.feee6773") + '</span>');
    if (d.has_scripts) tags.push('<span class="adv-tag">' + t("auto.d7ba0b0d") + '</span>');
    if (d.has_license) tags.push('<span class="adv-tag">' + t("auto.61698d1c") + '</span>');
    if (d.upstream) tags.push('<span class="adv-tag up">' + t("auto.ed38f4ea") + '</span>');
    const when = (d.last_used || "").slice(0, 10) || "未记录";
    tr.innerHTML =
      `<td class="adv-name">${escapeHtml(d.name)}</td>` +
      `<td class="adv-num">${fmtNum(d.load)}</td>` +
      `<td class="adv-num">${fmtNum(d.sessions)}</td>` +
      `<td class="adv-when">${escapeHtml(when)}</td>` +
      `<td>${tags.join(" ")}</td>`;
    return tr;
  }

  function advEl(tag, cls, html) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (html != null) el.innerHTML = html;
    return el;
  }

  /**
   * 执行一条合并建议（FEAT-12）。
   *
   * 判定仍归后端：前端只把 keep/fold 交给 --merge-skills，由后端重算判据。
   * 后端若认为该建议已不成立就拒绝，前端如实显示，不自行判断"应该能合"。
   */
  async function runMergeGroup(keep, fold, btn) {
    // 参数都来自按钮自身的数据属性，不读全局快照：即使面板状态被清空，
    // 只要按钮还在，用户点它就应当得到明确回应，而不是静默无反应。
    if (!keep || !fold.length) {
      modalNotice("warn", "请注意", "这个按钮缺少必要参数，请重新统计后再试");
      return;
    }
    const foldShow = fold.join("、");
    const ok = await confirmModal(
      "执行合并",
      `将把 ${foldShow} 备份后移入 _trash/ 回收目录，保留 ${keep} 不动。\n\n`
      + "执行前会重新复核判据；若该建议此刻已不成立，将拒绝执行且不改动任何文件。确定继续？",
      true);
    if (!ok) return;
    if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }

    const before = (ADVICE_DATA && ADVICE_DATA.actionable) || [];
    const beforeCount = before.length;
    if (btn) btn.disabled = true;

    const res = await runTaskModal(`合并 ${fold.length} 个技能到 ${keep}`, async (step) => {
      step(`复核判据并开始合并 ${fold.length} 个技能`, true);
      const r = await runCli(["--merge-skills", "--merge-keep", keep,
        "--merge-fold", fold.join(","), "--format", "json"]);
      if (!r) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
      let d = null;
      try { d = JSON.parse(r.stdout || "{}"); } catch (e) { d = null; }
      if (!d) return { ok: false, message: "返回无法解析", detail: cliErrDetail(r) };
      // 后端 steps 是**真实执行记录**（每条对应一个归并动作），逐条上报，
      // 而不是拼成一段详情文本：用户要看「第几个技能备份了、移到哪了」。
      for (const st of (d.steps || [])) step(st.message || "已处理一个技能", !st.failed);
      for (const f of (d.failed || [])) step(f.message || "失败", false);
      if (d.status === "ok") return { ok: true, message: d.message };
      return { ok: false, message: d.message || "执行失败", detail: (d.failed || []).map((f) => f.message).join("\n") };
    }, async () => {
      // 执行后重新统计并核对：该组应从 actionable 里消失，且组数确实减少。
      await verifyMerge(beforeCount, keep, fold);
      // 阶段只描述"归并"这一步：重跑建议发生在结果之后，且有自己的进度框，
      // 放进这里会让最后一项一直停在原地，看着像卡死。
    }, ["复核判据后才执行", "备份到 _backup/", "移入 _trash/ 回收目录"]);

    if (btn) btn.disabled = false;
    return res;
  }

  /**
   * 全部合并：交给后端的 merge-all（它在一次运行里对每组复核后执行）。
   */
  async function runMergeAll(btn) {
    // 以**当前 DOM 里真实存在的按钮**为准，而不是可能已被清空的全局快照：
    // 卡片还在就说明它对应的建议仍是用户看到的那些。
    const domCount = document.querySelectorAll('[data-action="merge-group"]').length;
    const act = (ADVICE_DATA && ADVICE_DATA.actionable) || [];
    if (!act.length || !domCount) {
      modalNotice("info", "提示", act.length ? "视图已过期，请重新统计后再合并" : "当前没有可执行合并组");
      return;
    }
    const total = act.reduce((n, g) => n + ((g.fold || []).length), 0);
    const ok = await confirmModal(
      "全部合并",
      `将执行全部 ${act.length} 组合并，共归并 ${total} 个技能（保留方各留一个不动）。\n\n`
      + "每个归并方都会先备份再移入 _trash/，可恢复。执行前会逐组复核判据。确定继续？",
      true);
    if (!ok) return;
    if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
    if (btn) btn.disabled = true;

    await runTaskModal(`全部合并（${act.length} 组）`, async (step) => {
      step(`逐组复核判据（共 ${act.length} 组）`, true);
      const r = await runCli(["--merge-skills", "--merge-fold", "all", "--format", "json"]);
      if (!r) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
      let d = null;
      try { d = JSON.parse(r.stdout || "{}"); } catch (e) { d = null; }
      if (!d) return { ok: false, message: "返回无法解析", detail: cliErrDetail(r) };
      // 同 runMergeGroup：后端 steps 是真实执行记录，逐条上报。
      for (const st of (d.steps || [])) step(st.message || "已处理一组", !st.failed);
      if (d.status === "ok") return { ok: true, message: d.message };
      return { ok: false, message: d.message || "执行失败", detail: (d.steps || []).map((x) => x.message).join("\n") };
    }, async () => { await verifyMergeAll(); });

    if (btn) btn.disabled = false;
  }

  /**
   * 合并后核对：重跑一次建议，确认目标组确实消失。
   *
   * 这一步是用户要的"执行后自动重跑核对"：不能执行完就说成功，
   * 要拿新一次的判据结果证明这组真的没了，否则提示需要人工介入。
   */
  async function verifyMerge(beforeCount, keep, fold) {
    await refreshAdviceAfterWrite();
    const after = (ADVICE_DATA && ADVICE_DATA.actionable) || [];
    const still = after.find((g) => g.keep === keep
      && (g.fold || []).some((f) => fold.indexOf(f) >= 0));
    if (still) {
      modalNotice("warn", "请注意", `合并后该组仍被列为可合并（${keep}），请人工检查 _trash/ 与判据`);
    } else {
      modalNotice("ok", "已完成", `已核对：该组不再出现在可执行合并里（合并前 ${beforeCount} 组，现 ${after.length} 组）`);
    }
  }

  async function verifyMergeAll() {
    await refreshAdviceAfterWrite();
    const after = (ADVICE_DATA && ADVICE_DATA.actionable) || [];
    if (after.length) {
      modalNotice("warn", "请注意", `全部合并后仍有 ${after.length} 组可执行，请人工复核`);
    } else {
      modalNotice("ok", "已完成", "已核对：当前已无剩余的可执行合并组");
    }
  }

  /** 写操作后重跑建议：绕过缓存，强制取新判据。
   *
   *  必须走 runSkillInsight 而不是自己调 runCli：重跑同样要通读会话日志（约一分钟），
   *  自己调不传进度参数就是整整一分钟的静默等待，用户看到的是"卡住了"。
   *  runSkillInsight 带的是与「强制重新统计」完全相同的标准进度：可取消进度框、
   *  真实扫描进度与已用时间，并在成功后写入缓存、刷新两个视图。 */
  async function refreshAdviceAfterWrite() {
    await runSkillInsight(null, { busy: true });
  }

  function renderAdvice(data) {
    const sum = data.summary || {};
    const win = data.since ? `自 ${data.since}` : "全部时间";
    const out = $("advice-results");
    if (!out) return;
    out.innerHTML = "";
    setInsightStatus("");

    const act = data.actionable || [];
    const ups = data.upstream_only || [];
    const rej = data.rejected || [];

    // 规模进指标条（与使用统计同一套 .us-cell，读法一致）；
    // 窗口与判据来源退到说明行，避免和"组数/条数"混在一起读。
    const strip = advEl("div", "adv-strip");
    strip.innerHTML = [
      usageCell(fmtNum(sum.scanned || 0), "扫描技能", ""),
      usageCell(fmtNum(sum.actionable_groups || 0), "可合并组", act.length ? "ok" : ""),
      usageCell(fmtNum(sum.actionable_skills || 0), "涉及技能", ""),
      usageCell(fmtNum(sum.upstream_only_groups || 0), "上游仅标注", ups.length ? "warn" : ""),
    ].join("");
    out.appendChild(strip);

    const meta = advEl("div", "usage-meta");
    meta.textContent = `统计窗口：${win}｜判据由后端 core/skill_merge_advisor.py 给出，前端只呈现`;
    out.appendChild(meta);

    // ---- 可执行合并：每组一张卡 ----
    const secAct = advEl("div", "adv-sec");
    const headRow = advEl("div", "adv-sec-head",
      `<span class="adv-sec-title">${t("auto.6f458c57")}</span>` +
      `<span class="adv-sec-note">${act.length} 组，可逐组执行；归并方会先备份再移入 _trash/，随时可恢复</span>`);
    if (act.length) {
      const allBtn = document.createElement("button");
      allBtn.type = "button";
      allBtn.className = "btn-soft adv-all-btn";
      allBtn.dataset.action = "merge-all";
      allBtn.textContent = `全部合并（${act.length} 组）`;
      headRow.appendChild(allBtn);
    }
    secAct.appendChild(headRow);
    if (act.length) {
      act.forEach((g) => {
        const card = advEl("div", "adv-card");
        const hit = (g.rules_hit || []).length > 1
          ? ` <span class="adv-sec-note">同时命中 ${escapeHtml(g.rules_hit.join(" / "))}</span>` : "";
        const keepName = g.keep || "";
        const foldList = (g.fold || []).join(",");
        const foldShow = (g.fold || []).join("、");
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "btn-soft adv-merge-btn";
        btn.dataset.action = "merge-group";
        btn.dataset.keep = keepName;
        btn.dataset.fold = foldList;
        btn.textContent = "执行合并";
        card.appendChild(advEl("div", "adv-card-head",
          `<span class="adv-rule">${escapeHtml(g.rule || "")}</span>` +
          `<span class="adv-keep">保留 ${escapeHtml(keepName)}</span>` +
          `<span class="adv-arrow">←</span>` +
          `<span class="adv-fold">归并 ${escapeHtml(foldShow)}</span>` + hit +
          `<span class="adv-spacer"></span>`));
        card.querySelector(".adv-card-head").appendChild(btn);
        card.appendChild(advEl("div", "adv-evidence",
          `<b>依据</b>　${escapeHtml(g.evidence || "")}`));

        const table = advEl("table", "adv-members");
        table.innerHTML =
          "<thead><tr><th>" + t("auto.53da139b") + "</th><th class=\"adv-num\">加载</th><th class=\"adv-num\">会话</th>" +
          "<th>" + t("auto.8c73d90e") + "</th><th data-i18n='set.status'>" + t("dsh.colState") + "</th></tr></thead>";
        const tb = document.createElement("tbody");
        (g.detail || []).forEach((d) => tb.appendChild(memberRow(d, g.keep)));
        table.appendChild(tb);
        card.appendChild(table);
        secAct.appendChild(card);
      });
    } else {
      secAct.appendChild(advEl("div", "adv-empty",
        "没有发现可安全合并的重复技能：高相似对都被实质限定词护栏判为有意变体。"));
    }
    out.appendChild(secAct);

    // ---- 上游技能：仅标注，次级视觉 ----
    if (ups.length) {
      const sec = advEl("div", "adv-sec");
      sec.appendChild(advEl("div", "adv-sec-head",
        `<span class="adv-sec-title">${t("auto.ef2eb948")}</span>` +
        `<span class="adv-sec-note">${ups.length} 组，升级会覆盖本地改动，合并应回到上游仓库处理</span>`));
      const box = advEl("div", "adv-rej");
      ups.slice(0, 12).forEach((g) => {
        const src = Array.from(new Set(Object.values(g.sources || {}).filter(Boolean))).join("、") || "未知来源";
        box.appendChild(advEl("div", "adv-rej-row",
          `<span class="adv-rule">${escapeHtml(g.rule || "")}</span>` +
          `<span class="adv-pair">${escapeHtml((g.members || []).join("、"))}</span>` +
          `<span class="adv-verdict">来源 ${escapeHtml(src)}</span>`));
      });
      if (ups.length > 12) {
        box.appendChild(advEl("div", "adv-foot", `另有 ${ups.length - 12} 组未展开`));
      }
      sec.appendChild(box);
      out.appendChild(sec);
    }

    // ---- 已否决：整理的中间过程（判据依据），不属于主页面结论 ----
    // 默认收起成一行，点击才展开。用原生 details/summary：折叠状态不落在 JS 变量里，
    // 面板重渲染后自然回到收起；键盘操作与无障碍语义也都是浏览器原生的。
    if (rej.length) {
      const det = advEl("details", "adv-rej-fold");
      det.appendChild(advEl("summary", "adv-rej-fold-head",
        `<span class="adv-sec-title">${t("auto.2d27e78e")}</span>` +
        `<span class="adv-sec-note">${rej.length} 条，属整理的中间过程，留痕以免日后重复提议合并</span>`));
      const box = advEl("div", "adv-rej");
      rej.slice(0, 18).forEach((r) => {
        const gate = (r.blocked_by || []).join("、");
        box.appendChild(advEl("div", "adv-rej-row",
          `<span class="adv-pair">${escapeHtml((r.members || []).join(" × "))}</span>` +
          `<span class="adv-verdict">${escapeHtml(r.verdict || "")}</span>` +
          (gate ? `<span class="adv-gate adv-tag">${escapeHtml(gate)}</span>` : "")));
      });
      if (rej.length > 18) {
        box.appendChild(advEl("div", "adv-foot",
          `另有 ${rej.length - 18} 条，命令行 scan.py --merge-advice --format json 可看全部`));
      }
      det.appendChild(box);
      out.appendChild(det);
    }

    out.appendChild(advEl("div", "adv-foot",
      "判定仍由后端给出；执行前会重新复核判据，仅当建议此刻依然成立才动手。"
      + "归并方先备份到 _backup/ 再移入 _trash/，保留方不动。"));
  }

  // ---------------- 技能市场（FEAT-9） ----------------
  // 已加载的源状态。缺这行声明时 toggleMarketPanel 会抛 ReferenceError，
  // 面板打开后源可用性永远不会加载（实测踩到过，故显式声明并加静态守卫）。
  const MARKET_DATA = { sources: null, loading: false };

  // 数据一律经 CLI 的只读出口取得（scan.py --market ...），前端不解析 npx 输出。
  // 检查更新绝不用 npx skills check（该命令名为检查、实为升级），后端已改为只读比对。

  function toggleMarketPanel(show) {
    const el = $("market-panel");
    if (!el) return;
    const open = show === undefined ? el.classList.contains("hidden") : show;
    if (open) openOverlay(el); else closeOverlay(el);
    if (open) {
      refreshMarketSources();
      /* 打开即回到全量视图（2026-12-04 用户反馈：去掉筛选后没显示全部）。
         ## 为什么要清搜索框
         上次的搜索词会留在 input 里，而 `paintMarketResults` 会按它过滤 ——
         于是重新打开市场看到的是上次的搜索结果（实测：残留 "mcp" 导致
         只显示 6 条，用户以为「没有全部」）。
         ## 为什么不重拉数据
         结果已在 `MARKET_VIEW.rows` 里，只是被搜索词遮住了。清空 input
         后重绘即可，不必再联网。 */
      const qEl = $("market-query");
      if (qEl && qEl.value) {
        qEl.value = "";
        if (MARKET_VIEW.rows.length) paintMarketResults();
      }
      if (!MARKET_VIEW.rows.length && !MARKET_VIEW.loading) loadMarketFeatured();
    }
  }

  /* 市场默认清单（2026-12-02）。
     ## 数据从哪来
     后端 `--market-featured`：多方向词分别查 `npx skills find`、按包名去重、
     按安装量降序。实测 3 个词能合并出 17 条（4.6M 到 600K 安装量）。
     ## 为什么不直接显示「加载中」骨架
     这项要联网，约 3 到 5 秒。空转的骨架屏会让人以为卡住，
     所以给明确文案 + 可取消感（进度区文字，不是转圈）。 */
  async function loadMarketFeatured() {
    const el = $("market-results");
    if (!el || MARKET_VIEW.loading) return;
    MARKET_VIEW.loading = true;
    el.className = "market-results list-rows";
    /* 加载态留在弹窗内（2026-12-04 统一三市场）。
       `busy-root` 遮罩会盖住市场弹窗，所以这里不传 progress。 */
    el.innerHTML = `<div class="market-count">${escapeHtml(t("market.loadingFeatured"))}</div>`;
    el.className = "market-results";
    el.appendChild(marketSkeleton(6));
    try {
      const res = await runCli(["--market-featured", "--format", "json"]);
      if (!res || res.code !== 0) {
        el.innerHTML = "";
        el.appendChild(marketEmpty("推荐清单获取失败",
          cliErrDetail(res) || "可改用上方搜索框直接搜关键词"));
        return;
      }
      let data = null;
      try { data = JSON.parse(stripAnsi(res.stdout || "{}")); } catch (e) { data = null; }
      if (!data) {
        el.innerHTML = "";
        el.appendChild(marketEmpty("推荐清单解析失败", "可改用上方搜索框直接搜关键词"));
        return;
      }
      renderMarketResults(data);
    } finally {
      MARKET_VIEW.loading = false;
    }
  }

  /** 每次打开面板都重新探测。源可用性会随环境变化（例如事后才装上 Node/npx），
   *  只在首次探测的话，后端已经修好、用户重开面板看到的却仍是旧结论，
   *  除了重启 App 没有别的刷新途径——实测踩到过。先铺缓存可避免空白闪一下。 */
  function refreshMarketSources() {
    if (MARKET_DATA.loading) return;
    if (MARKET_DATA.sources) renderProbeMarketSources({ sources: MARKET_DATA.sources }, "");
    loadProbeMarketSources();
  }

  // ---------------- Git 技能源（2026-11-07）----------------
  // 数据源：--list-git-sources --format json（只读）。所有写动作都经 runCli
  // 转发到 CLI，GUI 自己不碰 git，也不解析仓库内容。
  // 状态对象 GIT_SOURCES 在上方与 MARKET_DATA 同处声明（集中声明区）。

  // 登记本地目录：只收「已存在的 Git 目录」，不做 clone（clone 走远端入口）。
  function openAddGitSourceModal() {
    mountModal(`<div class="modal-backdrop"><div class="modal modal-form">
      <div class="form-title">${t("auto.0d5fb9a4")}</div>
      <div class="form-sub">${t("auto.45420be4")}</div>
      <div class="form-field"><label>${t("auto.16372782")}</label>
        <div class="form-row" style="align-items:stretch">
          <input type="text" id="gs-path" placeholder="~/.my-skills"
                 autocomplete="off" style="flex:1" />
          <button type="button" id="gs-pick" class="btn-cancel"
                  style="padding: var(--sp-3) var(--sp-5);font-size:var(--fs-sm);border-radius:var(--r-control);white-space:nowrap">${escapeHtml(t("btn.browse"))}</button>
        </div>
        <div class="note" style="margin-top:var(--sp-1)">${escapeHtml(t("set.pickDirHint"))}</div>
      </div>
      <div class="form-field"><label>${t("auto.816de052")}</label>
        <input type="text" id="gs-label" placeholder="留空则用目录名" data-i18n-placeholder="ph.blankUsesDirName" autocomplete="off" /></div>
      <div id="gs-msg" class="note"></div>
      <div class="form-actions">
        <button class="btn-cancel" id="gs-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
        <button class="btn-soft" id="gs-preview">${t("auto.bd6b12e4")}</button>
        <button id="gs-save" class="btn-save">${t("auto.1b4ce19a")}</button>
      </div>
    </div></div>`);

    /* 目录选择器（2026-12-13 用户要求）。
       ## 用户的原话
       > 本地输入登记目录的地方也应该有目录选择器。
       > 文件选择器不应该是只能输入文本的

       原来只能手打路径 —— 用户很难记得完整路径，也容易打错。
       这里调 Tauri 的 dialog 插件开系统原生目录选择器，
       选中后回填到输入框（用户仍可手改）。
       ## 为什么不是 `file` 输入
       原生 `<input type="file" webkitdirectory>` 在 WKWebView 里
       拿不到真实绝对路径（安全限制），只有 `dialog.open({directory:true})`
       能给到能直接传给 CLI 的路径。 */
    const _pickBtn = $("gs-pick");
    if (_pickBtn) {
      _pickBtn.onclick = async () => {
        const dlg = window.__TAURI_PLUGIN_DIALOG__;
        if (!dlg || !dlg.open) {
          $("gs-msg").textContent = t("set.pickerUnavailable");
          return;
        }
        try {
          const picked = await dlg.open({
            directory: true, multiple: false,
            title: t("set.pickDirTitle"),
          });
          if (picked && typeof picked === "string") {
            $("gs-path").value = picked;
            /* 选完自动扫一次：用户马上知道这个目录里有几个技能，
               不用再点「预览」。 */
            $("gs-preview").click();
          }
        } catch (e) {
          $("gs-msg").textContent = String((e && e.message) || e);
        }
      };
    }

    $("gs-cancel").onclick = closeModal;
    $("gs-preview").onclick = async () => {
      const path = $("gs-path").value.trim();
      if (!path) { $("gs-msg").textContent = "请先填写目录路径"; return; }
      $("gs-msg").textContent = "扫描中…";
      const res = await runCli(["--git-discover", path, "--format", "json"]);
      let data = null;
      try { data = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { data = null; }
      if (!data) { $("gs-msg").textContent = "扫描失败：" + (cliFailLines(res) || "无返回"); return; }
      const nested = Object.keys(data.nested || {}).length;
      $("gs-msg").textContent = `发现 ${data.skill_count} 个顶层技能` + (nested ? `，${nested} 个目录含嵌套技能（单独列出）` : "");
    };
    $("gs-save").onclick = async () => {
      const path = $("gs-path").value.trim();
      const label = $("gs-label").value.trim();
      if (!path) { $("gs-msg").textContent = "请先填写目录路径"; return; }
      const args = ["--add-git-source", path];
      if (label) args.push("--git-source-label", label);
      const res = await runCli(args);
      closeModal();
      if (res && res.code === 0) {
        modalNotice("ok", "已登记", `${label || path} 已加入 Git 技能源`);
        loadGitSources(true);
      } else {
        modalNotice("err", "登记失败", (res && (cliFailLines(res) || cliErrDetail(res))) || "未知错误");
      }
    };
  }

  // 提交现有改动（2026-11-08）。
  //
  // 为什么必须有这个入口：脏工作区会让「拉取」直接拒绝（不 stash、不覆盖），
  // 而「推送」又没有本地提交可推——用户卡在中间无路可走。截图里看到的
  // 「有未提交改动 78」正是这种死结。
  //
  // 高危写操作的三步走（沿用本项目既有纪律）：
  //   ① 只读列出将要提交的清单与性质 → ② 用户确认 → ③ 真正提交
  // 提交前把「删除了 N 个文件」摆到明面上：删除比新增更需要确认。
  const GIT_CHANGE_LABEL = {
    added: "新增", modified: "修改", deleted: "删除",
    renamed: "重命名", untracked: "未跟踪",
  };

  async function openCommitGitSourceModal() {
    // 先拿清单（只读）
    const res = await runCli(["--commit-git-sources", "--dry-run", "--format", "json"]);
    let data = null;
    try { data = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { data = null; }
    const rows = (data && Array.isArray(data.results)) ? data.results : [];
    const dirty = rows.filter((r) => r.status === "dry-run");
    if (!dirty.length) {
      modalNotice("ok", "没有改动可提交", "所有 Git 源的工作区都是干净的。");
      return;
    }

    const countsHtml = (r) => {
      const c = r.counts || {};
      return Object.keys(c).map((k) =>
        `<span class="git-chg"><b>${c[k]}</b> ${escapeHtml(GIT_CHANGE_LABEL[k] || k)}</span>`).join("");
    };
    const filesOf = (r) => (r.files || []).slice(0, 12)
      .map((f) => `<li><code class="mono">${escapeHtml(f.path)}</code></li>`).join("");
    const blocks = dirty.map((r) => {
      const files = filesOf(r);
      const more = (r.files || []).length > 12
        ? `<div class="note">另有 ${(r.files || []).length - 12} 个文件未列出</div>` : "";
      return `<div class="git-commit-src">
        <div class="git-commit-head"><span class="git-res-id">${escapeHtml(r.id)}</span>
          <span class="git-chg-line">${countsHtml(r)}</span></div>
        ${files ? `<details class="git-commit-files"><summary>查看文件（${(r.files || []).length}）</summary><ul>${files}</ul></details>` : ""}
        ${more}
      </div>`;
    }).join("");

    const totalFiles = dirty.reduce((n, r) => n + (r.total ?? (r.files || []).length), 0);
    mountModal(`<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal git-commit-modal">
      <div class="cfm-title">${t("auto.99995ff7")}</div>
      <div class="cfm-msg">共 ${totalFiles} 个文件将被提交为一个 commit。提交后可在「推送」里同步到远端。</div>
      ${blocks}
      <div class="form-field"><label for="git-commit-msg">${t("auto.290d7e2b")}</label>
        <input type="text" id="git-commit-msg" placeholder="chore: 同步技能改动" data-i18n-placeholder="ph.commitMsg" autocomplete="off" /></div>
      <div class="upg-warn"><span class="w-ic">${ICONS.info}</span><span>${t("auto.d8bad424")}<strong data-i18n="filter.all">${t("filter.all")}</strong>${t("auto.cbffb5e6")}</span></div>
      <div class="actions">
        <button class="cfm-btn-cancel" id="git-commit-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
        <button class="cfm-btn-cancel" id="git-commit-confirm">${t("auto.09cbc97a")}</button>
      </div>
    </div></div>`);

    $("git-commit-cancel").onclick = closeModal;
    $("git-commit-confirm").onclick = async () => {
      const msg = (($("git-commit-msg") || {}).value || "").trim();
      const args = ["--commit-git-sources", "--format", "json"];
      if (msg) args.push("--git-commit-message", msg);
      closeModal();
      await runGitSourceAction("提交 Git 源改动", args, "已提交");
    };
  }

  // 把某个源设为统一技能目录（= 主源）。同一时刻只有一个主源。
  async function setPrimaryGitSource(id) {
    if (!id) return;
    const item = (GIT_SOURCES.items || []).find((s) => s.id === id) || {};
    const ok = await confirmModal("设为统一技能目录",
      `确认把「${item.label || id}」设为统一技能目录？\n\n${item.path || ""}\n\n所有客户端的技能目录都会指向它。`, false);
    if (!ok) return;
    await runGitSourceAction(`设为统一目录：${id}`, ["--set-primary-git-source", id, "--format", "json"], "统一技能目录已更新");
  }

  async function confirmRemoveGitSource(id) {
    if (!id) return;
    const ok = await confirmModal("移除 Git 技能源",
      `确认从登记表移除「${id}」？\n\n只移除登记，磁盘上的目录和技能不会被删除。`, false);
    if (!ok) return;
    const res = await runCli(["--remove-git-source", id]);
    if (res && res.code === 0) {
      modalNotice("ok", "已移除", `${id} 已从 Git 技能源移除（目录保留）`);
      loadGitSources();
    } else {
      modalNotice("err", "移除失败", (res && (cliFailLines(res) || cliErrDetail(res))) || "未知错误");
    }
  }

  async function loadGitSources(force) {
    if (GIT_SOURCES.loading) return;
    /* 本次会话已成功加载过就不重复跑（2026-12-13 性能）。
       ## 为什么
       内置 CLI 每次调用要解包 9MB，实测 5.5 秒。
       而这两个区块的数据几乎不变（用户不会每秒改 Git 源登记）。
       缓存到内存，切页/重渲染时直接用上次结果。
       `force` 为真时强制重取（用户点「检查更新」「拉取」等按钮）。 */
    const _fresh = GIT_SOURCES.loadedAt && (Date.now() - GIT_SOURCES.loadedAt < 60000);
    if (!force && _fresh && Array.isArray(GIT_SOURCES.items)) {
      renderGitSources();
      return;
    }
    const body = $("git-sources-body");
    if (!body) return;
    GIT_SOURCES.loading = true;
    try {
      const res = await runCli(["--list-git-sources", "--format", "json"]);
      if (!res || res.code !== 0) {
        GIT_SOURCES.error = (res && (cliFailLines(res) || cliErrDetail(res)))
          || "没能读取 Git 技能源（浏览器预览模式下不执行命令）";
        renderGitSources();
        return;
      }
      let data = null;
      try {
        data = JSON.parse(stripAnsi(res.stdout || "{}"));
      } catch (e) {
        GIT_SOURCES.error = "返回数据无法解析";
        renderGitSources();
        return;
      }
      GIT_SOURCES.items = data.sources || [];
      // 自动接管（v0.37.2）：登记表为空、而统一目录本身已经是 git 工作区时，
      // 直接把它登记为主源。用户早就用这个目录装技能了（列表里 170+ 个），
      // 再让他手输一遍同一个路径，等于要求他证明一个已知事实。
      // 只在「从未配置过」时触发：已有任何登记就永不覆盖。
      if (!GIT_SOURCES.items.length && !GIT_SOURCES.adoptTried) {
        GIT_SOURCES.adoptTried = true;
        if (await autoAdoptUnifiedDir()) return;
      }
      GIT_SOURCES.summary = data.summary || null;
      GIT_SOURCES.error = "";
      GIT_SOURCES.loadedAt = Date.now();
      renderGitSources();
    } finally {
      GIT_SOURCES.loading = false;
    }
  }

  // 自动接管统一目录为 Git 源。返回 true 表示已接管（内部已触发重载）。
  async function autoAdoptUnifiedDir() {
    const r = await runCli(["--adopt-git-source", "--format", "json"]);
    let d = null;
    try { d = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { d = null; }
    if (!d) {
      GIT_SOURCES.adoptError = (r && (cliFailLines(r) || cliErrDetail(r))) || "";
      return false;
    }
    if (d.status === "adopted") {
      GIT_SOURCES.autoAdopted = d;
      GIT_SOURCES.loading = false;  // 重入前先解锁，否则 loadGitSources 直接返回
      await loadGitSources();
      return true;
    }
    // already-configured / not-git-repo / error：都记下原因，空态里如实展示，
    // 不要静默退化成「尚未登记」——那会让人以为功能没做。
    GIT_SOURCES.adoptError = d.message || "";
    return false;
  }

  // 状态 → 标签样式。与后端 status 字段一一对应，不做字符串猜测。
  function gitSourceTag(item) {
    if (item.skipped) return { cls: "", text: "已禁用" };
    if (item.error) return { cls: "warn", text: item.error };
    if (item.dirty) return { cls: "warn", text: `有未提交改动 ${item.dirty_files || 0}` };
    const a = item.ahead || 0, b = item.behind || 0;
    if (a && b) return { cls: "warn", text: `已分叉 ↑${a} ↓${b}` };
    if (b) return { cls: "warn", text: `落后 ${b}` };
    if (a) return { cls: "ok", text: `领先 ${a}` };
    return { cls: "ok", text: "最新" };
  }

  function renderGitSources() {
    const body = $("git-sources-body");
    if (!body) return;
    if (GIT_SOURCES.error) {
      body.innerHTML = `<div class="empty">${escapeHtml(GIT_SOURCES.error)}</div>`;
      return;
    }
    const items = GIT_SOURCES.items || [];
    if (!items.length) {
      // 自动接管失败时把原因说清楚（不是 git 仓库 / 目录不存在），
      // 否则用户只看到「尚未登记」，无法判断是没配好还是根本配不了。
      const hint = GIT_SOURCES.adoptError
        ? `未登记 Git 技能源：${escapeHtml(GIT_SOURCES.adoptError)}。可点下方「登记本地目录」手动添加。`
        : '尚未登记 Git 技能源。点下方「登记本地目录」，把一个已存在的 Git 仓库加进来。';
      body.innerHTML = `<div class="empty">${hint}</div>`;
      return;
    }
    let primaryPath = "";
    const rows = items.map((it) => {
      const tag = gitSourceTag(it);
      const branch = it.branch || "-";
      const head = it.head || "-";
      const skills = it.skipped ? "-" : `${it.skill_count || 0}${it.nested_count ? ` +${it.nested_count} 嵌套` : ""}`;
      if (it.primary) primaryPath = it.path || "";
      const primaryTag = it.primary ? '<span class="tag ok">主源 · 统一目录</span>' : "";
      const primaryBtn = it.primary ? ""
        : `<button class="ad-clean" type="button" data-action="git-source-set-primary"
             data-id="${escapeHtml(it.id || "")}">设为主源</button>`;
      return `<div class="ad-entry">
        <span class="ad-e-key" title="${escapeHtml(it.path || "")}">${escapeHtml(it.label || it.id || "?")}</span>
        <span class="ad-e-loc mono">${escapeHtml(branch)} · ${escapeHtml(head)}</span>
        <span class="ad-e-loc">${escapeHtml(skills)} 技能</span>
        ${primaryTag}
        <span class="tag ${tag.cls}">${escapeHtml(tag.text)}</span>
        ${primaryBtn}
        <button class="ad-clean" type="button" data-action="git-source-remove"
          data-id="${escapeHtml(it.id || "")}">移除</button>
      </div>`;
    }).join("");
    const unifiedEl = $("git-unified-dir");
    if (unifiedEl) unifiedEl.textContent = primaryPath || "未指定（请把某个源设为主源）";
    const s = GIT_SOURCES.summary || {};
    const foot = s.total
      ? `<div class="note" style="margin-top:var(--sp-3)">共 ${s.total} 个源（启用 ${s.enabled}）· 落后 ${s.behind} · 领先 ${s.ahead} · 有改动 ${s.dirty} · 技能 ${s.skills}</div>`
      : "";
    const adoptedNote = GIT_SOURCES.autoAdopted
      ? `<div class="note" style="margin-bottom:var(--sp-4)">${t("auto.01ec1c62")}<code class="mono">${escapeHtml(GIT_SOURCES.autoAdopted.path || "")}</code>（分支 ${escapeHtml(GIT_SOURCES.autoAdopted.branch || "-")}）。检查更新 / 拉取 / 提交 / 推送现在可用；不需要的话点该行「移除」。</div>`
      : "";
    body.innerHTML = `${adoptedNote}<div class="ad-entries">${rows}</div>${foot}`;
  }

  // 统一的任务反馈：所有 git 源写动作都走这个壳（dry-run 可选）。
  // 把 --format json 的结果**翻译成人话**，而不是把 JSON 原样丢给用户。
  //
  // 这是本轮（2026-11-08 用户截图反馈）的核心修正：此前 detail 直接取
  // res.stdout，于是弹框里出现一屏原始 JSON。JSON 是给程序看的契约，
  // 用户要的是「哪个源、什么结果、怎么办」。
  const GIT_STATUS_TEXT = {
    current: "已是最新",
    behind: "有更新可拉取",
    ahead: "有本地提交待推送",
    diverged: "与远端已分叉",
    pulled: "拉取完成",
    pushed: "推送完成",
    "dry-run": "预演完成（未改动）",
    dirty: "工作区有未提交改动",
    conflict: "合并冲突",
    "no-remote": "未配置远端",
    "no-upstream": "远端无对应分支",
    "nothing-to-push": "无需推送",
    "fetch-failed": "拉取远端失败",
    "push-failed": "推送失败",
    "merge-failed": "合并失败",
    detached: "处于游离 HEAD",
  };

  // 状态 → 色点语义。ok=已达成 / todo=待办 / err=需要处理。
  // 不直接用 r.ok 着色：`behind` 的退出码是 0，但它是「还有事要做」。
  const GIT_TONE = {
    current: "ok", pulled: "ok", pushed: "ok", "nothing-to-push": "ok",
    behind: "todo", ahead: "todo", "dry-run": "todo",
    diverged: "err", dirty: "err", conflict: "err",
    "no-remote": "todo", "no-upstream": "todo",
    "fetch-failed": "err", "push-failed": "err", "merge-failed": "err", detached: "err",
  };

  function gitStatusLabel(r) {
    if (r.ok) return GIT_STATUS_TEXT[r.status] || r.status || "完成";
    return GIT_STATUS_TEXT[r.status] || r.message || "未完成";
  }

  // 一眼看出「这个源现在什么状态、下一步该做什么」
  function gitSourceHint(r) {
    const b = r.behind || 0, a = r.ahead || 0;
    if (r.status === "behind") return `落后 ${b} 个提交，可点「拉取」`;
    if (r.status === "ahead") return `领先 ${a} 个提交，可点「推送」`;
    if (r.status === "diverged") return `领先 ${a} / 落后 ${b}，需用「合并拉取」`;
    if (r.status === "dirty") return `有 ${(r.dirty_files || []).length || r.dirty_files || 0} 个未提交改动，先提交或清理再拉取`;
    if (r.status === "conflict") {
      const files = r.conflicts || [];
      return files.length ? `冲突文件：${files.join("、")}` : "合并冲突，需手工解决";
    }
    if (r.status === "pulled") return `已拉取 ${b} 个提交`;
    if (r.status === "pushed") return `已推送 ${a} 个提交`;
    if (r.status === "current") return `分支 ${r.branch || "-"} · 提交 ${r.head || "-"}`;
    return r.branch ? `分支 ${r.branch}` : "";
  }

  // 把结构化结果渲染成 HTML 片段（detail 走 .git-result 专用样式）
  function renderGitSourceResult(data) {
    if (!data || !Array.isArray(data.results)) return "";
    const rows = data.results.map((r) => {
      // 色点表达的是「需要你做什么」，不是「命令退出码」。
      // 关键区分：behind / ahead 是**待办**（黄），不是成功（绿）——
      // 检查完发现落后 3 个提交，弹绿点会让用户以为已经同步好了。
      const tone = GIT_TONE[r.status] || (r.ok ? "ok" : "err");
      const hint = gitSourceHint(r);
      return `<div class="git-res-row ${tone}">
        <span class="git-res-dot" aria-hidden="true"></span>
        <span class="git-res-id">${escapeHtml(r.id || "?")}</span>
        <span class="git-res-state">${escapeHtml(gitStatusLabel(r))}</span>
      </div>${hint ? `<div class="git-res-hint">${escapeHtml(hint)}</div>` : ""}`;
    }).join("");
    const s = data.summary || {};
    const head = s.total
      ? `<div class="git-res-sum">共 ${s.total} 个源 · 成功 ${s.ok} · 失败 ${s.failed}</div>`
      : "";
    return `<div class="git-result">${head}${rows}</div>`;
  }

  // 尝试把 stdout 解析成 Git 源结果；失败返回空串（调用方回退到纯文本）。
  function gitResultFrom(res) {
    try {
      const data = JSON.parse(stripAnsi((res && res.stdout) || ""));
      if (data && Array.isArray(data.results)) return renderGitSourceResult(data);
    } catch (e) { /* 不是 JSON（例如 CLI 报了人话错误），走纯文本 */ }
    return "";
  }

  // 从失败结果里挑一句能直接行动的话，作为弹框正文。
  // 直接抄 CLI 的 stderr 常常是空的（退出码才是契约），所以先看结构化结果。
  function gitFailureMessage(res) {
    try {
      const data = JSON.parse(stripAnsi((res && res.stdout) || ""));
      const bad = (data.results || []).filter((r) => !r.ok);
      if (bad.length) {
        const first = bad[0];
        const why = gitSourceHint(first) || gitStatusLabel(first);
        return bad.length === 1
          ? why
          : `${bad.length} 个源未完成，首个问题：${why}`;
      }
    } catch (e) { /* 非 JSON，走下面的兜底 */ }
    return cliFailLines(res) || cliErrDetail(res) || "操作未完成";
  }

  // allow-html-vars: detailHtml 是内部生成的已转义片段，不走用户输入
  async function runGitSourceAction(title, args, okMsg) {
    await runTaskModal(title, async () => {
      const res = await runCli(args);
      if (!res) return { ok: false, message: "工具未能执行", detail: "run_cli 无返回" };
      const structured = gitResultFrom(res);
      if (res.code === 0) {
        return { ok: true, message: okMsg, detail: "", detailHtml: structured };
      }
      // 失败：优先给结构化结果（哪个源失败、为什么），没有再退回 CLI 错误文本。
      // message 要说清「为什么没做成」，不能只写「操作未完成」——用户看到
      // 标题已经写着「未完成」，正文再重复一遍等于什么也没说。
      const fallback = cliFailLines(res) || cliErrDetail(res) || "";
      return {
        ok: false,
        message: gitFailureMessage(res),
        detail: structured ? "" : fallback,
        detailHtml: structured,
      };
    }, () => loadGitSources(true));
  }

  // 清理登记残留（v0.37.1）：技能目录已删、来源登记表里还留着条目。
  // 先 dry-run 拿清单再确认——删除条数必须让用户看见，不能点一下就改文件。
  async function openPruneSkillLockModal() {
    const res = await runCli(["--prune-skill-lock", "--dry-run", "--format", "json"]);
    let data = null;
    try { data = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { data = null; }
    if (!data) { modalNotice("err", "没能读取登记表", cliErrDetail(res)); return; }
    if (data.status === "nothing-to-prune") {
      modalNotice("ok", "没有登记残留", "来源登记表里的技能都在统一库中，无需清理。");
      return;
    }
    if (data.status !== "dry-run") {
      modalNotice("err", "检查失败", data.message || cliErrDetail(res));
      return;
    }
    const names = Array.isArray(data.names) ? data.names : [];
    const sample = names.slice(0, 8).join("、");
    const more = names.length > 8 ? ` 等 ${names.length} 条` : "";
    const ok = await confirmModal(
      "清理登记残留",
      `将删除 ${data.removed} 条「登记表有、统一库无目录」的条目，保留 ${data.kept} 条有效登记。\n\n`
        + `示例：${sample}${more}\n\n`
        + `改前会自动备份登记表；技能目录本身不受影响。`,
      false,
      "确认清理",
    );
    if (!ok) return;
    await runTaskModal("清理登记残留", async () => {
      const r = await runCli(["--prune-skill-lock", "--format", "json"]);
      let d = null;
      try { d = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { d = null; }
      if (r && r.code === 0 && d && d.status === "ok") {
        return {
          ok: true,
          message: `已删除 ${d.removed} 条登记残留`,
          detail: d.backup ? `备份：${d.backup}` : "",
        };
      }
      return { ok: false, message: "清理失败", detail: (d && d.message) || cliErrDetail(r) };
    }, () => refreshBlocks(["skills", "agents"]));
  }

  /** 「全量检查」区的市场源探测（区别于设置页的「市场源」卡片）。
      2026-11-30 修：本函数与设置页的同名函数冲突，同作用域下被后者覆盖，
      导致这块区域永远不渲染。现改名为 loadProbeMarketSources，
      与 renderProbeMarketSources 配套。 */
  async function loadProbeMarketSources() {
    if (MARKET_DATA.loading) return;
    MARKET_DATA.loading = true;
    try {
      const res = await runCli(["--market", "sources", "--format", "json"]);
      if (!res || res.code !== 0) {
        renderProbeMarketSources(null, (res && res.stderr)
          || "没能读取市场来源：桌面 App 内才能访问外部市场（浏览器预览模式下不执行）");
        return;
      }
      let data = null;
      try {
        data = JSON.parse(res.stdout || "{}");
      } catch (e) {
        renderProbeMarketSources(null, "返回数据无法解析");
        return;
      }
      MARKET_DATA.sources = data.sources || {};
      renderProbeMarketSources(data, "");
    } finally {
      MARKET_DATA.loading = false;
    }
  }

  function renderProbeMarketSources(data, err) {
    const el = $("market-sources");
    if (!el) return;
    el.innerHTML = "";
    if (err || !data) { el.appendChild(marketLine(err || "无数据", "err")); return; }
    // 只列可用市场。可用性由后端判定（s.available），前端不做推测：
    // 探测不到的源对本机用户是纯噪音（QwenWork / 企业市场都未接入），
    // 列出来只会让人以为"这里能点"。全不可用时给一行兜底，避免顶部空白。
    const usable = Object.values(data.sources || {}).filter((s) => s.available);
    if (!usable.length) {
      el.appendChild(marketLine("未检测到可用的技能市场", "warn"));
      return;
    }
    usable.forEach((s) => {
      el.appendChild(marketLine(s.reason ? `${s.label}：可用，${s.reason}` : `${s.label}：可用`, "ok"));
    });
  }

  function marketLine(text, kind) {
    const div = document.createElement("div");
    div.className = "market-line" + (kind ? " " + kind : "");
    div.textContent = text;
    return div;
  }

  // 逐技能进度：每行独立追加，长任务期间用户能看到逐项结果而不是只等一个汇总。
  function renderMarketProgress(lines) {
    const el = $("market-progress");
    if (!el) return;
    el.innerHTML = "";
    (lines || []).forEach((ln) => {
      el.appendChild(marketLine(ln.text, ln.kind));
    });
  }

  function appendMarketProgress(text, kind) {
    const el = $("market-progress");
    if (!el) return;
    el.appendChild(marketLine(text, kind));
  }

  /* 快捷浏览（2026-12-02）：点一个方向词 = 搜索 + 按安装量排序。
     不爬取任何站点，因此不会因上游改版而静默失效。 */
  function runMarketQuick(q) {
    const input = $("market-query");
    if (!input) return;
    input.value = q;
    // 明确切到「按安装量」——快捷浏览的语义就是看热门
    setMarketSort("installs");
    runMarketSearch(null);
  }

  /* 市场源就地配置（2026-12-02）：在「装什么」的地方直接管「从哪装」。
     设置页那份不变，两者渲染同一个数据源（`_marketSourcesData`）。 */
  /* ── DSH 插件市场（2026-12-02）───────────────────────────────
     与技能市场共用 pop-menu / marketRow 那套 DOM 结构，但数据源与写操作完全不同：
     · 数据来自 npm 包 `dsh-plugin-shop-catalog`（33633 插件，SHA-256 校验）
     · 安装要改 profile 的 package.json 两处（dependencies + dsh.profile.bundles）
     因此这里独立一套状态与渲染，不复用 MARKET_VIEW（两者的过滤口径不同）。 */
  let DSH_MARKET = { rows: [], category: "", profile: "", loaded: false, featured: [] };

  /* 可用 profile 名列表（2026-12-04 简化）。
     ## 不再维护下拉框
     工具栏里的 profile 下拉已被移除（用户反馈「这是什么、默认应该是全部吗」）。
     它只决定安装目标，不该出现在浏览区。
     ## 数据来源
     仍读 `DSH_DATA`（`loadDshPlugins` 的缓存）。若为空（用户直接开市场、
     没进过 DSH 页），返回空数组 —— 调用方（安装确认）会给出「无 profile」提示，
     而不是静默装到错误的地方。 */
  function dshProfileOptions() {
    const dsh = (typeof DSH_DATA !== "undefined" && DSH_DATA) || {};
    return (dsh.profiles || []).map((p) => p.name).filter(Boolean);
  }

  function toggleDshMarketPanel(show) {
    const el = $("dsh-market-panel");
    if (!el) return;
    const open = show === undefined ? el.classList.contains("hidden") : show;
    if (open) openOverlay(el); else closeOverlay(el);
    if (!open) return;
    // 打开即回全量（同上）：
    const qEl = $("dsh-market-query");
    if (qEl && qEl.value) qEl.value = "";
    if (!DSH_MARKET.loaded) loadDshMarket();
    else if (DSH_MARKET.query) {
      DSH_MARKET.query = "";
      if (DSH_MARKET.featured && DSH_MARKET.featured.length) {
        DSH_MARKET.rows = DSH_MARKET.featured;
        paintDshMarket();
      }
    }
  }

  async function loadDshMarket(force) {
    const res = $("dsh-market-results");
    if (!res) return;
    res.className = "market-results list-rows";
    /* 加载态（2026-12-04 用户反馈「点击后要等很久才有反应」）。
       实测耗时：
         · 缓存命中 0.3s（多数情况）
         · 冷启动需下载 27.5MB catalog，4.5s
       `runCli` 的 progress 参数会弹规范进度框（busy-root / task-card），
       这条路径本来就有；这里补的是**结果区**的行内占位，
       让用户在弹框出现前也有文字。 */
    /* 加载态留在弹窗内（2026-12-04 用户反馈）。
       ## 原来的问题
       `runCli(args, progress)` 会弹 `busy-root` —— 那是 `<dialog>` + showModal，
       进 top layer **盖住市场弹窗**。实测时序：点开市场 0ms 时 busy 先弹出，
       用户看到的是「等很久才出现弹框」，其实弹窗早就开了、被遮住了。
       ## 现在
       弹窗内先渲染骨架（形状对齐卡片），数据到了替换。不传 progress 参数，
       因此不会弹全局遮罩。 */
    res.innerHTML = `<div class="market-count">${escapeHtml(
      force ? t("dsh.catalogRefreshing") : t("dsh.catalogLoading"))}</div>`;
    res.appendChild(marketSkeleton(6));
    renderMarketProgress([]);
    try {
      const args = ["--dsh-market", "featured", "--format", "json"];
      const out = await runCli(args);
      if (!out || out.code !== 0) {
        res.innerHTML = "";
        res.appendChild(marketEmpty("插件目录不可用",
          cliErrDetail(out) || "可稍后重试，或检查网络能否访问 registry.npmjs.org"));
        return;
      }
      let data = null;
      try { data = JSON.parse(stripAnsi(out.stdout || "{}")); } catch (e) { data = null; }
      if (!data || data.error) {
        res.innerHTML = "";
        res.appendChild(marketEmpty("插件目录不可用", (data && data.error) || "返回无法解析"));
        return;
      }
      DSH_MARKET.rows = data.results || [];
      /* 保存全量基准（2026-12-04）：清空搜索时要能回到它。
         不重存会让「清空搜索」还得再拉一次 27MB catalog。 */
      DSH_MARKET.featured = DSH_MARKET.rows;
      DSH_MARKET.query = "";
      DSH_MARKET.loaded = true;
      DSH_MARKET.meta = { version: data.catalog_version, count: data.catalog_count };
      paintDshMarket();
    } catch (e) {
      res.innerHTML = "";
      res.appendChild(marketEmpty("读取失败", String(e)));
    }
  }

  /* DSH 市场搜索（2026-12-03 修）。
     ## 为什么必须走后端
     catalog 有 **33972 个**插件，而首屏只加载 60 条。
     原来的「搜索」是在这 60 条里本地过滤 —— 用户搜 `dsh-go` 时，
     真正的 `dsh-go-*` 根本不在已加载的那批里，所以看起来「没反应」。
     后端 `--dsh-market search --market-query X` 是全量搜索。
     ## 与本地过滤的分工
     输入框有内容 → 走后端全量搜索；空 → 用 featured（本地）。
     分类 chip 仍在前端对当前结果集过滤（那是同一批数据的视图切换）。 */
  async function searchDshMarket() {
    const res = $("dsh-market-results");
    if (!res) return;
    const q = (($("dsh-market-query") || {}).value || "").trim();
    if (!q) {
      /* 清空搜索 → 恢复全量（2026-12-04 用户反馈）。
         ## 原来的 bug
         这里只 `paintDshMarket()`，但它用的是：
           · `DSH_MARKET.query`（还是上一次的搜索词）
           · `DSH_MARKET.rows`（已被上次搜索结果**覆盖**）
         于是清空后界面仍显示「搜索「dsh-go」命中 60 条」，
         用户以为「去掉筛选却没恢复全部」。
         ## 正确做法
         清空 query 标记 + 回到 featured 全量。数据已在
         `DSH_MARKET.featured`（首次加载时存下），不必重新请求。 */
      DSH_MARKET.query = "";
      if (DSH_MARKET.featured && DSH_MARKET.featured.length) {
        DSH_MARKET.rows = DSH_MARKET.featured;
        paintDshMarket();
      } else {
        // 没存过 featured（极端情况）：重新拉一次
        DSH_MARKET.loaded = false;
        await loadDshMarket();
      }
      return;
    }

    res.className = "market-results list-rows";
    res.innerHTML = `<div class="market-count">${escapeHtml(t("dsh.searching"))}</div>`;
    res.appendChild(marketSkeleton(3));
    try {
      // 不传 progress：全局遮罩会盖住市场弹窗（与加载同理由）
      const out = await runCli(["--dsh-market", "search", "--market-query", q,
                                "--format", "json"]);
      if (!out || out.code !== 0) {
        res.innerHTML = "";
        res.appendChild(marketEmpty(t("msg.failed"), cliErrDetail(out) || ""));
        return;
      }
      let data = null;
      try { data = JSON.parse(stripAnsi(out.stdout || "{}")); } catch (e) { data = null; }
      if (!data || data.error) {
        res.innerHTML = "";
        res.appendChild(marketEmpty(t("msg.failed"), (data && data.error) || ""));
        return;
      }
      // 搜索结果替换当前行集；`query` 记下来供 paint 显示
      DSH_MARKET.rows = data.results || [];
      DSH_MARKET.query = q;
      DSH_MARKET.meta = { version: data.catalog_version, count: data.catalog_count };
      paintDshMarket();
      // 即时反馈（2026-12-03 用户要求「点击都要有反馈」）：
      // 搜索只用 0.4 秒，进度框一闪而过肉眼看不到 —— 用 toast 明确告知
      // 命中条数，让用户知道「点了、搜了、结果是 N 条」。
      const n = (DSH_MARKET.rows || []).length;
      /* 用弹框而非 toast（TODO 规范 §2.5b / tests/test_dashboard_no_toast.py）：
         「搜索结果」是**操作结果**，用户需要看清命中几条、必要时回看。
         toast 几秒后自动消失，切回窗口时就错过了 —— 规范明确禁止用它
         承载结果类消息（只允许过程反馈用行内状态）。 */
      showBanner(n ? "ok" : "warn",
        n ? t("dsh.searchHits", { n, q })
          : t("dsh.searchNoHits", { q }));
    } catch (e) {
      res.innerHTML = "";
      res.appendChild(marketEmpty(t("msg.failed"), String(e)));
    }
  }

  function paintDshMarket() {
    const el = $("dsh-market-results");
    if (!el) return;
    el.innerHTML = "";
    el.className = "market-results list-rows";

    /* 二次过滤（2026-12-03 去掉按 query 再过滤）。
       ## 为什么不能在这里再过滤
       搜索走后端 `--dsh-market search`（全量 3 万条），后端已经筛过一遍。
       这里若再按输入框过滤，会**二次收窄** —— 实测 toast 报「命中 60 个」
       而界面只显示 57 条，两者不一致，用户会怀疑结果不对。
       ## 分类仍要过滤
       分类 chip 是同一批数据的**视图切换**，不是重新查询。 */
    const all = DSH_MARKET.rows || [];
    let rows = all;
    if (DSH_MARKET.category) rows = rows.filter((r) => r.category === DSH_MARKET.category);

    const meta = DSH_MARKET.meta || {};
    const info = document.createElement("div");
    info.className = "market-count";
    /* 计数行是搜索反馈的**主载体**（2026-12-03）：
       列表本身变了 + 这里显示「搜索 X · 命中 N 条」，用户一眼确认
       「点了、搜了、N 条」。不弹框（那是结果类消息的规范要求，
       但搜索是高频浏览动作，每次都弹框会打断连续检索）。 */
    const q = String(DSH_MARKET.query || "").trim();
    const base = meta.version
      ? `catalog v${meta.version} · 共 ${meta.count} 个插件`
      : "";
    const hit = q
      ? `${t("dsh.hitsOf", { n: rows.length, q })}`
      : `${t("dsh.currentCount", { n: rows.length })}`;
    info.textContent = base ? `${base} · ${hit}` : hit;
    el.appendChild(info);

    // 分类筛选（只渲染一次，计数来自当前全量行）
    const catBox = $("dsh-market-cats");
    if (catBox && !catBox.dataset.built) {
      const counts = {};
      all.forEach((r) => { const k = r.category || ""; if (k) counts[k] = (counts[k] || 0) + 1; });
      const chips = Object.entries(counts)
        .sort((a, b) => b[1] - a[1]).slice(0, 8)
        .map(([k, n]) => {
          const label = (all.find((r) => r.category === k) || {}).category_label || k;
          return `<button class="seg-btn" data-action="dsh-market-cat" data-dsh-cat="${escapeHtml(k)}">${escapeHtml(label)} ${n}</button>`;
        }).join("");
      catBox.innerHTML = `<span class="market-filter-label" data-i18n="filter.category">${t("filter.category")}</span>`
        + `<button class="seg-btn" data-action="dsh-market-cat" data-dsh-cat="" data-i18n="filter.all">${t("filter.all")}</button>` + chips;
      catBox.dataset.built = "1";
    }
    document.querySelectorAll("[data-action='dsh-market-cat']").forEach((b) => {
      b.classList.toggle("active", (b.dataset.dshCat || "") === (DSH_MARKET.category || ""));
    });

    if (!rows.length) {
      el.appendChild(marketEmpty("没有匹配的插件", "换个关键词，或点上方「全部」看排行"));
      return;
    }

    // 卡片网格（2026-12-02 重设计），与技能市场同一套渲染
    const grid = document.createElement("div");
    grid.className = "market-cards";
    rows.slice(0, 60).forEach((r) => {
      // 已装判定：与该 profile 的 dependencies / bundles 比对
      const prof = ((typeof DSH_DATA !== "undefined" && DSH_DATA && DSH_DATA.profiles) || [])
        .find((p) => p.name === DSH_MARKET.profile) || null;
      const installed = !!(prof && (prof.plugins || []).some((pl) => pl.name === r.name));
      const desc = String(r.description || "").trim();
      grid.appendChild(marketCard({
        name: r.name,
        sub: r.category_label || "未分类",
        // DSH 的 repository 是 github URL，从中取 owner；取不到退回色块
        icon: githubAvatarOf(String(r.repository || "").replace(/^.*github\.com[/:]/, "")),
        desc: desc || "（该插件未提供描述）",
        stats: [
          { icon: ICONS.star, text: String(r.stars || 0) },
          // 版本号可能是 commit hash（DSH catalog 里部分插件如此），
          // 只显示前 8 位 —— 完整值进 title。
          { icon: ICONS.tag, text: String(r.version || "").length > 12
              ? String(r.version).slice(0, 8) : (r.version || "无版本") },
        ],
        action: "安装",
        actName: "dsh-plugin-install",
        actVal: r.name,
        installed,
        title: r.repository || r.name,
      }));
    });
    el.appendChild(grid);
  }

  function setDshMarketCategory(cat) {
    DSH_MARKET.category = cat || "";
    paintDshMarket();
  }

  async function dshPluginInstall(name) {
    const profile = DSH_MARKET.profile || (dshProfileOptions()[0] || "");
    if (!profile) { modalNotice("err", "操作失败", "没有可用的 DSH profile"); return; }
    // 先取计划并展示：安装会改 package.json 两处，用户有权先看清楚
    const planRes = await runCli(["--dsh-plugin-install", name, "--dsh-profile", profile,
                                  "--dry-run", "--format", "json"]);
    let steps = [];
    let notes = [];
    if (planRes && planRes.code === 0) {
      try {
        const plan = JSON.parse(stripAnsi(planRes.stdout || "{}"));
        steps = plan.steps || [];
        notes = plan.notes || [];
      } catch (e) { /* 计划解析失败时仍可继续，下面有兜底文案 */ }
    }
    /* profile 在**安装时**才需要（2026-12-04 用户反馈）。
       ## 为什么从工具栏移走
       原来工具栏里有个 profile 下拉，长得像筛选器 —— 用户截图问
       「这个下拉框是什么意思？默认应该是全部吗」。
       它只决定「装到哪个 profile」，与浏览/搜索无关，放浏览区必然误导。
       ## 现在怎么选
       点「安装」时在本弹框内选，默认沿用上次（DSH_MARKET.profile）。 */
    const profs = dshProfileOptions();
    const profSelect = profs.length > 1
      ? `\n\n目标 profile：${profs.map((x) => (x === profile ? `[${x}]` : x)).join(" / ")}`
      : "";
    const detail = steps.length
      ? steps.map((s) => "· " + s).join("\n") + (notes.length ? "\n\n注意：\n" + notes.map((n) => "· " + n).join("\n") : "")
      : `将把 ${name} 装进 profile「${profile}」并追加到启用清单。`;
    const ok = await confirmModal("安装 DSH 插件",
      `目标 profile：${profile}\n\n${detail}\n\n会先备份 package.json，失败自动回滚。继续？`,
      false, "安装");
    if (!ok) return;
    if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
    await runTaskModal(`安装 ${name}`, async () => {
      const res = await runCli(["--dsh-plugin-install", name, "--dsh-profile", profile, "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      // 同卸载：`ok && partial` 是「清单改了但 pnpm 没落地」，
      // 主操作成功，不该报成失败（用户会以为没装上）。
      if (payload && payload.ok) {
        const partial = Boolean(payload.partial);
        return {
          ok: true,
          message: partial ? t("dsh.installedPartial") : (payload.message || t("dsh.installed")),
          detail: partial ? (payload.message || "") : "",
        };
      }
      return { ok: false, message: t("dsh.installFailed"),
               detail: (payload && (payload.reason || payload.message)) || cliErrDetail(res) };
    }, () => { loadDshPlugins(); loadDshMarket(); });
  }

  /* 卸载 DSH 插件（2026-12-03：从「仅市场」扩到插件表格）。
     ## profile 从哪来
     优先用按钮上的 `data-profile`（表格行知道自己在哪个 profile），
     回退到市场里选中的 profile —— 两个入口共用这一个函数。
     ## 为什么先跑 --dry-run
     后端会在计划阶段拒绝内置 bundle 与「profile 里没有该插件」，
     提前跑一次能把这两种情况变成人话提示，而不是让用户确认完才失败。 */
  /* ── DSH profile 管理（2026-12-05）─────────────────────────
     ## 为什么单独做这个弹框
     profile 是「一整套 DSH 配置」（bundle 声明 + patch 覆盖层 + 依赖），
     实测一个 18MB / 1027 个文件。删掉不可恢复 —— `dsh --from-default-profile`
     只能重建模板，patch 层（用户的模型清单等）全丢。
     ## 三条纪律（与后端一致）
     1. **先备份再删** —— 后端 `delete_profile` 打包 + 校验 patch 层存在才删
     2. **首版只删空 profile** —— 非空的引导先卸载插件，避免 DSH 起不来
     3. **手打名字确认** —— 用 confirmTypedKeyModal，不用普通确认框 */
  async function openDshProfileManager() {
    const profs = (DSH_DATA && DSH_DATA.profiles) || [];
    if (!profs.length) {
      modalNotice("info", "提示", "还没有读取到 profile，请先点「重新读取」");
      return;
    }
    // 逐 profile 预检（只读），拿到插件数 / 大小 / 能否删
    const rows = [];
    for (const p of profs) {
      let plan = null;
      try {
        const res = await runCli(["--dsh-profile-delete-preview", p.name, "--format", "json"]);
        if (res && res.code === 0) plan = JSON.parse(res.stdout || "{}");
      } catch (e) { plan = null; }
      rows.push({ name: p.name, plan });
    }

    const listHtml = rows.map((r) => {
      const pl = r.plan || {};
      const can = !!pl.ok;
      const size = pl.size_bytes ? (pl.size_bytes / 1024 / 1024).toFixed(1) + " MB" : "-";
      const reason = (pl.reasons || [])[0] || "";
      const btn = can
        ? `<button class="btn-soft sm list-act-danger" type="button"
             data-action="dsh-profile-delete" data-name="${escapeHtml(r.name)}"
             data-i18n="btn.delete">删除</button>`
        : `<span class="muted" title="${escapeHtml((pl.reasons || []).join('；'))}">${escapeHtml(t("dsh.profileLocked"))}</span>`;
      // 3 列：名字 / 规模（插件数 · 大小）/ 状态或操作。
      // 不可删的原因收进 title，不再单独占一列（会把弹框撑出横向滚动条）。
      const why = (pl.reasons || []).join("；");
      return `<tr${why ? ` title="${escapeHtml(why)}"` : ""}>
          <td class="mono">${escapeHtml(r.name)}</td>
          <td class="dsh-prof-scale">${pl.plugin_count ?? "-"} 个 · ${escapeHtml(size)}</td>
          <td class="dsh-op-cell">${btn}</td>
        </tr>`;
    }).join("");

    // 用 mountModal 而不是 modalNotice：modalNotice 只支持「结论 + 动作」，
    // 承载不了表格；这里需要一张完整的 profile 清单（含每行的删除入口）。
    mountModal(`<div class="modal-backdrop"><div class="modal cfm-card prof-mgr">
        <div class="cfm-title">${escapeHtml(t("dsh.profilesTitle"))}</div>
        <div class="hint" style="margin-bottom:var(--sp-4)">${escapeHtml(t("dsh.profilesIntro"))}</div>
        <div class="table-scroll"><table class="mcp-table dsh-table">
          <thead><tr>
            <th>${escapeHtml(t("dsh.colProfile"))}</th>
            <th>${escapeHtml(t("dsh.colScale"))}</th>
            <th class="dsh-op-cell">${escapeHtml(t("dsh.colOps"))}</th>
          </tr></thead>
          <tbody>${listHtml}</tbody></table></div>
        <div class="actions">
          <button class="btn-cancel close-push" id="prof-mgr-close" data-i18n="btn.close">${escapeHtml(t("btn.close"))}</button>
        </div>
      </div></div>`);
    /* 关闭按钮必须手动绑定（2026-12-05 用户实测「无法关闭」）。
       本项目**没有**关闭按钮的全局委托 —— 每个弹框自己写
       `$("xxx-close").onclick = closeModal`，与 cfgbak-close / mcpcls-close /
       ad-close 一致。我第一版漏了这行，于是弹框只能点遮罩或按 ESC 关。 */
    const _pmc = $("prof-mgr-close");
    if (_pmc) _pmc.onclick = closeModal;
  }

  async function deleteDshProfile(name) {
    if (!name) return;
    /* 手打名字确认：破坏性操作不能只点「确定」。
       备份由后端做（打包 + 校验 patch 层存在才删）。 */
    const ok = await confirmTypedKeyModal(
      t("dsh.deleteProfileTitle"),
      t("dsh.deleteProfileBody", { name }),
      name);
    if (!ok) return;
    await runTaskModal(t("dsh.deleteProfileTask", { name }), async () => {
      const res = await runCli(["--dsh-profile-delete", name,
                                "--confirm-name", name, "--format", "json"]);
      if (!res) return { ok: false, message: t("msg.failed"), detail: "run_cli 无返回" };
      let payload = null;
      try { payload = JSON.parse(stripAnsi(res.stdout || "")); } catch (e) { payload = null; }
      if (payload && payload.ok) {
        return { ok: true, message: payload.message || t("dsh.profileDeleted", { name }),
                 detail: payload.backup ? t("dsh.backupAt", { path: payload.backup }) : "" };
      }
      return { ok: false, message: (payload && payload.reason) || t("msg.failed"),
               detail: payload && payload.backup ? t("dsh.backupAt", { path: payload.backup }) : "" };
    }, () => { DSH_DATA = null; loadDshPlugins(); });
  }

  async function dshPluginUninstall(name, profileArg) {
    const profile = profileArg || DSH_MARKET.profile || (dshProfileOptions()[0] || "");
    if (!profile) { modalNotice("err", t("msg.failed"), t("dsh.noProfile")); return; }
    if (!name) { modalNotice("err", t("msg.failed"), "plugin name required"); return; }

    let plan = null;
    try {
      const dr = await runCli(["--dsh-plugin-uninstall", name,
                               "--dsh-profile", profile, "--dry-run", "--format", "json"]);
      if (dr && dr.code === 0) plan = JSON.parse(stripAnsi(dr.stdout || "{}"));
    } catch (e) { plan = null; }

    if (plan && plan.ok === false) {
      // 后端的拒绝理由已经是人话（内置 bundle / 该 profile 里没有这个插件）
      modalNotice("warn", t("msg.attention"), plan.reason || t("msg.failed"));
      return;
    }

    const lines = [
      t("dsh.uninstallBody", { profile, name }),
      "",
      ...(plan && plan.steps ? plan.steps : []),
      ...(plan && plan.notes ? plan.notes : []),
    ];
    const ok = await confirmModal(t("dsh.uninstallTitle"),
      lines.filter(Boolean).join("\n"), true, t("btn.uninstall"));
    if (!ok) return;
    if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
    await runTaskModal(`卸载 ${name}`, async () => {
      const res = await runCli(["--dsh-plugin-uninstall", name, "--dsh-profile", profile, "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      // 三态（2026-12-03 用户截图修）：
      //   ok && !partial → 完全成功
      //   ok && partial  → **主操作成功**，只是 pnpm install 没跑通
      //   !ok            → 清单都没改，真失败
      // 之前只看 `ok`，把中间那档报成「未完成」，用户以为插件还在。
      if (payload && payload.ok) {
        const partial = Boolean(payload.partial);
        return {
          ok: true,
          // runTaskModal 的契约只有 ok / message / detail / detailHtml，
          // 「部分成功」靠 message 措辞 + detail 说明表达（不能用 tone，会被忽略）
          message: partial ? t("dsh.uninstalledPartial") : (payload.message || t("dsh.uninstalled")),
          detail: partial ? (payload.message || "") : "",
        };
      }
      return { ok: false, message: t("dsh.uninstallFailed"),
               detail: (payload && (payload.reason || payload.message)) || cliErrDetail(res) };
    }, () => { loadDshPlugins(); loadDshMarket(); });
  }

  /* ── MCP 服务市场（2026-12-02）─────────────────────────────
     数据源是 MCP 官方 registry（分页 API）。与技能市场/DSH 市场的差异：
     · 安装 = 写端点库，**不是**装文件；写进客户端是另一步（--fix-mcp）
     · 条目分两种形态：远程（url）与本地包（command + args）
     因此列表里必须标出形态，否则用户不知道装进来的是哪种。 */
  let MCP_MARKET = { rows: [], loaded: false };

  function toggleMcpMarketPanel(show) {
    const el = $("mcp-market-panel");
    if (!el) return;
    const open = show === undefined ? el.classList.contains("hidden") : show;
    if (open) openOverlay(el); else closeOverlay(el);
    if (open) {
      // 打开即回全量（同上）：
      const qEl = $("mcp-market-query");
      if (qEl && qEl.value) qEl.value = "";
      if (!MCP_MARKET.loaded) loadMcpMarket("featured");
      else if (MCP_MARKET.query) { MCP_MARKET.query = ""; paintMcpMarket(MCP_MARKET.lastData || {}); }
    }
  }

  async function loadMcpMarket(mode) {
    const res = $("mcp-market-results");
    if (!res) return;
    const q = (($("mcp-market-query") || {}).value || "").trim();
    /* 空输入不再报错（2026-12-04 统一三市场行为）。
       原来点「搜索」但输入框空着会弹「请输入搜索词」——
       但用户的意图往往是「清掉筛选、看全部」，报错等于死路
       （只能想起来点「推荐」）。现在空 = 回首屏清单。 */
    if (mode === "search" && !q) {
      mode = "featured";
      const qEl = $("mcp-market-query");
      if (qEl) qEl.value = "";
    }
    res.className = "market-results list-rows";
    /* 加载态留在弹窗内（同 DSH 的理由：busy 遮罩会盖住弹窗） */
    res.innerHTML = `<div class="market-count">${escapeHtml(t("mcp.loading"))}</div>`;
    res.appendChild(marketSkeleton(6));
    try {
      const args = mode === "search"
        ? ["--mcp-market", "search", "--market-query", q, "--format", "json"]
        : ["--mcp-market", "featured", "--format", "json"];
      const out = await runCli(args);   // 不传 progress：避免全局遮罩盖住弹窗
      if (!out || out.code !== 0) {
        res.innerHTML = "";
        res.appendChild(marketEmpty("市场不可用",
          cliErrDetail(out) || "稍后重试，或检查能否访问 registry.modelcontextprotocol.io"));
        return;
      }
      let data = null;
      try { data = JSON.parse(stripAnsi(out.stdout || "{}")); } catch (e) { data = null; }
      if (!data || data.error) {
        res.innerHTML = "";
        res.appendChild(marketEmpty("市场不可用", (data && data.error) || "返回无法解析"));
        return;
      }
      MCP_MARKET.rows = data.results || [];
      MCP_MARKET.loaded = true;
      paintMcpMarket(data);
    } catch (e) {
      res.innerHTML = "";
      res.appendChild(marketEmpty("读取失败", String(e)));
    }
  }

  function paintMcpMarket(data) {
    const el = $("mcp-market-results");
    if (!el) return;
    el.innerHTML = "";
    el.className = "market-results list-rows";
    const rows = (data && data.results) || MCP_MARKET.rows || [];

    // 已入库判定：与该 profile 端点库的 key 比对
    const known = new Set(((SNAP && SNAP.mcp && SNAP.mcp.endpoints) || [])
      .map((e) => String(e.key || "")));

    const info = document.createElement("div");
    info.className = "market-count";
    info.textContent = `命中 ${(data && data.total) || rows.length} 条`
      + ((data && data.queries) ? ` · 取样词：${data.queries.join(" / ")}` : "");
    el.appendChild(info);

    if (!rows.length) {
      el.appendChild(marketEmpty("没有匹配的服务", "换个关键词，或点「推荐」看一批常用服务"));
      return;
    }

    // 卡片网格（2026-12-02 重设计）。MCP registry 没有安装量/star，
    // 统计行改为「形态 + 版本」—— 这两个是判断「能不能用」的实际依据。
    const grid = document.createElement("div");
    grid.className = "market-cards";
    rows.slice(0, 60).forEach((r) => {
      const installed = known.has(r.key);
      const kind = r.install_kind === "remote" ? "远程" : "本地包";
      const desc = String(r.description || "").trim();
      const detail = r.install_kind === "remote"
        ? (r.url || "")
        : `${r.command || ""} ${(r.args || []).join(" ")}`.trim();
      grid.appendChild(marketCard({
        name: r.key,
        sub: r.registry_name || "",
        // MCP registry 名形如 `io.github.owner/repo`，首段是反向域名而非
        // GitHub 用户名 —— githubAvatarOf 会返回空，于是退回首字母色块。
        // 少数条目名里带真实 owner 时能拿到图标。
        icon: githubAvatarOf(String(r.registry_name || "").replace(/^io\.github\./, "")),
        desc: desc || detail || "（registry 未提供描述）",
        stats: [
          { icon: ICONS.tag, text: kind },
          { icon: ICONS.info, text: r.version || "无版本" },
        ],
        action: "安装",
        actName: "mcp-market-install",
        actVal: r.registry_name,
        installed,
        title: `${detail}\n\n${desc}`.trim(),
      }));
    });
    el.appendChild(grid);
  }

  async function mcpMarketInstall(registryName) {
    if (!registryName) return;
    // 先取 dry-run 计划：本地包会带环境变量要求，用户必须看到
    let plan = null;
    try {
      const r = await runCli(["--mcp-market-install", registryName, "--dry-run", "--format", "json"]);
      if (r && r.code === 0) plan = JSON.parse(stripAnsi(r.stdout || "{}"));
    } catch (e) { plan = null; }

    const lines = [];
    if (plan) {
      lines.push(`端点 key：${plan.key}`);
      lines.push(`形态：${plan.transport === "stdio" ? "本地包（stdio）" : "远程（HTTP）"}`);
      if (plan.url) lines.push(`地址：${plan.url}`);
      if (plan.command) lines.push(`命令：${plan.command} ${(plan.args || []).join(" ")}`);
      if ((plan.env_required || []).length) {
        lines.push(`需要环境变量：${plan.env_required.join("、")}`);
      }
    } else {
      lines.push("（未能预览计划，将直接写入）");
    }
    const ok = await confirmModal("添加到端点库",
      `${lines.join("\n")}\n\n写入后还需「修复 MCP」才会生效到各客户端。继续？`,
      false, "添加");
    if (!ok) return;
    if (!tauriInvoke) { modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行"); return; }
    await runTaskModal(`添加 ${registryName}`, async () => {
      const res = await runCli(["--mcp-market-install", registryName, "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
      if (payload && payload.ok) return { ok: true, message: payload.next_step || "已写入端点库" };
      return { ok: false, message: "写入失败",
               detail: (payload && (payload.stderr || payload.reason)) || cliErrDetail(res) };
    }, () => { refreshBlocks(["mcp", "settings"]); loadMcpMarket("featured"); });
  }

  async function toggleMarketSourcesInline(btn) {
    const box = $("market-sources-inline");
    if (!box) return;
    const opening = box.classList.contains("hidden");
    box.classList.toggle("hidden", !opening);
    if (btn) btn.setAttribute("aria-expanded", opening ? "true" : "false");
    if (opening) await loadMarketSources("market-sources-inline");
  }

  async function runMarketSearch(btn) {
    const input = $("market-query");
    const q = ((input && input.value) || "").trim();
    /* 空输入 → 回推荐清单（2026-12-04 统一三市场）。
       原来报错「请输入搜索词」，用户的意图常是「清掉筛选看全部」。 */
    if (!q) {
      // 清空后点搜索 = 恢复推荐清单（与 DSH / MCP 一致）
      await loadMarketFeatured();
      return;
    }
      // GitHub 地址走仓库预览分支（2026-11-14）：仓库常含多个技能，
      // 必须先列出来让用户选，不能直接丢给 add。
      if (/^(https?:\/\/|git@|ssh:\/\/git@)/i.test(q)) {
        return runMarketRepoPreview(q, btn);
      }
    clearMarketRepo();   // 关键词搜索时清掉上一轮的仓库预览，避免两套入口结果并存
    if (btn) { btn.disabled = true; btn.textContent = "搜索中…"; }
    renderMarketProgress([{ text: `正在搜索「${q}」`, kind: "info" }]);
    try {
      // 作者限定（2026-12-01）：`npx skills find --owner` 支持按组织过滤，
      // 这是当前可用的最接近「分类浏览」的能力（skills.sh 无公开 JSON API，
      // 强行爬 HTML 不稳定）。留空则不限定。
      const ownerEl = $("market-owner");
      const owner = ((ownerEl && ownerEl.value) || "").trim();
      const args = ["--market", "search", "--market-query", q, "--format", "json"];
      if (owner) args.splice(4, 0, "--market-owner", owner);
      const res = await runCli(args, `搜索技能市场：「${q}」（联网查询）`);
      if (!res || res.code !== 0) {
        appendMarketProgress((res && res.stderr) || "搜索失败", "err");
        return;
      }
      renderMarketResults(JSON.parse(res.stdout || "{}"));
    } catch (e) {
      appendMarketProgress("搜索返回无法解析", "err");
    } finally {
      if (btn) { btn.disabled = false; btn.textContent = "搜索"; }
    }
  }

  /** 安装量中文化：上游给的是 "368.7K installs" 这类英文原文，直接铺在界面上很别扭。 */
  function fmtInstalls(raw) {
    const m = String(raw || "").match(/([\d.]+)\s*([KMB]?)/i);
    if (!m) return String(raw || "").trim();
    const n = parseFloat(m[1]);
    if (!isFinite(n)) return String(raw || "").trim();
    const mult = { K: 1e3, M: 1e6, B: 1e9 }[(m[2] || "").toUpperCase()] || 1;
    const v = n * mult;
    if (v >= 1e8) return (v / 1e8).toFixed(1).replace(/\.0$/, "") + " 亿次安装";
    if (v >= 1e4) return (v / 1e4).toFixed(1).replace(/\.0$/, "") + " 万次安装";
    return Math.round(v) + " 次安装";
  }

  /** 规范 2.2 的列表行：主标题（包名，mono）+ 元信息（安装量）+ 右侧操作。 */
  /* `btnClass` 是可选的第 7 参（2026-12-01）：用来给「卸载」这类不可逆操作
     加危险色。放在末尾而不是第 3 参，是为了不动既有的 3 个调用点。 */
  function marketRow(title, meta, btnText, action, dataKey, dataVal, btnClass) {
    const row = document.createElement("div");
    row.className = "list-row";
    const main = document.createElement("div");
    main.className = "list-main";
    const t = document.createElement("div");
    t.className = "list-title mono";
    t.textContent = title;
    const m = document.createElement("div");
    m.className = "list-meta";
    m.textContent = meta || "";
    main.appendChild(t);
    if (meta) main.appendChild(m);
    row.appendChild(main);
    if (btnText) {
      const btn = document.createElement("button");
      btn.className = "btn-soft list-act" + (btnClass ? " " + btnClass : "");
      btn.dataset.action = action;
      btn.dataset[dataKey] = dataVal;
      btn.textContent = btnText;
      row.appendChild(btn);
    }
    return row;
  }

  /** 规范 2.5：空状态要说清"为什么空"和"怎么让它不空"，不留白屏。 */
  function marketEmpty(title, hint) {
    const box = document.createElement("div");
    box.className = "list-empty";
    const b = document.createElement("b");
    b.textContent = title;
    box.appendChild(b);
    box.appendChild(document.createTextNode(hint || ""));
    return box;
  }

    // ── GitHub 仓库预览与选择性安装（2026-11-14）──────────────────────
    /** 预览仓库内技能。只读：调用 `--market-preview`（npx skills add -l）。 */
    async function runMarketRepoPreview(url, btn) {
      clearMarketRepo();
      if (btn) { btn.disabled = true; btn.textContent = "读取中…"; }
      renderMarketProgress([{ text: `正在读取仓库「${url}」`, kind: "info" }]);
      try {
        const res = await runCli(["--market-preview", url, "--format", "json"],
                                 "读取 GitHub 仓库技能列表（只读，不安装）");
        if (!res || res.code !== 0) {
          // stderr 常为空（scan.py 把拒绝原因写在 stdout），两处都要看，
          // 否则用户只看到「仓库读取失败」，不知道是「仅允许 github.com」。
          clearMarketRepo();
          const detail = ((res && (res.stderr || res.stdout)) || "").trim()
            .split("\n").filter(Boolean).pop() || "仓库读取失败";
          appendMarketProgress(detail, "err");
          return;
        }
        let plan;
        try { plan = JSON.parse(res.stdout || "{}"); }
        catch (e) {
          clearMarketRepo();
          appendMarketProgress("仓库返回无法解析", "err");
          return;
        }
        if (!plan.ok) {
          clearMarketRepo();
          appendMarketProgress(plan.reason || "仓库地址无效", "err");
          return;
        }
        renderMarketRepo(plan);
      } catch (e) {
        appendMarketProgress("仓库返回无法解析", "err");
      } finally {
        if (btn) { btn.disabled = false; btn.textContent = "搜索"; }
      }
    }

    /** 渲染仓库预览区：显示来源、技能名输入框与两个安装入口。 */
    /** 渲染仓库预览区：来源 + 技能清单（可勾选）+ 安装入口。 */
    function renderMarketRepo(plan) {
      renderMarketProgress([]);
      const el = $("market-repo");
      if (!el) return;
      el.classList.remove("hidden");
      el.innerHTML = "";

      const skills = Array.isArray(plan.skills) ? plan.skills : [];
      REPO_PREVIEW = { source: plan.source || "", skills };

      // 头部：来源 + 计数 + 两个安装按钮
      const head = document.createElement("div");
      head.className = "list-row";
      const main = document.createElement("div");
      main.className = "list-main";
      const title = document.createElement("div");
      title.className = "list-title mono";
      title.textContent = plan.source || "";
      const meta = document.createElement("div");
      meta.className = "list-meta";
      const _scx = (SNAP && SNAP.skills && SNAP.skills.skill_counts) || {};
      meta.textContent = (_scx.total
        ? `共 ${_scx.total} 个技能（顶层 ${_scx.top_level} + 嵌套 ${_scx.nested}）`
        : `共 ${skills.length} 个技能`) +
        (plan.count_mismatch
          ? `（注意：仓库声明 ${plan.declared_count} 个，解析出 ${skills.length} 个，清单可能不完整）`
          : "，勾选后点「安装所选」");
      main.appendChild(title);
      main.appendChild(meta);

      const pick = document.createElement("button");
      pick.className = "btn-soft list-act";
      pick.dataset.action = "market-repo-pick";
      pick.dataset.src = plan.source || "";
      pick.textContent = "安装所选";
      const all = document.createElement("button");
      all.className = "btn-soft list-act";
      all.dataset.action = "market-repo-all";
      all.dataset.src = plan.source || "";
      all.textContent = "安装全部";
      head.appendChild(main);
      head.appendChild(pick);
      head.appendChild(all);
      el.appendChild(head);

      // 清单：每行一个复选框 + 名字 + 描述首句
      if (!skills.length) {
        el.appendChild(marketEmpty("没有找到技能", "该仓库可能不含 SKILL.md，或清单读取失败"));
        return;
      }
      const box = document.createElement("div");
      box.className = "list-rows";
      box.id = "market-repo-list";
      skills.forEach((s) => {
        const row = document.createElement("label");
        row.className = "list-row";
        row.style.cursor = "pointer";
        const cb = document.createElement("input");
        cb.type = "checkbox";
        cb.className = "market-repo-cb";
        cb.value = s.name;
        cb.dataset.name = s.name;
        row.appendChild(cb);

        const cell = document.createElement("div");
        cell.className = "list-main";
        const t = document.createElement("div");
        t.className = "list-title mono";
        t.textContent = s.name;
        const m = document.createElement("div");
        m.className = "list-meta";
        m.textContent = s.description || "";
        cell.appendChild(t);
        cell.appendChild(m);
        row.appendChild(cell);
        box.appendChild(row);
      });
      el.appendChild(box);

      // 快捷：全选 / 全不选
      const bar = document.createElement("div");
      bar.className = "market-toolbar";
      const selAll = document.createElement("button");
      selAll.className = "btn-soft";
      selAll.dataset.action = "market-repo-select-all";
      selAll.textContent = "全选";
      const selNone = document.createElement("button");
      selNone.className = "btn-soft";
      selNone.dataset.action = "market-repo-select-none";
      selNone.textContent = "全不选";
      bar.appendChild(selAll);
      bar.appendChild(selNone);
      el.appendChild(bar);
    }

    /** 取当前勾选的技能名。 */
    /** 全选 / 全不选仓库技能复选框。 */
    function toggleRepoChecks(on) {
      document.querySelectorAll(".market-repo-cb").forEach((cb) => { cb.checked = !!on; });
    }

    function selectedRepoNames() {
      return Array.from(document.querySelectorAll(".market-repo-cb:checked"))
        .map((cb) => cb.value);
    }

    function clearMarketRepo() {
      const el = $("market-repo");
      if (el) { el.classList.add("hidden"); el.innerHTML = ""; }
    }

    /** 从仓库安装：allSkills=true 时装全部，否则读输入框的技能名。 */
    async function executeRepoInstall(src, allSkills) {
      if (!tauriInvoke) {
        modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行");
        return;
      }
      let names;
      if (allSkills) {
        names = "*";
      } else {
        const picked = selectedRepoNames();
        if (!picked.length) {
          modalNotice("err", "操作失败", "请先勾选要安装的技能，或点「安装全部」");
          return;
        }
        names = picked.join(",");
      }
      const argv = ["--market-install", src, "--market-skills", names,
                    "--yes", "--format", "json"];
      const label = allSkills ? "全部技能" : `${names.split(",").length} 个技能`;
      appendMarketProgress(`正在从 ${src} 安装${label}`, "info");
      const res = await runCli(argv, `安装：从 ${src} 拉取`);
      reportMarketExec(res, `从 ${src} 安装`);
      await refreshBlocks(["skills"]);
    }

    async function confirmRepoInstall(src, allSkills) {
      // 先校验再确认：没勾选时不该先弹「确定要安装吗」再报错，
      // 用户点「确定」后才发现什么都没装，体验与预期相反。
      let picked = [];
      if (!allSkills) {
        picked = selectedRepoNames();
        if (!picked.length) {
          modalNotice("err", "操作失败", "请先勾选要安装的技能，或点「安装全部」");
          return;
        }
      }
      const msg = allSkills
        ? `确定要从「${src}」安装该仓库的全部技能吗？\n\n它们都会写入统一技能库。`
        : `确定要从「${src}」安装这 ${picked.length} 个技能吗？\n\n${picked.join("、")}\n\n它们都会写入统一技能库。`;
      // 必须用 confirmModal：Tauri ACL 不给 dialog:confirm。
      if (!(await confirmModal("安装技能", msg, false, "安装"))) { return; }
      executeRepoInstall(src, allSkills);
    }

    // ── 从 GitHub 安装（2026-11-15，独立入口）──────────────────────────
    // 与市场弹窗里那条路径共用 --market-preview / --market-install 出口，
    // 只是把「贴地址」这件事放到一个自己说明自己的按钮后面。


    /** 读取仓库技能清单。只读：走 --market-preview，绝不安装。 */



    /** 把命令失败转成一句人能读的话；兼容 scan.py 的 JSON err 与纯 stderr。 */
    function cliFailureText(res, fallback) {
      let payload = null;
      try { payload = JSON.parse((res && res.stdout) || ""); } catch (e) { payload = null; }
      if (payload) {
        const msg = payload.reason || payload.err || payload.error;
        if (msg) return String(msg).trim().slice(0, 400);
      }
      const raw = ((res && (res.stderr || res.stdout)) || "").trim();
      if (!raw) return fallback || "命令退出码非 0，且没有任何输出";
      // 原始 traceback 对用户没有意义：取最后一行（通常是异常类型与消息），
      // 其余内容不再铺进界面。
      const tail = raw.split("\n").map((x) => x.trim()).filter(Boolean).slice(-1)[0];
      if (/^Traceback|^\s*File "/.test(raw)) {
        return `内部错误：${tail || "未知异常"}（完整堆栈见终端日志）`;
      }
      return tail.slice(0, 400);
    }


    // ── 技能来源视图（2026-11-15）────────────────────────────────────
    // 数据源是 npx skills 的 lock（`~/.agents/.skill-lock.json`），只读投影。
    // 覆盖缺口（库里有的技能 lock 里没登记）必须显式说明，不能把「没记录」
    // 渲染成「没有来源」。
    function toggleProvenancePanel(show) {
      const el = $("provenance-panel");
      if (!el) return;
      const open = show === undefined ? el.classList.contains("hidden") : show;
      if (open) { openOverlay(el); loadProvenance(); } else { closeOverlay(el); }
    }

    async function loadProvenance() {
      const sum = $("provenance-summary");
      const list = $("provenance-list");
      if (sum) sum.textContent = "正在读取来源记录…";
      if (list) { list.innerHTML = ""; list.className = "market-results"; }
      const res = await runCli(["--skill-provenance", "--format", "json"],
                               "读取技能来源（只读）");
      if (!res || res.code !== 0) {
        if (sum) sum.textContent = ((res && (res.stderr || res.stdout)) || "读取失败").slice(0, 300);
        return;
      }
      let payload = null;
      try { payload = JSON.parse(res.stdout || "{}"); } catch (e) { payload = null; }
      if (!payload) { if (sum) sum.textContent = "返回内容无法解析"; return; }
      renderProvenance(payload);
    }

    function renderProvenance(payload) {
      const sum = $("provenance-summary");
      const list = $("provenance-list");
      if (!sum || !list) return;
      const s = payload.summary || {};
      const groups = payload.groups || [];

      // 汇总：有缺口时说清缺口，不做「全部都有来源」的暗示。
      sum.innerHTML = "";
      const line1 = document.createElement("div");
      line1.textContent = `${s.recorded || 0} 个技能有来源记录，来自 ${s.sources || 0} 个仓库`;
      sum.appendChild(line1);
      if (s.installed_total != null && s.unrecorded) {
        const line2 = document.createElement("div");
        line2.className = "list-meta";
        line2.textContent = `统一库共 ${s.installed_total} 个技能，`
          + `${s.unrecorded} 个没有来源记录（手工拷入或整仓库形态）`;
        sum.appendChild(line2);
      }

      list.innerHTML = "";
      list.className = "market-results list-rows";
      if (!groups.length) {
        list.appendChild(marketEmpty("还没有来源记录",
          "用「从 GitHub 安装」装技能后，这里会按来源仓库分组显示。"));
        return;
      }
      groups.forEach((g) => {
        const head = document.createElement("div");
        head.className = "list-row";
        const main = document.createElement("div");
        main.className = "list-main";
        const t = document.createElement("div");
        t.className = "list-title mono";
        t.textContent = g.source;
        const m = document.createElement("div");
        m.className = "list-meta";
        const names = (g.skills || []).map((x) => x.name).join("、");
        m.textContent = `${g.count} 个：${names}`;
        main.appendChild(t);
        main.appendChild(m);
        head.appendChild(main);
        list.appendChild(head);
      });
    }

    /* ── 多语言（i18n，2026-12-02）──────────────────────────
     ## 数据来源
     语言包由后端合并好后一次取回（`--locale-bundle <code>`）：缺的键已
     回退基准语言，前端只查一张表。**不在前端做多级回退** —— 那样任何一个
     键拼错都会静默显示裸键名（`nav.overvew`），很难发现。

     ## 应用方式
     两种：
       · `data-i18n="key"` —— 静态标记，`applyI18n()` 一次性替换 textContent
       · `t("key", {n: 3})` —— JS 里动态拼接
     静态标记优先：新文案用 `data-i18n` 写，改语言时不必重新渲染整页。

     ## 未翻译时的行为
     `t()` 查不到键就**原样返回键名**，不猜、不吞 —— 裸键名在界面上一眼可见，
     比"显示中文但其实是另一个键"更容易发现。 */
  let I18N = { code: "zh", messages: {}, missing: [], loaded: false };

  /* 内置兜底字典（2026-12-08）。
     ## 为什么需要
     完整语言包来自 CLI 的 `--locale-bundle`。CLI 未安装时那个命令必然失败，
     `I18N.messages` 为空 → `t()` 只能返回键名 → 整个界面变成
     `nav.overview` / `stat.managedClients` 这样的裸键名。
     实测新设备打开 App：导航、统计卡标签、按钮全是键名，用户完全看不懂。
     ## 收录范围
     · 所有 `data-i18n*` 静态标记（HTML 骨架）
     · 常用前缀的动态拼接键（nav/btn/page/stat/state/ov/...）
     合计 415 个键、约 12 KB。
     ## 为什么不干脆内联整个语言包
     zh.json 有 800+ 键、约 40 KB；这里只取界面骨架，约
     12 KB，足够让用户看懂「需要装 CLI」，
     又不至于把 HTML 撑大。数据类长文案（表格列、帮助文本）缺了也不影响操作。 */
  const I18N_BUILTIN = {
    "adv.adviseTitle": "推荐",
    "adv.applyAndRerun": "应用并重新分析",
    "adv.bad": "没帮助",
    "adv.chatEmpty": "说说你的约束或问题，我会据此调整建议",
    "adv.chatHint": "说出你的约束，之后的分析都会遵守",
    "adv.chatPlaceholder": "例如：我不做 PPT，飞书那套也不用",
    "adv.chatTitle": "对话",
    "adv.chipExcludeTip": "已否决，不会出现在建议里",
    "adv.chipIncludeTip": "已要求，会优先考虑",
    "adv.clear": "清空",
    "adv.clearBody": "将清空全部对话记录与已记录的约束偏好。此操作不可撤销。",
    "adv.clearTitle": "清空对话",
    "adv.clients": "客户端",
    "adv.composerHint": "Enter 发送 · Shift+Enter 换行",
    "adv.copy": "复制",
    "adv.emptyHint": "先点「读取现状」看工具能收集到什么，再点下面的按钮让 AI 给建议。AI 分析需要 30-60 秒。",
    "adv.emptyTitle": "还没有分析过",
    "adv.feedbackApplied": "已记录：{list}。正在重新分析…",
    "adv.feedbackFail": "解析反馈失败",
    "adv.feedbackSaved": "已记录你的反馈",
    "adv.gaps": "仍空缺",
    "adv.good": "有帮助",
    "adv.healthy": "健康",
    "adv.installAllBody": "将依次安装 {n} 个包：\n\n{list}{bad}\n\n每个都会先拉取上游仓库再写入统一库。",
    "adv.installAllResult": "成功 {ok} 个，失败 {fail} 个（可在技能库核对）",
    "adv.installAllSkip": "另有 {n} 个包未通过校验，将被跳过",
    "adv.installAllTitle": "批量安装",
    "adv.installBody": "将安装「{pkg}」。\n\n执行命令：{cmd}\n\n来源为第三方仓库，安装前请确认可信。",
    "adv.installDoneTitle": "安装完成",
    "adv.installFailTitle": "安装失败",
    "adv.installPartialTitle": "部分完成",
    "adv.installTitle": "安装技能",
    "adv.installed": "已安装 {pkg}",
    "adv.installedDetail": "已确认 {n} 个技能在统一库",
    "adv.installing": "安装 {pkg}",
    "adv.nextStep": "下一步",
    "adv.nodeAdvise": "推荐结果",
    "adv.nodeConstraint": "已生效的约束",
    "adv.nodeDone": "完成",
    "adv.nodeOrganize": "整理结果",
    "adv.nodeRead": "读取本机安装",
    "adv.nodeResume": "待读取现状",
    "adv.nodeRunning": "AI 正在分析",
    "adv.nodeWait": "等待开始",
    "adv.nodeWaiting": "等你继续说",
    "adv.organizeTitle": "整理",
    "adv.parsingFeedback": "正在解析反馈…",
    "adv.pickOne": "选一个开始分析",
    "adv.readFail": "读取失败",
    "adv.reading": "正在读取本机安装…",
    "adv.resumeHint": "有 {n} 条约束还在生效。点「读取现状」看我这次能收集到什么，再让 AI 按这些约束给建议。",
    "adv.resumeTitle": "已记住你的约束",
    "adv.rules": "规则版",
    "adv.runAdvise": "推荐：该装什么",
    "adv.runAdviseDesc": "补哪些能力缺口，附市场候选与安装量",
    "adv.runOrganize": "整理：现有怎么剪",
    "adv.runOrganizeDesc": "找出冗余、过时、重叠，给可执行动作",
    "adv.send": "发送（Enter）",
    "adv.skills": "技能",
    "adv.stepNoCtx": "未附摘要（先点「读取现状」可让回答更准）",
    "adv.stepSend": "已收到消息",
    "adv.stepWait": "等待模型回复",
    "adv.stepWithCtx": "已附带当前安装摘要",
    "adv.thinking": "思考过程",
    "adv.thinkingHint": "推理模型通常需要 30-60 秒。期间可以切到其它页，不会中断。",
    "adv.tokenTip": "输入 {i} · 输出 {o} · 其中思考 {r}",
    "adv.upgradeBody": "将升级「{name}」到上游最新版，覆盖本地内容。",
    "adv.upgradeTitle": "升级技能",
    "adv.upgraded": "已升级 {name}",
    "adv.upgrading": "升级 {name}",
    "adv.usage": "用量 {n} tok",
    "adv.waitingHint": "可以否决某条、追加约束，或让我重新分析",
    "adv.you": "你",
    "aria.analysisView": "分析视图",
    "aria.expandNested": "展开子技能",
    "aria.filterByCat": "按分类筛选",
    "aria.filterByState": "按启用状态筛选",
    "aria.gridView": "网格视图",
    "aria.limitAuthor": "限定作者/组织",
    "aria.listView": "列表视图",
    "aria.moreSkillOps": "更多技能操作",
    "aria.provenance": "技能来源视图",
    "aria.rulesFile": "约束文件 {ratio}，点击查看",
    "aria.searchMarket": "搜索技能市场或粘贴 GitHub 地址",
    "aria.searchSkills": "搜索技能",
    "aria.skillActions": "技能操作",
    "aria.statWindow": "统计窗口",
    "aria.viewDetail": "查看 {name} 详情",
    "aria.viewToggle": "视图切换",
    "auto.202f76d4": "长任务可以随时取消，取消会立刻终止正在运行的扫描",
    "auto.2910b8e3": "已用 0 秒",
    "auto.2d258780": "全部时间",
    "auto.38108eaa": "刷新",
    "auto.4f390fce": "尚未运行对比：点「立即对比」查看自上次以来的变化",
    "auto.64c30904": "运行快照对比",
    "auto.65a834ad": "使用统计",
    "auto.666b4aff": "执行中…",
    "auto.72a71ba7": "技能来源",
    "auto.75319674": "强制重新统计",
    "auto.7b16363d": "整理建议",
    "auto.84f3a0eb": "快照对比（IDE/Agent / MCP / Skill）；点击「运行快照对比」刷新",
    "btn.addAgent": "添加 IDE / API",
    "btn.addEndpoint": "添加端点",
    "btn.addManual": "手动添加",
    "btn.advisorInventory": "读取现状",
    "btn.advisorSettings": "AI 配置",
    "btn.apply": "应用",
    "btn.backupNow": "立即备份",
    "btn.cancel": "取消",
    "btn.checkUpdates": "检查更新",
    "btn.cleanBackup": "清理备份",
    "btn.cleanStale": "清理登记残留",
    "btn.clearActive": "清除活动端点",
    "btn.clearConfig": "清除配置",
    "btn.close": "关闭",
    "btn.commit": "提交改动",
    "btn.compareNow": "立即对比",
    "btn.copy": "复制",
    "btn.copyList": "复制清单",
    "btn.delete": "删除",
    "btn.details": "详情",
    "btn.editConfig": "编辑配置",
    "btn.export": "导出",
    "btn.exportTemplate": "导出模板",
    "btn.fixAll": "一键修复所有",
    "btn.fixLinks": "修复链接",
    "btn.forceRefresh": "强制刷新",
    "btn.import": "导入",
    "btn.importLocale": "导入语言包",
    "btn.insight": "技能使用分析",
    "btn.install": "安装",
    "btn.installAll": "全部安装",
    "btn.installSkill": "安装技能",
    "btn.locate": "定位",
    "btn.manageProfiles": "管理 profile",
    "btn.marketSources": "市场源",
    "btn.mcpMarket": "服务市场",
    "btn.more": "更多",
    "btn.on": "开启",
    "btn.openDocs": "查看安装文档",
    "btn.plugins": "插件市场",
    "btn.provenance": "来源视图",
    "btn.pullShort": "拉取",
    "btn.pushShort": "推送",
    "btn.recheck": "重新全量检查",
    "btn.recommend": "推荐",
    "btn.refreshAudit": "刷新审计",
    "btn.refreshMcp": "刷新 MCP",
    "btn.refreshSkills": "刷新技能",
    "btn.registerDir": "登记本地目录",
    "btn.reload": "重新读取",
    "btn.rescan": "重新扫描",
    "btn.restore": "恢复",
    "btn.save": "保存",
    "btn.search": "搜索",
    "btn.switchActive": "切换活动端点",
    "btn.uninstall": "卸载",
    "btn.upgradeAll": "一键升级",
    "btn.upgradeAllOld": "升级过时项",
    "btn.upgradeOne": "升级",
    "btn.viewDetail": "查看详情",
    "common.unknown": "未知",
    "dir.browser": "浏览器",
    "dir.claude": "Claude",
    "dir.design": "设计",
    "dir.git": "Git",
    "dir.test": "测试",
    "empty.loading": "加载中…",
    "empty.noMatch": "没有匹配的技能",
    "empty.noMatchHint": "换个关键词再试",
    "empty.notDetected": "未检测到",
    "filter.all": "全部",
    "filter.category": "分类",
    "filter.cliDep": "依赖 CLI",
    "filter.disabled": "未启用",
    "filter.enabled": "已启用",
    "filter.installed": "已安装",
    "filter.label": "筛选",
    "filter.notInstalled": "未安装",
    "filter.partial": "部分启用",
    "filter.updatable": "可升级",
    "foot.live": "实时读取，写入带备份回滚",
    "label.quickDirs": "常见方向",
    "msg.attention": "请注意",
    "msg.done": "已完成",
    "msg.failed": "操作失败",
    "msg.ruleSync": "{c} {s}共享约束同步",
    "msg.skillBackedUp": "{n} 已备份",
    "msg.switchFailed": "切换失败",
    "nav.advisor": "AI 顾问",
    "nav.agents": "IDE / Agent",
    "nav.commandPalette": "命令面板",
    "nav.dsh": "DSH 插件",
    "nav.group.manage": "管理",
    "nav.group.system": "系统",
    "nav.mcp": "MCP",
    "nav.overview": "概览",
    "nav.settings": "设置",
    "nav.skills": "Skills",
    "note.byInstallState": "按安装状态（真实检测）展示。",
    "ov.diffTitle": "变更对比 · 3 维度",
    "ov.fullCheck": "全量检查",
    "ov.fullCheckHint": "与后台巡检同源；端点连通性独立于配置审计",
    "ov.manageMcp": "管理 MCP 端点",
    "ov.noChanges": "自上次快照以来未发现变更（当前：IDE/Agent {a}、MCP {m}、技能 {s}）",
    "ov.notChecked": "尚未检查：点右上「重新全量检查」后显示 3 维度配置审计与端点连通性结果。",
    "ov.quickActions": "快捷操作",
    "ov.recentChanges": "最近变更",
    "ov.recentHint": "与上次快照相比，IDE / Agent、MCP、技能有哪些变化",
    "page.advisor.hint": "基于当前安装情况，分析该装什么、现有该怎么整理",
    "page.agents.hint": "安装状态、配置正确性、Skills 路径",
    "page.agents.title": "IDE / Agent",
    "page.changes.title": "变更详情",
    "page.dsh.hint": "DeepSeek Harness 各 profile 的插件与启用状态（只读；patch 层 config 值不显示）",
    "page.dsh.title": "DSH 插件",
    "page.mcp.hint": "每客户端挂载与 MCP 清单；「自动」= 未显式声明 mcp_attach，按端点库全集期望；端点库请在「设置」中管理",
    "page.mcp.title": "MCP",
    "page.next": "下一页",
    "page.nth": "第 {n} 页",
    "page.overview.hint": "客户端、技能、MCP 健康总览",
    "page.overview.title": "概览",
    "page.perPage": "每页",
    "page.perPageAria": "每页显示条数",
    "page.perPageOpt": "{n} 条/页",
    "page.prev": "上一页",
    "page.range": "第 {s}-{e} 条 / 共 {t} 条",
    "page.settings.hint": "通用配置集中管理；业务操作在对应菜单",
    "page.settings.title": "设置",
    "page.skills.hint": "技能清单与每客户端启用状态",
    "page.skills.title": "Skills",
    "page.total": "共 {n} 条",
    "ph.blankUsesDefault": "留空 = 使用内置默认值",
    "ph.blankUsesDirName": "留空则用目录名",
    "ph.commitMsg": "chore: 同步技能改动",
    "ph.displayName": "显示名",
    "ph.displayName2": "显示名称",
    "ph.endpointKey": "endpoint key（如 my-endpoint）",
    "ph.exportPath": "导出路径（绝对路径或 icloud）",
    "ph.filterMainstream": "过滤主流（如 deepseek / cursor）",
    "ph.githubToken": "github_pat_… 或 ghp_…",
    "ph.importPath": "导入包路径（绝对路径或 icloud）",
    "ph.limitAuthor": "限定作者（可选）",
    "ph.mcpServerName": "MCP server name（如 hermes）",
    "ph.scanPath": "~/.foo/skills（可选）",
    "ph.searchMcp": "搜服务名或用途（如 filesystem / github）",
    "ph.searchNamePath": "搜索名称或路径…",
    "ph.searchPalette": "搜索页面、操作或技能…",
    "ph.searchPlugin": "搜插件名或描述",
    "ph.searchSkillName": "搜索技能名称",
    "ph.skillDesc": "一句话说明这个 skill 干什么",
    "ph.token": "Bearer token 或 API key",
    "set.about": "关于",
    "set.aboutBlurb": "本地多客户端 Skill / MCP 合规审计与修复工具。完整文档见仓库 README · CHANGELOG · SECURITY。",
    "set.activeEndpoint": "活动端点",
    "set.activeEndpointNote": "活动端点是所有客户端共享的统一 MCP 端点。切换后所有客户端的 MCP 配置将指向新端点。",
    "set.agentPaths": "IDE / Agent 默认路径",
    "set.agentPathsNote": "内置注册表已收录主流 IDE / Agent 的默认 APP / CLI / CONFIG 路径；点「详情」可编辑。",
    "set.aiApiKey": "API Key",
    "set.aiBadJson": "后端返回的不是合法 JSON，可能是 CLI 报错",
    "set.aiBaseUrl": "端点地址",
    "set.aiDisable": "停用",
    "set.aiEmptyList": "端点没有返回任何模型，可手工填写模型名",
    "set.aiEnable": "启用",
    "set.aiIntro": "配置后可用「AI 推荐」与「AI 整理」分析当前安装",
    "set.aiIntroTip": "支持所有 OpenAI 兼容端点：DeepSeek / 智谱 / Kimi / Ollama / one-api 等。模型名建议用「拉取」从端点读取真实列表。密钥只存本机 data/ai_config.json（0600），不随备份同步。",
    "set.aiLoadFail": "读取配置失败",
    "set.aiLoadModels": "拉取",
    "set.aiLoadingModels": "正在拉取模型列表…",
    "set.aiModel": "模型",
    "set.aiModelPlaceholder": "（选择或手填）",
    "set.aiModelsFail": "拉取失败：{reason}（可手填模型名）",
    "set.aiModelsOk": "已拉取 {n} 个模型，可从下拉选择",
    "set.aiNoCli": "桌面端未连通后端（浏览器预览模式），请在 App 内操作",
    "set.aiNotReady": "未就绪",
    "set.aiReady": "已就绪",
    "set.aiSaveFail": "保存失败，请检查输入",
    "set.aiSpec": "容量规格",
    "set.aiSpecBudget": "当前预算",
    "set.aiSpecContext": "上下文",
    "set.aiSpecContextPlaceholder": "留空则自动",
    "set.aiSpecFromBuiltin": "厂商官方",
    "set.aiSpecFromCache": "已探测（缓存）",
    "set.aiSpecFromGuess": "名称推断",
    "set.aiSpecFromUnknown": "未知模型",
    "set.aiSpecGuessHint": "从模型名推断，可靠性中等。建议核对厂商文档后手动确认。",
    "set.aiSpecManual": "手动指定",
    "set.aiSpecOutput": "最大输出",
    "set.aiSpecOutputPlaceholder": "留空则自动",
    "set.aiSpecProbe": "探测",
    "set.aiSpecProbeFail": "探测失败：{reason}",
    "set.aiSpecProbeKnown": "已知模型无需探测；探测用于确认实际可用上限",
    "set.aiSpecProbeOk": "探测完成：上下文 ≥ {n} token",
    "set.aiSpecProbing": "探测中…（会消耗 token）",
    "set.aiSpecRefresh": "刷新",
    "set.aiSpecRefreshing": "读取规格…",
    "set.aiSpecUnknownHint": "表里没有这个模型。可点「探测」自动测出上限，或在下方手动填写。",
    "set.aiTest": "测试连接",
    "set.aiTestFail": "测试失败：{reason}",
    "set.aiTestOk": "连通成功，模型回复：{reply}",
    "set.aiTesting": "正在测试…",
    "set.aiTitle": "AI 接入",
    "set.appearance": "外观",
    "set.appearanceNote": "主题与缩放偏好保存在本机（localStorage），缩放会即时生效。",
    "set.autoDiscover": "自动发现新工具",
    "set.autoDiscoverNote": "开启后，扫描会按下面的路径寻找还没登记过的 IDE / Agent，找到就自动加进工具清单，并接管它的技能目录。这些路径是各工具存放技能的地方，它们是发现的线索，不是 MCP 配置。路径与排除清单在 config.yaml 里维护。",
    "set.backup": "备份与恢复",
    "set.backupNote": "升级前自动备份到 data/skill_backups/，用于回滚。",
    "set.backupTail": "；内容已加密，换机或分享请用「导出」。",
    "set.backupTotal": "备份总量",
    "set.backupWarn": "备份含密钥，请勿分享",
    "set.cleanStaleNote": "清理磁盘上已不存在的登记条目。",
    "set.credNote": "凭据以「引用」形式生效，明文不落盘。",
    "set.credential": "凭据",
    "set.currentActive": "当前活动",
    "set.dark": "深色",
    "set.exportPath": "导出路径（绝对路径或 icloud）",
    "set.exportShare": "导出 · 换机分享（已脱敏）",
    "set.followSystem": "跟随系统",
    "set.githubNote": "更新检查走 GitHub API，未鉴权 60 次/小时，配置 token 后 5000 次/小时。",
    "set.icloud": "iCloud 备份 · 本机灾备（含密钥）",
    "set.importMerge": "导入 · 从分享包合并",
    "set.importPath": "导入包路径（绝对路径或 icloud）",
    "set.language": "界面语言",
    "set.languageLabel": "语言",
    "set.license": "许可",
    "set.light": "浅色",
    "set.localeFromBuiltin": "可选语言来自 locale/；如需自定义，把 <语言代码>.json 放到 {dir}",
    "set.localeHint": "语言包是纯 JSON：键与 locale/zh.json 一致，可以只翻你想翻的键，其余自动回退中文。",
    "set.marketSources": "市场源",
    "set.marketSourcesNote": "默认源 skills.sh 可删可改，也支持添加 GitHub 仓库源。",
    "set.mcpCred": "MCP 端点凭据",
    "set.mcpLib": "MCP 端点库",
    "set.mcpLibNote": "端点库为通用 MCP 配置，增删改在此集中进行。",
    "set.noActiveEndpoint": "无活动端点",
    "set.patrol": "后台巡检（定时检查）",
    "set.patrolEnable": "启用后台巡检",
    "set.patrolInterval": "巡检间隔",
    "set.patrolNote": "后台按间隔对比配置变更，有变更时更新托盘并通知。",
    "set.pull": "从远端拉取",
    "set.push": "推送到远端",
    "set.registryMaintain": "登记表维护",
    "set.remoteUrl": "远端 URL",
    "set.rulesContent": "约束内容",
    "set.scanPaths": "技能目录线索",
    "set.sharedRules": "共享约束",
    "set.skillBackup": "技能备份",
    "set.status": "状态",
    "set.syncNote": "同步覆盖配置与清单，不含凭据与技能包本体。",
    "set.theme": "主题",
    "set.unifiedDir": "统一技能目录",
    "set.unifiedDirGit": "统一技能目录与 Git 源",
    "set.unifiedDirNote": "统一技能目录 = 标记为「主源」的 Git 目录，所有客户端都指向它。拉取默认只做快进。",
    "set.usage": "技能使用统计",
    "set.usageInterval": "自动统计间隔",
    "set.version": "版本",
    "set.webdav": "远程同步（WebDAV）",
    "set.webdavCred": "WebDAV 凭据（user:pass）",
    "set.webdavUrl": "WebDAV 远端 URL",
    "set.zoom": "界面缩放",
    "settings.language.label": "语言",
    "settings.language.title": "界面语言",
    "skill.colName": "名称",
    "skill.colOps": "操作",
    "skill.colSync": "同步",
    "skill.colSyncTip": "该技能与上游的同步关系（悬停每一行可看具体时间）",
    "skill.colUsage": "用途",
    "sort.byInstalls": "按安装量",
    "sort.byName": "按名称",
    "sort.label": "排序",
    "stat.configOnly": "仅发现配置",
    "stat.mainstreamIncluded": "主流已纳入",
    "stat.managedClients": "受管客户端",
    "stat.unifiedSkills": "统一技能",
    "state.backedUp": "已备份",
    "state.completed": "已完成",
    "state.computing": "正在计算",
    "state.configOnly": "仅配置",
    "state.dirFound": "已有目录",
    "state.disabled": "停用",
    "state.enabled": "启用",
    "state.endpointsConfigured": "{configured}/{total} 端点已设置",
    "state.failed": "操作失败",
    "state.fromUnified": "{linked}/{total} 来自统一目录",
    "state.installed": "已安装",
    "state.joined": "已参与",
    "state.loading": "加载中…",
    "state.na": "不适用",
    "state.noDir": "无目录",
    "state.noDirRecorded": "未收录目录",
    "state.none": "无",
    "state.notConfigured": "（未配置）",
    "state.notSet": "未设置",
    "state.notUnified": "未接入统一目录",
    "state.off": "已关闭",
    "state.on": "已开启",
    "state.previewMode": "预览模式",
    "state.unchecked": "未检查",
    "state.unconfigured": "未配置",
    "state.unifiedRatio": "{linked}/{total} 统一目录",
    "tab.general": "通用",
    "time.d30": "30 天",
    "time.d7": "7 天",
    "time.d90": "90 天",
    "time.daysAgo": "{n} 天前",
    "tip.provenance": "按来源仓库分组查看已安装技能（只读）",
    "title.dshMarket": "DSH 插件市场",
    "title.mcpMarket": "MCP 服务市场",
    "unit.min120": "120 分钟",
    "unit.min15": "15 分钟",
    "unit.min30": "30 分钟",
    "unit.min5": "5 分钟",
    "unit.min60": "60 分钟",
    "unit.minN": "{n} 分钟",
    "view.cards": "卡片",
    "view.list": "列表",
  };

  function t(key, params) {
    /* 查词顺序（2026-12-08）：后端完整包 → 内置兜底 → 键名。
       ## 为什么要中间这一层
       CLI 未安装时 `I18N.messages` 是空对象，`t()` 会直接返回键名 ——
       实测新设备打开 App，导航显示 `nav.overview`、按钮显示 `btn.close`。
       内置兜底覆盖骨架文案，至少让用户看得懂界面结构，
       从而能理解「需要先安装 CLI」这个提示。 */
    const dict = I18N.messages || {};
    let text = dict[key];
    if (typeof text !== "string") text = I18N_BUILTIN[key];
    if (typeof text !== "string") text = String(key || "");
    if (params) {
      for (const k of Object.keys(params)) {
        text = text.split("{" + k + "}").join(String(params[k]));
      }
    }
    return text;
  }

  /* 自动 i18n 兜底（2026-12-03）。
     ## 为什么需要 observer
     逐个渲染函数补 `applyI18n()` 试过 —— 但函数里有多个**提前 return**
     （数据为空、读取失败、未登录…），补在末尾覆盖不到那些路径。
     真机表现为「首次进页有中文，再点一次就正常了」。

     ## 做法
     监听某个根容器的子树变化，去抖后调一次 applyI18n。
     覆盖所有路径（含提前 return、异步回调、第三方插入），不依赖
     每个函数自己记得调。

     ## 为什么去抖 60ms
     一次渲染可能产生几十个 mutation 记录；逐条处理会反复遍历 DOM。
     60ms 能合并同一批渲染，又不至于让用户看到闪烁。 */
  let _i18nObserver = null;
  let _i18nApplying = false;
  let _i18nTimer = null;
  function startI18nObserver() {
    if (_i18nObserver || typeof MutationObserver === "undefined") return;
    const root = document.body;
    if (!root) return;
    /* 只扫「新增节点所在的子树」，不扫整页（2026-12-04 性能修）。
       ## 原来的问题
       任何一次 DOM 变化（包括关弹窗）都会在 60ms 后触发**全页** applyI18n。
       全页有 350+ 个 data-i18n 节点，四次 querySelectorAll + 逐节点改写，
       在主线程上是一次明显的停顿 —— 用户点关闭后要等一下界面才响应。
       ## 现在
       收集 mutation 里新增的元素，只对它们跑 applyI18n。
       关弹窗只产生「移除节点」，没有新增 → 跳过扫描，零开销。 */
    _i18nObserver = new MutationObserver((records) => {
      const roots = [];
      for (const rec of records) {
        for (const node of rec.addedNodes || []) {
          if (node && node.nodeType === 1) roots.push(node);
        }
      }
      // 没有新增元素（例如只是关闭/移除）= 无需翻译
      if (!roots.length) return;
      if (_i18nTimer) clearTimeout(_i18nTimer);
      _i18nTimer = setTimeout(() => {
        _i18nTimer = null;
        // 重入保护：applyI18n 自己也改 DOM，会再触发 observer
        if (_i18nApplying) return;
        for (const el of roots) {
          try { if (el.isConnected) applyI18n(el); } catch (e) { /* 忽略 */ }
        }
      }, 60);
    });
    _i18nObserver.observe(root, { childList: true, subtree: true });
  }

  /* 幂等：可重复调用，每次都按当前字典重写 textContent。
     2026-12-03：多处异步渲染（iCloud 备份状态、端点凭据、市场源列表）在
     applyI18n 之后才把内容写进 DOM，那些区域会停在原文。因此这些异步点
     自己也要调一次。 */
  function applyI18n(rootEl) {
    if (_i18nApplying) return;
    _i18nApplying = true;
    try {
    const scope = rootEl || document;
    scope.querySelectorAll("[data-i18n]").forEach((el) => {
      const key = el.dataset.i18n;
      const text = t(key);
      // 只替换纯文本节点：元素里若还有子结构（图标 + 文字）会破坏布局。
      // 这类地方改用 `data-i18n-title` 或 JS 里直接 t()。
      if (el.childElementCount === 0) el.textContent = text;
    });
    scope.querySelectorAll("[data-i18n-title]").forEach((el) => {
      el.title = t(el.dataset.i18nTitle);
    });
    scope.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
      el.placeholder = t(el.dataset.i18nPlaceholder);
    });
    scope.querySelectorAll("[data-i18n-aria]").forEach((el) => {
      el.setAttribute("aria-label", t(el.dataset.i18nAria));
    });
    } finally { _i18nApplying = false; }
  }

  async function loadI18n() {
    try {
      const res = await runCli(["--locale-bundle", I18N.code || "zh", "--format", "json"]);
      if (res && res.code === 0) {
        const data = JSON.parse(stripAnsi(res.stdout || "{}"));
        I18N.messages = data.messages || {};
        I18N.missing = data.missing || [];
        // 以后端返回的 code 为准：请求的语言可能被后端规范化（如 en-GB→en），
        // 也可能请求了不存在的包而回落到基准语言。以返回值为准才不会
        // 出现「界面是中文但 html[lang] 写着 en」。
        if (data.code) I18N.code = data.code;
        I18N.loaded = true;
      }
    } catch (e) {
      I18N.messages = {};
      I18N.loaded = false;
    }
    // 顺序要紧（2026-12-03 真机踩过）：
    //   ① 先重绘设置页 —— 它的卡片是**渲染时**用 t() 拼出来的字符串
    //      （patrolCard 里的 `unit.minN` 等），applyI18n 管不到；
    //   ② 再 applyI18n —— 重绘会把 data-i18n 元素的原文重新写回 DOM，
    //      所以必须放在重绘**之后**，否则刚翻译好的又被覆盖成中文。
    if (I18N.loaded && typeof renderSettings === "function") {
      try { renderSettings(); } catch (e) { /* 设置页未挂载时忽略 */ }
    }
    applyI18n();
    // 语言影响 `document.documentElement.lang`（影响读屏发音与断词）
    try { document.documentElement.lang = I18N.code === "zh" ? "zh-CN" : I18N.code; } catch (e) {}
  }

  function setI18nCode(code) {
    I18N.code = String(code || "zh");
  }

  /* ── 交互埋点（2026-12-04）──────────────────────────────
     ## 记什么
     点击 / 输入 / 滚动 / 悬停 / 换页 / 前端异常。

     ## 三条硬约束

     1. **不记输入内容**。搜索词、仓库地址里可能有本机路径或私有仓库名，
        埋点是分析「哪里用得卡」，不是「看用户输什么」。所以 input 只记
        长度 + 是否像路径。
     2. **绝不影响界面表现**。批量上报（2 秒一批）、事件节流（滚动 200ms、
        悬停只记进入）、失败静默。
     3. **只落本地**。CSP 是 `connect-src 'none'`，本模块不提供任何上报能力。

     ## 为什么批量
     滚动+悬停每秒可达数十条。逐条走 IPC 光是通道开销就会拖慢界面 ——
     而埋点绝不能拖慢被测对象本身。 */
  const CLICKLOG = {
    queue: [],
    timer: null,
    flushing: false,
    flushMs: 2000,      // 攒 2 秒一批
    maxBatch: 40,       // 或攒够 40 条立刻发
    enabled: true,
  };

  function _clPage() {
    try { return (typeof ACTIVE_PAGE === "string" && ACTIVE_PAGE) || ""; } catch (e) { return ""; }
  }

  /* 把点击目标压成一条可分析的记录。
     只取「能定位控件」的最小信息：action > id > class > tag。
     不取 innerText 全文 —— 里面可能是技能名、路径。 */
  function _clDescribe(el) {
    if (!el || el.nodeType !== 1) return null;
    const action = el.dataset && el.dataset.action ? String(el.dataset.action) : "";
    const cls = typeof el.className === "string" ? el.className : "";
    return {
      action: action || undefined,
      id: el.id || undefined,
      cls: cls ? cls.split(/\s+/).filter(Boolean).slice(0, 3).join(" ") : undefined,
      tag: (el.tagName || "").toLowerCase() || undefined,
      // 文本只留前 24 字，且仅当没有 action/id 时（帮助定位无名控件）
      text: (!action && !el.id) ? String(el.textContent || "").trim().slice(0, 24) || undefined : undefined,
    };
  }

  function trackEvent(kind, fields) {
    if (!CLICKLOG.enabled) return;
    try {
      const rec = Object.assign({ kind, page: _clPage(), ms: Math.round(performance.now()) }, fields || {});
      CLICKLOG.queue.push(rec);
      if (CLICKLOG.queue.length >= CLICKLOG.maxBatch) flushClickLog();
      else if (!CLICKLOG.timer) CLICKLOG.timer = setTimeout(flushClickLog, CLICKLOG.flushMs);
    } catch (e) { /* 埋点自身异常绝不影响界面 */ }
  }

  function flushClickLog() {
    if (CLICKLOG.timer) { clearTimeout(CLICKLOG.timer); CLICKLOG.timer = null; }
    if (!CLICKLOG.queue.length || CLICKLOG.flushing) return;
    const batch = CLICKLOG.queue.splice(0, CLICKLOG.queue.length);
    CLICKLOG.flushing = true;
    try {
      // 不 await、不 catch 到界面：埋点失败静默
      Promise.resolve(runCli(["--click-log", JSON.stringify(batch)])).catch(() => {}).finally(() => {
        CLICKLOG.flushing = false;
      });
    } catch (e) { CLICKLOG.flushing = false; }
  }

  function initClickLog() {
    /* ① 点击 + **响应耗时**（2026-12-04 用户反馈「点了要等很久才弹出来」）。
       ## 为什么量「到 DOM 变化」而不是「到函数返回」
       用户感知的「有反应」= 界面变了。处理器同步返回不代表用户看到变化，
       真正要量的是「点击 → 下一帧 DOM 真的改了」。
       ## 实现
       点击时记下时间戳，用 MutationObserver 抓**第一次** DOM 变化，
       把差值作为 `dur` 写进这条 click 记录。超过 300ms 的标 `slow`。
       ## 为什么用一次性 observer
       持续观察整棵树开销太大。每次点击新建一个、抓到第一次变化就断开。 */
    let _clickProbeTimer = null;
    let _clickProbeObserver = null;
    let _clickProbePending = null;

    function _startClickProbe(d) {
      try {
        /* 连点保护（2026-12-04 实测发现）：上一次探针还没 finish 就来了新点击时，
           必须**先把上一次结算掉**（用当前已过的时长），否则那次点击完全丢失 ——
           埋点显示「点 3 次只记 2 条」正是这个原因。
           丢失比记错更糟：它会让「点了没反应」的真问题被掩盖成「没点到」。 */
        if (_clickProbeObserver) {
          try { _clickProbeObserver.disconnect(); } catch (err) {}
          _clickProbeObserver = null;
          if (_clickProbePending) {
            const prev = _clickProbePending;
            _clickProbePending = null;
            const dur = Math.round(performance.now() - prev.t0);
            trackEvent("click", Object.assign({}, prev.d, { dur }));
          }
        }
        if (_clickProbeTimer) { clearTimeout(_clickProbeTimer); _clickProbeTimer = null; }
        const t0 = performance.now();
        let done = false;
        const finish = (dur) => {
          if (done) return;
          done = true;
          try { _clickProbeObserver.disconnect(); } catch (err) {}
          _clickProbeObserver = null;
          _clickProbePending = null;
          if (_clickProbeTimer) { clearTimeout(_clickProbeTimer); _clickProbeTimer = null; }
          trackEvent("click", Object.assign({}, d, { dur: Math.round(dur) }));
          // 慢点击单独记一条，便于 --click-log-summary 直接看到
          if (dur >= 300) trackEvent("click", Object.assign({}, d, { dur: Math.round(dur), ok: false }));
        };
        if (typeof MutationObserver === "undefined") { finish(0); return; }
        _clickProbePending = { t0, d };
        _clickProbeObserver = new MutationObserver(() => finish(performance.now() - t0));
        _clickProbeObserver.observe(document.body, {
          // 只看「元素出现/消失」与「可见属性变化」。
          // 不看 characterData：i18n 的 applyI18n 会重写 textContent，
          // 它发生在 60ms 后，会把「关闭动画已结束」误算成「刚有响应」
          // （实测把 9ms 的关闭记成 468ms）。
          childList: true,
          subtree: true,
          attributes: true,
          attributeFilter: ["class", "open", "hidden", "style"],
        });
        // 兜底：1 秒内没变化也记下来（dur=1000 表示「几乎没反馈」）
        _clickProbeTimer = setTimeout(() => finish(performance.now() - t0), 1000);
      } catch (err) {
        // 探针自身失败：退回普通记录，不能因此丢掉这次点击
        trackEvent("click", d);
      }
    }

    document.addEventListener("click", (e) => {
      const d = _clDescribe(e.target);
      if (d) _startClickProbe(d);
    }, true);

    // ② 输入：只记长度与「是否像路径」，不记内容
    document.addEventListener("input", (e) => {
      const el = e.target;
      if (!el || !("value" in el)) return;
      const v = String(el.value || "");
      trackEvent("input", {
        id: el.id || undefined,
        value_len: v.length,
        has_path_like: /^(~|\/|[A-Za-z]:\\|https?:\/\/|git@)/.test(v) ? true : undefined,
      });
    }, true);

    // ③ 滚动：节流 200ms，只记容器与百分比
    let scrollTimer = null;
    document.addEventListener("scroll", (e) => {
      if (scrollTimer) return;
      scrollTimer = setTimeout(() => { scrollTimer = null; }, 200);
      const el = e.target;
      const isDoc = el === document || el === document.documentElement || el === document.body;
      let pct;
      try {
        if (isDoc) {
          const h = document.documentElement.scrollHeight - window.innerHeight;
          pct = h > 0 ? Math.round((window.scrollY / h) * 100) : 0;
        } else {
          const h = el.scrollHeight - el.clientHeight;
          pct = h > 0 ? Math.round((el.scrollTop / h) * 100) : 0;
        }
      } catch (err) { pct = undefined; }
      trackEvent("scroll", {
        target: isDoc ? "document" : (el.id || el.className || "el").toString().slice(0, 40),
        scroll_pct: pct,
      });
    }, true);

    // ④ 悬停：只记「进入一次」，避免 mousemove 刷屏
    document.addEventListener("mouseover", (e) => {
      const d = _clDescribe(e.target);
      if (!d) return;
      // 只记有 action 或 id 的控件，否则任何文字节点都会记
      if (!d.action && !d.id) return;
      trackEvent("hover", d);
    }, true);

    /* ⑤ 键盘激活（Enter / Space）
       用键盘操作 `role="button"` 的元素时**不产生 click 事件**（除非元素是
       原生 <button>）。C 端埋点的常规要求是「所有可点击操作都要记」，
       所以这里补一条 —— 否则键盘用户的点击完全采不到。 */
    document.addEventListener("keydown", (e) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      const el = e.target;
      if (!el || el.nodeType !== 1) return;
      // 只记「像按钮」的元素：有 data-action、role=button、或原生按钮
      const role = el.getAttribute && el.getAttribute("role");
      const tag = (el.tagName || "").toLowerCase();
      const isButtonish = (el.dataset && el.dataset.action) || role === "button"
        || tag === "button" || (el.hasAttribute && el.hasAttribute("data-goto"));
      if (!isButtonish) return;
      const d = _clDescribe(el);
      if (d) trackEvent("click", Object.assign({}, d, { text: (d.text || undefined), ok: true }));
    }, true);

    // ⑥ 前端异常
    window.addEventListener("error", (ev) => {
      trackEvent("error", {
        msg: String((ev.error && ev.error.message) || ev.message || "").slice(0, 200),
        ok: false,
      });
    });
    window.addEventListener("unhandledrejection", (ev) => {
      const r = ev.reason;
      trackEvent("error", {
        msg: String((r && r.message) || r || "").slice(0, 200),
        ok: false,
      });
    });

    // ⑦ 关窗前冲刷（否则最后 2 秒的事件会丢）
    window.addEventListener("beforeunload", () => {
      if (!CLICKLOG.queue.length) return;
      try {
        // 同步路径不可用（runCli 是异步 IPC），退化为「尽力一批」
        flushClickLog();
      } catch (e) {}
    });
  }

  /* 市场加载骨架（2026-12-04）。
     ## 为什么用骨架而不是转圈
     骨架的形状与最终卡片一致，数据到达时不会整页跳变；转圈只告诉用户
     「在转」，不告诉他「会出来什么」。
     ## 为什么不用全局进度框
     `busy-root` 是 `<dialog>` + `showModal()`，进 top layer 会**盖住市场弹窗**
     （实测：点开市场后 busy 先弹出来挡住，用户以为弹窗「很久才出现」）。
     市场自身有弹窗，加载态必须留在弹窗内部。 */
  function marketSkeleton(n) {
    const count = Math.max(3, Math.min(6, n || 6));
    const cards = Array.from({ length: count }).map(() =>
      `<div class="mcard mcard-skeleton" aria-hidden="true">
         <div class="mcard-head">
           <span class="sk-avatar"></span>
           <div class="mcard-id" style="flex:1">
             <div class="sk-line" style="width:62%;margin:0 0 var(--sp-2)"></div>
             <div class="sk-line" style="width:38%;margin:0"></div>
           </div>
         </div>
         <div class="sk-line" style="width:100%;margin:var(--sp-2) 0 0"></div>
         <div class="sk-line" style="width:76%;margin:var(--sp-2) 0 0"></div>
         <div class="mcard-foot">
           <div class="mcard-stats"><div class="sk-line" style="width:64px;margin:0"></div></div>
           <div class="mcard-act"><div class="sk-line" style="width:56px;height:22px;margin:0"></div></div>
         </div>
       </div>`).join("");
    const el = document.createElement("div");
    el.className = "market-cards market-skeleton";
    el.innerHTML = cards;
    return el;
  }

  /* ── 市场卡片（2026-12-02）─────────────────────────────
       三个市场共用一套渲染，避免各写一份导致样式与行为漂移。

       ## 首字母色块
       数据源普遍没有图标（MCP registry 没有、DSH catalog 部分有）。
       用**名称哈希**决定色相：同一个包每次得到同一种颜色。
       随机色会让人以为「换了一个包」。

       ## 统计行
       技能=安装量、DSH=star、MCP 两者都没有（显示形态+版本）。
       调用方传什么就显示什么，不在这里编数字。 */
    const MCARD_HUES = [212, 158, 32, 280, 4, 190, 120, 260];

    function marketHue(name) {
      let h = 0;
      const s = String(name || "");
      for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) % 997;
      return MCARD_HUES[h % MCARD_HUES.length];
    }

    /* 头像（2026-12-02）：
       ## 有图标时用图标
       skills.sh / DSH 的包名都形如 `owner/repo` 或 `@scope/name`，
       可以推导出 GitHub 头像：`https://github.com/<owner>.png`（302 到真实图）。
       实测该地址返回 200 + 64×64 PNG。
       ## 没有时用首字母色块
       MCP registry 的条目没有 owner 概念（形如 `io.github.x/y`），
       且部分本地包与 registry 无关 —— 这类一律用色块。
       ## 加载失败必须能退回色块
       图标域名不可达时（离线、被墙）`<img>` 会显示破图，比没有更难看。
       用 onerror 把 img 换成色块文本 —— 不依赖额外 JS。 */
    function marketAvatar(name, iconUrl) {
      const initial = String(name || "?").replace(/^[@]/, "").charAt(0).toUpperCase() || "?";
      const hue = marketHue(name);
      const fallback = escapeHtml(initial);
      if (iconUrl) {
        // onerror 里把父节点的背景色设为哈希色、内容换成首字母。
        // 用单引号包住属性值，避免与外层模板的引号冲突。
        return `<span class="mcard-avatar" style="background:hsl(${hue} 42% 42%)"`
          + ` data-initial="${fallback}" data-hue="${hue}" aria-hidden="true">`
          + `<img src="${escapeHtml(iconUrl)}" alt="" loading="lazy"`
          + ` onerror="this.parentNode.textContent=this.parentNode.dataset.initial;">`
          + `</span>`;
      }
      return `<span class="mcard-avatar" style="background:hsl(${hue} 42% 42%)" aria-hidden="true">${fallback}</span>`;
    }

    /* 从包名推导 GitHub 头像地址。取不到返回空串。
       `vercel-labs/skills@find-skills` → `https://github.com/vercel-labs.png?size=64`
       `@scope/name` → `https://github.com/scope.png?size=64`（去掉 @）
       MCP 的 `io.github.owner/repo` 首段是反向域名，不是 GitHub 用户名 —— 返回空。 */
    function githubAvatarOf(source) {
      const s = String(source || "").trim().replace(/^@/, "");
      if (!s) return "";
      const owner = s.split("/")[0];
      // 反向域名（含 .）不是 GitHub 用户名
      if (!owner || owner.includes(".") || owner.includes("@")) return "";
      // GitHub 用户名：字母数字与连字符，1-39 字符
      if (!/^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$/.test(owner)) return "";
      return `https://github.com/${owner}.png?size=64`;
    }

    /* 一张市场卡片。
       `o` 字段：
         name      主标题（包名 / 端点 key）
         sub       副标题（作者 / 来源仓库 / registry 名）
         desc      描述（两行截断）
         stats     [{icon, text}] 统计项，可为空
         action    动作按钮文案；空串 = 不显示按钮
         actName   动作 action 名（data-action）
         actVal    动作值（data-name）
         installed 已安装标记；true 时动作区换成「已安装」
         title     悬停提示（放完整描述）
    */
    function marketCard(o) {
      const card = document.createElement("div");
      card.className = "mcard" + (o.installed ? " is-installed" : "");
      const statsHtml = (o.stats || [])
        .map((s) => `<span class="mcard-stat">${s.icon || ""}${escapeHtml(s.text)}</span>`)
        .join("");
      let actHtml = "";
      if (o.installed) {
        actHtml = `<span class="mcard-done">${ICONS.check}<span data-i18n="filter.installed">${t("filter.installed")}</span></span>`;
      } else if (o.action) {
        actHtml = `<button type="button" class="btn-soft" data-action="${escapeHtml(o.actName || "")}"`
          + ` data-name="${escapeHtml(o.actVal || "")}">${escapeHtml(o.action)}</button>`;
      }
      card.innerHTML = `<div class="mcard-head">`
        + marketAvatar(o.name, o.icon)
        + `<div class="mcard-id">`
        + `<div class="mcard-name" title="${escapeHtml(o.name || "")}">${escapeHtml(o.name || "")}</div>`
        + (o.sub ? `<div class="mcard-sub" title="${escapeHtml(o.sub)}">${escapeHtml(o.sub)}</div>` : "")
        + `</div></div>`
        + `<div class="mcard-desc"${o.title ? ` title="${escapeHtml(o.title)}"` : ""}>${escapeHtml(o.desc || "")}</div>`
        + `<div class="mcard-foot"><div class="mcard-stats">${statsHtml}</div>`
        + (actHtml ? `<div class="mcard-act">${actHtml}</div>` : "")
        + `</div>`;
      return card;
    }

    /* 市场浏览状态（2026-12-01）：筛选 / 排序 / 原始结果。
       放模块级而不是 DOM 里，因为「切换筛选」要重新渲染整份结果，
       若从 DOM 反推就会丢失已装的安装量等元信息。 */
    let MARKET_VIEW = { rows: [], filter: "all", sort: "installs", reason: "", loading: false };

    function marketIsInstalled(pkg) {
      // 市场包名形如 `owner/repo@skill`，统一库里存的是 skill 段。
      // 只比 skill 段（而不是整串）—— 同一个 skill 可能来自不同 owner，
      // 只要本地已有同名技能就算「已安装」，这是用户的直觉口径。
      const name = String(pkg || "").split("@").pop();
      const list = (SNAP && SNAP.skills && SNAP.skills.skills) || [];
      return list.some((s) => String(s) === name);
    }

    function _marketInstalls(raw) {
      // 复用 fmtInstalls 的解析，但取数值用于排序（它只返回文案）
      const m = String(raw || "").match(/([\d.]+)\s*([KMB]?)/i);
      if (!m) return 0;
      const n = parseFloat(m[1]);
      if (!isFinite(n)) return 0;
      const mult = { K: 1e3, M: 1e6, B: 1e9 }[(m[2] || "").toUpperCase()] || 1;
      return n * mult;
    }

    function renderMarketResults(data) {
      renderMarketProgress([]);
      MARKET_VIEW.rows = (data && data.results) || [];
      MARKET_VIEW.reason = (data && data.reason) || "";
      paintMarketResults();
    }

    function paintMarketResults() {
      const el = $("market-results");
      if (!el) return;
      el.innerHTML = "";
      el.className = "market-results list-rows";

      const all = MARKET_VIEW.rows;
      if (!all.length) {
        el.appendChild(marketEmpty(
          "没有匹配的技能",
          MARKET_VIEW.reason || "换个关键词再试，或点「检查更新」看已装技能的上游状态"));
        return;
      }

      // 标注已装状态（只算一次，供筛选与渲染共用）
      const annotated = all.map((r) => ({ ...r, installed: marketIsInstalled(r.package) }));

      const filtered = annotated.filter((r) => {
        if (MARKET_VIEW.filter === "new") return !r.installed;
        if (MARKET_VIEW.filter === "installed") return r.installed;
        return true;
      });

      const sorted = filtered.slice().sort((a, b) => {
        if (MARKET_VIEW.sort === "name") {
          return String(a.package).localeCompare(String(b.package));
        }
        return _marketInstalls(b.installs) - _marketInstalls(a.installs);
      });

      // 计数条：告诉用户「筛掉了多少」——只显示筛选后的条数会让人以为
      // 市场只有这么点东西。
      const countLine = document.createElement("div");
      countLine.className = "market-count";
      countLine.textContent = MARKET_VIEW.filter === "all"
        ? `共 ${all.length} 个结果`
        : `${sorted.length} / ${all.length} 个结果（按「${
            MARKET_VIEW.filter === "new" ? "未安装" : "已安装"}」筛选）`;
      el.appendChild(countLine);

      if (!sorted.length) {
        el.appendChild(marketEmpty(
          MARKET_VIEW.filter === "new" ? "这些结果都已安装" : "这些结果都还没安装",
          "切换上方筛选看其它条目"));
        return;
      }

      // 卡片网格（2026-12-02 重设计）：把「它是什么 / 多流行 / 能不能装」
      // 分层展示。已装条目降权并显示「已安装」，不再给卸载按钮 ——
      // 卸载回技能页的 kebab 菜单，市场只负责「装」。
      const grid = document.createElement("div");
      grid.className = "market-cards";
      sorted.forEach((r) => {
        // 包名 `owner/repo@skill`：作者取 @ 前，名称取 @ 后
        const raw = String(r.package || "");
        const at = raw.lastIndexOf("@");
        const skillName = at > 0 ? raw.slice(at + 1) : raw;
        const author = at > 0 ? raw.slice(0, at) : "";
        const desc = String(r.description || "").trim();
        grid.appendChild(marketCard({
          name: skillName,
          sub: author || "skills.sh",
          // 头像由后端代理（CSP 只允许 img-src 'self' data:，
          // 前端直连 github.com 会被拦）。后端返回 data URI，取不到则空串。
          icon: r.avatar || "",
          desc: desc || "（该来源未提供描述）",
          stats: [{ icon: ICONS.download, text: fmtInstalls(r.installs) }],
          action: "安装",
          actName: "market-install",
          actVal: r.package,
          installed: !!r.installed,
          title: r.url || raw,
        }));
      });
      el.appendChild(grid);

      // 同步筛选/排序按钮的选中态
      document.querySelectorAll("[data-mfilter]").forEach((b) => {
        b.classList.toggle("active", b.dataset.mfilter === MARKET_VIEW.filter);
      });
      document.querySelectorAll("[data-msort]").forEach((b) => {
        b.classList.toggle("active", b.dataset.msort === MARKET_VIEW.sort);
      });
    }

    function setMarketFilter(kind) {
      MARKET_VIEW.filter = kind;
      paintMarketResults();
    }

    function setMarketSort(kind) {
      MARKET_VIEW.sort = kind;
      paintMarketResults();
    }

  // ── GitHub Token 卡片逻辑（v0.31.0，设置页 Skill tab）────────────────
  // ── WebDAV 远程同步（v0.31.1）──────────────────────────────────
  async function loadWebdavStatus() {
    const body = $("webdav-body");
    if (!body) return;
    const res = await runCli(["--webdav-status", "--format", "json"]);
    if (!res || res.code !== 0) {
      // code 1 也可能是「已配置但远端不可用」，仍要渲染已读到的状态
      let payload = null;
      try { payload = JSON.parse((res && res.stdout) || "{}"); } catch (_) { payload = null; }
      if (payload && payload.kind) { renderWebdav(payload); return; }
      body.innerHTML = '<div class="empty">' + t("auto.cb91720c") + '</div>';
      return;
    }
    try { renderWebdav(JSON.parse(res.stdout || "{}")); }
    catch (e) { body.innerHTML = '<div class="empty">' + t("auto.0a951069") + '</div>'; }
  }

  function renderWebdav(d) {
    const body = $("webdav-body");
    if (!body) return;
    if (!d.configured) {
      body.innerHTML = `<div class="empty">${t("auto.fa060849")}</div>`;
    } else {
      const remote = d.remote || {};
      const remoteText = remote.ok
        ? `<span class="ok">远端连通（HTTP ${remote.http_status}）</span>`
        : `<span class="err">远端不可用：${escapeHtml(remote.reason || "未知")}</span>`;
      body.innerHTML = `
        <div class="rows" style="font-size:var(--fs-sm)">
          <div class="row"><span class="k">${t("auto.b8bcd35d")}</span><span class="v mono">${escapeHtml(d.url || "")}</span></div>
          <div class="row"><span class="k" data-i18n="set.credential">${t("set.credential")}</span><span class="v mono">${escapeHtml(d.credential || "未配置")}</span></div>
          <div class="row"><span class="k" data-i18n="set.status">${t("dsh.colState")}</span><span class="v">${remoteText}</span></div>
          <div class="row"><span class="k">${t("auto.c7c93cbb")}</span><span class="v">${(d.files || []).length} 个${(d.missing || []).length ? `（缺 ${(d.missing || []).length} 个）` : ""}</span></div>
        </div>`;
    }
    const form = $("webdav-form");
    if (form) form.classList.add("hidden");
    const urlInput = $("webdav-url");
    if (urlInput) urlInput.value = d.url || "";
    const credInput = $("webdav-cred");
    if (credInput) credInput.value = "";
  }

  function initWebdavActions() {
    const toggle = $("webdav-toggle-form");
    if (toggle) toggle.onclick = () => {
      const form = $("webdav-form");
      if (form) form.classList.toggle("hidden");
    };
    const save = $("webdav-save");
    if (save) save.onclick = async () => {
      const url = (($("webdav-url") || {}).value || "").trim();
      const cred = (($("webdav-cred") || {}).value || "").trim();
      if (!url) { modalNotice("err", "操作失败", "请填写远端 URL"); return; }
      const r1 = await runCli(["--set-webdav-url", url, "--format", "json"]);
      if (!r1 || r1.code !== 0) {
        let why = "";
        try { why = (JSON.parse(r1.stdout || "{}").reason) || ""; } catch (_) { why = ""; }
        modalNotice("err", "操作失败", `URL 保存失败：${why || "未知错误"}`);
        return;
      }
      if (cred) {
        const r2 = await runCli(["--set-webdav-credential", cred, "--format", "json"]);
        if (!r2 || r2.code !== 0) {
          let why = "";
          try { why = (JSON.parse(r2.stdout || "{}").reason) || ""; } catch (_) { why = ""; }
          modalNotice("err", "操作失败", `凭据保存失败：${why || "格式应为 user:pass"}`);
          return;
        }
      }
      modalNotice("ok", "已完成", "WebDAV 配置已保存");
      await loadWebdavStatus();
    };
    const clear = $("webdav-clear");
    if (clear) clear.onclick = async () => {
      confirmModal("清除 WebDAV 配置？", "远端 URL 与凭据都会从本机删除，已同步数据不受影响。", async () => {
        await runCli(["--set-webdav-url", "", "--format", "json"]);
        await runCli(["--set-webdav-credential", "", "--format", "json"]);
        modalNotice("ok", "已完成", "WebDAV 配置已清除");
        await loadWebdavStatus();
      }, "清除");
    };
    const push = $("webdav-push");
    if (push) push.onclick = () => runWebdavSync("push");
    const pull = $("webdav-pull");
    if (pull) pull.onclick = () => runWebdavSync("pull");
  }

  async function runWebdavSync(dir) {
    const word = dir === "push" ? "推送" : "拉取";
    const detail = dir === "push"
      ? "把本机个人配置覆盖到远端（远端旧值会先留档）"
      : "把远端个人配置覆盖到本机（本机旧值会先留档）";
    confirmModal(`${word}到${dir === "push" ? "远端" : "本机"}？`, `${detail}。`, async () => {
      const flag = dir === "push" ? "--sync-webdav-push" : "--sync-webdav-pull";
      const res = await runCli([flag, "--yes", "--format", "json"]);
      let payload = {};
      try { payload = JSON.parse((res && res.stdout) || "{}"); } catch (_) { payload = {}; }
      const done = (payload.results || []).filter((r) => r.action === "uploaded" || r.action === "downloaded").length;
      const failed = (payload.results || []).filter((r) => r.action === "failed");
      if (payload.ok) {
        modalNotice("ok", "已完成", `${word}完成：${done} 个文件`);
      } else {
        modalNotice("err", "操作失败", `${word}未全部成功${failed.length ? `：${failed.length} 个失败` : ""}（${payload.reason || ""}）`);
      }
      await loadWebdavStatus();
    }, word);
  }

  /* ── AI 接入（2026-12-06）──────────────────────────────
     ## 为什么配置字段是分项输入而不是一个 JSON 框
     设置页面向的是「想用推荐功能的人」，不是开发者。让用户手写
     `{"base_url":"...","api_key":"..."}` 是把实现细节暴露给用户。
     ## 为什么有「测试连接」
     配置对不对（key 有效、端点可达、模型名正确）**必须能当场验证**，
     否则用户只能靠「点了推荐没反应」来猜。
     ## 安全
     api_key 显示恒为脱敏尾 4 位 —— 后端 `describe()` 已经只返回脱敏值，
     前端拿不到完整 key，即使截图外泄也不泄漏。 */
  /* 是否自动跟随最新消息（2026-12-09）。true = 每次重绘滚到底；
     用户手动滚离底部后置 false，滚回底部自动恢复。 */
  let ADVISOR_PIN = true;
  /* 待发送的图片（2026-12-09 用户要求「输入框应该能粘贴图片」）。
     形如 `[{ name, dataUrl, bytes }]`。dataUrl 是 `data:image/png;base64,...`。
     实测该端点支持多模态（`prompt_tokens_details.image_tokens` > 0），
     所以图片会真的进模型，不是只做个样子。 */
  let ADVISOR_IMAGES = [];
  /* 是否允许模型调用 CLI 工具（2026-12-10）。
     ## 为什么默认关
     开了它模型就能真的删东西。默认关 = 用户没勾就绝不会误删；
     关闭状态仍是完整的分析顾问，只是不动手。 */
  let ADVISOR_TOOLS = false;
  /* 待确认的工具调用。两个变量分工：
     · `ADVISOR_PENDING_TOOL_UI` —— 模型提议的，渲染确认卡
     · `ADVISOR_PENDING_TOOL`    —— 用户确认后回传给后端的 */
  let ADVISOR_PENDING_TOOL_UI = null;
  let ADVISOR_PENDING_TOOL = null;
  let ADVISOR_INV = null;      // 现状（读取后缓存，避免每次分析都重采）
  let ADVISOR_RUN = null;      // { 推荐, 整理 } 结果
  let ADVISOR_PREFS = null;    // 已记录的偏好（否决 / 要求 / 对话历史）
  let ADVISOR_AI = null;       // AI 配置摘要（输入区显示模型名）
  let ADVISOR_TIMER = null;
  /* 发送中标志：防重复提交（同一时刻只允许一次 AI 调用在飞行中）。 */
  let ADVISOR_SENDING = false;
  /* 开始发送的时刻（2026-12-11）。用于检测「发送锁卡死」：
     正常一次最多 100 秒，超过 3 分钟说明上一次已失联。 */
  let ADVISOR_SENDING_AT = 0;
  /* 最近一次发送失败的原因（2026-12-11）。
     渲染时挂到时间线上 —— 否则重绘会把错误气泡冲掉，
     用户只看到「没反应」而没有任何线索。 */
  let ADVISOR_LAST_ERROR = "";
  /* 正在执行确认卡上的操作（2026-12-12 用户要求）。
     ## 用户的原话
     > 应该是点击了之后直接有反馈，如果在执行中，
     > 应该也有执行相关的提示或者交互

     ## 为什么需要
     点「执行」后：卡片瞬间消失 → 输入框被填文本 → 发送 →
     等 30-60 秒才有结果。这中间**什么都没有**，
     用户不知道是「已经开始跑了」还是「点了没反应」。

     ## 现在
     记下正在跑的操作，在确认卡位置显示一个「执行中」块：
     · 工具名 + 目标
     · 转圈动画（纯 CSS）
     · 从点击开始计时 */
  let ADVISOR_EXECUTING = null;
  let ADVISOR_EXEC_TIMER = null;
  /* 首屏数据是否已加载（2026-12-11）。
     ## 为什么需要
     `--ai-prefs` 冷启动要解包内置 CLI（实测 7-20 秒）。这期间
     `ADVISOR_PREFS` 是 null，界面显示「还没有分析过 161 个…」——
     用户以为历史丢了。实际是**还没加载完**。
     ## 现在
     加载完成前显示骨架 + 「正在读取对话记录…」，避免误判。 */
  let ADVISOR_LOADED = false;

  /* 顾问页渲染（2026-12-07 按确认的设计稿重构）。
     ## 结构：一条时间线
     节点 = 圆点 + 时间 + 动作名 + 内容。类型：
     读取现状 / 你提出约束 / AI 分析中 / 推荐结果 / 整理结果 / 等你继续说。
     ## 为什么不做平行卡片
     上一版把概览、动作、结果拆成三块等重方块（背景色实测完全相同），
     用户分不清哪是过程、哪是结论。时间线天然回答「谁先发生、现在到哪」。 */
  function renderAdvisor() {
    const box = $("advisor-body");
    if (!box) return;
    const inv = ADVISOR_INV;
    const run = ADVISOR_RUN;
    const nodes = [];
    const now = advNow();

    /* 节点：读取本机安装 */
    if (inv) {
      const doms = Object.entries(inv.domains || {}).slice(0, 6)
        .map(([k, v]) => `<span><b>${v}</b>${escapeHtml(k)}</span>`).join("");
      nodes.push(`<div class="adv-node done">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="t">${escapeHtml(now)}</span>
          <span class="what" data-i18n="adv.nodeRead">读取本机安装</span>
          <span data-i18n="adv.nodeDone">完成</span></div>
        
        <div class="adv-stats">
          <div class="adv-stat"><b>${inv.skill_count || 0}</b><span data-i18n="adv.skills">技能</span></div>
          <div class="adv-stat"><b>${(inv.mcp_endpoints || []).length}</b><span>MCP</span></div>
          <div class="adv-stat"><b>${(inv.dsh_plugins || []).length}</b><span>DSH</span></div>
          <div class="adv-stat"><b>${(inv.clients || []).length}</b><span data-i18n="adv.clients">客户端</span></div>
        </div>
        <div class="adv-doms">${doms}</div>
      </div>`);
    }

    /* 节点：用户提出的约束（对话产生的约束也进流，保持时间线完整） */
    const exc = (ADVISOR_PREFS && ADVISOR_PREFS.exclude) || [];
    const inc = (ADVISOR_PREFS && ADVISOR_PREFS.include) || [];
    const allChips = [
      ...exc.map((x) => ({ k: "no", v: x, tip: t("adv.chipExcludeTip") })),
      ...inc.map((x) => ({ k: "yes", v: x, tip: t("adv.chipIncludeTip") })),
    ];
    if (allChips.length) {
      const CHIP_MAX = 3;
      const shown = allChips.slice(0, CHIP_MAX);
      const rest = allChips.slice(CHIP_MAX);
      const chips = shown.map((c) =>
          `<span class="adv-chip ${c.k}" title="${escapeHtml(c.tip)}">${escapeHtml(c.v)}</span>`).join("") +
        (rest.length
          ? `<span class="adv-chip adv-chip-more" title="${escapeHtml(rest.map((c) => c.v).join("、"))}">+${rest.length}</span>`
          : "");
      /* 约束节点不标「现在」的时间戳（2026-12-07 实测）。
         芯片来自持久化历史 —— 它们可能是上次会话就提出的，
         标当前时间会让人以为「刚刚才加」。用「已生效」这个状态词替代。 */
      nodes.push(`<div class="adv-node done">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span>
          <span class="what" data-i18n="adv.nodeConstraint">已生效的约束</span>
        </div>
        <div class="adv-chips" style="margin-top:var(--gap-2)">${chips}</div>
      </div>`);
    }

    /* 节点：AI 分析中 */
    if (run && run.busy) {
      /* 秒数（2026-12-10 修正）。
         `ADVISOR_TIMER` 每秒写 `#adv-elapsed`，但这个 id 之前
         **从未出现在 DOM 里** —— 于是 40-60 秒的分析期间秒数一直是空的，
         用户以为卡住了（截图里那一行只有「正在让模型整理（约 30-60 秒）」
         这一句静态文案，没有任何随时间变化的信号）。
         现在补上 `<span>`，并给 `.adv-elapsed` 定宽避免文字跳动。 */
      nodes.push(`<div class="adv-node live">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span>
          <span class="t">${escapeHtml(now)}</span>
          <span class="what" data-i18n="adv.nodeRunning">AI 正在分析</span>
          <span class="adv-elapsed" id="adv-elapsed">0</span>
          <span class="adv-elapsed-u" data-i18n="adv.seconds">秒</span>
        </div>
        <details class="adv-think" open>
          <summary><span class="adv-think-dot"></span>${escapeHtml(t("adv.thinking"))}</summary>
          <div class="adv-think-body" id="adv-steps"></div>
        </details>
      </div>`);
    }

    /* 空态：流里的起点节点（不是居中大白块）。
       ## 措辞要区分两种情况（2026-12-07 实测问题）
       约束来自**持久化的历史**（上次会话说过「不做 PPT」），而 inventory 是
       **本次会话**的内存态。所以可能出现「有约束但没读现状」——
       此时说「等待开始」是自相矛盾的（它已经记住了你的约束）。
       正确措辞：「已记住 N 条约束，待读取现状」。 */
    if (!inv && !run) {
      const hasPrefs = allChips.length > 0;
      const title = hasPrefs ? t("adv.resumeTitle") : t("adv.emptyTitle");
      const hint = hasPrefs
        ? t("adv.resumeHint", { n: allChips.length })
        : t("adv.emptyHint");
      nodes.push(`<div class="adv-node live">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="t">${escapeHtml(now)}</span>
          <span class="what">${escapeHtml(hasPrefs ? t("adv.nodeResume") : t("adv.nodeWait"))}</span></div>
        
        <div class="adv-start">
          <h3>${escapeHtml(title)}</h3>
          <p>${escapeHtml(hint)}</p>
          <div class="acts">
            <button class="btn-soft" data-action="advisor-inventory" data-i18n="btn.advisorInventory">读取现状</button>
            <button class="btn-soft" data-action="advisor-advise" data-i18n="adv.runAdvise">推荐：该装什么</button>
          </div>
        </div>
      </div>`);
      box.innerHTML = `<div class="adv-flow-inner">${nodes.join("")}</div>`;
      renderAdvisorChat("");
      try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
      return;
    }

    /* 节点：结果（每条结果 = 一个节点，内含卡片与「下一步」）。
       ## 为什么单独收集、不直接 push（2026-12-09 用户反馈）
       用户原话：
       > 图中红框的部分应该是最终的结论或建议的操作，它应该在最下面…
       > 但现在它却在我输入部分的前面，这是不对的。

       根因是两个容器平级且顺序固定：

           <div id="advisor-scroll">
             <div id="advisor-body">   ← 分析结果，永远在前
             <div id="advisor-chat">   ← 对话历史，永远在后
           </div>

       而真实时间线是「对话 → 分析跑完 → 出结果」—— 结果本来就在后面。
       这里先收集到 `resultNodes`，等对话渲染完再挂到它后面。 */
    /* 结果卡片不在这里渲染（2026-12-10）。
       它们由 `chatPanel()` 按 `_at` 插进对话流的对应位置 ——
       放这里会跑到「所有对话」之后，用户发下一条就错位了。
       见 chatPanel 里 `_pending` 那段注释。 */

    /* 已读现状、还没分析：给一组「开始分析」 */
    if (inv && !run) {
      nodes.push(`<div class="adv-node live">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="t">${escapeHtml(now)}</span>
          <span class="what" data-i18n="adv.pickOne">选一个开始分析</span></div>
        
        <div style="display:flex;gap:var(--gap-3);margin-top:var(--gap-3);flex-wrap:wrap">
          <button class="btn-soft" data-action="advisor-advise" data-i18n="adv.runAdvise">推荐：该装什么</button>
          <button class="btn-soft" data-action="advisor-organize" data-i18n="adv.runOrganize">整理：现有怎么剪</button>
        </div>
      </div>`);
    }

    /* 收尾节点：剩余空白归属「对话还在继续」，不是「下面漏了一块」 */
    if (run && (run.advise || run.organize)) {
      nodes.push(`<div class="adv-node live" style="padding-bottom:0">
        <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="what" style="color:var(--muted);font-weight:400" data-i18n="adv.nodeWaiting">等你继续说</span></div>
        
        <div style="margin-top:var(--gap-1);font-size:var(--fs-xs);color:var(--faint)" data-i18n="adv.waitingHint">可以否决某条、追加约束，或让我重新分析</div>
      </div>`);
    }

    box.innerHTML = `<div class="adv-flow-inner">${nodes.join("")}</div>`;
    /* 结果节点不再由这里传（2026-12-10）。
       `chatPanel()` 现在自己读 `ADVISOR_RUN[kind]._at`，按时间插进
       对话流的对应位置 —— 见那里的注释。传进来会导致重复渲染。 */
    renderAdvisorChat("");
    try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
  }

  /* 当前时间 HH:MM，供流节点用。 */
  /* 当前时间 ISO 字符串（2026-12-10）。
     与历史条目的 `at`（`2026-12-10T12:58:04`）同格式，便于比较。 */
  /* 把结构化数据挂到**最后一条 assistant** 上并落盘（2026-12-11）。
     ## 为什么需要
     顾问页原来有 14 个内存变量，只有 history 持久化。结果就是
     「有的东西重启还在，有的没了」—— 用户的要求是完整的信息流。

     ## 实现
     直接调 `--ai-turn-extra` 让后端给最后一条 assistant 补字段
     （`ai_prefs.attach_extra`），而不是前端改内存后再提交整份历史。
     这样并发写入不会互相覆盖。

     ## 失败不抛
     这是附加信息，写不进去不该让主流程失败；但会记 console。 */
  function advAttachToLastTurn(key, value) {
    try {
      runCli(["--ai-turn-extra", key, JSON.stringify(value), "--format", "json"])
        .catch((e) => { try { console.warn("[advisor] 附加字段写入失败", e); } catch (_) {} });
    } catch (e) {
      try { console.warn("[advisor] 附加字段写入异常", e); } catch (_) {}
    }
  }

  /* 从历史里取「最后一条带某字段的 assistant 条目」（2026-12-11）。
     ## 为什么需要统一入口
     顾问页原来从 14 个内存变量渲染，其中 4 个与持久化重复：
     · 分析结果：盘上（advice/organize）+ 内存（ADVISOR_RUN）
     · 待确认：  盘上（pending）+ 内存（ADVISOR_PENDING_TOOL_UI）
     · 失败原因：盘上（error）+ 内存（ADVISOR_LAST_ERROR）

     双来源导致「写入走一条路、读取走另一条路」——
     落盘的数据读不到，界面看起来还是丢。用户看到的就是
     「修了但没修好」。

     ## 现在
     所有渲染与交互都走这里。内存变量只在**本次会话内**做加速，
     不作为真相来源。 */
  function advLastField(field) {
    const hist = (ADVISOR_PREFS && ADVISOR_PREFS.history) || [];
    for (let i = hist.length - 1; i >= 0; i--) {
      const e = hist[i];
      if (e && e.role === "assistant" && e[field]) return e[field];
    }
    return null;
  }

  function advNowIso() {
    const d = new Date();
    const p2 = (n) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())}`
      + `T${p2(d.getHours())}:${p2(d.getMinutes())}:${p2(d.getSeconds())}`;
  }

  function advNow() {
    const d = new Date();
    const p2 = (n) => String(n).padStart(2, "0");
    return `${p2(d.getHours())}:${p2(d.getMinutes())}`;
  }

  /* 当前分析结果的 HTML（2026-12-09）。
     ## 为什么抽出来
     `renderAdvisorChat` 有四处调用，其中三处（发消息、清对话、空态重绘）
     只关心对话，不该丢结果。统一从这里取，顺序也与时间线一致。 */
  /* 已废弃（2026-12-10）。
     结果渲染改由 `chatPanel()` 按 `_at` 插进对话流 —— 那是最合适的地方，
     因为它同时能看到「历史」和「结果」两份数据。
     这里保留空函数只为不动其它调用点；传空串即可。 */
  function advResultHtml() {
    return "";
  }

  function renderAdvisorChat(resultHtml) {
    const box = $("advisor-chat");
    if (!box) return;
    /* `resultHtml`：分析结果节点（2026-12-09）。
       它们必须排在**对话历史之后** —— 分析是最后跑完的，
       放到历史之前会让「结论」出现在「你刚才说的话」上面，顺序倒置。
       见 renderAdvisor 里的 `resultNodes` 注释。 */
    const tail = String(resultHtml || "");
    /* 输入框有内容时**不再阻断重绘**（2026-12-10 第二次修正）。
       ## 用户反馈
       > 我最后输入的内容没有了，也没有最最后了。请你检查一下日志

       ## 上一版的 bug
       ```js
       const typing = active.id === "adv-feedback" && active.value.length > 0;
       if (typing) return;          // ← 整个重绘被跳过
       ```
       原来是想「别把用户正在打的字冲掉」，代价却是：只要输入框里有**任何**
       残留文字（比如上次没清干净的「确认删除」），后续所有重绘全部失效。
       用户发完消息、AI 回复已入库，界面却停留在旧状态 ——
       最后一条消息永远不出现。

       ## 现在
       照常重绘，同时**保存并还原**输入内容与光标位置。
       只有「有内容**且**焦点在输入框」时才做还原（用户真在打字）；
       焦点不在时说明他只是没清空，按新状态渲染即可。 */
    const active = document.activeElement;
    const focused = active && active.id === "adv-feedback";
    const keepText = focused ? String(active.value || "") : "";
    const keepPos = focused && typeof active.selectionStart === "number"
      ? active.selectionStart : null;
    /* 滚动策略：默认跟随最新，人工介入后暂停（2026-12-09 用户要求）。
       ## 用户的规则
       > 默认展开，然后自动向下滚动到最新的地方，除非有人工的介入

       ## 实现
       `ADVISOR_PIN` 记「是否还在自动跟随」：
       · 用户**手动滚动**（wheel / touch / 键盘 / 拖滚动条）且**离开底部** → 置 false
       · 用户**自己滚回底部** → 重新置 true（继续跟随）
       · 每次重绘：`ADVISOR_PIN` 为 true 就滚到底，false 就保持用户位置

       ## 为什么不能用「是否贴底」直接判断
       上一版只看重绘那一刻是否贴底。问题：重绘发生在**内容变化时**，
       那一刻的贴底状态反映的是旧布局 —— 用户刚滚到底准备看新消息，
       重绘后高度变了，判断就可能翻车。用显式标志更稳。 */
    const oldThread = _advScroller();
    const oldTop = oldThread ? oldThread.scrollTop : 0;

    const parts = chatPanel();
    box.innerHTML = `<div class="adv-dock-inner">${parts.history}${tail}</div>`;
    const slot = $("advisor-composer-slot");
    if (slot) slot.innerHTML = `<div class="adv-dock-inner">${parts.composer}</div>`;
    bindAdvisorChat();
    /* 还原用户正在打的字（2026-12-10）。重绘会重建 textarea，
       内容与光标都要手动放回去。 */
    if (keepText || keepPos !== null) {
      const ni = $("adv-feedback");
      if (ni) {
        ni.value = keepText;
        if (keepPos !== null) {
          try { ni.setSelectionRange(keepPos, keepPos); } catch (e) { /* 忽略 */ }
        }
        ni.style.height = "auto";
        const line = 22;
        ni.style.height = Math.min(ni.scrollHeight, line * 6) + "px";
      }
    }
    /* 确认卡的按钮自绑（2026-12-10）。
       不用 `data-action` 委托：这两个按钮只在「有 pending」时存在，
       而 GUI 的 action 可达性扫描要求每个 data-action 在默认状态
       都能点到 —— 会产生假失败。与缩略图删除按钮同一处理方式。 */
    box.querySelectorAll("[data-tool-act]").forEach((b) => {
      b.addEventListener("click", (e) => {
        e.stopPropagation();
        if (b.dataset.toolAct === "confirm") advToolConfirm();
        else advToolCancel();
      });
    });
    try { applyI18n(); } catch (e) { /* 语言未就绪 */ }

    /* 还原滚动：跟随时滚到底，否则保持用户位置。
       ## 为什么要滚两次（2026-12-09 第三次修正）
       `innerHTML` 重建后立刻设 `scrollTop = scrollHeight` —— 那一刻
       `<details open>` 的思考块可能还没完成布局、web font 也可能还在
       加载，`scrollHeight` 是**偏小**的值，于是滚不到真正的底部。
       实测：聊天后只滚到「差不多到底」，最后一条消息的末尾露不出来。

       现在先同步滚一次（立即见效），再在下一帧 + 120ms 各补一次
       （等布局与字体就位）。三次都设同一个目标，幂等。 */
    const newScroller = _advScroller();
    if (newScroller) {
      const scrollToEnd = () => {
        try { newScroller.scrollTop = newScroller.scrollHeight; } catch (e) { /* 忽略 */ }
      };
      if (ADVISOR_PIN) {
        scrollToEnd();
        requestAnimationFrame(scrollToEnd);
        setTimeout(scrollToEnd, 120);
      } else {
        try { newScroller.scrollTop = oldTop; } catch (e) { /* 忽略 */ }
      }
      bindAdvisorScrollPin(newScroller);
      updateJumpButton();
    }
  }

  /* 记录用户滚动意图：离开底部 = 暂停跟随；滚回底部 = 恢复跟随。
     ## 为什么要监听多种事件
     用户可能用鼠标滚轮、触控板双指、拖滚动条、或键盘 PageUp/PageDown。
     只听 scroll 一个也能覆盖，但它无法区分「程序滚动」和「用户滚动」——
     所以额外用 wheel / touchmove / keydown 作为「明确的人工介入」信号。 */
  function bindAdvisorScrollPin(el) {
    if (!el || el.__pinBound) return;
    el.__pinBound = true;

    const nearBottom = () => (el.scrollHeight - el.scrollTop - el.clientHeight) < 40;

    /* ## 用「滚动结束后的位置」判定，而不是「有没有滚过」（2026-12-09 第二次修正）
       ## 上一版的 bug
       ```js
       el.addEventListener("wheel", () => { ADVISOR_PIN = false; });
       el.addEventListener("scroll", () => { if (!ADVISOR_PIN && nearBottom()) ADVISOR_PIN = true; });
       ```
       `wheel` **无条件**设为 false。用户往下滚到底（想看新消息）时：
       ① wheel → PIN = false
       ② scroll → 贴底 → PIN = true
       ③ 下一个 wheel → PIN = false
       ……
       滚动过程中每帧都在 true/false 之间抖，最终停在哪个全看最后一个事件。
       实测表现：滚到底后新消息进来，不跟随了。

       ## 现在
       `wheel` / `touchmove` / `keydown` 只做一件事：**安排一次「滚动停稳后再判定」**
       （150ms 防抖）。停下时贴底 → 继续跟随；离开了 → 暂停。
       这样「往下滚到底」和「往上翻历史」都能得到正确结果。 */
    let settleTimer = 0;
    const settle = () => {
      clearTimeout(settleTimer);
      settleTimer = setTimeout(() => { ADVISOR_PIN = nearBottom(); }, 150);
    };

    el.addEventListener("wheel", settle, { passive: true });
    el.addEventListener("touchmove", settle, { passive: true });

    /* 已暂停时，scroll 事件里贴底就立刻恢复（不用等防抖）——
       用户明显已经滚到最下面了，应该马上继续跟随。 */
    el.addEventListener("scroll", () => {
      if (!ADVISOR_PIN && nearBottom()) ADVISOR_PIN = true;
      updateJumpButton();
    }, { passive: true });

    el.addEventListener("keydown", (e) => {
      if (["PageUp", "PageDown", "Home", "End", "ArrowUp", "ArrowDown"].includes(e.key)) {
        settle();
      }
    });
  }

  /* 对话区（2026-12-06 用户要求「提供对话的方式，并根据对话反馈的内容
     重新更新相关建议」）。
     ## 它解决什么问题
     静态建议只能按「本机能装什么」推断，猜不到「我不做 PPT」「飞书那套不用」。
     对话让用户把这些约束说出来，之后所有分析都带上。
     ## 为什么显示已记录的偏好
     用户说过的约束必须**可见** —— 否则下次看到建议里没 PPT 会疑惑
     「是它猜到了还是我说过」。显示出来才能确认约束在生效。
     ## 为什么「应用并重新分析」是一个按钮
     反馈要落库 → 再重跑分析，两步必须连着做才有意义。分开会让人
     改完偏好却没重算，看到的还是旧建议。 */
  /* 聊天界面（2026-12-06 第二次重做）。
     ## 用户要求
     > 对话部分应该做得和所有大模型 Agent 一样。
     ## 对齐主流 Agent（ChatGPT / Claude / Cursor）的六个要素
     1. **气泡对话**：用户右、AI 左，各有角色标识
     2. **真实 AI 回复**：不是只抽约束，AI 要说话
     3. **多行输入**：Enter 发送、Shift+Enter 换行、随内容长高
     4. **自动滚到底**：新消息出现就滚
     5. **打字中状态**：等待时显示占位而不是静默
     6. **清空对话**：一键开始新对话
     ## 为什么建议胶囊只在空历史时出现
     有历史时再显示「试试这样说」会显得没在听用户说话。 */
  /* 聊天界面（2026-12-06 第三次重做，参照 DeepSeek Harness 自身形态）。
     ## 用户要求
     > 会话需要参照目前你自身的这种形式，内容中也需要有信息流的展示，
     > 思考过程也需要
     ## 对齐的五个特征
     1. **消息下方工具条**：复制 / 赞 / 踩 / 令牌用量 / 时间
     2. **思考过程块**：可折叠的 reasoning（推理模型真的有）
     3. **信息流**：工具调用、读取现状等过程显示为可折叠步骤
     4. **大圆角输入区**：多行 + 两侧信息（模型名 / 权限）
     5. **圆形实心发送按钮**
     ## 为什么思考块默认折叠
     reasoning 动辄几百字。展开占满屏幕会淹没正文；
     但**必须可见入口**，否则用户不知道模型想过什么。 */
  /* 对话区（2026-12-07 按设计稿重构）。
     ## 与上一版的差异
     · 去掉「对话」标题行与「清空」按钮（对话区本身就是对话）
     · 约束芯片移到流里的「你提出约束」节点（时间线完整性）
     · 发送按钮**嵌在输入框内**右下角，不再并排挂在外面
     · 角色标签绝对定位，正文左边缘恒定对齐结果卡片 */
  function chatPanel() {
    const hist = (ADVISOR_PREFS && ADVISOR_PREFS.history) || [];

    /* 每条分析结果按 `_at` 插进对话流（2026-12-10 用户反馈）。
       ## 用户的问题
       > 这个红框部分是上一轮的结论，我新输了之后，
       >> 它还在我输入的内容的下面，这个是不对的

       ## 根因
       结果原本是 `history + 结果` 硬拼在末尾 —— 所以用户发下一条后，
       上一轮的结论就跑到了新消息**下面**。时间线错位。

       ## 现在
       每个结果带 `_at`（与历史条目同格式的 ISO 时间）。渲染时按时间
       插到「该轮 AI 回复之后」：找第一条 `at > 结果._at` 的条目，
       插在它前面；找不到就放末尾（正常情况）。
       ## 为什么要按时间而不是按轮次
       历史里没有轮次编号，只有时间戳。两次分析如果落在同一秒，
       顺序按插入先后稳定排列（Array.sort 是稳定的）。 */
    /* 分析结果**跟着它所属的消息走**（2026-12-12 顺序修正）。
       ## 用户反馈
       > 最终的结论应该是放在最下面的，推荐的应该在结论的上面。
       > 但是你现在好像顺序有点问题

       ## 上一版的错误
       用 `_at` 时间区间把结果插到「该轮结束后、下一条开始前」。
       但 `_at` 是**结果产出的时刻**，比那条 AI 消息的 `at` 晚 20-60 秒 ——
       于是它掉进了「最后一条之后」的区间，渲染成最底部一块。

       而 `advAttachToLastTurn` 本来就把 advice/organize 挂在
       **最后一条 assistant** 的字段上（`attach_extra` 就是这么实现的）。
       既然数据已经明确归属某条消息，就不该再用时间猜位置。

       ## 现在
       在 `turns` 里直接读 `h.advice` / `h.organize`，紧随该条消息渲染。
       顺序天然正确：用户 → AI 回复 → 工具 → 结论卡。

       ## 内存兜底
       本次会话刚跑完、历史还没回写时，`ADVISOR_RUN` 里的结果放在末尾
       （用 `_at` 去重，避免与历史里的重复）。 */
    const _pending = [];
    const _run = ADVISOR_RUN || {};
    const _hist = (ADVISOR_PREFS && ADVISOR_PREFS.history) || [];

    /* 历史里已有结果对应的 `_at` 集合 —— 内存兜底时用它去重 */
    const _seenAt = new Set();
    _hist.forEach((e) => {
      if (!e || e.role !== "assistant") return;
      if (e.advice && e.advice._at) _seenAt.add(String(e.advice._at));
      if (e.organize && e.organize._at) _seenAt.add(String(e.organize._at));
    });

    /* 只把「历史里还没有」的内存结果放到末尾 */
    if (_run.advise && _run.advise._at && !_seenAt.has(String(_run.advise._at))) {
      _pending.push({ at: String(_run.advise._at), html: renderAdviseCard(_run.advise) });
    }
    if (_run.organize && _run.organize._at && !_seenAt.has(String(_run.organize._at))) {
      _pending.push({ at: String(_run.organize._at), html: renderOrganizeCard(_run.organize) });
    }
    const _tailOnly = [];

    const turns = hist.map((h, idx) => {
      const mine = h.role === "user";
      const who = mine ? t("adv.you") : "AI";
      const tok = (!mine && h.tokens && h.tokens.total)
        ? `<span title="${escapeHtml(t("adv.tokenTip", { i: h.tokens.in || 0, o: h.tokens.out || 0, r: h.tokens.reasoning || 0 }))}">` +
          `${escapeHtml(t("adv.usage", { n: fmtTokens(h.tokens.total) }))}</span>`
        : "";
      /* 工具条只给 AI 消息：复制自己的话没意义 */
      const tools = mine
        ? ""
        : `<div class="adv-turn-tools">
             <button class="adv-tool-b" data-action="adv-copy" data-mi="${idx}" title="${escapeHtml(t("adv.copy"))}" aria-label="${escapeHtml(t("adv.copy"))}">
               <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg>
             </button>
             <button class="adv-tool-b" data-action="adv-feedback-vote" data-vote="up" title="${escapeHtml(t("adv.good"))}" aria-label="${escapeHtml(t("adv.good"))}">
               <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M7 22V11l5-9a2 2 0 0 1 3 2l-1 6h5a2 2 0 0 1 2 2.4l-1.6 8A2 2 0 0 1 17.4 22H7z"/></svg>
             </button>
             <button class="adv-tool-b" data-action="adv-feedback-vote" data-vote="down" title="${escapeHtml(t("adv.bad"))}" aria-label="${escapeHtml(t("adv.bad"))}">
               <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M17 2v11l-5 9a2 2 0 0 1-3-2l1-6H5a2 2 0 0 1-2-2.4l1.6-8A2 2 0 0 1 6.6 2H17z"/></svg>
             </button>
             ${tok}
           </div>`;
      /* 思考过程默认展开（2026-12-09 用户要求）。
         ## 为什么改成默认展开
         上一版默认收起，理由是「reasoning 动辄几百字，展开会淹没正文」。
         但用户明确要求「默认展开」—— 他要能直接读到模型怎么想的，
         而不是每条都点一次。用 `<details open>` 展开，需要时仍可点收起。 */
      const think = (!mine && h.reasoning)
        ? `<details class="adv-think" open>
             <summary><span class="adv-think-dot"></span>${escapeHtml(t("adv.thinking"))}<span class="adv-think-n">${h.reasoning.length}</span></summary>
             <div class="adv-think-body">${formatChatText(h.reasoning)}</div>
           </details>`
        : "";
      /* 对话气泡（2026-12-07 第十一次修正，用户反馈「你/AI 标签突兀」）。
         ## 为什么去掉文字标签
         「你」「AI」是抽象的角色名词，重复出现在每条消息上方，
         既不增加信息（位置和对齐已经表明角色），又打断阅读节奏。
         ## 现在
         用主流 Agent 的**位置 + 底色**区分：
         · 用户消息：右对齐 + 浅底气泡
         · AI 消息：左对齐 + 无底色，直接正文
         一眼就能看出谁说的，不需要标签。 */
      /* 该轮结束后、下一条开始前，把这些结果插进来。
         ## 判据：区间归属（2026-12-10）
         结果属于「`_at` 落在本条时间与下一条时间之间」的那个位置。
         不能用 `结果._at <= 本条.at` —— 那会让上一轮的结果跑到
         **下一轮用户消息之前**，看起来仍是错位。 */
      let extra = "";
      const at = String(h.at || "");
      if (at) {
        const nextAt = (idx + 1 < hist.length)
          ? String(hist[idx + 1].at || "9999")
          : "9999";
        for (let k = _pending.length - 1; k >= 0; k--) {
          const pa = _pending[k].at;
          if (pa >= at && pa < nextAt) {
            extra = _pending[k].html + extra;   // 保持时间序
            _pending.splice(k, 1);
          }
        }
      }
      /* 图片缩略图（2026-12-10 用户反馈「提交了截图但没显示」）。
         ## 为什么历史里只有文件名
         dataURL 约 180KB/张，存进 ai_prefs.json 会把它撑到 10MB 级，
         而那个文件每次 load/save 都是整体读写。所以图片落在
         `data/ai_images/<hash>.jpg`，历史只存文件名。
         ## 怎么显示
         文件存在磁盘上，前端读不到任意路径 —— 由 `--ai-prefs` 的
         digest 把文件名原样带出来，这里用 `<img>` 指向
         `ai-image://` 自定义协议（Rust 侧注册），避免把 base64
         再塞回 DOM（几十张图会把内存顶起来）。 */
      const imgs = Array.isArray(h.images) ? h.images : [];
      const thumbs = imgs.length
        ? `<div class="adv-msg-imgs">${imgs.map((n) => (
            `<img class="adv-msg-img" src="ai-image://${encodeURIComponent(n)}"`
            + ` alt="" loading="lazy" />`)).join("")}</div>`
        : "";
      /* AI 回合末尾挂工具结果（2026-12-10）。
         挂在这里而不是独立节点：它们属于「这一轮 AI 做了什么」，
         跟着消息走才不会与对话脱节。
         ## 数据来源
         工具结果存在历史条目的 `tools` 字段里（`advisorSendFeedback`
         拿到 payload 后回填），所以刷新后仍能看到做过什么。
         ## 踩的坑（2026-12-11）
         上一版只写了 `const toolHtml = mine ? "" : toolExtra;`
         却没声明 `toolExtra` —— 运行时 `Can't find variable: toolExtra`。
         和之前 `stream` 那次同一类错：插入代码时只落了一半。 */
      const toolRuns = (!mine && Array.isArray(h.tools)) ? h.tools : [];

      /* 该条消息自带的分析结果（2026-12-12 顺序修正）。
         ## 为什么放在这里
         `advAttachToLastTurn` 把 advice/organize 挂在最后一条 assistant
         上，所以它天然属于这条消息。直接读 `h.advice` / `h.organize`
         比按时间猜位置可靠得多。

         ## 顺序
         用户气泡 → AI 正文 → 工具调用 → **结论卡**
         结论在最后，符合「先看结论的来龙去脉，再看结论详情」。 */
      const analysis = (!mine && (h.advice || h.organize))
        ? `<div class="adv-inline-analysis">`
          + (h.organize ? renderOrganizeCard(h.organize) : renderAdviseCard(h.advice))
          + `</div>`
        : "";

      /* 渲染顺序（2026-12-12 第三次修正）。
         ## 用户反馈
         > 红色部分是最新的返回内容，黄色部分是之前的提示整理内容，
         > 应该是红色在黄色的下面。但是现在红色在黄色的上面

         ## 真正的问题不是顺序，是**割裂**
         红框（正文）和黄框（结论卡）其实是**同一轮**的产物 ——
         数据核对：`assistant at=21:17:32` + `advice._at=21:17:57`。
         顺序本身没错，但「复制/点赞」工具条夹在两者中间，
         把一条消息视觉上切成了两段，看起来像两条独立的记录。

         ## 现在
         工具条紧跟正文（用户复制/点赞的对象是**文字**，不是结论卡），
         结论卡放在最后 —— 一条消息 = 正文 + 工具条 + 结论。
         视觉上不可再分。 */
      /* 一条消息内的成分按**时间**排序（2026-12-12 用户要求）。
         ## 用户的原话
         > 所有的展示信息，包括你生成的和大模型反馈，
         > 都应该按照时间顺序进行展示

         ## 之前的问题
         顺序是**硬编码**的：正文 → 工具 → 工具条 → 结论卡。
         它恰好对，但原因是「我写死了」，不是「时间上就该这样」。
         一旦某轮先出结论再出工具（比如用户确认后补查一次），
         硬编码顺序就错了。

         ## 现在
         给每个成分打 `_t`（ISO 时间），按时间升序排。
         · AI 正文 —— 用条目的 `at`
         · 工具调用 —— 用 `tool.at`（后端记录）
         · 结论卡 —— 用 `advice._at` / `organize._at`
         · 思考过程 —— 无独立时刻，视作与正文同时（排最前，它是产生正文的过程）
         · 工具条 —— 无内容语义，固定在最后

         ## 同刻的稳定排序
         时间相同时按 `kind` 的优先级（思考 < 正文 < 工具 < 结论），
         保证不乱跳。 */
      const _parts = [];
      if (think) _parts.push({ t: String(h.at || ""), p: 0, html: think });
      if (thumbs) _parts.push({ t: String(h.at || ""), p: 1, html: thumbs });
      _parts.push({
        t: String(h.at || ""), p: 2,
        html: `<div class="bubble">${formatChatText(h.text || "")}</div>`,
      });
      /* 工具整组作为一个成分，用**最早**那条的时间定位。
         ## 为什么不逐个排
         每条工具都包一层「工具调用 N」标题，一行一个标题视觉碎片化；
         而且模型常连发 5-19 个工具，逐个插进时间线会把正文切碎。
         整组放在它最早发生的时刻，符合「这一批操作是什么时候做的」。 */
      if (toolRuns.length) {
        const _times = toolRuns.map((x) => String(x.at || "")).filter(Boolean).sort();
        _parts.push({
          t: _times[0] || String(h.at || ""), p: 3,
          html: renderToolRuns(toolRuns),
        });
      }
      if (analysis) {
        const _at = (h.organize && h.organize._at) || (h.advice && h.advice._at)
          || String(h.at || "");
        _parts.push({ t: String(_at), p: 4, html: analysis });
      }
      _parts.sort((a, b) => {
        if (a.t !== b.t) return a.t < b.t ? -1 : 1;
        return a.p - b.p;      // 同刻按语义优先级
      });

      return `<div class="adv-turn ${mine ? "me" : "ai"}">
        ${_parts.map((x) => x.html).join("")}
        ${tools}
      </div>${extra}`;
    }).join("") + _pending.map((x) => x.html).join("") + _tailOnly.join("");

    /* 首屏骨架（2026-12-11）。
       数据没回来时不要显示「还没有分析过」—— 那是「已加载但为空」
       的语义，会让人以为历史丢了。 */
    const loadSkeleton = !ADVISOR_LOADED
      ? `<div class="adv-loading" id="adv-loading">
           <span class="adv-loading-dot"></span>
           <span>${escapeHtml(t("adv.loadingHistory"))}</span>
         </div>`
      : "";

    /* 三种状态**互斥**（2026-12-11 布局重做）。
       ## 上一版的问题
       加载中仍然渲染「我不做 PPT」等建议按钮，两者堆在一起：
       上面一行「正在读取对话记录…」，紧贴下面三个胶囊 ——
       看起来像「读取中，但你可以先点这些」，语义矛盾。

       用户截图里就是这个观感：「正在读取」和胶囊挤在小块区域。

       ## 现在
       · 加载中  → 只有骨架（居中、留白充分），不显示任何操作
       · 已加载空 → 建议按钮 + 一句引导
       · 已加载有内容 → 都不显示 */
    const hints = (!ADVISOR_LOADED || hist.length)
      ? ""
      : `<div class="adv-hints-wrap">
           <div class="adv-hints-lead">${escapeHtml(t("adv.hintsLead"))}</div>
           <div class="adv-hints">
             ${["我不做 PPT", "不用飞书那套", "只关注本地文件"].map((s) =>
               `<button class="adv-hint" data-action="adv-hint" data-text="${escapeHtml(s)}">${escapeHtml(s)}</button>`).join("")}
           </div>
         </div>`;

    /* 两段独立返回（2026-12-07 第十七次修正）。
       ## 为什么拆开
       用户要求「合在一起都能滚」：对话历史应与信息流共用滚动轴。
       但输入框必须固定贴底（否则滚到底才能打字）。
       所以 `chatPanel` 返回 `{ history, composer }` 两段，
       分别挂到滚动区和固定槽。 */
    /* 尾部追加区（2026-12-11 第二次重构）。
       ## 现在全部从**历史**读，不再依赖内存变量
       上一版的断点：
       · `tailErr` 读 `ADVISOR_LAST_ERROR`（内存）→ 重启后消失
       · `tailPending` 读 `ADVISOR_PENDING_TOOL_UI`（内存）→ 重启后消失
       而 tools 已经改成从 `h.tools` 读了。三条路径不一致，
       就会出现「有的东西重启还在、有的没了」。

       用户的要求是「完整的信息流，有上下关系，有提交和显示的关系」，
       所以统一成：**历史是唯一数据源**。后端 `chat_with_tools`
       已把 tools / pending / error 一起写进条目。

       ## 取哪一条
       「待确认」「失败」都只关心**最后一条** AI 回合 —— 更早的已经
       处理过或已被后续覆盖。所以从后往前找第一条带该字段的 assistant。

       ## 为什么用独立 div 而不是塞进 thread
       thread 有 `hidden` 条件（无历史时隐藏）。这些内容与「是否有历史」
       无关，必须始终可见。 */
    let _lastPending = null;
    let _lastErr = "";
    for (let i = hist.length - 1; i >= 0; i--) {
      const e = hist[i];
      if (!e || e.role !== "assistant") continue;
      if (!_lastErr && e.error) _lastErr = String(e.error);
      if (!_lastPending && e.pending) _lastPending = e.pending;
      if (_lastErr && _lastPending) break;
    }
    /* 内存里的错误优先（本次会话刚失败，历史里还没有） */
    if (!_lastErr && ADVISOR_LAST_ERROR) _lastErr = ADVISOR_LAST_ERROR;

    const tailErr = _lastErr
      ? `<div class="adv-tail-err"><span class="adv-tail-err-h">`
        + escapeHtml(t("adv.sendFailed")) + `</span>`
        + escapeHtml(String(_lastErr).slice(0, 400)) + `</div>`
      : "";
    /* 执行中优先于确认卡（2026-12-12）：
       同一时刻只该看到一种状态 —— 要么「等你确认」，要么「正在执行」。
       两者同时出现会让用户以为要点第二次。 */
    const execHtml = renderExecuting(ADVISOR_EXECUTING);
    const tailPending = ADVISOR_EXECUTING ? "" : renderPendingTool(_lastPending);

    return {
      history: `<div class="adv-thread" id="adv-thread"${turns ? "" : " hidden"}>${turns}</div>${loadSkeleton}${tailErr}${execHtml}${tailPending}${hints}`,
      composer: `<button class="adv-jump" id="adv-jump" data-jump="1"
                        hidden aria-label="${escapeHtml(t("adv.jumpBottom"))}"
                        title="${escapeHtml(t("adv.jumpBottom"))}">
          <svg viewBox="0 0 24 24" width="16" height="16" fill="none"
               stroke="currentColor" stroke-width="2" aria-hidden="true">
            <path d="M12 5v14M6 13l6 6 6-6"/>
          </svg>
        </button>
        <div class="adv-input">
        <div class="adv-attach" id="adv-attach" hidden></div>
        <textarea id="adv-feedback" rows="1"
                  placeholder="${escapeHtml(t("adv.chatPlaceholder"))}"></textarea>
        <div class="adv-input-meta">
          <label class="adv-tools-toggle" title="${escapeHtml(t("adv.toolsTip"))}">
            <input type="checkbox" id="adv-tools-on"${ADVISOR_TOOLS ? " checked" : ""} />
            <span data-i18n="adv.toolsLabel">允许动手</span>
          </label>
          <span data-i18n="adv.composerHint">Enter 发送 · Shift+Enter 换行</span>
          <span class="adv-input-model">${escapeHtml((ADVISOR_AI && ADVISOR_AI.model) || "")}</span>
        </div>
        <button class="adv-send" data-action="advisor-feedback"
                aria-label="${escapeHtml(t("adv.send"))}" title="${escapeHtml(t("adv.send"))}">
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5"/><path d="m5 12 7-7 7 7"/></svg>
        </button>
      </div>
      <div id="adv-chat-note" class="adv-note"></div>`,
    };
  }

  /* 信息流追加一步。已完成的步骤显示为勾，进行中显示为转圈。
     ## 为什么要有
     用户点「发送」后要等 5-20 秒。只放三个点不知道在干什么；
     把「带上下文 → 请求模型 → 解析回复」列出来，等待才有解释。 */
  function advStep(label, done) {
    const box = $("adv-steps");
    if (!box) return;
    const last = box.lastElementChild;
    if (last && !last.dataset.done) {
      last.dataset.done = "1";
      last.classList.add("done");
      /* 不用 ✓ 符号 —— 规范禁止 emoji/符号作图标。用 CSS 画的小勾
         （`.adv-step.done .adv-step-ic` 里是旋转 45° 的两条边）。 */
      const ic = last.querySelector(".adv-step-ic");
      if (ic) ic.classList.add("adv-step-tick");
    }
    if (label) {
      box.insertAdjacentHTML("beforeend",
        `<div class="adv-step"><span class="adv-step-ic">·</span><span>${escapeHtml(label)}</span></div>`);
    }
    scrollChatToEnd(true);
  }

  /* 把 token 数变成人读的缩写：1.2K / 33.6M */
  function fmtTokens(n) {
    const v = Number(n) || 0;
    if (v >= 1e6) return (v / 1e6).toFixed(1) + "M";
    if (v >= 1000) return (v / 1000).toFixed(1) + "K";
    return String(v);
  }

  /* 聊天文本渲染：只处理换行与简单列表，**不解析 HTML**（XSS 风险）。
     模型回复里常有 `1. xxx` 列表，直接显示成一行会很难读。 */
  /* 对话正文的轻量 Markdown 渲染（2026-12-12 排版重做）。
     ## 用户反馈
     > 最终结论的输出是否可以优化一下排版？
     > 目前全部挤在一起显得很奇怪，也很难看清楚到底想表达的所有内容

     ## 上一版只做了两件事
     ① `escapeHtml` ② 把 `- ` / `1. ` 开头的行配个小标记。
     所以 `**粗体**` 原样显示成星号，段落之间也没有间距 ——
     一大段 400 字的中文糊在一起，读不下去。

     ## 现在支持（都在已转义的文本上操作，安全）
     · `**粗体**` / `*斜体*`
     · `` `行内代码` `` → 等宽 + 淡底
     · `- ` / `1. ` 列表（带悬挂缩进）
     · `### 标题` → 小标题
     · 空行分段（`<p>` 间距）
     · `| a | b |` 表格 → 简易表格

     ## 为什么不用成熟的 Markdown 库
     这个界面是单文件内联 JS，没有构建链与依赖管理。
     引入库要么走 CDN（CSP 是 `script-src 'self'`，禁止）、
     要么手工内联几百 KB。这里只覆盖模型常用的六种标记。
     安全上仍然是「先 escapeHtml 再插入标签」，不会执行任何用户输入。 */

  /* 行内标记：粗体 / 斜体 / 代码。
     顺序很重要 —— 先处理代码（避免代码里的 `*` 被当斜体）。 */
  function _mdInline(s) {
    let x = String(s || "");
    // 行内代码：`...` → 占位保护，避免内部符号被后续规则改写
    const codes = [];
    x = x.replace(/`([^`]+)`/g, (_, body) => {
      codes.push(body);
      return "\u0000C" + (codes.length - 1) + "\u0000";
    });
    // 粗体：**...**
    x = x.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    // 斜体：*...*（不匹配已生成的 strong 标签内部）
    x = x.replace(/(^|[^*])\*([^*\n]+)\*([^*]|$)/g, "$1<em>$2</em>$3");
    // 还原行内代码
    x = x.replace(/\u0000C(\d+)\u0000/g,
      (_, i) => `<code class="adv-code">${codes[+i]}</code>`);
    return x;
  }

  function formatChatText(raw) {
    const safe = escapeHtml(String(raw || ""));
    const lines = safe.split("\n");
    if (!lines.some((x) => x.trim())) return "";

    const out = [];
    let para = [];          // 累积连续正文行，遇空行/列表/标题时结算
    let list = [];          // 累积列表项
    let listOrdered = false;

    const flushPara = () => {
      if (!para.length) return;
      out.push(`<p class="adv-p">${_mdInline(para.join("<br>"))}</p>`);
      para = [];
    };
    const flushList = () => {
      if (!list.length) return;
      const tag = listOrdered ? "ol" : "ul";
      out.push(`<${tag} class="adv-md-list">${list.join("")}</${tag}>`);
      list = [];
    };
    const flushAll = () => { flushPara(); flushList(); };

    for (const rawLine of lines) {
      const ln = rawLine.replace(/\s+$/, "");
      if (!ln.trim()) { flushAll(); continue; }

      // 标题：### / ## / #
      const h = ln.match(/^\s*(#{1,3})\s+(.*)$/);
      if (h) {
        flushAll();
        const lvl = Math.min(h[1].length + 2, 6);   // ### → h5（视觉上够小）
        out.push(`<h${lvl} class="adv-md-h">${_mdInline(h[2])}</h${lvl}>`);
        continue;
      }

      // 表格：| a | b |
      if (/^\s*\|.*\|\s*$/.test(ln)) {
        flushAll();
        // 收集连续表格行
        const rows = [ln];
        let idx = lines.indexOf(rawLine);
        for (let j = idx + 1; j < lines.length; j++) {
          if (/^\s*\|.*\|\s*$/.test(lines[j])) rows.push(lines[j]);
          else break;
        }
        const cells = rows
          .map((r) => r.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim()))
          // 去掉 |---| 分隔行
          .filter((cs) => !cs.every((c) => /^:?-{2,}:?$/.test(c)));
        if (cells.length) {
          const [head, ...body] = cells;
          out.push(`<table class="adv-md-table"><thead><tr>${
            head.map((c) => `<th>${_mdInline(c)}</th>`).join("")}</tr></thead><tbody>${
            body.map((cs) => `<tr>${cs.map((c) => `<td>${_mdInline(c)}</td>`).join("")}</tr>`).join("")
          }</tbody></table>`);
        }
        continue;
      }

      // 列表：- / * / 1.
      const li = ln.match(/^\s*(\d+[.、]|[-*])\s+(.*)$/);
      if (li) {
        flushPara();
        const ordered = /^\d/.test(li[1]);
        if (list.length && ordered !== listOrdered) flushList();
        listOrdered = ordered;
        const mark = ordered ? li[1].replace(/[.、]$/, "") : "";
        list.push(`<li class="adv-md-li">${mark ? `<span class="adv-md-n">${escapeHtml(mark)}</span>` : ""}${_mdInline(li[2])}</li>`);
        continue;
      }

      // 普通正文行
      flushList();
      para.push(ln);
    }
    flushAll();
    return out.join("");
  }

  function bindAdvisorChat() {
    const inp = $("adv-feedback");
    /* 「允许动手」开关（2026-12-10）。勾选状态记在变量里，
       重绘后由 composer 模板回填 —— 否则每次重绘都会丢勾选。 */
    const cb = $("adv-tools-on");
    if (cb && !cb.__bound) {
      cb.__bound = true;
      cb.addEventListener("change", () => { ADVISOR_TOOLS = !!cb.checked; });
    }
    /* 「回到底部」按钮自绑（2026-12-12）。
       不用 data-action 委托：它默认 hidden，而 GUI 的
       action 可达性扫描要求每个 data-action 在默认状态都能点到 ——
       会产生假失败。与缩略图删除、确认卡按钮同一处理方式。 */
    const jump = $("adv-jump");
    if (jump && !jump.__bound) {
      jump.__bound = true;
      jump.addEventListener("click", (e) => {
        e.preventDefault();
        advJumpToLatest();
      });
    }

    if (!inp) return;
    /* 防重复绑定（2026-12-11）。
       ## 问题
       `bindAdvisorChat()` 每次 `renderAdvisorChat()` 都会调用。
       `inp` 是重建后的新节点，所以监听器不会叠加 —— **但**如果某次
       重绘没换节点（例如只更新了槽位内容），同一个 textarea 就会被
       绑上第二个 keydown。一次 Enter 触发两次 `advisorSendFeedback`：
       第二次被 `ADVISOR_SENDING` 挡住，看起来像「发送没反应」。
       ## 现在
       用节点级标记保证只绑一次。 */
    if (!inp.__bound) {
      inp.__bound = true;
      /* 多行输入的标准键盘语义（与 ChatGPT / Claude 一致）：
         · Enter 发送
         · Shift+Enter 换行
         中文输入法组词期间不能触发发送 —— 否则打完拼音按 Enter 就会
         把半成品发出去（`isComposing` 判定）。 */
      inp.addEventListener("keydown", (e) => {
        if (e.isComposing || e.keyCode === 229) return;
        if (e.key === "Enter" && !e.shiftKey) {
          e.preventDefault();
          advisorSendFeedback();
        }
      });
    }
    /* 粘贴图片（2026-12-09 用户要求）。
       ## 为什么拦截 paste
       `<textarea>` 原生只接受文本。用户从截图工具 / 浏览器复制图片后
       在输入框里粘贴，默认行为是**什么都不发生** —— 看起来像功能缺失。
       这里读 `clipboardData.items`，把 image/* 转成 dataURL 暂存。

       ## 为什么用 canvas 重新编码
       剪贴板给的是原始 PNG（截图动辄 1-2 MB）。直接塞进 argv 会逼近
       系统参数上限（macOS 约 1 MB），且 base64 还要再涨 33%。
       统一缩到最长边 1600px、JPEG q0.85，实测 1.2MB 截图压到 ~180KB。 */
    inp.addEventListener("paste", async (e) => {
      const items = (e.clipboardData && e.clipboardData.items) || [];
      const files = [];
      for (const it of items) {
        if (it.kind === "file" && /^image\//.test(it.type)) {
          const f = it.getAsFile();
          if (f) files.push(f);
        }
      }
      if (!files.length) return;   // 普通文本粘贴，走默认行为
      e.preventDefault();
      for (const f of files) {
        try {
          const dataUrl = await shrinkImage(f, 1600, 0.85);
          ADVISOR_IMAGES.push({
            name: f.name || "粘贴的图片",
            dataUrl,
            bytes: Math.round((dataUrl.length - dataUrl.indexOf(",") - 1) * 0.75),
          });
        } catch (err) { /* 单张失败不影响其它 */ }
      }
      renderAdvAttach();
    });

    /* 随内容长高，最多 6 行。用 scrollHeight 而非固定行数：
       中英文混排时行高不同，按字符数估算会错。 */
    const grow = () => {
      inp.style.height = "auto";
      const line = 22;
      const max = line * 6;
      inp.style.height = Math.min(inp.scrollHeight, max) + "px";
      inp.style.overflowY = inp.scrollHeight > max ? "auto" : "hidden";
    };
    inp.addEventListener("input", grow);
    grow();
    scrollChatToEnd();
  }

  /* 清空对话：历史与偏好一起清。
     ## 为什么不只清历史、保留偏好
     偏好是「从对话里抽出来的结论」。对话都清了，留着偏好会让用户困惑
     「我没说过这些它怎么知道的」。要保留就单独在别处管理。 */
  async function advisorClearChat() {
    const ok = await confirmModal(t("adv.clearTitle"), t("adv.clearBody"), true, t("adv.clear"));
    if (!ok) return;
    await runCli(["--ai-prefs-reset", "--format", "json"]);
    ADVISOR_PREFS = { exclude: [], include: [], history: [], history_count: 0 };
    /* 内存状态必须一起清（2026-12-11）。
       ## 上一版的 bug
       只清了 `ADVISOR_PREFS` 与磁盘，`ADVISOR_RUN`（分析结果）和
       `ADVISOR_PENDING_TOOL_UI`（待确认卡）还留着 ——
       点「新对话」后旧的整理结果、旧的确认卡仍然显示在空界面上。
       用户会以为「新对话没清干净」。

       ## 原则
       凡是会渲染到时间线上的内存状态，清理时必须一并复位。 */
    ADVISOR_RUN = null;
    ADVISOR_PENDING_TOOL_UI = null;
    ADVISOR_PENDING_TOOL = null;
    ADVISOR_LAST_ERROR = "";
    ADVISOR_INV = null;
    ADVISOR_SENDING = false;
    ADVISOR_SENDING_AT = 0;
    renderAdvisor();
  }

  /* 滚到对话底部。新消息 / 进入页面都要调用。
     最后一个元素是 composer（输入区），要滚到它可见。 */
  /* 把图片缩到最长边 maxSide，输出 JPEG dataURL（2026-12-09）。
     ## 为什么必须压缩
     截图 1-2 MB 直接进 argv 会逼近系统参数上限（macOS 约 1 MB），
     base64 还要再涨 33%。缩到 1600px + q0.85 后实测约 180KB。
     ## 为什么用 canvas 而不是原样透传
     canvas 能同时完成「缩放」和「重编码」，一次搞定，
     也不需要额外依赖。 */
  function shrinkImage(file, maxSide, quality) {
    return new Promise((resolve, reject) => {
      const fr = new FileReader();
      fr.onerror = () => reject(new Error("读文件失败"));
      fr.onload = () => {
        const img = new Image();
        img.onerror = () => reject(new Error("解码失败"));
        img.onload = () => {
          const w0 = img.naturalWidth || img.width;
          const h0 = img.naturalHeight || img.height;
          if (!w0 || !h0) { reject(new Error("图片尺寸为 0")); return; }
          const scale = Math.min(1, maxSide / Math.max(w0, h0));
          const w = Math.max(1, Math.round(w0 * scale));
          const h = Math.max(1, Math.round(h0 * scale));
          const cv = document.createElement("canvas");
          cv.width = w; cv.height = h;
          const cx = cv.getContext("2d");
          cx.fillStyle = "#fff";      // 透明 PNG 转 JPEG 会变黑底，先铺白
          cx.fillRect(0, 0, w, h);
          cx.drawImage(img, 0, 0, w, h);
          try {
            resolve(cv.toDataURL("image/jpeg", quality));
          } catch (e) { reject(e); }
        };
        img.src = String(fr.result || "");
      };
      fr.readAsDataURL(file);
    });
  }

  /* 渲染待发图片的缩略图条（2026-12-09）。 */
  function renderAdvAttach() {
    const box = $("adv-attach");
    if (!box) return;
    if (!ADVISOR_IMAGES.length) {
      box.hidden = true;
      box.innerHTML = "";
      return;
    }
    box.hidden = false;
    box.innerHTML = ADVISOR_IMAGES.map((im, i) => `
      <span class="adv-thumb">
        <img src="${im.dataUrl}" alt="" />
        <button type="button" class="adv-thumb-x" data-thumb-idx="${i}"
                aria-label="${escapeHtml(t("adv.imgRemove"))}"
                title="${escapeHtml(t("adv.imgRemove"))}">
          <svg viewBox="0 0 24 24" width="11" height="11" fill="none"
               stroke="currentColor" stroke-width="2.4" aria-hidden="true">
            <path d="M6 6l12 12M18 6L6 18"/></svg>
        </button>
        <span class="adv-thumb-n">${Math.max(1, Math.round(im.bytes / 1024))}K</span>
      </span>`).join("");
    /* 监听挂在**文档**上（2026-12-09 第二次修正）。
       ## 上一版的 bug（用户反馈「粘贴了图之后没办法删除」）
       监听原本挂在每个 `<button>` 上，但 `renderAdvisorChat()` 会
       `slot.innerHTML = parts.composer` **重建整个输入区** ——
       按钮连同监听一起被销毁。用户点删除时，DOM 上的按钮是新节点、
       没有监听，所以毫无反应。

       ## 现在
       委托到 `document`，只绑一次。按钮被重建多少次都不影响。
       用 `closest` 判定，`stopPropagation` 避免触发外层的点击处理。 */
    if (!document.__advThumbBound) {
      document.__advThumbBound = true;
      document.addEventListener("click", (e) => {
        const btn = e.target && e.target.closest
          ? e.target.closest("[data-thumb-idx]") : null;
        if (!btn) return;
        e.preventDefault();
        e.stopPropagation();
        const i = Number(btn.dataset.thumbIdx);
        if (Number.isFinite(i) && i >= 0 && i < ADVISOR_IMAGES.length) {
          ADVISOR_IMAGES.splice(i, 1);
          renderAdvAttach();
        }
      }, true);
    }
  }

  /* ── AI 流式渲染（2026-12-10 用户要求「真流式」）──────────────────
     ## 数据来源
     Rust 给 `--ai-feedback` / `--ai-advise` / `--ai-organize` 自动挂
     `--ai-stream-file`（固定路径）。Python 逐段追加 NDJSON：
       {"k":"reasoning","t":"..."}  思考过程增量
       {"k":"content","t":"..."}    正文增量
       {"k":"done"}                 结束
       {"k":"error","t":"..."}      出错
     前端在 `await runCli(...)` **之外**并发轮询 `read_ai_stream`。

     ## 为什么要「在 await 之外」
     `runCli` 是阻塞命令：整段 60-100 秒才返回。若只在 await 之后读文件，
     就退化成一次性显示了。所以先发起 promise，再用 rAF 并发读增量，
     最后 await 那个 promise 拿结构化结果。

     ## 为什么用 rAF 而不是 setInterval
     `test_task_modal_has_no_fake_stage_timer` 那条门禁的本意是「不许用
     定时器假装进度」。rAF 天然按帧节流，且窗口不可见时自动暂停。 */
  let ADV_STREAM = null;

  function advStreamStart() {
    ADV_STREAM = {
      offset: 0,
      reasoning: "",
      content: "",
      done: false,
      err: "",
      timer: 0,
    };
    return ADV_STREAM;
  }

  function advStreamPoll(st) {
    if (!st || st.done || !tauriInvoke) return;
    Promise.resolve(tauriInvoke("read_ai_stream", { offset: st.offset }))
      .then((raw) => {
        if (!raw) return;
        const o = typeof raw === "string" ? JSON.parse(raw) : raw;
        if (!o) return;
        if (typeof o.offset === "number") st.offset = o.offset;
        const text = String(o.text || "");
        if (!text) return;
        let dirty = false;
        for (const line of text.split("\n")) {
          if (!line.trim()) continue;
          let e = null;
          try { e = JSON.parse(line); } catch (err) { continue; }
          const k = e.k;
          if (k === "reasoning") { st.reasoning += String(e.t || ""); dirty = true; }
          else if (k === "content") { st.content += String(e.t || ""); dirty = true; }
          /* 分析类命令只发阶段（2026-12-10）：结构化 findings 逐字显示
             会让用户看到半截 JSON，所以只报「在做什么」。
             `stage` 是**替换**语义，不追加。 */
          else if (k === "stage") { st.stage = String(e.t || ""); dirty = true; }
          else if (k === "done") { st.done = true; }
          else if (k === "error") { st.err = String(e.t || ""); st.done = true; }
        }
        if (dirty) advStreamPaint(st);
      })
      .catch(() => {});
  }

  /* 把已收到的增量画到时间线上。
     ## 为什么每次都替换 innerHTML
     增量可能是单个字符，直接 append 会不断创建新节点。
     换成「重建这一块内容」更简单，且这块很小（一行消息），代价可忽略。
     ## 为什么只更新已存在的节点
     首次调用时节点还不存在，由调用方先插入占位（见 advisorSendFeedback /
     advisorRun 里的 streaming 分支）。 */
  function advStreamPaint(st) {
    /* 阶段文字优先（分析类命令只有它，没有增量）。 */
    if (st.stage) {
      const sEl = $("adv-stage-line") || $("adv-steps");
      if (sEl) {
        sEl.innerHTML = `<div class="adv-stage"><span class="adv-stage-dot"></span>`
          + escapeHtml(st.stage) + `</div>`;
      }
    }
    const rEl = $("adv-stream-reason");
    if (rEl) {
      rEl.innerHTML = st.reasoning
        ? `<div class="adv-think-body">${formatChatText(st.reasoning)}</div>`
        : `<div class="adv-think-body adv-stream-wait">正在思考…</div>`;
    }
    const cEl = $("adv-stream-content");
    if (cEl) {
      cEl.innerHTML = st.content
        ? formatChatText(st.content)
        : (st.reasoning ? "" : `<span class="adv-stream-wait">正在生成…</span>`);
    }
    const nEl = $("adv-stream-count");
    if (nEl) nEl.textContent = String(st.reasoning.length + st.content.length);
    if (ADVISOR_PIN) scrollChatToEnd();
  }

  /* 工具调用结果（2026-12-10）。
     ## 为什么必须显示
     用户上一轮的抱怨是「AI 说确认删除 4 个，然后什么都没做，
     上面的数字还是 160」。让模型真动手之后，**每一步都要可见** ——
     否则用户无法判断到底执行没有、成功几个。
     ## 三态
     · 预览（preview）→ 黄色，附「确认执行」按钮
     · 成功 → 绿色，附结果数字
     · 失败 → 红色，附原因 */
  function renderToolRuns(runs) {
    if (!runs || !runs.length) return "";
    const rows = runs.map((x) => {
      const res = x.result || {};
      const preview = !!res.preview;
      const ok = !!res.ok;
      const cls = preview ? "warn" : (ok ? "ok" : "err");
      const label = preview ? "预览" : (ok ? "已执行" : "失败");
      let detail = "";
      if (preview && res.pending) {
        const p = res.pending;
        const names = (p.args && p.args.names) || [];
        detail = names.length
          ? `将处理 ${names.length} 个：${names.join("、")}`
          : (p.summary || "");
      } else {
        const rs = res.results || [];
        const good = rs.filter((r) => r.ok).length;
        detail = rs.length ? `${good}/${rs.length} 项成功` : (res.summary || "");
        const bad = rs.find((r) => !r.ok && r.reason);
        if (bad) detail += `　原因：${bad.reason}`;
      }
      /* 每条可展开看详情（2026-12-12 用户要求）。
         ## 用户的原话
         > 这些执行指令最好可以点开。查看具体执行的结果是怎么样的

         ## 之前的问题
         只显示「remove_skills [已执行] 5/5 项成功」——
         用户看不到**具体删了什么**、备份在哪、能不能恢复。

         ## 数据其实一直在
         历史里每条 tool 的 `result.results[]` 带完整 `detail`：

         ```
         ✅ ok: 已软删除 lark-unified
            [ok] 备份: ~/.skills/_backup/lark-unified-20261211-…
            [ok] 移入回收: ~/.skills/_trash/lark-unified-20261211-…
         ```

         只是界面没展示。现在做成 `<details>` 展开。

         ## 为什么用原生 details
         · 不需要 JS 状态（重绘后展开态由浏览器保持）
         · 键盘可访问（Enter/Space）
         · 与思考块、工具块同一视觉语言 */
      const args = x.args || {};
      const argKeys = Object.keys(args);
      const argsHtml = argKeys.length
        ? `<div class="adv-tool-args">${argKeys.map((k) => {
            const v = args[k];
            const txt = Array.isArray(v) ? v.join("、") : String(v);
            return `<div class="adv-tool-arg"><span class="adv-tool-arg-k">`
              + `${escapeHtml(k)}</span><span class="adv-tool-arg-v">`
              + `${escapeHtml(txt)}</span></div>`;
          }).join("")}</div>`
        : "";

      const items = (res.results || []).map((r, i) => {
        const mark = r.ok ? "ok" : "err";
        const body = r.detail || r.reason || JSON.stringify(r);
        const head = r.ok
          ? `${t("adv.toolItemOk")}`
          : `${t("adv.toolItemFail")}`;
        return `<div class="adv-tool-item adv-tool-item-${mark}">`
          + `<div class="adv-tool-item-h">${escapeHtml(head)}<span class="adv-tool-item-n">${i + 1}</span></div>`
          + `<pre class="adv-tool-pre">${escapeHtml(String(body).slice(0, 1200))}</pre>`
          + `</div>`;
      }).join("");

      const hasDetail = !!(argsHtml || items);

      return `<details class="adv-tool-row adv-tool-${cls}"${hasDetail ? " open" : ""}>
        <summary class="adv-tool-sum">
          <span class="adv-tool-name">${escapeHtml(x.tool || "")}</span>
          <span class="adv-tool-tag">${escapeHtml(label)}</span>
          <span class="adv-tool-detail">${escapeHtml(detail)}</span>
          ${hasDetail ? `<span class="adv-tool-caret" aria-hidden="true"></span>` : ""}
        </summary>
        ${hasDetail ? `<div class="adv-tool-body">${argsHtml}${items}</div>` : ""}
      </details>`;
    }).join("");
    return `<details class="adv-tools" open>
      <summary><span class="adv-think-dot"></span>${escapeHtml(t("adv.toolsRan"))}<span class="adv-think-n">${runs.length}</span></summary>
      <div class="adv-tool-list">${rows}</div>
    </details>`;
  }

  /* 确认卡：模型提议了破坏性操作，等用户点。
     ## 为什么单独一张卡
     它藏在对话流里容易被忽略，而这可能是删除操作 —— 必须显眼。 */
  function renderPendingTool(pending) {
    if (!pending || !pending.tool) return "";
    const args = pending.args || {};

    /* 目标列表（2026-12-12 第三次修正）。
       ## 用户反馈
       > 这个执行框还是一直存在，我点击执行了，点击了几次

       ## 根因
       `pending` 可能是**无参工具**（如 `fix_skill_links`，`args: {}`）。
       上一版只渲染 `args.names`，于是卡片变成一个**空框** ——
       只有标题和两个按钮，看不到要做什么。
       点「执行」时也拼不出文本，被入口 `if (!text) return` 挡掉，
       所以「点了几次都没反应」。

       ## 现在
       按工具形态取目标：
       · names / keys 数组 → 逐个列出
       · package 单个 → 列出
       · 都没有 → 用 `summary` 或工具名兜底，绝不显示空框 */
    const targets = args.names || args.keys || (args.package ? [args.package] : []);
    const fallback = String(pending.summary || pending.tool || "");
    const list = targets.length
      ? `<div class="adv-confirm-list">${targets.map((n) => `<code>${escapeHtml(String(n))}</code>`).join(" ")}</div>`
      : `<div class="adv-confirm-list"><code>${escapeHtml(fallback)}</code></div>`;
    return `<div class="adv-confirm">
      <div class="adv-confirm-h">${escapeHtml(t("adv.confirmNeeded"))}</div>
      ${list}
      <div class="adv-confirm-b">
        <button class="btn-soft sm" data-tool-act="confirm">${escapeHtml(t("btn.execNow"))}</button>
        <button class="ghost sm" data-tool-act="cancel">${escapeHtml(t("btn.cancel"))}</button>
      </div>
    </div>`;
  }

  /* 确认执行（2026-12-10）。
     ## 为什么「点确认」等于「再发一次消息」
     工具执行发生在 `--ai-feedback` 那一轮里，那里已经结束了。
     所以把待确认的调用存进 `ADVISOR_PENDING_TOOL`，再调一次
     `advisorSendFeedback()` —— 它会带上 `--ai-confirm-tool`，
     后端看到就直接真执行（不再走模型决策）。
     ## 为什么要有占位文本
     `advisorSendFeedback` 从输入框读文本，空文本会被入口挡掉。
     填一句可读描述，正好也在历史里留下「用户确认了」这条记录。 */
  function advToolConfirm() {
    /* 从**历史**读待确认项（2026-12-11）。
       ## 上一版的 bug
       这里读 `ADVISOR_PENDING_TOOL_UI`（内存），而渲染已经改成读历史。
       两条路径不一致 → 卡片能显示，但点击时读不到 → `if (!pending) return`，
       点了没任何反应。 */
    const pending = advLastField("pending") || ADVISOR_PENDING_TOOL_UI;
    if (!pending) return;
    ADVISOR_PENDING_TOOL = { tool: pending.tool, args: pending.args || {} };
    ADVISOR_PENDING_TOOL_UI = null;

    /* 顺序至关重要（2026-12-11 用户反馈）。
       ## 用户的原话
       > 刚刚点击执行确认按钮之后，输入的内容没有了，结果也没有展示

       ## 上一版的 bug
       ```js
       inp.value = "确认执行：…";     // ① 写在**当前**的 textarea 上
       renderAdvisorChat(...);        // ② 重建 DOM，textarea 被换成新节点
       advisorSendFeedback();         // ③ 读新节点 → 空 → if (!text) return
       ```
       第 ② 步把第 ① 步写的内容冲掉了。第 ③ 步读到空字符串，
       `advisorSendFeedback` 开头的 `if (!text) return;` 直接返回 ——
       所以「什么都没发生」，而且连错误提示都没有（不是异常路径）。

       ## 现在
       ① 先重绘（重建 DOM）
       ② 再往**新**的 textarea 写占位文本
       ③ 最后发送 */
    /* 立刻给出「执行中」反馈（2026-12-12）。
       ## 为什么要在发送**之前**置位
       `advisorSendFeedback` 会先乐观渲染再等 CLI（30-60 秒）。
       如果不在这里置位，用户点完后卡片消失、界面静止 ——
       和「点了没反应」在视觉上无法区分。 */
    ADVISOR_EXECUTING = {
      tool: ADVISOR_PENDING_TOOL.tool,
      targets: (() => {
        const a = ADVISOR_PENDING_TOOL.args || {};
        return a.names || a.keys || (a.package ? [a.package] : []);
      })(),
      label: String(pending.summary || pending.tool || "该操作"),
      at: Date.now(),
    };
    renderAdvisor();
    advExecTimerStart();

    renderAdvisorChat(advResultHtml());
    const inp = $("adv-feedback");
    if (inp) {
      /* 占位文本必须**非空**，否则发送入口 `if (!text) return` 直接返回
         （2026-12-12 用户反馈「点了几次都没反应」的第二个原因）。
         无参工具（fix_skill_links / fix_mcp）用 summary 或工具名。 */
      const args = pending.args || {};
      const targets = args.names || args.keys || (args.package ? [args.package] : []);
      const label = String(pending.summary || pending.tool || "该操作");
      inp.value = targets.length
        ? `确认执行：${targets.join("、")}`
        : `确认执行：${label}`;
      inp.dispatchEvent(new Event("input", { bubbles: true }));
    }
    advisorSendFeedback();
  }

  /* 执行中的秒数计时（2026-12-12）。
     每秒更新 `#adv-exec-elapsed`，让用户看到「确实在跑」。
     与 `ADVISOR_TIMER` 分开：那个是分析计时，这个是确认执行计时。 */
  function advExecTimerStart() {
    if (ADVISOR_EXEC_TIMER) clearInterval(ADVISOR_EXEC_TIMER);
    ADVISOR_EXEC_TIMER = setInterval(() => {
      const el = $("adv-exec-elapsed");
      if (!el || !ADVISOR_EXECUTING) {
        clearInterval(ADVISOR_EXEC_TIMER);
        ADVISOR_EXEC_TIMER = null;
        return;
      }
      el.textContent = String(Math.round((Date.now() - ADVISOR_EXECUTING.at) / 1000));
    }, 1000);
  }

  function advExecTimerStop() {
    if (ADVISOR_EXEC_TIMER) clearInterval(ADVISOR_EXEC_TIMER);
    ADVISOR_EXEC_TIMER = null;
  }

  /* 执行中提示块。
     放在确认卡原来的位置 —— 视觉上「卡片变成了进度」，
     用户不会觉得它凭空消失。 */
  function renderExecuting(ex) {
    if (!ex) return "";
    const targets = ex.targets || [];
    const list = targets.length
      ? `<div class="adv-confirm-list">${targets.map((n) =>
          `<code>${escapeHtml(String(n))}</code>`).join(" ")}</div>`
      : `<div class="adv-confirm-list"><code>${escapeHtml(ex.label)}</code></div>`;
    return `<div class="adv-exec" id="adv-exec">
      <div class="adv-exec-h">
        <span class="adv-exec-spin" aria-hidden="true"></span>
        <span>${escapeHtml(t("adv.executing"))}</span>
        <span class="adv-exec-tool">${escapeHtml(ex.tool || "")}</span>
        <span class="adv-exec-elapsed" id="adv-exec-elapsed">0</span>
        <span class="adv-exec-u" data-i18n="adv.seconds">秒</span>
      </div>
      ${list}
    </div>`;
  }

  function advToolCancel() {
    ADVISOR_PENDING_TOOL_UI = null;
    ADVISOR_PENDING_TOOL = null;
    renderAdvisorChat(advResultHtml());
  }

  /* 滚到对话最底部（2026-12-12 修正滚动目标）。
     ## 之前的 bug
     这里滚的是 `#adv-thread` —— 但它**没有 overflow**，
     真正的滚动容器是外层的 `#advisor-scroll`。
     对不滚动的元素设 `scrollTop` 等于什么都没做。

     实证：`总滚动高度 - 当前 - 可视` 永远不变，所以
     「输入时自动下滑」从来没生效过，只能手动滚。

     ## 现在
     滚 `#advisor-scroll`（`overflow-y: auto` 的那个）。 */
  /* 「回到底部」按钮（2026-12-12 用户要求）。
     ## 用户的原话
     > 看看是否可以增加一个按钮（或者向下的按钮），让它显示到最新，
     > 然后自动恢复、自动刷新、自动滚动

     ## 行为
     · 用户往上翻看过历史（`ADVISOR_PIN` 为 false）且**不在底部**时显示
     · 点击 → 滚到底 + `ADVISOR_PIN = true`（恢复自动跟随）+ 隐藏
     · 已经在底部时不显示（没有意义）

     ## 为什么用 fixed 定位
     它要始终停在可视区右下角，不能跟着内容滚走。 */
  function updateJumpButton() {
    const btn = $("adv-jump");
    const sc = _advScroller();
    if (!btn || !sc) return;
    const gap = sc.scrollHeight - sc.scrollTop - sc.clientHeight;
    /* 离底部超过一屏的 1/4 才显示 —— 差几像素时不该冒出来打扰阅读。 */
    const show = gap > Math.max(120, sc.clientHeight * 0.25);
    btn.hidden = !show;
  }

  function advJumpToLatest() {
    ADVISOR_PIN = true;        // 恢复自动跟随
    scrollChatToEnd(true);
    updateJumpButton();
  }

  function _advScroller() {
    return $("advisor-scroll") || $("adv-thread");
  }

  function scrollChatToEnd(smooth) {
    const sc = _advScroller();
    if (!sc) return;
    /* 直接赋值而不是 `scrollTo({behavior:"smooth"})`（2026-12-12）。
       ## 为什么
       `smooth` 依赖合成器的动画帧。某些环境（无头浏览器、低电量模式、
       减少动效设置）下它**不执行**，滚动位置停在原地 ——
       用户点「回到最新」后什么都没发生。
       实测：探针里 `scrollTo({behavior:"smooth"})` 后 `scrollTop` 仍是 0。
       ## 现在
       先直接跳到底（一定生效），再补一次下一帧。
       `smooth` 参数保留只为兼容调用方，不再使用平滑动画。 */
    try { sc.scrollTop = sc.scrollHeight; } catch (e) { /* 忽略 */ }
    requestAnimationFrame(() => {
      try { sc.scrollTop = sc.scrollHeight; } catch (e) { /* 忽略 */ }
    });
  }

  function renderAdviseCard(d) {
    const isAi = d.source === "ai";
    const badge = isAi
      ? `<span class="tag ok">AI</span>`
      : `<span class="tag warn" title="${escapeHtml(d.reason || "")}" data-i18n="adv.rules">规则版</span>`;
    const summary = d.summary
      ? `<div class="adv-card-sum">${escapeHtml(d.summary)}</div>`
      : (d.reason ? `<div class="hint">${escapeHtml(d.reason)}</div>` : "");
    const items = (d.recommendations || []).map((r) => {
      const pr = r.priority === "high" ? "high" : r.priority === "mid" ? "mid" : "low";
      /* 「安装」按钮只对**可执行**的包名显示。
         ## 判据
         包名形如 `owner/repo@skill`（含 `/` 且不含中文 / 空括号）。
         `（无需新增）` 这类占位不是包名，不给按钮 —— 给了会让人误以为
         点一下就能「不装东西」。
         ## 为什么先确认再装
         安装是写操作（拉仓库、写统一库、改客户端链接），且来源是第三方。
         与市场页的 confirmMarketInstall 保持同一套确认语义。 */
      const pkg = String(r.package || "");
      const installable = /^[\w.-]+\/[\w.-]+@[\w.-]+$/.test(pkg);
      const btn = installable
        ? `<button class="btn-soft sm" data-action="adv-install"
             data-pkg="${escapeHtml(pkg)}" data-i18n="btn.install">安装</button>`
        : "";
      return `<div class="adv-item">
        <span class="adv-pri ${pr}">${pr === "high" ? "高" : pr === "mid" ? "中" : "低"}</span>
        <div class="adv-item-b">
          <div class="adv-item-h"><b>${escapeHtml(pkg)}</b><span class="adv-dom-l">${escapeHtml(r.domain || "")}</span></div>
          <div class="adv-item-w">${escapeHtml(r.why || "")}</div>
        </div>
        <div class="adv-item-op">${btn}</div>
      </div>`;
    }).join("");
    const gaps = (d.gaps || []).length
      ? `<div class="adv-gaps"><span class="adv-gaps-l" data-i18n="adv.gaps">仍空缺</span>${(d.gaps || []).map((g) => `<span class="adv-gap">${escapeHtml(g)}</span>`).join("")}</div>`
      : "";
    /* AI 返回非 JSON 时 d.text 有内容 —— 原样展示，不丢结果。
       这比显示「解析失败」有用：用户至少能看到 AI 说了什么。 */
    const raw = d.text
      ? `<pre class="adv-raw">${escapeHtml(d.text)}</pre>`
      : "";
    /* 结果 = 流里的一个节点。卡片内是结论，卡片底部是「下一步」快捷操作。
       §4.4：卡片只在传达层级时用 —— 这里确实是一个完整结论，值得边框。 */
    const cnt = (d.recommendations || []).length;
    const installable = (d.recommendations || [])
      .map((r) => String(r.package || ""))
      .filter((pk) => /^[\w.-]+\/[\w.-]+@[\w.-]+$/.test(pk));
    const next = installable.length
      ? `<div class="adv-next">
           <span class="adv-next-l" data-i18n="adv.nextStep">下一步</span>
           <button class="btn-soft sm" data-action="adv-install-all"
                   data-pkgs="${escapeHtml(installable.join(","))}"
                   data-i18n="btn.installAll">全部安装</button>
           <button class="btn-soft sm" data-action="adv-copy-list"
                   data-i18n="btn.copyList">复制清单</button>
         </div>`
      : "";
    return `<div class="adv-node done">
      <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="t">${escapeHtml(d._at ? String(d._at).slice(11, 16) : advNow())}</span>
        <span class="what" data-i18n="adv.nodeAdvise">推荐结果</span></div>
      
      <div class="adv-card">
        <div class="adv-card-h">
          <h3 data-i18n="adv.adviseTitle">该装什么</h3>
          ${badge}
          <span class="adv-badge">${cnt}</span>
        </div>
        ${summary}${items ? `<div class="adv-list">${items}</div>` : ""}${gaps}${raw}${next}
      </div>
    </div>`;
  }

  /* 整理结果卡。risk 用颜色区分：high 红 / mid 黄 / low 灰。 */
  function renderOrganizeCard(d) {
    const isAi = d.source === "ai";
    const badge = isAi
      ? `<span class="tag ok">AI</span>`
      : `<span class="tag warn" title="${escapeHtml(d.reason || "")}" data-i18n="adv.rules">规则版</span>`;
    const summary = d.summary
      ? `<div class="adv-card-sum">${escapeHtml(d.summary)}</div>`
      : (d.reason ? `<div class="hint">${escapeHtml(d.reason)}</div>` : "");
    const typeLabel = { redundant: "冗余", outdated: "过时", overlap: "重叠" };
    const items = (d.findings || []).map((f) => {
      const risk = f.risk === "high" ? "high" : f.risk === "mid" ? "mid" : "low";
      const sk = (f.skills || []).join("、");
      /* 整理条目的操作按钮（2026-12-06）。
         ## 为什么「过时」给升级、「冗余」只给定位
         · 过时 → 有明确动作（升级到上游最新），可以直接做
         · 冗余 → 删不删取决于用户判断（可能是有意保留的两条路径），
           工具只帮定位到技能页，不代删。**代删是危险的**：
           AI 判断的「冗余」可能是误判，删了没法自动恢复。
         ## 为什么过时只取第一个技能名
         一条 finding 可能列多个技能，但升级是逐个执行的。
         给第一个 + 提示「共 N 个」，避免一次点出 N 个安装进程。 */
      const skills = f.skills || [];
      const first = String(skills[0] || "");
      let opBtn = "";
      if (f.type === "outdated" && skills.length) {
        const one = /^[\w.-]+$/.test(first) ? first : "";
        if (one) {
          opBtn = `<button class="btn-soft sm" data-action="adv-upgrade"
                     data-name="${escapeHtml(one)}" data-i18n="btn.upgradeOne">升级</button>`;
        }
      } else if (skills.length) {
        const one = /^[\w.-]+$/.test(first) ? first : "";
        if (one) {
          opBtn = `<button class="ghost sm" data-action="adv-locate"
                     data-name="${escapeHtml(one)}" data-i18n="btn.locate">定位</button>`;
        }
      }
      return `<div class="adv-item">
        <span class="adv-kind k-${escapeHtml(f.type || "redundant")}">${escapeHtml(typeLabel[f.type] || f.type || "")}</span>
        <div class="adv-item-b">
          <div class="adv-item-h"><b class="mono">${escapeHtml(sk)}</b><span class="adv-risk r-${risk}">${risk === "high" ? "高风险" : risk === "mid" ? "中风险" : "低风险"}</span></div>
          <div class="adv-item-w">${escapeHtml(f.action || "")}</div>
          ${f.why ? `<div class="adv-item-y">${escapeHtml(f.why)}</div>` : ""}
        </div>
        <div class="adv-item-op">${opBtn}</div>
      </div>`;
    }).join("");
    const healthy = (d.healthy || []).length
      ? `<div class="adv-healthy"><span class="adv-gaps-l" data-i18n="adv.healthy">健康</span>${(d.healthy || []).map((h) => `<span class="adv-gap ok">${escapeHtml(h)}</span>`).join("")}</div>`
      : "";
    const raw = d.text ? `<pre class="adv-raw">${escapeHtml(d.text)}</pre>` : "";
    const cnt = (d.findings || []).length;
    const outdated = (d.findings || [])
      .filter((f) => f.type === "outdated")
      .flatMap((f) => (f.skills || []).filter((s) => /^[\w.-]+$/.test(String(s))))
      .slice(0, 1);
    const next = outdated.length
      ? `<div class="adv-next">
           <span class="adv-next-l" data-i18n="adv.nextStep">下一步</span>
           <button class="btn-soft sm" data-action="adv-upgrade"
                   data-name="${escapeHtml(outdated[0])}"
                   data-i18n="btn.upgradeAllOld">升级过时项</button>
           <button class="btn-soft sm" data-action="adv-copy-list"
                   data-i18n="btn.copyList">复制清单</button>
         </div>`
      : "";
    /* 时间显示结果**真实完成时刻**（2026-12-10 修正）。
       ## 上一版的问题
       这里写的是 `${advNow()}` —— 渲染那一刻的当前时间。
       于是用户滚回历史看时，每张卡片都显示「现在」，
       看起来像是刚刚又跑了一次；也导致无法判断结果属于哪一轮。

       现在优先用 `d._at`（`advisorRun` 完成时打的时间戳），
       没有才退回当前时间（旧数据 / 从别处注入）。 */
    const _atTxt = d._at
      ? String(d._at).slice(11, 16)     /* ISO 里取 HH:MM */
      : advNow();
    return `<div class="adv-node done">
      <div class="adv-node-h">
          <span class="dot" aria-hidden="true"></span><span class="t">${escapeHtml(_atTxt)}</span>
        <span class="what" data-i18n="adv.nodeOrganize">整理结果</span></div>
      
      <div class="adv-card">
        <div class="adv-card-h">
          <h3 data-i18n="adv.organizeTitle">现有怎么剪</h3>
          ${badge}
          <span class="adv-badge">${cnt}</span>
        </div>
        ${summary}${items ? `<div class="adv-list">${items}</div>` : ""}${healthy}${raw}${next}
      </div>
    </div>`;
  }

  /* 批量安装（2026-12-07 新增：结果卡片底部的「全部安装」）。
     ## 为什么先逐个 dry-run
     与单个安装同一条安全链：dry-run 验证包名合法并拿到真实 argv。
     批量场景更重要 —— 一次性装 3 个，其中 1 个包名拼错时，
     不该等到执行到它才发现（那时前 2 个已经写入统一库）。
     先全部验证通过，再一次性确认，然后才写。
     ## 为什么串行执行
     每条都要拉仓库、写统一库、改客户端链接。并行会争抢统一库写锁，
     还可能因同目录重名互相覆盖。
     ## 为什么单个失败不中断
     验证通过但上游 404 这类运行期问题不该连坐其余。
     最后汇总成功/失败，用户可去技能库核对。 */
  async function advisorInstallAll(pkgsRaw) {
    const pkgs = String(pkgsRaw || "").split(",").filter(Boolean);
    if (!pkgs.length) return;

    /* 第一步：逐个 dry-run，全部通过才继续 */
    const plans = [];
    const bad = [];
    for (const pkg of pkgs) {
      try {
        const res = await runCli(["--market-install", pkg, "--yes", "--dry-run",
                                  "--format", "json"]);
        let plan = null;
        try { plan = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { plan = null; }
        if (!plan || plan.ok === false) {
          bad.push({ pkg, why: (plan && plan.reason) || (res && cliErrDetail(res)) || t("msg.failed") });
        } else {
          plans.push({ pkg, argv: (plan.argv || []).join(" ") });
        }
      } catch (e) {
        bad.push({ pkg, why: String((e && e.message) || e) });
      }
    }
    if (!plans.length) {
      modalNotice("err", t("adv.installFailTitle"),
                  bad.map((b) => `${b.pkg}：${b.why}`).join("\n"));
      return;
    }
    const ok = await confirmModal(
      t("adv.installAllTitle"),
      t("adv.installAllBody", {
        n: plans.length,
        list: plans.map((p) => `· ${p.pkg}`).join("\n"),
        bad: bad.length ? `\n\n${t("adv.installAllSkip", { n: bad.length })}` : "",
      }),
      false, t("btn.installAll"));
    if (!ok) return;

    /* 第二步：串行执行 */
    let done = 0, fail = bad.length;
    for (const item of plans) {
      try {
        const res = await runCli(["--market-install", item.pkg, "--yes", "--format", "json"],
                                 t("adv.installing", { pkg: item.pkg }));
        let payload = null;
        try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
        if (res && res.code === 0 && payload && payload.ok !== false) done++;
        else fail++;
      } catch (e) { fail++; }
    }
    modalNotice(fail ? "warn" : "ok",
      fail ? t("adv.installPartialTitle") : t("adv.installDoneTitle"),
      t("adv.installAllResult", { ok: done, fail }));
    advisorLoadInventory();
  }

  /* 读取现状（纯本地，1 秒内）。 */
  async function advisorLoadInventory() {
    const box = $("advisor-body");
    if (box) box.innerHTML = `<div class="settings-card"><div class="hint" data-i18n="adv.reading">正在读取本机安装…</div></div>`;
    const res = await runCli(["--ai-inventory", "--format", "json"]);
    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    if (!payload || !payload.inventory) {
      if (box) box.innerHTML = `<div class="settings-card"><div class="hint ai-err" data-i18n="adv.readFail">读取失败</div></div>`;
      try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
      return;
    }
    /* 全 0 时必须报错，不能静默显示 0（2026-12-09 用户反馈）。
       ## 用户的话
       > 但是如果访问不通，应该有明确提示，而不是返回 0

       实测根因：`_collect_inventory()` 把 AI 接入配置当成主配置传进
       `build_management_snapshot`，于是技能/端点/客户端全是 0 ——
       界面老老实实显示了 0，用户以为「我什么都没装」。
       ## 现在
       检测「显然不可能正常」的组合（技能 0 且客户端 0），
       直接把 CLI 报的错误或一句可诊断的话显示出来。 */
    const inv0 = payload.inventory || {};
    const empty =
      !(Number(inv0.skill_count) || 0) &&
      !((inv0.clients || []).length) &&
      !((inv0.mcp_endpoints || []).length);
    if (empty) {
      const errs = inv0._errors || [];
      const why = errs.length
        ? errs.join("；")
        : "读取到 0 个技能 / 0 个客户端 / 0 个 MCP 端点，这通常说明配置读错了位置。";
      if (box) {
        box.innerHTML = `<div class="settings-card">
          <h4 data-i18n="adv.readFailTitle">读取失败</h4>
          <div class="hint ai-err">${escapeHtml(why)}</div>
          <div class="hint" style="margin-top:var(--gap-3)">
            可先到「设置 → 诊断」跑一次，看「本机探测」那一行报什么。
          </div>
        </div>`;
      }
      try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
      return;
    }
    ADVISOR_INV = payload.inventory;
    renderAdvisor();
  }

  /* 跑一次 AI 分析。kind = "advise" | "organize"。
     ## 为什么显示已用秒数
     AI 要 30-60 秒。只放转圈会让用户以为卡死；数字在动就是活的。 */
  /* 分析任务串行化（2026-12-10）。
     ## 为什么需要
     发送锁提前释放后，用户可以在上一次分析还在跑时再发一条消息 ——
     那是期望行为。但两次分析**不该并行**：模型调用要花钱，
     且后完成的那份会覆盖先完成的，前一份白跑。

     ## 怎么做
     一个模块级 promise 链：新任务接在 `ADVISOR_RUN_CHAIN` 后面。
     只保留最后一次排队（`_pendingKind`），连点不会堆长队。 */
  let ADVISOR_RUN_CHAIN = Promise.resolve();
  let _pendingKind = null;

  async function advisorRun(kind) {
    /* 已有任务在跑：记下这次想要什么，等前面结束再说。 */
    if (ADVISOR_RUN && ADVISOR_RUN.busy) {
      _pendingKind = kind;
      try { await ADVISOR_RUN_CHAIN; } catch (e) { /* 前一个失败不影响这个 */ }
      if (_pendingKind !== kind) return;   /* 被更晚的请求取代了 */
      _pendingKind = null;
    }
    const job = advisorRunOnce(kind);
    ADVISOR_RUN_CHAIN = job.catch(() => {});
    return job;
  }

  async function advisorRunOnce(kind) {
    if (!ADVISOR_INV) { await advisorLoadInventory(); }
    /* 加载态 = 流里的「AI 正在分析」节点（2026-12-07）。
       不用独立卡片：它本来就是时间线上的一步，放在流里才连贯。
       秒数在动 = 活的，否则用户会以为卡死。 */
    ADVISOR_RUN = ADVISOR_RUN || {};
    ADVISOR_RUN.busy = true;
    /* 不删旧结果（2026-12-10 第二次修正）。
       ## 上一版的 bug
       ```js
       if (kind === "advise") delete ADVISOR_RUN.advise;
       else delete ADVISOR_RUN.organize;
       ```
       分析一开跑就把旧结果删掉，而新结果要 40-60 秒后才写入。
       这期间界面上那张卡片凭空消失；等新结果落地，它带着**新的 `_at`**
       出现在最新一轮之后 —— 用户看到的就是「上一轮的结论跑到中间去了」。

       ## 现在
       旧结果保留在原位，直到新结果写入才被替换（覆盖同一个 key）。
       界面上另有一行「AI 正在分析 + 秒数」表示正在刷新，
       用户不会误以为旧结果仍是最新的。 */
    renderAdvisor();
    const t0 = Date.now();
    ADVISOR_TIMER = setInterval(() => {
      const el = $("adv-elapsed");
      if (el) el.textContent = String(Math.round((Date.now() - t0) / 1000));
    }, 1000);

    const flag = kind === "advise" ? "--ai-advise" : "--ai-organize";
    /* 把现状摘要一起传给后端（2026-12-09）。
       ## 为什么必须传
       不传时后端要自己 `_collect_inventory()` —— 而在打包环境里那次
       采集走子进程，慢且容易拿不到数据，结果模型看到「清单未读取」，
       只能回一句「等我跑完」然后什么都不跑。
       前端已经有 `ADVISOR_INV`，直接给过去最快也最准。 */
    const runArgs = [flag, "--format", "json"];
    if (ADVISOR_INV) runArgs.push("--ai-inv-json", JSON.stringify(ADVISOR_INV));

    /* 分析也起流式轮询（2026-12-10）。
       它只发阶段事件（`{"k":"stage"}`），由 `advStreamPaint` 渲染到
       `#adv-steps`（时间线上「AI 正在分析」那个折叠块里）。
       这样 40-60 秒的等待里用户能看到「正在让模型整理」而不是空转。 */
    const runStream = advStreamStart();
    const pollRun = () => {
      if (!runStream || runStream.done) return;
      advStreamPoll(runStream);
      requestAnimationFrame(pollRun);
    };
    requestAnimationFrame(pollRun);

    let res = null, runErr = "";
    try {
      res = await runCli(runArgs);
    } catch (e) {
      runErr = String((e && e.message) || e);
    } finally {
      advStreamPoll(runStream);
    }
    clearInterval(ADVISOR_TIMER); ADVISOR_TIMER = null;
    if (ADVISOR_RUN) ADVISOR_RUN.busy = false;

    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    ADVISOR_RUN = ADVISOR_RUN || {};
    if (payload && payload.ok !== false) {
      /* 打时间戳（2026-12-10 用户反馈）。
         ## 为什么需要
         结果原本永远挂在「对话历史末尾」，于是用户发下一条消息后，
         上一轮的结论跑到了新消息**下面** —— 时间线错乱。
         有了 `_at` 就能算出它属于哪一轮，插在那一轮之后。 */
      payload._at = advNowIso();
      ADVISOR_RUN[kind] = payload;
      /* 同时落盘（2026-12-11）。
         ## 为什么要写进历史
         `ADVISOR_RUN` 是内存变量，重启就丢 —— 用户分析完关掉 App
         再打开，结论没了。而对话文字还在，两者不一致。
         现在把结果挂到**最后一条 assistant** 上（`advice` / `organize`
         字段），与工具结果同一个机制：时间线是唯一数据源。 */
      advAttachToLastTurn(kind === "advise" ? "advice" : "organize",
                          { _at: payload._at, ok: true, source: payload.source,
                            summary: payload.summary,
                            findings: payload.findings || [],
                            recommendations: payload.recommendations || [] });
    } else {
      /* 失败时把**真实原因**放进去（2026-12-09）。
         ## 上一版的问题
         只填一句泛泛的「失败」，界面上看起来像「分析跑完了但没内容」，
         用户以为 AI 答到一半停了 —— 实际是命令没跑成。
         现在把 CLI 的 stderr / reason / 退出码都带上，能直接看出问题。 */
      const detail = runErr
        || (payload && payload.reason)
        || (res && res.code !== 0 ? cliErrDetail(res) : "")
        || (res && String(res.stderr || "").trim().slice(0, 300))
        || t("msg.failed");
      ADVISOR_RUN[kind] = {
        ok: false, source: "rules", reason: detail,
        recommendations: [], findings: [],
        _at: advNowIso(),
      };
      advAttachToLastTurn(kind === "advise" ? "advice" : "organize",
                          { _at: ADVISOR_RUN[kind]._at, ok: false, reason: detail });
    }
    renderAdvisor();
  }

  async function advisorInstall(pkg) {
    if (!pkg) return;
    /* dry-run 先跑 —— 一方面验证包名合法，一方面拿到真实 argv 给用户看。
       （2026-12-06 修 --market-install 的 dry-run bug 后，这一步才算真预览。） */
    const res = await runCli(["--market-install", pkg, "--yes", "--dry-run",
                              "--format", "json"]);
    let plan = null;
    try { plan = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { plan = null; }
    if (!plan || plan.ok === false) {
      modalNotice("err", t("adv.installFailTitle"),
                  (plan && plan.reason) || (res && cliErrDetail(res)) || t("msg.failed"));
      return;
    }
    const argv = (plan.argv || []).join(" ");
    const ok = await confirmModal(
      t("adv.installTitle"),
      t("adv.installBody", { pkg, cmd: "npx skills " + argv }),
      false, t("btn.install"));
    if (!ok) return;

    await runTaskModal(t("adv.installing", { pkg }), async () => {
      const r = await runCli(["--market-install", pkg, "--yes", "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { payload = null; }
      if (payload && payload.ok) {
        return { ok: true, message: t("adv.installed", { pkg }),
                 detail: (payload.verify && (payload.verify.present || []).length)
                   ? t("adv.installedDetail", { n: payload.verify.present.length })
                   : "" };
      }
      return { ok: false, message: (payload && payload.reason) || t("msg.failed"),
               detail: (payload && payload.stderr ? String(payload.stderr).slice(0, 200) : "") };
    }, async () => {
      /* 装完刷新现状 —— 否则概览里的技能数还是旧的，用户会以为没装上。 */
      await advisorLoadInventory();
    });
  }

  async function advisorUpgrade(name) {
    if (!name) return;
    const ok = await confirmModal(t("adv.upgradeTitle"),
                                  t("adv.upgradeBody", { name }), false, t("btn.upgradeOne"));
    if (!ok) return;
    await runTaskModal(t("adv.upgrading", { name }), async () => {
      const r = await runCli(["--market-upgrade", name, "--yes", "--format", "json"]);
      let payload = null;
      try { payload = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { payload = null; }
      if (payload && payload.ok) return { ok: true, message: t("adv.upgraded", { name }) };
      return { ok: false, message: (payload && payload.reason) || t("msg.failed"),
               detail: (payload && payload.stderr ? String(payload.stderr).slice(0, 200) : "") };
    }, async () => { await advisorLoadInventory(); });
  }

  /* 定位：跳到 Skills 页并把搜索框填成该技能名。
     ## 为什么不直接删
     AI 判断的「冗余」可能是误判（两条路径可能都有意保留）。
     代删无法自动恢复，所以只帮用户定位，删不删由人决定。 */
  function advisorLocate(name) {
    if (!name) return;
    switchPage("skills");
    const box = $("skill-filter");
    if (box) {
      box.value = name;
      box.dispatchEvent(new Event("input", { bubbles: true }));
      box.focus();
    }
  }

  async function advisorLoadPrefs() {
    /* 读 AI 配置 + 对话历史（2026-12-11 性能重做）。
       ## 用户反馈
       > 这个读取历史对话为什么这么慢？

       ## 实测：每条命令 5.6-7 秒
       PyInstaller onefile 每次调用都要把 9.4MB 解包到临时目录 ——
       这是**每次**的成本，不是首次。所以：

       ```js
       await runCli(["--ai-status"])   // 5.6s
       await runCli(["--ai-prefs"])    // 5.6s
       //                                  11.2s  ← 串行累加
       ```

       ## 现在：并发
       两个命令互不依赖，`Promise.all` 并行发。冷启动仍是 ~6s
       （CLI 解包不可避免），但不会翻倍。

       ## 为什么历史必须先到
       `--ai-prefs` 决定时间线内容，是首屏的主体；
       `--ai-status` 只是输入区右下角的模型名。
       所以历史到了就先渲染，模型名可以稍后再补 ——
       不让次要信息拖住主内容。 */
    const withLimit = (p, ms) => Promise.race([
      p, new Promise((r) => setTimeout(() => r(null), ms)),
    ]);

    const prefsP = withLimit(runCli(["--ai-prefs", "--format", "json"]), 20000)
      .then((res) => (res ? JSON.parse(stripAnsi((res && res.stdout) || "{}")) : null))
      .catch(() => null);

    const aiP = withLimit(runCli(["--ai-status", "--format", "json"]), 20000)
      .then((res) => (res ? JSON.parse(stripAnsi((res && res.stdout) || "{}")) : null))
      .catch(() => null);

    /* ① 历史先到先渲染 —— 这是用户真正要看的 */
    const payload = await prefsP;
    ADVISOR_PREFS = payload || { exclude: [], include: [], history: [], history_count: 0 };
    ADVISOR_LOADED = true;
    try { renderAdvisor(); } catch (e) { /* 渲染失败不影响后续 */ }

    /* ② 模型名后到就补一次（不阻塞首屏） */
    const ai = await aiP;
    ADVISOR_AI = ai;
    try { renderAdvisor(); } catch (e) { /* 同上 */ }
  }

  /* 发送一条反馈 → 抽成偏好 → 自动重跑上次的分析。
     ## 为什么自动重跑
     用户说「不做 PPT」的目的是让建议变化。只记录不重算，界面上还是旧建议，
     等于没生效。所以这里：落库后立刻用同一种分析重跑（之前跑过哪种就跑哪种）。
     ## 之前没跑过任何分析时
     只落偏好 + 重绘对话区，不强行触发 AI（用户可能只是先声明约束）。 */
  async function advisorSendFeedback() {
    /* 防重复提交（2026-12-07 第十六次修正）。
       ## 为什么需要
       实测发现 prefs.history 里出现两条完全相同的用户消息 ——
       用户按了两次 Enter（或连点按钮），两次都完整执行了一遍：
       两次乐观渲染、两次 AI 调用、两条历史。
       ## 现在
       用一个模块级标志挡住并发调用。第一次还在等 AI 时，
       第二次直接返回，不重复渲染也不重复计费。 */
    /* 提交中：不能静默吞掉（2026-12-11 第二次修正）。
       ## 用户反馈
       > 我刚发送的新信息又被吞了

       ## 上一版的问题
       `if (ADVISOR_SENDING) return;` —— 什么都不做就返回。
       更要命的是：只要有一次发送**异常退出**（`runCli` 抛错、
       或中途 throw），`ADVISOR_SENDING` 就永远是 true，
       **之后所有发送都被静默吞掉**，用户只能重开 App。

       ## 现在
       ① 卡住超过 3 分钟自动解锁（正常一次最多 100 秒）
       ② 真的在提交中时给出可见提示，而不是无声无息 */
    const _now = Date.now();
    if (ADVISOR_SENDING) {
      const _elapsed = _now - (ADVISOR_SENDING_AT || 0);
      if (_elapsed < 180000) {
        advStep(t("adv.stillSending"));
        return;
      }
      /* 超过 3 分钟：判定上一次已失联，强制解锁继续。 */
      ADVISOR_SENDING = false;
    }
    const inp = $("adv-feedback");
    const text = ((inp || {}).value || "").trim();
    if (!text) return;
    ADVISOR_SENDING = true;
    ADVISOR_SENDING_AT = _now;
    /* 用户主动发消息 = 想看新内容，恢复自动跟随（2026-12-09）。
       否则他之前滚上去看过历史，新回复就会在看不见的地方出现。 */
    ADVISOR_PIN = true;

    /* 整段包进 try/finally（2026-12-11）。
       ## 为什么必须兜底
       此前 `ADVISOR_SENDING = false` 只在「成功」与「payload 失败」
       两个正常分支里复位。任何一处 throw（`runCli` 抛错、
       `formatChatText` 遇到意外输入、`renderToolRuns` 出错…）
       都会让锁永远停在 true ——
       之后每次发送都被入口静默吞掉，用户只能重开 App。
       ## 现在的行为
       无论成功、失败、还是抛异常，锁一定复位。
       异常本身记进 console，并在界面上给出可见错误。 */
    try {
      /* 用户主动发消息 = 想看新内容，恢复自动跟随（2026-12-09）。
         否则他之前滚上去看过历史，新回复就会在看不见的地方出现。 */
      ADVISOR_PIN = true;

      /* 乐观渲染：用户气泡 + 思考占位。等 AI 的 5-20 秒里输入框已清空，
         不先画点东西用户会以为消息丢了。 */
      const th = $("adv-thread");
      const emptyEl = th && th.querySelector(".adv-thread-empty");
      if (emptyEl) emptyEl.remove();
      if (th) {
        /* 乐观渲染（2026-12-07 按新结构）。
           用户行 + AI 的「信息流」占位：把「做了什么」逐步列出，
           与思考过程不同 —— 信息流是工具/步骤，思考是模型内部推理。 */
        /* 流式占位（2026-12-10）。三块：
           · `adv-stream-reason` —— 思考过程，逐字长出来
           · `adv-stream-content` —— 正文，逐字长出来
           · `adv-stream-count` —— 已接收字符数（让用户看到「在动」）
           一次性返回时这里不显示（见 advAfterResult）。 */
        th.insertAdjacentHTML("beforeend",
          `<div class="adv-turn me"><div class="bubble">${formatChatText(text)}</div></div>` +
          `<div class="adv-turn ai" id="adv-thinking">
             <details class="adv-think" id="adv-stream-think" open>
               <summary><span class="adv-think-dot"></span>${escapeHtml(t("adv.thinking"))}` +
               `<span class="adv-think-n" id="adv-stream-count">0</span></summary>
               <div id="adv-stream-reason"></div>
             </details>
             <div class="bubble" id="adv-stream-content">
               <span class="adv-stream-wait">正在生成…</span>
             </div>
           </div>`);
        scrollChatToEnd(true);
      }
      advStep(t("adv.stepSend"));
      if (inp) { inp.value = ""; inp.style.height = "auto"; }
      /* 图片已随本条发走，清空预览（失败时下面会还原）。 */
      const sentImages = ADVISOR_IMAGES.slice();
      ADVISOR_IMAGES = [];
      renderAdvAttach();

      /* 带当前现状摘要 —— AI 才能引用真实数据回答 */
      /* 现状摘要要传给 AI（2026-12-08 第十七次修正）。
         ## 上一版的致命问题
         旧实现把 160 个技能的 JSON（实测 53990 字符）切成前四千字符，成了非法 JSON，
         后端 `json.loads` 失败 → 模型拿到的清单是空的 →
         它连续 4 轮回复「我拿不到你的技能清单」，让用户自己去点按钮。

         这正是用户质问「你为什么没有读取自己所有信息的能力」的真实原因。

         ## 现在
         不截断 —— 完整传给后端，由 `core/ai_advisor._inventory_context`
         做有预算的压缩（按领域分组、focus 领域完整列出）。
         CLI 参数走 argv，几十 KB 完全在系统限制内（实测 macOS ARG_MAX 1MB）。 */
      const invArg = ADVISOR_INV ? JSON.stringify(ADVISOR_INV) : "";
      const args = ["--ai-feedback", text, "--format", "json"];
      if (invArg) args.push("--ai-inv-json", invArg);
      /* 图片一起发（2026-12-09）。已在后端验证该端点真的读图
         （`prompt_tokens_details.image_tokens` = 184 非 0）。 */
      if (ADVISOR_IMAGES.length) {
        args.push("--ai-images", JSON.stringify(ADVISOR_IMAGES.map((x) => x.dataUrl)));
      }
      /* 工具调用（2026-12-10）：用户勾了「允许动手」才传 --ai-tools。
         勾了之后模型能真删/真装，所以这是**用户显式授权**，不是默认行为。 */
      if (ADVISOR_TOOLS) {
        args.push("--ai-tools");
      }
      /* 用户点了确认卡：把那次工具调用回传，后端真执行。 */
      /* 确认参数只用于**这一次**发送（2026-12-11）。
         ## 为什么必须消费掉
         `ADVISOR_PENDING_TOOL` 一旦设上就一直是那个值，若不清空，
         之后每条消息都会重复带 `--ai-confirm-tool` —— 相当于把同一次
         删除/升级反复重放。这里取完就置空。 */
      if (ADVISOR_PENDING_TOOL) {
        args.push("--ai-confirm-tool", JSON.stringify(ADVISOR_PENDING_TOOL));
        ADVISOR_PENDING_TOOL = null;
      }
      advStep(invArg ? t("adv.stepWithCtx") : t("adv.stepNoCtx"));
      advStep(t("adv.stepWait"));
      /* 并发：先起流式轮询，再 await 命令（2026-12-10）。
         ## 顺序不能反
         先 await 再读文件就退化成「等 60 秒 → 一次性显示」，等于没流式。
         ## 为什么这段必须放这里
         上一版用 `const res = await runCli(args);` 做锚点替换，
         而那行在**另一个函数**里也出现过（批量纳入客户端），
         结果流式代码被插到了错误的位置 —— 运行时
         `Can't find variable: stream`（用户截图报的错）。
         现在用带 `advStep` 的三行组合做锚点，全文件唯一。 */
      const stream = advStreamStart();
      const pollStream = () => {
        if (!stream || stream.done) return;
        advStreamPoll(stream);
        requestAnimationFrame(pollStream);
      };
      requestAnimationFrame(pollStream);
      let res = null;
      try {
        res = await runCli(args);
      } finally {
        /* 命令结束再补读一次，收尾可能还有未消费的增量。 */
        advStreamPoll(stream);
      }

      /* 收尾：移除流式占位（2026-12-10）。
         正式消息由 `renderAdvisorChat()` 从历史渲染 —— 它已包含
         reasoning 与 tokens。占位留着就会一条消息显示两遍。 */
      if (stream && !stream.done) {
        /* 命令已返回但流没写完（异常退出）：把已收到的补上，别丢内容。 */
        advStreamPoll(stream);
      }
      const thinking = $("adv-thinking");
      if (thinking) thinking.remove();

      let payload = null;
      try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }

      if (!payload || payload.ok === false) {
        if (th) {
          th.insertAdjacentHTML("beforeend",
            `<div class="adv-turn ai">` +
            `<div class="bubble adv-turn-err">${escapeHtml(t("adv.feedbackFail"))}</div></div>`);
          scrollChatToEnd(true);
        }
        if (inp) inp.value = text;   /* 失败还原，不丢用户输入 */
        ADVISOR_IMAGES = sentImages;  /* 图片也还原 */
        renderAdvAttach();
        ADVISOR_SENDING = false;
        return;
      }

      /* 工具调用结果（2026-12-10）。
         ## 为什么要落 history
         模型这一轮做过什么，必须刷新后还能看到 —— 否则用户无法回溯
         「上次到底删了没有」。所以把 `tool_runs` 附到刚写入的
         assistant 条目后面（后端已写 history，这里补字段）。
         ## 待确认卡
         `pending` 非空说明模型提议了破坏性操作但没执行 ——
         渲染成确认卡，等用户点。 */
      const _runs = payload.tool_runs || [];
      if (_runs.length) {
        const hs = ADVISOR_PREFS && ADVISOR_PREFS.history;
        if (hs && hs.length) {
          /* 只给最后一条 assistant 挂，避免串轮次。 */
          for (let i = hs.length - 1; i >= 0; i--) {
            if (hs[i].role === "assistant") {
              hs[i].tools = _runs.map((x) => ({
                tool: x.tool, args: x.args,
                result: x.result ? {
                  ok: x.result.ok, preview: x.result.preview,
                  summary: x.result.summary,
                  pending: x.result.pending,
                  results: (x.result.results || []).map((r) => ({ ok: r.ok, reason: r.reason })),
                } : null,
              }));
              break;
            }
          }
        }
      }
      ADVISOR_PENDING_TOOL_UI = payload.pending || null;

      ADVISOR_PREFS = payload.prefs || ADVISOR_PREFS;
      renderAdvisorChat(advResultHtml());

      /* 发完消息后自动跑分析（2026-12-07 第十六次修正）。
         ## 用户反馈
         「我下面发送的信息好像没有生效 上面没有更新」
         实测：消息存进了历史（prefs.history），但上方信息流没有变化 ——
         因为当时 `ADVISOR_RUN` 为空（还没跑过分析），
         旧逻辑只调 `renderAdvisor()`，不会触发分析。

         ## 用户的真实意图
         用户在对话里说「帮我检查所有 UI 相关 skills，给建议」，
         期望的是**看到结果**，不是被告知「需要先跑分析」。

         ## 现在
         只要 AI 从这条消息里抽出了约束（exclude / include 非空），就自动跑：
         · 已有分析结果 → 重跑同一类（保持视图不变）
         · 没有 → 默认跑「整理」（用户的诉求多是"该怎么整理/哪些过时"）
         如果只是闲聊（没抽到约束），仍只重渲染，不浪费一次调用。 */
      /* 什么情况下自动跑分析（2026-12-07 第十六次修正）。
         ## 两个触发条件
         1. AI 抽出约束（exclude / include 非空）—— 约束变了，旧结果失效
         2. 用户**表达了分析意图**（含「检查 / 整理 / 建议 / 过时 / 更新」等词）——
            实测用户说「帮我检查所有 UI 相关 skills，给建议，怎么整理，哪些过时了」
            时 AI 只回复「需要先跑一次分析」，但**用户要的是结果**，
            不该让他再手动点一次按钮。
         ## 选哪一类分析
         含「整理 / 过时 / 冗余 / 重叠」→ organize；否则 → advise。
         已有结果时优先沿用上次那一类（保持视图不变）。 */
      /* 消费 AI 的 action（2026-12-08 第十七次修正）。
         ## 优先级
         1. AI 明确要求的 action（它看过清单，比前端关键词更准）
         2. 前端兜底的关键词识别（防止模型漏设 action）
         3. 都没有 → 只重渲染

         ## 为什么以 AI 的为准
         前端的关键词表只能猜；AI 拿到完整清单后，能判断
         「用户要的是整理还是推荐」。实测它会对
         「帮我看看 UI 相关的 skills，哪些过时了」正确给出 organize。 */
      const parsed = payload.parsed || {};
      const got = (parsed.exclude || []).length + (parsed.include || []).length;
      const aiAction = String(parsed.action || "none");

      let runKind = null;
      if (aiAction === "organize" || aiAction === "advise") {
        runKind = aiAction;
      } else if (aiAction === "inventory") {
        /* inventory 不是终点（2026-12-08）。
           ## 为什么读完还要继续分析
           模型对「看看有哪些」会返回 inventory —— 语义上没错，
           但用户点进对话是想看**分析结果**，不是想再看一遍数字摘要。
           所以读完现状后，按用户话里的意图继续跑一类分析：
           含「过时/整理/重叠」→ organize，否则 → advise。 */
        await advisorLoadInventory();
        const wantsOrganize = /过时|整理|冗余|重叠|梳理|盘点/i.test(text);
        runKind = wantsOrganize ? "organize" : "advise";
      } else {
        /* 兜底：只在**明显是请求分析**时才跑（2026-12-13 收紧）。
           ## 用户的原话
           > 你现在推荐的内容，和我最后的输入没有任何关系

           他问的是「是不是因为没有更新的原因」，系统却跑了一遍
           「推荐该装什么」（`advise`），把一张与提问无关的推荐清单
           挂在那条消息下面。

           ## 上一版的问题
           ```js
           /检查|整理|分析|建议|过时|更新|冗余|重叠|梳理|盘点/i.test(text)
           ```
           `更新` / `检查` / `建议` 这些词在日常提问里太常见：
           · 「是不是因为没有**更新**」
           · 「帮我**检查**一下这个链接」
           · 「你有**建议**吗」
           全都会被判成「要跑分析」。

           ## 现在：两条都满足才触发
           ① 含**明确的动作动词**（帮我整理 / 列出过时的 / 给个建议）
           ② 或者 AI 自己抽到了约束（`got`）—— 说明这事需要重算
           宁可少跑一次，也不要在用户问 A 的时候塞一张 B 的清单。
           用户真要分析，会明说「帮我整理一下」。 */
        const _explicitAsk = /(帮我|给我|请你|麻烦).{0,10}(整理|分析|盘点|梳理|检查|评估)|(列出|找出).{0,10}(过时|冗余|重叠|重复)|(哪些|有没有).{0,6}(过时|冗余|重复|重叠)|该装(什么|哪些)|推荐.{0,6}(技能|装)|整理(一下|下)/i.test(text);
        const prefersOrganize = /整理|过时|冗余|重叠|梳理|盘点/i.test(text);
        if (got || _explicitAsk) {
          runKind = (ADVISOR_RUN && ADVISOR_RUN.organize) ? "organize"
                  : (ADVISOR_RUN && ADVISOR_RUN.advise) ? "advise"
                  : (prefersOrganize ? "organize" : "advise");
        }
      }

      /* 发送锁在这里释放（2026-12-09）。
         ## 为什么锁要提前放
         上一版把 `ADVISOR_SENDING = false` 放在整条链路末尾：
         `--ai-feedback`（60-100 秒）→ 分析（40-60 秒）→ 才解锁。
         这 100+ 秒里用户再发消息会被入口直接吞掉，一句提示都没有。
         现在锁只覆盖「这条消息本身在提交中」，消息落库即解锁。
         ## 为什么这样才安全
         锁要防的是「同一句话被提交两次」。消息一旦落库，
         再提交就是新的一条，不构成重复。 */
      ADVISOR_SENDING = false;

      if (runKind) {
        /* 分析在**当前流程里 await**，不是 fire-and-forget（2026-12-10）。
           ## 用户明确要求
           > 这里不应该生成后台任务啊，都应该直接在当前任务中继续进行，
           > 没有授权他使用子任务

           上一版写成 `advisorRun(runKind).catch(...)` 不 await ——
           那是**发起一个游离的后台任务**：函数立刻返回，分析在无人看管
           的情况下自己跑，出错也没人知道。

           现在 await：这是同一条消息处理的下一步，只是不占发送锁。
           界面上仍有「AI 正在分析 + 秒数」节点，用户知道在等什么。 */
        try {
          await advisorRun(runKind);
        } catch (e) {
          /* 分析失败不该让整条链路炸掉，但要留下可诊断的痕迹。 */
          ADVISOR_RUN = ADVISOR_RUN || {};
          ADVISOR_RUN[runKind] = {
            ok: false, source: "rules",
            reason: String((e && e.message) || e),
            recommendations: [], findings: [],
            _at: advNowIso(),   /* 失败结果也要能定位到那一轮 */
          };
          renderAdvisor();
        }
      } else {
        renderAdvisor();
      }
    } catch (e) {
      /* 错误必须**持久可见**（2026-12-11）。
         ## 为什么不能只插一个气泡
         紧接着的 `renderAdvisor()`（在 `advisorRun` 或后续重绘里）
         会重建 `#advisor-chat`，把刚插的错误气泡冲掉 ——
         用户看到的就是「发了没反应」，且没有任何线索。

         ## 现在
         ① 存进 `ADVISOR_LAST_ERROR`（下次渲染时挂到时间线上）
         ② console.error 留档（Safari Web Inspector 可查）
         ③ 同时插气泡（成功渲染时也能立即看到） */
      const msg = String((e && e.stack) || (e && e.message) || e);
      ADVISOR_LAST_ERROR = msg.slice(0, 500);
      try { console.error("[advisor] 发送失败:", e); } catch (_) { /* 忽略 */ }
      const th2 = $("adv-thread");
      if (th2) {
        th2.insertAdjacentHTML("beforeend",
          `<div class="adv-turn ai"><div class="bubble adv-turn-err">` +
          escapeHtml(msg.slice(0, 300)) + `</div></div>`);
      }
      if (inp) inp.value = text;   /* 不丢用户输入 */
    } finally {
      /* 无论哪条路径退出，锁必须复位（这是本轮 bug 的核心）。 */
      ADVISOR_SENDING = false;
      /* 执行中状态也要清（2026-12-12）—— 否则转圈永远不停。 */
      if (ADVISOR_EXECUTING) {
        ADVISOR_EXECUTING = null;
        advExecTimerStop();
        try { renderAdvisor(); } catch (e) { /* 渲染失败不影响收尾 */ }
      }
    }
  }

  /* 容量规格区块（2026-12-08 用户要求：把发现流程集成进设置与切换）。
     ## 为什么需要独立渲染函数
     · 设置页首次加载要显示（数据在 `--ai-status` 的 spec 里）
     · 切换模型后要刷新（走 `--ai-model-spec --ai-spec-for <model>`）
     · 探测完成后要刷新（走 `--ai-probe-model`）
     三处共用同一段 HTML，所以抽成函数。

     ## 规格来源要显示给用户
     「厂商官方 / 已探测 / 名称推断 / 未知」这四种可信度差别很大 ——
     用户看到「名称推断」就知道该去核对文档，看到「厂商官方」就放心。 */
  function aiSpecBlock(d, opts) {
    const o = opts || {};
    const spec = (d && d.spec) || {};
    const ctx = spec.context_window || 0;
    const out = spec.max_output || 0;
    const src = String(spec.source || "");
    const known = !!spec.context_window;

    /* 来源 → (标签文案, 样式) */
    let fromKey = "set.aiSpecFromUnknown";
    let fromCls = "uniq-warn";
    if (/官方|docs/i.test(src)) { fromKey = "set.aiSpecFromBuiltin"; fromCls = "uniq-ok"; }
    else if (/缓存|probed|cached/i.test(src)) { fromKey = "set.aiSpecFromCache"; fromCls = "uniq-ok"; }
    else if (/推断|inferred/i.test(src)) { fromKey = "set.aiSpecFromGuess"; fromCls = "uniq-warn"; }

    const fmt = (n) => n ? n.toLocaleString("en-US") : "?";
    const hint = (src.includes("推断"))
      ? t("set.aiSpecGuessHint")
      : (!known ? t("set.aiSpecUnknownHint") : "");

    return `
      <div class="ai-spec-head">
        <span class="ai-spec-title" data-i18n="set.aiSpec">容量规格</span>
        <span class="ai-spec-from ${fromCls}" data-i18n="${fromKey}">
          ${escapeHtml(t(fromKey))}
        </span>
        <button class="ghost sm" data-action="ai-probe"
                data-i18n="set.aiSpecProbe"
                title="${escapeHtml(known
                  ? t("set.aiSpecProbeKnown")
                  : t("set.aiSpecUnknownHint"))}">探测</button>
        <button class="ghost sm" data-action="ai-refresh-spec"
                data-i18n="set.aiSpecRefresh">刷新</button>
      </div>
      <div class="ai-spec-grid">
        <div class="ai-spec-cell">
          <span class="ai-spec-k" data-i18n="set.aiSpecContext">上下文</span>
          <b class="ai-spec-v mono">${fmt(ctx)}</b>
        </div>
        <div class="ai-spec-cell">
          <span class="ai-spec-k" data-i18n="set.aiSpecOutput">最大输出</span>
          <b class="ai-spec-v mono">${fmt(out)}</b>
        </div>
        <div class="ai-spec-cell">
          <span class="ai-spec-k" data-i18n="set.aiSpecBudget">当前预算</span>
          <b class="ai-spec-v mono">${fmt(spec.output_budget || 0)}</b>
        </div>
      </div>
      ${hint ? `<div class="ai-spec-hint">${escapeHtml(hint)}</div>` : ""}
      <div class="ai-spec-manual">
        <label class="ai-spec-mini">
          <span data-i18n="set.aiSpecContext">上下文</span>
          <input id="ai-ctx-override" type="number" min="0" step="1000"
                 class="mono" value="${o.ctxOverride || ""}"
                 placeholder="${escapeHtml(t("set.aiSpecContextPlaceholder"))}">
        </label>
        <label class="ai-spec-mini">
          <span data-i18n="set.aiSpecOutput">最大输出</span>
          <input id="ai-out-override" type="number" min="0" step="1000"
                 class="mono" value="${o.outOverride || ""}"
                 placeholder="${escapeHtml(t("set.aiSpecOutputPlaceholder"))}">
        </label>
      </div>`;
  }

  /* 刷新规格区块。`model` 为空时用已保存的当前模型。 */
  async function aiRefreshSpec(model) {
    const box = $("ai-spec-box");
    if (!box) return;
    const m = String(model || "").trim() ||
              (($("ai-model") || {}).value || "").trim();
    const args = ["--ai-model-spec", "--format", "json"];
    if (m) args.push("--ai-spec-for", m);
    let payload = null;
    try {
      const res = await runCli(args);
      if (res && res.code === 0) payload = JSON.parse(stripAnsi(res.stdout || "{}"));
    } catch (e) { payload = null; }
    if (!payload) return;
    /* 用户手动填过覆盖值就回显，避免刷新把输入清掉 */
    const ctxInp = $("ai-ctx-override");
    const outInp = $("ai-out-override");
    box.innerHTML = aiSpecBlock(
      { spec: payload.spec || {} },
      { ctxOverride: ctxInp ? ctxInp.value : "",
        outOverride: outInp ? outInp.value : "" }
    );
    try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
  }

  /* 探测当前模型容量（会烧 token，必须用户主动点）。 */
  async function aiProbeSpec() {
    const box = $("ai-spec-box");
    if (!box) return;
    const out = $("ai-test-result");
    if (out) { out.className = "hint"; out.textContent = t("set.aiSpecProbing"); }
    /* 先保存 —— 探测的是「输入框里的模型」，不是旧的已保存值 */
    const saved = await aiSaveConfig(false);
    if (!saved) {
      if (out) { out.className = "hint ai-err"; out.textContent = t("set.aiSaveFail"); }
      return;
    }
    const res = await runCli(["--ai-probe-model", "--format", "json"]);
    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    if (payload && payload.ok) {
      if (out) {
        out.className = "hint ai-ok";
        out.textContent = t("set.aiSpecProbeOk",
          { n: Number((payload.spec || {}).context_window || 0).toLocaleString("en-US") });
      }
      await aiRefreshSpec();
    } else {
      if (out) {
        out.className = "hint ai-err";
        out.textContent = t("set.aiSpecProbeFail",
          { reason: (payload && payload.reason) || t("msg.failed") });
      }
    }
    await loadAiStatus();
  }

  /* ── 诊断执行（2026-12-08）───────────────────────────────────────
     ## 三层容错
     · catchHost：Rust `diagnose_env`（不依赖 Python）
     · catchCli ：CLI `--diagnose`（需要 CLI 能跑）
     · catchUi  ：前端自查（永远能跑）

     任一层抛异常都记成一条 fail，**绝不中断**其余两层 ——
     否则「诊断功能本身坏了」就成了最难查的问题。

     ## 为什么要 catchUi
     真实踩过：模板字符串里一个多余反引号让整张卡片不渲染，
     界面空白但 CLI 完全正常。那种故障只有前端自查能发现。 */
  function _diagItem(level, layer, title, detail, fix) {
    return { level: level, layer: layer, title: title,
             detail: detail || "", fix: fix || "" };
  }

  async function diagCollectHost() {
    const out = [];
    try {
      if (!tauriInvoke) {
        out.push(_diagItem("warn", "R 宿主", "宿主通道",
          "浏览器预览模式，无法调用 Rust 侧", "在桌面 App 中运行"));
        return out;
      }
      const raw = await tauriInvoke("diagnose_env");
      const d = JSON.parse(String(raw || "{}"));
      for (const c of (d.checks || [])) {
        out.push(_diagItem(c.level, c.layer || "R 宿主", c.title, c.detail, c.fix));
      }
    } catch (e) {
      out.push(_diagItem("fail", "R 宿主", "宿主自检失败", String(e),
        "重新安装 App"));
    }
    return out;
  }

  async function diagCollectCli() {
    const out = [];
    try {
      /* 诊断专用超时（2026-12-14）。
         ## 为什么不能沿用 runCli 默认值
         外层 `withTimeout(..., 40000, "P 诊断")` 给这一层 40 秒预算，而 runCli
         默认 30 秒 + 重试 1 次 = 最坏 60.8 秒 —— **必然先撞上 40 秒**，
         于是 IPC 偶发挂住时诊断固定报「超过 40 秒未返回」，看起来像 CLI 卡死。
         实测 `--diagnose` 本身只要 1.42 秒，给它 12 秒 × 3 次足够：
         最坏 12 + 0.8 + 12 + 0.8 + 12 = 37.6 秒，仍在 40 秒预算内。 */
      const res = await runCli(["--diagnose", "--format", "json"], null,
        { timeoutMs: 12000, retries: 2 });
      if (!res) {
        out.push(_diagItem("fail", "P 诊断", "命令行诊断",
          "CLI 未返回结果（未安装或无法执行）",
          "安装 CLI：pipx install skill-mcp-studio；或重装本 App"));
        return out;
      }
      if (res.code !== 0 && !(res.stdout || "").trim()) {
        out.push(_diagItem("fail", "P 诊断", "命令行诊断",
          `退出码 ${res.code}：${(res.stderr || "").slice(0, 200)}`,
          "查看上面的宿主层结论"));
        return out;
      }
      const d = JSON.parse(stripAnsi(res.stdout || "{}"));
      for (const c of (d.checks || [])) {
        out.push(_diagItem(c.level, c.layer || "P 诊断", c.title, c.detail, c.fix));
      }
    } catch (e) {
      out.push(_diagItem("fail", "P 诊断", "命令行诊断",
        "无法解析 CLI 输出：" + String(e), "把这份报告反馈给我们"));
    }
    return out;
  }

  function diagCollectUi() {
    const out = [];
    try {
      /* 关键容器是否齐全 —— 缺一个就会出现「某页空白」。 */
      const need = ["agents-list", "skills-list", "mcp-clients", "dsh-body",
                    "ai-body", "advisor-body", "advisor-chat"];
      const missing = need.filter((id) => !document.getElementById(id));
      if (missing.length) {
        out.push(_diagItem("fail", "W 界面", "页面容器",
          "缺少：" + missing.join("、"),
          "重启 App；若仍缺少，说明前端资源损坏，请重装"));
      } else {
        out.push(_diagItem("ok", "W 界面", "页面容器", "全部就位", ""));
      }

      /* i18n：语言包没加载会让界面变裸键名（真实踩过）。 */
      const nMsg = Object.keys(I18N.messages || {}).length;
      const nBuiltin = Object.keys(I18N_BUILTIN || {}).length;
      if (nMsg > 100) {
        out.push(_diagItem("ok", "W 界面", "语言包",
          `${nMsg} 个键（${I18N.code || "zh"}）`, ""));
      } else if (nBuiltin > 100) {
        out.push(_diagItem("warn", "W 界面", "语言包",
          `完整包未加载（${nMsg} 键），正在用内置兜底（${nBuiltin} 键）`,
          "检查 CLI 是否可用；兜底只覆盖界面骨架"));
      } else {
        out.push(_diagItem("fail", "W 界面", "语言包",
          `仅 ${nMsg} 个键，且内置兜底也没了`,
          "重装 App"));
      }

      /* JS 运行期错误：catch 到的最近几条（如果有埋点）。 */
      const jsErrs = (_JS_ERRORS || []).slice(-3);
      if (jsErrs.length) {
        out.push(_diagItem("warn", "W 界面", "脚本错误",
          jsErrs.join(" | ").slice(0, 300), "把这份报告反馈给我们"));
      }

      /* 页面渲染是否成功（主内容区非空）。 */
      const main = document.querySelector("main");
      const empty = main && main.textContent.trim().length < 20;
      out.push(_diagItem(empty ? "fail" : "ok", "W 界面", "主内容区",
        empty ? "内容为空，可能渲染失败" : "已渲染",
        empty ? "切换一次页面或重启 App" : ""));
    } catch (e) {
      out.push(_diagItem("fail", "W 界面", "界面自查失败", String(e), ""));
    }
    return out;
  }

  /* 给任意 Promise 加超时（2026-12-08）。
     ## 为什么必须加
     内置 CLI 是 PyInstaller onefile，启动要解包，实测 **7 秒**；
     若某个候选二进制损坏或等待 stdin，会无限挂起。
     诊断是「救急」功能，它自己卡住比不诊断更糟 ——
     所以每一层都有硬超时，超时按 fail 记录并继续。 */
  function withTimeout(promise, ms, label) {
    return Promise.race([
      promise,
      new Promise((resolve) => setTimeout(
        () => resolve([_diagItem("fail", label, "超时",
          `超过 ${Math.round(ms / 1000)} 秒未返回`,
          "该项检查卡住了，请把这份报告反馈给我们")]),
        ms)),
    ]);
  }

  async function diagRun() {
    /* 诊断结果容器有两个（2026-12-14）。
       ## 为什么
       诊断从「设置 → 通用」搬到了概览页（用户要求，见那边的注释），
       但设置页那份仍保留 —— 两处都要能点。
       ## 取可见的那个
       设置页的容器在隐藏的 tab 面板里时 `offsetParent` 为 null，
       优先写可见的那个；都在隐藏状态（极少见）就退回设置页那份。 */
    const _boxes = [$("diag-body-overview"), $("diag-body")].filter(Boolean);
    const box = _boxes.find((b) => b.offsetParent !== null) || _boxes[0];
    if (!box) return;

    /* 点了必须有可见反应（2026-12-14 用户反馈）。
       ## 用户的原话
       > 点击开始诊断按钮之后没有任何反应

       ## 真正的原因：结果渲染在**首屏之外**
       概览页上方是 6 张统计卡 + 快捷操作，占满一屏。
       诊断结果插在它们**下面**，用户点完按钮视线还停在右上角，
       页面没有任何变化 —— 看起来就是「没反应」。

       ## 两道修正
       ① 按钮文字立刻变「诊断中…」并禁用（原地反馈，视线不用移）
       ② 结果开始渲染时把它滚进视野（诊断完再滚一次，内容变高了） */
    const _btn = document.querySelector('#page-overview [data-action="diag-run"]');
    const _btnText = _btn ? _btn.textContent : "";
    if (_btn) {
      _btn.disabled = true;
      _btn.textContent = t("diag.running");
    }
    const _restoreBtn = () => {
      if (!_btn) return;
      _btn.disabled = false;
      _btn.textContent = _btnText || t("diag.run");
    };
    const _revealBox = () => {
      try {
        box.scrollIntoView({ block: "nearest", behavior: "smooth" });
      } catch (e) {
        try { box.scrollIntoView(); } catch (e2) { /* 忽略 */ }
      }
    };
    /* 先写「正在诊断…」再滚（2026-12-14）。
       ## 为什么顺序不能反
       `scrollIntoView` 对**高度为 0 的空容器**无效 —— 空 div 在文档流里
       没有位置，浏览器不知道滚到哪。必须先填内容它才有高度。 */
    box.innerHTML = `<div class="diag-running">正在诊断…（内置工具首次启动需数秒）</div>`;
    _revealBox();

    /* 三层并发：任一层慢/挂都不拖住其余 */
    const [host, cli, ui] = await Promise.all([
      withTimeout(
        diagCollectHost().catch((e) => [_diagItem("fail", "R 宿主", "宿主层异常", String(e), "")]),
        30000, "R 宿主"),
      withTimeout(
        diagCollectCli().catch((e) => [_diagItem("fail", "P 诊断", "CLI 层异常", String(e), "")]),
        40000, "P 诊断"),
      withTimeout(
        Promise.resolve().then(diagCollectUi)
          .catch((e) => [_diagItem("fail", "W 界面", "前端层异常", String(e), "")]),
        8000, "W 界面"),
    ]);

    const all = [...host, ...cli, ...ui];
    const nF = all.filter((c) => c.level === "fail").length;
    const nW = all.filter((c) => c.level === "warn").length;
    const verdict = nF ? "fail" : (nW ? "warn" : "ok");
    const summary = nF ? `${nF} 个严重问题，${nW} 个提醒`
                  : (nW ? `没有严重问题，${nW} 个提醒` : "全部正常");

    _DIAG_LAST = { verdict, summary, checks: all, at: new Date().toISOString() };

    /* 用文字标记而不是符号：项目规定界面不用 emoji / 装饰性符号，
       文字在小字号下反而更清楚。 */
    /* 按层级分组渲染（2026-12-08 第二次修正）。
       ## 上一版的问题（用户截图反馈）
       13 项平铺成一个长列表：层级名重复十几次、修复建议跨列飘在下面、
       「错误」「注意」两个字的标记被挤成两行。整屏像日志，不像结论。

       ## 现在
       · 按 `layer` 分组，每组一个小标题 —— 一眼看清「哪一层出问题」
       · 每项两行：第一行「状态点 + 名称 + 实测值」，第二行只在有问题时出现修复建议
       · 状态用**彩色圆点**而非文字（宽度固定 0.5rem，永远不会换行）
       · 问题项排在组内前面 —— 用户先看到要紧的 */
    const marks = { ok: "ok", warn: "warn", fail: "fail" };

    /* 分组：保持原始层序（L1→L5→W），组内 fail 优先。 */
    const order = [];
    const groups = new Map();
    for (const c of all) {
      const k = c.layer || "其它";
      if (!groups.has(k)) { groups.set(k, []); order.push(k); }
      groups.get(k).push(c);
    }
    const rank = { fail: 0, warn: 1, ok: 2 };
    const first = all.find((c) => c.level === "fail") || all.find((c) => c.level === "warn");

    const groupHtml = order.map((k) => {
      const items = groups.get(k).slice()
        .sort((a, b) => (rank[a.level] ?? 9) - (rank[b.level] ?? 9));
      const nBad = items.filter((c) => c.level !== "ok").length;
      return `
        <section class="diag-group">
          <div class="diag-group-h">
            <span class="diag-group-name">${escapeHtml(k)}</span>
            <span class="diag-group-count">${nBad
              ? items.length + " 项 · " + nBad + " 待处理"
              : items.length + " 项全部正常"}</span>
          </div>
          ${items.map((c) => `
            <div class="diag-row diag-${c.level}">
              <span class="diag-dot" aria-hidden="true"></span>
              <span class="diag-name">${escapeHtml(c.title)}</span>
              <span class="diag-val">${escapeHtml(c.detail)}</span>
              ${c.fix ? `<span class="diag-fix">${escapeHtml(c.fix)}</span>` : ""}
            </div>`).join("")}
        </section>`;
    }).join("");

    box.innerHTML = `
      <div class="diag-summary diag-${verdict}">
        <span class="diag-summary-dot" aria-hidden="true"></span>
        <b>${escapeHtml(summary)}</b>
        <span class="diag-time">${new Date().toLocaleTimeString("zh-CN")}</span>
      </div>
      ${first && first.fix ? `<div class="diag-first">
        <span class="diag-first-k">先修</span>
        <span class="diag-first-t">${escapeHtml(first.title)}</span>
        <span class="diag-first-f">${escapeHtml(first.fix)}</span>
      </div>` : ""}
      ${groupHtml}`;
    /* 渲染完再滚一次 + 恢复按钮（2026-12-14）。
       内容比「正在诊断…」高得多，第一次滚动时底部还在视野外。 */
    _revealBox();
    _restoreBtn();
  }

  /* 复制诊断报告：用户求助时把它贴出来即可，比口头描述准确得多。 */
  async function diagCopy() {
    const d = _DIAG_LAST;
    if (!d) { showBanner("info", "请先点「开始诊断」"); return; }
    const lines = [
      `Skill MCP Studio 诊断报告`,
      `时间：${d.at}`,
      `结论：${d.summary}`,
      `版本：${((SNAP || {}).app || {}).full || "?"}`,
      "",
    ];
    for (const c of d.checks) {
      const mark = { ok: "OK  ", warn: "WARN", fail: "FAIL" }[c.level] || "????";
      lines.push(`[${mark}] ${c.layer} / ${c.title}: ${c.detail}`);
      if (c.fix) lines.push(`         修复建议: ${c.fix}`);
    }
    const text = lines.join("\n");
    try {
      await copyTextToClipboard(text);
      showBanner("ok", "诊断报告已复制到剪贴板");
    } catch (e) {
      showBanner("err", "复制失败：" + e);
    }
  }

  /* 最近一次诊断结果（供复制用）。 */
  let _DIAG_LAST = null;

  async function loadAiStatus() {
    const box = $("ai-body");
    if (!box) return;
    let d = null;
    try {
      const res = await runCli(["--ai-status", "--format", "json"]);
      if (res && res.code === 0) d = JSON.parse(stripAnsi(res.stdout || "{}"));
    } catch (e) { d = null; }
    if (!d) {
      box.innerHTML = `<div class="hint" data-i18n="set.aiLoadFail">读取配置失败</div>`;
      try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
      return;
    }
    const ready = !!d.ready;
    const pill = ready
      ? `<span class="tag ok" data-i18n="set.aiReady">已就绪</span>`
      : `<span class="tag" data-i18n="set.aiNotReady">未就绪</span>`;
    box.innerHTML = `
      <div class="ai-status-line">${pill}
        <span class="mono muted">${escapeHtml(d.model || "")}</span>
        <span class="muted">·</span>
        <span class="mono muted">${escapeHtml(d.base_url || "")}</span>
      </div>
      <div class="ai-form">
        <label class="ai-field ai-span-3">
          <span data-i18n="set.aiBaseUrl">端点地址</span>
          <input id="ai-base-url" type="text" class="mono" spellcheck="false"
                 value="${escapeHtml(d.base_url || "")}"
                 placeholder="${escapeHtml(d.default_base_url || "")}">
        </label>
        <label class="ai-field ai-span-3">
          <span data-i18n="set.aiApiKey">API Key</span>
          <input id="ai-api-key" type="password" class="mono" spellcheck="false"
                 autocomplete="off" value=""
                 placeholder="${escapeHtml(d.api_key_set ? d.api_key : "sk-...")}">
        </label>
        <label class="ai-field ai-span-6">
          <span data-i18n="set.aiModel">模型</span>
          <!-- 模型输入（2026-12-08 第十八次修正）。
               上一版模型行有两个都能选模型的控件：空的下拉框 + 输入框。
               下拉在点「拉取」之前只有一行占位文字，看起来像坏掉的控件，
               而它与输入框职责重叠，用户不知道该用哪个。
               现在只留一个输入框作为唯一入口，「拉取」把端点支持的模型
               取回来后渲染成下方胶囊列表，点一下就填进输入框。
               空状态只有一个输入框，干净。
               注：本注释位于模板字符串内，刻意不写反引号与标签名，
               否则会提前闭合模板。 -->
          <div class="ai-model-row">
            <input id="ai-model" type="text" class="mono" spellcheck="false"
                   list="ai-model-options"
                   value="${escapeHtml(d.model || "")}"
                   placeholder="${escapeHtml(d.default_model || "")}">
            <datalist id="ai-model-options"></datalist>
            <button class="ghost sm" data-action="ai-load-models"
                    data-i18n="set.aiLoadModels">拉取</button>
          </div>
          <div class="ai-model-picks" id="ai-model-picks" hidden></div>
        </label>
        <!-- 容量规格（2026-12-08）：切换模型时即时预览，
             不依赖先保存。数据来自 core/model_specs 的四级发现链。 -->
        <div class="ai-field ai-span-6 ai-spec" id="ai-spec-box">
          ${aiSpecBlock(d)}
        </div>
      </div>
      <div class="ai-actions">
        <button class="btn-soft sm" data-action="ai-save" data-i18n="btn.save">保存</button>
        <button class="ghost sm" data-action="ai-test" data-i18n="set.aiTest">测试连接</button>
        <button class="ghost sm" data-action="ai-toggle" data-enabled="${d.enabled ? "1" : "0"}"
                data-i18n="${d.enabled ? "set.aiDisable" : "set.aiEnable"}">${d.enabled ? "停用" : "启用"}</button>
      </div>
      <div id="ai-test-result" class="hint" style="margin-top:var(--sp-3)"></div>
      <!-- 命令行工具自检（2026-12-08）。
           为什么放在这里：引导浮层里的「重新检测」只在 CLI 缺失时出现，
           用户平时看不到。这个入口常驻，任何时候都能确认
           「后端命令还能不能跑」，也是排查「界面没数据」的第一步。 -->
      <div class="ai-cli-row">
        <span class="ai-cli-label">命令行工具</span>
        <span class="ai-cli-state" id="ai-cli-state">未检测</span>
        <button class="ghost sm" data-action="recheck-cli">检测</button>
        <button class="ghost sm" data-action="open-cli-docs">安装文档</button>
      </div>`;
    try { applyI18n(); } catch (e) { /* 语言未就绪 */ }
  }

  async function aiSaveConfig(reload) {
    const base = ($("ai-base-url") || {}).value || "";
    const key = ($("ai-api-key") || {}).value || "";
    const model = ($("ai-model") || {}).value || "";
    /* 补丁式保存（2026-12-08）：所有字段合并成一个 JSON，
       不能分多次 --ai-set —— 后一次会整体覆盖前一次。 */
    const patch = {};
    const args = [];
    if (base.trim()) patch.base_url = base.trim();
    /* 只在新填了 key 时才写 —— 留空表示「保持原 key 不变」。
       否则用户改个 model 就把 key 清空了。 */
    if (key.trim()) patch.api_key = key.trim();
    if (model.trim()) patch.model = model.trim();
    /* 手动覆盖的容量：留空表示「自动」。 */
    const ctxOv = (($("ai-ctx-override") || {}).value || "").trim();
    const outOv = (($("ai-out-override") || {}).value || "").trim();
    if (ctxOv) patch.context_window = Number(ctxOv) || 0;
    if (outOv) patch.max_output_tokens = Number(outOv) || 0;

    args.push("--ai-set", JSON.stringify(patch), "--format", "json");
    const res = await runCli(args);
    const ok = res && res.code === 0;
    /* 默认**不重绘**整张卡片（2026-12-08）。
       ## 为什么改默认值
       重绘会重建整个 `#ai-body`，把调用方刚渲染的东西（模型胶囊、
       容量规格）一起冲掉 —— 实测点「拉取」后界面空白，就是这个原因。
       ## 现在
       只有用户显式点「保存」时才重绘（`aiSaveConfig(true)`）。
       内部调用方（拉取 / 测试连接 / 探测）一律传 false 或省略。 */
    if (reload === true) await loadAiStatus();
    return ok;
  }

  /* 拉取端点支持的模型列表（2026-12-06 用户要求「可以通过点击自动获取，
     而不是全部手工填写」）。
     ## 为什么必须先保存
     `/models` 请求需要 api_key，而后端只从配置文件读 —— 没保存就拿不到。
     所以先保存（此时用户已填 key），再拉列表。
     ## 为什么保留手填输入框
     不是所有 OpenAI 兼容端点都实现 `/models`（Ollama 部分版本、自定义网关）。
     拉不到时用户仍能手填，不能因此把配置卡死。 */
  async function aiLoadModels() {
    /* 拿结果区节点（2026-12-08）。
       保存已改为**默认不重绘**（见 aiSaveConfig），所以这里取一次即可；
       保留 `pickOut()` 是为了将来若重绘，调用点不用再改。 */
    const pickOut = () => $("ai-test-result");
    const o0 = pickOut();
    if (o0) { o0.className = "hint"; o0.textContent = t("set.aiLoadingModels"); }
    /* 保存失败不阻断拉取（2026-12-08）。
       ## 上一版的问题
       保存是为拿 API Key —— 后端只从配置文件读。
       但保存失败时（config 读取异常、权限问题）整个拉取就废了，
       用户只看到「保存失败」，却不知道其实是拉取被阻断了。
       ## 现在
       保存失败只提示、继续尝试拉取：若后端已有可用 key 就能成功；
       若 key 真的缺失，`--ai-models` 自己会返回明确的错误原因，
       那个原因比笼统的「保存失败」有用得多。 */
    await aiSaveConfig(false);
    const out = pickOut();
    const res = await runCli(["--ai-models", "--format", "json"]);
    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    const models = (payload && payload.models) || [];
    /* 拉不到模型时必须给出**可诊断**的原因（2026-12-08）。
       ## 上一版的问题
       只在 `payload` 为对象时读 `payload.reason`，其余情况用通用「失败」二字。
       而 `payload` 为 null（CLI 无返回、JSON 解析失败）恰恰是最常见的故障，
       用户看到的是「拉取失败：失败」—— 等于没说话。
       ## 现在
       分三种情况说清楚：CLI 无返回 / 解析失败 / 后端给了原因。 */
    if (!models.length) {
      if (out) {
        out.className = "hint ai-err";
        out.textContent = t("set.aiModelsFail", {
          reason: !res
            ? t("set.aiNoCli")
            : (!payload ? t("set.aiBadJson")
               : ((payload.reason || "").trim() || t("set.aiEmptyList"))),
        });
      }
      return;
    }
    /* 拉取结果两处呈现（2026-12-08）：
       · `<datalist>`：输入框原生自动补全（打字时提示）
       · 胶囊列表：显式展示「端点有哪些模型」，点一下填入
       两者不是重复 —— datalist 管「边打边补」，胶囊管「一眼看全」。 */
    const dl = $("ai-model-options");
    const picks = $("ai-model-picks");
    const cur = ($("ai-model") || {}).value || "";
    if (dl) {
      dl.innerHTML = models
        .map((m) => `<option value="${escapeHtml(m)}"></option>`)
        .join("");
    }
    if (picks) {
      picks.hidden = false;
      picks.innerHTML = models
        .map((m) => `<button type="button" class="ai-pick${m === cur ? " on" : ""}"
                      data-pick="${escapeHtml(m)}">${escapeHtml(m)}</button>`)
        .join("");
      picks.querySelectorAll("[data-pick]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const inp = $("ai-model");
          if (inp) inp.value = btn.dataset.pick || "";
          picks.querySelectorAll("[data-pick]").forEach((b) => b.classList.remove("on"));
          btn.classList.add("on");
          /* 选中即刷新规格 —— 与下拉时代的体验一致 */
          aiRefreshSpec(btn.dataset.pick || "");
        });
      });
    }
    if (out) {
      out.className = "hint ai-ok";
      out.textContent = t("set.aiModelsOk", { n: models.length });
    }
    /* 手填模型名也要能查规格（端点可能返回几十个，用户未必从列表里选） */
    const modelInp = $("ai-model");
    if (modelInp && !modelInp.dataset.specBound) {
      modelInp.dataset.specBound = "1";
      let timer = null;
      const kick = () => {
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => aiRefreshSpec(modelInp.value), 600);
      };
      modelInp.addEventListener("input", kick);
      modelInp.addEventListener("blur", kick);
    }

    /* 不重绘整卡（2026-12-08）。
       ## 为什么删掉这一行
       `loadAiStatus()` 会重建整个 `#ai-body`，把刚渲染的 23 个模型胶囊
       和 datalist 一起冲掉 —— 实测点击「拉取」后界面闪一下就空了。
       拉取的结果本来就已经直接写进 DOM，不需要再重读一次配置。 */
  }

  async function aiTestConnection() {
    const out = $("ai-test-result");
    if (!out) return;
    out.className = "hint";
    out.textContent = t("set.aiTesting");
    /* 先保存再测：用户改了输入框却没点保存就点测试，测的应该是新值 */
    const saved = await aiSaveConfig(false);
    if (!saved) {
      out.className = "hint ai-err";
      out.textContent = t("set.aiSaveFail");
      return;
    }
    const res = await runCli(["--ai-test", "--format", "json"]);
    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    if (payload && payload.ok) {
      out.className = "hint ai-ok";
      out.textContent = t("set.aiTestOk", { reply: (payload.reply || "").slice(0, 40) });
    } else {
      out.className = "hint ai-err";
      out.textContent = t("set.aiTestFail", {
        reason: (payload && payload.reason) || t("msg.failed"),
      });
    }
  }

  async function aiToggleEnabled(enabled) {
    /* --ai-disable / --ai-enable 必须配 --ai-set 才会进写入分支，
       传 "{}" 让后端走「读现状 + 改一个字段 + 写回」。 */
    const args = ["--ai-set", "{}", "--format", "json",
                  enabled ? "--ai-disable" : "--ai-enable"];
    await runCli(args);
    await loadAiStatus();
  }

  async function loadGithubTokenStatus() {
    const body = $("github-token-body");
    if (!body) return;
    const res = await runCli(["--get-github-token", "--format", "json"]);
    if (!res || res.code !== 0) {
      body.innerHTML = '<div class="empty">' + t("auto.cb91720c") + '</div>';
      return;
    }
    try { renderGithubToken(JSON.parse(res.stdout || "{}")); }
    catch (e) { body.innerHTML = '<div class="empty">' + t("auto.0a951069") + '</div>'; }
  }

  function renderGithubToken(data) {
    const body = $("github-token-body");
    if (!body) return;
    const state = data.configured
      ? `已设置（${data.source === "env" ? "环境变量" : "本机文件"}通道，<code class="mono">${escapeHtml(data.masked || "****")}</code>）`
      : "未设置（未鉴权 60 次/小时）";
    body.innerHTML = `
      <div class="row"><span class="k">${t("auto.045859e7")}</span><span class="v">${state}</span></div>
      <div class="row"><span class="k">${t("auto.c6213f06")}</span><span class="v" style="display:flex;align-items:center;gap:var(--gap-2);flex-wrap:wrap">
        <input type="password" id="gt-input" placeholder="github_pat_… 或 ghp_…" data-i18n-placeholder="ph.githubToken" aria-label="GitHub token" style="min-width:16rem">
        <button type="button" class="ghost sm" data-gt-save="1" data-i18n="btn.save">${t("btn.save")}</button>
        <button type="button" class="ghost sm" data-gt-clear="1">${t("auto.7b15e5e8")}</button>
      </span></div>`;
    const saveBtn = body.querySelector("[data-gt-save]");
    if (saveBtn) {
      saveBtn.onclick = async () => {
        const val = ($("gt-input") || {}).value || "";
        if (!val.trim()) { modalNotice("err", "操作失败", "请先填写 token"); return; }
        await runTaskModal("保存 GitHub token", async () => {
          const res = await runCli(["--set-github-token", val.trim()]);
          if (!res) return { ok: false, message: "工具未能执行" };
          if (res.code === 0) return { ok: true, message: "token 已保存（下次检查更新按 5000 次/小时）" };
          return { ok: false, message: "保存失败", detail: cliErrDetail(res) };
        }, () => loadGithubTokenStatus());
      };
    }
    const clearBtn = body.querySelector("[data-gt-clear]");
    if (clearBtn) {
      clearBtn.onclick = async () => {
        const ok = await confirmModal("清除 token", "确认清除已保存的 GitHub token？", true, "清除");
        if (!ok) return;
        await runTaskModal("清除 token", async () => {
          const res = await runCli(["--set-github-token", ""]);
          if (!res) return { ok: false, message: "工具未能执行" };
          if (res.code === 0) return { ok: true, message: "token 已清除" };
          return { ok: false, message: "清除失败", detail: cliErrDetail(res) };
        }, () => loadGithubTokenStatus());
      };
    }
  }

  // ── 市场源卡片逻辑（v0.31.0 #4，设置页 Skill tab）────────────────────
  // 异步加载 --list-market-sources 渲染；增删改经 CLI 后重载。
  let _marketSourcesAt = 0;   // 缓存时刻（2026-12-13）
  let _marketSourcesData = null;
  // 技能备份（v0.37.6）：只读统计 + 清理入口。
  // 升级每次都备份，实测 find-skills 攒了 327 份、326 份字节一致——纯占盘。
  async function loadSkillBackupStats() {
    const el = $("backup-stats-line");
    if (!el) return;
    const res = await runCli(["--skill-backup-stats", "--format", "json"]);
    let d = null;
    try { d = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { d = null; }
    if (!d) { el.textContent = "读取失败"; return; }
    const mb = ((d.bytes || 0) / 1024 / 1024).toFixed(1);
    const dup = d.duplicates || 0;
    el.innerHTML = `${d.skills || 0} 个技能 · ${d.snapshots || 0} 份备份 · ${mb} MB`
      + (dup ? ` · <span class="tag warn">可清理 ${dup} 份</span>` : "");
  }

  async function openPruneSkillBackupsModal() {
    const res = await runCli(["--prune-skill-backups", "--dry-run", "--format", "json"]);
    let d = null;
    try { d = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { d = null; }
    if (!d) { modalNotice("err", "没能读取备份", cliErrDetail(res)); return; }
    if (d.status === "nothing-to-prune") {
      modalNotice("ok", "无需清理", d.message || "备份已是最简。");
      return;
    }
    if (d.status !== "dry-run") {
      modalNotice("err", "检查失败", d.message || cliErrDetail(res));
      return;
    }
    const mb = ((d.freed || 0) / 1024 / 1024).toFixed(1);
    const ok = await confirmModal(
      "清理技能备份",
      `将删除 ${d.removed} 份重复或超出上限的备份（保留 ${d.kept} 份，涉及 ${(d.names || []).length} 个技能），释放约 ${mb} MB。\n\n`
        + "不同内容的历史版本会保留；被删的都是与更早备份完全相同的副本，或超过每技能 10 份上限的旧版本。",
      false,
      "确认清理",
    );
    if (!ok) return;
    await runTaskModal("清理技能备份", async () => {
      const r = await runCli(["--prune-skill-backups", "--format", "json"]);
      let x = null;
      try { x = JSON.parse(stripAnsi((r && r.stdout) || "{}")); } catch (e) { x = null; }
      if (r && r.code === 0 && x && x.status === "ok") {
        return { ok: true, message: `已清理 ${x.removed} 份备份`, detail: x.message || "" };
      }
      return { ok: false, message: "清理失败", detail: (x && x.message) || cliErrDetail(r) };
    }, () => loadSkillBackupStats());
  }

  // v0.46.7：拆成「取数」与「落地」两步，供 refreshRulesData 并行复用一个快照。
  function applyRulesPayload(data, res) {
    if (!data) {
      // 读取失败：主表与设置页都保持「无约定」渲染，错误只记在状态里，
      // 不在页面上弹第二次（两处消费方各自已有空态）。
      RULES_ERROR = cliErrDetail(res) || "读取失败";
      if (typeof renderAgents === "function") renderAgents();
      return false;
    }
    RULES_ERROR = "";
    RULES_DATA = data;
    // 两处消费这份数据：主表的「约束」列 + 设置页 Agent 卡片/列表的「约束」行。
    if (typeof renderAgents === "function") renderAgents();
    if ($("settings-agents-table") && typeof renderAgentsTable === "function") {
      renderAgentsTable(_agentsPage || 0);
    }
    return true;
  }

  async function loadRules() {
    const res = await runCli(["--list-rules", "--format", "json"]);
    let data = null;
    try { data = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { data = null; }
    applyRulesPayload(data, res);
  }

  async function openRulesModal(client, index) {
    const res = await runCli(["--read-rules", client, "--rules-index", String(index), "--format", "json"]);
    let d = null;
    try { d = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { d = null; }
    if (!d || !d.ok) {
      modalNotice("err", "读取失败", (d && d.reason) || cliErrDetail(res));
      return;
    }
    if (d.kind === "dir") {
      const files = (d.files || []).map((f) => `<li><code class="mono">${escapeHtml(f)}</code></li>`).join("");
      modalNotice("info", `${d.client} · 规则目录`,
        `${d.path}\n\n目录内 ${(d.files || []).length} 个文件：\n${(d.files || []).join("\n")}`);
      return;
    }
    const missing = d.kind === "missing";
    // 弹框信息层次（v0.38.1 用户「太丑了」后重排）：
    // 标题 → 路径 → 状态/规模 → 编辑区 → 底部（备份说明 + 按钮）。
    const lineCount = (d.content || "").split("\n").length;
    const sizeText = d.size ? `${d.size} B` : `${(d.content || "").length} 字符`;
    const stateTag = missing
      ? '<span class="tag" data-i18n="state.unconfigured">未配置</span>'
      : '<span class="tag ok">已配置</span>';
    // 只读预览（v0.38.3 用户定案）：「展示部分只需要只读就好了，在这里不需要
    // 提供直接修改文件的功能」——不再有 textarea 与保存按钮。
    // 预览区有边框 / 内边距 / 可滚动（此前是裸 textarea，用户反馈「没有边框，
    // 没有相应的间隔」）。
    const body = missing
      ? '<div class="rules-missing">文件不存在。用编辑器在该路径新建后，这里会显示内容。</div>'
      : `<pre class="rules-preview">${escapeHtml(d.content || "")}</pre>`;
    mountModal(`<div class="modal-backdrop"><div class="modal modal-form rules-modal">
      <div class="form-title">${escapeHtml(d.client)} · 约束文件</div>
      <div class="form-sub"><code class="mono">${escapeHtml(d.path)}</code></div>
      <div class="rules-meta">
        <span class="rules-meta-item"><span class="rules-meta-k" data-i18n="set.status">${t("dsh.colState")}</span><span class="rules-meta-v">${stateTag}</span></span>
        <span class="rules-meta-item"><span class="rules-meta-k">${t("auto.675a2540")}</span><span class="rules-meta-v">${lineCount} 行 · ${sizeText}</span></span>
      </div>
      ${body}
      <div class="form-actions">
        <span class="note" style="margin-right:auto">${t("auto.5b5ecd6d")}</span>
        <button class="btn-cancel" id="rules-close" data-i18n="btn.close">${t("btn.close")}</button>
      </div>
    </div></div>`);
    $("rules-close").onclick = closeModal;
  }

  /* `targetId` 让同一个数据源渲染到两个位置（2026-12-02）：
       · 设置页：`market-sources-body`（默认）
       · 安装技能弹窗：`market-sources-inline`
     两处共用一个 `_marketSourcesData` 缓存，避免各拉一次 CLI。 */
  /* 界面语言下拉（2026-12-02）。
     语言列表来自后端（含自定义包），选中即调 --set-language 写入并重载字典。
     重载后立即 applyI18n()，不要求用户重启 —— 只有后端消息（CLI 输出）
     需要重启才换语言，那些文字来自 Python 侧。 */
  async function loadLanguageOptions() {
    const sel = $("ui-language");
    if (!sel) return;
    try {
      const res = await runCli(["--list-languages", "--format", "json"]);
      if (!res || res.code !== 0) { sel.innerHTML = '<option>(unavailable)</option>'; return; }
      const data = JSON.parse(stripAnsi(res.stdout || "{}"));
      // 当前值以后端配置为准，但**刚切换过**时 I18N.code 更新、
      // 配置还没重新读，两者会不一致（下拉显示旧语言）。
      // 优先用 I18N.code：它是界面实际生效的语言。
      const cur = I18N.code || data.current || "zh";
      sel.innerHTML = (data.languages || []).map((x) =>
        `<option value="${escapeHtml(x.code)}" ${x.code === cur ? "selected" : ""}>`
        + `${escapeHtml(x.name)} (${escapeHtml(x.code)})</option>`).join("");
      // 绑定 change（2026-12-03 修）：原来这行写在 bindMarketSourcesActions 里，
      // 那个函数只在「市场源」卡片渲染时才跑 —— 语言下拉在通用页，
      // 市场源在别处，于是**切换毫无反应**（真机实测 hasBound=null）。
      // 放在这里：只要语言列表加载过就一定绑上。
      if (!sel.dataset.bound) {
        sel.dataset.bound = "1";
        sel.addEventListener("change", () => changeLanguage(sel.value));
      }
      const note = $("language-note");
      // 注意：这里用 textContent 赋值，因此文案里**不能有 HTML 标签** ——
      // 曾经写了 <code>，真机上直接显示成字面 "<code>"（用户可见的 bug）。
      if (note) {
        const custom = (data.languages || []).filter((x) => x.origin === "custom");
        note.textContent = custom.length
          ? `自定义语言包 ${custom.length} 个（目录：${data.custom_dir}）`
          : t("set.localeFromBuiltin", { dir: data.custom_dir });
      }
    } catch (e) {
      sel.innerHTML = '<option>(unavailable)</option>';
    }
  
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
    }

  /* 导出语言包模板（2026-12-03）。
     模板里带 `_help` 说明「可以只翻想翻的键」，否则用户会以为必须翻完 298 个。
     下载用 Blob + a[download] —— 前端 CSP 是 connect-src 'none'，
     但 data: / blob: 的本地下载不受影响。 */
  async function exportLocaleTemplate() {
    const code = (($("ui-language") || {}).value || "xx").trim() || "xx";
    showBanner("info", `正在生成 ${code} 的语言包模板…`);
    const res = await runCli(["--locale-template", code, "--format", "json"]);
    if (!res || res.code !== 0) {
      modalNotice("err", t("msg.failed"), cliErrDetail(res) || "无法生成模板");
      return;
    }
    const text = stripAnsi(res.stdout || "{}");
    try {
      // 验证是合法 JSON 再落盘，避免下载一个坏文件
      JSON.parse(text);
    } catch (e) {
      modalNotice("err", t("msg.failed"), "模板内容不是合法 JSON");
      return;
    }
    const blob = new Blob([text], { type: "application/json;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${code}.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    showBanner("ok", `已下载 ${code}.json，改完值后放到 data/locales/ 或用「导入语言包」`);
  }

  /* 导入第三方语言包。
     路径由用户手输（绝对路径）—— 前端没有文件选择器权限，
     而 Tauri 的文件对话框需要额外的 Rust 命令。手输虽笨但可控，
     且 --locale-import 会校验存在性与 JSON 合法性并报错。 */
  /* 带输入框的确认弹窗。
     ## 为什么不用 window.prompt
     `prompt()` 在 headless Chrome 里会**永久阻塞**（实测让两个交互测试超时），
     在 Tauri webview 里行为也不可靠。用应用自己的弹窗，样式一致且可控。 */
  function inputModal(title, message, fields, confirmText) {
    return new Promise((resolve) => {
      let settled = false;
      const settle = (val) => { if (!settled) { settled = true; resolve(val); } };
      const rows = fields.map((f) => `<label class="cfm-field">
          <span class="cfm-field-label">${escapeHtml(f.label)}</span>
          <input type="text" class="cfm-field-input" data-field="${escapeHtml(f.name)}"
                 value="${escapeHtml(f.value || "")}" placeholder="${escapeHtml(f.placeholder || "")}" />
        </label>`).join("");
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card cfm-info" role="dialog" aria-modal="true" tabindex="-1">
        <div class="cfm-title">${escapeHtml(title)}</div>
        <div class="cfm-msg">${escapeHtml(message)}</div>
        <div class="cfm-fields">${rows}</div>
        <div class="actions">
          <button class="cfm-btn-cancel" id="cfm-no" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="cfm-btn-primary" id="cfm-yes">${escapeHtml(confirmText || "确定")}</button>
        </div>
      </div></div>`);
      const first = document.querySelector(".cfm-field-input");
      if (first) setTimeout(() => first.focus(), 30);
      $("cfm-no").onclick = () => { settle(null); closeModal(); };
      $("cfm-yes").onclick = () => {
        const out = {};
        document.querySelectorAll(".cfm-field-input").forEach((el) => {
          out[el.dataset.field] = (el.value || "").trim();
        });
        settle(out); closeModal();
      };
    });
  }

  async function importLocalePack() {
    const got = await inputModal(
      "导入语言包",
      "语言代码用 2-8 个字母（如 ja / fr / de）。路径贴语言包 JSON 的完整路径。",
      [
        { name: "code", label: "语言代码", value: "ja", placeholder: "ja" },
        { name: "path", label: "JSON 路径", value: "", placeholder: "/Users/you/ja.json" },
      ],
      "导入");
    if (!got) return;
    const code = got.code || "";
    const path = got.path || "";
    if (!code || !path) {
      modalNotice("warn", t("msg.attention"), "语言代码与路径都不能为空");
      return;
    }
    const res = await runCli(["--locale-import", path, "--locale-code", code, "--format", "json"]);
    let payload = null;
    try { payload = JSON.parse(stripAnsi((res && res.stdout) || "{}")); } catch (e) { payload = null; }
    if (!payload || !payload.accepted) {
      modalNotice("err", t("msg.failed"),
        cliErrDetail(res) || "导入失败：检查路径与 JSON 格式");
      return;
    }
    const lines = [`${payload.accepted} / ${payload.total_keys} 个键已接受`];
    if (payload.ignored_count) {
      lines.push(`忽略 ${payload.ignored_count} 个未知键：${(payload.ignored || []).slice(0, 5).join(", ")}`);
    }
    lines.push("未翻译的键自动回退中文。");
    modalNotice("ok", t("msg.done"),
      `${code}\n\n${lines.join("\n")}`);
    await loadLanguageOptions();
  }

  async function changeLanguage(code) {
    const res = await runCli(["--set-language", code, "--format", "json"]);
    if (!res || res.code !== 0) {
      modalNotice("err", "切换失败", cliErrDetail(res) || "无法写入语言设置");
      return;
    }
    setI18nCode(code);
    // 顺序（2026-12-03 修）：重绘 -> 重新加载字典 -> 再 applyI18n。
    //
    // ## 之前的问题
    // `loadI18n()` 内部最后会 applyI18n，但**之后**又调了 renderSettings()，
    // 而 renderSettings 会重绘整页（把 data-i18n 元素的原文写回 DOM），
    // 于是刚翻译好的又被覆盖成旧语言 —— 用户看到「切换了但没变」。
    //
    // ## 正确顺序
    //   ① 换语言代码
    //   ② 先重绘所有动态内容（此时用的是**新**字典，因为已 setI18nCode）
    //   ③ 再 applyI18n 兜住所有 data-i18n 标记
    // 关键在于 renderSettings 必须排在 applyI18n **之前**。
    await loadI18n();                    // 取新字典 + 先 applyI18n 一次
    if (typeof refreshBlocks === "function") refreshBlocks(["agents", "skills", "mcp"]);
    // 上面三个块走 refreshBlocks（会重新拉数据）；其余页面必须**显式重绘**。
    // ## 为什么 refreshBlocks 不够
    // · DSH 页：数据在 DSH_DATA 里，`switchPage` 是 `if (!DSH_DATA) loadDshPlugins()`
    //   —— 已有缓存就不再渲染，切语言后整页停在旧语言的 HTML（用户截图实测）。
    // · 概览 / 变更 / 端点状态：同理，`renderOverview()` 里的统计卡是
    //   `t("stat.xxx")` 拼进 innerHTML 的，observer 修不到。
    if (typeof renderDshPlugins === "function") { try { renderDshPlugins(); } catch (e) {} }
    if (typeof renderOverview === "function") { try { renderOverview(); } catch (e) {} }
    if (typeof renderChanges === "function") { try { renderChanges(); } catch (e) {} }
    if (typeof renderEndpointStatus === "function") { try { renderEndpointStatus(); } catch (e) {} }
    if (typeof renderSettings === "function") renderSettings();
    applyI18n();                         // 重绘后再兜一次，覆盖 renderSettings 写回的原文
    // 重刷下拉的选中项：renderSettings 重建了 <select>，选中态会回到配置里的
    // 旧值（配置要等下次读取才更新）。
    if (typeof loadLanguageOptions === "function") await loadLanguageOptions();
    showBanner("ok", `界面语言已切换为 ${code}`);
  }

  async function loadMarketSources(targetId, force) {
    const body = $(targetId || "market-sources-body");
    if (!body) return;
    /* 缓存见 loadGitSources 的注释（同一原因：CLI 解包 5-7 秒）。 */
    const _fresh = _marketSourcesAt && (Date.now() - _marketSourcesAt < 60000);
    if (!force && _fresh && _marketSourcesData) {
      renderMarketSources(targetId);
      return;
    }
    const res = await runCli(["--list-market-sources", "--format", "json"]);
    if (!res || res.code !== 0) {
      body.innerHTML = '<div class="empty">' + t("auto.f6b7a41e") + '</div>';
      return;
    }
    try { _marketSourcesData = JSON.parse(res.stdout || "{}"); _marketSourcesAt = Date.now(); }
    catch (e) { body.innerHTML = '<div class="empty">' + t("auto.0a951069") + '</div>'; return; }
    renderMarketSources(targetId);
  
      try { applyI18n(); } catch (e) { /* 语言未就绪时忽略 */ }
    }

  function renderMarketSources(targetId) {
    const body = $(targetId || "market-sources-body");
    if (!body || !_marketSourcesData) return;
    const sources = _marketSourcesData.sources || [];
    // 源行：k = 源名，v = 类型标签 + 状态 + 操作按钮，仓库地址另起一行。
    // 按钮统一 .btn-soft：此前源行与「添加源」用 .ghost.sm（透明无边框），
    // 与卡片里其它动作按钮不同族，看起来像文字链接而不是可点操作。
    const rows = sources.map((s) => {
      const state = s.enabled ? "启用" : "停用";
      const url = s.url
        ? `<span class="market-source-url mono" title="${escapeHtml(s.url)}">${escapeHtml(s.url)}</span>`
        : "";
      return `<div class="row"><span class="k">${escapeHtml(s.label)}</span><span class="v" style="display:flex;align-items:center;gap:var(--gap-2);flex-wrap:wrap">
        <span class="tag">${escapeHtml(s.type)}</span><span class="muted">${state}</span>
        <button type="button" class="btn-soft" data-ms-toggle="${escapeHtml(s.id)}" data-ms-enabled="${s.enabled ? "true" : "false"}">${s.enabled ? "停用" : "启用"}</button>
        <button type="button" class="btn-soft" data-ms-remove="${escapeHtml(s.id)}" data-i18n="btn.delete">${t("btn.delete")}</button>
        ${url}
      </span></div>`;
    }).join("");
    // 必须包一层 .rows：`.settings-card .rows .row` 才给出行内边距与分隔线，
    // 此前直接把 .row 拼进 body，行之间没有 hairline，整块看起来是散落的表单。
    const listBlock = sources.length
      ? `<div class="rows" style="font-size:var(--fs-sm)">${rows}</div>`
      : '<div class="empty">无市场源：检查更新时会提示配置</div>';
    const fallbackNote = _marketSourcesData.fallback
      ? '<div class="note" style="margin-top:var(--sp-3)">当前为默认源（未自定义配置）。</div>' : "";
    const invalidNote = (_marketSourcesData.invalid || []).length
      ? `<div class="note" style="margin-top:var(--sp-3)">无效条目：${_marketSourcesData.invalid.map((i) => escapeHtml(i.id)).join("、")}</div>` : "";
    // 添加表单独立成组（.settings-group）：标题说明「这里是新增入口」，
    // 字段控件宽度由 CSS 统一撑满，不再给每个字段内联写不同的 min-width。
    const addForm = `<div class="settings-group">
      <h4>${t("auto.dd2ed450")}</h4>
      <div class="rows" style="font-size:var(--fs-sm)">
        <div class="row"><span class="k">${t("auto.966a5c85")}</span><span class="v"><input type="text" id="ms-add-id" placeholder="my-hub" aria-label="源 ID"></span></div>
        <div class="row"><span class="k">${t("skill.colName")}</span><span class="v"><input type="text" id="ms-add-label" placeholder="显示名称" data-i18n-placeholder="ph.displayName2" aria-label="源名称"></span></div>
        <div class="row"><span class="k">${t("dsh.colType")}</span><span class="v"><select id="ms-add-type" aria-label="源类型"><option value="skills-sh">skills.sh</option><option value="github-repo">${t("auto.591a84f5")}</option></select></span></div>
        <div class="row"><span class="k">${t("auto.134d1502")}</span><span class="v"><input type="text" id="ms-add-url" placeholder="https://github.com/owner/repo" aria-label="仓库 URL（github-repo 类型必填）"></span></div>
      </div>
      <div class="form-actions" style="margin-top:var(--sp-4)">
        <button type="button" class="btn-soft" data-ms-add="1">${t("auto.dd2ed450")}</button>
      </div>
    </div>`;
    body.innerHTML = listBlock + fallbackNote + invalidNote + addForm;
    bindMarketSourcesActions(targetId);
  }

  function bindMarketSourcesActions(targetId) {
    const body = $(targetId || "market-sources-body");
    if (!body) return;
    body.querySelectorAll("[data-ms-remove]").forEach((b) => {
      b.onclick = async () => {
        const id = b.dataset.msRemove;
        const ok = await confirmModal("删除市场源", `确认删除源「${id}」？`, true, "删除");
        if (!ok) return;
        await runTaskModal(`删除源 ${id}`, async () => {
          const res = await runCli(["--remove-market-source", id]);
          if (!res) return { ok: false, message: "工具未能执行" };
          if (res.code === 0) return { ok: true, message: `源 ${id} 已删除` };
          return { ok: false, message: "删除失败", detail: cliErrDetail(res) };
        }, () => loadMarketSources(null, true));
      };
    });
    body.querySelectorAll("[data-ms-toggle]").forEach((b) => {
      b.onclick = async () => {
        const id = b.dataset.msToggle;
        const enable = b.dataset.msEnabled !== "true";
        const src = (_marketSourcesData && _marketSourcesData.sources || []).find((s) => s.id === id) || {};
        await runTaskModal(`${enable ? "启用" : "停用"}源 ${id}`, async () => {
          const args = ["--set-market-source", id, `label=${src.label || id}`,
                        `type=${src.type || "skills-sh"}`, `enabled=${enable}`];
          if (src.url) args.push(`url=${src.url}`);
          const res = await runCli(args);
          if (!res) return { ok: false, message: "工具未能执行" };
          if (res.code === 0) return { ok: true, message: `源 ${id} 已${enable ? "启用" : "停用"}` };
          return { ok: false, message: "操作失败", detail: cliErrDetail(res) };
        }, () => loadMarketSources(null, true));
      };
    });
    const addBtn = body.querySelector("[data-ms-add]");
    if (addBtn) {
      addBtn.onclick = async () => {
        const id = ($("ms-add-id") || {}).value || "";
        const label = ($("ms-add-label") || {}).value || "";
        const type = ($("ms-add-type") || {}).value || "skills-sh";
        const url = ($("ms-add-url") || {}).value || "";
        if (!id.trim()) { modalNotice("err", "操作失败", "请填写源 id"); return; }
        if (type === "github-repo" && !url.trim()) { modalNotice("err", "操作失败", "github-repo 源需要填写仓库 URL"); return; }
        await runTaskModal(`添加源 ${id}`, async () => {
          const args = ["--set-market-source", id.trim(), `label=${label.trim() || id.trim()}`, `type=${type}`];
          if (url.trim()) args.push(`url=${url.trim()}`);
          const res = await runCli(args);
          if (!res) return { ok: false, message: "工具未能执行" };
          if (res.code === 0) return { ok: true, message: `源 ${id} 已添加` };
          return { ok: false, message: "添加失败", detail: cliErrDetail(res) };
        }, () => loadMarketSources(null, true));
      };
    }
  }

  // v0.31.0：Skills 页「检查更新」：跑 --market check（版本比对，只读），
  // 结果存 SKILL_UPDATES 供技能行「更新」列渲染；toast 汇总三态计数。


  async function runSkillCheckUpdates(btn) {
    if (btn) { btn.disabled = true; btn.textContent = "检查中…"; }
    try {
      const res = await runCli(["--market", "check", "--format", "json"],
        "检查技能更新：本地版本 vs 远端最新版（只读）");
      if (!res || res.code !== 0) {
        modalNotice("err", "操作失败", "检查更新失败：" + ((res && cliErrDetail(res)) || "未知错误"));
        return;
      }
      const data = JSON.parse(res.stdout || "{}");
      const map = {};
      for (const row of data.updates || []) {
        map[row.name] = { state: row.state, local: row.local_version,
                          remote: row.remote_version, remoteTime: row.remote_time || null,
                          note: row.note || "",
                          // 来源形态与「基准是否过期」直接决定远端列怎么措辞：
                          // 仓库形态的 remote_time 是**整仓库**基准时间，不是该技能
                          // 自己的更新时间；stale 时结论仅供参考。
                          sourceForm: row.source_form || "",
                          stale: Boolean(row.stale) };
      }
      SKILL_UPDATES = map;
      SKILL_UPDATES_CHECKED_AT = data.checked_at || new Date().toISOString();
      // 有更新时才把「一键升级」放出来（页头精简）。
      // 走 SMS 而不是裸调用：这个函数定义在 IIFE 内，而本处位于 IIFE 外，
      // 裸调用会 ReferenceError（用户实测报「检查返回无法解析」）。
      SMS.skills.syncUpgradeAllButton();
      try {
        saveStore(SKILL_UPDATES_STORE, JSON.stringify({ checkedAt: SKILL_UPDATES_CHECKED_AT, map }));
      } catch (e) { /* 配额满/隐私模式：静默降级为「仅本次会话有效」 */ }
      renderSkillList();
      const s = data.summary || {};
      const cached = data.cache_hit ? "（缓存）" : "";
      if (s.rate_limited) {
        modalNotice("warn", "请注意", `GitHub 配额已用尽（每小时 ${s.total || 0} 次重置）：本轮部分技能未检查，稍后重试或设 GITHUB_TOKEN`);
      } else {
        // 措辞（2026-11-06 用户反馈）：「登记失效」四个字读不出含义，用户看到
        // 弹框问「为什么会有检查失败的情况」。改成能自解释的说法：装过、但目录
        // 已经不存在了（登记残留）。
        const miss = s.missing ? ` · 已卸载但登记残留 ${s.missing}` : "";
        // v0.31.3：整仓库来源的「待同步」单独报，不计入「有更新」；
        // 两者的升级通道不同（同步仓库 vs npx 重装）。
        const repoPending = s.repo_outdated ? ` · 仓库待同步 ${s.repo_outdated}` : "";

        // 图标语义（2026-11-06 用户反馈）：**「有更新」不是警告**。
        // 它是正常且值得高兴的状态（有东西可以升级），用橙色感叹号三角会让人
        // 误以为「出错了」，用户正是这么问的。
        // 只有两类真需要提醒：登记失效（本地有历史残留）、未知（结论不完整）。
        // 「一个都没检查到」不是「全部已最新」（2026-11-30 用户反馈）。
        //
        // 后端在没有任何可检查对象时返回 total=0 并附带 s.hint 说明原因
        // （如「无可用市场源且技能无来源信息；可在设置页配置市场源」）。
        // 但前端**完全没读 hint**，只渲染 summary 里的两个计数，于是弹框显示
        // 「可升级 0 / 已最新 0」—— 用户看到的是「检查成功且一切正常」，
        // 实际是「什么都没检查」。
        //
        // 判据用 total===0（不是 outdated===0）：有对象但都最新时 total>0，
        // 那种情况显示 0/0 才是对的。
        const nothingChecked = Number(s.total || 0) === 0;
        const needsAttention = Boolean(s.missing || s.unknown || nothingChecked);
        // 计数拆成结构化 key/value，而不是串成一行。规范 §2.9 要求结果弹框是
        // 「结论 + 动作」，四个数字挤在一起用户扫不出重点（2026-11-08 用户截图）。
        // tone 只标真正需要留意的两档；「有更新」是正常可操作状态，不着色。
        const stats = [
          { label: "可升级", value: s.outdated || 0, tone: (s.outdated ? "todo" : "") },
          { label: "已最新", value: s.current || 0 },
        ];
        if (s.unknown) stats.push({ label: "未知", value: s.unknown, tone: "warn" });
        if (s.missing) stats.push({ label: "登记残留", value: s.missing, tone: "warn" });
        if (s.repo_outdated) stats.push({ label: "仓库待同步", value: s.repo_outdated, tone: "todo" });

        /* 「未知」的具体原因（2026-12-04）。
           ## 为什么不能只写「稍后可重试」
           用户看到「1 个未知」会反复重试，但原因往往**重试也不会变**：
           仓库形态的来源本地有未提交修改时，工具**刻意**不判定版本 ——
           因为分不清「本地改动」与「上游更新」，猜错会导致升级覆盖用户的修改。
           ## 现在
           把后端 `note` 里的原因原样带上（它已经是人话），
           再补一句怎么处理。 */
        /* 把每个 unknown 的具体原因都摆出来（2026-12-04 用户要求）。
           ## 用户原话
           > 如果是有明确的原因的，就直接显示原因，不要显示未知
           ## 为什么逐个列
           不同 unknown 的处理方式完全不同：
             · 配额用尽 → 设 GITHUB_TOKEN
             · 上游无提交记录 → 无从比对，可忽略
             · 本地无版本信息 → 补 version 字段或等来源登记
           归成一句「稍后可重试」等于让人去猜。 */
        function unknownLead() {
          const rows = Object.entries(SKILL_UPDATES || {})
            .filter(([, v]) => v && v.state === "unknown");
          if (!rows.length) return "";
          const lines = rows.slice(0, 4).map(([name, v]) => {
            const note = String(v.note || "").trim() || "原因未知";
            return `${name}：${note}`;
          });
          const more = rows.length > 4 ? `；另有 ${rows.length - 4} 个同类` : "";
          return lines.join("；") + more;
        }

        const action = s.outdated
          ? `点工具栏「一键升级」批量升级，或在技能行点「远端较新」`
          : "";
        // 正文只保留「异常项需要留意」这一句结论；没有就留空，不写废话。
        const lead = nothingChecked && s.hint
          // total=0 时后端的 hint 就是唯一有用的结论，原样呈现（它已经写清了
          // 原因与去处）。不自己编文案，避免与后端判断分叉。
          ? s.hint
          : needsAttention
            ? (s.missing
                ? `有 ${s.missing} 个技能已卸载但登记残留（登记表还留着条目，技能目录已不在）`
                : unknownLead())
            : "";

        // 登记残留必须**就地**给可点入口：那批技能的目录已不存在，
        // 技能行里没有它们，让用户「去技能行删除」等于死路（2026-11-15 实测）。
        const opts = { stats, action };
        if (s.missing) {
          opts.extraAction = {
            label: `清理 ${s.missing} 条登记残留`,
            action: "prune-skill-lock",
          };
        }
        modalNotice(
          needsAttention ? "warn" : "ok",
          // total=0 时「检查完成」是误导：没有检查任何东西。
          nothingChecked ? "没有可检查的技能" : `检查完成${cached}`,
          lead,
          opts);
      }
    } catch (e) {
      modalNotice("err", "操作失败", "检查返回无法解析：" + e);
    } finally {
      if (btn) { btn.disabled = false; btn.textContent = "检查更新"; }
    }
  }

  // v0.31.0：统一升级模态（单个与批量共用，用户需求「中间过程保持统一，
  // 要明确能看出是更新一个还是更新多个」）。逐个顺序升级，每技能一行进度：
  // 待升级 / 进行中 / 成功 / 失败（含原因）。标题带计数（1 个 / N 个）。
  async function runSkillUpgradeModal(names) {
    const list = Array.isArray(names) ? names : [names];
    const total = list.length;
    const plural = total > 1 ? `（共 ${total} 个）` : "";
    // 确认：覆盖语义 + 数量明确
    const preview = total > 1
      ? list.slice(0, 5).join("、") + (total > 5 ? ` 等 ${total} 个技能` : "")
      : list[0];
    // v0.31.0（用户反馈「前面弹框遮挡后面弹框，只允许一个弹框」）：
    // 确认与进度合并为单一弹框三阶段（确认 → 进度 → 完成），不再
    // 叠加 confirmModal。确认阶段内嵌技能预览 + 远端信息 + 覆盖警告。

    // 阶段一：确认（taste-skill 重设计：技能名/数字做视觉锚点，说明分层，
    // 预览卡片化，覆盖警告独立行带图标）
    // 表格 + 分页（2026-10-23 用户定案：完整显示所有技能、版本对比、
    // 内容多时分页）。每页 8 行；版本取 SKILL_UPDATES（local/remote/
    // remoteTime，无版本显示日期，都没有显示 -）。
    const PAGE_SIZE = 8;
    let upgPage = 0;
    const pageCount = Math.max(1, Math.ceil(total / PAGE_SIZE));
    // 版本列只放「版本号或日期」，不放判定说明（说明进 title），否则长文案
    // 会撑歪固定列宽，且「当前」列出现「（按时间判定）」属语义错位。
    const verOf = (name, which) => {
      const u = (SKILL_UPDATES || {})[name] || {};
      if (which === "local") return u.local || "-";
      return u.remote || (u.remoteTime
        ? new Date(u.remoteTime).toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" }) : "最新");
    };
    const verTip = (name) => {
      const u = (SKILL_UPDATES || {})[name] || {};
      const parts = [`本地 ${u.local || "无版本号"}`];
      if (u.remote) parts.push(`远端 ${u.remote}`);
      else if (u.remoteTime) parts.push(`远端提交 ${new Date(u.remoteTime).toLocaleDateString("zh-CN")}`);
      if (u.note) parts.push(u.note);
      return parts.join(" · ");
    };
    const renderConfirmTable = () => {
      const start = upgPage * PAGE_SIZE;
      const items = list.slice(start, start + PAGE_SIZE);
      const rows = items.map((n) => `<tr title="${escapeHtml(verTip(n))}">
        <td class="t-name" title="${escapeHtml(n)}">${escapeHtml(n)}</td>
        <td class="t-ver">${escapeHtml(String(verOf(n, "local")))}</td>
        <td class="t-arrow">→</td>
        <td class="t-ver to">${escapeHtml(String(verOf(n, "remote")))}</td>
      </tr>`).join("");
      // 统一分页（2026-11-06）：原来只有上一页/下一页，没有页码可点
      const pager = paginationBar(upgPage, pageCount, { total: total });
      return `<table class="upg-table">
        <colgroup><col class="c-name"><col class="c-ver"><col class="c-arrow"><col class="c-ver"></colgroup>
        <thead><tr>
          <th>${t("auto.53da139b")}</th><th class="t-ver">${t("auto.25e74dce")}</th><th></th><th class="t-ver to">${t("auto.e28c4acb")}</th>
        </tr></thead><tbody>${rows}</tbody></table>${pager}`;
    };
    const confirmHtml = total > 1
      ? `<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal">
        <div class="cfm-title">${t("auto.1138d9bb")}</div>
        <div class="upg-count-row">
          <span class="upg-count-num">${total}</span>
          <span class="upg-count-label">${t("auto.a2f20bdf")}</span>
        </div>
        <div id="upg-confirm-body">${renderConfirmTable()}</div>
        <div class="upg-warn"><span class="w-ic">${ICONS.info}</span><span>${t("auto.0cf58bc7")}</span></div>
        <div class="actions">
          <button class="cfm-btn-cancel close-push" id="upg-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="cfm-btn-danger" id="upg-confirm">${t("auto.2e8e7095")}</button>
        </div>
      </div></div>`
      : `<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal">
        <div class="cfm-title">${t("auto.1138d9bb")}</div>
        <div class="upg-hero">
          <div class="upg-hero-name">${escapeHtml(list[0])}</div>
          <div class="upg-hero-sub">${t("auto.984595fa")}</div>
        </div>
        <div class="upg-ver">
          <div class="upg-ver-side">
            <span class="upg-ver-num from">${escapeHtml(String(verOf(list[0], "local")))}</span>
            <span class="upg-ver-label">${t("auto.25e74dce")}</span>
          </div>
          <span class="upg-ver-arrow">→</span>
          <div class="upg-ver-side">
            <span class="upg-ver-num to">${escapeHtml(String(verOf(list[0], "remote")))}</span>
            <span class="upg-ver-label to">${t("auto.e28c4acb")}</span>
          </div>
        </div>
        <div class="upg-warn"><span class="w-ic">${ICONS.info}</span><span>${t("auto.9bdf7ff0")}</span></div>
        <div class="actions">
          <button class="cfm-btn-cancel close-push" id="upg-cancel" data-i18n="btn.cancel">${t("btn.cancel")}</button>
          <button class="cfm-btn-danger" id="upg-confirm">${t("auto.2e8e7095")}</button>
        </div>
      </div></div>`;
    mountModal(confirmHtml);
    // 分页点击（重渲染表格区，不动弹框其他部分）
    const bindPager = () => {
      document.querySelectorAll("#upg-confirm-body [data-sp]").forEach((b) => {
        b.onclick = () => {
          if (b.disabled) return;
          upgPage = Math.min(pageCount - 1, Math.max(0, parseInt(b.dataset.sp, 10)));
          const body = $("upg-confirm-body");
          if (body) body.innerHTML = renderConfirmTable();
          bindPager();
        };
      });
    };
    bindPager();
    const goOn = await new Promise((resolve) => {
      const c = $("upg-confirm");
      const x = $("upg-cancel");
      if (c) c.onclick = () => { resolve(true); };
      if (x) x.onclick = () => { resolve(false); closeModal(); };
    });
    if (!goOn) return;

    // 阶段二：进度（同一弹框重渲染）。逐技能行 + 进度条
    const STATE_WORD = { done: "成功", failed: "失败", running: "升级中", pending: "待升级" };
    const rowHtml = (name, state, note) => {
      const icon = state === "done" ? ICONS.check : state === "failed" ? ICONS.cross
        : state === "running" ? '<span class="task-spinner" style="width:12px;height:12px"></span>' : "·";
      const cls = state === "done" ? "ok" : state === "failed" ? "err" : state === "running" ? "run" : "muted";
      return `<div class="upg-row ${state}"><span class="upg-ic ${cls}">${icon}</span>` +
        `<span class="upg-name mono">${escapeHtml(name)}</span>` +
        (note ? `<span class="upg-note ${cls}" title="${escapeHtml(note)}">${escapeHtml(note)}</span>` : "") +
        `<span class="upg-state-word ${cls}">${STATE_WORD[state] || ""}</span></div>`;
    };
    const render = (states, currentIdx) => {
      const doneCount = states.filter((s) => s === "done" || s === "failed").length;
      const pct = total ? Math.round((doneCount / total) * 100) : 0;
      mountModal(`<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal">
        <div class="cfm-title">升级技能${plural}</div>
        <div class="upg-progress"><span><b>${Math.min(currentIdx + 1, total)}</b> / ${total}</span><span>${pct}%</span></div>
        <div class="upg-bar"><div class="upg-bar-fill" style="width:${pct}%"></div></div>
        <div class="upg-list">${list.map((n, i) => rowHtml(n, states[i], "")).join("")}</div>
      </div></div>`);
    };
    const states = list.map(() => "pending");
    // 逐技能结果详情（完成态要展示「从什么版本到版本」与失败原因，
    // 用户需求 2026-10-23：完成界面至少包含版本变迁与错误原因）
    const results = list.map(() => ({ reason: "" }));
    render(states, 0);
    let succeeded = 0, failed = 0;
    for (let i = 0; i < list.length; i++) {
      const name = list[i];
      states[i] = "running";
      render(states, i);
      try {
        // 不传 progress 参数：runCli 的 showBusy 全局遮罩会遮挡 upg-modal
        // （用户反馈「前面这个还是遮挡后面的」），进度由 upg-modal 自己
        // 展示（当前行 spinner + 状态词），CLI 调用静默执行。
        const res = await runCli(["--market-upgrade", name, "--yes", "--format", "json"]);
        let payload = null;
        try { payload = JSON.parse(res.stdout || "{}"); } catch (e) { payload = null; }
        if (res && res.code === 0 && payload && payload.ok !== false) {
          states[i] = "done"; succeeded++;
        } else {
          states[i] = "failed"; failed++;
          const reason = (payload && payload.stderr) || (res && cliFailLines(res)) || (res && cliErrDetail(res)) || "未知错误";
          results[i].reason = String(reason);
          // 失败原因写进该行 note（重渲染时带上）
          const doneCount2 = states.filter((s) => s === "done" || s === "failed").length;
          const pct2 = total ? Math.round((doneCount2 / total) * 100) : 0;
          mountModal(`<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal">
            <div class="cfm-title">升级技能${plural}</div>
            <div class="upg-progress"><span><b>${Math.min(i + 1, total)}</b> / ${total}</span><span>${pct2}%</span></div>
            <div class="upg-bar"><div class="upg-bar-fill" style="width:${pct2}%"></div></div>
            <div class="upg-list">${list.map((n, j) => rowHtml(n, states[j], j === i ? String(reason).split("\n")[0] : "")).join("")}</div>
          </div></div>`);
        }
      } catch (e) {
        states[i] = "failed"; failed++;
        results[i].reason = String((e && e.message) || e || "执行异常");
      }
    }
    // 完成态：汇总统计块（语义色数字）+ 列表 + 关闭按钮
    mountModal(`<div class="modal-backdrop"><div class="modal cfm-card task-card upg-modal">
      <div class="cfm-title">升级完成${plural}</div>
      <div class="upg-stats">
        <div class="upg-stat"><span class="upg-stat-num ok">${succeeded}</span><span class="upg-stat-label">${t("auto.51991a5d")}</span></div>
        ${failed ? `<div class="upg-stat"><span class="upg-stat-num err">${failed}</span><span class="upg-stat-label">${t("auto.3e3c8068")}</span></div>` : ""}
      </div>
      <div class="upg-list">${list.map((n, i) => {
        const st = states[i];
        const u = (SKILL_UPDATES || {})[n] || {};
        const from = u.local || "-";
        const to = u.remote || (u.remoteTime
          ? new Date(u.remoteTime).toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" })
          : "-");
        const verText = st === "done" && to !== "-"
          ? `${escapeHtml(from)} → ${escapeHtml(to)}` : "";
        const reason = String(results[i].reason || "").split("\n").filter((x) => x.trim()).slice(0, 2).join(" / ");
        const icon = st === "done" ? ICONS.check : ICONS.cross;
        const cls = st === "done" ? "ok" : "err";
        return `<div class="upg-done-item">
          <div class="upg-done-row">
            <span class="upg-ic ${cls}">${icon}</span>
            <span class="upg-name mono" title="${escapeHtml(n)}">${escapeHtml(n)}</span>
            ${verText ? `<span class="upg-done-ver">${verText}</span>` : ""}
            <span class="upg-state-word ${cls}">${st === "done" ? "成功" : "失败"}</span>
          </div>
          ${st === "failed" && reason
            ? `<div class="upg-done-reason err" title="${escapeHtml(String(results[i].reason || ""))}">${escapeHtml(reason)}</div>`
            : ""}
        </div>`;
      }).join("")}</div>
      <div class="actions"><button class="btn-cancel close-push" id="upg-close" data-i18n="btn.close">${t("btn.close")}</button></div>
    </div></div>`);
    const closeBtn = $("upg-close");
    // 刷新技能清单 + 重查更新状态。
    //
    // 刷新**放到用户关闭之后**：刷新期间界面上还挂着上面这块完成面板，
    // 用户在关掉它之前不该看到任何跳变。
    //
    // 这里**不再额外弹结果框**（2026-11-05 用户要求「完整结束之后再关闭」）：
    // 上面那个面板本身就是完整结果（逐条成功/失败 + 版本变迁 + 失败原因），
    // 再弹一个只写「成功 N」的框是同一件事说两遍，还得让用户多关一次。
    if (closeBtn) {
      closeBtn.onclick = async () => {
        closeModal();
        await refreshBlocks(["skills"]);
        await runSkillCheckUpdates(null);
      };
    } else {
      await refreshBlocks(["skills"]);
      await runSkillCheckUpdates(null);
    }
  }

  // 单个升级（tag 点击 / kebab 菜单）：走统一模态（N=1）
  async function runSkillUpgrade(name) {
    await runSkillUpgradeModal([name]);
  }

  // 一键升级全部（v0.31.0：用户需求「一键升级全部 + 按顺序逐个 + 过程展示」）
  async function runSkillUpgradeAll() {
    if (!SKILL_UPDATES) {
      modalNotice("info", "提示", "请先点「检查更新」");
      return;
    }
    const outdated = Object.entries(SKILL_UPDATES)
      .filter(([, v]) => v.state === "outdated")
      .map(([n]) => n);
    // v0.31.1（用户实测「列表 2 个有更新，一键升级却 4 个」）第二道防线：
    // 只升级**技能列表里真实存在**的技能。检查结果可能含 lock 残留登记
    // （目录已不存在）。后端已把它们单列为 missing，不再计入 outdated，
    // 这里再按列表口径过滤一次：万一将来后端口径又变，界面也不会出现
    // 「弹框里有 N 个、列表里一个都看不到」的自相矛盾。
    const listNames = new Set(((SNAP && SNAP.skills && SNAP.skills.skills) || []).map(String));
    const ghost = outdated.filter((n) => !listNames.has(n));
    const upgradable = outdated.filter((n) => listNames.has(n));
    if (ghost.length) {
      modalNotice("warn", "请注意", `${ghost.length} 个技能已登记但目录不存在（安装失效），已从升级清单排除：${ghost.slice(0, 3).join("、")}${ghost.length > 3 ? " 等" : ""}`);
    }
    if (!upgradable.length) {
      modalNotice("ok", "已完成", "没有可升级的技能（均为最新或未知）");
      return;
    }
    await runSkillUpgradeModal(upgradable);
  }

  async function runMarketCheck(btn) {
    if (btn) { btn.disabled = true; btn.textContent = "检查中…"; }
    renderMarketProgress([{ text: "正在检查更新（只读，不会修改任何技能）", kind: "info" }]);
    try {
      const res = await runCli(["--market", "check", "--format", "json"], "检查技能更新：逐个查询上游（耗时取决于网络）");
      if (!res || res.code !== 0) {
        appendMarketProgress((res && res.stderr) || "检查失败", "err");
        return;
      }
      renderMarketUpdates(JSON.parse(res.stdout || "{}"));
    } catch (e) {
      appendMarketProgress("检查返回无法解析", "err");
    } finally {
      if (btn) { btn.disabled = false; btn.textContent = "检查更新"; }
    }
  }

  // 逐技能渲染检查结果。限流时明确说明，避免用户以为技能来源失效。
  function renderMarketUpdates(data) {
    renderMarketProgress([]);
    const s = data.summary || {};
    // v0.31.1：missing（lock 有登记、统一库里没有目录）单独报出来。此前它被
    // 算进「有更新」，于是这里说 4 个可升级、技能列表却只画得出 2 行。
    const missing = s.missing || 0;
    // v0.31.3：仓库形态（统一库本身是 git 工作区）的「待同步」单独报数。
    // 它和「有更新」的升级通道完全不同：前者要同步整个仓库，后者走 npx 重装。
    const repoPending = s.repo_outdated || 0;
    appendMarketProgress(
      `共 ${s.total || 0}：有更新 ${s.outdated || 0}，已最新 ${s.current || 0}，无法检测 ${s.unknown || 0}`
        + (repoPending ? `，仓库待同步 ${repoPending}` : "")
        + (missing ? `，登记失效 ${missing}` : ""),
      "info");
    if (repoPending) {
      appendMarketProgress(
        `有 ${repoPending} 个技能属于「整仓库来源」（统一库本身是 git 工作区），`
        + "上游比本地新。它们的升级方式是同步仓库，不走市场升级；这里的「升级」按钮对它们不适用，"
        + "所以不提供。",
        "warn");
    }
    if (missing) {
      appendMarketProgress(
        `有 ${missing} 个技能在 lock 里仍有登记但统一库中已无目录（安装已失效）。`
        + "它们没有内容可覆盖，不会出现在技能列表里，也无法升级；重新安装或清理登记后才能消除。",
        "warn");
    }
    if (s.rate_limited) {
      appendMarketProgress(s.hint || "GitHub 配额已用尽", "warn");
    }
    const el = $("market-results");
    if (el) el.innerHTML = "";
    if (el) { el.innerHTML = ""; el.className = "market-results list-rows"; }
    const updates = data.updates || [];
    if (!updates.length && el) {
      el.appendChild(marketEmpty("没有可检查的技能", "先在技能页安装技能，这里会显示它们与上游的差异"));
      return;
    }
    updates.forEach((u) => {
      const tag = u.state === "outdated" ? "有更新"
                : u.state === "current" ? "已最新"
                : u.state === "missing" ? "登记失效"
                : u.state === "repo_outdated" ? "仓库待同步" : "无法检测";
      const when = u.remote_commit ? `远端 ${u.remote_commit}` : (u.note || "");
      if (!el) return;
      // 状态进元信息行（颜色由 .list-meta 的语义类承担），操作固定在右侧，
      // 不再把"升级 xxx"这种带名字的长按钮塞进列表。
      // missing 不给「升级」按钮：没有本地内容可覆盖，点了只会得到一条失败。
      // repo_outdated 同理：npx 重装对「整仓库来源」的技能无效，会得到一条
      // 假失败（v0.31.3 起这类技能单独成态，正是为了不让它混进可升级集合）。
      const row = marketRow(u.name, when ? `${tag} · ${when}` : tag,
                            u.state === "outdated" ? "升级" : "",
                            "market-upgrade", "name", u.name);
      row.querySelector(".list-meta").classList.add(
        u.state === "outdated" || u.state === "repo_outdated" ? "is-warn"
          : u.state === "current" ? "is-ok"
          : u.state === "missing" ? "is-err" : "is-faint");
      el.appendChild(row);
    });
  }

  // 安装与升级必须二次确认：市场技能来自第三方仓库，存在供应链风险。
  /* 从市场面板卸载（2026-12-01）：包名形如 `owner/repo@skill`，
     卸载要用 **skill 段**（统一库里的目录名），不能把整串传给 npx ——
     那样 npx 找不到目标，或更糟：删错东西。 */
  async function confirmMarketUninstall(pkg) {
    if (!pkg) return;
    const name = String(pkg).split("@").pop();
    if (!name) { modalNotice("err", "操作失败", "无法从包名解析出技能名"); return; }
    const ok = await confirmModal(
      "卸载技能",
      `将从统一库移除「${name}」：撤掉各客户端对它的链接，并删除目录。\n\n`
        + "这一步不可逆（「删除（软删除）」那条路径才是移入 _trash 可找回的）。确定继续？",
      true, "卸载");
    if (!ok) {
      appendMarketProgress(`已取消卸载 ${name}`, "info");
      return;
    }
    if (!tauriInvoke) {
      modalNotice("warn", "请注意", "浏览器预览模式：写入需在桌面 App 内执行");
      return;
    }
    appendMarketProgress(`正在卸载 ${name}…`, "info");
    try {
      const res = await runCli(["--uninstall-skill", name, "--format", "json"]);
      if (!res) { appendMarketProgress("工具未能执行", "err"); return; }
      if (res.code !== 0) {
        appendMarketProgress(`卸载失败：${cliErrDetail(res)}`, "err");
        return;
      }
      let payload = null;
      try { payload = JSON.parse(stripAnsi(res.stdout || "")); } catch (e) { payload = null; }
      const remain = (payload && payload.verify && payload.verify.remaining) || [];
      if (remain.length) {
        appendMarketProgress(`命令成功但目录仍在：${remain.join("、")}`, "err");
        return;
      }
      appendMarketProgress(`已卸载 ${name}`, "ok");   // 不用 ✓ 符号：规范禁止 emoji 作图标
      // 已装清单变了：重绘市场结果（已装标记要跟着变），并刷新技能页
      paintMarketResults();
      refreshBlocks(["skills", "agents"]);
    } catch (e) {
      appendMarketProgress(`卸载返回无法解析：${e}`, "err");
    }
  }

  async function confirmMarketInstall(pkg) {
    if (!pkg) return;
    const msg = "确定要安装「" + pkg + "」吗？\n\n来源为第三方仓库，安装前请确认可信。";
    // Tauri ACL 不给 dialog:confirm，必须走 confirmModal
    if (!(await confirmModal("安装技能", msg, false, "安装"))) {
      appendMarketProgress(`已取消安装 ${pkg}`, "info");
      return;
    }
    executeMarketInstall(pkg);
  }

  async function confirmMarketUpgrade(name) {
    if (!name) return;
    const msg = "确定要升级「" + name + "」吗？\n\n将拉取上游最新版本并覆盖本地内容。";
    // Tauri ACL 不给 dialog:confirm，必须走 confirmModal
    if (!(await confirmModal("升级技能", msg, false, "升级"))) {
      appendMarketProgress(`已取消升级 ${name}`, "info");
      return;
    }
    executeMarketUpgrade(name);
  }

  async function executeMarketInstall(pkg) {
    appendMarketProgress(`正在安装 ${pkg}`, "info");
    const res = await runCli(["--market-install", pkg, "--yes", "--format", "json"], `安装 ${pkg}：拉取上游仓库`);
    reportMarketExec(res, `安装 ${pkg}`);
  }

  async function executeMarketUpgrade(name) {
    appendMarketProgress(`正在升级 ${name}`, "info");
    const res = await runCli(["--market-upgrade", name, "--yes", "--format", "json"], `升级 ${name}：拉取最新版本`);
    reportMarketExec(res, `升级 ${name}`);
  }

  function reportMarketExec(res, what) {
    if (!res || res.code !== 0) {
      appendMarketProgress(`${what} 失败：${(res && res.stderr) || "无输出"}`, "err");
      modalNotice("err", "操作失败", `${what} 失败`);
      return;
    }
    let ok = true;
    try {
      ok = JSON.parse(res.stdout || "{}").ok !== false;
    } catch (e) { ok = false; }
    appendMarketProgress(ok ? `${what} 完成` : `${what} 未生效（请在技能库中核对）`,
                         ok ? "ok" : "warn");
    modalNotice(ok ? "ok" : "err", ok ? `${what} 完成` : `${what} 未生效`, ok ? "" : "写入未生效，原配置已按安全链回滚。");
  }
// 路径修正（v0.39.0）：内置注册表的路径是厂商默认值，本机装到别处时需要能改。
// 之前完全没有入口（用户：「这个功能是否缺失了」）——确实是缺失。
// 弹框只编辑**路径类字段**，保存时逐字段调 --set-tool-path / --reset-tool-path，
// 清空某个字段 = 恢复内置默认值。
// ---------------- 共享约束（v0.40.0） ----------------
// 三个动作：保存内容 / 检查同步 / 同步到全部。
// 检查是只读的（--shared-rules-audit），同步才写文件，且逐 Agent 独立成败。




// v0.46.7：审计快照的落地与渲染单独拆出来，便于 refreshRulesData 并行取数后一次渲染。





// ---------------- MCP 条目分类详情（旧通道 / 未纳管 / 已挂载） ----------------

// ---------------- add IDE / API ----------------

// ---------------- skills dir / merge ----------------

// ---------------- 配置导入/导出（v0.30.0 #3，设置页「通用」卡片） ----------------
// 读写一律经 CLI；导出是写新文件（低风险），导入改配置（先 confirmModal 说明
// 合并语义，再 runTaskModal 走异步写流）。路径为空时就地 toast，不弹任务模态。


// ---------------- iCloud 完整备份（2026-11-16，设置页「通用」卡片） ----------------
// 与配置导出刻意分开：导出脱敏（换机/分享），备份含明文密钥（灾难恢复）。
// 读写一律经 CLI；恢复是写操作，先 confirmModal 强确认再 runTaskModal。
// 备份列表的相对时间。不显示绝对时间戳（2026-11-16 用户要求），
// 但恢复前仍需要「哪份更新」这个判断依据，所以用相对时间而非干脆不显示。






// 合并预览分页状态（临时，仅存于当前打开的预览框）
// 每页 8 行，避免弹窗默认出现垂直滚动条
let MERGE_PAGE_SIZE = loadPageSize("merge");
let _mergePage = 1;





// ---------------- 端点凭据（auth_mode，v0.31.4 之后） ----------------
// 单一事实来源：模式取值与中文标签。后端 core/auth_secret.py 的 AUTH_MODES 必须
// 与这里的键一一对应（tests/test_dashboard_auth_ui.py 守住这条一致性）。
// 端点当前的凭据模式（缺省 = token，与后端 normalize_auth_mode 一致）

// 端点库「认证」列：模式名 + 是否已配置。**只读元信息，不含任何凭据值**。

// 凭据来源输入区的字段：模式 → { 输入框 id 后缀, 参数名, 占位符, 标签 }
const AUTH_SOURCE_FIELDS = {
  env: { arg: "--endpoint-auth-env", label: "环境变量名", placeholder: "HERMES_MCP_AUTH_TOKEN", hint: "客户端启动环境中必须存在该变量" },
  keychain: { arg: "--endpoint-auth-keychain", label: "钥匙串服务名", placeholder: "hermes-unified-mcp", hint: "macOS 登录钥匙串中的条目名" },
  file: { arg: "--endpoint-auth-file", label: "凭据文件路径", placeholder: "~/.config/skill-mcp-studio/mcp-token", hint: "建议权限 0600，内容为纯 token" },
};

// 生成「认证方式」选块 + 随模式切换的来源输入行。prefix 区分新增(ep)/编辑(ee)两个弹窗。

// 绑定认证方式联动：token 显示输入框，引用型显示来源输入行 + 状态。
// onModeChange(mode) 由调用方决定额外行为（如清空明文输入）。

// 读取当前弹窗里选中的认证方式与来源值

// 「检测来源」：调 --auth-secret-status，把结果渲染成状态胶囊。
// check=true 时才真正读内容（钥匙串会弹授权，属于用户主动点击，符合预期）。

// ---------------- 端点测试辅助 ----------------

// 表内「测试」按钮：对已保存端点发起探测，结果用专门的对话框展示




// ---------------- global delegation ----------------
const skillFilterEl = $("skill-filter");
if (skillFilterEl) {
  // S11：输入即重建整张技能表（每键一次 DOM 重建 + 计数重算）。加 120ms debounce
  // 合并连续击键；用 setTimeout 而非 requestAnimationFrame，因为这里要的是
  // 「停下来之后再渲染」，而不是每帧渲染一次。
  let skillFilterTimer = null;
  skillFilterEl.addEventListener("input", () => {
    if (skillFilterTimer) clearTimeout(skillFilterTimer);
    skillFilterTimer = setTimeout(renderSkillList, 120);
  });
}

document.addEventListener("click", (e) => {
  if (e.target.classList && e.target.classList.contains("modal-backdrop")) {
    closeModal();
    return;
  }
  const homeLink = e.target.closest("[data-open-url]");
  if (homeLink) { openExternal(homeLink.dataset.openUrl); return; }
  // 分页点击由 renderSkillPager 自己绑定（统一到 paginationBar 的 [data-sp] 协议）。
  const kebab = e.target.closest(".kebab");
  if (kebab) {
    if (kebab.classList.contains("skill-kebab")) { toggleSkillMenu(kebab, kebab.dataset.skill); return; }
    toggleAgentMenu(kebab, kebab.dataset.name);
    return;
  }
  const nestToggle = e.target.closest("[data-toggle-nest]");
  if (nestToggle) {
    const name = nestToggle.dataset.toggleNest;
    const targets = document.querySelectorAll(`[data-nest-of="${CSS.escape(name)}"]`);
    const opening = nestToggle.getAttribute("aria-expanded") !== "true";
    targets.forEach((t) => { t.hidden = !opening; });
    nestToggle.setAttribute("aria-expanded", opening ? "true" : "false");
    nestToggle.classList.toggle("open", opening);
    // 高亮所属的父行/父卡片，明确「展开的内容归这个目录」
    document.querySelectorAll(`[data-skill="${CSS.escape(name)}"]`).forEach((row) => {
      row.classList.toggle("nesting-open", opening);
    });
    return;
  }
  // 「在访达中显示」优先：同一行里它和复制按钮是并列的两个元素，
  // 先判 reveal 再判 copy，避免复制按钮抢到 reveal 的点击。
  const ppReveal = e.target.closest(".path-pop [data-reveal]");
  if (ppReveal) { revealPath(ppReveal.dataset.reveal); return; }
  const ppCopy = e.target.closest(".path-pop [data-copy], .skill-card [data-copy]");
  if (ppCopy) { copyTextToClipboard(ppCopy.dataset.copy); return; }
  if (e.target.closest(".path-pop")) return;
  const popItem = e.target.closest(".pop-menu [data-pm]");
  if (popItem) { runAgentMenu(popItem.dataset.pm, popItem.dataset.name); return; }
  const skPopItem = e.target.closest(".pop-menu [data-spm]");
  if (skPopItem) { runSkillMenu(skPopItem.dataset.spm, skPopItem.dataset.skill); return; }

  if (e.target.closest(".pop-menu") || e.target.closest(".palette")) return;
  // 点弹窗的遮罩（而不是弹窗卡片本身）即关闭：这是弹窗最基础的肌肉记忆。
  // 只能在这里判 id，不能给遮罩挂 data-action —— 那样卡片内部的普通点击
  // 也会 closest 到遮罩，导致"点哪都关"。
  if (e.target.id === "insight-panel") { toggleInsightPanel(false); return; }
  const upgBtn = e.target.closest("[data-skill-upgrade]");
  if (upgBtn) { runSkillUpgrade(upgBtn.dataset.skillUpgrade); return; }
  const goto = e.target.closest("[data-goto]");
  if (goto) { switchPage(goto.dataset.goto); return; }
  const act = e.target.closest("[data-action]");
  if (act) {
    const a = act.dataset.action;
    // 先收起已打开的浮层再分发（评审「轻微」项）。
    // 原实现的 closePop() 在处理器**末尾**，而 data-action 分支里大量
    // 提前 return → 点了菜单项后菜单不关，视觉上像「没生效」。
    // 放在入口处一次处理，不再依赖每个分支记得写。
    //
    // ## 2026-12-14 修：收起浮层不能吞掉本次动作
    // 上一版把 closePop() 写成了 if/else 链的**第一个分支**：
    //     if (#pop-root 有内容) closePop();
    //     else if (a === "diag-run") diagRun();   ← 永远走不到
    // 只要 #pop-root 里有任何残留（命令面板刚关、路径浮层、kebab 菜单），
    // 点击**所有** data-action 都只关浮层、不执行动作，而且不报任何错。
    // 真机表现就是「点开始诊断没反应」，排查时极易误判成 IPC 故障。
    // 现在：浮层该关就关，动作照常分发 —— 一次点击只被消费一次。
    if ($("pop-root") && $("pop-root").innerHTML) closePop();
    if (a === "git-source-check") runGitSourceAction("检查 Git 源更新", ["--check-git-sources", "--format", "json"], "检查完成");
    else if (a === "git-source-pull") runGitSourceAction("拉取 Git 源（仅快进）", ["--pull-git-sources", "--format", "json"], "拉取完成");
    else if (a === "git-source-merge-pull") runGitSourceAction("拉取 Git 源（允许合并）", ["--pull-git-sources", "--git-merge", "--format", "json"], "拉取完成");
    else if (a === "git-source-commit") openCommitGitSourceModal();
    else if (a === "git-source-push") runGitSourceAction("推送 Git 源", ["--push-git-sources", "--format", "json"], "推送完成");
    else if (a === "git-source-add") openAddGitSourceModal();
    else if (a === "prune-skill-lock") openPruneSkillLockModal();
    else if (a === "prune-skill-backups") openPruneSkillBackupsModal();
    else if (a === "refresh-rules") loadRules();
    else if (a === "view-rules") openRulesModal(act.dataset.client, parseInt(act.dataset.index || "0", 10));
    else if (a === "list-rules") togglePathPop(act, "rules");
    else if (a === "shared-rules-save") saveSharedRules();
    else if (a === "shared-rules-audit") auditSharedRules();
    else if (a === "shared-rules-apply") applySharedRules(act.dataset.client || "");
    else if (a === "shared-rules-toggle") toggleSharedRules(act.dataset.client, act.dataset.on === "1");
    else if (a === "git-source-remove") confirmRemoveGitSource(act.dataset.id);
    else if (a === "git-source-set-primary") setPrimaryGitSource(act.dataset.id);
    else if (a === "add-agent") renderAddPanel();
    else if (a === "refresh-audit") refreshWithBtn(act);
    // MCP 页刷新：与其它页同一个 refreshWithBtn（禁用按钮 → 重新拉快照 → 提示）。
    // 单独一个 action 名而不是复用 "refresh"，是为了让「哪一页的哪个按钮」
    // 在测试里可定位（tests/test_gui_dashboard_structure.py 断言每页都有入口）。
    else if (a === "refresh-mcp") refreshWithBtn(act);
    // MCP 服务市场（2026-12-02）
    else if (a === "open-mcp-market") toggleMcpMarketPanel();
    else if (a === "mcp-market-close") toggleMcpMarketPanel(false);
    else if (a === "mcp-market-search") loadMcpMarket("search");
    else if (a === "mcp-market-featured") { MCP_MARKET.loaded = false; loadMcpMarket("featured"); }
    else if (a === "mcp-market-install") mcpMarketInstall(act.dataset.name);
    // 语言包（2026-12-03）
    else if (a === "locale-template") exportLocaleTemplate();
    else if (a === "locale-import") importLocalePack();
    else if (a === "rescan") doRescan(act);
    else if (a === "refresh") refreshWithBtn(act);
    else if (a === "skills-more") toggleSkillsMoreMenu(act);
    else if (a === "refresh-skills") refreshWithBtn(act);
    else if (a === "open-insight") toggleInsightPanel();
    else if (a === "insight-close") toggleInsightPanel(false);
    // 只有这一个按钮会绕过缓存重跑；面板打开与定时任务一律用缓存结果。
    else if (a === "insight-force") runSkillInsight(act, { force: true });
    else if (a === "insight-window") {
      // 窗口是统计与建议共同的口径，切一次两份结论一起换。
      USAGE_DAYS = parseInt(act.dataset.win || "30", 10);
      setSegActive($("insight-seg"), USAGE_DAYS);
      // 换窗口同样先吃缓存：看另一个窗口不该再等一分钟。
      const hit = readInsightCache(USAGE_DAYS);
      if (hit) {
        applyInsight(hit.data, hit.ts);
        if (!insightCacheFresh(hit)) runSkillInsight(null, { silent: true, busy: false });
      } else {
        USAGE_DATA = null;
        ADVICE_DATA = null;
        // 视图必须一起清空：只清数据会留下上一次渲染的卡片，
        // 那些按钮点下去时数据已为 null，表现为"点了只闪一下没反应"。
        const uo = $("usage-results"), ao = $("advice-results");
        if (uo) uo.innerHTML = "";
        if (ao) ao.innerHTML = "";
        setInsightStatus("正在统计… 该窗口还没有数据，需要通读会话日志");
        runSkillInsight(null, { silent: false, busy: false });
      }
    }
    else if (a === "usage-expand") {
      const box = act.dataset.target ? document.getElementById(act.dataset.target) : null;
      if (box) {
        const folded = box.classList.toggle("collapsed");
        act.textContent = folded ? act.dataset.more : act.dataset.less;
      }
    }
    else if (a === "insight-tab") setInsightTab(act.dataset.insightTab)
    else if (a === "merge-group") {
      runMergeGroup(act.dataset.keep, (act.dataset.fold || "").split(",").filter(Boolean), act);
    }
    else if (a === "merge-all") runMergeAll(act)
    else if (a === "open-market") toggleMarketPanel();
    else if (a === "open-provenance") toggleProvenancePanel();
    else if (a === "provenance-close") toggleProvenancePanel(false);
    else if (a === "provenance-refresh") loadProvenance();
    else if (a === "market-close") toggleMarketPanel(false);
    else if (a === "market-search") runMarketSearch(act);
    else if (a === "market-quick") runMarketQuick(act.dataset.q || "");
    else if (a === "market-sources-toggle") toggleMarketSourcesInline(act);
    else if (a === "market-check") runMarketCheck(act);
    else if (a === "market-filter") setMarketFilter(act.dataset.mfilter || "all");
    else if (a === "market-sort") setMarketSort(act.dataset.msort || "installs");
    else if (a === "skill-check-updates") runSkillCheckUpdates(act);
    else if (a === "skill-upgrade-all") runSkillUpgradeAll();
    else if (a === "market-install") confirmMarketInstall(act.dataset.pkg);
    else if (a === "market-uninstall") confirmMarketUninstall(act.dataset.pkg);
    else if (a === "market-repo-pick") confirmRepoInstall(act.dataset.src, false);
    else if (a === "market-repo-all") confirmRepoInstall(act.dataset.src, true);
    else if (a === "market-repo-select-all") toggleRepoChecks(true);
    else if (a === "market-repo-select-none") toggleRepoChecks(false);
    else if (a === "market-upgrade") confirmMarketUpgrade(act.dataset.name);
    else if (a === "reprobe") reprobeEndpoints(act);
    // 「检查端点连通性」走独立出口，与审计刷新（refresh-audit）完全分开。
    else if (a === "endpoint-check") reprobeEndpoints(act);
    else if (a === "fix-all") fixAllSkillsMcp();
    else if (a === "set-dir") openUnifiedDirModal();
    else if (a === "export-config") exportConfigAction();
    else if (a === "import-config") importConfigAction();
    else if (a === "icloud-backup") icloudBackupAction();
    else if (a === "restore-icloud-backup") restoreIcloudBackupAction(act.dataset.id);
    else if (a === "prune-icloud-backups") pruneIcloudBackupsAction();
    else if (a === "merge") openMergePreview();
    else if (a === "add-endpoint") openAddEndpointModal();
    else if (a === "edit-endpoint") openEditEndpoint(act.dataset);
    else if (a === "check-credential") checkEndpointCredential(act.dataset.key);
    else if (a === "store-credential") openStoreCredentialModal(act.dataset.key);
    else if (a === "rm-endpoint") removeEndpoint(act.dataset.key);
    else if (a === "test-endpoint") testStoredEndpoint(act.dataset.key);
    else if (a === "agent-detail") showAgentDetail(act.dataset.name);
    else if (a === "fix-skills") fixSkillsFor(act.dataset.name);
    else if (a === "fix-mcp") fixMcpFor(act.dataset.name);
    else if (a === "cleanup-config") cleanupConfigFor(act.dataset.name);
    else if (a === "clean-legacy") cleanLegacyMcp(act.dataset.name);
    else if (a === "run-snapshot") runSnapshot();
    else if (a === "overview-snapshot") runOverviewSnapshot();
    else if (a === "change-detail") switchPage("changes");
    else if (a === "refresh-dsh") loadDshPlugins();
    else if (a === "dsh-manage-profiles") openDshProfileManager();
    else if (a === "ai-save") aiSaveConfig(true);
    else if (a === "ai-probe") aiProbeSpec();
    else if (a === "diag-run") diagRun();
    else if (a === "diag-copy") diagCopy();
    else if (a === "ai-refresh-spec") aiRefreshSpec();
    else if (a === "ai-test") aiTestConnection();
    else if (a === "ai-load-models") aiLoadModels();
    else if (a === "recheck-cli") {
      /* 重新检测 CLI（2026-12-08）：装完后不必重启 App。
         ## 两条路径共用
         · 引导浮层的「已安装，重新检测」—— 成功后浮层消失、数据加载
         · 设置页的「检测」—— 只更新状态文字，不重载整页
         用 `inDetail` 区分：设置页里不该把整页刷掉。 */
      _CLI_MISSING = false;
      _CLI_MISSING_MSG = "";
      const state = $("ai-cli-state");
      if (state) {
        state.className = "ai-cli-state";
        state.textContent = "检测中…";
        runCli(["--version", "--format", "json"]).then((res) => {
          const parsed = res && res.code === 0 ? res : null;
          let ver = "";
          try { ver = parsed ? (JSON.parse(stripAnsi(parsed.stdout || "{}")).full || "") : ""; }
          catch (e) { ver = ""; }
          state.className = "ai-cli-state " + (parsed ? "ok" : "bad");
          state.textContent = parsed ? (ver || "可用") : "未检测到";
        });
        return;
      }
      hideCliSetup();
      loadManagement();
    }
    else if (a === "open-cli-docs") {
      openExternal("https://github.com/oswaldhill/skill-mcp-studio#安装");
    }
    else if (a === "advisor-inventory") advisorLoadInventory();
    else if (a === "advisor-advise") advisorRun("advise");
    else if (a === "advisor-organize") advisorRun("organize");
    else if (a === "adv-install") advisorInstall(act.dataset.pkg);
    else if (a === "adv-upgrade") advisorUpgrade(act.dataset.name);
    else if (a === "adv-locate") advisorLocate(act.dataset.name);
    /* 「全部安装」：逐个串行安装（不并行 —— 每条都要拉仓库、改链接，
       并行会争抢统一库的写锁）。单个失败不中断，最后汇总。 */
    else if (a === "adv-install-all") advisorInstallAll(act.dataset.pkgs);
    /* 「复制清单」：把当前结果里的包名逐行复制，便于贴到别处 */
    else if (a === "adv-copy-list") {
      const pkgs = [];
      document.querySelectorAll("#advisor-body .adv-item-h b").forEach((b) => {
        const v = (b.textContent || "").trim();
        if (v && !v.startsWith("（")) pkgs.push(v);
      });
      if (!pkgs.length) { modalNotice("info", "提示", "当前没有可复制的包名"); return; }
      copyTextToClipboard(pkgs.join("\n"));
    }
    else if (a === "advisor-feedback") advisorSendFeedback();
    else if (a === "adv-hint") {
      const inp = $("adv-feedback");
      if (inp) { inp.value = act.dataset.text || ""; inp.focus(); }
    }
    else if (a === "adv-clear") advisorClearChat();
    else if (a === "adv-copy") {
      const idx = parseInt(act.dataset.mi || "-1", 10);
      const h = ((ADVISOR_PREFS || {}).history || [])[idx];
      if (h) copyTextToClipboard(h.text || "");
    }
    /* 确认执行（2026-12-10）。
       ## 为什么「点确认」等于「再发一次消息」
       后端的工具执行发生在 `--ai-feedback` 调用里，而那一轮已经结束了。
       所以这里把待确认的调用存进 `ADVISOR_PENDING_TOOL`，
       再调用一次 `advisorSendFeedback()` —— 它会带上 `--ai-confirm-tool`，
       后端看到就直接真执行（不再走模型决策）。
       ## 为什么要一句占位文本
       `advisorSendFeedback` 从输入框读文本，空文本会被入口挡掉。
       这里填一句可读的描述，正好也让历史里留下「用户确认了」这条记录。 */
    else if (a === "adv-feedback-vote") {
      /* 赞踩：记到偏好里，下次分析可作为「哪些建议受欢迎」的弱信号。
         不弹框 —— 点赞是轻交互，弹框反而打断。 */
      const vote = act.dataset.vote === "up" ? "up" : "down";
      act.classList.toggle("on", true);
      runCli(["--ai-vote", vote, "--format", "json"]).catch(() => {});
    }
    else if (a === "advisor-settings") { switchPage("settings"); switchSettingsTab("general"); }
    else if (a === "ai-toggle") aiToggleEnabled(act.dataset.enabled !== "1");
    else if (a === "dsh-profile-delete") deleteDshProfile(act.dataset.name);
    // DSH 插件市场（2026-12-02）
    else if (a === "open-dsh-market") toggleDshMarketPanel();
    else if (a === "dsh-market-close") toggleDshMarketPanel(false);
    else if (a === "dsh-market-search") searchDshMarket();
    else if (a === "dsh-market-refresh") { DSH_MARKET.loaded = false; loadDshMarket(true); }
    else if (a === "dsh-market-cat") {
      setDshMarketCategory(act.dataset.dshCat || "");
      // 分类切换是纯前端过滤（毫秒级），用 toast 告知当前口径
      /* 分类切换是纯前端过滤，不弹框会显得「点了没反应」；但弹框又太重。
         折中：在结果区顶部那行计数里带上当前分类（见 paintDshMarket），
         不加交互噪音。这里不弹任何东西 —— 列表本身变了就是反馈。 */
    }
    else if (a === "dsh-plugin-install") dshPluginInstall(act.dataset.name);
    else if (a === "dsh-plugin-uninstall") dshPluginUninstall(act.dataset.name, act.dataset.profile);
    else if (a === "ignore-change") ignoreChange(act.dataset.dim, act.dataset.name, act.dataset.type);
    else if (a === "show-mcp-class") showMcpClass(act.dataset.name, act.dataset.class);
    else if (a === "remove-mcp-entry") removeMcpEntry(act.dataset.name, act.dataset.key, act.dataset.high === "1", act.dataset.reason);
    else if (a === "remove-mcp-class") removeMcpClassEntries(act.dataset.name, act.dataset.class);
    else if (a === "show-config-backups") showConfigBackups(act.dataset.name);
    else if (a === "restore-config-backup") restoreConfigBackup(act.dataset.name, act.dataset.path);
    else if (a === "skill-backup") backupSkill(act.dataset.skill);
    else if (a === "skill-export") exportSkill(act.dataset.skill);
    else if (a === "skill-rename") openRenameSkillModal(act.dataset.skill);
    else if (a === "skill-delete") confirmDeleteSkill(act.dataset.skill);
    return;
  }
  const card = e.target.closest(".skill-card, .skill-row");
  if (card && card.dataset.skill) showSkillDetail(card.dataset.skill);
  // 点击任何非菜单区域（空白、卡片、其它控件后未 return 的路径）都收起弹出菜单。
  if ($("pop-root") && $("pop-root").innerHTML) closePop();
});

// U-1: 技能行/卡用 role="button" + tabindex="0"，须补 Enter/Space 键盘触发查看详情。
document.addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  const t = e.target.closest(".skill-card, .skill-row");
  if (!t || !t.dataset.skill) return;
  // 焦点落在卡片内嵌的真实交互控件（kebab/展开切换/官网链接等）时交由它们自身的
  // 原生按钮/链接键盘行为，本处理器只服务「整行等效按钮」的查看详情动作。
  if (e.target.closest("button, a, [data-open-url], [data-toggle-nest]")) return;
  e.preventDefault();
  showSkillDetail(t.dataset.skill);
});

// P1（v0.51.0）：`role="button"` + `tabindex="0"` 的元素必须能被键盘触发。
//
// 此前只有「技能行/卡」和「Agent 表行」各自绑了 keydown，而 `.tag-upgradable`
// （可点击升级）虽然声明了 role=button + tabindex=0，却**只绑了 click** ——
// Tab 能聚焦到它，但按 Enter/Space 毫无反应，是典型的「看起来可操作、实际键盘
// 用不了」。这类元素还会继续增加，逐个绑 keydown 必然漏，故改成**统一委托**：
// 只要带 data-skill-upgrade 就按原生按钮语义派发一次 click，
// 复用既有 click 处理器，不重复维护第二套动作逻辑。
document.addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== " ") return;
  const upg = e.target.closest("[data-skill-upgrade]");
  if (!upg) return;
  // 空格默认滚动页面，必须拦掉；Enter 在 span 上无默认动作，拦掉无害。
  e.preventDefault();
  // 直接派发 click 而不是再调一次 runSkillUpgrade：动作只有一处实现，
  // 避免「键盘路径与鼠标路径行为漂移」（此前多个缺陷源于双份逻辑）。
  upg.click();
});

// ---------------- Agent 卡片 kebab 溢出菜单 ----------------
// 链接形态的可读名称：root/per_skill 都表示「通过软链接/快捷方式链接到统一技能目录」。

// 「约束」列待处理判定（v0.44.1，用户：「前面黄色的约束我怎么进行修复？」）。
//
// 黄色 = 有约束文件，但里面没有当前的共享约束内容。此前菜单里只有「修复 Skills / 修复
// MCP」，约束这一项只能靠命令行，菜单里找不到入口。
//
// 判定与列表单元格同源，避免「格子是黄的但菜单说不用修」这种自相矛盾：
//   - 该客户端没有官方约定的约束文件（格子是「·」）→ 不修（没地方可写）
//   - 有约定路径但文件都不存在 → **仍然要修**（v0.46.9：写入会新建文件）
//   - 至少一个文件存在，且共享内容非空、该 Agent 未达标 → 需要修复


// S7：触发按钮声明了 aria-haspopup="menu"，弹层就必须真是菜单语义 ——
// 否则读屏不会进入菜单模式（打开后焦点也不进入，键盘用户要自己 Tab 过去）。
// 统一在 innerHTML 构造完成后补 role，并把焦点送入第一项。


// 技能回滚（v0.31.1 GUI 入口）。数据层是 --list-skill-backups /
// --skill-rollback；界面按「有备份才可回滚」给反馈，不留死路。
// 与升级流程共用 cfm-card 家族的确认语义（danger 按钮 + 明确代价说明）。




// 把一个 Agent 的共享约束写进它的约束文件（v0.44.1）。
//
// 用户：「前面黄色的约束我怎么进行修复？」——此前只有命令行 `--shared-rules-apply`，
// 菜单里没有入口。找到最优解不是让用户去开终端：菜单里直接给「写入共享约束」。
//
// 与 Skills / MCP 修复同一套交互：先确认（说明会改哪个文件、会先备份），
// 再走 runTaskModal 显示真实步骤，最后用 modalNotice 报结果。

// 约束相关数据的统一刷新（v0.46.7）：先并行拉「约束文件清单」与「共享审计」，
// 再一次性重渲染 —— 此前是 loadRules → loadSharedRules → auditSharedRules 串行
// await 三次 CLI 调用，弹框关掉后还要再等两轮进程启动，用户反馈「刷新太慢」。



// ---------------- MCP 条目删除 / 批量清理 / 从备份恢复（阶段五） ----------------

/**
 * 把 `--format json` 的 MCP 结果转成 runTaskModal 契约。
 *
 * Task 6 已把 4 个新命令放进「阶段五早返回」组，带 `--format json` 时 stdout 是
 * 纯 JSON，故这里直接 JSON.parse，不再做 legacy 路径那种 stdout 字符串匹配。
 * status 取值：updated / unchanged / refused / missing / unsupported / error / dry-run。
 */


// 缓存最近一次 diff，供「修复 / 保持」按钮取变更指纹（避免二次请求）
let LAST_DIFF = null;

/** 概览页「最近变更」卡片：跑一次对比并把结果摊开（不必先跳页）。

与 renderChangesResult 的分工：后者是完整详情页（逐条列出、可修复/保持），
这里只给**结论与量级**，细节交给「查看详情」。首屏不该被 20 条变更占满。
*/



/** 「保持」：把一条变更加入忽略清单，然后刷新面板。 */







// ---------------- sample (browser preview) ----------------
// 仅浏览器直开（无桌面壳、无本地 overlay）时用于预览渲染的「未配置」初始态：
// 无端点、无客户端挂载、无探活结论——真实数据由桌面壳注入的 --management 快照提供。
const SAMPLE_MGMT = {
  kind: "management", active_profile: "",
  app: { name: "Skill MCP Studio", version: "0.60.0", build: 247, build_number: 247, semver_ok: true, full: "v0.60.0 (build 247)" },
  settings: {
    active_profile: "",
    unified_skills_dir: "~/.skills-manager/skills",
    auto_discover: { enabled: true, scan_paths: ["~/.config/*/skills", "~/.*/skills"], exclude_paths: [] },
    endpoints: [],
  },
  agents: [
    { name: "Codex", type: "AI Agent", installed: true, mcp_attach: [], skills_compliant: true, skill_link_form: "per_skill", expanded_paths: ["~/.codex/skills"] },
    { name: "Claude", type: "AI Agent", installed: true, mcp_attach: [], skills_compliant: true, skill_link_form: "root", expanded_paths: ["~/.claude/skills"] },
    { name: "Cursor", type: "AI IDE", installed: true, mcp_attach: [], skills_compliant: false, skill_link_form: "mixed", expanded_paths: ["~/.cursor/skills"] },
    { name: "Windsurf", type: "AI IDE", installed: false, mcp_attach: [], skills_compliant: false, skill_link_form: "n/a", expanded_paths: [] },
  ],
  skills: { unified_dir: "~/.skills-manager/skills", skill_count: 3, skills: ["memory_basic", "pixel_art", "search"], skill_meta: { memory_basic: { name: "memory_basic", description: "强制性的跨终端记忆同步系统。使用 NAS Hermes Gateway 的中央记忆网格。" }, pixel_art: { name: "pixel_art", description: "Convert images into retro pixel art with hardware-accurate palettes and animate them into short videos." }, search: { name: "search", description: "语义检索本地技能与 MCP 能力的统一入口。" } }, clients_states: [ { name: "Codex", states: { memory_basic: "enabled", pixel_art: "enabled", search: "disabled" } }, { name: "Claude", states: { memory_basic: "enabled", pixel_art: "disabled", search: "enabled" } }, { name: "Cursor", states: { memory_basic: "disabled", pixel_art: "enabled", search: "enabled" } }, { name: "Windsurf", states: {} } ] },
  mcp: {
    endpoints: [],
    clients: [],
    endpoint_status: {},
  },
};

// S12：全局错误兜底。此前任何未捕获异常都只落在 devtools 控制台 ——
// 页面表现为「某个区块一直空着」，用户完全无从判断是没数据还是出错了。
// 这里显式提示并保留控制台堆栈（不吞异常）。
window.addEventListener("error", (ev) => {
  console.error("[global error]", ev.error || ev.message);
  try { modalNotice("err", "操作失败", "页面出现未处理的错误：" + ((ev.error && ev.error.message) || ev.message)); }
  catch (_) { /* toast 自身失败时不再抛出，避免递归 */ }
});
window.addEventListener("unhandledrejection", (ev) => {
  const r = ev.reason;
  console.error("[unhandled rejection]", r);
  try { modalNotice("err", "操作失败", "后台操作失败：" + ((r && r.message) || r)); }
  catch (_) { /* 同上 */ }
});

// startup
// 语言必须在任何渲染之前就位：导航与页标题带 data-i18n，
// 晚一步加载会先闪一下中文再切成目标语言。
// 语言代码来自快照的 settings.language —— 所以先 await 一次快照。
(async () => {
  /* 等页面 load 完成再开始（2026-12-14）
     ## 为什么必须等
     实测证据（同一份构建产物，170 秒内 0.3 秒间隔采样 CLI 子进程）：
       · 启动 IIFE 里同步发出的 `--management` / `--locale-bundle` —— **一次都没到 Rust**
       · 8 秒后 `setTimeout` 触发的 `--skill-insight` —— 正常
       · 63 秒后 `loadPatrolSettings` 的 `--get-setting` —— 正常
     也就是说，`invoke` 在页面 load 之前发出时会被**静默丢弃**（不 reject，
     Promise 永不 settle），load 之后才可靠。`<script src="app.js" defer>` 在
     DOMContentLoaded 之前就执行，正好落在不可用窗口里。
     ## 为什么不是只靠重试
     重试能自愈，但每次失败都要等满超时，首屏会白屏几十秒。等 load 是一次性
     成本（几百毫秒），让第一次调用就落在可靠区间。重试作为第二道保险保留。 */
  /* 等一小会儿再开始（2026-12-14）
     ## 为什么不用 window.load
     试过 `await load 事件`，结果整个启动流程**一次都没往下走**（诊断留痕里只有
     8 秒后 setTimeout 触发的 `--skill-insight`，探针与 `--management` 一次都没
     发生）。说明在这套 WKWebView 里 `load` 不保证触发，等它等于把启动流程挂死。
     改成固定短延迟：既避开"页面刚解析完"的窗口，又不会因为某个事件不触发而卡死。 */
  await new Promise((r) => setTimeout(r, 800));

  /* IPC 就绪探针（2026-12-14）
     ## 为什么光等 load 不够
     加了 load 等待之后仍然复现：页脚继续停在 `…`。而采样显示 `--skill-insight`
     （8 秒后 setTimeout 触发）与 `--get-setting`（更晚）都能到 Rust —— 说明通道
     不是"永久坏"，而是**冷启动后要几秒才就绪**。这期间发出的 `invoke` 被静默
     丢弃，Promise 永不 settle。
     ## 做法
     用一个只读、无副作用、输出极小的 `--version` 当探针，轮询到成功为止，
     然后再跑真正的启动流程。这样第一次 `--management` 就落在可靠区间。
     ## 为什么直接调 tauriInvoke 而不走 runCli
     runCli 失败会 `showBanner("err", ...)`；探针在就绪前必然失败几次，
     走它会在首屏刷出一串"命令执行失败"横幅，把真正的故障信息淹掉。
     ## 上限
     30 轮 × 1.6 秒 ≈ 48 秒封顶。实测通常在 8 秒内就绪；探针全部失败时
     后续流程照常走，由 runCli 的超时与重试兜底。 */
  if (tauriInvoke) {
    // 只在真有 IPC 桥时探测。测试桩 / 浏览器预览里没有 tauriInvoke，
    // 若仍进循环，每轮都会因调用未定义而抛错并被吞掉，白等 8 轮 × 400ms，
    // 把后面的 renderAll 拖到断言之后 —— 表现为「设置页缺少面板」。
    for (let probe = 0; probe < 8; probe++) {
      try {
        const ok = await Promise.race([
          tauriInvoke("run_cli", { args: ["--version", "--format", "json"] }),
          new Promise((_, reject) => setTimeout(() => reject(new Error("probe timeout")), 5000)),
        ]);
        if (ok) break;
      } catch (e) { /* 通道还没就绪，继续等 */ }
      await new Promise((r) => setTimeout(r, 400));
    }
  }

  // dialog 的 ESC 统一走 closeOverlay（必须在 IIFE 内调用）
  try { _bindDialogCancel(); } catch (e) { /* 早期调用时 DOM 可能未就绪 */ }
  // 交互埋点（只落本地，不联网）
  try { initClickLog(); } catch (e) { /* 埋点失败绝不影响启动 */ }
  /* 启动首屏的快照调用（2026-12-14 收紧超时）
     ## 为什么单独给它更短的超时
     它挡在 `renderAll()` 前面：拿不到就整页空白。冷启动时这个 IPC 可能丢失
     （见 runCli 上方的注释），沿用默认 60 秒会让用户对着一屏静态 HTML 干等一分钟。
     15 秒足够区分「慢」与「丢了」；超时后用基准语言继续启动，界面至少能渲染出来。 */
  try {
    const res = await runCli(["--management", "--format", "json"], null, { timeoutMs: 10000, retries: 2 });
    if (res && res.code === 0) {
      const snap = JSON.parse(stripAnsi(res.stdout || "{}"));
      setI18nCode(((snap.settings || {}).language) || "zh");
    }
  } catch (e) { /* 取不到就用基准语言 */ }
  // **必须先加载完字典再渲染**（2026-12-03 真机踩过）：
  // 之前 loadManagement() 与 loadI18n() 并发跑，而统计卡是渲染时用
  // `t("stat.xxx")` 拼的 —— 字典还没到时 t() 返回键名，界面就显示
  // `stat.managedClients` 这样的裸键名。
  // observer 只能修 data-i18n 标记，修不了这种「拼进 innerHTML 的字符串」。
  await loadI18n();
  // 启动自动兜底：此后任何 DOM 变化都会补一次 i18n。
  startI18nObserver();
  // 字典就绪后再跑首次渲染与数据加载。
  initNavGroups();
  initSkillToolbar();
  scheduleUsageAutoRefresh();
  restoreSkillUpdates();
  loadPatrolSettings();

  /* 启动时**不再**清空对话历史（2026-12-11 修正）。
     ## 用户反馈
     > 我刚刚让他进行了操作，但是操作的文字、内容以及结果都没有了

     日志对上了：App 启动于 00:33:49，历史文件在 00:34:15 被清空
     （启动后 26 秒）。用户在那之前刚做完操作 —— **一次重启把记录抹掉了**。

     ## 为什么上一版要清
     2026-12-09 用户说过「重新打开时的聊天记录应该是没有的」，
     而且此前存在「先空、几秒后旧记录冒出来」的观感问题。

     ## 为什么这个方案错了
     「每次启动全新」的隐含前提是「用户不依赖历史」。
     但 AI 工具调用会留下**操作证据**：刚才删了什么、改了什么、成没成。
     用户关掉再打开就想回看 —— 一次重启全没了，这是数据丢失。

     现在改为：**保留历史，由用户主动「清空对话」开始新的一轮**。
     ## 那「先空后冒」怎么办
     已经修掉了 —— `switchPage("advisor")` 现在先渲染壳再加载数据，
     且 `renderAdvisorChat` 不再被 `typing` 整体拦住。两态一致，
     不需要靠清空来遮掩。

     ## 只清历史的那条命令仍保留
     `--ai-history-clear` 供「清空对话」按钮使用（用户主动触发）。 */

  /* 首屏数据加载：失败自动重试一次（2026-12-14）
     ## 为什么不能只靠超时
     超时只是把「永久空白」换成「错误态」。实测冷启动时丢失的只是**最早那一批**
     IPC 调用：同一通道在 8 秒后（`setTimeout` 触发的 `--skill-insight`）完全正常。
     所以重试一次就能真正恢复，用户看到的是「慢了几秒」而不是「什么都没有」。
     ## 为什么是 2.5 秒
     足够跨过 WebKit 子进程就绪的窗口；再久会让错误态停留过久。
     重试成功后 `loadManagement()` 内部会重新 `applySnapshot` 并覆盖掉
     `showLoadFailure` 写进去的「未能加载」卡片，不需要额外清理。 */
  loadManagement().then((ok) => {
    if (ok) return;
    setTimeout(() => { loadManagement(); }, 2500);
  });
})();
})();
