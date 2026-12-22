import assert from "node:assert/strict";
import { readFileSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { launchChrome } from "./lib/chrome.mjs";
import { openPage } from "./lib/dom.mjs";

const ROOT = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const FILTERS = ["never", "7", "14", "30", "90"];
const MOCK_KEY = "sms-ui-cleanup-state-key";

const MIME = {
  ".css": "text/css; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};

const CLIENTS = [
  {
    name: "Codex",
    skill_link_form: "per_skill",
    fix_supported: true,
    actionable: true,
    migrate_command: null,
    manual_steps: [],
  },
  {
    name: "DeepSeek Harness",
    skill_link_form: "root",
    fix_supported: true,
    actionable: false,
    migrate_command:
      'skill-mcp-studio-cli --migrate-skill-links --client "DeepSeek Harness"',
    manual_steps: [],
  },
  {
    name: "Readonly Root",
    skill_link_form: "root",
    fix_supported: false,
    actionable: false,
    migrate_command: null,
    manual_steps: [
      "Readonly Root 不支持自动迁移，请在客户端外手工整理为 per-skill 链接",
      "重新运行清理预览确认可操作链接",
    ],
  },
  {
    name: "Mixed Client",
    skill_link_form: "mixed",
    fix_supported: true,
    actionable: false,
    migrate_command: null,
    manual_steps: [
      "先备份 Mixed Client 的技能目录",
      "把逐技能链接与共享目录链接整理为单一 per-skill 形态",
      "重新运行清理预览确认可操作链接",
    ],
  },
  {
    name: "Unknown Client",
    skill_link_form: "unknown",
    fix_supported: true,
    actionable: false,
    migrate_command: null,
    manual_steps: ["确认 Unknown Client 的技能目录形态后再整理"],
  },
];

const ITEMS = [
  {
    name: "never-skill",
    reason: "never_used",
    last_used: null,
    idle_days: null,
    eligible_filters: ["never", "7", "14", "30", "90"],
    enabled_clients: ["Codex", "Cursor", "DeepSeek Harness"],
    actionable_clients: ["Codex", "Cursor"],
    blocked_clients: ["DeepSeek Harness"],
    enabled_count: 3,
    actionable_links: 2,
    total_clients: 3,
  },
  {
    name: "stale-10-skill",
    reason: "stale",
    last_used: "2026-12-10T00:00:00Z",
    idle_days: 10,
    eligible_filters: ["7"],
    enabled_clients: ["Codex"],
    actionable_clients: ["Codex"],
    blocked_clients: [],
    enabled_count: 1,
    actionable_links: 1,
    total_clients: 3,
  },
  {
    name: "stale-20-skill",
    reason: "stale",
    last_used: "2026-11-30T00:00:00Z",
    idle_days: 20,
    eligible_filters: ["7", "14"],
    enabled_clients: ["Codex", "Cursor"],
    actionable_clients: ["Codex", "Cursor"],
    blocked_clients: [],
    enabled_count: 2,
    actionable_links: 2,
    total_clients: 3,
  },
  {
    name: "stale-40-skill",
    reason: "stale",
    last_used: "2026-11-10T00:00:00Z",
    idle_days: 40,
    eligible_filters: ["7", "14", "30"],
    enabled_clients: ["Cursor"],
    actionable_clients: ["Cursor"],
    blocked_clients: [],
    enabled_count: 1,
    actionable_links: 1,
    total_clients: 3,
  },
  {
    name: "stale-120-skill",
    reason: "stale",
    last_used: "2026-08-20T00:00:00Z",
    idle_days: 120,
    eligible_filters: ["7", "14", "30", "90"],
    enabled_clients: ["Codex"],
    actionable_clients: ["Codex"],
    blocked_clients: [],
    enabled_count: 1,
    actionable_links: 1,
    total_clients: 3,
  },
  {
    name: "blocked-only-skill",
    reason: "never_used",
    last_used: null,
    idle_days: null,
    eligible_filters: ["never", "7", "14", "30", "90"],
    enabled_clients: ["DeepSeek Harness"],
    actionable_clients: [],
    blocked_clients: ["DeepSeek Harness"],
    enabled_count: 1,
    actionable_links: 0,
    total_clients: 3,
  },
];

function summarize(items, filter) {
  const visible = (items || []).filter(
    (item) => Array.isArray(item.eligible_filters) && item.eligible_filters.includes(filter),
  );
  return {
    never: visible.filter((item) => item.reason === "never_used").length,
    stale: visible.filter((item) => item.reason === "stale").length,
    total: visible.length,
    actionable_skills: visible.filter((item) => Number(item.actionable_links) > 0).length,
    actionable_links: visible.reduce((sum, item) => sum + (Number(item.actionable_links) || 0), 0),
    blocked_skills: visible.filter(
      (item) => Array.isArray(item.blocked_clients) && item.blocked_clients.length > 0,
    ).length,
  };
}

function coverageFor(quality) {
  if (quality === "partial") {
    return {
      earliest: "2026-06-01T00:00:00Z",
      latest: "2026-12-21T12:00:00Z",
      scanned_files: 120,
      parsed_files: 120,
      valid_timestamp_records: 948,
      missing_timestamp_records: 1,
      invalid_lines: 51,
      scan_errors: 0,
      total_records: 1000,
      invalid_line_ratio: 0.051,
      dirs: ["~/.codex/sessions", "~/.codex/archived_sessions"],
      quality,
    };
  }
  if (quality === "insufficient") {
    return {
      earliest: null,
      latest: null,
      scanned_files: 2,
      parsed_files: 2,
      valid_timestamp_records: 0,
      missing_timestamp_records: 0,
      invalid_lines: 2,
      scan_errors: 0,
      total_records: 2,
      invalid_line_ratio: 1,
      dirs: ["~/.codex/sessions"],
      quality,
    };
  }
  return {
    earliest: "2026-06-01T00:00:00Z",
    latest: "2026-12-21T12:00:00Z",
    scanned_files: 120,
    parsed_files: 120,
    valid_timestamp_records: 2400,
    missing_timestamp_records: 0,
    invalid_lines: 0,
    scan_errors: 0,
    total_records: 2400,
    invalid_line_ratio: 0,
    dirs: ["~/.codex/sessions", "~/.codex/archived_sessions"],
    quality,
  };
}

function makePreview(options = {}) {
  const items = options.items || ITEMS;
  const clients = options.clients || CLIENTS;
  const quality = options.quality || "sufficient";
  const summaryByFilter = {};
  for (const filter of FILTERS) summaryByFilter[filter] = summarize(items, filter);
  const warnings = options.warnings || (
    quality === "partial"
      ? ["partial_usage_logs", "missing_usage_timestamps"]
      : quality === "insufficient"
        ? ["no_session_logs", "no_valid_usage_timestamps"]
        : []
  );
  return {
    kind: "skill-cleanup-preview",
    ok: true,
    preview_revision: options.revision || "rev-preview-1",
    filter: "14",
    default_filter: "14",
    source: "codex",
    now: "2026-12-22T04:00:00Z",
    generated_at: "2026-12-22T04:00:05Z",
    coverage: coverageFor(quality),
    warnings,
    used_unknown_time: options.usedUnknown || ["legacy-skill"],
    snoozed: false,
    default_selection_allowed: options.defaultSelectionAllowed ?? quality === "sufficient",
    summary: summaryByFilter["14"],
    summary_by_filter: summaryByFilter,
    items,
    clients,
  };
}

function makeSnapshot() {
  const names = ITEMS.map((item) => item.name);
  const meta = {};
  for (const name of names) {
    meta[name] = { name, description: "Synthetic cleanup fixture." };
  }
  return {
    kind: "management",
    schema_version: 1,
    active_profile: "default",
    app: {
      name: "Skill MCP Studio",
      version: "1.0.0",
      build: 248,
      build_number: 248,
      semver_ok: true,
      full: "v1.0.0 (build 248)",
    },
    settings: {
      active_profile: "default",
      unified_skills_dir: "~/.skills-manager/skills",
      auto_discover: { enabled: false, scan_paths: [], exclude_paths: [] },
      endpoints: [],
      language: "zh",
    },
    agents: [
      {
        name: "Codex",
        type: "AI Agent",
        installed: true,
        is_agent: true,
        install_state: "installed",
        skill_link_form: "per_skill",
        fix_supported: true,
        skills_total: 6,
        skills_enabled_count: 4,
        skills_dir_found: true,
        skills_paths: ["~/.codex/skills"],
        config_path: "~/.codex/config.toml",
        mcp_attach: [],
        skills_compliant: false,
      },
      {
        name: "Cursor",
        type: "AI IDE",
        installed: true,
        is_agent: true,
        install_state: "installed",
        skill_link_form: "per_skill",
        fix_supported: true,
        skills_total: 6,
        skills_enabled_count: 4,
        skills_dir_found: true,
        skills_paths: ["~/.cursor/skills"],
        config_path: "~/.cursor/mcp.json",
        mcp_attach: [],
        skills_compliant: false,
      },
      {
        name: "DeepSeek Harness",
        type: "AI Agent",
        installed: true,
        is_agent: true,
        install_state: "installed",
        skill_link_form: "root",
        fix_supported: true,
        skills_total: 6,
        skills_enabled_count: 2,
        skills_dir_found: true,
        skills_paths: ["~/.dsh/skills"],
        config_path: "~/.dsh/config.toml",
        mcp_attach: [],
        skills_compliant: false,
      },
    ],
    discovered_candidates: [],
    mcp: { clients: [], endpoints: [], endpoint_status: {} },
    skills: {
      unified_dir: "~/.skills-manager/skills",
      skill_count: 6,
      skill_counts: { top_level: 6, nested: 0, total: 6 },
      skills: names,
      skill_meta: meta,
      skill_nesting: {},
      nested_meta: {},
      clients_states: [
        {
          name: "Codex",
          skill_link_form: "per_skill",
          fix_supported: true,
          skills_paths: ["~/.codex/skills"],
          states: {
            "never-skill": "enabled",
            "stale-10-skill": "enabled",
            "stale-20-skill": "enabled",
            "stale-40-skill": "disabled",
            "stale-120-skill": "enabled",
            "blocked-only-skill": "disabled",
          },
        },
        {
          name: "Cursor",
          skill_link_form: "per_skill",
          fix_supported: true,
          skills_paths: ["~/.cursor/skills"],
          states: {
            "never-skill": "enabled",
            "stale-10-skill": "disabled",
            "stale-20-skill": "enabled",
            "stale-40-skill": "enabled",
            "stale-120-skill": "disabled",
            "blocked-only-skill": "disabled",
          },
        },
        {
          name: "DeepSeek Harness",
          skill_link_form: "root",
          fix_supported: true,
          skills_paths: ["~/.dsh/skills"],
          states: {
            "never-skill": "enabled",
            "stale-10-skill": "disabled",
            "stale-20-skill": "disabled",
            "stale-40-skill": "disabled",
            "stale-120-skill": "disabled",
            "blocked-only-skill": "enabled",
          },
        },
      ],
    },
    generated_at: "2026-12-22T04:00:05Z",
  };
}

function buildMockScript(config) {
  const zh = JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8"));
  const en = JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8"));
  const embedded = {
    ...config,
    localeZh: zh,
    localeEn: en,
    mockKey: MOCK_KEY,
  };
  return `(() => {
  "use strict";
  const CONFIG = ${JSON.stringify(embedded)};
  const FILTERS = ${JSON.stringify(FILTERS)};
  const clone = (value) => JSON.parse(JSON.stringify(value));

  function initialState() {
    return {
      snoozed: CONFIG.initialSnoozed === true,
      snapshot: clone(CONFIG.snapshot),
      previewFixture: clone(CONFIG.preview),
      previewRevision: CONFIG.preview.preview_revision || "rev-preview-1",
      applyMode: CONFIG.applyMode || "success",
      previewCalls: [],
      applyCalls: [],
      snoozeCalls: [],
      snapshotCalls: [],
      runCliCalls: [],
      typedCalls: [],
    };
  }

  function loadState() {
    try {
      const raw = sessionStorage.getItem(CONFIG.mockKey);
      if (raw) return JSON.parse(raw);
    } catch (e) {
      // Fall back to the embedded scenario.
    }
    return initialState();
  }

  const state = loadState();
  function saveState() {
    try {
      sessionStorage.setItem(CONFIG.mockKey, JSON.stringify(state));
    } catch (e) {
      // Session storage is only a reload aid.
    }
  }

  function summaryFor(items, filter) {
    const visible = (items || []).filter(
      (item) => Array.isArray(item.eligible_filters) && item.eligible_filters.includes(filter)
    );
    return {
      never: visible.filter((item) => item.reason === "never_used").length,
      stale: visible.filter((item) => item.reason === "stale").length,
      total: visible.length,
      actionable_skills: visible.filter((item) => Number(item.actionable_links) > 0).length,
      actionable_links: visible.reduce((sum, item) => sum + (Number(item.actionable_links) || 0), 0),
      blocked_skills: visible.filter(
        (item) => Array.isArray(item.blocked_clients) && item.blocked_clients.length > 0
      ).length,
    };
  }

  function clientGuidance(name) {
    return (CONFIG.preview.clients || []).find((client) => client.name === name) || null;
  }

  function clientPath(name) {
    if (name === "Codex") return "~/.codex/skills";
    if (name === "Cursor") return "~/.cursor/skills";
    if (name === "DeepSeek Harness") return "~/.dsh/skills";
    const safe = String(name || "client").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
    return "~/clients/" + (safe || "client") + "/skills";
  }

  function previewResponse(request) {
    const response = clone(state.previewFixture);
    response.filter = request.filter || "14";
    response.default_filter = response.default_filter || "14";
    response.snoozed = state.snoozed === true;
    response.preview_revision = response.preview_revision || state.previewRevision || "rev-preview-1";
    response.now = request.now || response.now;
    response.generated_at = response.now;
    return response;
  }

  function recomputePostPreview(snapshot) {
    const post = clone(state.previewFixture);
    const rows = (snapshot.skills && snapshot.skills.clients_states) || [];
    post.items = (post.items || []).map((item) => {
      const enabled = [];
      const actionable = [];
      const blocked = [];
      for (const row of rows) {
        if (!row || !row.states || row.states[item.name] !== "enabled") continue;
        enabled.push(row.name);
        if (row.skill_link_form === "per_skill") actionable.push(row.name);
        else blocked.push(row.name);
      }
      return Object.assign({}, item, {
        enabled_clients: enabled,
        actionable_clients: actionable,
        blocked_clients: blocked,
        enabled_count: enabled.length,
        actionable_links: actionable.length,
        total_clients: rows.length,
      });
    }).filter((item) => item.enabled_count > 0);
    const summaryByFilter = {};
    for (const filter of FILTERS) summaryByFilter[filter] = summaryFor(post.items, filter);
    post.summary_by_filter = summaryByFilter;
    post.summary = summaryByFilter[post.default_filter || "14"] || summaryByFilter["14"];
    post.preview_revision = "rev-preview-post";
    post.snoozed = state.snoozed === true;
    return post;
  }

  function applyResponse(request) {
    if (state.applyMode === "stale") {
      const stale = new Error("preview revision is stale");
      stale.code = "stale_preview";
      throw stale;
    }
    const preview = clone(state.previewFixture);
    const requested = Array.isArray(request.skill_names) ? request.skill_names : [];
    const selected = (preview.items || []).filter(
      (item) => Array.isArray(item.eligible_filters)
        && item.eligible_filters.includes(request.filter)
        && requested.includes(item.name)
    );
    const snapshot = clone(state.snapshot);
    const receiptItems = [];
    const targets = [];
    const changed = [];
    let updatedCount = 0;
    let partialCount = 0;
    let blockedCount = 0;
    let errorCount = 0;
    const results = selected.map((item) => {
      const clients = [];
      const localReceipts = [];
      for (const name of item.actionable_clients || []) {
        let status = "updated";
        let reason = "";
        let message = "disabled " + item.name;
        let verification = "verified";
        if (
          state.applyMode === "partial"
          && CONFIG.partialSkill === item.name
          && CONFIG.partialClient === name
        ) {
          status = "error";
          reason = "permission_denied";
          message = "disable failed: permission denied";
          verification = "failed";
          errorCount += 1;
        }
        const displayPath = clientPath(name);
        clients.push({
          client: name,
          status,
          reason,
          message,
          path: displayPath,
          verification,
          migrate_command: null,
          manual_steps: [],
        });
        const target = item.name + " -> " + name;
        const receiptStatus = status === "updated" ? "succeeded" : "failed";
        localReceipts.push({
          backup: null,
          changed: status === "updated",
          error: status === "error"
            ? { code: "permission_denied", details: [], message }
            : null,
          recovery: null,
          status: receiptStatus,
          target,
          verification,
        });
        if (status === "updated") {
          changed.push(target);
          const row = (snapshot.skills.clients_states || []).find((entry) => entry.name === name);
          if (row) {
            row.states = row.states || {};
            row.states[item.name] = "disabled";
          }
        }
      }
      for (const name of item.blocked_clients || []) {
        const guidance = clientGuidance(name);
        const displayPath = clientPath(name);
        const migrate = guidance && guidance.migrate_command ? guidance.migrate_command : null;
        const steps = guidance && Array.isArray(guidance.manual_steps)
          ? guidance.manual_steps.slice()
          : [];
        clients.push({
          client: name,
          status: "blocked",
          reason: "root_form",
          message: "root form: migrate to per-skill links first",
          path: displayPath,
          verification: "skipped",
          migrate_command: migrate,
          manual_steps: steps,
        });
        blockedCount += 1;
        const target = item.name + " -> " + name;
        localReceipts.push({
          backup: null,
          changed: false,
          error: null,
          recovery: null,
          status: "blocked",
          target,
          verification: "skipped",
        });
      }
      for (const receipt of localReceipts) {
        receiptItems.push(receipt);
        targets.push(receipt.target);
      }
      const hasError = clients.some((client) => client.status === "error");
      const status = hasError ? "partial" : "updated";
      if (status === "partial") partialCount += 1;
      else updatedCount += 1;
      return {
        name: item.name,
        status,
        reason: "",
        message: hasError ? "部分客户端未完成" : "已移除所选客户端链接",
        actionable_clients: item.actionable_clients || [],
        blocked_clients: item.blocked_clients || [],
        skill_body_retained: true,
        verification: hasError ? "failed" : "verified",
        undo_action: {
          kind: "enable_skill",
          skill: item.name,
          clients: item.actionable_clients || [],
        },
        clients,
      };
    });
    const ok = results.every((item) => ["updated", "unchanged", "dry-run", "skipped"].includes(item.status));
    const postPreview = recomputePostPreview(snapshot);
    state.snapshot = snapshot;
    state.previewFixture = postPreview;
    state.previewRevision = postPreview.preview_revision;
    saveState();
    return {
      kind: "skill-cleanup-apply",
      ok,
      dry_run: !!request.dry_run,
      filter: request.filter,
      preview_revision: request.expected_preview_revision || "",
      requested,
      summary: {
        requested: requested.length,
        updated: updatedCount,
        partial: partialCount,
        blocked: blockedCount,
        error: errorCount,
      },
      results,
      coverage: postPreview.coverage,
      warnings: postPreview.warnings,
      post_preview: postPreview,
      state_changed_since_preview: false,
      receipt: {
        action: "skill_cleanup_apply",
        backup: null,
        changed,
        id: "cleanup-receipt-1",
        items: receiptItems,
        occurred_at: "2026-12-22T04:01:00Z",
        recovery: {
          clients: results.flatMap((item) => item.actionable_clients || []),
          kind: "enable_skills",
          message: "重新启用即可恢复",
          path: null,
          skill: null,
        },
        sensitivity: "internal",
        status: ok ? "succeeded" : "partial",
        targets,
        verification: ok ? "verified" : "failed",
      },
    };
  }

  function snoozeResponse(request) {
    const previous = state.snoozed === true;
    const target = request.action === "dismiss";
    if (!request.dry_run) {
      state.snoozed = target;
      saveState();
    }
    return {
      backup: null,
      changed: previous !== target,
      message: "",
      path: "~/skill_cleanup_state.yaml",
      previous_dismissed: previous,
      rolled_back: false,
      state: {
        dismissed: request.dry_run ? previous : target,
        dismissed_at: target ? "2026-12-22T04:01:00Z" : null,
        updated_at: "2026-12-22T04:01:00Z",
        version: 1,
      },
      status: request.dry_run ? "dry-run" : "succeeded",
    };
  }

  function envelope(code, stdout, stderr) {
    return JSON.stringify({
      cancelled: false,
      code,
      stderr: stderr || "",
      stdout: typeof stdout === "string" ? stdout : JSON.stringify(stdout == null ? {} : stdout),
    });
  }

  function runCli(args) {
    const argv = Array.isArray(args) ? args : [];
    const flag = String(argv[0] || "");
    if (flag === "--version") {
      return envelope(0, {
        build: 248,
        full: "v1.0.0 (build 248)",
        name: "Skill MCP Studio",
        version: "1.0.0",
      });
    }
    if (flag === "--management") {
      return envelope(0, state.snapshot);
    }
    if (flag === "--locale-bundle") {
      const code = String(argv[1] || "zh");
      const messages = code === "en" ? CONFIG.localeEn : CONFIG.localeZh;
      return envelope(0, { code, messages, missing: [] });
    }
    if (flag === "--get-setting") {
      return envelope(0, { value: argv[1] === "patrol_interval_minutes" ? 15 : false });
    }
    if (flag === "--dsh-plugins") {
      return envelope(0, {
        plugins: [],
        profiles: [],
        profiles_dir: "~/.dsh/profiles",
        summary: { broken: 0, enabled: 0, installed_only: 0, plugins: 0, profiles: 0 },
      });
    }
    if (flag === "--list-rules") return envelope(0, { rows: [] });
    if (flag === "--shared-rules-get") return envelope(0, { content: "", ok: true, rows: [] });
    if (flag === "--shared-rules-audit") {
      return envelope(0, {
        ok: true,
        rows: [],
        summary: { absent: 0, clients: 0, current: 0, missing: 0, stale: 0 },
      });
    }
    if (flag === "--list-languages") {
      return envelope(0, {
        current: "zh",
        custom_dir: "~/skill-mcp-studio/locales",
        languages: [
          { code: "en", name: "English", origin: "builtin" },
          { code: "zh", name: "中文", origin: "builtin" },
        ],
      });
    }
    if (flag === "--icloud-backup-status") {
      return envelope(0, { available: false, items: [], reason: "not configured" });
    }
    if (flag === "--ai-status") {
      return envelope(0, {
        api_key_set: false,
        base_url: "",
        model: "",
        ready: false,
      });
    }
    if (flag === "--skill-insight") return envelope(0, { error: "disabled in UI test" });
    if (flag === "--snapshot") {
      return envelope(0, {
        dimensions: {},
        ignored_count: 0,
        is_first: true,
        summary: {},
        totals: {},
      });
    }
    if (flag === "--auth-secret-status") return envelope(0, { endpoints: [] });
    if (flag === "--list-market-sources") {
      return envelope(0, { fallback: true, invalid: [], sources: [] });
    }
    return envelope(0, {});
  }

  async function invoke(name, args) {
    const commandArgs = args && typeof args === "object" ? args : {};
    const request = commandArgs.request && typeof commandArgs.request === "object"
      ? commandArgs.request
      : {};
    if (["preview_skill_cleanup", "apply_skill_cleanup", "set_skill_cleanup_snooze", "get_snapshot"].includes(name)) {
      state.typedCalls.push({
        name,
        request: clone(request),
        wrapperKeys: Object.keys(commandArgs),
      });
      if (state.typedCalls.length > 200) state.typedCalls.shift();
    }
    if (name === "preview_skill_cleanup") {
      state.previewCalls.push(clone(request));
      saveState();
      return previewResponse(request);
    }
    if (name === "apply_skill_cleanup") {
      state.applyCalls.push(clone(request));
      saveState();
      return applyResponse(request);
    }
    if (name === "set_skill_cleanup_snooze") {
      state.snoozeCalls.push(clone(request));
      saveState();
      return snoozeResponse(request);
    }
    if (name === "get_snapshot") {
      state.snapshotCalls.push(clone(request));
      saveState();
      return clone(state.snapshot);
    }
    if (name === "run_cli") {
      const argv = Array.isArray(commandArgs.args) ? commandArgs.args : [];
      state.runCliCalls.push(argv.slice());
      if (state.runCliCalls.length > 200) state.runCliCalls.shift();
      saveState();
      return runCli(argv);
    }
    const error = new Error("Unexpected Tauri command in cleanup test: " + name);
    error.code = "unexpected_command";
    throw error;
  }

  window.__TAURI__ = { core: { invoke } };
  window.__SMS_CLEANUP_MOCK__ = {
    getState: () => clone(state),
    resetCalls: () => {
      state.previewCalls = [];
      state.applyCalls = [];
      state.snoozeCalls = [];
      state.snapshotCalls = [];
      state.runCliCalls = [];
      state.typedCalls = [];
      saveState();
    },
  };
})();`;
}

function startStaticServer() {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      try {
        const requestUrl = new URL(req.url || "/", "http://127.0.0.1");
        let pathname = decodeURIComponent(requestUrl.pathname);
        if (pathname === "/") pathname = "/gui/dashboard.html";
        if (!pathname.startsWith("/gui/") && !pathname.startsWith("/locale/")) {
          res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
          res.end("not found");
          return;
        }
        const resolved = path.resolve(ROOT, `.${pathname}`);
        const allowedRoots = [
          path.join(ROOT, "gui") + path.sep,
          path.join(ROOT, "locale") + path.sep,
        ];
        if (!allowedRoots.some((prefix) => resolved.startsWith(prefix))) {
          res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
          res.end("forbidden");
          return;
        }
        if (!statSync(resolved).isFile()) {
          res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
          res.end("not found");
          return;
        }
        const body = readFileSync(resolved);
        res.writeHead(200, {
          "Cache-Control": "no-store",
          "Content-Type": MIME[path.extname(resolved)] || "application/octet-stream",
        });
        res.end(body);
      } catch (error) {
        res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
        res.end("not found");
      }
    });
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      resolve({
        close: () => new Promise((done) => server.close(done)),
        url: `http://127.0.0.1:${address.port}`,
      });
    });
  });
}

