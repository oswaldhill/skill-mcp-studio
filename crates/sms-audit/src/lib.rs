#![forbid(unsafe_code)]

pub mod changes;
pub mod combined;
pub mod dashboard_states;
pub mod diagnostics;
pub mod diff;
pub mod discovery;
pub mod gui_consistency;
pub mod ignored;
pub mod priority;
pub mod reports;
pub mod snapshot;

pub use changes::{
    compute_changes, compute_changes_from_state, format_change_report, load_previous_state,
    save_current_state, save_current_state_with_unified_dir, state_file_path, ChangeReport,
    ScanChangeState, SummaryChange, ToolStatusChange, TrackedTool,
};
pub use combined::{
    check_agents, format_combined_markdown, format_combined_report, has_group, prefer_url_entry,
    result_ok, result_ok_with_strict, skills_compliant, unmanaged_installed_clients,
    CapabilityGroup, CombinedAuditResult, CombinedCheckInput, CombinedCheckOptions, CombinedProbe,
    CombinedRecord, CombinedSummary, EndpointProfile, MapMcpInspector, McpInspection, McpInspector,
    NoMcpInspector, UnmanagedClient,
};
pub use dashboard_states::{
    all_installed_compliant, classify_flags, classify_record, classify_result, DashboardRecord,
    STATE_GRAY, STATE_GREEN, STATE_RED, STATE_YELLOW,
};
pub use diagnostics::{
    run, run_diagnostics, run_layer_isolated, writability_check, DiagnosticsContext,
    InventorySummary, ModelSpecReport, Writability, CLI_LAYERS, GUI_GROUPS,
};
pub use diff::{
    compare_snapshot, compare_snapshot_with_ignored, generate_snapshot_and_compare,
    get_snapshot_comparison, inspect_last_snapshot, load_last_snapshot, save_last_snapshot,
    SnapshotBaseline, SnapshotBaselineLoad,
};
pub use discovery::{
    client_candidates, effective_tools, filter_ghost_entries, infer_tool_type,
    load_effective_tools, parse_only, registry_effective_tools, scan_for_new_tools,
    select_registry, EffectiveTool, ToolSource,
};
pub use gui_consistency::{
    required_record_fields, verify_snapshot, verify_snapshot_json, REQUIRED_RECORD_FIELDS,
};
pub use ignored::{
    add_ignored, apply_ignore_change, change_fingerprint, filter_snapshot_comparison,
    filter_snapshot_diff, fingerprint_key, list_ignored, load_ignored, parse_fingerprint,
    prune_ignored, remove_ignored, save_ignored, IgnoreChangeOutcome, IgnoredEntry,
};
pub use priority::{
    build_priority_queue, get_priority_queue, priority_candidates, PriorityCache, PriorityCandidate,
};
pub use reports::{
    render_scan_report, report_all_profiles, write_markdown_report, write_report_file,
    write_report_with_paths, write_scan_report, ReportFormat, ReportWriteOutcome, ScanReportData,
    ScanReportRow,
};
pub use snapshot::{
    build_management_snapshot, get_snapshot, ManagementSnapshotBuilder, SnapshotService,
};
