import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

import {
  InvocationError,
  invokeCommand as parityInvoke,
  loadParity,
  validateInvocation,
} from "./lib/invoke.mjs";
import {
  CHROME_VERSION,
  REQUIRED_CHROME_ARGS,
  assertToolPolicy,
  buildChromeArgs,
  findChromeExecutable,
} from "./lib/chrome.mjs";

const ROOT = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const DASHBOARD_PATH = path.join(ROOT, "gui", "dashboard.html");
const html = readFileSync(DASHBOARD_PATH, "utf8");
const script = [...html.matchAll(/<script[^>]*>([\s\S]*?)<\/script>/g)]
  .map((match) => match[1])
  .join("\n");

function matchBalanced(src, openIdx, openChar = "{", closeChar = "}") {
  let depth = 0;
  let quote = null;
  let lineComment = false;
  let blockComment = false;
  for (let i = openIdx; i < src.length; i += 1) {
    const char = src[i];
    const next = src[i + 1];
    if (lineComment) {
      if (char === "\n") lineComment = false;
      continue;
    }
    if (blockComment) {
      if (char === "*" && next === "/") {
        blockComment = false;
        i += 1;
      }
      continue;
    }
    if (quote) {
      if (char === "\\") {
        i += 1;
        continue;
      }
      if (char === quote) quote = null;
      continue;
    }
    if (char === "/" && next === "/") {
      lineComment = true;
      i += 1;
      continue;
    }
    if (char === "/" && next === "*") {
      blockComment = true;
      i += 1;
      continue;
    }
    if (char === '"' || char === "'" || char === "`") {
      quote = char;
      continue;
    }
    if (char === openChar) depth += 1;
    else if (char === closeChar) {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  throw new Error(`Unclosed ${openChar}`);
}

function extractDecl(src, name) {
  const fn = new RegExp(`function\\s+${name}\\b`);
  let match = src.match(fn);
  if (match) {
    const open = src.indexOf("{", match.index);
    const close = matchBalanced(src, open);
    return src.slice(match.index, close + 1);
  }

  const arrow = new RegExp(`const\\s+${name}\\s*=\\s*\\([^)]*\\)\\s*=>`);
  match = src.match(arrow);
  if (match) {
    const afterArrow = src.indexOf("=>", match.index) + 2;
    const rest = src.slice(afterArrow);
    const firstNonWs = rest.search(/\S/);
    if (firstNonWs >= 0 && rest[firstNonWs] === "{") {
      const close = matchBalanced(src, afterArrow + firstNonWs);
      return src.slice(match.index, close + 1);
    }
    const semiMatch = rest.match(/;[ \t]*\r?\n/);
    if (!semiMatch) throw new Error(`Cannot find end of arrow declaration ${name}`);
    const semi = afterArrow + semiMatch.index;
    return src.slice(match.index, semi + 1);
  }

  const value = new RegExp(`const\\s+${name}\\s*=\\s*([\\[{])`);
  match = src.match(value);
  if (match) {
    const openIdx = src.indexOf(match[1], match.index);
    const closeChar = match[1] === "{" ? "}" : "]";
    const close = matchBalanced(src, openIdx, match[1], closeChar);
    return src.slice(match.index, close + 1);
  }
  throw new Error(`Declaration not found in dashboard.html: ${name}`);
}

function loadDashboardDeclarations(names, sandboxExtras = {}) {
  const declarations = names.map((name) => extractDecl(script, name)).join("\n");
  const sandbox = { console, document: { getElementById: () => null }, ...sandboxExtras };
  vm.createContext(sandbox);
  const exportNames = names
    .filter((name) => /^(const|function)\s+/.test(extractDecl(script, name)))
    .map((name) => `${name}: typeof ${name} === "undefined" ? undefined : ${name}`)
    .join(", ");
  vm.runInContext(`${declarations}\nglobalThis.__gui = { ${exportNames} };`, sandbox);
  return sandbox.__gui;
}

function loadI18nBuiltin() {
  const declaration = extractDecl(script, "I18N_BUILTIN");
  const sandbox = {};
  vm.createContext(sandbox);
  vm.runInContext(`${declaration}\nglobalThis.__dict = I18N_BUILTIN;`, sandbox);
  return sandbox.__dict;
}

const legacyHelpers = loadDashboardDeclarations(
  ["escapeHtml", "stripAnsi", "cliErrDetail", "cliFailLines", "dotFor"],
  { document: { getElementById: () => null } },
);

const cleanupHelpers = loadDashboardDeclarations(
  [
    "CLEANUP_FILTER_VALUES",
    "CLEANUP_TYPED_COMMANDS",
    "validateTypedCommandPayload",
    "mockTypedCommand",
    "invokeCommand",
    "cleanupItemsForFilter",
    "cleanupDefaultSelection",
    "cleanupGuidanceForClient",
  ],
  {
    window: {},
    tauriInvoke: null,
  },
);

test("escapeHtml 转义五个 HTML 元字符且 null/undefined 归一为空串", () => {
  const { escapeHtml } = legacyHelpers;
  assert.equal(
    escapeHtml(`<a href="x">&'</a>`),
    "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;",
  );
  assert.equal(escapeHtml(null), "");
  assert.equal(escapeHtml(undefined), "");
  assert.equal(escapeHtml(0), "0");
});

test("stripAnsi 去除 ANSI 颜色与私有控制序列", () => {
  const { stripAnsi } = legacyHelpers;
  assert.equal(stripAnsi("\x1b[31mred\x1b[0m ok"), "red ok");
  assert.equal(stripAnsi(null), "");
  assert.equal(stripAnsi("plain"), "plain");
});

test("cliErrDetail 优先取 stderr，回退 stdout，再无则退出码", () => {
  const { cliErrDetail } = legacyHelpers;
  assert.equal(
    cliErrDetail({ code: 2, stdout: "", stderr: "\x1b[31mboom\x1b[0m" }),
    "boom",
  );
  assert.equal(cliErrDetail({ code: 0, stdout: "ok", stderr: "" }), "ok");
  assert.equal(cliErrDetail({ code: 2, stdout: "", stderr: "" }), "退出码 2");
  assert.equal(cliErrDetail(null), "run_cli 无返回");
});

test("cliFailLines 从 stdout 挑失败行并去 emoji，空则回退 stderr", () => {
  const { cliFailLines } = legacyHelpers;
  const res = {
    code: 1,
    stdout: "line ok\n❌ refuSed thing\n失败 一项\n",
    stderr: "",
  };
  const out = cliFailLines(res);
  assert.match(out, /refuSed thing/);
  assert.match(out, /失败 一项/);
  assert.doesNotMatch(out, /line ok/);
  assert.equal(cliFailLines({ code: 1, stdout: "", stderr: "✗ denied" }), "✗ denied");
});

test("dotFor 三态点色", () => {
  const { dotFor } = legacyHelpers;
  assert.equal(dotFor(true, "installed"), "ok");
  assert.equal(dotFor(false, "config_only"), "warn");
  assert.equal(dotFor(false, "none"), "faint");
});

test("清理筛选只消费 eligible_filters，默认选择遵守覆盖度", () => {
  const { cleanupItemsForFilter, cleanupDefaultSelection } = cleanupHelpers;
  const preview = {
    default_selection_allowed: true,
    items: [
      {
        name: "never-a",
        reason: "never_used",
        eligible_filters: ["never", "7", "14", "30", "90"],
        actionable_links: 2,
      },
      {
        name: "stale-10",
        reason: "stale",
        idle_days: 10,
        eligible_filters: ["7"],
        actionable_links: 1,
      },
      {
        name: "stale-20-blocked",
        reason: "stale",
        idle_days: 20,
        eligible_filters: ["7", "14"],
        actionable_links: 0,
      },
      {
        name: "stale-120",
        reason: "stale",
        idle_days: 120,
        eligible_filters: ["7", "14", "30", "90"],
        actionable_links: 1,
      },
    ],
  };
  assert.deepEqual(
    cleanupItemsForFilter(preview, "14").map((item) => item.name),
    ["never-a", "stale-20-blocked", "stale-120"],
  );
  assert.deepEqual(
    cleanupItemsForFilter(preview, "90").map((item) => item.name),
    ["never-a", "stale-120"],
  );
  assert.deepEqual(cleanupDefaultSelection(preview, "14"), ["never-a", "stale-120"]);
  assert.deepEqual(cleanupDefaultSelection(preview, "7"), [
    "never-a",
    "stale-10",
    "stale-120",
  ]);
  assert.deepEqual(
    Array.from(cleanupDefaultSelection({ ...preview, default_selection_allowed: false }, "14")),
    [],
  );
  assert.deepEqual(
    Array.from(cleanupDefaultSelection(
      {
        ...preview,
        default_selection_allowed: false,
        coverage: { quality: "partial" },
      },
      "14",
    )),
    [],
  );
});

test("仅 root 且 fix_supported=true 显示自动迁移命令，其余给手工步骤", () => {
  const { cleanupGuidanceForClient } = cleanupHelpers;
  const auto = cleanupGuidanceForClient({
    name: "Root Auto",
    skill_link_form: "root",
    fix_supported: true,
    actionable: false,
    migrate_command: 'skill-mcp-studio-cli --migrate-skill-links --client "Root Auto"',
    manual_steps: ["should not replace command"],
  });
  assert.equal(auto.autoAllowed, true);
  assert.match(auto.migrateCommand, /skill-mcp-studio-cli/);
  assert.deepEqual(Array.from(auto.manualSteps), []);

  const manualCases = [
    {
      name: "Root Manual",
      skill_link_form: "root",
      fix_supported: false,
      actionable: false,
      migrate_command: "skill-mcp-studio-cli --must-not-render",
      manual_steps: ["手工整理为 per-skill 链接"],
    },
    {
      name: "Mixed",
      skill_link_form: "mixed",
      fix_supported: true,
      actionable: false,
      migrate_command: "skill-mcp-studio-cli --must-not-render",
      manual_steps: ["先备份目录", "整理为单一形态"],
    },
    {
      name: "Unknown",
      skill_link_form: "unknown",
      fix_supported: true,
      actionable: false,
      migrate_command: "skill-mcp-studio-cli --must-not-render",
      manual_steps: ["确认目录形态"],
    },
  ];
  for (const input of manualCases) {
    const guidance = cleanupGuidanceForClient(input);
    assert.equal(guidance.autoAllowed, false, input.name);
    assert.equal(guidance.migrateCommand, null, input.name);
    assert.deepEqual(guidance.manualSteps, input.manual_steps, input.name);
  }
});

test("invokeCommand 校验命令与字段，使用 Tauri invoke 或回退 mock", async () => {
  const { validateTypedCommandPayload, invokeCommand } = cleanupHelpers;
  const now = "2026-12-22T00:00:00.000Z";
  const calls = [];
  const sandboxExtras = {
    window: {},
    tauriInvoke: async (name, args) => {
      calls.push({ args, name });
      return { echoed: true };
    },
  };
  const bridge = loadDashboardDeclarations(
    [
      "CLEANUP_FILTER_VALUES",
      "CLEANUP_TYPED_COMMANDS",
      "validateTypedCommandPayload",
      "mockTypedCommand",
      "invokeCommand",
    ],
    sandboxExtras,
  );
  assert.throws(
    () => bridge.validateTypedCommandPayload("not_a_command", {}),
    (error) => error.code === "unknown_command",
  );
  assert.throws(
    () =>
      bridge.validateTypedCommandPayload("preview_skill_cleanup", {
        filter: "14",
        now,
        snoozed: false,
      }),
    (error) => error.code === "unknown_field",
  );
  assert.throws(
    () => bridge.validateTypedCommandPayload("preview_skill_cleanup", { filter: "14" }),
    (error) => error.code === "missing_field",
  );
  assert.throws(
    () =>
      bridge.validateTypedCommandPayload("set_skill_cleanup_snooze", {
        action: "on",
        dry_run: false,
      }),
    (error) => error.code === "invalid_field_type",
  );

  const result = await bridge.invokeCommand("preview_skill_cleanup", {
    filter: "14",
    now,
  });
  assert.deepEqual(result, { echoed: true });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].name, "preview_skill_cleanup");
  assert.deepEqual(Object.keys(calls[0].args), ["request"]);
  assert.deepEqual(calls[0].args.request, { filter: "14", now });

  const preview = await bridge.invokeCommand("preview_skill_cleanup", {
    filter: "14",
    now,
  }).catch(() => null);
  assert.deepEqual(preview, { echoed: true });

  const fallback = loadDashboardDeclarations(
    [
      "CLEANUP_FILTER_VALUES",
      "CLEANUP_TYPED_COMMANDS",
      "validateTypedCommandPayload",
      "mockTypedCommand",
      "invokeCommand",
    ],
    { window: {}, tauriInvoke: null },
  );
  const mock = await fallback.invokeCommand("preview_skill_cleanup", {
    filter: "14",
    now,
  });
  assert.equal(mock.kind, "skill-cleanup-preview");
  assert.equal(mock.snoozed, false);
  assert.equal(mock.default_filter, "14");

  const snapshot = await fallback.invokeCommand("get_snapshot", {
    only: [],
    profile: null,
  });
  assert.equal(snapshot.app.version, "1.0.0");

  assert.throws(
    () =>
      fallback.validateTypedCommandPayload("get_snapshot", {
        only: [],
        profile: null,
        unexpected: true,
      }),
    (error) => error.code === "unknown_field",
  );

});

