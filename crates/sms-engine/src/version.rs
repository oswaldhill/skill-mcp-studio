//! Compile-time application version metadata.
//!
//! `version.json` is the single source of truth for the application and CLI.
//! Runtime lookups never inspect the current working directory or invoke Git.

use sms_contracts::AppInfo;

const VERSION_JSON: &str = include_str!("../../../version.json");
const FALLBACK_VERSION: &str = "0.0.0";

#[derive(Debug, serde::Deserialize)]
struct RawVersion {
    version: Option<serde_json::Value>,
    build: Option<serde_json::Value>,
}

fn parse_build(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::Number(number)) => number
            .as_u64()
            .or_else(|| number.as_i64().and_then(|v| u64::try_from(v).ok()))
            .unwrap_or(0),
        Some(serde_json::Value::String(text)) => text.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

/// Parse an embedded version document using the v0.60-compatible five fields.
pub fn parse(content: &str) -> AppInfo {
    let raw = serde_json::from_str::<RawVersion>(content).unwrap_or(RawVersion {
        version: None,
        build: None,
    });
    let version = raw
        .version
        .as_ref()
        .map(|value| match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .unwrap_or_else(|| FALLBACK_VERSION.to_string());
    let build = parse_build(raw.build.as_ref());
    let semver_ok = version.split('.').count() == 3
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|ch| ch.is_ascii_digit()));
    let full = if semver_ok {
        format!("v{version} (build {build})")
    } else {
        format!("{version} (build {build})")
    };
    AppInfo {
        build,
        build_number: build,
        full,
        semver_ok,
        version,
    }
}

/// Return the version compiled into the current binary.
pub fn current() -> AppInfo {
    parse(VERSION_JSON)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_version_has_all_five_fields() {
        let info = current();
        assert!(info.semver_ok);
        assert_eq!(info.build, info.build_number);
        assert_eq!(
            info.full,
            format!("v{} (build {})", info.version, info.build)
        );
    }

    #[test]
    fn invalid_semver_is_flagged_and_preserved() {
        let info = parse(r#"{"version":"1.2","build":9}"#);
        assert!(!info.semver_ok);
        assert_eq!(info.version, "1.2");
        assert_eq!(info.build, 9);
        assert_eq!(info.full, "1.2 (build 9)");
    }
}
