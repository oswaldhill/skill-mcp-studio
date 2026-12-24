#!/usr/bin/env node
const fs = require("node:fs");
const crypto = require("node:crypto");
const os = require("node:os");
const path = require("node:path");
const { spawn, spawnSync } = require("node:child_process");
const dbus = require("dbus-next");
const { Message } = dbus;

const EXPECTED_VERSION = process.env.EXPECTED_VERSION || "1.0.2";
const EXPECTED_BUILD = process.env.EXPECTED_BUILD || "250";
const VERSION_TEXT = `v${EXPECTED_VERSION} (build ${EXPECTED_BUILD})`;
const SHOWING_STATE = 25;
const ROLE_NAMES = {
  7: "check box",
  43: "button",
  44: "radio button",
  62: "toggle button",
  79: "entry",
  83: "heading",
  88: "link",
  130: "switch",
};

let accessibilityBus = null;
let logFd = null;
let copyWithoutClick = false;
let copyClickPoints = null;

function log(message) {
  const line = `[linux-ui] ${message}`;
  console.log(line);
  if (logFd !== null) {
    fs.writeSync(logFd, `${line}\n`);
  }
}

function sleep(milliseconds) {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", ...options });
  if (result.status !== 0) {
    throw new Error(
      `${command} ${args.join(" ")} failed (${result.status}): ${result.stderr || result.stdout || ""}`,
    );
  }
  return result.stdout;
}

async function waitUntil(predicate, timeoutMs, description) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const value = await predicate();
      if (value) {
        return value;
      }
    } catch (error) {
      lastError = error;
    }
    await sleep(250);
  }
  const suffix = lastError ? `: ${lastError.message}` : "";
  throw new Error(`timed out waiting for ${description}${suffix}`);
}

function parseArgs(argv) {
  const parsed = { mode: "full" };
  for (let index = 2; index < argv.length; index += 1) {
    const key = argv[index];
    const value = argv[index + 1];
    if (key === "--app" || key === "--evidence" || key === "--log" || key === "--mode") {
      parsed[key.slice(2)] = value;
      index += 1;
    } else {
      throw new Error(`unknown argument: ${key}`);
    }
  }
  for (const key of ["app", "evidence", "log"]) {
    assert(parsed[key], `missing --${key}`);
  }
  assert(["full", "basic"].includes(parsed.mode), `invalid --mode: ${parsed.mode}`);
  return parsed;
}

function refFrom(value) {
  assert(Array.isArray(value) && value.length === 2, "invalid AT-SPI reference");
  return { bus: value[0], path: value[1] };
}

function refKey(ref) {
  return `${ref.bus}\0${ref.path}`;
}

async function dbusCall(ref, iface, member, signature = "", body = []) {
  const message = new Message({
    destination: ref.bus,
    path: ref.path,
    interface: iface,
    member,
    signature,
    body,
  });
  const reply = await accessibilityBus.call(message);
  assert(reply, `no D-Bus reply for ${iface}.${member}`);
  return reply.body;
}

async function connectAccessibilityBus() {
  if (process.env.AT_SPI_BUS_ADDRESS) {
    return dbus.sessionBus({ busAddress: process.env.AT_SPI_BUS_ADDRESS });
  }
  const sessionBus = dbus.sessionBus();
  try {
    const enableMessage = new Message({
      destination: "org.a11y.Bus",
      path: "/org/a11y/bus",
      interface: "org.freedesktop.DBus.Properties",
      member: "Set",
      signature: "ssv",
      body: ["org.a11y.Status", "IsEnabled", new dbus.Variant("b", true)],
    });
    await sessionBus.call(enableMessage);
  } catch (error) {
    log(`could not enable accessibility status: ${error.message}`);
  }
  const message = new Message({
    destination: "org.a11y.Bus",
    path: "/org/a11y/bus",
    interface: "org.a11y.Bus",
    member: "GetAddress",
  });
  const reply = await sessionBus.call(message);
  sessionBus.disconnect();
  assert(reply && reply.body && reply.body[0], "failed to resolve accessibility bus address");
  const address = reply.body[0];
  process.env.AT_SPI_BUS_ADDRESS = address;
  return dbus.sessionBus({ busAddress: address });
}

async function getApplicationRefs() {
  if (!accessibilityBus) {
    return [];
  }
  const root = { bus: "org.a11y.atspi.Registry", path: "/org/a11y/atspi/accessible/root" };
  const body = await dbusCall(root, "org.a11y.atspi.Accessible", "GetChildren");
  const children = Array.isArray(body[0]) ? body[0] : [];
  if (children.length === 0) {
    log(`AT-SPI registry returned no applications (body=${JSON.stringify(body).slice(0, 200)})`);
  }
  return children
    .map(refFrom)
    .filter((ref) => ref.bus && ref.path && ref.path !== "/org/a11y/atspi/null");
}

async function debugAccessibility() {
  try {
    const refs = await getApplicationRefs();
    log(`AT-SPI probe applications=${refs.length}`);
    for (const ref of refs.slice(0, 5)) {
      try {
        const name = await dbusCall(ref, "org.freedesktop.DBus.Properties", "Get", "ss", [
          "org.a11y.atspi.Accessible",
          "Name",
        ]);
        log(`AT-SPI probe application name=${JSON.stringify(name[0])}`);
      } catch (error) {
        log(`AT-SPI probe application read failed: ${error.message}`);
      }
    }
  } catch (error) {
    log(`AT-SPI probe failed: ${error.message}`);
  }
}

let cachedItems = null;

function invalidateItems() {
  cachedItems = null;
}

