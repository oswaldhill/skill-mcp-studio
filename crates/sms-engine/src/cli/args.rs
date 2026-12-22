//! Schema-driven Clap parser for the 230 v0.60 flags plus 5 v1.0 cleanup flags.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::OnceLock;

use clap::builder::PossibleValuesParser;
use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::Value;

const CLI_FLAGS_JSON: &str = include_str!("../../../../parity/cli_flags.json");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgError {
    pub kind: &'static str,
    pub message: String,
}

impl CliArgError {
    fn parse(message: impl Into<String>) -> Self {
        Self {
            kind: "cli_parse_error",
            message: message.into(),
        }
    }

    fn constraint(message: impl Into<String>) -> Self {
        Self {
            kind: "invalid_argument",
            message: message.into(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        2
    }
}

impl fmt::Display for CliArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliArgError {}

#[derive(Debug, Clone, PartialEq)]
pub enum CliValue {
    Bool(bool),
    Int(i64),
    String(String),
    Strings(Vec<String>),
}

impl CliValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_strings(&self) -> Option<&[String]> {
        match self {
            Self::Strings(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedArgs {
    explicit_dests: BTreeSet<String>,
    explicit_flags: BTreeSet<String>,
    raw: Vec<String>,
    values: BTreeMap<String, CliValue>,
}

impl ParsedArgs {
    pub fn raw(&self) -> &[String] {
        &self.raw
    }

    pub fn wants_help(&self) -> bool {
        self.values
            .get("help")
            .and_then(CliValue::as_bool)
            .unwrap_or(false)
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.explicit_flags.contains(flag)
    }

    pub fn has_dest(&self, dest: &str) -> bool {
        self.values.contains_key(dest)
    }

    pub fn is_explicit(&self, dest: &str) -> bool {
        self.explicit_dests.contains(dest)
    }

    pub fn get(&self, dest: &str) -> Option<&CliValue> {
        self.values.get(dest)
    }

    pub fn get_bool(&self, dest: &str) -> Option<bool> {
        self.values.get(dest).and_then(CliValue::as_bool)
    }

    pub fn get_string(&self, dest: &str) -> Option<&str> {
        self.values.get(dest).and_then(CliValue::as_str)
    }

    pub fn get_i64(&self, dest: &str) -> Option<i64> {
        self.values.get(dest).and_then(CliValue::as_i64)
    }

    pub fn get_many(&self, dest: &str) -> Option<&[String]> {
        self.values.get(dest).and_then(CliValue::as_strings)
    }

    pub fn dry_run(&self) -> bool {
        self.get_bool("dry_run").unwrap_or(false)
    }

    pub fn values(&self) -> &BTreeMap<String, CliValue> {
        &self.values
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagKind {
    Store,
    StoreTrue,
    Append,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    None,
    Str,
    Int,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nargs {
    None,
    Zero,
    Fixed(usize),
    Plus,
    Star,
}

#[derive(Debug, Clone)]
struct FlagDef {
    action: FlagKind,
    choices: &'static [&'static str],
    default: Option<&'static str>,
    dest: &'static str,
    help: &'static str,
    name: &'static str,
    nargs: Nargs,
    value_kind: ValueKind,
}

fn leak(text: impl Into<String>) -> &'static str {
    Box::leak(text.into().into_boxed_str())
}

fn json_option_to_default(value: Option<&Value>) -> Option<&'static str> {
    match value {
        Some(Value::String(text)) => Some(leak(text.clone())),
        Some(Value::Number(number)) => Some(leak(number.to_string())),
        Some(Value::Bool(flag)) => Some(if *flag { "true" } else { "false" }),
        _ => None,
    }
}

fn static_flags() -> &'static [FlagDef] {
    static FLAGS: OnceLock<Vec<FlagDef>> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let root: Value = serde_json::from_str(CLI_FLAGS_JSON).expect("embedded cli_flags.json");
        let overrides = root
            .get("v1_default_overrides")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut flags = Vec::new();
        for item in root
            .get("flags")
            .and_then(Value::as_array)
            .expect("flags array")
        {
            let name = leak(item["name"].as_str().expect("flag name"));
            let dest = leak(item["dest"].as_str().expect("flag dest"));
            let help = leak(item["help"].as_str().unwrap_or(""));
            let action = match item["action"].as_str().unwrap_or("store") {
                "store_true" => FlagKind::StoreTrue,
                "append" => FlagKind::Append,
                _ => FlagKind::Store,
            };
            let value_kind = match item["value_type"].as_str() {
                Some("int") => ValueKind::Int,
                Some("str") => ValueKind::Str,
                _ => ValueKind::None,
            };
            let nargs = match &item["nargs"] {
                Value::Number(number) => match number.as_u64().unwrap_or(0) {
                    0 => Nargs::Zero,
                    value => Nargs::Fixed(value as usize),
                },
                Value::String(text) if text == "+" => Nargs::Plus,
                Value::String(text) if text == "*" => Nargs::Star,
                _ if action == FlagKind::StoreTrue => Nargs::Zero,
                _ => Nargs::None,
            };
            let choices: &'static [&'static str] = match item["choices"].as_array() {
                Some(values) => {
                    let leaked: Vec<&'static str> =
                        values.iter().filter_map(Value::as_str).map(leak).collect();
                    Box::leak(leaked.into_boxed_slice())
                }
                None => &[],
            };
            let default = overrides
                .get(name)
                .map(Some)
                .unwrap_or_else(|| item.get("default"))
                .and_then(|value| json_option_to_default(Some(value)));
            flags.push(FlagDef {
                action,
                choices,
                default,
                dest,
                help,
                name,
                nargs,
                value_kind,
            });
        }
        flags.extend([
            FlagDef {
                action: FlagKind::StoreTrue,
                choices: &[],
                default: None,
                dest: "skill_cleanup_preview",
                help: "预览未使用技能清理候选；不写文件",
                name: "--skill-cleanup-preview",
                nargs: Nargs::Zero,
                value_kind: ValueKind::None,
            },
            FlagDef {
                action: FlagKind::StoreTrue,
                choices: &[],
                default: None,
                dest: "skill_cleanup_apply",
                help: "执行未使用技能清理（写操作，支持 --dry-run）",
                name: "--skill-cleanup-apply",
                nargs: Nargs::Zero,
                value_kind: ValueKind::None,
            },
            FlagDef {
                action: FlagKind::Store,
                choices: &[],
                default: None,
                dest: "cleanup_skills",
                help: "配合 --skill-cleanup-apply 指定要关闭的技能名 CSV",
                name: "--cleanup-skills",
                nargs: Nargs::None,
                value_kind: ValueKind::Str,
            },
            FlagDef {
                action: FlagKind::Store,
                choices: &["never", "7", "14", "30", "90"],
                default: Some("14"),
                dest: "cleanup_filter",
                help: "清理候选的时间阈值：never/7/14/30/90（默认 14）",
                name: "--cleanup-filter",
                nargs: Nargs::None,
                value_kind: ValueKind::Str,
            },
            FlagDef {
                action: FlagKind::Store,
                choices: &["dismiss", "restore"],
                default: None,
                dest: "skill_cleanup_snooze",
                help: "关闭或恢复清理提醒条：dismiss|restore（写操作，支持 --dry-run）",
                name: "--skill-cleanup-snooze",
                nargs: Nargs::None,
                value_kind: ValueKind::Str,
            },
        ]);
        flags
    })
}

pub fn registered_flag_count() -> usize {
    static_flags().len()
}

fn build_command() -> Command {
    let mut command = Command::new("skill-mcp-studio-cli")
        .about("Skill MCP Studio CLI")
        .disable_help_flag(true)
        .disable_version_flag(true)
        .infer_long_args(false)
        .subcommand_required(false)
        .arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::SetTrue)
                .help("显示完整帮助"),
        );
    for flag in static_flags() {
        let long = flag.name.strip_prefix("--").unwrap_or(flag.name);
        let mut arg = Arg::new(flag.dest)
            .long(leak(long.to_string()))
            .help(flag.help);
        arg = match flag.action {
            FlagKind::StoreTrue => arg.action(ArgAction::SetTrue),
            FlagKind::Append => arg.action(ArgAction::Append).num_args(1),
            FlagKind::Store => {
                let args = match flag.nargs {
                    Nargs::None => clap::builder::ValueRange::new(1..=1),
                    Nargs::Zero => clap::builder::ValueRange::new(0..=0),
                    Nargs::Fixed(count) => clap::builder::ValueRange::new(count..=count),
                    Nargs::Plus => clap::builder::ValueRange::new(1..),
                    Nargs::Star => clap::builder::ValueRange::new(0..),
                };
                arg.action(ArgAction::Set).num_args(args)
            }
        };
        if flag.value_kind == ValueKind::Int {
            arg = arg.value_parser(clap::value_parser!(i64));
        } else if !flag.choices.is_empty() {
            arg = arg.value_parser(PossibleValuesParser::new(flag.choices));
        }
        if let Some(default) = flag.default {
            if flag.action != FlagKind::StoreTrue {
                arg = arg.default_value(leak(default.to_string()));
            }
        }
        command = command.arg(arg);
    }
    command
}