async function openScenarioPage(browser, baseUrl, config) {
  const page = await openPage(browser, {
    url: `${baseUrl}/gui/dashboard.html`,
    initScripts: [buildMockScript(config)],
    timeoutMs: 20000,
  });
  try {
    await page.waitFor(
      `window.__SMS_CLEANUP_MOCK__ && document.querySelector("#skills-list") && document.querySelector("#skills-list").textContent.includes("never-skill")`,
      { timeout: 20000 },
    );
  } catch (error) {
    const diagnostic = await page.evaluate(`({
      hasMock: Boolean(window.__SMS_CLEANUP_MOCK__),
      modal: String(document.querySelector("#modal-root")?.textContent || "").slice(0, 500),
      skillsList: String(document.querySelector("#skills-list")?.textContent || "").slice(0, 300),
      foot: String(document.querySelector("#foot-version")?.textContent || ""),
      lastError: String(localStorage.getItem("sms.lastCliError") || ""),
      lastFail: String(localStorage.getItem("sms.lastCliFail") || ""),
    })`).catch(() => null);
    process.stderr.write(
      `Page diagnostic: ${JSON.stringify(diagnostic)}\n`
      + `Page exceptions: ${JSON.stringify(page.errors)}\n`
      + `Console errors: ${JSON.stringify(page.consoleErrors)}\n`,
    );
    throw error;
  }
  return page;
}