async function loadNode(ref, depth, seen, items) {
  const key = refKey(ref);
  if (seen.has(key)) {
    return seen.get(key);
  }
  const node = {
    ref,
    name: "",
    description: "",
    states: [],
    interfaces: [],
    roleNameCache: "",
    children: [],
  };
  seen.set(key, node);
  items.push(node);

  const [nameResult, descriptionResult, roleResult, roleNumberResult, stateResult, childrenResult] =
    await Promise.allSettled([
    dbusCall(ref, "org.freedesktop.DBus.Properties", "Get", "ss", [
      "org.a11y.atspi.Accessible",
      "Name",
    ]),
    dbusCall(ref, "org.freedesktop.DBus.Properties", "Get", "ss", [
      "org.a11y.atspi.Accessible",
      "Description",
    ]),
    dbusCall(ref, "org.a11y.atspi.Accessible", "GetRoleName"),
    dbusCall(ref, "org.a11y.atspi.Accessible", "GetRole"),
    dbusCall(ref, "org.a11y.atspi.Accessible", "GetState"),
    dbusCall(ref, "org.a11y.atspi.Accessible", "GetChildren"),
  ]);
  if (nameResult.status === "fulfilled" && typeof nameResult.value[0] === "string") {
    node.name = nameResult.value[0];
  } else if (
    nameResult.status === "fulfilled" &&
    nameResult.value[0] &&
    typeof nameResult.value[0].value === "string"
  ) {
    node.name = nameResult.value[0].value;
  }
  if (descriptionResult.status === "fulfilled" && typeof descriptionResult.value[0] === "string") {
    node.description = descriptionResult.value[0];
  } else if (
    descriptionResult.status === "fulfilled" &&
    descriptionResult.value[0] &&
    typeof descriptionResult.value[0].value === "string"
  ) {
    node.description = descriptionResult.value[0].value;
  }
  if (roleResult.status === "fulfilled" && typeof roleResult.value[0] === "string") {
    node.roleNameCache = roleResult.value[0];
  }
  if (!node.roleNameCache && roleNumberResult.status === "fulfilled") {
    node.roleNameCache = ROLE_NAMES[roleNumberResult.value[0]] || "";
  }
  if (stateResult.status === "fulfilled" && Array.isArray(stateResult.value[0])) {
    node.states = stateResult.value[0];
  }
  if (depth < 18 && childrenResult.status === "fulfilled" && Array.isArray(childrenResult.value[0])) {
    const children = childrenResult.value[0]
      .map(refFrom)
      .filter((child) => child.bus && child.path && child.path !== "/org/a11y/atspi/null");
    await Promise.all(
      children.map(async (child) => {
        const loaded = await loadNode(child, depth + 1, seen, items);
        node.children.push(loaded);
      }),
    );
  }
  return node;
}

async function refreshItems(force = false) {
  if (!force && cachedItems) {
    return cachedItems;
  }
  const applications = await getApplicationRefs();
  const items = [];
  const seen = new Map();
  for (const application of applications) {
    try {
      await loadNode(application, 0, seen, items);
    } catch (error) {
      log(`accessibility read skipped for ${application.bus}: ${error.message}`);
    }
  }
  cachedItems = items;
  return items;
}

function isShowing(item) {
  return Array.isArray(item.states) && item.states.includes(SHOWING_STATE);
}

function includesText(item, needle) {
  return (
    item.name.toLowerCase().includes(needle.toLowerCase()) ||
    item.description.toLowerCase().includes(needle.toLowerCase())
  );
}

function findItems(items, needle, options = {}) {
  const {
    visibleOnly = false,
    exact = false,
  } = options;
  return items
    .filter((item) => {
      if (visibleOnly && !isShowing(item)) {
        return false;
      }
      if (exact) {
        if (item.name.trim() !== needle) {
          return false;
        }
      } else if (!includesText(item, needle)) {
        return false;
      }
      return true;
    })
    .sort((left, right) => left.name.length - right.name.length);
}

async function roleName(item) {
  return item.roleNameCache;
}

async function hasAction(item) {
  try {
    const actionsBody = await dbusCall(item.ref, "org.a11y.atspi.Action", "GetActions");
    const actions = Array.isArray(actionsBody[0]) ? actionsBody[0] : [];
    return actions.length > 0;
  } catch {
    return false;
  }
}

async function getExtents(item) {
  const body = await dbusCall(item.ref, "org.a11y.atspi.Component", "GetExtents", "u", [0]);
  const [x, y, width, height] = body[0];
  return { x, y, width, height };
}

function displaySize() {
  const [width, height] = run("xdotool", ["getdisplaygeometry"]).trim().split(/\s+/).map(Number);
  return { width, height };
}

function focusWindow() {
  try {
    const ids = run("xdotool", ["search", "--onlyvisible", "--name", "Skill MCP Studio"])
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    if (ids[0]) {
      run("xdotool", ["windowfocus", ids[0]]);
      return true;
    }
  } catch {
    // Continue without explicit window focus.
  }
  return false;
}

function scrollPage(direction = "down", clicks = 1) {
  const { width, height } = displaySize();
  const button = direction === "down" ? "5" : "4";
  run("xdotool", ["mousemove", String(Math.floor(width / 2)), String(Math.floor(height / 2))]);
  for (let index = 0; index < clicks; index += 1) {
    run("xdotool", ["click", button]);
    run("sleep", ["0.06"]);
  }
  invalidateItems();
}

async function mouseClick(item) {
  const rect = await getExtents(item);
  const x = Math.floor(rect.x + Math.max(1, rect.width / 2));
  const y = Math.floor(rect.y + Math.max(1, rect.height / 2));
  run("xdotool", ["mousemove", String(x), String(y), "click", "1"]);
  await sleep(250);
}

async function clickItem(item) {
  assert(item, "cannot click a missing accessibility item");
  try {
    const actionsBody = await dbusCall(item.ref, "org.a11y.atspi.Action", "GetActions");
    const actions = Array.isArray(actionsBody[0]) ? actionsBody[0] : [];
    if (actions.length > 0) {
      const result = await dbusCall(item.ref, "org.a11y.atspi.Action", "DoAction", "i", [0]);
      if (result[0] !== false) {
        invalidateItems();
        await sleep(250);
        return;
      }
    }
  } catch (error) {
    log(`action fallback for '${item.name}': ${error.message}`);
  }
  await mouseClick(item);
  invalidateItems();
}

async function findText(needle, options = {}) {
  const { force = false, ...filters } = options;
  const items = await refreshItems(force);
  return findItems(items, needle, filters)[0] || null;
}

async function findButton(needle, options = {}) {
  const { exact = false, visibleOnly = true, navigation = false } = options;
  const items = await refreshItems();
  const candidates = findItems(items, needle, {
    visibleOnly,
    exact,
  });
  const { width } = displaySize();
  const leftLimit = Math.min(320, Math.max(220, Math.floor(width / 5)));
  const valid = [];
  for (const candidate of candidates) {
    if (navigation) {
      const rect = await getExtents(candidate);
      if (rect.x < leftLimit && candidate.name.startsWith(needle)) {
        valid.push(candidate);
      }
      continue;
    }
    const role = await roleName(candidate);
    if (role) {
      if (!["push button", "button", "toggle button", "check box", "radio button", "switch"].includes(role)) {
        continue;
      }
    } else if (!(await hasAction(candidate))) {
      continue;
    }
    valid.push(candidate);
  }
  if (navigation) {
    return valid[0] || null;
  }
  if (exact) {
    const withRects = [];
    for (const candidate of valid) {
      withRects.push({ candidate, rect: await getExtents(candidate) });
    }
    withRects.sort((left, right) => right.rect.y - left.rect.y);
    return withRects[0]?.candidate || null;
  }
  return valid[valid.length - 1] || null;
}

