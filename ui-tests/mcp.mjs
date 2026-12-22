import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
  assertTypedCallsValid,
  callsByName,
  defaultMcpWorkspace,
  main,
  mockState,
  openApp,
  requestsByName,
  startStaticServer,
} from "./lib/harness.mjs";

const MARKET_PAGE = {
  cache_hit: false,
  fetched_at: NOW,
  source: "mcp-registry",
  total: 1,
  servers: [
    {
      name: "market-demo",
      description: "Synthetic MCP market server.",
      source: "mcp-registry",
      latest_version: "1.2.3",
      url: "http://127.0.0.1:9234/mcp",
    },
  ],
};

const INVENTORY = {
  clients: [
    {
      name: "Codex",
      config_path: "~/synthetic/codex/mcp.json",
      missing_attach: [],
      undeclared_attach: [],
      entries: [
        {
          classification: "legacy",
          endpoint_key: null,
          has_credential: false,
          high_risk: false,
          name: "old-hermes",
        },
      ],
    },
  ],
};

function endpointList(withMarket = false) {
  const endpoints = defaultMcpWorkspace().endpoints;
  if (!withMarket) return endpoints;
  return endpoints.concat([
    {
      key: "market-demo",
      name: "Market Demo",
      transport: "streamable-http",
      url: "http://127.0.0.1:9234/mcp",
      command: null,
      args: [],
      auth_mode: "token",
      auth_ref: null,
      mcp_attach: [],
      legacy_names: [],
    },
  ]);
}