test("parity 命令校验拒绝未知命令与未知请求字段", async () => {
  const parity = loadParity();
  const now = "2026-12-22T00:00:00.000Z";
  assert.doesNotThrow(() =>
    validateInvocation("preview_skill_cleanup", { filter: "14", now }, { parity }),
  );
  assert.throws(
    () => validateInvocation("no_such_command", {}, { parity }),
    (error) => error instanceof InvocationError && error.code === "unknown_command",
  );
  assert.throws(
    () =>
      validateInvocation(
        "preview_skill_cleanup",
        { filter: "14", now, snoozed: false },
        { parity },
      ),
    (error) => error instanceof InvocationError && error.code === "unknown_field",
  );
  assert.throws(
    () =>
      validateInvocation(
        "set_skill_cleanup_snooze",
        { action: "on", dry_run: false },
        { parity },
      ),
    (error) => error instanceof InvocationError && error.code === "invalid_field_type",
  );
  const invoked = [];
  const result = await parityInvoke(
    "set_skill_cleanup_snooze",
    { action: "restore", dry_run: false },
    {
      invoke: async (name, args) => {
        invoked.push({ args, name });
        return { ok: true };
      },
      parity,
    },
  );
  assert.deepEqual(result, { ok: true });
  assert.equal(invoked[0].name, "set_skill_cleanup_snooze");
  assert.deepEqual(Object.keys(invoked[0].args), ["request"]);
});