async function waitText(needle, timeoutMs = 45000, options = {}) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  try {
    while (Date.now() < deadline) {
      try {
        const node = await findText(needle, { ...options, force: true });
        if (node) {
          return node;
        }
      } catch (error) {
        lastError = error;
      }
      try {
        const pageText = copyPageText();
        if (pageText.includes(needle)) {
          log(`text verified via clipboard: ${needle}`);
          return { name: needle, description: "" };
        }
      } catch (clipboardError) {
        lastError = clipboardError;
      }
      await sleep(500);
    }
    throw new Error(`timed out waiting for UI text '${needle}'${lastError ? `: ${lastError.message}` : ""}`);
  } catch (error) {
    try {
      const items = await refreshItems(true);
      const candidates = items
        .map((item) => item.name)
        .filter((name) => name && (name.includes("1.0") || name.includes("build") || name.includes("v1")))
        .slice(0, 20);
      const sample = items
        .slice(0, 30)
        .map((item) => `${item.roleNameCache}:${item.name || ""}:${item.description || ""}`)
        .map((entry) => entry.slice(0, 180));
      log(`waitText failed '${needle}'; items=${items.length}; candidates=${JSON.stringify(candidates)}; sample=${JSON.stringify(sample)}`);
    } catch (debugError) {
      log(`waitText debug failed: ${debugError.message}`);
    }
    throw error;
  }
}

async function waitTextGone(needle, timeoutMs = 30000, options = {}) {
  await waitUntil(
    async () => !(await findText(needle, { ...options, force: true })),
    timeoutMs,
    `UI text '${needle}' to disappear`,
  );
}

function copyPageText() {
  const { width } = displaySize();
  let lastError = null;
  const points = copyWithoutClick
    ? [null]
    : (copyClickPoints || [
      [Math.floor(width * 0.4), 60],
      [Math.floor(width * 0.5), 120],
    ]);
  for (const point of points) {
    if (point) {
      run("xdotool", ["mousemove", String(point[0]), String(point[1]), "click", "1"]);
      run("sleep", ["0.12"]);
    }
    run("xdotool", ["key", "--clearmodifiers", "ctrl+a"]);
    run("sleep", ["0.15"]);
    run("xdotool", ["key", "--clearmodifiers", "ctrl+c"]);
    run("sleep", ["0.2"]);
    for (let attempt = 0; attempt < 3; attempt += 1) {
      try {
        const text = run("xclip", ["-o", "-selection", "clipboard"]);
        if (text.trim()) {
          if (!copyWithoutClick) {
            run("xdotool", ["mousemove", "640", "60", "click", "1"]);
          }
          return text;
        }
      } catch (error) {
        lastError = error;
      }
      run("sleep", ["0.15"]);
    }
  }
  throw lastError || new Error("clipboard page text unavailable");
}

async function waitVersionText(timeoutMs = 45000) {
  try {
    return await waitText(VERSION_TEXT, Math.min(timeoutMs, 8000));
  } catch (error) {
    try {
      const pageText = copyPageText();
      if (pageText.includes(VERSION_TEXT)) {
        log(`version footer verified via clipboard: ${VERSION_TEXT}`);
        return { name: VERSION_TEXT, description: "" };
      }
      log(`clipboard version check failed: ${JSON.stringify(pageText.slice(0, 240))}`);
    } catch (clipboardError) {
      log(`clipboard version check error: ${clipboardError.message}`);
    }
    throw error;
  }
}

async function scrollUntilText(needle, maxScrolls = 24) {
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    focusWindow();
    run("xdotool", ["mousemove", "640", "60", "click", "1"]);
    await sleep(200);
    run("xdotool", ["key", "--clearmodifiers", "ctrl+f"]);
    await sleep(200);
    run("xdotool", ["type", "--clearmodifiers", "--delay", "20", needle]);
    await sleep(300);
    let box = findFindHighlight();
    if (!box) {
      focusWindow();
      run("xdotool", ["key", "--clearmodifiers", "ctrl+f"]);
      await sleep(200);
      run("xdotool", ["type", "--clearmodifiers", "--delay", "20", needle]);
      await sleep(300);
      box = findFindHighlight();
    }
    if (box) {
      const targetY = 390;
      let stableChecks = 0;
      for (let attempt = 0; attempt < 25; attempt += 1) {
        const delta = box.centerY - targetY;
        if (Math.abs(delta) < 20) {
          await sleep(600);
          const settled = findFindHighlight();
          if (settled && Math.abs(settled.centerY - targetY) < 25) {
            box = settled;
            stableChecks += 1;
            if (stableChecks >= 2) {
              break;
            }
          } else {
            stableChecks = 0;
            if (settled) {
              box = settled;
            }
          }
          continue;
        }
        stableChecks = 0;
        const direction = delta > 0 ? "down" : "up";
        const clicks = Math.min(4, Math.max(1, Math.round(Math.abs(delta) / 32)));
        scrollPage(direction, clicks);
        await sleep(800);
        const nextBox = findFindHighlight();
        if (!nextBox) {
          break;
        }
        box = nextBox;
      }
    }
    if (process.env.EVIDENCE_DIR) {
      capture(process.env.EVIDENCE_DIR, "debug-find-before-escape");
    }
    run("xdotool", ["key", "--clearmodifiers", "Escape"]);
    await sleep(500);
    if (process.env.EVIDENCE_DIR) {
      capture(process.env.EVIDENCE_DIR, "debug-find-after-escape");
    }
    if (box) {
      log(`find highlight for '${needle}': ${JSON.stringify(box)}`);
    }
    return box;
  }
  for (let index = 0; index <= maxScrolls; index += 1) {
    const item = await findText(needle, { visibleOnly: true, force: true });
    if (item) {
      return item;
    }
    scrollPage("down", 2);
    await sleep(250);
  }
  return null;
}

