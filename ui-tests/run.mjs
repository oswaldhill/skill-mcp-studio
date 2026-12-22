import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(fileURLToPath(new URL("..", import.meta.url)));

const browserFlows = [
  ["cleanup browser flow", "cleanup.mjs"],
  ["navigation browser flow", "navigation.mjs"],
  ["mcp browser flow", "mcp.mjs"],
  ["data recovery browser flow", "data-recovery.mjs"],
  ["dsh browser flow", "dsh.mjs"],
  ["ai browser flow", "ai.mjs"],
  ["overview browser flow", "overview.mjs"],
  ["keyboard browser flow", "keyboard.mjs"],
  ["responsive browser flow", "responsive.mjs"],
  ["popover browser flow", "popover.mjs"],
];

let filter = process.env.SMS_UI_FILTER || "";
for (let index = 2; index < process.argv.length; index += 1) {
  if (process.argv[index] === "--filter") {
    filter = process.argv[index + 1] || "";
    index += 1;
  } else if (process.argv[index].startsWith("--filter=")) {
    filter = process.argv[index].slice("--filter=".length);
  } else {
    process.stderr.write(`Unknown argument: ${process.argv[index]}\n`);
    process.exit(2);
  }
}

const matches = (label, file) =>
  !filter || label.toLowerCase().includes(filter.toLowerCase()) || file.includes(filter);

let failed = false;

if (matches("helper tests", "gui_helpers.test.mjs")) {
  process.stdout.write("\n== helper tests ==\n");
  const result = spawnSync(
    process.execPath,
    ["--test", path.join(ROOT, "ui-tests", "gui_helpers.test.mjs")],
    { cwd: ROOT, encoding: "utf8" },
  );
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.stderr) process.stderr.write(result.stderr);
  const tap = `${result.stdout || ""}\n${result.stderr || ""}`;
  const count = (label) => {
    const match = tap.match(new RegExp(`^# ${label} (\\d+)$`, "m"));
    return match ? Number(match[1]) : 0;
  };
  const skipped = count("skipped") || (tap.match(/^# SKIP /gm) || []).length;
  const tests = count("tests") || count("pass") + count("fail") + skipped;
  process.stdout.write(
    `NODE_TEST_SUMMARY=${JSON.stringify({
      suite: "node",
      tests,
      passed: count("pass"),
      skipped,
    })}\n`,
  );
  if (result.error || result.status !== 0) {
    failed = true;
  }
}

for (const [label, file] of browserFlows) {
  if (!matches(label, file)) continue;
  process.stdout.write(`\n== ${label} ==\n`);
  const result = spawnSync(process.execPath, [path.join(ROOT, "ui-tests", file)], {
    cwd: ROOT,
    stdio: "inherit",
  });
  if (result.error) {
    process.stderr.write(`${label} failed to start: ${result.error.message}\n`);
    failed = true;
  } else if (result.status !== 0) {
    failed = true;
  }
}

if (failed) process.exit(1);