pub fn help_text() -> String {
    let mut command = build_command();
    command.render_long_help().to_string()
}

fn collect_args(matches: &ArgMatches) -> ParsedArgs {
    let mut args = ParsedArgs {
        explicit_dests: BTreeSet::new(),
        explicit_flags: BTreeSet::new(),
        raw: Vec::new(),
        values: BTreeMap::new(),
    };
    for flag in static_flags() {
        let explicit = matches.value_source(flag.dest) == Some(ValueSource::CommandLine);
        if explicit {
            args.explicit_dests.insert(flag.dest.to_string());
            args.explicit_flags.insert(flag.name.to_string());
        }
        match flag.action {
            FlagKind::StoreTrue => {
                args.values.insert(
                    flag.dest.to_string(),
                    CliValue::Bool(matches.get_flag(flag.dest)),
                );
            }
            FlagKind::Append => {
                let values = matches
                    .get_many::<String>(flag.dest)
                    .map(|iter| iter.cloned().collect::<Vec<_>>())
                    .unwrap_or_default();
                if explicit || !values.is_empty() {
                    args.values
                        .insert(flag.dest.to_string(), CliValue::Strings(values));
                }
            }
            FlagKind::Store => match flag.value_kind {
                ValueKind::Int => {
                    if let Some(value) = matches.get_one::<i64>(flag.dest) {
                        args.values
                            .insert(flag.dest.to_string(), CliValue::Int(*value));
                    }
                }
                _ => {
                    let many = matches.get_many::<String>(flag.dest);
                    let values: Vec<String> =
                        many.map(|iter| iter.cloned().collect()).unwrap_or_default();
                    if matches!(
                        flag.nargs,
                        Nargs::Fixed(n) if n > 1
                    ) || matches!(flag.nargs, Nargs::Plus | Nargs::Star)
                    {
                        if explicit || !values.is_empty() {
                            args.values
                                .insert(flag.dest.to_string(), CliValue::Strings(values));
                        }
                    } else if let Some(value) = values.first() {
                        args.values
                            .insert(flag.dest.to_string(), CliValue::String(value.clone()));
                    }
                }
            },
        }
    }
    args
}