test("dashboard 内嵌类型化命令字段与 parity 完全一致", () => {
  const parity = loadParity();
  const embedded = cleanupHelpers.CLEANUP_TYPED_COMMANDS;
  assert.deepEqual(
    Object.keys(embedded).sort(),
    ["apply_skill_cleanup", "get_snapshot", "preview_skill_cleanup", "set_skill_cleanup_snooze"],
  );
  for (const [name, spec] of Object.entries(embedded)) {
    const command = parity.commands.find((item) => item.name === name);
    assert.ok(command, `missing parity command ${name}`);
    const expected = parity.types[command.request];
    assert.ok(expected && expected.fields, `missing parity request type ${command.request}`);
    assert.deepEqual(
      Object.keys(spec.request).sort(),
      Object.keys(expected.fields).sort(),
      `field set mismatch for ${name}`,
    );
    for (const [field, typeName] of Object.entries(expected.fields)) {
      assert.equal(spec.request[field], typeName, `${name}.${field} type mismatch`);
    }
  }
});

test("清理静态结构无内联 style/color，且不通过 run_cli 调用清理命令", () => {
  const start = html.indexOf("<!-- skill-cleanup:start -->");
  const end = html.indexOf("<!-- skill-cleanup:end -->");
  assert.ok(start >= 0 && end > start, "missing skill-cleanup markup markers");
  const markup = html.slice(start, end);
  assert.doesNotMatch(markup, /\sstyle\s*=/i);
  assert.doesNotMatch(markup, /\bcolor\s*:/i);
  for (const id of [
    "skill-cleanup-banner",
    "skill-cleanup-panel",
    "skill-cleanup-status",
    "skill-cleanup-overview",
    "skill-cleanup-filter",
    "skill-cleanup-notice",
    "skill-cleanup-list",
    "skill-cleanup-results",
    "skill-cleanup-selection",
    "skill-cleanup-apply",
  ]) {
    assert.match(markup, new RegExp(`id=["']${id}["']`), `missing #${id}`);
  }
  assert.match(markup, /data-action="open-skill-cleanup"/);
  assert.doesNotMatch(
    script,
    /runCli\s*\(\s*\[\s*["']--(?:skill-cleanup|cleanup-skills)/,
    "cleanup must use typed Tauri commands, not run_cli",
  );
  for (const command of [
    "preview_skill_cleanup",
    "apply_skill_cleanup",
    "set_skill_cleanup_snooze",
  ]) {
    assert.match(script, new RegExp(`["']${command}["']`), `missing typed command ${command}`);
  }
});

test("locale zh/en 与 I18N_BUILTIN 清理文案一致齐全", () => {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  const builtin = loadI18nBuiltin();
  assert.deepEqual(Object.keys(zh).sort(), Object.keys(en).sort());
  const cleanupKeys = Object.keys(zh).filter((key) => key.startsWith("cleanup."));
  assert.ok(cleanupKeys.length >= 40, "expected full cleanup copy set");
  for (const key of cleanupKeys) {
    assert.equal(typeof en[key], "string", `missing en translation for ${key}`);
    assert.ok(en[key].trim(), `empty en translation for ${key}`);
    assert.equal(typeof builtin[key], "string", `missing I18N_BUILTIN fallback for ${key}`);
    assert.ok(builtin[key].trim(), `empty I18N_BUILTIN fallback for ${key}`);
    assert.doesNotMatch(zh[key], /[\u2013\u2014]/);
    assert.doesNotMatch(en[key], /[\u2013\u2014]/);
  }
  for (const required of [
    "cleanup.title",
    "cleanup.open",
    "cleanup.bannerTitle",
    "cleanup.dismiss",
    "cleanup.restore",
    "cleanup.confirmBody",
    "cleanup.stale",
    "cleanup.filter.never",
    "cleanup.filter.7",
    "cleanup.filter.14",
    "cleanup.filter.30",
    "cleanup.filter.90",
  ]) {
    assert.equal(typeof zh[required], "string", `missing required locale key ${required}`);
  }
  assert.match(zh["cleanup.confirmBody"], /仅移除客户端链接，不删除技能本体/);
});

test("英文窗口标题与客户端分母口径有明确本地化文案", () => {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  assert.equal(zh["app.windowTitle"], "Skill MCP Studio · 管理台");
  assert.equal(en["app.windowTitle"], "Skill MCP Studio · Dashboard");
  assert.match(zh["skill.mountHint"], /参与技能统计的客户端数/);
  assert.match(en["skill.mountHint"], /skill-capable clients/);
  assert.match(zh["tip.clientSkillRatio"], /统一仓库技能总数/);
  assert.match(en["tip.clientSkillRatio"], /total skills in the unified repo/);
  assert.match(zh["cleanup.colEnabledTip"], /参与技能链接管理的客户端数/);
  assert.match(en["cleanup.colEnabledTip"], /clients participating in skill-link management/);
  assert.match(zh["cleanup.countNote"], /客户端页.*统一技能覆盖率/);
  assert.match(en["cleanup.countNote"], /Clients page.*unified-skill coverage/);
  assert.match(script, /setNativeWindowTitle\(t\("app\.windowTitle"\)\)/);
  assert.match(script, /t\("tip\.clientSkillRatio"/);
  assert.match(script, /t\("skill\.clientRatio"/);
  assert.match(script, /t\("cleanup\.colEnabledTip"\)/);
  assert.match(script, /t\("cleanup\.countNote"\)/);
});

test("英文 DSH 恢复弹窗的 aria 与确认按钮完整本地化", () => {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  const builtin = loadI18nBuiltin();
  const start = html.indexOf('<dialog id="dsh-backup-restore-modal"');
  assert.ok(start >= 0, "missing DSH restore modal");
  const modal = html.slice(start, html.indexOf("</dialog>", start));
  assert.match(modal, /data-i18n-aria="data\.dshRestore\.aria"/);
  assert.match(
    modal,
    /id="dsh-backup-restore-accept"[^>]*data-i18n="data\.dshRestore\.confirm"/,
  );
  for (const key of Object.keys(zh).filter((key) => key.startsWith("data.dshRestore."))) {
    assert.equal(typeof en[key], "string", `missing en translation for ${key}`);
    assert.ok(en[key].trim(), `empty en translation for ${key}`);
    assert.doesNotMatch(en[key], /[\u4e00-\u9fff]/u, `${key} still contains Chinese`);
    assert.equal(typeof builtin[key], "string", `missing I18N_BUILTIN fallback for ${key}`);
    assert.ok(builtin[key].trim(), `empty I18N_BUILTIN fallback for ${key}`);
  }
  assert.equal(en["data.dshRestore.aria"], "Restore DSH profile backup");
  assert.equal(en["data.dshRestore.confirm"], "Restore");
});

test("英文模式技能启停反馈完整本地化且无中文回退", () => {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  const builtin = loadI18nBuiltin();
  for (const key of ["skill.toggleBusy", "skill.toggleDone"]) {
    assert.equal(typeof zh[key], "string", `missing zh translation for ${key}`);
    assert.equal(typeof en[key], "string", `missing en translation for ${key}`);
    assert.ok(en[key].trim(), `empty en translation for ${key}`);
    assert.doesNotMatch(en[key], /[\u4e00-\u9fff]/u, `${key} still contains Chinese`);
    assert.equal(typeof builtin[key], "string", `missing I18N_BUILTIN fallback for ${key}`);
    assert.ok(builtin[key].trim(), `empty I18N_BUILTIN fallback for ${key}`);
    assert.equal(builtin[key], zh[key], `I18N_BUILTIN mismatch for ${key}`);
  }
  assert.equal(en["skill.toggleDone"], "{state} {skill} @ {client}");
  assert.match(en["skill.toggleBusy"], /Updating \{skill\} for \{client\}/);

  const setSkillState = extractDecl(script, "setSkillState");
  assert.match(setSkillState, /t\("skill\.toggleBusy", \{ skill, client \}\)/);
  assert.match(setSkillState, /t\("skill\.toggleDone"/);
  assert.match(setSkillState, /skill\.stateEnabled/);
  assert.match(setSkillState, /skill\.stateDisabled/);
  assert.match(setSkillState, /t\("msg\.failed"\)/);
  assert.doesNotMatch(setSkillState, /"(?:已启用|已禁用|操作失败)"/);
});

test("客户端页已登记客户端不会再次被当作新客户端提示", () => {
  const { normalizeClientName, unregisteredDiscoveredCandidates } = loadDashboardDeclarations([
    "normalizeClientName",
    "unregisteredDiscoveredCandidates",
  ]);
  const snapshot = {
    agents: [{ name: "Codex" }, { name: "Cursor" }],
    discovered_candidates: [
      { name: "codex" },
      { name: "Cursor", registered: true },
      { name: "Fresh Client" },
    ],
  };
  assert.deepEqual(
    Array.from(unregisteredDiscoveredCandidates(snapshot), (item) => item.name),
    ["Fresh Client"],
  );
  assert.equal(normalizeClientName("  Codex  "), "codex");
});

test("英文客户端、技能与外部工具文案不含中文回退", () => {
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  for (const [key, value] of Object.entries(en)) {
    if (!/^(agent|skill|extTools|aria)\./.test(key)) continue;
    assert.equal(typeof value, "string", key);
    assert.doesNotMatch(value, /[\u4e00-\u9fff]/, `${key} still contains Chinese`);
  }
  for (const key of [
    "auto.0cfa7d08",
    "auto.2aadd3e0",
    "auto.30554db4",
    "auto.4e5f90ff",
    "auto.5d581564",
    "auto.6654580f",
    "auto.696a053c",
    "auto.6f0b5353",
    "auto.857716d4",
    "auto.89694108",
    "auto.8bdc444e",
    "auto.8ddc1207",
    "auto.a5fcdb5c",
    "auto.adc7ed8e",
    "auto.b0b64f58",
    "auto.b8036203",
    "auto.becd75cc",
    "auto.c31dcd2a",
    "auto.f027c1d7",
  ]) {
    assert.doesNotMatch(en[key], /[\u4e00-\u9fff]/, `${key} still contains Chinese`);
  }
});

test("英文客户端页与市场源不再回退中文文案", () => {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  const keys = [
    "aria.searchIdeAgent",
    "skills.marketSources.skillsSh",
    "auto.0cfa7d08",
    "auto.30554db4",
    "auto.4e5f90ff",
    "auto.5d581564",
    "auto.6654580f",
    "auto.6f0b5353",
    "auto.7e156197",
    "auto.857716d4",
    "auto.865ef5bd",
    "auto.89694108",
    "auto.8bdc444e",
    "auto.8ddc1207",
    "auto.adc7ed8e",
    "auto.b0b64f58",
    "auto.becd75cc",
    "auto.c31dcd2a",
    ...Object.keys(zh).filter((key) => key.startsWith("clientUi.") || key.startsWith("market.")),
  ];
  for (const key of keys) {
    assert.equal(typeof zh[key], "string", `missing zh key ${key}`);
    assert.equal(typeof en[key], "string", `missing en key ${key}`);
    assert.ok(zh[key].trim(), `empty zh value for ${key}`);
    assert.ok(en[key].trim(), `empty en value for ${key}`);
    assert.doesNotMatch(
      en[key],
      /[\u4e00-\u9fff]/u,
      `English value for ${key} still contains Chinese: ${en[key]}`,
    );
  }
  assert.equal(en["auto.30554db4"], "Fix Skills");
  assert.equal(en["auto.8ddc1207"], "No endpoints");
  assert.equal(en["skills.marketSources.skillsSh"], "skills.sh Community Skills");
  assert.match(script, /registered\.has\(normalizeClientName\(name\)\)/);
});

test("市场源内置标签按界面语言本地化", () => {
  const english = loadDashboardDeclarations(["localizedMarketSourceLabel"], {
    t: (key) => (key === "skills.marketSources.skillsSh" ? "skills.sh Community Skills" : key),
  });
  assert.equal(
    english.localizedMarketSourceLabel({
      id: "skills-sh",
      kind: "skills-sh",
      label: "skills.sh 社区技能库",
    }),
    "skills.sh Community Skills",
  );
  assert.equal(
    english.localizedMarketSourceLabel({
      id: "custom",
      kind: "github-repo",
      label: "Custom source",
    }),
    "Custom source",
  );
});

test("恢复矩阵来源标签按界面语言本地化", () => {
  const english = loadDashboardDeclarations(["localizedBackupSourceLabel"], {
    t: (key) => ({
      "data.sources.icloud": "Encrypted iCloud config backups",
      "data.sources.configExport": "Sanitized config export",
      "data.sources.configBackup": "Config .bak backups",
      "data.sources.skillBackup": "Skill upgrade backups",
      "data.sources.skillWorkspaceBackup": "Skill workspace backups",
      "data.sources.skillWorkspaceTrash": "Skill trash",
      "data.sources.dshProfile": "DSH sensitive profile backups",
      "data.sources.webdav": "WebDAV sync",
      "data.sources.operations": "Operation receipts",
    }[key] || key),
  });
  assert.equal(
    english.localizedBackupSourceLabel({ id: "icloud", label: "加密 iCloud 配置备份" }),
    "Encrypted iCloud config backups",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "config_export", label: "脱敏配置导出" }),
    "Sanitized config export",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "config_backup", label: "配置 .bak" }),
    "Config .bak backups",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "skill_backup", label: "技能升级备份" }),
    "Skill upgrade backups",
  );
  assert.equal(
    english.localizedBackupSourceLabel({
      id: "skill_workspace_backup",
      label: "技能工作区备份",
    }),
    "Skill workspace backups",
  );
  assert.equal(
    english.localizedBackupSourceLabel({
      id: "skill_workspace_trash",
      label: "技能工作区回收站",
    }),
    "Skill trash",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "dsh_profile", label: "DSH profile 敏感备份" }),
    "DSH sensitive profile backups",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "webdav", label: "WebDAV 同步" }),
    "WebDAV sync",
  );
  assert.equal(
    english.localizedBackupSourceLabel({ id: "operations", label: "操作回执" }),
    "Operation receipts",
  );
});

