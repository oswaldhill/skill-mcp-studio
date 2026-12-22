import assert from "node:assert/strict";

import { main, openApp, startStaticServer } from "./lib/harness.mjs";

const PAGES = [
  "overview",
  "agents",
  "skills",
  "mcp",
  "dsh",
  "advisor",
  "data",
  "settings",
];

async function assertNoOverflow(page, label) {
  const metrics = await page.evaluate(`(() => {
    const doc = document.documentElement;
    const main = document.querySelector("main");
    const active = document.querySelector("main > section[id^='page-']:not(.hidden)");
    return {
      pageWidth: innerWidth,
      docScroll: doc.scrollWidth,
      mainScroll: main ? main.scrollWidth : 0,
      mainClient: main ? main.clientWidth : 0,
      activeScroll: active ? active.scrollWidth : 0,
      activeClient: active ? active.clientWidth : 0,
    };
  })()`);
  assert.ok(
    metrics.docScroll <= metrics.pageWidth + 2,
    `${label}: document overflows horizontally (${metrics.docScroll} > ${metrics.pageWidth})`,
  );
  assert.ok(
    metrics.mainScroll <= metrics.mainClient + 2,
    `${label}: main overflows horizontally (${metrics.mainScroll} > ${metrics.mainClient})`,
  );
  assert.ok(
    metrics.activeScroll <= metrics.activeClient + 4,
    `${label}: active page overflows horizontally (${metrics.activeScroll} > ${metrics.activeClient})`,
  );
}

main(async (browser) => {
  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url, {}, {
      viewport: { width: 390, height: 844 },
    });
    try {
      for (const key of PAGES) {
        await page.click(`#nav-${key}`);
        await page.waitFor(
          `!document.querySelector("#page-${key}").classList.contains("hidden")`,
        );
        await assertNoOverflow(page, `390px/${key}`);
      }
      const navMetrics = await page.evaluate(`(() => {
        const nav = document.querySelector(".nav");
        const item = document.querySelector("#nav-settings");
        const rect = item.getBoundingClientRect();
        return {
          navVisible: nav.getBoundingClientRect().height > 0,
          itemWidth: rect.width,
          itemHeight: rect.height,
        };
      })()`);
      assert.equal(navMetrics.navVisible, true);
      assert.ok(navMetrics.itemWidth >= 32);
      assert.ok(navMetrics.itemHeight >= 28);

      await page.click("#nav-overview");
      const actionsOverflow = await page.evaluate(`(() => {
        const el = document.querySelector("#overview-actions");
        return { scroll: el.scrollWidth, client: el.clientWidth };
      })()`);
      assert.ok(actionsOverflow.scroll <= actionsOverflow.client + 2);

      await page.click("#nav-mcp");
      await page.click('[data-action="mcp-attach-client"][data-name="Cursor"]');
      await page.waitFor(
        `!document.querySelector("#mcp-attach-modal").classList.contains("hidden")`,
      );
      const modalMetrics = await page.evaluate(`(() => {
        const modal = document.querySelector("#mcp-attach-modal .insight-dialog").getBoundingClientRect();
        return { left: modal.left, right: modal.right, width: modal.width, viewport: innerWidth };
      })()`);
      assert.ok(modalMetrics.left >= 0, "modal left edge must remain visible");
      assert.ok(
        modalMetrics.right <= modalMetrics.viewport + 1,
        "modal right edge must remain visible on narrow screens",
      );
      await page.click('[data-action="mcp-attach-close"]');

      await page.send("Emulation.setDeviceMetricsOverride", {
        width: 768,
        height: 900,
        deviceScaleFactor: 1,
        mobile: false,
      });
      for (const key of PAGES) {
        await page.click(`#nav-${key}`);
        await page.waitFor(
          `!document.querySelector("#page-${key}").classList.contains("hidden")`,
        );
        await assertNoOverflow(page, `768px/${key}`);
      }
    } finally {
      await page.close();
    }
  } finally {
    await server.close();
  }
});
