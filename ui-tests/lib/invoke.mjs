import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const PARITY_PATH = fileURLToPath(
  new URL("../../parity/tauri_commands.json", import.meta.url),
);

const CLEANUP_FILTERS = new Set(["never", "7", "14", "30", "90"]);
const SNOOZE_ACTIONS = new Set(["dismiss", "restore"]);

let cachedParity = null;

export class InvocationError extends Error {
  constructor(code, message) {
    super(message);
    this.name = "InvocationError";
    this.code = code;
  }
}

export function loadParity(path = PARITY_PATH) {
  if (path === PARITY_PATH && cachedParity) return cachedParity;
  const parsed = JSON.parse(readFileSync(path, "utf8"));
  if (path === PARITY_PATH) cachedParity = parsed;
  return parsed;
}

export function resolveCommand(name, parity = loadParity()) {
  const command = (parity.commands || []).find((item) => item.name === name);
  if (!command) {
    throw new InvocationError("unknown_command", `Unknown Tauri command: ${name}`);
  }
  const type = parity.types && parity.types[command.request];
  if (!type) {
    throw new InvocationError(
      "unknown_request_type",
      `Command ${name} references missing request type ${command.request}`,
    );
  }
  return { command, type };
}

function splitGenerics(text) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (ch === "<") depth += 1;
    else if (ch === ">") depth -= 1;
    else if (ch === "," && depth === 0) {
      parts.push(text.slice(start, i).trim());
      start = i + 1;
    }
  }
  parts.push(text.slice(start).trim());
  return parts;
}

function variantsMap(schema) {
  if (Array.isArray(schema.variants)) {
    return Object.fromEntries(
      schema.variants.map((variant) => [variant.name, variant.payload || ""]),
    );
  }
  return schema.variants && typeof schema.variants === "object"
    ? schema.variants
    : {};
}