/// Parse without applying cross-flag constraints. Used by the complete flag
/// inventory test and by callers that validate incrementally.
pub fn parse_args_raw(args: &[String]) -> Result<ParsedArgs, CliArgError> {
    let command = build_command();
    let argv = std::iter::once("skill-mcp-studio-cli".to_string()).chain(args.iter().cloned());
    let matches = command
        .try_get_matches_from(argv)
        .map_err(|error| CliArgError::parse(error.to_string()))?;
    let mut parsed = collect_args(&matches);
    parsed.raw = args.to_vec();
    Ok(parsed)
}

/// Parse and enforce all v0.60/v1.0 contextual constraints.
pub fn parse_args(args: &[String]) -> Result<ParsedArgs, CliArgError> {
    let parsed = parse_args_raw(args)?;
    validate_constraints(&parsed)?;
    Ok(parsed)
}

fn require_mutually_exclusive(
    parsed: &ParsedArgs,
    present: &[&str],
    label: &str,
) -> Result<(), CliArgError> {
    let hits: Vec<_> = present
        .iter()
        .filter(|flag| parsed.has_flag(flag))
        .collect();
    if hits.len() > 1 {
        return Err(CliArgError::constraint(format!(
            "{label} 冲突: {}",
            hits.iter()
                .map(|flag| flag.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    Ok(())
}

fn endpoint_modes(parsed: &ParsedArgs) -> Vec<&str> {
    let mut modes = Vec::new();
    for mode in ["env", "keychain", "file"] {
        if parsed.has_flag("--endpoint-auth-mode")
            && parsed.get_string("endpoint_auth_mode") == Some(mode)
        {
            modes.push(mode);
        }
    }
    modes
}

fn validate_constraints(parsed: &ParsedArgs) -> Result<(), CliArgError> {
    if parsed.wants_help() {
        return Ok(());
    }
    require_mutually_exclusive(
        parsed,
        &["--enable-skill", "--disable-skill", "--migrate-skill-links"],
        "技能启停/迁移",
    )?;
    require_mutually_exclusive(parsed, &["--all-profiles", "--profile"], "profile 范围")?;
    require_mutually_exclusive(
        parsed,
        &["--market-install", "--market-upgrade"],
        "市场安装/升级",
    )?;
    require_mutually_exclusive(
        parsed,
        &[
            "--skill-cleanup-preview",
            "--skill-cleanup-apply",
            "--skill-cleanup-snooze",
        ],
        "技能清理动作",
    )?;

    if parsed.has_flag("--add-endpoint") || parsed.has_flag("--update-endpoint") {
        let modes = endpoint_modes(parsed);
        let token = parsed.has_flag("--endpoint-auth-token");
        if token && !modes.is_empty() {
            return Err(CliArgError::constraint(
                "--endpoint-auth-token 与引用型 --endpoint-auth-mode 不能混用",
            ));
        }
    }
    if parsed.has_flag("--set-auth-secret") {
        let mode = parsed.get_string("endpoint_auth_mode");
        if !parsed.has_flag("--endpoint-auth-token") || !matches!(mode, Some("keychain" | "file")) {
            return Err(CliArgError::constraint(
                "--set-auth-secret 必须同时提供 --endpoint-auth-token 与 --endpoint-auth-mode=keychain|file",
            ));
        }
    }
    if parsed.has_flag("--write-rules") {
        let count = usize::from(parsed.has_flag("--rules-file"))
            + usize::from(parsed.has_flag("--rules-content"));
        if count != 1 {
            return Err(CliArgError::constraint(
                "--write-rules 必须且只能提供 --rules-file 或 --rules-content 之一",
            ));
        }
    }
    if parsed.has_flag("--cleanup-skills") && !parsed.has_flag("--skill-cleanup-apply") {
        return Err(CliArgError::constraint(
            "--cleanup-skills 只能配合 --skill-cleanup-apply 使用",
        ));
    }
    if parsed.has_flag("--cleanup-filter")
        && !parsed.has_flag("--skill-cleanup-preview")
        && !parsed.has_flag("--skill-cleanup-apply")
    {
        return Err(CliArgError::constraint(
            "--cleanup-filter 只能配合 --skill-cleanup-preview 或 --skill-cleanup-apply 使用",
        ));
    }
    if parsed.has_flag("--usage-since")
        && (parsed.has_flag("--skill-cleanup-preview")
            || parsed.has_flag("--skill-cleanup-apply")
            || parsed.has_flag("--skill-cleanup-snooze"))
    {
        return Err(CliArgError::constraint(
            "--usage-since 不能与技能清理动作混用",
        ));
    }
    Ok(())
}

pub fn dest_for_flag(flag: &str) -> Option<&'static str> {
    static_flags()
        .iter()
        .find(|item| item.name == flag)
        .map(|item| item.dest)
}

pub fn all_flag_names() -> Vec<&'static str> {
    static_flags().iter().map(|item| item.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_235_flags() {
        assert_eq!(registered_flag_count(), 235);
        let names: BTreeSet<_> = all_flag_names().into_iter().collect();
        assert_eq!(names.len(), 235);
        assert!(names.contains("--skill-cleanup-preview"));
        assert!(names.contains("--keep"));
    }
}