async function mockState(page) {
  return page.evaluate("window.__SMS_CLEANUP_MOCK__.getState()");
}

async function checkedCount(page) {
  return page.evaluate(
    `document.querySelectorAll('#skill-cleanup-list .cleanup-check[aria-checked="true"]').length`,
  );
}

async function panelRevision(page) {
  return page.evaluate(
    `document.querySelector("#skill-cleanup-panel")?.dataset.previewRevision || ""`,
  );
}

async function enterSkillsAndWaitPreview(page) {
  await page.click("#nav-skills");
  await page.waitFor(
    `window.__SMS_CLEANUP_MOCK__.getState().previewCalls.length >= 1`,
    { timeout: 10000 },
  );
}

async function openPanelFromBanner(page) {
  await page.click('#skill-cleanup-banner [data-action="open-skill-cleanup"]');
  await page.waitFor(
    `!document.querySelector("#skill-cleanup-panel").classList.contains("hidden")`,
  );
}

async function openPanelFromMoreMenu(page) {
  await page.click('#page-skills [data-action="skills-more"]');
  await page.waitFor(
    `Boolean(document.querySelector('#pop-root .pop-menu [data-action="open-skill-cleanup"]'))`,
  );
  await page.click('#pop-root .pop-menu [data-action="open-skill-cleanup"]');
  await page.waitFor(
    `!document.querySelector("#skill-cleanup-panel").classList.contains("hidden")`,
  );
}