function readScreenshotRgb() {
  const shot = spawnSync("import", ["-window", "root", "png:-"], {
    maxBuffer: 64 * 1024 * 1024,
  });
  if (shot.status !== 0 || !shot.stdout) {
    return null;
  }
  const rgb = spawnSync("convert", ["png:-", "-depth", "8", "rgb:-"], {
    input: shot.stdout,
    maxBuffer: 64 * 1024 * 1024,
  });
  if (rgb.status !== 0 || !rgb.stdout) {
    return null;
  }
  const { width, height } = displaySize();
  if (rgb.stdout.length < width * height * 3) {
    return null;
  }
  return { data: rgb.stdout, width, height };
}

function findFindHighlight() {
  const shot = readScreenshotRgb();
  if (!shot) {
    return null;
  }
  const { data, width, height } = shot;
  const rows = [];
  for (let y = 0; y < height; y += 1) {
    let minX = width;
    let maxX = -1;
    let count = 0;
    for (let x = 0; x < width; x += 1) {
      const offset = (y * width + x) * 3;
      const red = data[offset];
      const green = data[offset + 1];
      const blue = data[offset + 2];
      if (red >= 200 && green >= 140 && blue <= 140 && red - blue >= 70 && green - blue >= 40) {
        minX = Math.min(minX, x);
        maxX = Math.max(maxX, x);
        count += 1;
      }
    }
    if (count > 0) {
      rows.push({ y, minX, maxX, count });
    }
  }
  const clusters = [];
  let current = null;
  for (const row of rows) {
    if (!current || row.y - current.maxY <= 4) {
      if (!current) {
        current = { minY: row.y, maxY: row.y, minX: row.minX, maxX: row.maxX, count: 0 };
      } else {
        current.maxY = row.y;
        current.minX = Math.min(current.minX, row.minX);
        current.maxX = Math.max(current.maxX, row.maxX);
      }
      current.count += row.count;
    } else {
      clusters.push(current);
      current = { minY: row.y, maxY: row.y, minX: row.minX, maxX: row.maxX, count: row.count };
    }
  }
  if (current) {
    clusters.push(current);
  }
  const best = clusters
    .filter((cluster) => cluster.maxX - cluster.minX >= 8 && cluster.maxY - cluster.minY <= 60)
    .sort((left, right) => right.count - left.count)[0];
  if (!best) {
    return null;
  }
  const boxWidth = best.maxX - best.minX + 1;
  const boxHeight = best.maxY - best.minY + 1;
  return {
    x: best.minX,
    y: best.minY,
    width: boxWidth,
    height: boxHeight,
    centerX: Math.round(best.minX + boxWidth / 2),
    centerY: Math.round(best.minY + boxHeight / 2),
    count: best.count,
  };
}

function findBlueComponents() {
  const shot = readScreenshotRgb();
  if (!shot) {
    return [];
  }
  const { data, width, height } = shot;
  const mask = new Uint8Array(width * height);
  for (let pixel = 0; pixel < width * height; pixel += 1) {
    const offset = pixel * 3;
    const red = data[offset];
    const green = data[offset + 1];
    const blue = data[offset + 2];
    if (blue >= 180 && blue - red >= 90 && green >= 40 && green <= 170 && red <= 110) {
      mask[pixel] = 1;
    }
  }
  const visited = new Uint8Array(width * height);
  const components = [];
  const stack = [];
  for (let start = 0; start < width * height; start += 1) {
    if (!mask[start] || visited[start]) {
      continue;
    }
    stack.length = 0;
    stack.push(start);
    visited[start] = 1;
    let count = 0;
    let minX = width;
    let maxX = -1;
    let minY = height;
    let maxY = -1;
    while (stack.length > 0) {
      const pixel = stack.pop();
      const x = pixel % width;
      const y = Math.floor(pixel / width);
      count += 1;
      minX = Math.min(minX, x);
      maxX = Math.max(maxX, x);
      minY = Math.min(minY, y);
      maxY = Math.max(maxY, y);
      const neighbors = [
        pixel - 1,
        pixel + 1,
        pixel - width,
        pixel + width,
      ];
      for (const next of neighbors) {
        if (next < 0 || next >= width * height || visited[next] || !mask[next]) {
          continue;
        }
        if (next === pixel - 1 && x === 0) {
          continue;
        }
        if (next === pixel + 1 && x === width - 1) {
          continue;
        }
        visited[next] = 1;
        stack.push(next);
      }
    }
    if (count >= 60) {
      const componentWidth = maxX - minX + 1;
      const componentHeight = maxY - minY + 1;
      components.push({
        x: minX,
        y: minY,
        width: componentWidth,
        height: componentHeight,
        centerX: Math.round(minX + componentWidth / 2),
        centerY: Math.round(minY + componentHeight / 2),
        count,
      });
    }
  }
  return components.sort((left, right) => right.count - left.count);
}

function isSkillSheetOpen() {
  const shot = readScreenshotRgb();
  if (!shot) {
    return false;
  }
  const { data, width, height } = shot;
  const luma = (x, y) => {
    if (x < 0 || x >= width || y < 0 || y >= height) {
      return 0;
    }
    const offset = (y * width + x) * 3;
    return 0.2126 * data[offset] + 0.7152 * data[offset + 1] + 0.0722 * data[offset + 2];
  };
  return luma(1000, 400) > 235 && luma(400, 400) < 200;
}

function findEnabledBadge() {
  const shot = readScreenshotRgb();
  if (!shot) {
    return null;
  }
  const { data, width, height } = shot;
  const rows = [];
  for (let y = 0; y < height; y += 1) {
    let minX = width;
    let maxX = -1;
    let count = 0;
    for (let x = 900; x < width; x += 1) {
      const offset = (y * width + x) * 3;
      const red = data[offset];
      const green = data[offset + 1];
      const blue = data[offset + 2];
      if (green >= 100 && green - red >= 40 && green - blue >= 15) {
        minX = Math.min(minX, x);
        maxX = Math.max(maxX, x);
        count += 1;
      }
    }
    if (count > 0) {
      rows.push({ y, minX, maxX, count });
    }
  }
  const clusters = [];
  let current = null;
  for (const row of rows) {
    if (!current || row.y - current.maxY <= 6) {
      if (!current) {
        current = { minY: row.y, maxY: row.y, minX: row.minX, maxX: row.maxX, count: 0 };
      } else {
        current.maxY = row.y;
        current.minX = Math.min(current.minX, row.minX);
        current.maxX = Math.max(current.maxX, row.maxX);
      }
      current.count += row.count;
    } else {
      clusters.push(current);
      current = { minY: row.y, maxY: row.y, minX: row.minX, maxX: row.maxX, count: row.count };
    }
  }
  if (current) {
    clusters.push(current);
  }
  const best = clusters
    .filter((cluster) => cluster.count >= 15 && cluster.maxX - cluster.minX >= 8
      && cluster.maxY - cluster.minY <= 30)
    .sort((left, right) => right.count - left.count)[0];
  if (!best) {
    return null;
  }
  return {
    centerX: Math.round((best.minX + best.maxX) / 2),
    centerY: Math.round((best.minY + best.maxY) / 2),
    count: best.count,
  };
}