function assertType(typeName, value, path, parity) {
  const fail = (expected) => {
    throw new InvocationError(
      "invalid_field_type",
      `${path} must be ${expected}`,
    );
  };
  if (typeName === "Value") return;
  if (typeName === "bool") {
    if (typeof value !== "boolean") fail("boolean");
    return;
  }
  if (typeName === "String") {
    if (typeof value !== "string") fail("string");
    return;
  }
  if (typeName === "DateTime") {
    if (typeof value !== "string" || Number.isNaN(Date.parse(value))) {
      fail("ISO date-time string");
    }
    return;
  }
  if (typeName === "i32") {
    if (!Number.isInteger(value)) fail("integer");
    return;
  }
  if (typeName === "f64") {
    if (typeof value !== "number" || !Number.isFinite(value)) fail("number");
    return;
  }
  if (["u32", "u64", "usize"].includes(typeName)) {
    if (!Number.isInteger(value) || value < 0) fail("non-negative integer");
    return;
  }
  if (typeName.startsWith("Option<") && typeName.endsWith(">")) {
    if (value === null) return;
    assertType(typeName.slice(7, -1), value, path, parity);
    return;
  }
  if (typeName.startsWith("Vec<") && typeName.endsWith(">")) {
    if (!Array.isArray(value)) fail("array");
    const inner = typeName.slice(4, -1);
    value.forEach((item, index) => {
      assertType(inner, item, `${path}[${index}]`, parity);
    });
    return;
  }
  if (typeName.startsWith("Map<") && typeName.endsWith(">")) {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      fail("object map");
    }
    const args = splitGenerics(typeName.slice(4, -1));
    const valueType = args[1] || "Value";
    for (const [key, item] of Object.entries(value)) {
      assertType(valueType, item, `${path}.${key}`, parity);
    }
    return;
  }
  if (typeName === "CleanupFilter") {
    if (typeof value !== "string" || !CLEANUP_FILTERS.has(value)) {
      fail("one of never/7/14/30/90");
    }
    return;
  }
  if (typeName === "SnoozeAction") {
    if (typeof value !== "string" || !SNOOZE_ACTIONS.has(value)) {
      fail("dismiss or restore");
    }
    return;
  }
  const schema = parity.types && parity.types[typeName];
  if (!schema) fail(`known type ${typeName}`);
  if (schema.kind === "opaque") {
    if (schema.wire_type === "String" && typeof value !== "string") {
      fail("string grant token");
    }
    if (typeName === "PathGrantToken" && value.length === 0) {
      fail("non-empty PathGrantToken");
    }
    return;
  }
  if (schema.kind === "struct") {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      fail(`object (${typeName})`);
    }
    const fields = schema.fields || {};
    for (const key of Object.keys(value)) {
      if (!Object.prototype.hasOwnProperty.call(fields, key)) {
        throw new InvocationError(
          "unknown_field",
          `Unknown request field "${key}" at ${path}`,
        );
      }
    }
    for (const [field, fieldType] of Object.entries(fields)) {
      if (!Object.prototype.hasOwnProperty.call(value, field)) {
        throw new InvocationError(
          "missing_field",
          `Missing request field "${field}" at ${path}`,
        );
      }
      assertType(fieldType, value[field], `${path}.${field}`, parity);
    }
    return;
  }
  if (schema.kind === "enum") {
    const values = schema.values || [];
    const variants = variantsMap(schema);
    const hasVariants = Object.keys(variants).length > 0;
    if (!hasVariants) {
      if (typeof value !== "string" || !values.includes(value)) {
        fail(`one of ${values.join("/")}`);
      }
      return;
    }
    if (typeof value === "string") {
      if (!values.includes(value) || variants[value]) {
        fail(`unit variant of ${values.join("/")}`);
      }
      return;
    }
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      fail(`tagged enum ${values.join("/")}`);
    }
    const keys = Object.keys(value);
    if (keys.length !== 1 || !Object.prototype.hasOwnProperty.call(variants, keys[0])) {
      fail(`exactly one tagged variant of ${values.join("/")}`);
    }
    const variant = keys[0];
    const payloadType = variants[variant];
    if (!payloadType) fail(`unit variant ${variant}`);
    assertType(payloadType, value[variant], `${path}.${variant}`, parity);
    return;
  }
  fail(`supported type ${typeName}`);
}

export function validateInvocation(name, payload, options = {}) {
  const parity = options.parity || loadParity();
  const { command, type } = resolveCommand(name, parity);
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) {
    throw new InvocationError(
      "invalid_payload",
      `Request payload for ${name} must be an object`,
    );
  }
  assertType(command.request, payload, name, parity);
  return { command, type };
}

export function validateTypedCall(record, options = {}) {
  const parity = options.parity || loadParity();
  if (!record || typeof record !== "object") {
    throw new InvocationError("invalid_record", "Recorded invocation is missing");
  }
  const args = record.args;
  if (!args || typeof args !== "object" || Array.isArray(args)) {
    throw new InvocationError(
      "invalid_args",
      `Invocation ${record.name} did not pass a Tauri argument object`,
    );
  }
  const extra = Object.keys(args).filter((key) => key !== "request");
  if (extra.length) {
    throw new InvocationError(
      "unknown_wrapper_field",
      `Typed command ${record.name} has unexpected wrapper fields: ${extra.join(", ")}`,
    );
  }
  validateInvocation(record.name, args.request, { parity });
  return args.request;
}

function minimalCoverage(quality = "insufficient") {
  return {
    dirs: [],
    earliest: null,
    invalid_line_ratio: 0,
    invalid_lines: 0,
    latest: null,
    missing_timestamp_records: 0,
    parsed_files: 0,
    quality,
    scan_errors: 0,
    scanned_files: 0,
    total_records: 0,
    valid_timestamp_records: 0,
  };
}

