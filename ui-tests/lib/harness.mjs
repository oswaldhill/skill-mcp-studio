import assert from "node:assert/strict";
import { readFileSync, statSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { launchChrome } from "./chrome.mjs";
import {
  InvocationError,
  loadParity,
  validateInvocation,
} from "./invoke.mjs";
import { openPage } from "./dom.mjs";

export const ROOT = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
export const NOW = "2026-12-22T04:00:00Z";

const MIME = {
  ".css": "text/css; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};

export function readLocalePair() {
  return {
    zh: JSON.parse(readFileSync(path.join(ROOT, "locale", "zh.json"), "utf8")),
    en: JSON.parse(readFileSync(path.join(ROOT, "locale", "en.json"), "utf8")),
  };
}

export function defaultSnapshot() {
  return {
    kind: "management",
    schema_version: 1,
    active_profile: "default",
    generated_at: NOW,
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
      unified_skills_dir: "~/synthetic/skills",
      auto_discover: { enabled: false, scan_paths: [], exclude_paths: [] },
      endpoints: [],
      language: "zh",
      patrol_enabled: false,
      patrol_interval_minutes: 15,
      skill_usage_auto_refresh: true,
      tool_paths: {},
      github_token: credentialMetadata(false),
    },
    agents: [
      {
        name: "Codex",
        type: "AI Agent",
        installed: true,
        is_agent: true,
        registered: true,
        install_state: "installed",
        skill_link_form: "per_skill",
        fix_supported: true,
        skills_total: 2,
        skills_enabled_count: 1,
        skills_dir_found: true,
        skills_paths: ["~/synthetic/codex/skills"],
        config_path: "~/synthetic/codex/config.toml",
        config_paths: ["~/synthetic/codex/config.toml"],
        mcp_attach: ["demo"],
        mcp_config_path: "~/synthetic/codex/mcp.json",
        supports_mcp: true,
        auto_configurable: true,
        skills_compliant: true,
      },
      {
        name: "Cursor",
        type: "AI IDE",
        installed: true,
        is_agent: true,
        registered: true,
        install_state: "installed",
        skill_link_form: "per_skill",
        fix_supported: true,
        skills_total: 2,
        skills_enabled_count: 0,
        skills_dir_found: true,
        skills_paths: ["~/synthetic/cursor/skills"],
        config_path: "~/synthetic/cursor/mcp.json",
        config_paths: ["~/synthetic/cursor/mcp.json"],
        mcp_attach: [],
        mcp_config_path: "~/synthetic/cursor/mcp.json",
        supports_mcp: true,
        auto_configurable: true,
        skills_compliant: true,
      },
    ],
    discovered_candidates: [],
    mcp: {
      endpoints: [
        {
          key: "demo",
          name: "Demo MCP",
          transport: "streamable-http",
          url: "http://127.0.0.1:9123/mcp",
          command: null,
          args: [],
          auth_mode: "none",
          auth_ref: null,
          mcp_attach: ["Codex"],
          legacy_names: [],
        },
      ],
      endpoint_keys: ["demo"],
      endpoint_status: [],
      clients: [
        {
          name: "Codex",
          supports_mcp: true,
          auto_configurable: true,
          config_path: "~/synthetic/codex/mcp.json",
          format: "json",
          expected_attach: ["demo"],
          observed_attach: ["demo"],
          missing_attach: [],
          undeclared_attach: [],
          mcp_attach: ["demo"],
          has_explicit_attach: true,
          inventory: [],
        },
        {
          name: "Cursor",
          supports_mcp: true,
          auto_configurable: true,
          config_path: "~/synthetic/cursor/mcp.json",
          format: "json",
          expected_attach: ["demo"],
          observed_attach: [],
          missing_attach: ["demo"],
          undeclared_attach: [],
          mcp_attach: [],
          has_explicit_attach: true,
          inventory: [],
        },
      ],
    },
    skills: {
      unified_dir: "~/synthetic/skills",
      skill_count: 2,
      skill_counts: { top_level: 2, nested: 0, total: 2 },
      skills: ["alpha", "beta"],
      skill_meta: {
        alpha: { name: "alpha", description: "Synthetic alpha skill." },
        beta: { name: "beta", description: "Synthetic beta skill." },
      },
      skill_nesting: {},
      nested_meta: {},
      clients_states: [
        {
          name: "Codex",
          skill_link_form: "per_skill",
          fix_supported: true,
          skills_paths: ["~/synthetic/codex/skills"],
          states: { alpha: "enabled", beta: "disabled" },
        },
        {
          name: "Cursor",
          skill_link_form: "per_skill",
          fix_supported: true,
          skills_paths: ["~/synthetic/cursor/skills"],
          states: { alpha: "disabled", beta: "disabled" },
        },
      ],
    },
    dsh: defaultDshReport(),
  };
}

export function defaultDshReport() {
  return {
    dsh_home: "~/synthetic/dsh",
    profiles_dir: "~/synthetic/dsh/profiles",
    reason: "",
    secrets_inline: true,
    summary: { plugins: 2, profiles: 2, enabled: 1, installed_only: 1, broken: 0 },
    profiles: [
      {
        name: "desktop",
        path: "~/synthetic/dsh/profiles/desktop",
        plugin_count: 1,
        enabled_count: 1,
        installed_only_count: 0,
        broken_count: 0,
        patch: { exists: true, entries: 2, layers: 1, has_secrets: true },
        plugins: [
          {
            name: "@synthetic/builtin-plugin",
            kind: "builtin",
            state: "enabled",
            enabled: true,
            version: "1.0.0",
            source_path: "",
            patch_file: "cordis.patch.yml",
            spec: "",
          },
        ],
      },
      {
        name: "work",
        path: "~/synthetic/dsh/profiles/work",
        plugin_count: 1,
        enabled_count: 0,
        installed_only_count: 1,
        broken_count: 0,
        patch: { exists: true, entries: 1, layers: 1, has_secrets: false },
        plugins: [
          {
            name: "synthetic-extra-plugin",
            kind: "registry",
            state: "installed",
            enabled: false,
            version: "2.3.4",
            source_path: "",
            patch_file: "cordis.patch.yml",
            spec: "",
          },
        ],
      },
    ],
  };
}

export function credentialMetadata(configured = false) {
  return {
    configured,
    source: configured ? "system_keychain" : "none",
    backend: configured ? "system_keychain" : "none",
    exists: configured,
    permissions_ok: true,
    updated_at: configured ? "2026-12-20T00:00:00Z" : null,
    resolution_state: configured ? "ready" : "missing",
  };
}

export function defaultSources() {
  return [
    {
      id: "icloud",
      label: "加密 iCloud 配置备份",
      scope: "icloud",
      path: "~/synthetic/icloud",
      contains_secrets: true,
      key_location: "system_keychain",
      cloud_allowed: true,
      included_in_sync: true,
      cross_device_restore: false,
      retention: "keep=1",
      restore_kind: "icloud",
      sensitive: true,
    },
    {
      id: "config_export",
      label: "脱敏配置导出",
      scope: "config_export",
      path: "~/synthetic/export",
      contains_secrets: false,
      key_location: "none",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: true,
      retention: "single",
      restore_kind: "import",
      sensitive: false,
    },
    {
      id: "config_backup",
      label: "配置 .bak",
      scope: "config_backups",
      path: "~/synthetic/config.bak",
      contains_secrets: true,
      key_location: "local_file",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "manual",
      restore_kind: "config_backup",
      sensitive: true,
    },
    {
      id: "skill_backup",
      label: "技能升级备份",
      scope: "skill_backups",
      path: "~/synthetic/skill_backups",
      contains_secrets: false,
      key_location: "none",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "keep=1",
      restore_kind: "skill_backup",
      sensitive: false,
    },
    {
      id: "skill_workspace_backup",
      label: "技能工作区备份",
      scope: "skill_workspace_backup",
      path: "~/synthetic/skills/_backup",
      contains_secrets: false,
      key_location: "none",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "manual",
      restore_kind: "skill_workspace",
      sensitive: false,
    },
    {
      id: "skill_workspace_trash",
      label: "技能回收站",
      scope: "skill_workspace_trash",
      path: "~/synthetic/skills/_trash",
      contains_secrets: false,
      key_location: "none",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "manual",
      restore_kind: "none",
      sensitive: false,
    },
    {
      id: "dsh_profile",
      label: "DSH profile 敏感备份",
      scope: "dsh_profile",
      path: "~/synthetic/dsh/backups",
      contains_secrets: true,
      key_location: "local_file",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "until_deleted",
      restore_kind: "dsh_profile",
      sensitive: true,
    },
    {
      id: "webdav",
      label: "WebDAV 同步",
      scope: "webdav",
      path: "~/synthetic/webdav",
      contains_secrets: false,
      key_location: "local_file",
      cloud_allowed: false,
      included_in_sync: true,
      cross_device_restore: true,
      retention: "last_synced",
      restore_kind: "none",
      sensitive: false,
    },
    {
      id: "operations",
      label: "操作回执",
      scope: "operations",
      path: "~/synthetic/operations.jsonl",
      contains_secrets: false,
      key_location: "none",
      cloud_allowed: false,
      included_in_sync: false,
      cross_device_restore: false,
      retention: "rotating",
      restore_kind: "none",
      sensitive: false,
    },
  ];
}

export function defaultDataOverview() {
  return {
    generated_at: NOW,
    sources: defaultSources(),
    icloud: {
      available: true,
      backup_dir: "~/synthetic/icloud",
      backups: [],
      count: 0,
      latest_at: null,
      key_location: "system_keychain",
      key_state: "present",
      legacy_env_key_present: false,
      import_available: false,
      cross_device_restore: false,
    },
    config_backups: [],
    skill_backups: [],
    skill_workspace_backups: [],
    skill_workspace_trash: [],
    dsh_backups: [],
    operations: { items: [], next_cursor: null, has_more: false },
  };
}

export function defaultSnapshotComparison(status = "unchanged") {
  return {
    status,
    is_first: status === "fresh",
    has_changes: status === "changed",
    dimensions: { agents: [], mcp: [], skills: [] },
    summary: { agents: 0, mcp: 0, skills: 0 },
    corrupt_reason: status === "corrupt" ? "synthetic corrupt snapshot" : null,
  };
}

export function defaultExternalTools() {
  return {
    generated_at: NOW,
    tools: [
      {
        id: "internal_cli",
        label: "internal_cli",
        feature: "core.cli",
        state: "available",
        path: "~/synthetic/bin/skill-mcp-studio-cli",
        version: "1.0.0",
        minimum_version: "1.0.0",
        expected_package: null,
        message: "",
      },
      {
        id: "git",
        label: "Git",
        feature: "skills.git",
        state: "available",
        path: "/usr/bin/git",
        version: "2.39.0",
        minimum_version: "2.30.0",
        expected_package: null,
        message: "",
      },
      {
        id: "node",
        label: "Node",
        feature: "skills.market",
        state: "available",
        path: "/usr/bin/node",
        version: "20.20.2",
        minimum_version: "20.0.0",
        expected_package: null,
        message: "",
      },
      {
        id: "skills",
        label: "npx skills@1.12.1",
        feature: "skills.market",
        state: "available",
        path: "/usr/bin/npx",
        version: "1.12.1",
        minimum_version: "1.12.1",
        expected_package: "skills@1.12.1",
        message: "",
      },
      {
        id: "pnpm",
        label: "pnpm",
        feature: "dsh.plugins",
        state: "too_old",
        path: "/usr/bin/pnpm",
        version: "7.0.0",
        minimum_version: "8.0.0",
        expected_package: null,
        message: "需要 pnpm 8.0.0 或更高版本",
      },
    ],
  };
}

export function defaultAiStatus() {
  return {
    configured: false,
    enabled: false,
    model: null,
    base_url_host: null,
    api_key: credentialMetadata(false),
    active_model_spec: null,
    permissions: {
      allow_local_reads: false,
      allow_network_tools: false,
      allow_modifications: false,
      allowed_read_roots: [],
    },
    last_checked_at: null,
  };
}

export function defaultMcpWorkspace() {
  const snap = defaultSnapshot();
  return {
    clients: snap.mcp.clients,
    endpoint_keys: snap.mcp.endpoint_keys,
    endpoint_status: [],
    endpoints: snap.mcp.endpoints,
  };
}

export function defaultWebdavStatus() {
  return {
    configured: false,
    credential: credentialMetadata(false),
    https_required: true,
    last_synced_at: null,
    pending_files: [],
    url_host: null,
  };
}

export function defaultResponses() {
  return {
    get_app_info: defaultSnapshot().app,
    get_snapshot: defaultSnapshot(),
    refresh_snapshot: defaultSnapshot(),
    get_snapshot_comparison: defaultSnapshotComparison(),
    generate_snapshot_and_compare: defaultSnapshotComparison("changed"),
    get_priority_queue: { generated_at: NOW, items: [] },
    run_audit: {
      generated_at: NOW,
      verdict: "ok",
      ok: true,
      findings: [],
      summary: { error: 0, ok: 1, total: 1, warning: 0 },
    },
    probe_endpoints: {
      summary: { failed: 0, not_run: 0, ok: 0, total: 0 },
      results: [],
    },
    run_diagnostics: {
      generated_at: NOW,
      verdict: "ok",
      checks: [],
      groups: [],
    },
    get_data_recovery_overview: defaultDataOverview(),
    get_external_tool_status: defaultExternalTools(),
    get_settings: defaultSnapshot().settings,
    get_setting: { key: "", value: null },
    get_mcp_workspace: defaultMcpWorkspace(),
    list_endpoints: { endpoints: defaultSnapshot().mcp.endpoints },
    list_mcp_inventory: { clients: [] },
    get_auth_secret_status: { entries: [] },
    get_dsh_plugins: defaultDshReport(),
    get_dsh_market: {
      cache_hit: false,
      categories: [],
      fetched_at: null,
      items: [],
      source: "npm",
    },
    get_ai_status: defaultAiStatus(),
    get_ai_prefs: {
      exclude: [],
      include: [],
      notes: "",
      history: [],
      updated_at: null,
    },
    get_ai_inventory: {
      generated_at: NOW,
      clients: [],
      dsh_profiles: [],
      endpoints: [],
      skills: [],
    },
    get_ai_tools: { tools: [] },
    get_ai_images: { images: [] },
    get_github_token_status: credentialMetadata(false),
    get_webdav_status: defaultWebdavStatus(),
    get_icloud_status: defaultDataOverview().icloud,
    list_operations: { items: [], next_cursor: null, has_more: false },
    list_ignored: { items: [] },
    list_rules: { clients: [] },
    get_shared_rules: {
      content: "",
      settings: { unified_dir: defaultSnapshot().settings.unified_skills_dir },
      audit: { ok: true, clients: [] },
    },
    audit_shared_rules: { ok: true, clients: [] },
    list_git_sources: {
      ahead: 0,
      auto_adopted: null,
      behind: 0,
      dirty: 0,
      enabled: 0,
      skills: 0,
      sources: [],
      total: 0,
    },
    list_languages: {
      current: "zh",
      custom_dir: "~/synthetic/locales",
      languages: [
        { code: "en", name: "English", origin: "builtin" },
        { code: "zh", name: "中文", origin: "builtin" },
      ],
    },
    get_skill_market_sources: { sources: [] },
    get_market_featured: { items: [], source: "synthetic" },
    get_skill_market_installed: { installed: [], items: [] },
    get_skill_backup_stats: { count: 0, total_bytes: 0, latest_at: null },
    get_skill_usage: {
      window_days: 30,
      generated_at: NOW,
      total_sessions: 0,
      skills: [],
    },
  };
}

function defaultReceipt(action, request) {
  return {
    id: "receipt-synthetic",
    action,
    occurred_at: NOW,
    status: request && request.dry_run ? "planned" : "succeeded",
    sensitivity: "internal",
    changed: [],
    targets: [],
    items: [],
    backup: null,
    recovery: null,
    verification: request && request.dry_run ? "planned" : "verified",
  };
}

function defaultSelectPath(request) {
  return {
    selected: {
      token: `grant:${request.scope}:synthetic`,
      label: request.mode === "directory" ? "~/synthetic/selected-dir" : "~/synthetic/selected.txt",
      scope: request.scope,
      expires_at: "2026-12-22T05:00:00Z",
    },
  };
}

export function buildMockScript(config = {}) {
  const snapshot = config.snapshot || defaultSnapshot();
  const comparison = config.comparison || defaultSnapshotComparison(config.comparisonStatus || "unchanged");
  const priorityQueue = config.priorityQueue || { generated_at: NOW, items: [] };
  const dataOverview = config.dataOverview || defaultDataOverview();
  const externalTools = config.externalTools || defaultExternalTools();
  const mcpWorkspace = config.mcpWorkspace || defaultMcpWorkspace();
  const dshReport = config.dshReport || defaultDshReport();
  const aiStatus = config.aiStatus || defaultAiStatus();
  const aiPrefs = config.aiPrefs || defaultResponses().get_ai_prefs;
  const aiInventory = config.aiInventory || defaultResponses().get_ai_inventory;
  const githubStatus = config.githubStatus || credentialMetadata(false);
  const webdavStatus = config.webdavStatus || defaultWebdavStatus();
  const baseResponses = defaultResponses();
  const responses = {
    ...baseResponses,
    get_app_info: snapshot.app,
    get_snapshot: snapshot,
    get_snapshot_comparison: comparison,
    get_priority_queue: priorityQueue,
    get_data_recovery_overview: dataOverview,
    get_icloud_status: dataOverview.icloud || baseResponses.get_icloud_status,
    get_external_tool_status: externalTools,
    get_mcp_workspace: mcpWorkspace,
    get_dsh_plugins: dshReport,
    get_ai_status: aiStatus,
    get_ai_prefs: aiPrefs,
    get_ai_inventory: aiInventory,
    get_github_token_status: githubStatus,
    get_webdav_status: webdavStatus,
    ...(config.responses || {}),
  };
  const embedded = {
    snapshot,
    comparison,
    priorityQueue,
    dataOverview,
    externalTools,
    mcpWorkspace,
    dshReport,
    aiStatus,
    aiPrefs,
    aiInventory,
    githubStatus,
    webdavStatus,
    selectPath: config.selectPath || null,
    platform: config.platform || "macos",
    responses,
    sequences: config.sequences || {},
    locales: readLocalePair(),
  };
  return `(() => {
  "use strict";
  const CONFIG = ${JSON.stringify(embedded)};
  const clone = (value) => value == null ? value : JSON.parse(JSON.stringify(value));
  const state = {
    calls: [],
    runCliCalls: [],
    sequences: clone(CONFIG.sequences),
    windowTitle: "",
  };
  const isThenable = (value) => value && typeof value.then === "function";
  const makeError = (spec) => {
    const error = new Error(spec && spec.message ? spec.message : String(spec || "mock error"));
    if (spec && typeof spec === "object") {
      for (const [key, value] of Object.entries(spec)) {
        if (key !== "message") error[key] = value;
      }
    }
    return error;
  };
  const maybeError = (value) => {
    if (value && typeof value === "object" && value.__error) throw makeError(value.__error);
    return clone(value);
  };
  function runCli(args) {
    const argv = Array.isArray(args) ? args.map(String) : [];
    state.runCliCalls.push(argv);
    const flag = argv[0] || "";
    let payload = null;
    if (flag === "--version") {
      payload = clone(CONFIG.snapshot.app);
    } else if (flag === "--management") {
      payload = clone(CONFIG.snapshot);
    } else if (flag === "--locale-bundle") {
      const code = argv[1] === "en" ? "en" : "zh";
      payload = { code, messages: CONFIG.locales[code], missing: [] };
    } else {
      throw makeError({ code: "unexpected_run_cli", message: "Unexpected run_cli: " + argv.join(" ") });
    }
    return JSON.stringify({
      cancelled: false,
      code: 0,
      stderr: "",
      stdout: JSON.stringify(payload),
    });
  }
  function defaultWrite(name, request) {
    if (name === "select_path") {
      return maybeError(CONFIG.selectPath || {
        selected: {
          token: "grant:" + request.scope + ":synthetic",
          label: request.mode === "directory" ? "~/synthetic/selected-dir" : "~/synthetic/selected.txt",
          scope: request.scope,
          expires_at: "2026-12-22T05:00:00Z",
        },
      });
    }
    if (name === "upsert_endpoint") {
      return {
        endpoint: Object.assign({}, request.input, { key: request.input.key || "new-endpoint" }),
        receipt: ${JSON.stringify(defaultReceipt("upsert_endpoint", {}))},
      };
    }
    if (name === "attach_endpoints") {
      return {
        client: request.client,
        endpoint_keys: request.endpoint_keys,
        attached: request.endpoint_keys,
        skipped: [],
        config_path: "~/synthetic/" + request.client.toLowerCase() + "/mcp.json",
        receipt: ${JSON.stringify(defaultReceipt("attach_endpoints", {}))},
      };
    }
    if (name === "mcp_market_install") {
      return {
        ok: true,
        endpoint_key: request.registry_name.replace(/[^a-z0-9]+/gi, "-").toLowerCase(),
        installed: request.registry_name,
        receipt: ${JSON.stringify(defaultReceipt("mcp_market_install", {}))},
        next_step: "attach_or_fix",
      };
    }
    if (name === "set_ai_permissions") {
      return {
        ok: true,
        permissions: {
          allow_local_reads: request.allow_local_reads,
          allow_network_tools: request.allow_network_tools,
          allow_modifications: request.allow_modifications,
          allowed_read_roots: request.added_read_roots && request.added_read_roots.length
            ? request.added_read_roots.slice()
            : (CONFIG.aiStatus.permissions.allowed_read_roots || []).filter((x) => !(request.removed_read_roots || []).includes(x)),
        },
        receipt: ${JSON.stringify(defaultReceipt("set_ai_permissions", {}))},
      };
    }
    if (name === "set_ai_config") {
      return { ok: true, receipt: ${JSON.stringify(defaultReceipt("set_ai_config", {}))} };
    }
    if (name === "confirm_ai_egress") {
      return {
        status: "completed",
        consent: null,
        egress_receipt: {
          model_name: "synthetic-model",
          model_endpoint: "https://model.example.invalid/v1",
          data_categories: ["inventory"],
          local_reads: ["skill_inventory"],
          network_targets: ["model.example.invalid"],
          tools_proposed: [],
          tools_executed: [],
          confirmation_states: [],
        },
        job_id: null,
        result: { advise: { ok: true, source: "model", summary: "合成结果", text: "合成结果", recommendations: [], findings: [], healthy: [], inventory: { generated_at: "${NOW}", clients: [], dsh_profiles: [], endpoints: [], skills: [] }, candidates: [], gaps: [], reason: null } },
      };
    }
    if (name === "confirm_ai_tool") {
      return { job_id: request.dry_run ? null : "job-synthetic-1", dry_run: request.dry_run };
    }
    if (name === "get_ai_tool_run") {
      return {
        job_id: request.job_id,
        state: "succeeded",
        run: {
          tool: "demo_tool",
          args: {},
          at: "${NOW}",
          confirmed: true,
          result: {
            ok: true,
            preview: null,
            pending: null,
            summary: "合成工具执行完成",
            results: [{ ok: true, detail: "synthetic detail" }],
            receipt: ${JSON.stringify(defaultReceipt("ai_tool", {}))},
            egress_receipt: null,
          },
        },
      };
    }
    if (name === "import_legacy_backup_key") {
      return { ok: true, imported: true, receipt: ${JSON.stringify(defaultReceipt("import_legacy_backup_key", {}))} };
    }
    if (name === "restore_backup" || name === "restore_config_backup") {
      return { ok: true, restored: true, receipt: ${JSON.stringify(defaultReceipt("restore", {}))} };
    }
    return {
      ok: true,
      dry_run: request.dry_run === true,
      receipt: ${JSON.stringify(defaultReceipt("result", {}))},
    };
  }
  async function invoke(name, args) {
    const wrapper = args && typeof args === "object" ? args : {};
    const request = wrapper.request && typeof wrapper.request === "object" ? clone(wrapper.request) : null;
    state.calls.push({ name, args: clone(wrapper) });
    if (name === "run_cli") {
      return runCli(wrapper.args || []);
    }
    if (name === "get_locale_bundle") {
      const code = request && request.code === "en" ? "en" : "zh";
      return { code, messages: clone(CONFIG.locales[code]), missing: [] };
    }
    const queue = state.sequences[name];
    if (Array.isArray(queue) && queue.length) {
      return maybeError(await Promise.resolve(queue.shift()));
    }
    const configured = CONFIG.responses[name];
    if (configured !== undefined) {
      return maybeError(await Promise.resolve(configured));
    }
    if (name === "get_snapshot_comparison") return clone(CONFIG.comparison);
    if (name === "get_priority_queue") return clone(CONFIG.priorityQueue);
    if (name === "get_data_recovery_overview") return clone(CONFIG.dataOverview);
    if (name === "get_external_tool_status") return clone(CONFIG.externalTools);
    if (name === "get_mcp_workspace") return clone(CONFIG.mcpWorkspace);
    if (name === "get_dsh_plugins") return clone(CONFIG.dshReport);
    if (name === "get_ai_status") return clone(CONFIG.aiStatus);
    if (name === "get_ai_prefs") return clone(CONFIG.aiPrefs);
    if (name === "get_ai_inventory") return clone(CONFIG.aiInventory);
    if (name === "get_github_token_status") return clone(CONFIG.githubStatus);
    if (name === "get_webdav_status") return clone(CONFIG.webdavStatus);
    if (name === "get_icloud_status") return clone(CONFIG.dataOverview.icloud);
    if (name === "select_path") return defaultWrite(name, request || {});
    if (CONFIG.responses[name] === undefined) {
      if (["preview_skill_cleanup", "apply_skill_cleanup", "set_skill_cleanup_snooze"].includes(name)) {
        throw makeError({ code: "unexpected_command", message: "No cleanup fixture in this scenario: " + name });
      }
      return defaultWrite(name, request || {});
    }
  }
  const wh = {
    getCurrentWindow: () => ({
      setSize: async () => {},
      hide: async () => {},
      setTitle: async (title) => {
        state.windowTitle = String(title || "");
      },
    }),
  };
  window.__TAURI__ = { core: { invoke }, window: wh };
  window.__TAURI__.invoke = invoke;
  window.__SMS_PLATFORM__ = CONFIG.platform;
  window.__SMS_UI_MOCK__ = {
    getState: () => clone(state),
    resetCalls: () => {
      state.calls = [];
      state.runCliCalls = [];
    },
    setSequence: (name, items) => {
      state.sequences[name] = clone(items);
    },
    setResponse: (name, value) => {
      CONFIG.responses[name] = clone(value);
    },
  };
})();`;
}

export function startStaticServer() {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      try {
        const requestUrl = new URL(req.url || "/", "http://127.0.0.1");
        let pathname = decodeURIComponent(requestUrl.pathname);
        if (pathname === "/") pathname = "/gui/dashboard.html";
        const allowedRoots = [
          path.join(ROOT, "gui") + path.sep,
          path.join(ROOT, "locale") + path.sep,
        ];
        const resolved = path.resolve(ROOT, `.${pathname}`);
        if (
          !pathname.startsWith("/gui/")
          && !pathname.startsWith("/locale/")
        ) {
          res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
          res.end("not found");
          return;
        }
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
        res.writeHead(200, {
          "Cache-Control": "no-store",
          "Content-Type": MIME[path.extname(resolved)] || "application/octet-stream",
        });
        res.end(readFileSync(resolved));
      } catch {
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

export async function withBrowser(fn) {
  const browser = await launchChrome();
  try {
    return await fn(browser);
  } finally {
    await browser.close();
  }
}

export async function openApp(browser, baseUrl, config = {}, options = {}) {
  const popover = options.popover === true || config.popover === true;
  const target = popover
    ? `${baseUrl}/gui/popover.html`
    : `${baseUrl}/gui/dashboard.html`;
  const page = await openPage(browser, {
    url: target,
    initScripts: [buildMockScript(config)],
    timeoutMs: options.timeoutMs || 20000,
    viewport: options.viewport || { width: 1440, height: 1000 },
  });
  try {
    if (popover) {
      await page.waitFor(
        `Boolean(window.__SMS_UI_MOCK__) && Boolean(document.querySelector(".panel"))`,
        { timeout: 20000 },
      );
    } else {
      await page.waitFor(
        `Boolean(window.__SMS_UI_MOCK__) && Boolean(document.querySelector("#overview-body")) && !String(document.querySelector("#foot-version")?.textContent || "").includes("…")`,
        { timeout: 20000 },
      );
    }
  } catch (error) {
    const diagnostic = await page.evaluate(`({
      title: document.title,
      foot: String(document.querySelector("#foot-version")?.textContent || ""),
      overview: String(document.querySelector("#overview-body")?.textContent || "").slice(0, 300),
      calls: window.__SMS_UI_MOCK__ ? window.__SMS_UI_MOCK__.getState().calls.map((c) => c.name) : [],
    })`).catch(() => null);
    process.stderr.write(
      `Page diagnostic: ${JSON.stringify(diagnostic)}\\n`
      + `Page exceptions: ${JSON.stringify(page.errors)}\\n`
      + `Console errors: ${JSON.stringify(page.consoleErrors)}\\n`,
    );
    throw error;
  }
  return page;
}

export async function mockState(page) {
  return page.evaluate("window.__SMS_UI_MOCK__.getState()");
}

export function callsByName(state, name) {
  return state.calls.filter((call) => call.name === name);
}

export function requestsByName(state, name) {
  return callsByName(state, name).map((call) => call.args?.request);
}

export function assertTypedCallsValid(state, parity = loadParity()) {
  for (const call of state.calls) {
    if (!call || typeof call !== "object") {
      throw new AssertionError("mock recorded an invalid call");
    }
    if (call.name === "run_cli") continue;
    assert.ok(call.args && typeof call.args === "object", `${call.name} missing wrapper`);
    assert.deepEqual(Object.keys(call.args), ["request"], `${call.name} wrapper fields`);
    try {
      validateInvocation(call.name, call.args.request, { parity });
    } catch (error) {
      if (error instanceof InvocationError) {
        throw new InvocationError(
          error.code,
          `${call.name}: ${error.message}`,
        );
      }
      throw error;
    }
  }
}

export function assertNoInlineStyle(html) {
  const withoutStyleBlocks = String(html || "").replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, "");
  assert.doesNotMatch(withoutStyleBlocks, /\sstyle\s*=/i);
  assert.doesNotMatch(withoutStyleBlocks, /\bcolor\s*:/i);
}

export function assertNoLegacyRunCli(state) {
  const bad = state.runCliCalls.filter((argv) => {
    const flag = String(argv[0] || "");
    return flag !== "--version" && flag !== "--management";
  });
  assert.deepEqual(
    bad,
    [],
    `unexpected legacy run_cli calls: ${JSON.stringify(bad)}`,
  );
}

export async function main(fn) {
  try {
    await withBrowser(fn);
    process.stdout.write("ok\\n");
  } catch (error) {
    process.stderr.write(`${error && error.stack ? error.stack : error}\\n`);
    process.exitCode = 1;
  }
}