async function clickButton(needle, options = {}) {
  const item = await findButton(needle, options);
  if (!item) {
    const point = { "管理 profile": [1118, 42] }[needle];
    if (point) {
      run("xdotool", ["mousemove", String(point[0]), String(point[1])]);
      run("xdotool", ["click", "1"]);
      await sleep(100);
      run("xdotool", ["click", "1"]);
      await sleep(400);
      log(`button clicked by coordinate: ${needle}`);
      return;
    }
  }
  assert(item, `button not found: ${needle}`);
  await clickItem(item);
}

const NAV_COORDINATES = {
  "概览": 95,
  "客户端": 175,
  "技能": 215,
  "MCP": 255,
  "DSH 插件": 295,
  "AI 顾问": 335,
  "数据与恢复": 700,
  "设置": 740,
};

async function clickNav(nav, marker = "") {
  run("xdotool", ["key", "--clearmodifiers", "Escape"]);
  await sleep(150);
  const baseY = NAV_COORDINATES[nav];
  assert(baseY, `navigation item not found: ${nav}`);
  try {
    const windowId = run("xdotool", ["search", "--name", "Skill MCP Studio"]).trim().split(/\s+/)[0];
    if (windowId) {
      run("xdotool", ["windowfocus", windowId]);
    }
  } catch {
    // Continue with coordinate clicks.
  }
  const points = [];
  for (const x of [60, 120, 200]) {
    for (const y of [baseY - 8, baseY, baseY + 8]) {
      points.push([x, y]);
    }
  }
  for (const [x, y] of points) {
    run("xdotool", ["mousemove", String(x), String(y)]);
    run("xdotool", ["click", "1"]);
    await sleep(80);
    run("xdotool", ["click", "1"]);
    invalidateItems();
    await sleep(600);
    if (!marker) {
      log(`navigation clicked by coordinate: ${nav} (${x},${y})`);
      return;
    }
    try {
      if (copyPageText().includes(marker)) {
        log(`navigation clicked by coordinate: ${nav} (${x},${y})`);
        return;
      }
    } catch {
      // Try the next point.
    }
  }
  if (process.env.EVIDENCE_DIR) {
    capture(process.env.EVIDENCE_DIR, `debug-nav-failed-${nav}`);
  }
  try {
    const items = await refreshItems(true);
    const dialogs = items
      .filter((item) => item.roleNameCache === "dialog" || /对话框|任务进行中|未使用技能清理|整理建议/.test(item.name))
      .map((item) => ({ role: item.roleNameCache, name: item.name.slice(0, 80) }));
    log(`navigation failure dialogs: ${JSON.stringify(dialogs)}`);
  } catch (error) {
    log(`navigation failure dialog probe failed: ${error.message}`);
  }
  try {
    const ids = run("xdotool", ["search", "--onlyvisible", "--name", ""]).trim().split(/\s+/).filter(Boolean);
    const names = ids.slice(0, 20).map((id) => {
      try {
        const geometry = run("xdotool", ["getwindowgeometry", "--shell", id]).trim().replace(/\n/g, ",");
        return `${id}:${run("xdotool", ["getwindowname", id]).trim()}:${geometry}`;
      } catch {
        return `${id}:?`;
      }
    });
    log(`navigation failure windows: ${JSON.stringify(names)}`);
  } catch (error) {
    log(`navigation failure window probe failed: ${error.message}`);
  }
  try {
    log(`navigation failure page text: ${JSON.stringify(copyPageText().slice(0, 240))}`);
  } catch (error) {
    log(`navigation failure page text unavailable: ${error.message}`);
  }
  throw new Error(`navigation did not reach marker '${marker}' for ${nav}`);
}

async function setField(label, value) {
  const items = (await refreshItems()).filter(isShowing);
  let field = null;
  for (const candidate of findItems(items, label, { visibleOnly: true })) {
    if ((await roleName(candidate)) === "entry") {
      field = candidate;
      break;
    }
  }
  if (!field) {
    const entries = [];
    for (const candidate of items) {
      if ((await roleName(candidate)) === "entry") {
        entries.push(candidate);
      }
    }
    field = entries[entries.length - 1] || null;
  }
  if (!field) {
    for (const candidate of findItems(items, label, { visibleOnly: true })) {
      if ((await roleName(candidate)) === "text") {
        field = candidate;
        break;
      }
    }
  }
  assert(field, `entry field not found for label: ${label}`);
  await mouseClick(field);
  run("xdotool", ["key", "--clearmodifiers", "ctrl+a"]);
  run("xdotool", ["type", "--clearmodifiers", "--delay", "5", value]);
  invalidateItems();
  await sleep(150);
}

function capture(evidenceDir, name) {
  const target = path.join(evidenceDir, "screenshots", `${name}.png`);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  try {
    run("import", ["-window", "root", target]);
  } catch (error) {
    log(`screenshot failed for ${name}: ${error.message}`);
  }
}

async function assertPage(nav, marker, evidenceDir, screenshot) {
  await clickNav(nav, marker);
  capture(evidenceDir, `debug-${screenshot}`);
  await waitText(marker, 30000);
  if (nav === "概览") {
    await waitVersionText();
  }
  capture(evidenceDir, screenshot);
  log(`page OK: ${nav} (${marker})`);
}