function emptySummary() {
  return {
    actionable_links: 0,
    actionable_skills: 0,
    blocked_skills: 0,
    never: 0,
    stale: 0,
    total: 0,
  };
}

function mockPreview(payload) {
  const now = payload.now;
  const summaryByFilter = {};
  for (const key of CLEANUP_FILTERS) summaryByFilter[key] = emptySummary();
  return {
    clients: [],
    coverage: minimalCoverage("insufficient"),
    default_filter: "14",
    default_selection_allowed: false,
    filter: payload.filter,
    generated_at: now,
    items: [],
    kind: "skill-cleanup-preview",
    now,
    ok: true,
    preview_revision: "mock-preview-revision",
    snoozed: false,
    source: "codex",
    summary: emptySummary(),
    summary_by_filter: summaryByFilter,
    used_unknown_time: [],
    warnings: ["no_session_logs"],
  };
}

function mockApplyResult(payload) {
  const now = new Date().toISOString();
  return {
    coverage: minimalCoverage("insufficient"),
    dry_run: payload.dry_run,
    filter: payload.filter,
    kind: "skill-cleanup-apply",
    ok: true,
    post_preview: null,
    preview_revision: payload.expected_preview_revision || "",
    receipt: {
      action: "skill_cleanup_apply",
      backup: null,
      changed: [],
      id: "mock-receipt",
      items: [],
      occurred_at: now,
      recovery: null,
      sensitivity: "internal",
      status: "succeeded",
      targets: [],
      verification: "verified",
    },
    requested: payload.skill_names,
    results: [],
    state_changed_since_preview: false,
    summary: {},
    warnings: [],
  };
}

function mockSnoozeReceipt(payload) {
  const dismissed = payload.action === "dismiss";
  const now = new Date().toISOString();
  return {
    backup: null,
    changed: true,
    message: "",
    path: "/mock/skill_cleanup_state.yaml",
    previous_dismissed: !dismissed,
    rolled_back: false,
    state: {
      dismissed,
      dismissed_at: dismissed ? now : null,
      updated_at: now,
      version: 1,
    },
    status: payload.dry_run ? "dry-run" : "succeeded",
  };
}

function mockSnapshot() {
  return {
    active_profile: "default",
    agents: [],
    app: {
      build: 248,
      build_number: 248,
      version: "1.0.0",
    },
    discovered_candidates: [],
    generated_at: new Date().toISOString(),
    mcp: {
      clients: [],
      endpoint_status: {},
      endpoints: [],
    },
    schema_version: 1,
    settings: {
      active_profile: "default",
      auto_discover: { enabled: false, exclude_paths: [], scan_paths: [] },
      endpoints: [],
      language: "zh",
      unified_skills_dir: "~/.skills-manager/skills",
    },
    skills: {
      clients_states: [],
      nested_meta: {},
      skill_count: 0,
      skill_meta: {},
      skill_nesting: {},
      skills: [],
      unified_dir: "~/.skills-manager/skills",
    },
  };
}

export function mockResponse(name, payload) {
  switch (name) {
    case "preview_skill_cleanup":
      return mockPreview(payload);
    case "apply_skill_cleanup":
      return mockApplyResult(payload);
    case "set_skill_cleanup_snooze":
      return mockSnoozeReceipt(payload);
    case "get_snapshot":
      return mockSnapshot();
    default:
      throw new InvocationError(
        "missing_mock",
        `No browser-preview mock response for ${name}`,
      );
  }
}

export async function invokeCommand(name, payload, options = {}) {
  const parity = options.parity || loadParity();
  validateInvocation(name, payload, { parity });
  const tauri = options.invoke
    || globalThis.window?.__TAURI__?.core?.invoke
    || globalThis.window?.__TAURI__?.invoke
    || null;
  if (typeof tauri === "function") {
    return tauri(name, { request: payload });
  }
  if (typeof options.mock === "function") {
    return options.mock(name, payload);
  }
  return mockResponse(name, payload);
}
