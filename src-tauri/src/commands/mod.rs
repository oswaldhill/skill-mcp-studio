//! Tauri command handlers.
//!
//! All typed commands accept a single `request: DTO` argument, matching the
//! WebView's `invoke(name, { request })` bridge. Business rules stay in
//! `sms-engine`; these modules only adapt Tauri state, dialogs and return
//! types.

pub mod ai;
pub mod app;
pub mod cleanup;
pub mod clients;
pub mod data;
pub mod dsh;
pub mod git;
pub mod locale;
pub mod market;
pub mod mcp;
pub mod overview;
pub mod rules;
pub mod settings;
pub mod skills;
