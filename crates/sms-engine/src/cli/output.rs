//! Table/CSV/JSON/Markdown output rendering for CLI commands.

use sms_contracts::{AppError, ErrorCode};

use super::args::ParsedArgs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Table,
    Csv,
    Json,
    Markdown,
}

impl OutputFormat {
    pub fn parse(value: Option<&str>) -> Result<Self, AppError> {
        match value.unwrap_or("table") {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "md" => Ok(Self::Markdown),
            other => Err(AppError::new(
                ErrorCode::UnsupportedFormat,
                format!("unsupported format: {other}"),
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Markdown => "md",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatFamily {
    /// Explicit mutating actions support table/json only in v1.0.
    ActionWrite,
    /// Cleanup actions support table/json only.
    Cleanup,
    /// Structured read-only lists support table/json only.
    StructuredList,
    /// Reports and snapshots support table/csv/json/md.
    Report,
}

pub fn parse_requested_format(parsed: &ParsedArgs) -> Result<OutputFormat, AppError> {
    OutputFormat::parse(parsed.get_string("format"))
}

pub fn validate_format(family: FormatFamily, format: OutputFormat) -> Result<(), AppError> {
    let allowed = match family {
        FormatFamily::ActionWrite | FormatFamily::Cleanup | FormatFamily::StructuredList => {
            matches!(format, OutputFormat::Table | OutputFormat::Json)
        }
        FormatFamily::Report => matches!(
            format,
            OutputFormat::Table | OutputFormat::Json | OutputFormat::Csv | OutputFormat::Markdown
        ),
    };
    if allowed {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            format!(
                "unsupported_format: {} is not supported for this action",
                format.as_str()
            ),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl ReportTable {
    pub fn new(
        headers: impl IntoIterator<Item = impl Into<String>>,
        rows: impl IntoIterator<Item = Vec<String>>,
    ) -> Self {
        Self {
            headers: headers.into_iter().map(Into::into).collect(),
            rows: rows.into_iter().collect(),
        }
    }

    pub fn render(&self, format: OutputFormat) -> Result<String, AppError> {
        validate_format(FormatFamily::Report, format)?;
        Ok(match format {
            OutputFormat::Table => self.render_table(),
            OutputFormat::Csv => self.render_csv(),
            OutputFormat::Json => self.render_json()?,
            OutputFormat::Markdown => self.render_markdown(),
        })
    }

    fn render_table(&self) -> String {
        let columns = self.headers.len();
        if columns == 0 {
            return String::new();
        }
        let mut widths: Vec<usize> = self
            .headers
            .iter()
            .map(|header| display_width(header))
            .collect();
        for row in &self.rows {
            for (index, width) in widths.iter_mut().enumerate() {
                let value = row.get(index).map(String::as_str).unwrap_or("");
                *width = (*width).max(display_width(value));
            }
        }
        let mut lines = Vec::with_capacity(self.rows.len() + 2);
        lines.push(
            self.headers
                .iter()
                .enumerate()
                .map(|(index, header)| pad_cell(header, widths[index]))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string(),
        );
        lines.push(
            widths
                .iter()
                .map(|width| "-".repeat(*width))
                .collect::<Vec<_>>()
                .join("  "),
        );
        for row in &self.rows {
            lines.push(
                (0..columns)
                    .map(|index| {
                        pad_cell(
                            row.get(index).map(String::as_str).unwrap_or(""),
                            widths[index],
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("  ")
                    .trim_end()
                    .to_string(),
            );
        }
        lines.join("\n") + "\n"
    }

    fn render_csv(&self) -> String {
        let mut output = String::new();
        output.push_str(
            &self
                .headers
                .iter()
                .map(|field| csv_escape(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        output.push('\n');
        for row in &self.rows {
            output.push_str(
                &(0..self.headers.len())
                    .map(|index| csv_escape(row.get(index).map(String::as_str).unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(","),
            );
            output.push('\n');
        }
        output
    }

    fn render_json(&self) -> Result<String, AppError> {
        let values: Vec<serde_json::Map<String, serde_json::Value>> = self
            .rows
            .iter()
            .map(|row| {
                self.headers
                    .iter()
                    .enumerate()
                    .map(|(index, header)| {
                        (
                            header.clone(),
                            serde_json::Value::String(row.get(index).cloned().unwrap_or_default()),
                        )
                    })
                    .collect()
            })
            .collect();
        serde_json::to_string_pretty(&values)
            .map(|mut text| {
                text.push('\n');
                text
            })
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot render JSON output: {error}"),
                )
            })
    }

    fn render_markdown(&self) -> String {
        let mut output = String::new();
        output.push_str(&format!(
            "| {} |\n",
            self.headers
                .iter()
                .map(|header| markdown_escape(header))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        output.push_str(&format!(
            "| {} |\n",
            self.headers
                .iter()
                .map(|_| "---")
                .collect::<Vec<_>>()
                .join(" | ")
        ));
        for row in &self.rows {
            output.push_str(&format!(
                "| {} |\n",
                (0..self.headers.len())
                    .map(|index| {
                        markdown_escape(row.get(index).map(String::as_str).unwrap_or(""))
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
        }
        output
    }
}

fn display_width(value: &str) -> usize {
    value.chars().count()
}

fn pad_cell(value: &str, width: usize) -> String {
    let length = display_width(value);
    format!("{value}{}", " ".repeat(width.saturating_sub(length)))
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn markdown_escape(value: &str) -> String {
    value
        .replace('|', "\\|")
        .replace('\r', "")
        .replace('\n', "<br>")
}

pub fn render_json_value(value: &serde_json::Value) -> Result<String, AppError> {
    serde_json::to_string_pretty(value)
        .map(|mut text| {
            text.push('\n');
            text
        })
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot render JSON output: {error}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_formats_render_and_escape_correctly() {
        let table = ReportTable::new(["name", "detail"], [vec!["a,b".into(), "x|y".into()]]);
        let csv = table.render(OutputFormat::Csv).unwrap();
        assert!(csv.contains("\"a,b\",x|y"));
        let md = table.render(OutputFormat::Markdown).unwrap();
        assert!(md.contains("x\\|y"));
        let json: serde_json::Value =
            serde_json::from_str(&table.render(OutputFormat::Json).unwrap()).unwrap();
        assert_eq!(json[0]["name"], "a,b");
    }

    #[test]
    fn structured_actions_reject_csv_and_markdown() {
        for family in [
            FormatFamily::ActionWrite,
            FormatFamily::Cleanup,
            FormatFamily::StructuredList,
        ] {
            let error = validate_format(family, OutputFormat::Csv).unwrap_err();
            assert_eq!(error.code, ErrorCode::UnsupportedFormat);
            assert!(validate_format(family, OutputFormat::Json).is_ok());
        }
    }
}
