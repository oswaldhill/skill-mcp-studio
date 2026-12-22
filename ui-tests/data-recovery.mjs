import assert from "node:assert/strict";

import {
  NOW,
  assertNoLegacyRunCli,
  assertTypedCallsValid,
  callsByName,
  defaultDataOverview,
  defaultSources,
  main,
  mockState,
  openApp,
  requestsByName,
  startStaticServer,
} from "./lib/harness.mjs";

function backupEntry(backupId, label, pathValue, overrides = {}) {
  return {
    backup_id: backupId,
    bytes: 2048,
    cloud_allowed: false,
    contains_secrets: true,
    created_at: NOW,
    cross_device_restore: false,
    included_in_sync: false,
    key_location: "local_file",
    label,
    path: pathValue,
    restore_kind: "config_backup",
    retention: "manual",
    scope: "backups",
    sensitive: true,
    ...overrides,
  };
}

function populatedOverview() {
  const base = defaultDataOverview();
  return {
    ...base,
    icloud: {
      ...base.icloud,
      count: 1,
      latest_at: NOW,
      backups: [
        {
          backup_id: "icloud-1",
          created_at: NOW,
          has_integrity: true,
          path: "~/synthetic/icloud/icloud-1.bin",
          schema_version: 2,
          size: 4096,
        },
      ],
    },
    config_backups: [
      backupEntry("cfg-bak-1", "Codex 配置备份", "~/synthetic/config.bak"),
    ],
    skill_backups: [
      backupEntry("skill-bak-1", "alpha", "~/synthetic/skill_backups/alpha/1", {
        contains_secrets: false,
        key_location: "none",
        restore_kind: "skill_backup",
        sensitive: false,
      }),
    ],
    dsh_backups: [
      backupEntry("dsh-bak-1", "DSH profile (work)", "~/synthetic/dsh-bak-1.tar.gz", {
        key_location: "local_plaintext",
        restore_kind: "dsh_profile",
      }),
    ],
    skill_workspace_backups: [
      backupEntry("ws-bak-1", "workspace backup", "~/synthetic/skills/_backup/ws", {
        contains_secrets: false,
        key_location: "none",
        restore_kind: "skill_workspace",
        sensitive: false,
      }),
    ],
    operations: {
      next_cursor: null,
      has_more: false,
      items: [
        {
          id: "op-1",
          action: "apply_skill_cleanup",
          occurred_at: NOW,
          sensitivity: "internal",
          status: "succeeded",
          changed: ["alpha -> Codex"],
          targets: ["alpha -> Codex"],
          items: [],
          backup: null,
          recovery: null,
          verification: "verified",
        },
      ],
    },
  };
}

function changedComparison() {
  return {
    status: "changed",
    is_first: false,
    has_changes: true,
    summary: { agents: 0, mcp: 1, skills: 0 },
    corrupt_reason: null,
    dimensions: {
      agents: [],
      mcp: [
        {
          name: "demo",
          type: "added",
          detail: "endpoint added",
          keys: [],
          old: null,
          new: null,
        },
      ],
      skills: [],
    },
  };
}

async function confirmIfPresent(page) {
  await page.waitFor(
    `Boolean(document.querySelector("#cfm-yes")) || !document.querySelector("#modal-root")?.hasAttribute("open")`,
  );
  if (await page.evaluate(`Boolean(document.querySelector("#cfm-yes"))`)) {
    await page.click("#cfm-yes");
  }
  await page.waitFor(`!document.querySelector("#modal-root")?.hasAttribute("open")`);
}

