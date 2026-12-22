import { spawn, spawnSync } from "node:child_process";
import {
  existsSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const CHROME_VERSION = "131.0.6778.204";
export const REQUIRED_CHROME_ARGS = [
  "--use-mock-keychain",
  "--user-data-dir=<temp>",
  "--disable-background-networking",
  "--no-first-run",
  "--disable-sync",
];

const TOOL_VERSIONS = fileURLToPath(
  new URL("../../parity/tool_versions.json", import.meta.url),
);

const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export function assertToolPolicy(expectedVersion = CHROME_VERSION) {
  const policy = JSON.parse(readFileSync(TOOL_VERSIONS, "utf8"));
  const chrome = policy.chrome_testing || {};
  if (chrome.version !== expectedVersion) {
    throw new Error(
      `parity/tool_versions.json pins Chrome ${chrome.version}, expected ${expectedVersion}`,
    );
  }
  const required = Array.isArray(chrome.required_args) ? chrome.required_args : [];
  for (const arg of REQUIRED_CHROME_ARGS) {
    if (!required.includes(arg)) {
      throw new Error(`parity/tool_versions.json is missing required Chrome arg ${arg}`);
    }
  }
  return chrome;
}

function isExecutableFile(filePath) {
  try {
    return statSync(filePath).isFile();
  } catch {
    return false;
  }
}

function walkDirectories(root, depth = 3) {
  if (depth < 0 || !existsSync(root)) return [];
  const results = [];
  let entries = [];
  try {
    entries = readdirSync(root, { withFileTypes: true });
  } catch {
    return results;
  }
  for (const entry of entries) {
    const full = path.join(root, entry.name);
    results.push(full);
    if (entry.isDirectory()) results.push(...walkDirectories(full, depth - 1));
  }
  return results;
}

export function standardChromeCandidates(env = process.env) {
  const version = CHROME_VERSION;
  const home = os.homedir();
  const windowsHome = env.USERPROFILE || home;
  const localAppData = env.LOCALAPPDATA || path.join(windowsHome, "AppData", "Local");
  const candidates = [];

  if (env.CHROME_BIN) {
    candidates.push(env.CHROME_BIN);
    return candidates;
  }

  candidates.push(
    "/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
    path.join(
      home,
      `.cache/puppeteer/chrome/mac_arm-${version}/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,
    ),
    path.join(
      home,
      `.cache/puppeteer/chrome/mac-${version}/chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,
    ),
    path.join(
      home,
      `.cache/puppeteer/chrome-headless-shell/mac_arm-${version}/chrome-headless-shell-mac-arm64/chrome-headless-shell`,
    ),
    path.join(
      home,
      `.cache/puppeteer/chrome-headless-shell/mac-${version}/chrome-headless-shell-mac-x64/chrome-headless-shell`,
    ),
    path.join(
      home,
      `.cache/chrome-for-testing/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,
    ),
    path.join(
      home,
      `.cache/chrome-for-testing/chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`,
    ),
    path.join(
      home,
      `.cache/puppeteer/chrome/linux-${version}/chrome-linux64/chrome`,
    ),
    path.join(
      home,
      `.cache/puppeteer/chrome-headless-shell/linux-${version}/chrome-headless-shell-linux64/chrome-headless-shell`,
    ),
    path.join(
      home,
      `.cache/chrome-for-testing/chrome-linux64/chrome`,
    ),
    "/opt/google/chrome-for-testing/chrome",
    "/usr/bin/google-chrome-for-testing",
    path.join(
      localAppData,
      `Google/Chrome for Testing/Application/chrome.exe`,
    ),
    path.join(
      windowsHome,
      `.cache/puppeteer/chrome/win64-${version}/chrome-win64/chrome.exe`,
    ),
    path.join(
      windowsHome,
      `.cache/chrome-for-testing/chrome-win64/chrome.exe`,
    ),
  );

  const cacheRoots = [
    path.join(home, "Library/Caches/ms-playwright"),
    path.join(home, ".cache/ms-playwright"),
  ];
  for (const root of cacheRoots) {
    for (const entry of walkDirectories(root, 3)) {
      if (
        entry.endsWith("/Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
        || entry.endsWith("/chrome-headless-shell")
        || entry.endsWith("/chrome")
        || entry.endsWith("/chromium")
      ) {
        candidates.push(entry);
      }
    }
  }

  if (process.platform === "darwin") {
    candidates.push(
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
    );
  } else if (process.platform === "linux") {
    candidates.push("/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/chromium-browser");
  } else if (process.platform === "win32") {
    candidates.push(
      path.join(env.ProgramFiles || "C:\\Program Files", "Google/Chrome/Application/chrome.exe"),
      path.join(
        env["ProgramFiles(x86)"] || "C:\\Program Files (x86)",
        "Google/Chrome/Application/chrome.exe",
      ),
    );
  }
  return [...new Set(candidates)];
}

export function assertChromeVersion(binary, expectedVersion = CHROME_VERSION) {
  if (!isExecutableFile(binary)) {
    throw new Error(`Chrome executable not found: ${binary}`);
  }
  const result = spawnSync(binary, ["--version"], {
    encoding: "utf8",
    timeout: 15000,
  });
  if (result.error) {
    throw new Error(`Cannot run Chrome at ${binary}: ${result.error.message}`);
  }
  const output = `${result.stdout || ""} ${result.stderr || ""}`.trim();
  const match = output.match(/(\d+\.\d+\.\d+\.\d+)/);
  const actual = match ? match[1] : "unknown";
  if (actual !== expectedVersion) {
    throw new Error(
      `Chrome version mismatch at ${binary}: expected ${expectedVersion}, got ${actual}`,
    );
  }
  return actual;
}

export function findChromeExecutable(options = {}) {
  const env = options.env || process.env;
  const expectedVersion = options.version || CHROME_VERSION;
  assertToolPolicy(expectedVersion);
  const candidates = standardChromeCandidates(env);
  if (env.CHROME_BIN) {
    const actual = assertChromeVersion(env.CHROME_BIN, expectedVersion);
    return { binary: env.CHROME_BIN, version: actual, source: "CHROME_BIN" };
  }
  const mismatches = [];
  for (const candidate of candidates) {
    if (!isExecutableFile(candidate)) continue;
    try {
      const actual = assertChromeVersion(candidate, expectedVersion);
      return { binary: candidate, version: actual, source: "standard-cache" };
    } catch (error) {
      mismatches.push(error.message);
    }
  }
  if (mismatches.length) {
    throw new Error(
      `Chrome for Testing ${expectedVersion} is required. Found incompatible browser(s): ${mismatches.join("; ")}`,
    );
  }
  throw new Error(
    `Chrome for Testing ${expectedVersion} was not found. Set CHROME_BIN to that exact build or install it into a standard cache.`,
  );
}

function assertRequiredChromeArgs(args, profileDir) {
  const requiredFlags = [
    "--use-mock-keychain",
    "--disable-background-networking",
    "--no-first-run",
    "--disable-sync",
  ];
  for (const flag of requiredFlags) {
    const count = args.filter((arg) => arg === flag).length;
    if (count !== 1) {
      throw new Error(`Chrome launch must include exactly one ${flag}`);
    }
  }
  const profiles = args.filter((arg) => arg.startsWith("--user-data-dir="));
  if (profiles.length !== 1) {
    throw new Error("Chrome launch must include exactly one temporary --user-data-dir");
  }
  const profile = profiles[0].slice("--user-data-dir=".length);
  if (!profile) {
    throw new Error("Chrome --user-data-dir must not be empty");
  }
  if (profileDir && profile !== profileDir) {
    throw new Error("Chrome --user-data-dir must use the per-run temporary directory");
  }
}

export function buildChromeArgs({ profileDir, extraArgs = [] } = {}) {
  if (!profileDir) throw new Error("buildChromeArgs requires profileDir");
  const forbidden = [
    "--user-data-dir",
    "--use-mock-keychain",
    "--disable-background-networking",
    "--no-first-run",
    "--disable-sync",
    "--remote-debugging-port",
  ];
  for (const arg of extraArgs) {
    if (forbidden.some((prefix) => arg === prefix || arg.startsWith(`${prefix}=`))) {
      throw new Error(`extraArgs must not override Chrome safety flag ${arg}`);
    }
  }
  const args = [
    "--headless=new",
    "--remote-debugging-port=0",
    "--remote-allow-origins=*",
    "--disable-gpu",
    "--disable-extensions",
    "--disable-default-apps",
    "--disable-component-update",
    "--disable-features=Translate,OptimizationHints,MediaRouter",
    "--use-mock-keychain",
    `--user-data-dir=${profileDir}`,
    "--disable-background-networking",
    "--no-first-run",
    "--disable-sync",
    "about:blank",
    ...extraArgs,
  ];
  assertRequiredChromeArgs(args, profileDir);
  return args;
}

async function waitForDevToolsPort(profileDir, child, stderrBuffer) {
  const portFile = path.join(profileDir, "DevToolsActivePort");
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(
        `Chrome exited before DevTools was ready (code ${child.exitCode}): ${stderrBuffer.text}`,
      );
    }
    if (existsSync(portFile)) {
      const lines = readFileSync(portFile, "utf8")
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
      if (lines.length >= 2 && Number.isInteger(Number(lines[0]))) {
        return {
          port: Number(lines[0]),
          browserPath: lines[1],
        };
      }
    }
    await delay(100);
  }
  throw new Error(`Timed out waiting for Chrome DevTools port: ${stderrBuffer.text}`);
}

export async function launchChrome(options = {}) {
  const found = findChromeExecutable(options);
  const profileDir = mkdtempSync(path.join(os.tmpdir(), "sms-ui-chrome-"));
  const args = buildChromeArgs({
    profileDir,
    extraArgs: options.extraArgs || [],
  });
  const stderrBuffer = { text: "" };
  let child = null;
  let closed = false;

  const cleanupSync = () => {
    if (child && child.exitCode === null) {
      try {
        child.kill("SIGKILL");
      } catch {
        // Best-effort cleanup during process exit.
      }
    }
    try {
      rmSync(profileDir, { force: true, recursive: true, maxRetries: 3, retryDelay: 50 });
    } catch {
      // Best-effort cleanup during process exit.
    }
  };

  try {
    child = spawn(found.binary, args, {
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, ...(options.env || {}) },
    });
    child.stderr.on("data", (chunk) => {
      if (stderrBuffer.text.length < 65536) {
        stderrBuffer.text += chunk.toString("utf8");
        if (stderrBuffer.text.length > 65536) {
          stderrBuffer.text = stderrBuffer.text.slice(-65536);
        }
      }
    });
    child.stdout.on("data", () => {});
    const devtools = await waitForDevToolsPort(profileDir, child, stderrBuffer);
    const wsUrl = `ws://127.0.0.1:${devtools.port}${devtools.browserPath}`;
    process.once("exit", cleanupSync);

    const close = async () => {
      if (closed) return;
      closed = true;
      process.removeListener("exit", cleanupSync);
      if (child && child.exitCode === null) {
        child.kill("SIGTERM");
        const exited = await Promise.race([
          new Promise((resolve) => child.once("exit", () => resolve(true))),
          delay(5000).then(() => false),
        ]);
        if (!exited && child.exitCode === null) {
          try {
            child.kill("SIGKILL");
          } catch {
            // Process already exited.
          }
          await Promise.race([
            new Promise((resolve) => child.once("exit", resolve)),
            delay(2000),
          ]);
        }
      }
      try {
        rmSync(profileDir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
      } catch {
        // Temporary profile cleanup is best effort after the process exits.
      }
    };

    return {
      args,
      binary: found.binary,
      child,
      close,
      port: devtools.port,
      profileDir,
      version: found.version,
      wsUrl,
    };
  } catch (error) {
    cleanupSync();
    throw error;
  }
}