function seedHome() {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "sms-linux-ui-"));
  const dataRoot = path.join(home, ".local/share/skill-mcp-studio");
  const skillsRoot = path.join(home, ".skills");
  const codexSkills = path.join(home, ".codex/skills");
  const dshProfiles = path.join(home, ".dsh/profiles");
  for (const directory of [
    dataRoot,
    path.join(skillsRoot, "smoke-skill"),
    codexSkills,
    path.join(dshProfiles, "desktop"),
    path.join(dshProfiles, "keep"),
    path.join(dshProfiles, "smoke-empty"),
  ]) {
    fs.mkdirSync(directory, { recursive: true });
  }
  fs.writeFileSync(
    path.join(dataRoot, "config.yaml"),
    `schema_version: 1
auto_discover:
  enabled: false
unified_skills_dir: ${skillsRoot}
profiles: {}
tools:
- name: Codex
  type: AI Coding Assistant
  backup_suffix: .bak
  skills_paths:
  - ${codexSkills}
`,
  );
  fs.writeFileSync(
    path.join(skillsRoot, "smoke-skill/SKILL.md"),
    "---\nname: smoke-skill\ndescription: Isolated Linux smoke test skill\n---\n# Smoke Skill\n",
  );
  fs.symlinkSync(path.join(skillsRoot, "smoke-skill"), path.join(codexSkills, "smoke-skill"), "dir");
  for (const name of ["desktop", "keep", "smoke-empty"]) {
    fs.writeFileSync(
      path.join(dshProfiles, name, "package.json"),
      `${JSON.stringify({ name: `${name}-smoke`, private: true })}\n`,
    );
  }
  fs.writeFileSync(
    path.join(dshProfiles, "smoke-empty/cordis.patch.yml"),
    "hermes:\n  api_key: SMOKE_SECRET_DO_NOT_USE\n  note: profile backup smoke\n",
  );
  fs.writeFileSync(
    path.join(dshProfiles, "smoke-empty/smoke-marker.txt"),
    "marker: profile-restore-ok\n",
  );
  return home;
}