main(async (browser) => {
  const server = await startStaticServer();
  try {
    const empty = await openApp(browser, server.url, {
      dataOverview: defaultDataOverview(),
      responses: {
        get_github_token_status: {
          configured: true,
          source: "system_keychain",
          backend: "system_keychain",
          exists: true,
          permissions_ok: true,
          updated_at: "2026-12-20T00:00:00Z",
          resolution_state: "ready",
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
        get_webdav_status: {
          configured: true,
          credential: {
            configured: true,
            source: "secret_file",
            backend: "secret_file",
            exists: true,
            permissions_ok: true,
            updated_at: "2026-12-20T00:00:00Z",
            resolution_state: "ready",
          },
          https_required: true,
          last_synced_at: "2026-12-21T00:00:00Z",
          pending_files: [],
          url_host: "dav.example.invalid",
        },
        get_ai_status: {
          configured: true,
          enabled: true,
          model: "demo-model",
          base_url_host: "model.example.invalid",
          api_key: {
            configured: true,
            source: "system_keychain",
            backend: "system_keychain",
            exists: true,
            permissions_ok: true,
            updated_at: "2026-12-20T00:00:00Z",
            resolution_state: "ready",
          },
          active_model_spec: null,
          permissions: {
            allow_local_reads: false,
            allow_network_tools: false,
            allow_modifications: false,
            allowed_read_roots: [],
          },
          last_checked_at: NOW,
        },
      },
    });
    try {
      await empty.click("#nav-data");
      await empty.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_data_recovery_overview")`,
      );
      const sourceIds = await empty.evaluate(
        `[...document.querySelectorAll("#backup-source-matrix .backup-source-row")].map((el) => el.dataset.sourceId)`,
      );
      for (const id of [
        "icloud",
        "config_export",
        "config_backup",
        "skill_backup",
        "skill_workspace_backup",
        "skill_workspace_trash",
        "dsh_profile",
        "webdav",
        "operations",
      ]) {
        assert.ok(sourceIds.includes(id), `empty matrix must still render source ${id}`);
      }
      const requiredAttrs = await empty.evaluate(`(() => {
        const row = document.querySelector('#backup-source-matrix .backup-source-row');
        if (!row) return [];
        return [
          "containsSecrets", "keyLocation", "cloudAllowed", "includedInSync",
          "crossDeviceRestore", "retention", "restoreKind",
        ].filter((key) => !(key in row.dataset));
      })()`);
      assert.deepEqual(requiredAttrs, [], "source matrix must expose all descriptor metadata");

      const matrixText = await empty.text("#backup-source-matrix");
      for (const label of [
        "包含密钥",
        "密钥位置",
        "允许上云",
        "参与同步",
        "跨设备恢复",
        "保留策略",
        "恢复方式",
      ]) {
        assert.ok(matrixText.includes(label), `matrix missing metadata label ${label}`);
      }

      const credentialsText = await empty.text("#data-credentials-card");
      for (const expected of [
        "GitHub",
        "system_keychain",
        "ready",
        "MCP",
        "demo",
        "WebDAV",
        "secret_file",
        "AI",
        "DSH",
      ]) {
        assert.ok(
          credentialsText.toLowerCase().includes(expected.toLowerCase()),
          `credential metadata missing ${expected}`,
        );
      }
      const matrixOnly = await empty.text("#backup-source-matrix");
      assert.equal(
        /system_keychain|secret_file/.test(matrixOnly),
        false,
        "credentials must not be folded into backup sources",
      );

      const state = await mockState(empty);
      assert.ok(callsByName(state, "get_github_token_status").length >= 1);
      assert.ok(callsByName(state, "get_auth_secret_status").length >= 1);
      assert.ok(callsByName(state, "get_ai_status").length >= 1);
      assert.ok(callsByName(state, "get_webdav_status").length >= 1);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await empty.close();
    }

    const page = await openApp(browser, server.url, {
      dataOverview: populatedOverview(),
      comparison: changedComparison(),
      platform: "macos",
      responses: {
        list_ignored: {
          items: [
            {
              fingerprint: "mcp:demo:added",
              target: "demo",
              ignored_at: NOW,
            },
          ],
        },
        get_dsh_plugins: {
          dsh_home: "~/synthetic/dsh",
          profiles_dir: "~/synthetic/dsh/profiles",
          reason: "",
          secrets_inline: true,
          summary: { plugins: 1, profiles: 1, enabled: 0, installed_only: 0, broken: 0 },
          profiles: [
            {
              name: "desktop",
              path: "~/synthetic/dsh/profiles/desktop",
              plugin_count: 1,
              enabled_count: 0,
              installed_only_count: 0,
              broken_count: 0,
              patch: { exists: true, entries: 1, layers: 1, has_secrets: true },
              plugins: [],
            },
          ],
        },
      },
    });
    try {
      await page.click("#nav-data");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_data_recovery_overview")`,
      );
      await page.waitForText("#changes-result", "demo");
      await page.waitForText("#data-operations-list", "op-1");
      await page.waitForText("#data-ignored-list", "mcp:demo:added");

      await page.click(
        '[data-action="unignore-change"][data-fingerprint="mcp:demo:added"]',
      );
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "unignore_change")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "unignore_change")[0],
        { fingerprint: "mcp:demo:added", ignore: false, dry_run: false },
      );

      await page.click(
        '.backup-entry[data-backup-id="cfg-bak-1"] [data-action="restore-backup-item"]',
      );
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      assert.match(await page.text("#modal-root"), /cfg-bak-1/);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "restore_backup")`,
      );
      let restore = requestsByName(await mockState(page), "restore_backup").at(-1);
      assert.deepEqual(restore, {
        source_kind: "config_backup",
        backup_id: "cfg-bak-1",
        target_name: null,
        dry_run: false,
      });
      assert.equal(JSON.stringify(restore).includes("config.bak"), false);

      await page.click(
        '.backup-entry[data-backup-id="icloud-1"] [data-action="restore-backup-item"]',
      );
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "restore_backup").length >= 2`,
      );
      restore = requestsByName(await mockState(page), "restore_backup").at(-1);
      assert.equal(restore.source_kind, "icloud");
      assert.equal(restore.backup_id, "icloud-1");

      await page.click(
        '.backup-entry[data-backup-id="skill-bak-1"] [data-action="restore-backup-item"]',
      );
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "restore_skill_backup")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "restore_skill_backup").at(-1),
        { backup_id: "skill-bak-1", skill: "alpha", dry_run: false },
      );

      await page.click(
        '[data-action="restore-dsh-backup"][data-backup-id="dsh-bak-1"]',
      );
      await page.waitFor(
        `!document.querySelector("#dsh-backup-restore-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`(() => {
        const input = document.querySelector("#dsh-backup-target");
        input.value = "desktop";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await page.click("#dsh-backup-restore-accept");
      await page.waitFor(
        `String(document.querySelector("#dsh-backup-restore-error")?.textContent || "").includes("内置")`,
      );
      const beforeDshRestore = callsByName(await mockState(page), "restore_backup").length;
      assert.equal(
        beforeDshRestore,
        2,
        "desktop restore target must be rejected before invoking backend",
      );
      await page.evaluate(`(() => {
        const input = document.querySelector("#dsh-backup-target");
        input.value = "restored-work";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      })()`);
      await page.click("#dsh-backup-restore-accept");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "restore_backup").length >= 3`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "restore_backup").at(-1),
        {
          source_kind: "dsh_profile",
          backup_id: "dsh-bak-1",
          target_name: "restored-work",
          dry_run: false,
        },
      );

      await page.click("#data-restore-file-btn");
      await page.waitFor(
        `!document.querySelector("#data-restore-file-modal").classList.contains("hidden")`,
      );
      await page.evaluate(`document.querySelector("#data-restore-file-client").value = "Codex"`);
      await page.click("#data-restore-file-confirm");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "restore_config_backup")`,
      );
      const fileRestore = requestsByName(await mockState(page), "restore_config_backup").at(-1);
      assert.deepEqual(fileRestore, {
        client: "Codex",
        path: "grant:user_selected_root:synthetic",
        dry_run: false,
      });
      assert.equal(JSON.stringify(fileRestore).includes("config.bak"), false);

      await page.click("#data-export-file");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "export_config_bundle")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "export_config_bundle").at(-1),
        { target: { path: "grant:user_selected_root:synthetic" }, dry_run: false },
      );

      await page.click("#data-export-icloud");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "export_config_bundle").length >= 2`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "export_config_bundle").at(-1),
        { target: "icloud", dry_run: false },
      );

      await page.evaluate(`window.__SMS_UI_MOCK__.setSequence("export_config_bundle", [{
        __error: { code: "blocked_policy", message: "当前策略禁止 iCloud 导出" }
      }])`);
      await page.click("#data-export-icloud");
      await page.waitForText("#data-action-status", "当前策略禁止 iCloud 导出");

      await page.click("#data-import-file");
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "import_config_bundle")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "import_config_bundle").at(-1),
        { source: { path: "grant:user_selected_root:synthetic" }, dry_run: false },
      );

      await page.click("#data-import-icloud");
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.filter((call) => call.name === "import_config_bundle").length >= 2`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "import_config_bundle").at(-1),
        { source: "icloud", dry_run: false },
      );

      await page.evaluate(`(() => {
        const url = document.querySelector("#webdav-url-input");
        url.value = "http://dav.example.invalid/studio";
        url.dispatchEvent(new Event("input", { bubbles: true }));
        document.querySelector("#webdav-save-url").click();
      })()`);
      await page.waitForText("#webdav-error", "HTTPS");
      assert.equal(callsByName(await mockState(page), "set_webdav_url").length, 0);

      await page.evaluate(`(() => {
        const url = document.querySelector("#webdav-url-input");
        url.value = "https://dav.example.invalid/studio";
        url.dispatchEvent(new Event("input", { bubbles: true }));
        document.querySelector("#webdav-credential-input").value = "fixture-user:fixture-pass";
      })()`);
      await page.click("#webdav-save-url");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "set_webdav_url")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "set_webdav_url").at(-1),
        { url: "https://dav.example.invalid/studio", dry_run: false },
      );
      await page.click("#webdav-save-credential");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "set_webdav_credential")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "set_webdav_credential").at(-1),
        { credential: "fixture-user:fixture-pass", dry_run: false },
      );

      await page.click("#webdav-push");
      await page.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await page.click("#cfm-yes");
      await page.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "sync_webdav")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(page), "sync_webdav").at(-1),
        { direction: "push", dry_run: false },
      );

      const state = await mockState(page);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await page.close();
    }

    const linux = await openApp(browser, server.url, {
      platform: "linux",
      dataOverview: {
        ...defaultDataOverview(),
        icloud: {
          ...defaultDataOverview().icloud,
          available: false,
          key_state: "missing",
          legacy_env_key_present: true,
          import_available: true,
        },
      },
    });
    try {
      await linux.click("#nav-data");
      await linux.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_data_recovery_overview")`,
      );
      assert.equal(await linux.visible("#data-export-icloud"), false);
      assert.equal(await linux.visible("#data-import-icloud"), false);
      assert.equal(await linux.visible("#data-import-legacy-key"), true);
      await linux.click("#data-import-legacy-key");
      await linux.waitFor(`Boolean(document.querySelector("#cfm-yes"))`);
      await linux.click("#cfm-yes");
      await linux.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "import_legacy_backup_key")`,
      );
      assert.deepEqual(
        requestsByName(await mockState(linux), "import_legacy_backup_key").at(-1),
        { confirm: true, dry_run: false },
      );
      await linux.waitFor(
        `document.querySelector("#data-import-legacy-key")?.classList.contains("hidden")`,
      );
      const state = await mockState(linux);
      assertNoLegacyRunCli(state);
      assertTypedCallsValid(state);
    } finally {
      await linux.close();
    }

    const noLegacy = await openApp(browser, server.url, {
      dataOverview: {
        ...defaultDataOverview(),
        icloud: {
          ...defaultDataOverview().icloud,
          key_state: "missing",
          legacy_env_key_present: false,
          import_available: true,
        },
      },
    });
    try {
      await noLegacy.click("#nav-data");
      await noLegacy.waitFor(
        `window.__SMS_UI_MOCK__.getState().calls.some((call) => call.name === "get_data_recovery_overview")`,
      );
      assert.equal(await noLegacy.visible("#data-import-legacy-key"), false);
    } finally {
      await noLegacy.close();
    }
  } finally {
    await server.close();
  }
});
