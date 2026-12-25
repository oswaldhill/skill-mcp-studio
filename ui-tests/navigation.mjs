import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
  assertTypedCallsValid,
  callsByName,
  defaultDataOverview,
  defaultSnapshot,
  main,
  mockState,
  openApp,
  startStaticServer,
} from "./lib/harness.mjs";

const NAV = [
  ["overview", "概览", "page-overview"],
  ["agents", "客户端", "page-agents"],
  ["skills", "技能", "page-skills"],
  ["mcp", "MCP", "page-mcp"],
  ["dsh", "DSH 插件", "page-dsh"],
  ["advisor", "AI 顾问", "page-advisor"],
  ["data", "数据与恢复", "page-data"],
  ["settings", "设置", "page-settings"],
];

async function openPalette(page) {
  await page.evaluate(`document.dispatchEvent(new KeyboardEvent("keydown", {
    key: "k",
    code: "KeyK",
    metaKey: true,
    bubbles: true,
    cancelable: true,
  }))`);
  await page.waitFor(`Boolean(document.querySelector("#pop-root .pal-item"))`);
}

async function clickPaletteItem(page, label) {
  await openPalette(page);
  await page.clickContaining("#pop-root .pal-item", label);
}

async function visibleChinese(page, selector) {
  return page.evaluate(`(() => {
    const root = document.querySelector(${JSON.stringify(selector)});
    if (!root) return [{ missing: ${JSON.stringify(selector)} }];
    const out = [];
    const visible = (el) => {
      const rect = el.getBoundingClientRect();
      const style = getComputedStyle(el);
      return rect.width > 0 && rect.height > 0
        && style.display !== "none" && style.visibility !== "hidden";
    };
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const text = String(node.nodeValue || "").replace(/\\s+/g, " ").trim();
      if (!text || !/[\\u4e00-\\u9fff]/.test(text)) continue;
      const el = node.parentElement;
      if (!el || !visible(el)) continue;
      out.push({ kind: "text", tag: el.tagName, text: text.slice(0, 160) });
    }
    for (const el of root.querySelectorAll("*")) {
      if (!visible(el)) continue;
      for (const attr of ["title", "aria-label", "placeholder", "data-tip"]) {
        const value = el.getAttribute(attr);
        if (value && /[\\u4e00-\\u9fff]/.test(value)) {
          out.push({ kind: attr, tag: el.tagName, text: value.slice(0, 200) });
        }
      }
    }
    return out;
  })()`);
}