main(async (browser) => {
  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url, {
      responses: {
        list_mcp_inventory: INVENTORY,
        get_mcp_market: MARKET_PAGE,
        probe_endpoints: {
          summary: { failed: 0, not_run: 0, ok: 1, total: 1 },
          results: [
            {
              key: "demo",
              name: "Demo MCP",
              state: "ok",
              latency_ms: 17,
              error: null,
              http_status: 200,
              checked_at: NOW,
            },
          ],
        },
        mcp_market_install: {
          ok: true,
          installed: "market-demo",
          receipt: {
            action: "mcp_market_install",
            backup: null,
            changed: ["market-demo"],
            id: "receipt-mcp-market",
            items: [],
            occurred_at: NOW,
            recovery: null,
            sensitivity: "internal",
            status: "succeeded",
            targets: [],
            verification: "verified",
          },
        },
        get_auth_secret_status: {
          entries: [
            {
              endpoint_key: "demo",
              configured: true,
              available: true,
              entry_exists: true,
              mode: "keychain",
              source: "system_keychain",
              error: null,
            },
          ],
        },
      },
      sequences: {
        list_endpoints: [
          { endpoints: endpointList(false) },
          { endpoints: endpointList(false) },
          { endpoints: endpointList(false) },
          { endpoints: endpointList(true) },
        ],
      },
    });
    try {
      await page.click("#nav-mcp");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_mcp_workspace")`,
      );

      for (const id of [
        "mcp-endpoints-card",
        "mcp-clients",
        "mcp-credentials-card",
        "mcp-inventory-card",
        "mcp-probe-card",
        "mcp-market-panel",
      ]) {
        assert.equal(
          await page.evaluate(`Boolean(document.querySelector(${JSON.stringify("#" + id)}))`),
          true,
          `MCP page missing #${id}`,
        );
      }
      assert.match(await page.text("#mcp-endpoints-card"), /demo/);
      assert.match(await page.text("#mcp-clients"), /Cursor/);
      assert.match(await page.text("#mcp-inventory-list"), /old-hermes/);

      let state = await mockState(page);
      assert.deepEqual(
        requestsByName(state, "get_mcp_workspace")[0],
        { discover: false, profile: null },
      );
      assert.ok(callsByName(state, "list_endpoints").length >= 1);
      assert.ok(callsByName(state, "list_mcp_inventory").length >= 1);
      assert.equal(callsByName(state, "probe_endpoints").length, 0);
      assert.equal(callsByName(state, "upsert_endpoint").length, 0);

      await page.click("#mcp-add-endpoint");
      await page.waitFor(
        `!document.querySelector("#mcp-endpoint-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        document.querySelector("#mcp-endpoint-key").value = "added";
        document.querySelector("#mcp-endpoint-name").value = "Added MCP";
        document.querySelector("#mcp-endpoint-transport").value = "streamable-http";
        document.querySelector("#mcp-endpoint-url").value = "http://127.0.0.1:9345/mcp";
      })()`);
      await page.click("#mcp-endpoint-save");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "upsert_endpoint")`,
      );
      const upsert = requestsByName(await mockState(page), "upsert_endpoint")[0];
      assert.equal(upsert.dry_run, false);
      assert.deepEqual(
        {
          key: upsert.input.key,
          name: upsert.input.name,
          transport: upsert.input.transport,
          url: upsert.input.url,
        },
        {
          key: "added",
          name: "Added MCP",
          transport: "streamable-http",
          url: "http://127.0.0.1:9345/mcp",
        },
      );
      await page.waitFor(`Boolean(document.querySelector('.endpoint-row[data-endpoint-key="added"]'))`);

      await page.click(
        '.endpoint-row[data-endpoint-key="demo"] [data-action="edit-endpoint"]',
      );
      await page.waitFor(
        `!document.querySelector("#mcp-endpoint-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        document.querySelector("#mcp-endpoint-name").value = "Demo MCP v2";
        const mode = document.querySelector("#mcp-endpoint-auth-mode");
        mode.value = "env";
        mode.dispatchEvent(new Event("change", { bubbles: true }));
        document.querySelector("#mcp-endpoint-auth-env").value = "DEMO_ENDPOINT_TOKEN";
      })()`);
      await page.click("#mcp-endpoint-save");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "update_endpoint")`,
      );
      const update = requestsByName(await mockState(page), "update_endpoint")[0];
      assert.equal(update.key, "demo");
      assert.equal(update.dry_run, false);
      assert.equal(update.patch.name, "Demo MCP v2");
      assert.equal(update.patch.auth_mode, "env");
      assert.equal(update.patch.auth_env, "DEMO_ENDPOINT_TOKEN");

      await page.click(
        '.endpoint-row[data-endpoint-key="added"] [data-action="rm-endpoint"]',
      );
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "remove_endpoint")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "remove_endpoint")[0],
        { key: "added", dry_run: false },
      );

      await page.click(
        '.endpoint-row[data-endpoint-key="demo"] [data-action="test-endpoint"]',
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "probe_endpoints")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "probe_endpoints")[0],
        { endpoint_keys: ["demo"], timeout_ms: null },
      );
      await page.waitForText("#mcp-test-result", "端点测试通过");
      await page.waitForText("#mcp-test-result", "17ms");
      await page.click("#mcp-test-close");
      await page.waitFor(`!document.querySelector("#mcp-test-result")`);

      await page.click(
        '[data-action="store-credential"][data-key="demo"]',
      );
      await page.waitFor(
        `!document.querySelector("#mcp-credential-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        document.querySelector("#mcp-cred-mode").value = "keychain";
        document.querySelector("#mcp-cred-token").value = "fixture-token";
        document.querySelector("#mcp-cred-keychain-service").value = "demo-service";
        document.querySelector("#mcp-cred-keychain-account").value = "demo-account";
      })()`);
      await page.click("#mcp-credential-save");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "set_endpoint_auth_secret")`,
      );
      const credReq = requestsByName(await mockState(page), "set_endpoint_auth_secret")[0];
      assert.equal(credReq.key, "demo");
      assert.equal(credReq.mode, "keychain");
      assert.equal(credReq.keychain_service, "demo-service");
      assert.equal(credReq.keychain_account, "demo-account");
      assert.equal(credReq.auth_file, null);
      assert.equal(credReq.dry_run, false);

      await page.click(
        '[data-action="store-credential"][data-key="demo"]',
      );
      await page.waitFor(
        `!document.querySelector("#mcp-credential-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        const mode = document.querySelector("#mcp-cred-mode");
        mode.value = "file";
        mode.dispatchEvent(new Event("change", { bubbles: true }));
        document.querySelector("#mcp-cred-token").value = "fixture-file-token";
      })()`);
      await page.click("#mcp-credential-save");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "select_path")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "select_path").at(-1),
        {
          mode: "file",
          scope: "user_selected_root",
          title: "选择端点凭据文件",
        },
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "set_endpoint_auth_secret").length >= 2`,
      );
      const fileCredReq = requestsByName(
        await mockState(page),
        "set_endpoint_auth_secret",
      ).at(-1);
      assert.equal(fileCredReq.key, "demo");
      assert.equal(fileCredReq.mode, "file");
      assert.equal(fileCredReq.token, "fixture-file-token");
      assert.equal(fileCredReq.auth_file, "grant:user_selected_root:synthetic");
      assert.equal(fileCredReq.keychain_service, null);
      assert.equal(fileCredReq.keychain_account, null);
      assert.equal(fileCredReq.dry_run, false);

      await page.evaluate(`(() => {
        const sel = document.querySelector("#mcp-active-endpoint");
        sel.value = "demo";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "set_active_profile")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "set_active_profile")[0],
        { profile: "demo", dry_run: false },
      );

      await page.click('[data-action="mcp-attach-client"][data-name="Cursor"]');
      await page.waitFor(
        `!document.querySelector("#mcp-attach-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        const box = document.querySelector('#mcp-attach-endpoints input[value="demo"]');
        box.checked = true;
        box.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await page.click("#mcp-attach-confirm");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "attach_endpoints")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "attach_endpoints")[0],
        { client: "Cursor", endpoint_keys: ["demo"], dry_run: false },
      );

      await page.click('#page-mcp [data-action="fix-mcp"][data-name="Cursor"]');
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "fix_mcp")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "fix_mcp")[0],
        { client: "Cursor", dry_run: false },
      );

      await page.click("#mcp-probe-endpoints");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "probe_endpoints")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "probe_endpoints")[0],
        { endpoint_keys: ["demo"], timeout_ms: null },
      );
      await page.waitForText("#mcp-probe-summary", "17ms");

      await page.click('[data-action="open-mcp-market"]');
      await page.waitFor(
        `!document.querySelector("#mcp-market-panel").classList.contains("hidden")`,
      );
      await page.evaluate(`document.querySelector("#mcp-market-query").value = "demo"`);
      await page.click('[data-action="mcp-market-search"]');
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_mcp_market")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "get_mcp_market").at(-1),
        { mode: "search", query: "demo" },
      );
      await page.waitForText("#mcp-market-results", "Synthetic MCP market server");
      await page.click(
        '[data-action="mcp-market-install"][data-name="market-demo"]',
      );
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "mcp_market_install" && call.args.request.dry_run === false)`,
      );
      await page.waitFor(
        `!document.querySelector("#mcp-post-install-guide").classList.contains("hidden")`,
      );
      assert.match(await page.text("#mcp-post-install-guide"), /挂载|修复/);
      await page.waitFor(
        `Boolean(document.querySelector('.endpoint-row[data-endpoint-key="market-demo"]'))`,
      );
      await page.evaluate(`document.querySelector("#mcp-guide-client").value = "Cursor"`);
      await page.click("#mcp-guide-attach");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "attach_endpoints").length >= 2`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "attach_endpoints").at(-1),
        { client: "Cursor", endpoint_keys: ["market-demo"], dry_run: false },
      );

      await page.evaluate(`document.querySelector("#mcp-market-panel").close?.()`);
      await page.evaluate(`document.querySelector("#mcp-market-panel").classList.add("hidden")`);
      await page.click('[data-action="remove-legacy-mcp"][data-client="Codex"]');
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "remove_legacy_mcp")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "remove_legacy_mcp")[0],
        { client: "Codex", dry_run: false },
      );

      state = await mockState(page);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await page.close();
    }
  } finally {
    await server.close();
  }
});
