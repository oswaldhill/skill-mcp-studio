import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
  assertTypedCallsValid,
  callsByName,
  credentialMetadata,
  defaultAiStatus,
  main,
  mockState,
  openApp,
  requestsByName,
  startStaticServer,
} from "./lib/harness.mjs";

const MODEL_RECEIPT = {
  model_name: "demo-model",
  model_endpoint: "https://model.example.invalid/v1",
  data_categories: ["inventory", "prompt"],
  local_reads: ["skill_inventory"],
  network_targets: ["model.example.invalid"],
  tools_proposed: [],
  tools_executed: [],
  confirmation_states: [],
};

const CONSENT_CONNECTION = {
  consent_id: "consent-model-1",
  kind: "model",
  model_name: "demo-model",
  model_endpoint: "https://model.example.invalid/v1",
  data_categories: ["inventory", "prompt"],
  network_targets: ["model.example.invalid"],
  tools: [],
  request_hash: "sha256:connection-123",
  session_id: "session-1",
  expires_at: "2026-12-22T04:05:00Z",
  confirmed_at: null,
};

const CONSENT_LIST = {
  ...CONSENT_CONNECTION,
  consent_id: "consent-list-1",
  request_hash: "sha256:list-456",
  data_categories: ["model_catalog"],
};

const CONSENT_FEEDBACK = {
  ...CONSENT_CONNECTION,
  consent_id: "consent-feedback-1",
  request_hash: "sha256:feedback-789",
  data_categories: ["inventory", "message"],
};

function consentRequired(consent) {
  return {
    status: "consent_required",
    consent,
    egress_receipt: null,
    job_id: null,
    result: null,
  };
}

function aiPrefsWithHistoryPending() {
  return {
    exclude: [],
    include: [],
    notes: "",
    updated_at: NOW,
    history: [
      {
        role: "user",
        text: "检查应该清理哪些技能",
        reasoning: null,
        at: NOW,
        images: [],
        has_images: null,
        pending: null,
        tools: null,
        advice: null,
        organize: null,
        error: null,
        tokens: null,
      },
      {
        role: "assistant",
        text: "我建议删除一个旧技能。",
        reasoning: null,
        at: NOW,
        images: [],
        has_images: null,
        pending: {
          tool: "remove_skills",
          args: { names: ["old-skill"] },
          preview: null,
          summary: "删除旧技能 old-skill",
          confirmable: false,
        },
        tools: null,
        advice: null,
        organize: null,
        error: null,
        tokens: null,
      },
    ],
  };
}

function baseStatus() {
  return {
    ...defaultAiStatus(),
    configured: true,
    enabled: true,
    model: "demo-model",
    base_url_host: "model.example.invalid",
    api_key: credentialMetadata(true),
    permissions: {
      allow_local_reads: false,
      allow_network_tools: false,
      allow_modifications: false,
      allowed_read_roots: ["~/synthetic/existing-root"],
    },
  };
}

function permissionResult(bools, roots) {
  return {
    ok: true,
    permissions: {
      allow_local_reads: bools[0],
      allow_network_tools: bools[1],
      allow_modifications: bools[2],
      allowed_read_roots: roots,
    },
  };
}

async function confirmAction(page) {
  await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
  await page.click("#cfm-yes");
  await page.waitFor(`!document.querySelector("#modal-root")?.hasAttribute("open")`);
}