function assertNoInlineStyles(html) {
  assert.doesNotMatch(html, /\sstyle\s*=/i);
  assert.doesNotMatch(html, /\bcolor\s*:/i);
}

async function assertNoCleanupCli(state) {
  const bad = state.runCliCalls.filter((args) => args.some(
    (arg) => /--skill-cleanup|--cleanup-skills/.test(String(arg)),
  ));
  assert.equal(
    bad.length,
    0,
    `cleanup must not call run_cli: ${JSON.stringify(bad)}`,
  );
}

async function scenarioStartupAndApply(browser, baseUrl) {
  const config = {
    name: "startup-apply",
    initialSnoozed: false,
    preview: makePreview(),
    snapshot: makeSnapshot(),
    applyMode: "success",
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    let state = await mockState(page);
    assert.equal(state.previewCalls.length, 0, "startup must not request cleanup preview");
    assert.equal(await page.visible("#skill-cleanup-panel"), false, "startup must not open panel");
    assert.equal(await page.visible("#skill-cleanup-banner"), false, "banner is hidden before Skills");
    assert.equal((await page.text("#modal-root")).trim(), "", "startup must not show a modal");

    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    assert.equal(await page.visible("#skill-cleanup-banner"), true);
    assert.equal(await page.visible("#skill-cleanup-panel"), false, "banner must not auto-open panel");

    state = await mockState(page);
    assert.equal(state.previewCalls.length, 1);
    assert.deepEqual(Object.keys(state.previewCalls[0]).sort(), ["filter", "now"]);
    assert.equal(state.previewCalls[0].filter, "14");
    assert.equal(Number.isNaN(Date.parse(state.previewCalls[0].now)), false);
    const previewTypedCall = state.typedCalls.find((call) => call.name === "preview_skill_cleanup");
    assert.deepEqual(previewTypedCall.wrapperKeys, ["request"]);
    assert.deepEqual(Object.keys(previewTypedCall.request).sort(), ["filter", "now"]);
    assert.equal(Object.prototype.hasOwnProperty.call(state.previewCalls[0], "snoozed"), false);
    const bannerText = await page.text("#skill-cleanup-banner");
    assert.match(bannerText, /按本机 Codex 会话日志统计/);
    assert.match(bannerText, /从未使用 2 个/);
    assert.match(bannerText, /达到阈值未使用 3 个/);
    assertNoInlineStyles(await page.html("#skill-cleanup-banner"));

    await openPanelFromBanner(page);
    assert.equal(await checkedCount(page), 4, "sufficient coverage selects actionable skills");
    assert.equal(
      await page.evaluate(`document.querySelector("#skill-cleanup-selection").dataset.selectedCount`),
      "4",
    );
    assert.equal(await panelRevision(page), "rev-preview-1");

    const expectedChecked = { never: 1, "7": 5, "14": 4, "30": 3, "90": 2 };
    for (const filter of FILTERS) {
      await page.click(`#skill-cleanup-filter [data-filter="${filter}"]`);
      await page.waitFor(
        `document.querySelector('#skill-cleanup-filter .seg-btn.active')?.dataset.filter === ${JSON.stringify(filter)}`,
      );
      assert.equal(await checkedCount(page), expectedChecked[filter], `default selection for ${filter}`);
      assert.equal(await panelRevision(page), "rev-preview-1");
      assert.equal((await mockState(page)).previewCalls.length, 1, "filter switch must not re-preview");
    }

    await page.click('#skill-cleanup-filter [data-filter="14"]');
    await page.click('#skill-cleanup-filter [data-filter="7"]');
    await page.waitFor(
      `document.querySelector('#skill-cleanup-filter .seg-btn.active')?.dataset.filter === "7"`,
    );
    assert.equal(await checkedCount(page), 5);
    assert.equal(await panelRevision(page), "rev-preview-1");

    await page.click("#skill-cleanup-apply");
    await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
    const confirmText = await page.text("#modal-root");
    assert.match(confirmText, /仅移除客户端链接，不删除技能本体/);
    await page.press("Escape");
    await page.waitFor(`String(document.querySelector("#modal-root").textContent || "").trim() === ""`);
    assert.equal(await page.visible("#skill-cleanup-panel"), true, "Esc cancels confirm, keeps panel");
    assert.equal((await mockState(page)).applyCalls.length, 0, "cancelled confirm must not apply");
    const afterCancel = await page.activeElement();
    assert.equal(afterCancel.id, "skill-cleanup-apply", "focus returns to apply after cancel");

    await page.click("#skill-cleanup-apply");
    await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
    await page.click("#cfm-yes");
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().applyCalls.length === 1`);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-results").classList.contains("hidden")`,
    );

    state = await mockState(page);
    const applyRequest = state.applyCalls[0];
    assert.deepEqual(
      Object.keys(applyRequest).sort(),
      ["dry_run", "expected_preview_revision", "filter", "skill_names"],
    );
    assert.equal(applyRequest.dry_run, false);
    assert.equal(applyRequest.expected_preview_revision, "rev-preview-1");
    assert.equal(applyRequest.filter, "7");
    assert.equal(applyRequest.skill_names.length, 5);
    assert.deepEqual(
      applyRequest.skill_names,
      ["never-skill", "stale-10-skill", "stale-20-skill", "stale-40-skill", "stale-120-skill"],
    );

    const skillsSnapshotCalls = state.snapshotCalls.filter(
      (call) => Array.isArray(call.only) && call.only.length === 1 && call.only[0] === "skills",
    );
    assert.ok(skillsSnapshotCalls.length >= 1, "apply must refresh snapshot badges");
    assert.deepEqual(Object.keys(skillsSnapshotCalls[0]).sort(), ["only", "profile"]);
    assert.deepEqual(skillsSnapshotCalls[0].only, ["skills"]);
    assert.equal(skillsSnapshotCalls[0].profile, null);

    const resultsText = await page.text("#skill-cleanup-results");
    assert.match(resultsText, /never-skill/);
    assert.match(resultsText, /stale-10-skill/);
    assert.equal(await page.visible("#skill-cleanup-panel"), true, "panel stays open after apply");
    await page.waitFor(
      `document.querySelector('[data-skill="never-skill"] .st-count, [data-skill="never-skill"] .sk-count')?.textContent.includes("1/3")`,
      { timeout: 10000 },
    );
    assert.equal(
      await page.evaluate(
        `document.querySelector('[data-skill="never-skill"] .st-count, [data-skill="never-skill"] .sk-count')?.textContent.includes("1/3")`,
      ),
      true,
    );
    assertNoInlineStyles(await page.html("#skill-cleanup-panel"));
    await assertNoCleanupCli(state);
  } finally {
    await page.close();
  }
}

