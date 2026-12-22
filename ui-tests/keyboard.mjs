import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";

import {
  ROOT,
  assertNoInlineStyle,
  main,
  openApp,
  startStaticServer,
} from "./lib/harness.mjs";

main(async (browser) => {
  const popoverSource = readFileSync(path.join(ROOT, "gui", "popover.html"), "utf8");
  assertNoInlineStyle(popoverSource);

  const server = await startStaticServer();
  try {
    const page = await openApp(browser, server.url);
    try {
      await page.click("#nav-mcp");
      await page.focus("#nav-mcp");
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent("keydown", {
        key: "k",
        code: "KeyK",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      }))`);
      await page.waitFor(`Boolean(document.querySelector("#pal-input"))`);
      assert.equal(
        await page.evaluate(`document.activeElement?.id`),
        "pal-input",
        "palette search must receive focus",
      );
      await page.evaluate(`(() => {
        const input = document.querySelector("#pal-input");
        input.value = "数据与恢复";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await page.press("Enter");
      await page.waitFor(`!document.querySelector("#page-data").classList.contains("hidden")`);
      assert.equal(await page.evaluate(`document.querySelector("#pop-root").innerHTML`), "");

      await page.click("#nav-mcp");
      await page.click('#page-mcp [data-action="fix-mcp"][data-name="Cursor"]');
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      const focusInsideConfirm = await page.evaluate(
        `Boolean(document.querySelector("#modal-root")?.contains(document.activeElement))`,
      );
      assert.equal(focusInsideConfirm, true, "confirm modal must own initial focus");
      for (let i = 0; i < 6; i += 1) {
        await page.press("Tab");
        assert.equal(
          await page.evaluate(`Boolean(document.querySelector("#modal-root")?.contains(document.activeElement))`),
          true,
          "Tab must stay inside modal",
        );
      }
      await page.press("Escape");
      await page.waitFor(`!document.querySelector("#modal-root")?.hasAttribute("open")`);
      assert.equal(
        await page.activeElement().then((el) => `${el.id}|${el.action}`),
        "|fix-mcp",
        "Esc must restore focus to the trigger",
      );

      await page.click("#nav-advisor");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_ai_status")`,
      );
      await page.focus("#ai-perm-local-reads");
      await page.press("Space");
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.press("Escape");
      await page.waitFor(`!document.querySelector("#modal-root")?.hasAttribute("open")`);
      assert.equal(
        await page.evaluate(`document.querySelector("#ai-perm-local-reads").getAttribute("aria-checked")`),
        "false",
        "cancelled permission confirmation must not toggle the switch",
      );
      assert.equal((await page.activeElement()).id, "ai-perm-local-reads");

      await page.click("#ai-model-settings-btn");
      await page.waitFor(
        `!document.querySelector("#ai-model-settings-dialog").classList.contains("hidden")`,
      );
      assert.equal(
        await page.evaluate(
          `document.querySelector("#ai-model-settings-dialog").contains(document.activeElement)`,
        ),
        true,
        "model settings dialog must own focus",
      );
      for (let i = 0; i < 12; i += 1) {
        await page.press("Tab");
        assert.equal(
          await page.evaluate(
            `document.querySelector("#ai-model-settings-dialog").contains(document.activeElement)`,
          ),
          true,
          "Tab must cycle within model settings dialog",
        );
      }
      await page.press("Escape");
      await page.waitFor(
        `document.querySelector("#ai-model-settings-dialog").classList.contains("hidden")`,
      );
      assert.equal((await page.activeElement()).id, "ai-model-settings-btn");

      const sections = await page.evaluate(`[
        "#overview-actions",
        "#page-data",
        "#page-mcp",
        "#page-dsh",
        "#page-advisor #ai-permission-bar",
        "#page-settings #external-tools-card",
      ].map((sel) => {
        const root = document.querySelector(sel);
        if (!root) return { sel, missing: true };
        return {
          sel,
          missing: false,
          inline: root.querySelectorAll("[style]").length,
          inlineText: /\\sstyle\\s*=|\\bcolor\\s*:/i.test(root.innerHTML),
          styleAttr: root.getAttribute("style"),
        };
      })`);
      for (const section of sections) {
        assert.equal(section.missing, false, `${section.sel} missing`);
        assert.equal(section.inline, 0, `${section.sel} contains inline style attributes`);
        assert.equal(section.inlineText, false, `${section.sel} contains inline style/color text`);
        assert.equal(section.styleAttr, null, `${section.sel} must not set style`);
      }

      const controls = await page.evaluate(`(() => {
        const root = document.querySelector("#page-data");
        const focusable = [...root.querySelectorAll("button, input, select, textarea, a[href]")];
        return {
          total: focusable.length,
          hiddenTab: focusable.filter((el) => el.getAttribute("tabindex") === "-1").length,
          unnamedIconOnly: focusable.filter((el) => {
            if (el.tagName !== "BUTTON") return false;
            const text = String(el.textContent || "").trim();
            return !text && !el.getAttribute("aria-label") && !el.getAttribute("title");
          }).length,
        };
      })()`);
      assert.ok(controls.total > 0);
      assert.equal(controls.hiddenTab, 0);
      assert.equal(controls.unnamedIconOnly, 0);
    } finally {
      await page.close();
    }
  } finally {
    await server.close();
  }
});
