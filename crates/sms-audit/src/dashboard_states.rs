use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::combined::{CombinedAuditResult, CombinedRecord};

pub const STATE_GREEN: &str = "green";
pub const STATE_YELLOW: &str = "yellow";
pub const STATE_RED: &str = "red";
pub const STATE_GRAY: &str = "gray";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DashboardRecord {
    pub name: String,
    pub installed: bool,
    pub skills_compliant: bool,
    pub mcp_configured: bool,
    pub legacy_channels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DashboardClassification {
    pub records: BTreeMap<String, String>,
    pub unmanaged: Vec<String>,
}

impl From<&CombinedRecord> for DashboardRecord {
    fn from(record: &CombinedRecord) -> Self {
        Self {
            name: record.name.clone(),
            installed: record.installed,
            skills_compliant: record.skills_compliant,
            mcp_configured: record.mcp_configured,
            legacy_channels: record.legacy_channels.clone(),
        }
    }
}

pub fn classify_flags(
    installed: bool,
    skills_compliant: bool,
    mcp_configured: bool,
    legacy_channels: &[String],
) -> &'static str {
    if !installed {
        return STATE_GRAY;
    }
    if !skills_compliant || !mcp_configured {
        return STATE_RED;
    }
    if legacy_channels.is_empty() {
        STATE_GREEN
    } else {
        STATE_YELLOW
    }
}

pub fn classify_record(record: &DashboardRecord) -> &'static str {
    classify_flags(
        record.installed,
        record.skills_compliant,
        record.mcp_configured,
        &record.legacy_channels,
    )
}

pub fn classify_result(result: &CombinedAuditResult) -> DashboardClassification {
    let records = result
        .records
        .iter()
        .map(|record| {
            let dashboard = DashboardRecord::from(record);
            (record.name.clone(), classify_record(&dashboard).to_string())
        })
        .collect();
    let unmanaged = result
        .unmanaged
        .iter()
        .map(|item| item.name.clone())
        .collect();
    DashboardClassification { records, unmanaged }
}

pub fn all_installed_compliant(result: &CombinedAuditResult) -> bool {
    if !result.unmanaged.is_empty() {
        return false;
    }
    result
        .records
        .iter()
        .filter(|record| record.installed)
        .all(|record| {
            let dashboard = DashboardRecord::from(record);
            classify_record(&dashboard) == STATE_GREEN
        })
}