main(async (browser) => {
  const server = await startStaticServer();
  const page = await openApp(browser, server.url);
  try {
    const navItems = await page.evaluate(`[...document.querySelectorAll(".nav-item")].map((el) => ({
      page: el.dataset.page || "",
      label: String(el.querySelector("[data-i18n]")?.textContent || el.textContent || "").trim(),
      hidden: el.classList.contains("hidden"),
    }))`);
    assert.deepEqual(
      navItems.map((item) => [item.page, item.label]),
      NAV.map(([page, label]) => [page, label]),
      "sidebar must expose exactly the eight v1.0 pages in order",
    );

    const pageSections = await page.evaluate(
      `[...document.querySelectorAll('main > section[id^="page-"]')].map((el) => el.id)`,
    );
    assert.deepEqual(
      pageSections.slice().sort(),
      NAV.map(([, , id]) => id).sort(),
      "page containers must be the eight declared sections",
    );
    assert.equal(await page.evaluate(`Boolean(document.querySelector("#page-changes"))`), false);

    for (const [key, , id] of NAV) {
      await page.click(`#nav-${key}`);
      await page.waitFor(`!document.querySelector("#${id}").classList.contains("hidden")`);
    }

    await page.evaluate(`window.switchPage("changes")`);
    await page.waitFor(`!document.querySelector("#page-data").classList.contains("hidden")`);
    assert.equal(
      await page.evaluate(`document.querySelector("#nav-data").classList.contains("active")`),
      true,
    );
    assert.equal(
      await page.evaluate(`typeof window.runSnapshot`),
      "undefined",
      "show_main_window('changes') must not expose runSnapshot",
    );

    const dataGoto = await page.evaluate(
      `[...document.querySelectorAll("[data-goto]")].map((el) => ({
        goto: el.dataset.goto || "",
        label: String(el.textContent || "").trim(),
        i18n: el.dataset.i18n || "",
      }))`,
    );
    const allowedGoto = new Set(NAV.map(([key]) => key));
    for (const entry of dataGoto) {
      assert.ok(allowedGoto.has(entry.goto), `invalid data-goto target: ${entry.goto}`);
      assert.notEqual(entry.goto, "changes", "changes is merged into data page");
    }
    const manageMcp = dataGoto.find(
      (entry) => entry.i18n === "ov.manageMcp" || entry.label.includes("管理 MCP 端点"),
    );
    assert.ok(manageMcp, "overview must expose the MCP management shortcut");
    assert.equal(manageMcp.goto, "mcp", "MCP shortcut must land on the MCP page");

    await openPalette(page);
    const paletteLabels = await page.evaluate(
      `[...document.querySelectorAll("#pop-root .pal-item .pi-label")].map((el) => String(el.textContent || "").trim())`,
    );
    for (const label of ["概览", "客户端", "技能", "MCP", "DSH 插件", "AI 顾问", "数据与恢复", "设置"]) {
      assert.ok(paletteLabels.includes(label), `palette must include page ${label}`);
    }
    assert.ok(paletteLabels.includes("刷新数据"));
    assert.ok(paletteLabels.includes("运行审计"));
    assert.ok(paletteLabels.includes("管理 MCP 端点"));
    assert.ok(paletteLabels.includes("修改统一技能目录"));
    assert.equal(
      paletteLabels.some((label) => /打开设置：技能|设置.*端点库|刷新快照|重新扫描/.test(label)),
      false,
      "palette must not retain migrated legacy labels",
    );

    await page.clickContaining("#pop-root .pal-item", "管理 MCP 端点");
    await page.waitFor(`!document.querySelector("#page-mcp").classList.contains("hidden")`);
    assert.equal(await page.visible("#mcp-endpoints-card"), true);

    await clickPaletteItem(page, "修改统一技能目录");
    await page.waitFor(`!document.querySelector("#page-skills").classList.contains("hidden")`);
    await page.waitFor(`Boolean(document.querySelector("#skill-unified-dir-card"))`);
    assert.equal(await page.visible("#skill-unified-dir-card"), true);

    await page.click("#nav-settings");
    await page.waitFor(`!document.querySelector("#page-settings").classList.contains("hidden")`);
    const settingsHint = await page.text("#page-settings .page-head .hint");
    assert.equal(settingsHint, "外观、语言、巡检、工具环境与关于");

    for (const id of [
      "settings-appearance",
      "settings-language",
      "settings-patrol",
      "settings-diagnostics",
      "external-tools-card",
      "settings-about",
    ]) {
      assert.equal(await page.visible(`#${id}`), true, `settings page must contain #${id}`);
    }

    const forbiddenSettings = await page.evaluate(`[
      "#settings-endpoints",
      "#endpoint-cred-card",
      "#settings-tabs",
      "#cfg-port-card",
      "#webdav-sync-card",
      "#github-token-card",
      "#ai-config-card",
    ].filter((sel) => document.querySelector(sel))`);
    assert.deepEqual(forbiddenSettings, [], "settings page must not host migrated business cards");

    for (const sel of [
      "#page-agents #clients-auto-discover-card",
      "#page-agents #clients-paths-card",
      "#page-agents #clients-shared-rules-card",
      "#page-skills #skill-unified-dir-card",
      "#page-skills #skill-usage-auto-card",
      "#page-skills #skills-git-sources-card",
      "#page-skills #skills-market-sources-card",
      "#page-skills #skills-backups-card",
      "#page-mcp #mcp-endpoints-card",
      "#page-mcp #mcp-credentials-card",
      "#page-mcp #mcp-market-panel",
      "#page-advisor #ai-model-settings-dialog",
      "#page-data #data-backup-matrix-card",
      "#page-data #data-credentials-card",
      "#page-data #data-webdav-card",
      "#page-data #data-changes-section",
    ]) {
      assert.equal(await page.evaluate(`Boolean(document.querySelector(${JSON.stringify(sel)}))`), true, sel);
    }

    await page.waitFor(
      `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_external_tool_status")`,
    );
    const toolsText = await page.text("#external-tools-body");
    for (const expected of [
      "内置 CLI",
      "Git",
      "Node",
      "npx skills@1.12.1",
      "pnpm",
      "2.39.0",
      "2.30.0",
      "7.0.0",
      "8.0.0",
      "需要 pnpm 8.0.0 或更高版本",
    ]) {
      assert.ok(toolsText.includes(expected), `external tools card missing ${expected}`);
    }
    const before = callsByName(await mockState(page), "get_external_tool_status").length;
    await page.click("#external-tools-refresh");
    await page.waitFor(
      `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "get_external_tool_status").length >= ${before + 1}`,
    );

    const state = await mockState(page);
    assertNoLegacyRunCli(state);
    assertTypedCallsValid(state);

    const englishSnapshot = defaultSnapshot();
    englishSnapshot.settings.language = "en";
    englishSnapshot.discovered_candidates = [{
      name: "Codex",
      type: "AI Agent",
      config_path: "~/synthetic/codex/config.toml",
      skills_paths: ["~/synthetic/codex/skills"],
    }];
    const englishOverview = defaultDataOverview();
    englishOverview.dsh_backups = [{
      backup_id: "dsh-bak-en",
      bytes: 2048,
      cloud_allowed: false,
      contains_secrets: true,
      created_at: NOW,
      cross_device_restore: false,
      included_in_sync: false,
      key_location: "local_plaintext",
      label: "DSH profile (work)",
      path: "~/synthetic/dsh-bak-en.tar.gz",
      restore_kind: "dsh_profile",
      retention: "manual",
      scope: "backups",
      sensitive: true,
    }];
    const englishPage = await openApp(browser, server.url, {
      snapshot: englishSnapshot,
      dataOverview: englishOverview,
      responses: {
        get_skill_market_sources: {
          sources: [{
            id: "skills-sh",
            kind: "skills-sh",
            label: "skills.sh 社区技能库",
            enabled: true,
            builtin: true,
            url: "",
          }],
        },
      },
    });
    try {
      await englishPage.waitFor(`document.title === "Skill MCP Studio · Dashboard"`);
      assert.equal(
        await englishPage.evaluate(`document.title`),
        "Skill MCP Studio · Dashboard",
      );
      const englishState = await mockState(englishPage);
      assert.equal(englishState.windowTitle, "Skill MCP Studio · Dashboard");
      await englishPage.click("#nav-skills");
      await englishPage.waitFor(
        `!document.querySelector("#page-skills").classList.contains("hidden")`,
      );
      const legend = await englishPage.text("#skill-legend");
      assert.match(legend, /skill-capable clients/);

      await englishPage.waitFor(`Boolean(document.querySelector("#market-sources-body .v1-row"))`);
      assert.match(
        await englishPage.evaluate(`String(document.querySelector("#page-skills")?.innerText || "")`),
        /skills\.sh Community Skills/,
      );
      assert.deepEqual(
        await visibleChinese(englishPage, "#page-skills"),
        [],
        "English skills page must not show Chinese copy",
      );
      await englishPage.evaluate(
        `document.querySelector("#page-skills .skill-row, #page-skills .skill-card")?.click()`,
      );
      await englishPage.waitFor(`Boolean(document.querySelector("#modal-root .sheet"))`);
      assert.deepEqual(
        await visibleChinese(englishPage, "#modal-root"),
        [],
        "English skill detail must not show Chinese copy",
      );
      await englishPage.click(
        '#sk-clients .client-state-row[data-client="Codex"][data-skill="alpha"] .switch',
      );
      await englishPage.waitFor(
        `Boolean(document.querySelector("#modal-root .notice-card"))`,
      );
      assert.equal(
        await englishPage.text("#modal-root .notice-msg"),
        "Disabled alpha @ Codex",
      );
      assert.deepEqual(
        await visibleChinese(englishPage, "#modal-root"),
        [],
        "English skill toggle feedback must not show Chinese copy",
      );
      await englishPage.click("#notice-ok");

      await englishPage.click("#nav-agents");
      await englishPage.waitFor(`Boolean(document.querySelector("#agent-home-body .agent-card"))`);
      assert.equal(
        await englishPage.evaluate(`Boolean(document.querySelector("#agents-list .agent-notice"))`),
        false,
        "registered/installed clients must not show the new-client notice",
      );
      assert.deepEqual(
        await visibleChinese(englishPage, "#page-agents"),
        [],
        "English clients page must not show Chinese copy",
      );

      await englishPage.click('[data-hview="list"]');
      await englishPage.waitFor(`Boolean(document.querySelector("#page-agents tr[data-row-open]"))`);
      assert.deepEqual(
        await visibleChinese(englishPage, "#page-agents"),
        [],
        "English clients list must not show Chinese copy",
      );
      await englishPage.evaluate(`document.querySelector("#page-agents tr[data-row-open]")?.click()`);
      await englishPage.waitFor(`Boolean(document.querySelector("#modal-root .ad-modal"))`);
      assert.deepEqual(
        await visibleChinese(englishPage, "#modal-root"),
        [],
        "English client detail must not show Chinese copy",
      );
      await englishPage.evaluate(`document.querySelector("#ad-close")?.click()`);

      await englishPage.click("#nav-settings");
      await englishPage.waitFor(
        `Boolean(document.querySelector("#external-tools-body .external-tool-row"))`,
      );
      assert.deepEqual(
        await visibleChinese(englishPage, "#external-tools-card"),
        [],
        "English external tools card must not show Chinese copy",
      );

      await englishPage.click("#nav-mcp");
      await englishPage.waitFor(`Boolean(document.querySelector("#mcp-endpoints-card"))`);
      assert.deepEqual(
        await visibleChinese(englishPage, "#page-mcp"),
        [],
        "English MCP page must not show Chinese copy",
      );
      assert.match(await englishPage.text("#page-mcp"), /Active endpoint/);

      await englishPage.click("#nav-data");
      await englishPage.waitFor(`Boolean(document.querySelector("#backup-source-matrix .backup-source-row"))`);
      assert.deepEqual(
        await visibleChinese(englishPage, "#page-data"),
        [],
        "English data page must not show Chinese copy",
      );
      assert.match(await englishPage.text("#page-data"), /Skill upgrade backups/);

      await englishPage.waitFor(
        `Boolean(document.querySelector('[data-action="restore-dsh-backup"]'))`,
      );
      await englishPage.click('[data-action="restore-dsh-backup"]');
      await englishPage.waitFor(
        `!document.querySelector("#dsh-backup-restore-modal").classList.contains("hidden")`,
      );
      assert.deepEqual(
        await visibleChinese(englishPage, "#dsh-backup-restore-modal"),
        [],
        "English DSH restore modal must not show Chinese copy",
      );
      assert.equal(
        await englishPage.evaluate(
          `document.querySelector("#dsh-backup-restore-modal")?.getAttribute("aria-label")`,
        ),
        "Restore DSH profile backup",
      );
      assert.equal(
        await englishPage.evaluate(
          `String(document.querySelector("#dsh-backup-restore-accept")?.textContent || "").trim()`,
        ),
        "Restore",
      );
      await englishPage.click("#dsh-backup-restore-close");
      await englishPage.waitFor(
        `document.querySelector("#dsh-backup-restore-modal").classList.contains("hidden")`,
      );
    } finally {
      await englishPage.close();
    }
  } finally {
    await page.close();
    await server.close();
  }
});
