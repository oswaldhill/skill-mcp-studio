import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";

import {
  NOW,
  ROOT,
  assertNoInlineStyle,
  assertTypedCallsValid,
  callsByName,
  defaultSnapshotComparison,
  main,
  mockState,
  openApp,
  requestsByName,
  startStaticServer,
} from "./lib/harness.mjs";

function changedComparison() {
  return {
    ...defaultSnapshotComparison("changed"),
    has_changes: true,
    summary: { agents: 1, mcp: 0, skills: 0 },
    dimensions: {
      agents: [
        {
          name: "Codex",
          type: "added",
          detail: "config added",
          keys: [],
          old: null,
          new: null,
        },
      ],
      mcp: [],
      skills: [],
    },
  };
}

main(async (browser) => {
  const source = readFileSync(path.join(ROOT, "gui", "popover.html"), "utf8");
  assert.doesNotMatch(source, /run_cli|--snapshot|runSnapshot|show_main_window\("changes".*run/);
  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url, {
      popover: true,
      comparison: changedComparison(),
      priorityQueue: {
        generated_at: NOW,
        items: [
          {
            id: "p1",
            area: "agents",
            severity: "warning",
            title: "修复 Codex 挂载",
            target: "Codex / demo",
            action: "attach_endpoints",
          },
        ],
      },
    });
    try {
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_snapshot_comparison")`,
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_priority_queue")`,
      );
      const text = await page.text("#content");
      assert.match(text, /Codex/);
      assert.match(text, /修复 Codex 挂载/);
      const html = await page.html("body");
      assertNoInlineStyle(html);
      assert.equal(await page.evaluate(`document.querySelectorAll("[style]").length`), 0);

      let state = await mockState(page);
      assert.equal(state.runCliCalls.length, 0, "popover must not invoke run_cli");
      assert.deepEqual(
        requestsByName(state, "get_snapshot_comparison")[0],
        { only: [], profile: null },
      );
      assert.deepEqual(
        requestsByName(state, "get_priority_queue")[0],
        { profile: null },
      );
      assert.equal(callsByName(state, "generate_snapshot_and_compare").length, 0);
      assertTypedCallsValid(state);

      await page.click("#open-full");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "show_main_window")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "show_main_window")[0],
        { page: "changes" },
      );
      const refreshed = callsByName(await mockState(page), "get_snapshot_comparison").length;
      await page.click("#refresh");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "get_snapshot_comparison").length > ${refreshed}`,
      );
    } finally {
      await page.close();
    }

    const unchanged = await openApp(browser, server.url, {
      popover: true,
      comparison: defaultSnapshotComparison("unchanged"),
      priorityQueue: { generated_at: NOW, items: [] },
    });
    try {
      await unchanged.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_snapshot_comparison")`,
      );
      await unchanged.click("#open-full");
      await unchanged.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "show_main_window")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(unchanged), "show_main_window")[0],
        { page: "overview" },
      );
      const state = await mockState(unchanged);
      assert.equal(state.runCliCalls.length, 0);
      assert.equal(callsByName(state, "generate_snapshot_and_compare").length, 0);
      assertTypedCallsValid(state);
    } finally {
      await unchanged.close();
    }

    const corrupt = await openApp(browser, server.url, {
      popover: true,
      comparison: defaultSnapshotComparison("corrupt"),
    });
    try {
      await corrupt.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_snapshot_comparison")`,
      );
      const text = await corrupt.text("#content");
      assert.match(text, /损坏/);
      assert.match(text, /synthetic corrupt snapshot/);
      assert.equal((await mockState(corrupt)).runCliCalls.length, 0);
    } finally {
      await corrupt.close();
    }
  } finally {
    await server.close();
  }
});