async function scenarioCoverageGate(browser, baseUrl, quality) {
  const config = {
    name: `coverage-${quality}`,
    initialSnoozed: false,
    preview: makePreview({ quality }),
    snapshot: makeSnapshot(),
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await openPanelFromBanner(page);
    const overview = await page.text("#skill-cleanup-overview");
    assert.match(overview, quality === "partial" ? /部分/ : /不足/);
    assert.equal(await checkedCount(page), 0, `${quality} must not default-select`);
    assert.equal(
      await page.evaluate(`document.querySelector("#skill-cleanup-apply").disabled`),
      true,
    );
    assert.equal(
      await page.evaluate(
        `document.querySelector("#skill-cleanup-select-all").classList.contains("hidden")`,
      ),
      true,
      "partial/insufficient must not offer override select-all",
    );
    assert.match(await page.text("#skill-cleanup-notice"), /日志覆盖不足/);

    await page.click("#skill-cleanup-list .cleanup-check:not([disabled])");
    assert.equal(await checkedCount(page), 1, "manual selection remains allowed");
    assert.equal(
      await page.evaluate(`document.querySelector("#skill-cleanup-apply").disabled`),
      false,
    );
  } finally {
    await page.close();
  }
}

async function scenarioMigrationGuidance(browser, baseUrl) {
  const guardedClients = CLIENTS.map((client) => {
    if (client.name === "DeepSeek Harness") return client;
    if (["Readonly Root", "Mixed Client", "Unknown Client"].includes(client.name)) {
      return {
        ...client,
        migrate_command: `skill-mcp-studio-cli --must-not-render --client "${client.name}"`,
      };
    }
    return client;
  });
  const config = {
    name: "migration-guidance",
    initialSnoozed: false,
    preview: makePreview({ clients: guardedClients }),
    snapshot: makeSnapshot(),
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await openPanelFromBanner(page);
    const notice = await page.text("#skill-cleanup-notice");
    assert.match(
      notice,
      /skill-mcp-studio-cli --migrate-skill-links --client "DeepSeek Harness"/,
    );
    assert.match(notice, /Readonly Root 不支持自动迁移/);
    assert.match(notice, /先备份 Mixed Client 的技能目录/);
    assert.match(notice, /确认 Unknown Client 的技能目录形态后再整理/);
    assert.doesNotMatch(notice, /--must-not-render/);
    assert.equal(notice.split("skill-mcp-studio-cli").length - 1, 1);
  } finally {
    await page.close();
  }
}

