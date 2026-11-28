fn main() {
    // 把窗口调用的自定义命令登记进 app 级 ACL。
    //
    // 为什么需要：Tauri 2 的 IPC 授权按「命令 → 权限」解析。生产态从
    // `tauri://localhost` 加载、走 local 上下文时这些命令默认可见；但开发态
    // （SMS_GUI_DEV）改从 `http://127.0.0.1:<port>` 加载后属于 **remote** 上下文，
    // 命令必须显式出现在 capability 里，否则报：
    //   run_audit not allowed. Plugin not found
    // 声明之后 `tauri-build` 会自动生成 `allow-run_audit` 等权限标识，
    // capabilities/default.json 里的 `remote` 段即可对回环地址放行（issue #26）。
    //
    // 注意：命令名用 snake_case，与 `#[tauri::command]` 函数名一致；
    // tauri-build 会同时生成 `allow-$command` 与 `deny-$command`。
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&[
                "run_audit",
                "run_cli",
                "cancel_cli",
                "read_scan_progress",
                "open_url",
                "home_dir",
                "show_main_window",
            ]),
        ),
    )
    .expect("failed to run tauri-build");
}
