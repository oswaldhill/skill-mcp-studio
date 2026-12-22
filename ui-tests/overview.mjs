import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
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
    summary: { agents: 1, mcp: 1, skills: 0 },
    dimensions: {
      agents: [
        {
          name: "Cursor",
          type: "changed",
          detail: "config path changed",
          keys: ["config_path"],
          old: "~/synthetic/old",
          new: "~/synthetic/new",
        },
      ],
      mcp: [
        {
          name: "demo",
          type: "added",
          detail: "endpoint added",
          keys: [],
          old: null,
          new: { key: "demo" },
        },
      ],
      skills: [],
    },
  };
}

const PRIORITY = {
  generated_at: NOW,
  items: [
    {
      id: "priority-mcp",
      area: "mcp",
      severity: "warning",
      title: "MCP 挂载缺失",
      target: "Cursor / demo",
      action: "fix_mcp",
    },
  ],
};

async function explicit_snapshot_only(browser, baseUrl) {
  const page = await openApp(browser, baseUrl, {
      comparison: changedComparison(),
      priorityQueue: PRIORITY,
      responses: {
        probe_endpoints: {
          summary: { failed: 0, not_run: 0, ok: 1, total: 1 },
          results: [
            {
              key: "demo",
              name: "Demo MCP",
              state: "ok",
              latency_ms: 42,
              error: null,
              http_status: 200,
              checked_at: NOW,
            },
          ],
        },
        run_audit: {
          generated_at: NOW,
          verdict: "warn",
          ok: false,
          findings: [
            {
              id: "A-1",
              layer: "mcp",
              severity: "warning",
              title: "挂载待修复",
              detail: "Cursor missing demo",
              fixable: true,
            },
          ],
          summary: { error: 0, ok: 2, total: 3, warning: 1 },
        },
        run_diagnostics: {
          generated_at: NOW,
          verdict: "ok",
          checks: [
            {
              id: "host-1",
              layer: "L1 环境",
              level: "ok",
              title: "宿主环境",
              detail: "ready",
              fixable: false,
            },
          ],
          groups: [
            { id: "host", count: 1, ok: true, checks: ["host-1"] },
          ],
        },
      },
    });
  try {
      const actionIds = await page.evaluate(
        `[...document.querySelectorAll("#overview-actions button")].map((el) => el.id)`,
      );
      assert.deepEqual(actionIds, [
        "ov-refresh-data",
        "ov-run-audit",
        "ov-generate-snapshot",
        "ov-probe-endpoints",
        "ov-run-diagnostics",
      ]);
      const actionLabels = await page.evaluate(
        `[...document.querySelectorAll("#overview-actions button")].map((el) => String(el.textContent || "").trim())`,
      );
      assert.deepEqual(actionLabels, [
        "刷新数据",
        "运行审计",
        "生成快照并对比",
        "探测全部端点",
        "开始诊断",
      ]);
      const duplicateActionIds = await page.evaluate(`[
        "ov-refresh-data", "ov-run-audit", "ov-generate-snapshot",
        "ov-probe-endpoints", "ov-run-diagnostics",
      ].filter((id) => document.querySelectorAll("#" + id).length !== 1)`);
      assert.deepEqual(duplicateActionIds, []);

      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_snapshot_comparison")`,
      );
      let state = await mockState(page);
      assert.ok(callsByName(state, "get_snapshot_comparison").length >= 1);
      assert.ok(callsByName(state, "get_priority_queue").length >= 1);
      assert.equal(callsByName(state, "generate_snapshot_and_compare").length, 0);
      assert.equal(callsByName(state, "probe_endpoints").length, 0);
      assert.equal(callsByName(state, "run_diagnostics").length, 0);
      assert.deepEqual(
        requestsByName(state, "get_snapshot_comparison")[0],
        { only: [], profile: null },
      );
      assert.deepEqual(
        requestsByName(state, "get_priority_queue")[0],
        { profile: null },
      );
      const changesText = await page.text("#overview-changes");
      assert.match(changesText, /Cursor/);
      assert.match(changesText, /demo/);
      const priorityText = await page.text("#overview-priority");
      assert.match(priorityText, /MCP 挂载缺失/);
      assert.match(priorityText, /Cursor \/ demo/);

      await page.click("#ov-refresh-data");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "refresh_snapshot")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "refresh_snapshot")[0],
        { only: [], profile: null },
      );

      await page.click("#ov-run-audit");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "run_audit")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "run_audit")[0],
        { profile: null },
      );
      await page.waitForText("#overview-action-result", "挂载待修复");

      await page.click("#ov-generate-snapshot");
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      assert.match(await page.text("#modal-root"), /last_snapshot\.yaml/);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "generate_snapshot_and_compare")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "generate_snapshot_and_compare")[0],
        { dry_run: false, profile: null },
      );

      await page.click("#ov-probe-endpoints");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "probe_endpoints")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "probe_endpoints")[0],
        { endpoint_keys: ["demo"], timeout_ms: null },
      );
      await page.waitForText("#panel-endpoint-status", "42ms");

      const probesBeforeDiagnostics = callsByName(await mockState(page), "probe_endpoints").length;
      await page.click("#ov-run-diagnostics");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "run_diagnostics")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "run_diagnostics")[0],
        { layers: [] },
      );
      await page.waitForText("#diag-body-overview", "宿主环境");
      state = await mockState(page);
      assert.equal(
        callsByName(state, "probe_endpoints").length,
        probesBeforeDiagnostics,
        "diagnostics must not trigger endpoint probing",
      );
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
  } finally {
    await page.close();
  }
}

main(async (browser) => {
  const server = await startStaticServer();
  try {
    await explicit_snapshot_only(browser, server.url);

    for (const [status, expected] of [
      ["fresh", "首次"],
      ["corrupt", "损坏"],
      ["unchanged", "无变更"],
    ]) {
      const scenario = await openApp(browser, server.url, {
        comparison: defaultSnapshotComparison(status),
      });
      try {
        await scenario.waitFor(
          `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_snapshot_comparison")`,
        );
        const text = await scenario.text("#overview-changes");
        assert.ok(text.includes(expected), `${status} comparison should render ${expected}: ${text}`);
        if (status === "corrupt") {
          assert.match(text, /synthetic corrupt snapshot/);
        }
        const state = await mockState(scenario);
        assert.equal(callsByName(state, "generate_snapshot_and_compare").length, 0);
        assert.equal(callsByName(state, "probe_endpoints").length, 0);
        assert.equal(callsByName(state, "refresh_snapshot").length, 0);
        assertTypedCallsValid(state);
      } finally {
        await scenario.close();
      }
    }

    const corruptPage = await openApp(browser, server.url, {
      sequences: {
        generate_snapshot_and_compare: [
          {
            __error: {
              code: "snapshot_corrupt",
              message: "snapshot corrupt: invalid YAML",
            },
          },
        ],
      },
    });
    try {
      await corruptPage.click("#ov-generate-snapshot");
      await corruptPage.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await corruptPage.click("#cfm-yes");
      await corruptPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "generate_snapshot_and_compare")`,
      );
      await corruptPage.waitFor(
        `String(document.querySelector("#overview-action-result")?.textContent || "").includes("invalid YAML")`,
      );
      const state = await mockState(corruptPage);
      assert.equal(callsByName(state, "generate_snapshot_and_compare").length, 1);
      assertTypedCallsValid(state);
    } finally {
      await corruptPage.close();
    }
  } finally {
    await server.close();
  }
});