async function scenarioPartialResult(browser, baseUrl) {
  const config = {
    name: "partial-result",
    initialSnoozed: false,
    preview: makePreview(),
    snapshot: makeSnapshot(),
    applyMode: "partial",
    partialSkill: "never-skill",
    partialClient: "Codex",
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await openPanelFromBanner(page);
    await page.click("#skill-cleanup-apply");
    await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
    assert.match(await page.text("#modal-root"), /仅移除客户端链接，不删除技能本体/);
    await page.click("#cfm-yes");
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().applyCalls.length === 1`);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-results").classList.contains("hidden")`,
    );

    assert.equal(await page.visible("#skill-cleanup-panel"), true);
    assert.equal((await page.text("#modal-root")).trim(), "");
    const results = await page.text("#skill-cleanup-results");
    assert.match(results, /never-skill/);
    assert.match(results, /permission_denied/);
    assert.match(results, /~\/\.codex\/skills/);
    assert.match(results, /never-skill -> Codex/);
    assert.match(results, /never-skill -> DeepSeek Harness/);
    assert.match(results, /部分成功/);
    assert.match(results, /阻塞/);
    assert.equal(
      await page.evaluate(
        `document.querySelectorAll('#skill-cleanup-results details[data-status="partial"]').length >= 1`,
      ),
      true,
    );
    assert.equal(
      await page.evaluate(
        `document.querySelectorAll('#skill-cleanup-results .cleanup-result-client[data-status="error"]').length >= 1`,
      ),
      true,
    );
    assert.equal(
      await page.evaluate(
        `document.querySelectorAll('#skill-cleanup-results .cleanup-receipt-item[data-status="blocked"]').length >= 1`,
      ),
      true,
    );
    assert.match(await page.text("#skill-cleanup-status"), /以下是逐项结果|以下为逐项结果/);

    await page.focus(".cleanup-result-summary");
    assert.equal(
      await page.evaluate(`document.querySelector(".cleanup-result-item").open`),
      true,
    );
    await page.press("Enter");
    await page.waitFor(`!document.querySelector(".cleanup-result-item").open`);
    await page.press("Space");
    await page.waitFor(`document.querySelector(".cleanup-result-item").open`);
  } finally {
    await page.close();
  }
}

