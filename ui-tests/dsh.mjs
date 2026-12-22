import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
  assertTypedCallsValid,
  callsByName,
  defaultDshReport,
  main,
  mockState,
  openApp,
  requestsByName,
  startStaticServer,
} from "./lib/harness.mjs";

function dshReport() {
  const report = defaultDshReport();
  report.profiles[1].plugins[0].name = "demo-plugin";
  return report;
}

const MARKET = {
  cache_hit: false,
  categories: ["utility", "dev"],
  fetched_at: NOW,
  source: "npm",
  items: [
    {
      name: "demo-plugin",
      description: "Synthetic DSH plugin.",
      official: false,
      version: "1.0.0",
    },
  ],
};

main(async (browser) => {
  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url, {
      dshReport: dshReport(),
      responses: {
        get_dsh_market: MARKET,
      },
      sequences: {
        preview_delete_dsh_profile: [
          {
            name: "desktop",
            allowed: false,
            backup_required: true,
            plugin_count: 1,
            reason: "内置 profile 受保护",
          },
          {
            name: "work",
            allowed: true,
            backup_required: true,
            plugin_count: 0,
            reason: "",
          },
        ],
      },
    });
    try {
      await page.click("#nav-dsh");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_dsh_plugins")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "get_dsh_plugins")[0],
        { profile: null },
      );
      assert.match(await page.text("#page-dsh .page-head"), /受控管理/);
      const bodyText = await page.text("#dsh-body");
      assert.match(bodyText, /demo-plugin/);
      assert.match(bodyText, /desktop/);
      assert.match(bodyText, /脱敏/);
      assert.doesNotMatch(bodyText, /password\s*[:=]/i);

      await page.click(
        '[data-action="dsh-plugin-uninstall"][data-name="demo-plugin"]',
      );
      await page.waitFor(
        `!document.querySelector("#dsh-uninstall-modal").classList.contains("hidden")`,
      );
      const uninstallCopy = await page.text("#dsh-uninstall-modal");
      assert.match(uninstallCopy, /仅卸载插件/);
      assert.match(uninstallCopy, /不删除 profile/);
      assert.doesNotMatch(
        uninstallCopy,
        /最后一个|禁止删除 desktop|空 profile/,
        "profile deletion restrictions must not be copied into plugin uninstall",
      );
      assert.equal(
        await page.evaluate(`document.querySelector("#dsh-uninstall-profile").value`),
        "",
        "profile must start unselected so the user chooses explicitly",
      );
      assert.equal(await page.evaluate(`document.querySelector("#dsh-uninstall-confirm").disabled`), true);
      await page.evaluate(`(() => {
        const sel = document.querySelector("#dsh-uninstall-profile");
        sel.value = "work";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      assert.equal(await page.evaluate(`document.querySelector("#dsh-uninstall-confirm").disabled`), false);
      await page.click("#dsh-uninstall-confirm");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "uninstall_dsh_plugin")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "uninstall_dsh_plugin")[0],
        { name: "demo-plugin", profile: "work", dry_run: false },
      );
      assert.equal(
        callsByName(await mockState(page), "delete_dsh_profile").length,
        0,
        "uninstall must never delete a profile",
      );

      await page.click("#dsh-manage-profiles");
      await page.waitFor(
        `!document.querySelector("#dsh-profile-manager").classList.contains("hidden")`,
      );
      const managerCopy = await page.text("#dsh-profile-delete-rules");
      assert.match(managerCopy, /空 profile/);
      assert.match(managerCopy, /desktop/);
      assert.match(managerCopy, /最后一个/);
      assert.match(managerCopy, /手打名称/);
      assert.match(managerCopy, /敏感备份/);

      await page.click(
        '[data-action="dsh-profile-preview"][data-profile="desktop"]',
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "preview_delete_dsh_profile")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "preview_delete_dsh_profile").at(-1),
        { name: "desktop" },
      );
      await page.waitForText("#dsh-profile-preview-status", "内置 profile 受保护");
      assert.equal(
        await page.evaluate(`document.querySelector("#dsh-profile-delete-btn").disabled`),
        true,
      );

      await page.click(
        '[data-action="dsh-profile-preview"][data-profile="work"]',
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "preview_delete_dsh_profile").length >= 2`,
      );
      await page.waitForText("#dsh-profile-preview-status", "允许删除");
      await page.evaluate(`document.querySelector("#dsh-profile-confirm-name").value = "wrong"`);
      await page.click("#dsh-profile-delete-btn");
      await page.waitForText("#dsh-profile-delete-error", "名称");
      assert.equal(callsByName(await mockState(page), "delete_dsh_profile").length, 0);

      await page.evaluate(`document.querySelector("#dsh-profile-confirm-name").value = "work"`);
      await page.click("#dsh-profile-delete-btn");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "delete_dsh_profile")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "delete_dsh_profile")[0],
        { name: "work", confirm_name: "work", dry_run: false },
      );

      await page.click('[data-action="open-dsh-market"]');
      await page.waitFor(
        `!document.querySelector("#dsh-market-panel").classList.contains("hidden")`,
      );
      await page.evaluate(`document.querySelector("#dsh-market-query").value = "demo"`);
      await page.click(`[data-action="dsh-market-search"]`);
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_dsh_market")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "get_dsh_market").at(-1),
        { mode: "search", query: "demo", category: null },
      );
      await page.waitForText("#dsh-market-results", "Synthetic DSH plugin");
      await page.click(
        '[data-action="dsh-plugin-install"][data-name="demo-plugin"]',
      );
      await page.waitFor(
        `!document.querySelector("#dsh-install-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        const sel = document.querySelector("#dsh-install-profile");
        sel.value = "work";
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      })()`);
      await page.click("#dsh-install-confirm");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "install_dsh_plugin")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "install_dsh_plugin").at(-1),
        { name: "demo-plugin", profile: "work", dry_run: false },
      );

      const state = await mockState(page);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await page.close();
    }
  } finally {
    await server.close();
  }
});