main(async (browser) => {
  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url, {
      aiStatus: baseStatus(),
      aiPrefs: aiPrefsWithHistoryPending(),
      sequences: {
        set_ai_permissions: [
          permissionResult([true, false, false], ["~/synthetic/existing-root"]),
          permissionResult([true, true, false], ["~/synthetic/existing-root"]),
          permissionResult([true, true, true], ["~/synthetic/existing-root"]),
          permissionResult(
            [true, true, true],
            ["~/synthetic/existing-root", "~/synthetic/new-root"],
          ),
          permissionResult([true, true, true], ["~/synthetic/new-root"]),
        ],
        test_ai_connection: [consentRequired(CONSENT_CONNECTION)],
        list_ai_models: [consentRequired(CONSENT_LIST)],
        confirm_ai_egress: [
          consentRequired(CONSENT_CONNECTION),
          {
            status: "completed",
            consent: null,
            egress_receipt: MODEL_RECEIPT,
            job_id: null,
            result: {
              connection_test: {
                ok: true,
                model: "demo-model",
                latency_ms: 123,
                error: null,
                egress_receipt: MODEL_RECEIPT,
              },
            },
          },
          {
            status: "completed",
            consent: null,
            egress_receipt: {
              ...MODEL_RECEIPT,
              data_categories: ["model_catalog"],
            },
            job_id: null,
            result: {
              model_list: {
                models: ["demo-model", "demo-model-2"],
                refreshed_at: NOW,
                source: "remote",
              },
            },
          },
        ],
      },
    });
    try {
      await page.click("#nav-advisor");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_ai_prefs")`,
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_ai_status")`,
      );
      for (const id of [
        "ai-perm-local-reads",
        "ai-perm-network-tools",
        "ai-perm-modifications",
      ]) {
        assert.equal(
          await page.evaluate(`document.querySelector("#${id}").getAttribute("aria-checked")`),
          "false",
          `${id} must default off`,
        );
      }
      const historyPending = await page.evaluate(`(() => {
        const el = document.querySelector(".adv-pending-history");
        return {
          exists: Boolean(el),
          text: String(el?.textContent || ""),
          buttons: el ? el.querySelectorAll("button").length : -1,
        };
      })()`);
      assert.equal(historyPending.exists, true, "history pending must render as non-confirmable summary");
      assert.match(historyPending.text, /删除旧技能 old-skill/);
      assert.equal(historyPending.buttons, 0, "history pending must not render confirm buttons");

      let state = await mockState(page);
      assert.equal(callsByName(state, "test_ai_connection").length, 0);
      assert.equal(callsByName(state, "list_ai_models").length, 0);
      assert.equal(callsByName(state, "ai_feedback").length, 0);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);

      const toggles = [
        ["#ai-perm-local-reads", 0],
        ["#ai-perm-network-tools", 1],
        ["#ai-perm-modifications", 2],
      ];
      for (const [selector, index] of toggles) {
        await page.click(selector);
        await confirmAction(page);
        await page.waitFor(
          `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "set_ai_permissions").length >= ${index + 1}`,
        );
        const permissionCalls = requestsByName(await mockState(page), "set_ai_permissions");
        const req = permissionCalls[index];
        assert.equal(req.dry_run, false);
        assert.equal(req.allow_local_reads, true);
        assert.equal(req.allow_network_tools, index >= 1);
        assert.equal(req.allow_modifications, index >= 2);
        assert.deepEqual(req.added_read_roots, []);
        assert.deepEqual(req.removed_read_roots, []);
        assert.equal(
          await page.evaluate(`document.querySelector(${JSON.stringify(selector)}).getAttribute("aria-checked")`),
          "true",
        );
      }
      await page.click("#ai-permissions-details-btn");
      await page.waitFor(
        `!document.querySelector("#ai-permissions-dialog").classList.contains("hidden")`,
      );
      await page.click("#ai-add-read-root");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "select_path")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "select_path").at(-1),
        { mode: "directory", scope: "user_selected_root", title: "选择 AI 可读取目录" },
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "set_ai_permissions").length >= 4`,
      );
      const added = requestsByName(await mockState(page), "set_ai_permissions").at(-1);
      assert.deepEqual(added.added_read_roots, ["grant:user_selected_root:synthetic"]);
      assert.deepEqual(added.removed_read_roots, []);
      await page.waitForText("#ai-read-roots-list", "~/synthetic/new-root");

      await page.click(
        '[data-action="ai-remove-root"][data-root="~/synthetic/existing-root"]',
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "set_ai_permissions").length >= 5`,
      );
      const removed = requestsByName(await mockState(page), "set_ai_permissions").at(-1);
      assert.deepEqual(removed.added_read_roots, []);
      assert.deepEqual(removed.removed_read_roots, ["~/synthetic/existing-root"]);
      await page.waitFor(
        `!String(document.querySelector("#ai-read-roots-list")?.textContent || "").includes("existing-root")`,
      );
      await page.click("#ai-permissions-close");

      await page.click("#ai-model-settings-btn");
      await page.waitFor(
        `!document.querySelector("#ai-model-settings-dialog").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        document.querySelector("#ai-base-url-input").value = "https://model.example.invalid/v1";
        document.querySelector("#ai-api-key-input").value = "";
        document.querySelector("#ai-model-input").value = "demo-model-2";
      })()`);
      await page.click("#ai-model-save");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "set_ai_config")`,
      );
      const configReq = requestsByName(await mockState(page), "set_ai_config").at(-1);
      assert.equal(configReq.dry_run, false);
      assert.equal(configReq.patch.base_url, "https://model.example.invalid/v1");
      assert.equal(configReq.patch.model, "demo-model-2");
      assert.equal(configReq.patch.api_key, null, "blank key field must not resend a credential");
      assert.equal(configReq.patch.enabled, true);

      await page.click("#ai-test-connection");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "test_ai_connection")`,
      );
      const testReq = requestsByName(await mockState(page), "test_ai_connection").at(-1);
      assert.equal(testReq.consent_id, null);
      assert.equal(testReq.dry_run, false);
      assert.equal(typeof testReq.session_id, "string");
      await page.waitFor(
        `!document.querySelector("#ai-egress-confirm").classList.contains("hidden")`,
      );
      const consentPanel = await page.text("#ai-egress-confirm");
      for (const expected of [
        "consent-model-1",
        "sha256:connection-123",
        "model.example.invalid",
        "inventory",
        "prompt",
      ]) {
        assert.ok(consentPanel.includes(expected), `consent summary missing ${expected}`);
      }
      assert.equal(callsByName(await mockState(page), "confirm_ai_egress").length, 0);

      await page.click("#ai-egress-dry-run");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "confirm_ai_egress")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "confirm_ai_egress").at(-1),
        { consent_id: "consent-model-1", dry_run: true },
      );
      assert.equal(
        await page.visible("#ai-egress-confirm"),
        true,
        "dry-run precheck must keep the pending consent",
      );
      assert.equal(callsByName(await mockState(page), "test_ai_connection").length, 1);

      await page.click("#ai-egress-confirm-btn");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "confirm_ai_egress").length >= 2`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "confirm_ai_egress").at(-1),
        { consent_id: "consent-model-1", dry_run: false },
      );
      await page.waitFor(
        `String(document.querySelector("#ai-round-receipts")?.textContent || "").includes("model.example.invalid")`,
      );
      const receiptText = await page.text("#ai-round-receipts");
      for (const expected of [
        "demo-model",
        "model.example.invalid",
        "skill_inventory",
        "tools_proposed",
        "tools_executed",
        "local_reads",
        "network_targets",
        "confirmation_states",
      ]) {
        assert.ok(receiptText.includes(expected), `egress receipt missing ${expected}`);
      }
      const allConnectionCalls = requestsByName(await mockState(page), "test_ai_connection");
      assert.equal(
        allConnectionCalls.some((req) => req.consent_id !== null),
        false,
        "model commands must never be replayed with consent_id",
      );

      await page.click("#ai-load-models");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "list_ai_models")`,
      );
      assert.equal(requestsByName(await mockState(page), "list_ai_models").at(-1).consent_id, null);
      await page.waitFor(
        `!document.querySelector("#ai-egress-confirm").classList.contains("hidden")`,
      );
      assert.match(await page.text("#ai-egress-confirm"), /sha256:list-456/);
      await page.click("#ai-egress-confirm-btn");
      await page.waitFor(
        `String(document.querySelector("#ai-model-list")?.textContent || "").includes("demo-model-2")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "confirm_ai_egress").at(-1),
        { consent_id: "consent-list-1", dry_run: false },
      );

      state = await mockState(page);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await page.close();
    }

    const toolConsent = {
      consent_id: "consent-tool-42",
      kind: "tool",
      model_name: "demo-model",
      model_endpoint: "https://model.example.invalid/v1",
      data_categories: ["tool_arguments"],
      network_targets: ["hooks.example.invalid"],
      tools: ["remove_skills"],
      request_hash: "sha256:tool-42",
      session_id: "session-tool",
      expires_at: "2026-12-22T04:10:00Z",
      confirmed_at: null,
    };
    const pendingTool = {
      tool: "remove_skills",
      args: { names: ["old-skill"] },
      preview: { count: 1 },
      confirmation: {
        confirmation_id: "confirmation-42",
        expires_at: "2026-12-22T04:10:00Z",
        requires_high_risk_ack: true,
        summary: "将移入回收站 1 个技能",
      },
      egress_consent: toolConsent,
    };
    const toolReceipt = {
      id: "receipt-tool-42",
      action: "remove_skills",
      occurred_at: NOW,
      status: "succeeded",
      sensitivity: "internal",
      changed: ["old-skill"],
      targets: ["old-skill"],
      items: [],
      backup: null,
      recovery: null,
      verification: "verified",
    };
    const toolEgressReceipt = {
      model_name: "demo-model",
      model_endpoint: "https://model.example.invalid/v1",
      data_categories: ["tool_arguments"],
      local_reads: ["skill_inventory"],
      network_targets: ["hooks.example.invalid"],
      tools_proposed: ["remove_skills"],
      tools_executed: ["remove_skills"],
      confirmation_states: [
        { tool: "remove_skills", state: "consumed", expires_at: "2026-12-22T04:10:00Z" },
      ],
    };
    const toolPage = await openApp(browser, server.url, {
      aiStatus: {
        ...baseStatus(),
        permissions: {
          allow_local_reads: true,
          allow_network_tools: true,
          allow_modifications: true,
          allowed_read_roots: ["~/synthetic/existing-root"],
        },
      },
      aiPrefs: aiPrefsWithHistoryPending(),
      sequences: {
        ai_feedback: [
          consentRequired(CONSENT_FEEDBACK),
        ],
        confirm_ai_egress: [
          {
            status: "completed",
            consent: null,
            egress_receipt: MODEL_RECEIPT,
            job_id: null,
            result: {
              feedback: {
                ok: true,
                constraint: "",
                parsed: {
                  action: "none",
                  action_arg: "",
                  exclude: [],
                  include: [],
                  notes: "",
                  reason: "",
                  source: "model",
                },
                pending: pendingTool,
                persist_error: null,
                prefs: aiPrefsWithHistoryPending(),
                reasoning: "需要用户确认。",
                reply: "请确认是否移除 old-skill。",
                tokens: {},
                tool_runs: [],
              },
            },
          },
        ],
        confirm_ai_tool: [
          { job_id: null, dry_run: true },
          { job_id: "job-42", dry_run: false },
        ],
        get_ai_tool_run: [
          { job_id: "job-42", state: "queued", run: null },
          { job_id: "job-42", state: "running", run: null },
          {
            job_id: "job-42",
            state: "succeeded",
            run: {
              tool: "remove_skills",
              args: { names: ["old-skill"] },
              at: NOW,
              confirmed: true,
              result: {
                ok: true,
                preview: null,
                pending: null,
                summary: "已移入回收站",
                results: [{ ok: true, detail: "old-skill" }],
                receipt: toolReceipt,
                egress_receipt: toolEgressReceipt,
              },
            },
          },
        ],
      },
    });
    try {
      await toolPage.click("#nav-advisor");
      await toolPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_ai_status")`,
      );
      await toolPage.evaluate(`(() => {
        const input = document.querySelector("#adv-feedback");
        input.value = "请清理旧技能";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await toolPage.click('[data-action="advisor-feedback"]');
      await toolPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "ai_feedback")`,
      );
      const feedbackReq = requestsByName(await mockState(toolPage), "ai_feedback").at(-1);
      assert.equal(feedbackReq.message, "请清理旧技能");
      assert.equal(feedbackReq.consent_id, null);
      assert.equal(feedbackReq.dry_run, false);
      assert.equal(feedbackReq.allow_tools, true);
      assert.equal(typeof feedbackReq.session_id, "string");
      assert.equal(callsByName(await mockState(toolPage), "ai_feedback").length, 1);

      await toolPage.waitFor(
        `!document.querySelector("#ai-egress-confirm").classList.contains("hidden")`,
      );
      assert.match(await toolPage.text("#ai-egress-confirm"), /sha256:feedback-789/);
      await toolPage.click("#ai-egress-confirm-btn");
      await toolPage.waitFor(
        `Boolean(document.querySelector("#adv-pending-tool") || document.querySelector('[data-tool-act="confirm"]'))`,
      );
      const pendingText = await toolPage.text("#advisor-scroll");
      for (const expected of [
        "remove_skills",
        "将移入回收站 1 个技能",
        "hooks.example.invalid",
      ]) {
        assert.ok(pendingText.includes(expected), `pending tool missing ${expected}`);
      }
      assert.match(pendingText, /高危/);
      assert.match(pendingText, /过期/);
      const historyButtonsAfter = await toolPage.evaluate(`(() => {
        const el = document.querySelector(".adv-pending-history");
        return el ? el.querySelectorAll("button").length : -1;
      })()`);
      assert.equal(historyButtonsAfter, 0, "history pending must remain non-confirmable");

      await toolPage.click('[data-tool-act="dry-run"]');
      await toolPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "confirm_ai_tool")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(toolPage), "confirm_ai_tool").at(-1),
        {
          confirmation_id: "confirmation-42",
          consent_id: "consent-tool-42",
          dry_run: true,
        },
      );
      assert.equal(callsByName(await mockState(toolPage), "get_ai_tool_run").length, 0);

      await toolPage.click('[data-tool-act="confirm"]');
      await toolPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "confirm_ai_tool" && call.args.request.dry_run === false)`,
      );
      await toolPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "get_ai_tool_run").length >= 3`,
        { timeout: 15000 },
      );
      await toolPage.waitFor(
        `String(document.querySelector("#advisor-scroll")?.textContent || "").includes("receipt-tool-42")`,
        { timeout: 15000 },
      );
      const finalText = await toolPage.text("#advisor-scroll");
      for (const expected of [
        "receipt-tool-42",
        "old-skill",
        "hooks.example.invalid",
        "tools_executed",
        "confirmation_states",
      ]) {
        assert.ok(finalText.includes(expected), `terminal tool run missing ${expected}`);
      }
      const confirmToolCalls = callsByName(await mockState(toolPage), "confirm_ai_tool");
      assert.equal(confirmToolCalls.length, 2, "one dry-run and one real confirmation only");
      assert.deepEqual(
        requestsByName(await mockState(toolPage), "confirm_ai_tool").at(-1),
        {
          confirmation_id: "confirmation-42",
          consent_id: "consent-tool-42",
          dry_run: false,
        },
      );

      const state = await mockState(toolPage);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await toolPage.close();
    }

    const runningPage = await openApp(browser, server.url, {
      aiStatus: baseStatus(),
      aiPrefs: aiPrefsWithHistoryPending(),
      sequences: {
        ai_feedback: [consentRequired(CONSENT_FEEDBACK)],
        confirm_ai_egress: [
          {
            status: "running",
            consent: null,
            egress_receipt: MODEL_RECEIPT,
            job_id: "job-running-1",
            result: null,
          },
        ],
      },
    });
    try {
      await runningPage.click("#nav-advisor");
      await runningPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_ai_status")`,
      );
      await runningPage.evaluate(`(() => {
        const input = document.querySelector("#adv-feedback");
        input.value = "分析当前状态";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await runningPage.click('[data-action="advisor-feedback"]');
      await runningPage.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "ai_feedback")`,
      );
      const allOffReq = requestsByName(await mockState(runningPage), "ai_feedback").at(-1);
      assert.equal(allOffReq.allow_tools, false, "all permissions off must send allow_tools=false");
      assert.equal(allOffReq.consent_id, null);
      await runningPage.waitFor(
        `!document.querySelector("#ai-egress-confirm").classList.contains("hidden")`,
      );
      await runningPage.click("#ai-egress-confirm-btn");
      await runningPage.waitFor(`Boolean(document.querySelector("#ai-remote-running"))`);
      const runningText = await runningPage.text("#ai-remote-running");
      assert.match(runningText, /AI 请求仍在处理中/);
      assert.match(runningText, /job-running-1/);
      const state = await mockState(runningPage);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await runningPage.close();
    }
  } finally {
    await server.close();
  }
});