async function scenarioStalePreview(browser, baseUrl) {
  const config = {
    name: "stale-preview",
    initialSnoozed: false,
    preview: makePreview(),
    snapshot: makeSnapshot(),
    applyMode: "stale",
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await openPanelFromBanner(page);
    await page.click("#skill-cleanup-apply");
    await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
    await page.click("#cfm-yes");
    await page.waitFor(
      `window.__SMS_CLEANUP_MOCK__.getState().applyCalls.length === 1 && window.__SMS_CLEANUP_MOCK__.getState().previewCalls.length === 2`,
      { timeout: 10000 },
    );
    await page.waitForText("#skill-cleanup-status", "状态已变化");
    const state = await mockState(page);
    assert.equal(state.applyCalls.length, 1, "stale apply must not retry the write");
    assert.equal(state.previewCalls.length, 2, "stale apply refreshes preview once");
    assert.equal(await page.visible("#skill-cleanup-panel"), true);
    assert.equal(await page.visible("#skill-cleanup-results"), false);
    assert.equal((await page.text("#skill-cleanup-results")).trim(), "");
  } finally {
    await page.close();
  }
}

async function scenarioSnoozeAndReload(browser, baseUrl) {
  const config = {
    name: "snooze-reload",
    initialSnoozed: false,
    preview: makePreview(),
    snapshot: makeSnapshot(),
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await page.click('#skill-cleanup-banner [data-action="skill-cleanup-dismiss-banner"]');
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 1`);
    await page.waitFor(
      `document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    let state = await mockState(page);
    assert.deepEqual(Object.keys(state.snoozeCalls[0]).sort(), ["action", "dry_run"]);
    assert.equal(state.snoozeCalls[0].action, "dismiss");
    assert.equal(state.snoozeCalls[0].dry_run, false);

    await openPanelFromMoreMenu(page);
    assert.equal(await page.visible("#skill-cleanup-restore"), true);
    await page.click("#skill-cleanup-restore");
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 2`);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    state = await mockState(page);
    assert.equal(state.snoozeCalls[1].action, "restore");

    await page.click('#skill-cleanup-banner [data-action="skill-cleanup-dismiss-banner"]');
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 3`);
    await page.waitFor(
      `document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await page.evaluate(`(() => {
      const button = document.querySelector("#skill-cleanup-restore");
      if (!button) return false;
      button.click();
      button.click();
      return true;
    })()`);
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 4`);
    await new Promise((resolve) => setTimeout(resolve, 150));
    state = await mockState(page);
    assert.equal(state.snoozeCalls.length, 4, "duplicate restore click must be re-entry guarded");
    assert.equal(await page.visible("#skill-cleanup-banner"), true);

    await page.click('#skill-cleanup-banner [data-action="skill-cleanup-dismiss-banner"]');
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 5`);
    await page.waitFor(
      `document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    const beforeReload = await mockState(page);
    const previewsBefore = beforeReload.previewCalls.length;

    await page.reload();
    await page.waitFor(
      `window.__SMS_CLEANUP_MOCK__ && document.querySelector("#skills-list") && document.querySelector("#skills-list").textContent.includes("never-skill")`,
      { timeout: 20000 },
    );
    assert.equal(await page.visible("#skill-cleanup-panel"), false);
    await page.click("#nav-skills");
    await page.waitFor(
      `window.__SMS_CLEANUP_MOCK__.getState().previewCalls.length === ${previewsBefore + 1}`,
      { timeout: 10000 },
    );
    assert.equal(
      await page.visible("#skill-cleanup-banner"),
      false,
      "backend snoozed=true must hide banner after reload",
    );
    await openPanelFromMoreMenu(page);
    assert.equal(await page.visible("#skill-cleanup-restore"), true);
    await page.click("#skill-cleanup-restore");
    await page.waitFor(`window.__SMS_CLEANUP_MOCK__.getState().snoozeCalls.length === 6`);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    state = await mockState(page);
    for (const call of state.snoozeCalls) {
      assert.deepEqual(Object.keys(call).sort(), ["action", "dry_run"]);
      assert.equal(call.dry_run, false);
    }
    for (const call of state.previewCalls) {
      assert.deepEqual(Object.keys(call).sort(), ["filter", "now"]);
      assert.equal(Object.prototype.hasOwnProperty.call(call, "snoozed"), false);
    }
  } finally {
    await page.close();
  }
}