async function runFullFlow(evidenceDir, home) {
  await waitVersionText();
  capture(evidenceDir, "overview");
  await assertPage("概览", "客户端、技能、MCP 健康总览", evidenceDir, "page-overview");
  await assertPage("客户端", "安装状态、配置正确性、Skills 路径", evidenceDir, "page-clients");
  await assertPage("MCP", "端点库与活动端点", evidenceDir, "page-mcp");
  await assertPage("DSH 插件", "DSH 受控管理", evidenceDir, "page-dsh");
  await assertPage("AI 顾问", "AI 权限", evidenceDir, "page-ai");
  await assertPage("数据与恢复", "备份范围与恢复矩阵", evidenceDir, "page-data");
  await assertPage("设置", "外观、语言、巡检、工具环境与关于", evidenceDir, "page-settings");

  await clickNav("DSH 插件", "DSH 受控管理");
  await waitText("DSH 受控管理");
  await clickButton("管理 profile", { visibleOnly: true });
  await waitText("管理 DSH profile");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    capture(evidenceDir, "debug-dsh-modal");
  }
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    run("xdotool", ["mousemove", "948", "292"]);
    run("xdotool", ["click", "1"]);
    await waitText("允许删除");
    run("xdotool", ["mousemove", "640", "367"]);
    run("xdotool", ["click", "1"]);
    await sleep(150);
    run("xdotool", ["type", "--clearmodifiers", "--delay", "30", "smoke-empty"]);
    capture(evidenceDir, "debug-dsh-typed");
    run("xdotool", ["mousemove", "951", "436"]);
    run("xdotool", ["click", "1"]);
  } else {
    const previewButtons = (await refreshItems())
      .filter((item) => item.name.includes("检查删除条件"))
      .filter(isShowing);
    assert(previewButtons.length > 0, "DSH profile preview buttons not found");
    await clickItem(previewButtons[previewButtons.length - 1]);
    await waitText("允许删除");
    await setField("手打 profile 名称以确认删除", "smoke-empty");
    await clickButton("删除 profile", { exact: true, visibleOnly: true });
  }
  await waitTextGone("smoke-empty");
  await waitText("DSH 受控管理");
  log("DSH profile backup/delete OK");
  const backupDir = path.join(home, ".local/share/skill-mcp-studio/dsh_profile_backups");
  const backupName = fs.readdirSync(backupDir)
    .filter((name) => name.startsWith("dsh_smoke-empty_") && name.endsWith(".tar.gz"))
    .sort()
    .pop();
  assert(backupName, "DSH profile backup archive not found");
  const backupArchive = path.join(backupDir, backupName);
  const backupDigest = path.join(backupDir, backupName.replace(/\.tar\.gz$/, ".sha256"));
  assert(fs.existsSync(backupDigest), "DSH profile backup digest not found");
  for (const file of [backupArchive, backupDigest]) {
    const mode = fs.statSync(file).mode & 0o777;
    assert(mode === 0o600, `DSH backup file is not 0600: ${file} (${mode.toString(8)})`);
  }
  const actualDigest = crypto.createHash("sha256").update(fs.readFileSync(backupArchive)).digest("hex");
  const expectedDigest = fs.readFileSync(backupDigest, "utf8").trim();
  assert(actualDigest === expectedDigest, "DSH profile backup digest mismatch");
  log("DSH backup permissions OK: 0600 archive/digest and digest verified");

  await clickNav("数据与恢复", "备份范围与恢复矩阵");
  await waitText("备份范围与恢复矩阵");
  for (const source of [
    "Client configuration backups",
    "Redacted configuration export",
    "Encrypted iCloud backup",
    "WebDAV synchronization status",
    "Operation receipts",
    "技能升级备份",
    "技能工作区备份",
    "技能工作区回收站",
    "DSH profile backups",
  ]) {
    await waitText(source);
  }
  await waitText("敏感备份");
  await waitText("凭据与隐私");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    scrollPage("down", 14);
    await sleep(800);
  } else {
    await scrollUntilText("DSH profile (smoke-empty)");
  }
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    capture(evidenceDir, "debug-data-dsh-entry");
  }
  capture(evidenceDir, "data-recovery");
  log("data recovery matrix OK: 9 sources + credential metadata");

  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    run("xdotool", ["mousemove", "1193", "434"]);
    run("xdotool", ["click", "1"]);
    await waitText("从本机敏感备份恢复 DSH profile");
    run("xdotool", ["mousemove", "640", "168"]);
    run("xdotool", ["click", "1"]);
    run("xdotool", ["type", "--clearmodifiers", "--delay", "30", "desktop"]);
    run("xdotool", ["mousemove", "972", "215"]);
    run("xdotool", ["click", "1"]);
    await waitText("内置 desktop profile 受独立安全保护，不能作为恢复目标");
    capture(evidenceDir, "dsh-restore-protected");
    run("xdotool", ["mousemove", "640", "168"]);
    run("xdotool", ["click", "1"]);
    run("xdotool", ["key", "--clearmodifiers", "ctrl+a"]);
    run("xdotool", ["type", "--clearmodifiers", "--delay", "30", "smoke-restored"]);
    run("xdotool", ["mousemove", "972", "242"]);
    run("xdotool", ["click", "1"]);
    await waitText("已恢复到 profile smoke-restored");
  } else {
    const restoreButtons = (await refreshItems())
      .filter((item) => item.name.trim() === "恢复")
      .filter(isShowing);
    assert(restoreButtons.length > 0, "DSH restore button not found");
    await clickItem(restoreButtons[restoreButtons.length - 1]);
    await waitText("从本机敏感备份恢复 DSH profile");
    await setField("恢复目标 profile", "desktop");
    await clickButton("恢复", { exact: true, visibleOnly: true });
    await waitText("内置 desktop profile 受独立安全保护，不能作为恢复目标");
    capture(evidenceDir, "dsh-restore-protected");
    await setField("恢复目标 profile", "smoke-restored");
    await clickButton("恢复", { exact: true, visibleOnly: true });
    await waitText("已恢复到 profile smoke-restored");
  }
  capture(evidenceDir, "dsh-restore-success");
  for (const name of ["package.json", "cordis.patch.yml", "smoke-marker.txt"]) {
    assert(
      fs.existsSync(path.join(home, ".dsh/profiles/smoke-restored", name)),
      `restored file missing: ${name}`,
    );
  }
  log("DSH restore OK: protected target refused; smoke-restored files present");

  await assertPage("技能", "统一技能目录与来源", evidenceDir, "page-skills");
  await waitText("统一技能目录与来源");
  const cleanupMatch = await scrollUntilText("查看并清理");
  let cleanupPoint = null;
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    capture(evidenceDir, "debug-skills-cleanup-banner");
    cleanupPoint = cleanupMatch && cleanupMatch.centerX
      ? { x: cleanupMatch.centerX, y: cleanupMatch.centerY }
      : null;
    if (!cleanupPoint) {
      const blue = findBlueComponents()
        .filter((component) => component.x > 240 && component.width >= 50 && component.width <= 300
          && component.height >= 20 && component.height <= 60 && component.centerY < 830)
        .sort((left, right) => right.centerY - left.centerY)[0];
      if (blue) {
        cleanupPoint = { x: blue.centerX, y: blue.centerY };
      }
    }
    assert(cleanupPoint, "cleanup button not located on skills page");
    run("xdotool", ["mousemove", String(cleanupPoint.x), String(cleanupPoint.y)]);
    run("xdotool", ["click", "1"]);
    await sleep(400);
    log(`cleanup button clicked at ${cleanupPoint.x},${cleanupPoint.y}`);
  } else {
    await clickButton("查看并清理", { visibleOnly: true });
  }
  await waitText("未使用技能清理");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    await sleep(600);
    capture(evidenceDir, "debug-cleanup-opened");
    try {
      log(`cleanup dialog text sample: ${JSON.stringify(copyPageText().slice(0, 600))}`);
    } catch (error) {
      log(`cleanup dialog text probe failed: ${error.message}`);
    }
  }
  await waitText("覆盖质量");
  await waitText("仅移除客户端链接，不删除技能本体");
  await waitText("日志覆盖不足，默认不勾选任何技能");
  capture(evidenceDir, "cleanup-panel");
  run("xdotool", ["key", "Escape"]);
  invalidateItems();
  await sleep(400);
  await waitTextGone("未使用技能清理");
  log("cleanup panel OK: coverage, empty prompt, notice");

  let togglePoint = null;
  let rowPoint = null;
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    let badge = null;
    for (let attempt = 0; attempt < 12; attempt += 1) {
      badge = findEnabledBadge();
      if (badge && badge.centerY > 150 && badge.centerY < 800) {
        break;
      }
      scrollPage("down", 2);
      await sleep(700);
    }
    assert(badge, "enabled skill badge not located");
    rowPoint = { x: 340, y: badge.centerY };
    capture(evidenceDir, "debug-skills-row");
    focusWindow();
    await sleep(150);
    run("xdotool", ["mousemove", String(rowPoint.x), String(rowPoint.y)]);
    run("xdotool", ["click", "1"]);
    await sleep(120);
    run("xdotool", ["click", "1"]);
    await sleep(450);
    capture(evidenceDir, "debug-after-row-click");
    log(`skill sheet open after row click: ${isSkillSheetOpen()}`);
    log(`skill row clicked at ${rowPoint.x},${rowPoint.y}`);
  } else {
    await scrollUntilText("smoke-skill");
    const row = await findText("smoke-skill", { visibleOnly: true });
    assert(row, "smoke-skill row not found");
    await clickItem(row);
  }
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    await waitUntil(() => isSkillSheetOpen(), 8000, "skill detail sheet to open");
    copyClickPoints = [[1000, 60], [900, 60]];
  }
  await waitText("每客户端启用状态");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    const toggle = findBlueComponents()
      .filter((component) => component.centerX > 1100 && component.width >= 20 && component.width <= 50
        && component.height >= 12 && component.height <= 30 && component.centerY < 830)
      .sort((left, right) => right.count - left.count)[0];
    assert(toggle, "enabled skill toggle switch not located");
    togglePoint = { x: toggle.centerX, y: toggle.centerY };
    log(`skill toggle located at ${togglePoint.x},${togglePoint.y}`);
    copyWithoutClick = true;
    run("xdotool", ["mousemove", String(togglePoint.x), String(togglePoint.y)]);
    run("xdotool", ["click", "1"]);
  } else {
    const toggle = await findButton("切换 smoke-skill 在 Codex 的启用状态", { visibleOnly: true });
    assert(toggle, "skill toggle switch not found");
    await clickItem(toggle);
  }
  await waitText("已禁用 smoke-skill @ Codex");
  capture(evidenceDir, "skill-disable");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    run("xdotool", ["key", "--clearmodifiers", "Escape"]);
    await sleep(400);
    copyWithoutClick = false;
    copyClickPoints = null;
  } else {
    await clickButton("关闭", { exact: true, visibleOnly: true });
  }
  await waitTextGone("已禁用 smoke-skill @ Codex");

  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    assert(rowPoint, "skill row coordinates were not captured");
    focusWindow();
    await sleep(150);
    run("xdotool", ["mousemove", String(rowPoint.x), String(rowPoint.y)]);
    run("xdotool", ["click", "1"]);
    await sleep(120);
    run("xdotool", ["click", "1"]);
    await sleep(450);
    log(`skill row clicked after disable at ${rowPoint.x},${rowPoint.y}`);
  } else {
    await scrollUntilText("smoke-skill");
    const row = await findText("smoke-skill", { visibleOnly: true });
    assert(row, "smoke-skill row not clickable after disable");
    await clickItem(row);
  }
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    await waitUntil(() => isSkillSheetOpen(), 8000, "skill detail sheet to reopen");
    copyClickPoints = [[1000, 60], [900, 60]];
  }
  await waitText("每客户端启用状态");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    assert(togglePoint, "skill toggle coordinates were not captured before disable");
    copyWithoutClick = true;
    run("xdotool", ["mousemove", String(togglePoint.x), String(togglePoint.y)]);
    run("xdotool", ["click", "1"]);
    log(`skill toggle re-enabled at ${togglePoint.x},${togglePoint.y}`);
  } else {
    const toggle = await findButton("切换 smoke-skill 在 Codex 的启用状态", { visibleOnly: true });
    assert(toggle, "skill toggle switch not found after disable");
    await clickItem(toggle);
  }
  await waitText("已启用 smoke-skill @ Codex");
  capture(evidenceDir, "skill-enable");
  if (process.env.SMOKE_DISABLE_ATSPI === "1") {
    run("xdotool", ["key", "--clearmodifiers", "Escape"]);
    await sleep(400);
    copyWithoutClick = false;
    copyClickPoints = null;
  } else {
    await clickButton("关闭", { exact: true, visibleOnly: true });
  }
  await waitTextGone("已启用 smoke-skill @ Codex");
  log("skill toggle OK: disable + enable receipts observed");
}