function walkFiles(dir) {
  const results = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) results.push(...walkFiles(full));
    else if (entry.isFile() && entry.name.endsWith(".mjs")) results.push(full);
  }
  return results;
}

test("Chrome 仅经 lib/chrome.mjs 启动，固定版本与安全参数齐全", () => {
  assert.equal(CHROME_VERSION, "131.0.6778.204");
  assert.doesNotThrow(() => assertToolPolicy());
  const chromeModule = path.join(ROOT, "ui-tests", "lib", "chrome.mjs");
  const chromeSource = readFileSync(chromeModule, "utf8");
  assert.match(chromeSource, /131\.0\.6778\.204/);
  assert.match(chromeSource, /--use-mock-keychain/);
  assert.match(chromeSource, /--disable-background-networking/);
  assert.match(chromeSource, /--no-first-run/);
  assert.match(chromeSource, /--disable-sync/);
  assert.match(chromeSource, /--user-data-dir=/);
  assert.deepEqual(REQUIRED_CHROME_ARGS.slice(0, 1), ["--use-mock-keychain"]);

  const args = buildChromeArgs({ profileDir: "/tmp/sms-ui-profile-example" });
  assert.ok(args.includes("--use-mock-keychain"));
  assert.ok(args.includes("--user-data-dir=/tmp/sms-ui-profile-example"));
  assert.ok(args.includes("--disable-background-networking"));
  assert.ok(args.includes("--no-first-run"));
  assert.ok(args.includes("--disable-sync"));
  assert.throws(
    () =>
      buildChromeArgs({
        profileDir: "/tmp/sms-ui-profile-example",
        extraArgs: ["--user-data-dir=/tmp/other"],
      }),
    /must not override/,
  );

  const guardFile = path.join(ROOT, "ui-tests", "gui_helpers.test.mjs");
  for (const file of walkFiles(path.join(ROOT, "ui-tests"))) {
    if (file === chromeModule || file === guardFile) continue;
    const source = readFileSync(file, "utf8");
    assert.doesNotMatch(
      source,
      /--headless|--remote-debugging-port|chrome-headless-shell|Google Chrome for Testing\.app/,
      `${path.relative(ROOT, file)} must not launch Chrome directly`,
    );
    const spawnsProcess = /\b(?:spawn|spawnSync|execFile|execFileSync)\s*\(/.test(source);
    if (spawnsProcess) {
      assert.doesNotMatch(
        source,
        /\bchrome\b|\bchromium\b|CHROME_BIN/i,
        `${path.relative(ROOT, file)} has a browser-like process spawn`,
      );
    }
  }

  assert.throws(
    () => findChromeExecutable({ env: { CHROME_BIN: process.execPath } }),
    /version mismatch/i,
  );
  assert.equal(statSync(chromeModule).isFile(), true);
});