async function scenarioKeyboardXssAndPalette(browser, baseUrl) {
  const maliciousItem = {
    name: '<img src=x onerror="window.__cleanupXss=1">',
    reason: "never_used",
    last_used: null,
    idle_days: null,
    eligible_filters: ["never", "7", "14", "30", "90"],
    enabled_clients: ["<svg onload=window.__cleanupXss=2>"],
    actionable_clients: ["<svg onload=window.__cleanupXss=2>"],
    blocked_clients: [],
    enabled_count: 1,
    actionable_links: 1,
    total_clients: 3,
  };
  const maliciousClient = {
    name: "<script>window.__cleanupXss=3</script>",
    skill_link_form: "mixed",
    fix_supported: true,
    actionable: false,
    migrate_command: "skill-mcp-studio-cli --must-not-render",
    manual_steps: ['<img src=x onerror="window.__cleanupXss=4">'],
  };
  const config = {
    name: "keyboard-xss-palette",
    initialSnoozed: false,
    preview: makePreview({
      items: [...ITEMS, maliciousItem],
      clients: [...CLIENTS, maliciousClient],
    }),
    snapshot: makeSnapshot(),
  };
  const page = await openScenarioPage(browser, baseUrl, config);
  try {
    await enterSkillsAndWaitPreview(page);
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-banner").classList.contains("hidden")`,
    );
    await openPanelFromBanner(page);
    assert.equal(await page.evaluate(`window.__cleanupXss`), undefined);
    assert.equal(
      await page.evaluate(
        `document.querySelectorAll("#skill-cleanup-panel img, #skill-cleanup-panel script").length`,
      ),
      0,
    );
    assert.equal(
      await page.evaluate(
        `document.querySelectorAll("#skill-cleanup-panel [style], #skill-cleanup-banner [style]").length`,
      ),
      0,
    );

    await page.focus('#skill-cleanup-filter [data-filter="7"]');
    await page.press("Space");
    await page.waitFor(
      `document.querySelector('#skill-cleanup-filter .seg-btn.active')?.dataset.filter === "7"`,
    );
    await page.focus('#skill-cleanup-filter [data-filter="never"]');
    await page.press("Enter");
    await page.waitFor(
      `document.querySelector('#skill-cleanup-filter .seg-btn.active')?.dataset.filter === "never"`,
    );

    const checkSelector = "#skill-cleanup-list .cleanup-check:not([disabled])";
    await page.waitFor(`Boolean(document.querySelector(${JSON.stringify(checkSelector)}))`);
    await page.focus(checkSelector);
    const before = await page.evaluate(
      `document.querySelector(${JSON.stringify(checkSelector)}).getAttribute("aria-checked")`,
    );
    await page.press("Enter");
    await page.waitFor(
      `document.querySelector(${JSON.stringify(checkSelector)}).getAttribute("aria-checked") === ${JSON.stringify(before === "true" ? "false" : "true")}`,
    );
    await page.press("Space");
    await page.waitFor(
      `document.querySelector(${JSON.stringify(checkSelector)}).getAttribute("aria-checked") === ${JSON.stringify(before)}`,
    );

    await page.focus('#skill-cleanup-filter [data-filter="14"]');
    await page.press("Escape");
    await page.waitFor(
      `document.querySelector("#skill-cleanup-panel").classList.contains("hidden")`,
    );
    const active = await page.activeElement();
    assert.equal(active.action, "open-skill-cleanup", "focus returns to the opening trigger");

    await page.press("k", { modifiers: 2 });
    await page.waitFor(`Boolean(document.querySelector("#pop-root .palette"))`);
    await page.waitForText("#pop-root", "清理未使用");
    await page.clickContaining(".pal-item", "清理未使用");
    await page.waitFor(
      `!document.querySelector("#skill-cleanup-panel").classList.contains("hidden")`,
    );
    await page.press("Escape");
    await page.waitFor(
      `document.querySelector("#skill-cleanup-panel").classList.contains("hidden")`,
    );
  } finally {
    await page.close();
  }
}

async function main() {
  const server = await startStaticServer();
  let browser = null;
  let passed = 0;
  try {
    try {
      browser = await launchChrome();
    } catch (error) {
      process.stderr.write(`Chrome unavailable: ${error.message}\n`);
      process.exitCode = 1;
      return;
    }
    process.stdout.write(`Using fixed browser ${browser.version}\n`);

    const scenarios = [
      ["startup, filters, revision-bound apply, badge refresh", () =>
        scenarioStartupAndApply(browser, server.url)],
      ["partial coverage gate", () =>
        scenarioCoverageGate(browser, server.url, "partial")],
      ["insufficient coverage gate", () =>
        scenarioCoverageGate(browser, server.url, "insufficient")],
      ["migration and manual guidance", () =>
        scenarioMigrationGuidance(browser, server.url)],
      ["partial results and receipt", () =>
        scenarioPartialResult(browser, server.url)],
      ["stale preview refresh", () =>
        scenarioStalePreview(browser, server.url)],
      ["dismiss, restore, re-entry guard, reload persistence", () =>
        scenarioSnoozeAndReload(browser, server.url)],
      ["keyboard, focus return, palette entry, XSS escaping", () =>
        scenarioKeyboardXssAndPalette(browser, server.url)],
    ];

    for (const [name, run] of scenarios) {
      process.stdout.write(`- ${name} ... `);
      await run();
      passed += 1;
      process.stdout.write("ok\n");
    }
    process.stdout.write(`cleanup UI: ${passed} scenarios passed\n`);
  } finally {
    if (browser) await browser.close();
    await server.close();
  }
}

main().catch((error) => {
  process.stderr.write(`cleanup UI failed: ${error.stack || error.message || error}\n`);
  process.exitCode = 1;
});