async function runBasicFlow(evidenceDir) {
  await waitVersionText();
  capture(evidenceDir, "appimage-overview");
  log("basic app launch OK: version footer rendered");
}

async function main() {
  const args = parseArgs(process.argv);
  const disableAtspi = process.env.SMOKE_DISABLE_ATSPI === "1";
  fs.mkdirSync(path.dirname(args.log), { recursive: true });
  logFd = fs.openSync(args.log, "a");
  const home = seedHome();
  log(`isolated home: ${home}`);
  const environment = {
    ...process.env,
    HOME: home,
    XDG_CONFIG_HOME: path.join(home, ".config"),
    XDG_DATA_HOME: path.join(home, ".local/share"),
    XDG_CACHE_HOME: path.join(home, ".cache"),
    SKILL_MCP_STUDIO_HOME: home,
    CODEX_HOME: path.join(home, ".codex"),
    GDK_BACKEND: "x11",
    WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS: "1",
    WEBKIT_FORCE_SANDBOX: "0",
    WEBKIT_DISABLE_COMPOSITING_MODE: "1",
    WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    LIBGL_ALWAYS_SOFTWARE: "1",
    XDG_SESSION_TYPE: "x11",
    UNDER_XVFB: "yes",
    NO_AT_BRIDGE: disableAtspi ? "1" : "0",
    GTK_MODULES: "atk-bridge",
    GNOME_ACCESSIBILITY: disableAtspi ? "0" : "1",
    GTK_A11Y: disableAtspi ? "none" : "atspi",
    WEBKIT_A11Y: disableAtspi ? "0" : "1",
    ACCESSIBILITY_ENABLED: disableAtspi ? "0" : "1",
  };
  for (const key of ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"]) {
    fs.mkdirSync(environment[key], { recursive: true });
  }

  if (!disableAtspi) {
    accessibilityBus = await connectAccessibilityBus();
    environment.AT_SPI_BUS_ADDRESS = process.env.AT_SPI_BUS_ADDRESS;
    log("accessibility bus ready");
  } else {
    log("AT-SPI disabled; using clipboard and coordinate UI automation");
  }
  const output = fs.openSync(args.log, "a");
  const childEnvironment = { ...environment };
  if (process.env.SMOKE_APP_LD_PRELOAD) {
    childEnvironment.LD_PRELOAD = process.env.SMOKE_APP_LD_PRELOAD;
  }
  const child = spawn(args.app, [], {
    env: childEnvironment,
    stdio: ["ignore", output, output],
  });
  try {
    await sleep(3000);
    capture(args.evidence, "startup");
    try {
      const windows = run("xdotool", ["search", "--name", "Skill MCP Studio"]).trim();
      log(`xdotool windows: ${windows || "(none)"}`);
      const windowId = windows.split(/\s+/).find(Boolean);
      if (windowId) {
        try {
          run("xdotool", ["windowactivate", "--sync", windowId]);
        } catch {
          try {
            run("xdotool", ["windowfocus", windowId]);
          } catch (error) {
            log(`xdotool focus failed: ${error.message}`);
          }
        }
      }
    } catch (error) {
      log(`xdotool window probe failed: ${error.message}`);
    }
    if (!disableAtspi) {
      await debugAccessibility();
      await waitUntil(
        async () => {
          if (child.exitCode !== null) {
            throw new Error(`app exited before accessibility registration (${child.exitCode})`);
          }
          const items = await refreshItems(true);
          return items.some((item) =>
            item.name.includes("Skill MCP Studio") ||
            item.name.toLowerCase().includes("skill-mcp-studio"),
          );
        },
        60000,
        "accessibility application registration",
      );
    }
    await waitText("概览", 60000);
    if (args.mode === "full") {
      await runFullFlow(args.evidence, home);
    } else {
      await runBasicFlow(args.evidence);
    }
  } finally {
    child.kill("SIGTERM");
    await sleep(500);
    if (child.exitCode === null) {
      child.kill("SIGKILL");
    }
    if (accessibilityBus) {
      accessibilityBus.disconnect();
    }
    fs.closeSync(output);
    if (logFd !== null) {
      fs.closeSync(logFd);
      logFd = null;
    }
  }
  console.log(JSON.stringify({ ok: true, mode: args.mode, home }));
}

main().catch((error) => {
  log(`FAILED: ${error.stack || error.message}`);
  if (logFd !== null) {
    try {
      fs.closeSync(logFd);
    } catch {
      // ignore
    }
  }
  process.exit(1);
});
