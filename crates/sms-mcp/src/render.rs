//! Source-preserving MCP configuration renderers.
//!
//! Existing files are edited at the narrowest possible byte spans. Unrelated
//! comments, anchors, `!!js` tags, scalar quoting, trailing blank lines, CRLF,
//! multibyte text and `//` inside JSON strings remain byte-identical.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::{Map, Value};
use sms_config::codec_jsonc::remove_object_members;
use sms_config::codec_toml::{parse_reasonix_json, parse_reasonix_toml, parse_toml_to_json};
use sms_config::config_store::validate_config_text;
use sms_config::yaml_doc::{parse_yaml_tolerant, validate_yaml, YamlSpanDocument};
use sms_contracts::{AppError, ErrorCode};
use toml_edit::{
    Array as TomlArray, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike,
    Value as TomlValue,
};

use crate::credentials::{derive_env_name, AuthFields, AuthMode};
pub use crate::credentials::{env_var_for, resolve_auth_fields};
use crate::{config_error, invalid_argument, sanitize_arguments, sanitize_command, sanitize_url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Jsonc,
    Yaml,
    Toml,
    Reasonix,
    ReasonixToml,
    CordisYaml,
}

impl ConfigFormat {
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "jsonc" => Ok(Self::Jsonc),
            "yaml" | "yml" => Ok(Self::Yaml),
            "toml" => Ok(Self::Toml),
            "reasonix" | "reasonix_json" | "reasonix-json" => Ok(Self::Reasonix),
            "reasonix_toml" | "reasonix-toml" => Ok(Self::ReasonixToml),
            "cordis_yaml" | "cordis-yaml" | "cordis" => Ok(Self::CordisYaml),
            other => Err(AppError::new(
                ErrorCode::UnsupportedFormat,
                format!("unsupported configuration format: {other}"),
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Jsonc => "jsonc",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
            Self::Reasonix => "reasonix",
            Self::ReasonixToml => "reasonix_toml",
            Self::CordisYaml => "cordis_yaml",
        }
    }

    pub const fn is_json_like(self) -> bool {
        matches!(self, Self::Json | Self::Jsonc)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpEntryConflict(pub String);

impl fmt::Display for McpEntryConflict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for McpEntryConflict {}

#[derive(Debug, Clone)]
pub enum RenderError {
    Conflict(String),
    Unsupported(String),
    Invalid(String),
    App(AppError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(message) | Self::Unsupported(message) | Self::Invalid(message) => {
                formatter.write_str(message)
            }
            Self::App(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<AppError> for RenderError {
    fn from(error: AppError) -> Self {
        Self::App(error)
    }
}

impl From<RenderError> for AppError {
    fn from(error: RenderError) -> Self {
        match error {
            RenderError::Conflict(message) => AppError::new(ErrorCode::BlockedPolicy, message),
            RenderError::Unsupported(message) => {
                AppError::new(ErrorCode::UnsupportedFormat, message)
            }
            RenderError::Invalid(message) => config_error(message),
            RenderError::App(error) => error,
        }
    }
}

#[derive(Clone)]
pub struct EntrySpec {
    pub name: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub transport: String,
    pub entry_type: Option<String>,
    pub key_path: Vec<String>,
    pub auth: AuthFields,
    pub derived_env_var: String,
    pub root_env_style: Option<String>,
}

impl fmt::Debug for EntrySpec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EntrySpec")
            .field("name", &self.name)
            .field("url", &self.url.as_deref().map(sanitize_url))
            .field("command", &self.command.as_deref().map(sanitize_command))
            .field("args", &sanitize_arguments(&self.args))
            .field("transport", &self.transport)
            .field("entry_type", &self.entry_type)
            .field("key_path", &self.key_path)
            .field("auth", &self.auth)
            .field("derived_env_var", &self.derived_env_var)
            .field("root_env_style", &self.root_env_style)
            .finish()
    }
}

impl EntrySpec {
    pub fn http(name: impl Into<String>, url: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            derived_env_var: crate::credentials::derive_env_name_for_name(&name),
            name,
            url: Some(url.into()),
            command: None,
            args: Vec::new(),
            transport: "streamable-http".to_string(),
            entry_type: None,
            key_path: vec!["mcpServers".to_string()],
            auth: AuthFields {
                mode: "token".to_string(),
                token: String::new(),
                env_var: String::new(),
                keychain_service: String::new(),
                file_path: String::new(),
                template_var: String::new(),
                evaluated_token: String::new(),
            },
            root_env_style: None,
        }
    }

    pub fn stdio<I, S>(name: impl Into<String>, command: impl Into<String>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let name = name.into();
        Self {
            derived_env_var: crate::credentials::derive_env_name_for_name(&name),
            name,
            url: None,
            command: Some(command.into()),
            args: args.into_iter().map(Into::into).collect(),
            transport: "stdio".to_string(),
            entry_type: None,
            key_path: vec!["mcpServers".to_string()],
            auth: AuthFields {
                mode: "token".to_string(),
                token: String::new(),
                env_var: String::new(),
                keychain_service: String::new(),
                file_path: String::new(),
                template_var: String::new(),
                evaluated_token: String::new(),
            },
            root_env_style: None,
        }
    }

    pub fn from_profile(key: &str, profile: &Value) -> Self {
        let name = profile
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(key)
            .to_string();
        let args = profile
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let transport = profile
            .get("transport")
            .and_then(Value::as_str)
            .unwrap_or("streamable-http")
            .to_string();
        let mut auth = resolve_auth_fields(profile);
        let derived_env_var = derive_env_name(profile);
        auth.template_var = derived_env_var.clone();
        Self {
            name,
            url: profile
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string),
            command: profile
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string),
            args,
            transport,
            entry_type: None,
            key_path: vec!["mcpServers".to_string()],
            auth,
            derived_env_var,
            root_env_style: None,
        }
    }
}

fn entry_is_stdio(spec: &EntrySpec) -> bool {
    spec.transport.eq_ignore_ascii_case("stdio") || (spec.url.is_none() && spec.command.is_some())
}

fn required_url(spec: &EntrySpec) -> Result<&str, RenderError> {
    spec.url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RenderError::Invalid(format!("endpoint {:?} has no URL", spec.name)))
}

fn required_command(spec: &EntrySpec) -> Result<&str, RenderError> {
    spec.command
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            RenderError::Invalid(format!("endpoint {:?} has no stdio command", spec.name))
        })
}

fn auth_mode(spec: &EntrySpec) -> Result<AuthMode, RenderError> {
    AuthMode::parse_strict(&spec.auth.mode).map_err(RenderError::from)
}

fn auth_reference_error(spec: &EntrySpec) -> Option<String> {
    let mode = auth_mode(spec).ok()?;
    match mode {
        AuthMode::Token => None,
        AuthMode::Env if spec.auth.env_var.trim().is_empty() => {
            Some("auth_mode=env requires auth_token_env".to_string())
        }
        AuthMode::Keychain if spec.auth.keychain_service.trim().is_empty() => {
            Some("auth_mode=keychain requires auth_keychain".to_string())
        }
        AuthMode::File if spec.auth.file_path.trim().is_empty() => {
            Some("auth_mode=file requires auth_file".to_string())
        }
        _ => None,
    }
}

fn auth_header_value(spec: &EntrySpec) -> Result<Option<String>, RenderError> {
    if let Some(message) = auth_reference_error(spec) {
        return Err(RenderError::Unsupported(message));
    }
    match auth_mode(spec)? {
        AuthMode::Token => {
            let token = spec.auth.token.trim();
            Ok((!token.is_empty()).then(|| format!("Bearer {token}")))
        }
        AuthMode::Env => Ok(Some(format!(
            "Bearer ${{env:{}}}",
            spec.auth.env_var.trim()
        ))),
        AuthMode::Keychain | AuthMode::File => {
            let var = env_var_for(&spec.auth, &spec.derived_env_var);
            if var.is_empty() {
                return Err(RenderError::Unsupported(
                    "reference auth mode has no valid environment variable name".to_string(),
                ));
            }
            Ok(Some(format!("Bearer ${{env.{var}}}")))
        }
    }
}

fn root_env_value(spec: &EntrySpec, format: ConfigFormat) -> Option<(String, String)> {
    let mode = auth_mode(spec).ok()?;
    if mode == AuthMode::Token {
        return None;
    }
    let style = spec.root_env_style.as_deref()?.trim();
    if !matches!(style, "env" | "process_envs") {
        return None;
    }
    if !matches!(
        format,
        ConfigFormat::Json | ConfigFormat::Jsonc | ConfigFormat::Yaml
    ) {
        return None;
    }
    if auth_reference_error(spec).is_some() {
        return None;
    }
    let var = env_var_for(&spec.auth, "");
    let token = spec.auth.evaluated_token.trim();
    if var.is_empty() || token.is_empty() {
        return None;
    }
    Some((style.to_string(), var))
}

/// Whether the client can resolve the credential reference written for this
/// format. Placeholder-only configurations must never be reported as usable.
pub fn reference_is_evaluated(
    format: &str,
    mode: &str,
    root_env_style: &str,
    auth: Option<&AuthFields>,
) -> bool {
    if mode == "token" {
        return true;
    }
    let Some(auth) = auth else {
        return false;
    };
    if matches!(format, "toml") {
        return !env_var_for(auth, "").is_empty();
    }
    matches!(root_env_style, "env" | "process_envs") && !env_var_for(auth, "").is_empty()
}

fn entry_json(spec: &EntrySpec) -> Result<Value, RenderError> {
    let mut object = Map::new();
    if let Some(entry_type) = spec
        .entry_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        object.insert("type".to_string(), Value::String(entry_type.to_string()));
    }
    if entry_is_stdio(spec) {
        object.insert(
            "command".to_string(),
            Value::String(required_command(spec)?.to_string()),
        );
        if !spec.args.is_empty() {
            object.insert(
                "args".to_string(),
                Value::Array(spec.args.iter().cloned().map(Value::String).collect()),
            );
        }
    } else {
        object.insert(
            "url".to_string(),
            Value::String(required_url(spec)?.to_string()),
        );
        if let Some(header) = auth_header_value(spec)? {
            let mut headers = Map::new();
            headers.insert("Authorization".to_string(), Value::String(header));
            object.insert("headers".to_string(), Value::Object(headers));
        }
    }
    Ok(Value::Object(object))
}

fn entry_conflict(existing: Option<&Value>, spec: &EntrySpec) -> Option<String> {
    let object = existing?.as_object()?;
    if !entry_is_stdio(spec) && (object.contains_key("command") || object.contains_key("args")) {
        return Some(format!(
            "`{}` is occupied by a stdio entry; remove it before writing an HTTP endpoint",
            spec.name
        ));
    }
    if entry_is_stdio(spec) && object.contains_key("url") {
        return Some(format!(
            "`{}` is occupied by an HTTP entry; remove it before writing a stdio endpoint",
            spec.name
        ));
    }
    None
}

fn spec_entry_type(spec: &EntrySpec) -> Option<&str> {
    spec.entry_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn entry_header_authorization(entry: &Value) -> Option<&str> {
    entry
        .get("headers")
        .and_then(Value::as_object)
        .and_then(|headers| headers.get("Authorization"))
        .and_then(Value::as_str)
}

pub fn detect_eol(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn prepend_preserved_whitespace(original: &str, rendered: String, eol: &str) -> String {
    if original.is_empty() {
        return rendered;
    }
    let separator = if original.ends_with('\n') || original.ends_with('\r') {
        ""
    } else {
        eol
    };
    format!("{original}{separator}{rendered}")
}

fn replace_range(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let mut output = String::with_capacity(text.len() + replacement.len());
    output.push_str(&text[..start]);
    output.push_str(replacement);
    output.push_str(&text[end..]);
    output
}

fn insert_at(text: &str, at: usize, insertion: &str) -> String {
    replace_range(text, at, at, insertion)
}

fn line_start(text: &str, position: usize) -> usize {
    text[..position].rfind('\n').map_or(0, |index| index + 1)
}

fn line_indent(text: &str, position: usize) -> String {
    let start = line_start(text, position);
    text[start..position]
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect()
}

fn apply_edits(text: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    edits.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    let mut output = text.to_string();
    let mut last_start = usize::MAX;
    for (start, end, replacement) in edits {
        if end > last_start {
            continue;
        }
        output.replace_range(start..end, &replacement);
        last_start = start;
    }
    output
}

// ---------------------------------------------------------------------------
// JSON / JSONC
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum JsonSpanNode {
    Object {
        open: usize,
        close: usize,
        members: Vec<JsonSpanMember>,
    },
    Array {
        open: usize,
        close: usize,
        elements: Vec<JsonSpanElement>,
    },
    Scalar,
}

#[derive(Debug, Clone)]
struct JsonSpanMember {
    key: String,
    key_start: usize,
    value_start: usize,
    value_end: usize,
    comma: Option<usize>,
    value: JsonSpanNode,
}

#[derive(Debug, Clone)]
struct JsonSpanElement {
    value_start: usize,
    value_end: usize,
    comma: Option<usize>,
}

struct JsonSourceParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
    allow_comments: bool,
}

impl<'a> JsonSourceParser<'a> {
    fn new(text: &'a str, allow_comments: bool) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            position: 0,
            allow_comments,
        }
    }

    fn parse_document(&mut self) -> Result<JsonSpanNode, AppError> {
        self.skip_trivia();
        let node = self.parse_value()?;
        self.skip_trivia();
        if self.position != self.bytes.len() {
            return Err(config_error("unexpected content after JSON document"));
        }
        Ok(node)
    }

    fn parse_value(&mut self) -> Result<JsonSpanNode, AppError> {
        self.skip_trivia();
        let Some(byte) = self.bytes.get(self.position).copied() else {
            return Err(config_error("unexpected end of JSON input"));
        };
        match byte {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => {
                self.parse_string()?;
                Ok(JsonSpanNode::Scalar)
            }
            b't' => {
                self.expect_literal("true")?;
                Ok(JsonSpanNode::Scalar)
            }
            b'f' => {
                self.expect_literal("false")?;
                Ok(JsonSpanNode::Scalar)
            }
            b'n' => {
                self.expect_literal("null")?;
                Ok(JsonSpanNode::Scalar)
            }
            b'-' | b'0'..=b'9' => {
                self.parse_number()?;
                Ok(JsonSpanNode::Scalar)
            }
            _ => Err(config_error("invalid JSON token")),
        }
    }

    fn parse_object(&mut self) -> Result<JsonSpanNode, AppError> {
        let open = self.position;
        self.position += 1;
        self.skip_trivia();
        let mut members = Vec::new();
        if self.bytes.get(self.position) == Some(&b'}') {
            let close = self.position;
            self.position += 1;
            return Ok(JsonSpanNode::Object {
                open,
                close,
                members,
            });
        }
        loop {
            self.skip_trivia();
            if self.bytes.get(self.position) != Some(&b'"') {
                return Err(config_error("JSON object keys must be strings"));
            }
            let key_start = self.position;
            let key = self.parse_string()?;
            self.skip_trivia();
            if self.bytes.get(self.position) != Some(&b':') {
                return Err(config_error("JSON object member is missing a colon"));
            }
            self.position += 1;
            self.skip_trivia();
            let value_start = self.position;
            let value = self.parse_value()?;
            let value_end = self.position;
            self.skip_trivia();
            let mut comma = None;
            if self.bytes.get(self.position) == Some(&b',') {
                comma = Some(self.position);
                self.position += 1;
            }
            members.push(JsonSpanMember {
                key,
                key_start,
                value_start,
                value_end,
                comma,
                value,
            });
            self.skip_trivia();
            if self.bytes.get(self.position) == Some(&b'}') {
                let close = self.position;
                self.position += 1;
                return Ok(JsonSpanNode::Object {
                    open,
                    close,
                    members,
                });
            }
            if comma.is_none() {
                return Err(config_error("JSON object member is missing a comma"));
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonSpanNode, AppError> {
        let open = self.position;
        self.position += 1;
        self.skip_trivia();
        let mut elements = Vec::new();
        if self.bytes.get(self.position) == Some(&b']') {
            let close = self.position;
            self.position += 1;
            return Ok(JsonSpanNode::Array {
                open,
                close,
                elements,
            });
        }
        loop {
            self.skip_trivia();
            let value_start = self.position;
            let _ = self.parse_value()?;
            let value_end = self.position;
            self.skip_trivia();
            let mut comma = None;
            if self.bytes.get(self.position) == Some(&b',') {
                comma = Some(self.position);
                self.position += 1;
            }
            elements.push(JsonSpanElement {
                value_start,
                value_end,
                comma,
            });
            self.skip_trivia();
            if self.bytes.get(self.position) == Some(&b']') {
                let close = self.position;
                self.position += 1;
                return Ok(JsonSpanNode::Array {
                    open,
                    close,
                    elements,
                });
            }
            if comma.is_none() {
                return Err(config_error("JSON array element is missing a comma"));
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, AppError> {
        let start = self.position;
        self.position += 1;
        let mut escaped = false;
        while self.position < self.bytes.len() {
            let byte = self.bytes[self.position];
            if byte == b'\n' || byte == b'\r' {
                return Err(config_error("unterminated JSON string"));
            }
            if escaped {
                escaped = false;
                self.position += 1;
                continue;
            }
            if byte == b'\\' {
                escaped = true;
                self.position += 1;
                continue;
            }
            if byte == b'"' {
                self.position += 1;
                let raw = &self.text[start..self.position];
                return serde_json::from_str::<String>(raw)
                    .map_err(|_| config_error("invalid JSON string"));
            }
            self.position += 1;
        }
        Err(config_error("unterminated JSON string"))
    }

    fn parse_number(&mut self) -> Result<(), AppError> {
        let start = self.position;
        while self.position < self.bytes.len() {
            let byte = self.bytes[self.position];
            if matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                self.position += 1;
            } else {
                break;
            }
        }
        let raw = &self.text[start..self.position];
        serde_json::from_str::<Value>(raw).map_err(|_| config_error("invalid JSON number"))?;
        Ok(())
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), AppError> {
        if self.text[self.position..].starts_with(literal) {
            self.position += literal.len();
            Ok(())
        } else {
            Err(config_error("invalid JSON literal"))
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            while self.position < self.bytes.len()
                && matches!(self.bytes[self.position], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.position += 1;
            }
            if !self.allow_comments {
                break;
            }
            if self.bytes.get(self.position) == Some(&b'/')
                && self.bytes.get(self.position + 1) == Some(&b'/')
            {
                self.position += 2;
                while self.position < self.bytes.len()
                    && self.bytes[self.position] != b'\n'
                    && self.bytes[self.position] != b'\r'
                {
                    self.position += 1;
                }
                continue;
            }
            if self.bytes.get(self.position) == Some(&b'/')
                && self.bytes.get(self.position + 1) == Some(&b'*')
            {
                self.position += 2;
                while self.position + 1 < self.bytes.len()
                    && !(self.bytes[self.position] == b'*' && self.bytes[self.position + 1] == b'/')
                {
                    self.position += 1;
                }
                self.position = (self.position + 2).min(self.bytes.len());
                continue;
            }
            break;
        }
    }
}

fn render_json_value(value: &Value, indent: usize, eol: &str) -> String {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
        }
        Value::Array(items) if items.is_empty() => "[]".to_string(),
        Value::Object(object) if object.is_empty() => "{}".to_string(),
        Value::Array(items) => {
            let prefix = " ".repeat(indent + 2);
            let close = " ".repeat(indent);
            let mut output = String::from("[");
            output.push_str(eol);
            for (index, item) in items.iter().enumerate() {
                output.push_str(&prefix);
                output.push_str(&render_json_value(item, indent + 2, eol));
                if index + 1 < items.len() {
                    output.push(',');
                }
                output.push_str(eol);
            }
            output.push_str(&close);
            output.push(']');
            output
        }
        Value::Object(object) => {
            let prefix = " ".repeat(indent + 2);
            let close = " ".repeat(indent);
            let mut output = String::from("{");
            output.push_str(eol);
            for (index, (key, child)) in object.iter().enumerate() {
                output.push_str(&prefix);
                output.push_str(&serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string()));
                output.push_str(": ");
                output.push_str(&render_json_value(child, indent + 2, eol));
                if index + 1 < object.len() {
                    output.push(',');
                }
                output.push_str(eol);
            }
            output.push_str(&close);
            output.push('}');
            output
        }
    }
}

fn find_json_member<'a>(
    root: &'a JsonSpanNode,
    path: &[String],
) -> Option<(usize, usize, &'a JsonSpanNode)> {
    let mut current = root;
    for (index, segment) in path.iter().enumerate() {
        let JsonSpanNode::Object { members, .. } = current else {
            return None;
        };
        let member = members.iter().find(|member| &member.key == segment)?;
        if index + 1 == path.len() {
            return Some((member.value_start, member.value_end, &member.value));
        }
        current = &member.value;
    }
    None
}

fn parse_json_value_at(
    text: &str,
    format: ConfigFormat,
    start: usize,
    end: usize,
) -> Result<Value, AppError> {
    let raw = &text[start..end];
    if format == ConfigFormat::Jsonc {
        let masked = sms_config::mask_jsonc_comments(raw);
        serde_json::from_str(&masked).map_err(|_| config_error("cannot parse JSONC value"))
    } else {
        serde_json::from_str(raw).map_err(|_| config_error("cannot parse JSON value"))
    }
}

fn json_object_children_indent(text: &str, open: usize) -> (String, String) {
    let base = line_indent(text, open);
    (base.clone(), format!("{base}  "))
}

fn insert_json_member(
    text: &str,
    open: usize,
    close: usize,
    members: &[JsonSpanMember],
    key: &str,
    value: &Value,
    eol: &str,
) -> String {
    let (base_indent, child_indent) = json_object_children_indent(text, open);
    let key_json = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string());
    let rendered_value = render_json_value(value, child_indent.len(), eol);
    let member_text = format!("{child_indent}{key_json}: {rendered_value}");
    if members.is_empty() {
        let close_line_start = line_start(text, close);
        let before_close = &text[close_line_start..close];
        if before_close.chars().all(|ch| ch == ' ' || ch == '\t') && close_line_start > open {
            return insert_at(text, close_line_start, &format!("{member_text}{eol}"));
        }
        return insert_at(
            text,
            close,
            &format!("{eol}{member_text}{eol}{base_indent}"),
        );
    }
    let last = members.last().expect("members non-empty");
    let mut edits = Vec::new();
    let close_line_start = line_start(text, close);
    let before_close = &text[close_line_start..close];
    let (insert_at_offset, member_insertion) =
        if before_close.chars().all(|ch| ch == ' ' || ch == '\t') && close_line_start > open {
            (close_line_start, format!("{member_text}{eol}"))
        } else {
            (close, format!("{eol}{member_text}{eol}{base_indent}"))
        };
    if last.comma.is_none() && insert_at_offset == last.value_end {
        return insert_at(text, last.value_end, &format!(",{member_insertion}"));
    }
    if last.comma.is_none() {
        edits.push((last.value_end, last.value_end, ",".to_string()));
    }
    edits.push((insert_at_offset, insert_at_offset, member_insertion));
    apply_edits(text, edits)
}

fn json_set_path(
    text: &str,
    path: &[String],
    value: &Value,
    allow_comments: bool,
) -> Result<String, AppError> {
    if path.is_empty() {
        return Err(invalid_argument("JSON path must not be empty"));
    }
    let root = JsonSourceParser::new(text, allow_comments).parse_document()?;
    if !matches!(root, JsonSpanNode::Object { .. }) {
        return Err(config_error("JSON root must be an object"));
    }
    let eol = detect_eol(text);
    let mut current = &root;
    for (index, segment) in path.iter().enumerate() {
        let JsonSpanNode::Object {
            open,
            close,
            members,
        } = current
        else {
            return Err(config_error("JSON path parent is not an object"));
        };
        let is_last = index + 1 == path.len();
        if let Some(member) = members.iter().find(|member| &member.key == segment) {
            if is_last {
                let member_indent = line_indent(text, member.key_start);
                let rendered = render_json_value(value, member_indent.len(), eol);
                return Ok(replace_range(
                    text,
                    member.value_start,
                    member.value_end,
                    &rendered,
                ));
            }
            let JsonSpanNode::Object { .. } = member.value else {
                return Err(config_error("JSON path parent is not an object"));
            };
            current = &member.value;
            continue;
        }
        let remaining = &path[index..];
        let mut nested = value.clone();
        for part in remaining.iter().skip(1).rev() {
            let mut object = Map::new();
            object.insert(part.clone(), nested);
            nested = Value::Object(object);
        }
        return Ok(insert_json_member(
            text, *open, *close, members, segment, &nested, eol,
        ));
    }
    Err(config_error("JSON path did not resolve"))
}

fn json_remove_path(text: &str, path: &[String]) -> Result<String, AppError> {
    if path.is_empty() {
        return Err(invalid_argument("JSON path must not be empty"));
    }
    let parent = &path[..path.len() - 1];
    let key = path.last().expect("path checked non-empty");
    let parent_refs: Vec<&str> = parent.iter().map(String::as_str).collect();
    remove_object_members(text, &parent_refs, &[key.as_str()])
}

fn patch_json_entry(
    original: &str,
    existing: &Value,
    base_path: &[String],
    spec: &EntrySpec,
    allow_comments: bool,
) -> Result<String, AppError> {
    let mut updated = original.to_string();
    let child_path = |field: &str| {
        let mut path = base_path.to_vec();
        path.push(field.to_string());
        path
    };
    if entry_is_stdio(spec) {
        let command = required_command(spec).map_err(AppError::from)?;
        if existing.get("command").and_then(Value::as_str) != Some(command) {
            updated = json_set_path(
                &updated,
                &child_path("command"),
                &Value::String(command.to_string()),
                allow_comments,
            )?;
        }
        if spec.args.is_empty() {
            let existing_args_empty = existing
                .get("args")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
            if !existing_args_empty {
                updated = json_remove_path(&updated, &child_path("args"))?;
            }
        } else if existing
            .get("args")
            .and_then(Value::as_array)
            .is_none_or(|items| {
                items.len() != spec.args.len()
                    || items
                        .iter()
                        .filter_map(Value::as_str)
                        .ne(spec.args.iter().map(String::as_str))
            })
        {
            updated = json_set_path(
                &updated,
                &child_path("args"),
                &Value::Array(spec.args.iter().cloned().map(Value::String).collect()),
                allow_comments,
            )?;
        }
    } else {
        let url = required_url(spec).map_err(AppError::from)?;
        if existing.get("url").and_then(Value::as_str) != Some(url) {
            updated = json_set_path(
                &updated,
                &child_path("url"),
                &Value::String(url.to_string()),
                allow_comments,
            )?;
        }
        match auth_header_value(spec).map_err(AppError::from)? {
            Some(header) => {
                let headers_object = existing.get("headers").is_some_and(Value::is_object);
                if existing.get("headers").is_some() && !headers_object {
                    updated = json_set_path(
                        &updated,
                        &child_path("headers"),
                        &Value::Object(Map::new()),
                        allow_comments,
                    )?;
                }
                if entry_header_authorization(existing) != Some(header.as_str()) {
                    updated = json_set_path(
                        &updated,
                        &child_path("headers")
                            .iter()
                            .cloned()
                            .chain(std::iter::once("Authorization".to_string()))
                            .collect::<Vec<_>>(),
                        &Value::String(header),
                        allow_comments,
                    )?;
                }
            }
            None => {
                if entry_header_authorization(existing).is_some() {
                    let mut header_path = child_path("headers");
                    header_path.push("Authorization".to_string());
                    updated = json_remove_path(&updated, &header_path)?;
                }
            }
        }
    }
    if let Some(entry_type) = spec_entry_type(spec) {
        if existing.get("type").and_then(Value::as_str) != Some(entry_type) {
            updated = json_set_path(
                &updated,
                &child_path("type"),
                &Value::String(entry_type.to_string()),
                allow_comments,
            )?;
        }
    }
    Ok(updated)
}

fn render_json_entry(
    original: &str,
    format: ConfigFormat,
    key_path: &[String],
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    let allow_comments = format == ConfigFormat::Jsonc;
    let desired_entry = entry_json(spec)?;
    if original.trim().is_empty() {
        let key_path = if key_path.is_empty() {
            vec!["mcpServers".to_string()]
        } else {
            key_path.to_vec()
        };
        let mut servers = Map::new();
        servers.insert(spec.name.clone(), desired_entry);
        let mut root = Value::Object(servers);
        for segment in key_path.iter().rev() {
            let mut object = Map::new();
            object.insert(segment.clone(), root);
            root = Value::Object(object);
        }
        if let Some((style, var)) = root_env_value(spec, format) {
            if let Some(object) = root.as_object_mut() {
                let mut env_map = object
                    .get(&style)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                env_map.insert(var, Value::String(spec.auth.evaluated_token.clone()));
                object.insert(style, Value::Object(env_map));
            }
        }
        let eol = detect_eol(original);
        let rendered = serde_json::to_string_pretty(&root)
            .map_err(|_| RenderError::Invalid("cannot render JSON".to_string()))?
            .replace('\n', eol)
            + eol;
        return Ok(prepend_preserved_whitespace(original, rendered, eol));
    }

    validate_config_text(format.as_str(), original)
        .map_err(|_| RenderError::Invalid("invalid JSON configuration".to_string()))?;
    let root = JsonSourceParser::new(original, allow_comments)
        .parse_document()
        .map_err(|_| RenderError::Invalid("invalid JSON configuration".to_string()))?;
    let mut path = key_path.to_vec();
    if path.is_empty() {
        path.push("mcpServers".to_string());
    }
    path.push(spec.name.clone());
    let existing_entry = if let Some((start, end, _)) = find_json_member(&root, &path) {
        let parsed = parse_json_value_at(original, format, start, end)
            .map_err(|_| RenderError::Invalid("invalid JSON entry".to_string()))?;
        if let Some(message) = entry_conflict(Some(&parsed), spec) {
            return Err(RenderError::Conflict(message));
        }
        Some(parsed)
    } else {
        None
    };
    let mut rendered = match existing_entry.as_ref() {
        Some(existing) if existing.is_object() => {
            patch_json_entry(original, existing, &path, spec, allow_comments)?
        }
        _ => json_set_path(original, &path, &desired_entry, allow_comments)?,
    };
    if let Some((style, var)) = root_env_value(spec, format) {
        rendered = json_set_path(
            &rendered,
            &[style, var],
            &Value::String(spec.auth.evaluated_token.clone()),
            allow_comments,
        )
        .map_err(RenderError::from)?;
    }
    validate_config_text(format.as_str(), &rendered)
        .map_err(|_| RenderError::Invalid("rendered JSON failed validation".to_string()))?;
    Ok(rendered)
}

// ---------------------------------------------------------------------------
// Reasonix JSON
// ---------------------------------------------------------------------------

fn reasonix_item(spec: &EntrySpec) -> Result<String, RenderError> {
    let value = if entry_is_stdio(spec) {
        let command = required_command(spec)?;
        if spec.args.is_empty() {
            command.to_string()
        } else {
            format!("{command} {}", spec.args.join(" "))
        }
    } else {
        required_url(spec)?.to_string()
    };
    Ok(format!("{}={}", spec.name, value))
}

fn insert_json_array_string(
    text: &str,
    open: usize,
    close: usize,
    elements: &[JsonSpanElement],
    rendered: &str,
    eol: &str,
) -> String {
    let (_, child_indent) = json_object_children_indent(text, open);
    if elements.is_empty() {
        let close_line_start = line_start(text, close);
        let before_close = &text[close_line_start..close];
        if before_close.chars().all(|ch| ch == ' ' || ch == '\t') && close_line_start > open {
            return insert_at(
                text,
                close_line_start,
                &format!("{child_indent}{rendered}{eol}"),
            );
        }
        return insert_at(text, close, rendered);
    }
    let last = elements.last().expect("elements non-empty");
    let close_line_start = line_start(text, close);
    let before_close = &text[close_line_start..close];
    let multiline =
        before_close.chars().all(|ch| ch == ' ' || ch == '\t') && close_line_start > open;
    if !multiline {
        let separator = if last.comma.is_some() { " " } else { ", " };
        return insert_at(text, last.value_end, &format!("{separator}{rendered}"));
    }
    let mut edits = Vec::new();
    if last.comma.is_none() {
        edits.push((last.value_end, last.value_end, ",".to_string()));
    }
    edits.push((
        close_line_start,
        close_line_start,
        format!("{child_indent}{rendered}{eol}"),
    ));
    apply_edits(text, edits)
}

fn remove_array_indices(
    text: &str,
    open: usize,
    close: usize,
    elements: &[JsonSpanElement],
    mut remove: Vec<usize>,
) -> String {
    if remove.is_empty() {
        return text.to_string();
    }
    remove.sort_unstable();
    remove.dedup();
    if remove.len() == elements.len() {
        return replace_range(text, open, close + 1, "[]");
    }
    let removed: BTreeSet<usize> = remove.iter().copied().collect();
    let mut edits = Vec::new();
    let mut cursor = 0usize;
    while cursor < remove.len() {
        let first = remove[cursor];
        let mut last = first;
        while cursor + 1 < remove.len() && remove[cursor + 1] == last + 1 {
            cursor += 1;
            last = remove[cursor];
        }
        let next_kept = ((last + 1)..elements.len()).find(|index| !removed.contains(index));
        if let Some(next) = next_kept {
            edits.push((
                elements[first].value_start,
                elements[next].value_start,
                String::new(),
            ));
        } else {
            let prev_kept = (0..first).rev().find(|index| !removed.contains(index));
            if let Some(prev) = prev_kept {
                if let Some(comma) = elements[prev].comma {
                    edits.push((comma, elements[last].value_end, String::new()));
                } else {
                    edits.push((
                        elements[first].value_start,
                        elements[last].value_end,
                        String::new(),
                    ));
                }
            } else {
                edits.push((
                    elements[first].value_start,
                    elements[last].value_end,
                    String::new(),
                ));
            }
        }
        cursor += 1;
    }
    apply_edits(text, edits)
}

fn render_reasonix_json_entry(
    original: &str,
    key_path: &[String],
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    if key_path.len() > 1 {
        return Err(RenderError::Invalid(
            "unsupported Reasonix MCP key path".to_string(),
        ));
    }
    let key = key_path
        .first()
        .cloned()
        .unwrap_or_else(|| "mcp".to_string());
    let replacement_item = reasonix_item(spec)?;
    if original.trim().is_empty() {
        let mut document = Map::new();
        document.insert(key, Value::Array(vec![Value::String(replacement_item)]));
        let eol = detect_eol(original);
        let rendered = serde_json::to_string_pretty(&Value::Object(document))
            .map_err(|_| RenderError::Invalid("cannot render Reasonix JSON".to_string()))?
            .replace('\n', eol)
            + eol;
        return Ok(prepend_preserved_whitespace(original, rendered, eol));
    }
    validate_config_text("reasonix", original)
        .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
    let root = JsonSourceParser::new(original, false)
        .parse_document()
        .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
    let Some((_, _, array_node)) = find_json_member(&root, std::slice::from_ref(&key)) else {
        let array = Value::Array(vec![Value::String(replacement_item)]);
        let rendered = json_set_path(original, std::slice::from_ref(&key), &array, false)
            .map_err(RenderError::from)?;
        validate_config_text("reasonix", &rendered)
            .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
        return Ok(rendered);
    };
    let JsonSpanNode::Array {
        open,
        close,
        elements,
    } = array_node
    else {
        return Err(RenderError::Invalid(
            "Reasonix MCP configuration must be a string array".to_string(),
        ));
    };
    let mut first_match = None;
    let mut removals = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let raw = &original[element.value_start..element.value_end];
        let Ok(item) = serde_json::from_str::<String>(raw) else {
            return Err(RenderError::Invalid(
                "Reasonix MCP configuration must be a string array".to_string(),
            ));
        };
        if item.split_once('=').map(|(name, _)| name.trim()) == Some(spec.name.as_str()) {
            if first_match.is_none() {
                first_match = Some(index);
            } else {
                removals.push(index);
            }
        }
    }
    let rendered_item = serde_json::to_string(&replacement_item)
        .map_err(|_| RenderError::Invalid("cannot encode Reasonix entry".to_string()))?;
    let eol = detect_eol(original);
    let rendered = if let Some(index) = first_match {
        let element = &elements[index];
        if original[element.value_start..element.value_end] == rendered_item && removals.is_empty()
        {
            return Ok(original.to_string());
        }
        let mut updated = replace_range(
            original,
            element.value_start,
            element.value_end,
            &rendered_item,
        );
        if !removals.is_empty() {
            let root_after = JsonSourceParser::new(&updated, false)
                .parse_document()
                .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
            if let Some((
                _,
                _,
                JsonSpanNode::Array {
                    open,
                    close,
                    elements,
                },
            )) = find_json_member(&root_after, std::slice::from_ref(&key))
            {
                updated = remove_array_indices(&updated, *open, *close, elements, removals);
            }
        }
        updated
    } else {
        insert_json_array_string(original, *open, *close, elements, &rendered_item, eol)
    };
    validate_config_text("reasonix", &rendered)
        .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
    Ok(rendered)
}

fn remove_reasonix_json_entries(
    original: &str,
    key_path: &[String],
    keys: &[String],
) -> Result<String, RenderError> {
    if key_path.len() > 1 {
        return Err(RenderError::Invalid(
            "unsupported Reasonix MCP key path".to_string(),
        ));
    }
    if original.trim().is_empty() || keys.is_empty() {
        return Ok(original.to_string());
    }
    let key = key_path
        .first()
        .cloned()
        .unwrap_or_else(|| "mcp".to_string());
    let root = JsonSourceParser::new(original, false)
        .parse_document()
        .map_err(|_| RenderError::Invalid("invalid Reasonix JSON".to_string()))?;
    let Some((_, _, array_node)) = find_json_member(&root, std::slice::from_ref(&key)) else {
        return Ok(original.to_string());
    };
    let JsonSpanNode::Array {
        open,
        close,
        elements,
    } = array_node
    else {
        return Err(RenderError::Invalid(
            "Reasonix MCP configuration must be a string array".to_string(),
        ));
    };
    let targets: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let mut remove = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        let raw = &original[element.value_start..element.value_end];
        let Ok(item) = serde_json::from_str::<String>(raw) else {
            return Err(RenderError::Invalid(
                "Reasonix MCP configuration must be a string array".to_string(),
            ));
        };
        if item
            .split_once('=')
            .map(|(name, _)| targets.contains(name.trim()))
            .unwrap_or(false)
        {
            remove.push(index);
        }
    }
    if remove.is_empty() {
        return Ok(original.to_string());
    }
    Ok(remove_array_indices(
        original, *open, *close, elements, remove,
    ))
}

// ---------------------------------------------------------------------------
// YAML
// ---------------------------------------------------------------------------

fn yaml_safe_plain(text: &str) -> Option<String> {
    if text.is_empty() || text.trim() != text || text.contains(['\n', '\r', '\t']) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off"
    ) || text.parse::<f64>().is_ok()
    {
        return None;
    }
    if text.contains(": ") || text.contains(" #") || text.ends_with(':') {
        return None;
    }
    if text.starts_with([
        '-', '?', ':', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', '{', '[', ',', ']',
        '}',
    ]) {
        return None;
    }
    if text.contains(['{', '}', '[', ']', ',']) {
        return None;
    }
    Some(text.to_string())
}

fn yaml_scalar_like(existing_raw: Option<&str>, value: &Value) -> String {
    if let Value::String(text) = value {
        let existing = existing_raw.unwrap_or("").trim();
        let (anchor, remainder) = if let Some(rest) = existing.strip_prefix('&') {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let name = &rest[..end];
            let remainder = rest[end..].trim_start();
            (if name.is_empty() { "" } else { name }, remainder)
        } else {
            ("", existing)
        };
        let rendered = if !remainder.is_empty()
            && remainder.starts_with('\'')
            && remainder.ends_with('\'')
        {
            format!("'{}'", text.replace('\'', "''"))
        } else if !remainder.is_empty() && remainder.starts_with('"') && remainder.ends_with('"') {
            serde_json::to_string(text)
                .unwrap_or_else(|_| format!("\"{}\"", text.replace('"', "\\\"")))
        } else {
            yaml_safe_plain(text).unwrap_or_else(|| {
                serde_json::to_string(text)
                    .unwrap_or_else(|_| format!("\"{}\"", text.replace('"', "\\\"")))
            })
        };
        return if anchor.is_empty() {
            rendered
        } else {
            format!("&{anchor} {rendered}")
        };
    }
    let rendered = match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => {
            yaml_safe_plain(text).unwrap_or_else(|| serde_json::to_string(text).unwrap_or_default())
        }
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string())
        }
    };
    match existing_raw.map(str::trim) {
        Some(existing) if existing.starts_with('&') => {
            let rest = &existing[1..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            if end > 0 {
                format!("&{} {rendered}", &rest[..end])
            } else {
                rendered
            }
        }
        _ => rendered,
    }
}

fn yaml_render_key(key: &str) -> String {
    let lower = key.to_ascii_lowercase();
    let safe = !key.is_empty()
        && !matches!(
            lower.as_str(),
            "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off"
        )
        && key.parse::<f64>().is_err()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        && !key.starts_with('-');
    if safe {
        key.to_string()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string())
    }
}

fn yaml_render_scalar(value: &Value) -> String {
    yaml_scalar_like(None, value)
}

fn yaml_render_value_block(value: &Value, indent: usize, eol: &str) -> String {
    let prefix = " ".repeat(indent);
    match value {
        Value::Array(items) => {
            if items.is_empty() {
                return format!("{prefix}[]{eol}");
            }
            let mut output = String::new();
            for item in items {
                match item {
                    Value::Object(object) if !object.is_empty() => {
                        output.push_str(&format!("{prefix}-{eol}"));
                        for (key, child) in object {
                            output.push_str(&yaml_render_entry_lines(key, child, indent + 2, eol));
                        }
                    }
                    Value::Array(inner) if !inner.is_empty() => {
                        output.push_str(&format!("{prefix}-{eol}"));
                        output.push_str(&yaml_render_value_block(
                            &Value::Array(inner.clone()),
                            indent + 2,
                            eol,
                        ));
                    }
                    _ => {
                        output.push_str(&format!("{prefix}- {}{eol}", yaml_render_scalar(item)));
                    }
                }
            }
            output
        }
        Value::Object(object) => {
            if object.is_empty() {
                return format!("{prefix}{{}}{eol}");
            }
            let mut output = String::new();
            for (key, child) in object {
                output.push_str(&yaml_render_entry_lines(key, child, indent, eol));
            }
            output
        }
        _ => format!("{prefix}{}{eol}", yaml_render_scalar(value)),
    }
}

fn yaml_render_entry_lines(key: &str, value: &Value, indent: usize, eol: &str) -> String {
    let prefix = " ".repeat(indent);
    let key = yaml_render_key(key);
    match value {
        Value::Object(object) if !object.is_empty() => {
            let mut output = format!("{prefix}{key}:{eol}");
            for (child_key, child_value) in object {
                output.push_str(&yaml_render_entry_lines(
                    child_key,
                    child_value,
                    indent + 2,
                    eol,
                ));
            }
            output
        }
        Value::Array(items) if !items.is_empty() => {
            let mut output = format!("{prefix}{key}:{eol}");
            for item in items {
                match item {
                    Value::Object(object) if !object.is_empty() => {
                        output.push_str(&format!("{}{}-{eol}", " ".repeat(indent + 2), ""));
                        for (child_key, child_value) in object {
                            output.push_str(&yaml_render_entry_lines(
                                child_key,
                                child_value,
                                indent + 4,
                                eol,
                            ));
                        }
                    }
                    _ => {
                        output.push_str(&format!(
                            "{}- {}{eol}",
                            " ".repeat(indent + 2),
                            yaml_render_scalar(item),
                        ));
                    }
                }
            }
            output
        }
        _ => format!("{prefix}{key}: {}{eol}", yaml_render_scalar(value)),
    }
}

fn yaml_render_mapping_chain(path: &[String], value: &Value, indent: usize, eol: &str) -> String {
    if path.len() == 1 {
        return yaml_render_entry_lines(&path[0], value, indent, eol);
    }
    let mut output = format!(
        "{}{}:{}",
        " ".repeat(indent),
        yaml_render_key(&path[0]),
        eol
    );
    output.push_str(&yaml_render_mapping_chain(
        &path[1..],
        value,
        indent + 2,
        eol,
    ));
    output
}

#[derive(Debug, Clone)]
struct YamlLine {
    start: usize,
    content_end: usize,
    end: usize,
    indent: usize,
}

fn yaml_lines(text: &str) -> Vec<YamlLine> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for chunk in text.split_inclusive('\n') {
        let end = start + chunk.len();
        let without_eol = chunk.trim_end_matches(['\r', '\n']);
        let content_end = start + without_eol.len();
        let indent = without_eol
            .bytes()
            .take_while(|byte| *byte == b' ' || *byte == b'\t')
            .count();
        lines.push(YamlLine {
            start,
            content_end,
            end,
            indent,
        });
        start = end;
    }
    if start < text.len() {
        let without_eol = &text[start..];
        let indent = without_eol
            .bytes()
            .take_while(|byte| *byte == b' ' || *byte == b'\t')
            .count();
        lines.push(YamlLine {
            start,
            content_end: text.len(),
            end: text.len(),
            indent,
        });
    }
    lines
}

fn yaml_find_colon(raw: &str) -> Option<usize> {
    let bytes = raw.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if byte == b'\\' && active == b'"' {
                escaped = true;
            } else if byte == active {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            b':' if depth == 0
                && bytes
                    .get(index + 1)
                    .is_none_or(|next| next.is_ascii_whitespace()) =>
            {
                return Some(index);
            }
            _ => {}
        }
    }
    None
}

fn yaml_parse_key_value(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("- ") || trimmed == "-"
    {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let (key, colon) = if matches!(bytes.first(), Some(b'"' | b'\'')) {
        let quote = bytes[0];
        let mut index = 1usize;
        let mut escaped = false;
        while index < bytes.len() {
            let byte = bytes[index];
            if escaped {
                escaped = false;
            } else if byte == b'\\' && quote == b'"' {
                escaped = true;
            } else if byte == quote {
                break;
            }
            index += 1;
        }
        if index + 1 >= bytes.len() {
            return None;
        }
        let raw_key = &trimmed[..=index];
        let key = if quote == b'"' {
            serde_json::from_str::<String>(raw_key).ok()?
        } else {
            raw_key[1..raw_key.len() - 1].replace("''", "'")
        };
        let rest = trimmed[index + 1..].trim_start();
        let colon_offset = index + 1 + trimmed[index + 1..].len() - rest.len() + rest.find(':')?;
        (key, colon_offset)
    } else {
        let index = yaml_find_colon(trimmed)?;
        (trimmed[..index].trim().to_string(), index)
    };
    let rest = trimmed[colon..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    Some((key, rest.to_string()))
}

#[derive(Debug, Clone)]
struct YamlBlockInfo {
    line_start: usize,
    content_end: usize,
    line_end: usize,
    last_content_end: usize,
    child_indent: usize,
}

fn yaml_value_after_properties(raw: &str) -> (usize, &str) {
    let mut rest = raw.trim_start();
    let mut offset = raw.len() - rest.len();
    loop {
        if let Some(stripped) = rest.strip_prefix('&') {
            let end = stripped.find(char::is_whitespace).unwrap_or(stripped.len());
            if end == 0 {
                break;
            }
            let consumed = end + 1;
            rest = &rest[consumed..];
            let trimmed = rest.trim_start();
            offset += consumed + (rest.len() - trimmed.len());
            rest = trimmed;
            continue;
        }
        if rest.starts_with('!') {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            rest = &rest[end..];
            let trimmed = rest.trim_start();
            offset += end + (rest.len() - trimmed.len());
            rest = trimmed;
            continue;
        }
        break;
    }
    (offset, rest)
}

fn yaml_strip_properties(raw: &str) -> &str {
    yaml_value_after_properties(raw).1
}

fn yaml_mapping_block_info(text: &str, path: &[String]) -> Option<YamlBlockInfo> {
    if path.is_empty() {
        return None;
    }
    let lines = yaml_lines(text);
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut block_scalar_owner: Option<usize> = None;
    let mut found = None;
    for (index, line) in lines.iter().enumerate() {
        let raw = &text[line.start..line.content_end];
        let trimmed = raw.trim_start();
        if let Some(owner) = block_scalar_owner {
            if trimmed.is_empty() || line.indent > owner {
                continue;
            }
            block_scalar_owner = None;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("- ") || trimmed == "-" {
            continue;
        }
        let Some((key, rest)) = yaml_parse_key_value(raw) else {
            continue;
        };
        while stack
            .last()
            .is_some_and(|(indent, _)| *indent >= line.indent)
        {
            stack.pop();
        }
        let mut candidate: Vec<String> = stack.iter().map(|(_, key)| key.clone()).collect();
        candidate.push(key.clone());
        if candidate == path {
            found = Some(index);
            break;
        }
        let value_rest = yaml_strip_properties(&rest);
        let is_empty = value_rest.is_empty()
            || value_rest.starts_with('#')
            || matches!(value_rest, "null" | "~");
        if value_rest.starts_with('|') || value_rest.starts_with('>') {
            block_scalar_owner = Some(line.indent);
            stack.push((line.indent, key));
        } else if is_empty {
            stack.push((line.indent, key));
        }
    }
    let line_index = found?;
    let key_line = &lines[line_index];
    let mut last_content_end = key_line.end;
    let mut child_indent: Option<usize> = None;
    for line in lines.iter().skip(line_index + 1) {
        let raw = &text[line.start..line.content_end];
        let trimmed = raw.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        if line.indent <= key_line.indent {
            break;
        }
        child_indent.get_or_insert(line.indent);
        last_content_end = line.end;
    }
    Some(YamlBlockInfo {
        line_start: key_line.start,
        content_end: key_line.content_end,
        line_end: key_line.end,
        last_content_end,
        child_indent: child_indent.unwrap_or(key_line.indent + 2),
    })
}

fn yaml_inline_value_span(text: &str, info: &YamlBlockInfo) -> (Option<(usize, usize)>, bool) {
    let raw = &text[info.line_start..info.content_end];
    let Some(colon) = yaml_find_colon(raw) else {
        return (None, false);
    };
    let after_start = info.line_start + colon + 1;
    let after = &text[after_start..info.content_end];
    let (offset, rest) = yaml_value_after_properties(after);
    let start = after_start + offset;
    if start >= info.content_end || rest.starts_with('#') {
        return (None, false);
    }
    let first = rest.as_bytes()[0];
    if matches!(first, b'|' | b'>') {
        return (Some((start, info.content_end)), true);
    }
    let bytes = text.as_bytes();
    let limit = info.content_end;
    let mut cursor = start;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    while cursor < limit {
        let byte = bytes[cursor];
        if escaped {
            escaped = false;
            cursor += 1;
            continue;
        }
        if let Some(active) = quote {
            if byte == b'\\' && active == b'"' {
                escaped = true;
            } else if byte == active {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            b'#' if depth == 0 && (cursor == start || bytes[cursor - 1].is_ascii_whitespace()) => {
                break;
            }
            _ => {}
        }
        cursor += 1;
    }
    let mut end = cursor;
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end > start {
        (Some((start, end)), false)
    } else {
        (None, false)
    }
}

fn yaml_anchor_and_comment(raw_after_colon: &str) -> (String, String) {
    let trimmed = raw_after_colon.trim_start();
    let (anchor, remainder) = if let Some(rest) = trimmed.strip_prefix('&') {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end > 0 {
            (format!("&{}", &rest[..end]), rest[end..].trim_start())
        } else {
            (String::new(), trimmed)
        }
    } else {
        (String::new(), trimmed)
    };
    let comment = if let Some(index) = remainder.find('#') {
        if index == 0
            || remainder[..index]
                .chars()
                .last()
                .is_some_and(char::is_whitespace)
        {
            remainder[index..].to_string()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    (anchor, comment)
}

fn yaml_replace_block_with_value(
    text: &str,
    info: &YamlBlockInfo,
    value: &Value,
) -> Result<String, AppError> {
    let eol = detect_eol(text);
    let raw = &text[info.line_start..info.content_end];
    let colon =
        yaml_find_colon(raw).ok_or_else(|| config_error("cannot locate YAML mapping colon"))?;
    let key_part = raw[..=colon].trim_end().to_string();
    let (anchor, comment) = yaml_anchor_and_comment(&raw[colon + 1..]);
    let comment_suffix = if comment.is_empty() {
        String::new()
    } else {
        format!("  {comment}")
    };
    let rendered = match value {
        Value::Object(object) if object.is_empty() => {
            let literal = if anchor.is_empty() {
                "{}".to_string()
            } else {
                format!("{anchor} {{}}")
            };
            format!("{key_part} {literal}{comment_suffix}{eol}")
        }
        Value::Array(items) if items.is_empty() => {
            let literal = if anchor.is_empty() {
                "[]".to_string()
            } else {
                format!("{anchor} []")
            };
            format!("{key_part} {literal}{comment_suffix}{eol}")
        }
        Value::Object(_) | Value::Array(_) => {
            let header_anchor = if anchor.is_empty() {
                String::new()
            } else {
                format!(" {anchor}")
            };
            let mut output = format!("{key_part}{header_anchor}{comment_suffix}{eol}");
            output.push_str(&yaml_render_value_block(value, info.child_indent, eol));
            output
        }
        _ => {
            let scalar = yaml_scalar_like(None, value);
            let literal = if anchor.is_empty() {
                scalar
            } else {
                format!("{anchor} {scalar}")
            };
            format!("{key_part} {literal}{comment_suffix}{eol}")
        }
    };
    Ok(replace_range(
        text,
        info.line_start,
        info.last_content_end,
        &rendered,
    ))
}

fn yaml_expected_set(mut root: Value, path: &[String], value: &Value) -> Result<Value, AppError> {
    if path.is_empty() {
        return Ok(value.clone());
    }
    if root.is_null() {
        root = Value::Object(Map::new());
    }
    let mut current = &mut root;
    for segment in &path[..path.len() - 1] {
        if current.is_null() {
            *current = Value::Object(Map::new());
        }
        if matches!(current, Value::Array(items) if items.is_empty()) {
            *current = Value::Object(Map::new());
        }
        let object = current
            .as_object_mut()
            .ok_or_else(|| config_error("YAML path parent is not a mapping"))?;
        current = object
            .entry(segment.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    if current.is_null() || matches!(current, Value::Array(items) if items.is_empty()) {
        *current = Value::Object(Map::new());
    }
    let object = current
        .as_object_mut()
        .ok_or_else(|| config_error("YAML path parent is not a mapping"))?;
    object.insert(path[path.len() - 1].clone(), value.clone());
    Ok(root)
}

fn yaml_path_get<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut current = value;
    for segment in path {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

pub fn parse_yaml_document(text: &str) -> Result<Value, AppError> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value = parse_yaml_tolerant(text)?;
    Ok(if value.is_null() {
        Value::Object(Map::new())
    } else {
        value
    })
}

pub(crate) fn yaml_set_path(
    text: &str,
    path: &[String],
    value: &Value,
) -> Result<String, AppError> {
    if path.is_empty() {
        return Err(invalid_argument("YAML path must not be empty"));
    }
    if !text.trim().is_empty() {
        validate_yaml(text).map_err(|_| config_error("invalid YAML document"))?;
    }
    let existing_root = parse_yaml_document(text)?;
    if yaml_path_get(&existing_root, path) == Some(value) {
        return Ok(text.to_string());
    }
    let path_exists = yaml_path_get(&existing_root, path).is_some();
    let expected_root = yaml_expected_set(existing_root.clone(), path, value)?;
    let eol = detect_eol(text);
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let document = YamlSpanDocument::new(text)?;
    let updated = if document.has_key(&refs) {
        if let Some(span) = document.value_span(&refs) {
            let raw = &text[span.start..span.end];
            let trimmed = raw.trim_start();
            if trimmed.starts_with('|') || trimmed.starts_with('>') {
                let info = yaml_mapping_block_info(text, path)
                    .ok_or_else(|| config_error("cannot locate YAML block scalar"))?;
                yaml_replace_block_with_value(text, &info, value)?
            } else if matches!(value, Value::Object(_) | Value::Array(_)) {
                if trimmed.starts_with('{') || trimmed.starts_with('[') {
                    let compact = serde_json::to_string(value)
                        .map_err(|_| config_error("cannot render YAML flow value"))?;
                    replace_range(text, span.start, span.end, &compact)
                } else {
                    let info = yaml_mapping_block_info(text, path)
                        .ok_or_else(|| config_error("cannot locate YAML block"))?;
                    yaml_replace_block_with_value(text, &info, value)?
                }
            } else {
                let replacement = yaml_scalar_like(Some(raw), value);
                replace_range(text, span.start, span.end, &replacement)
            }
        } else {
            let info = yaml_mapping_block_info(text, path)
                .ok_or_else(|| config_error("cannot locate YAML mapping block"))?;
            yaml_replace_block_with_value(text, &info, value)?
        }
    } else if path_exists {
        if let Some(updated) = yaml_set_in_flow_ancestor(
            text,
            &existing_root,
            path,
            value,
            path.len().saturating_sub(1),
        )? {
            updated
        } else if let Some(updated) = yaml_replace_root_flow(text, &existing_root, path, value)? {
            updated
        } else if let Some(info) = yaml_mapping_block_info(text, path) {
            let (span, is_block_scalar) = yaml_inline_value_span(text, &info);
            if is_block_scalar {
                yaml_replace_block_with_value(text, &info, value)?
            } else if let Some((start, end)) = span {
                let raw_value = &text[start..end];
                if matches!(value, Value::Object(_) | Value::Array(_)) {
                    let trimmed = raw_value.trim_start();
                    if trimmed.starts_with('{') || trimmed.starts_with('[') {
                        let compact = serde_json::to_string(value)
                            .map_err(|_| config_error("cannot render YAML flow value"))?;
                        replace_range(text, start, end, &compact)
                    } else {
                        yaml_replace_block_with_value(text, &info, value)?
                    }
                } else {
                    let replacement = yaml_scalar_like(Some(raw_value), value);
                    replace_range(text, start, end, &replacement)
                }
            } else {
                yaml_replace_block_with_value(text, &info, value)?
            }
        } else {
            return Err(config_error("cannot locate YAML value"));
        }
    } else {
        let mut split = path.len();
        while split > 0 && yaml_path_get(&existing_root, &path[..split]).is_none() {
            split -= 1;
        }
        let parent_path = &path[..split];
        let parent_value = yaml_path_get(&existing_root, parent_path).cloned();
        if let Some(parent) = parent_value.as_ref() {
            if !parent.is_null()
                && !parent.is_object()
                && !matches!(parent, Value::Array(items) if items.is_empty())
            {
                return Err(config_error("YAML path parent is not a mapping"));
            }
        }
        if split > 0 {
            if parent_value.as_ref().is_some_and(Value::is_null) {
                let info = yaml_mapping_block_info(text, parent_path)
                    .ok_or_else(|| config_error("cannot locate YAML parent mapping"))?;
                let mut base = Value::Object(Map::new());
                base = yaml_expected_set(base, &path[split..], value)?;
                yaml_replace_block_with_value(text, &info, &base)?
            } else {
                let mut flow_replacement = None;
                for ancestor_len in (1..=split).rev() {
                    let ancestor_refs: Vec<&str> =
                        path[..ancestor_len].iter().map(String::as_str).collect();
                    let Some(span) = document.value_span(&ancestor_refs) else {
                        continue;
                    };
                    let (span_start, span_end) = yaml_expanded_value_span(text, span);
                    let raw_trimmed = text[span_start..span_end].trim();
                    if !raw_trimmed.starts_with('{') && !raw_trimmed.starts_with('[') {
                        continue;
                    }
                    if raw_trimmed.starts_with('{') {
                        if let Some(updated) = yaml_flow_edit(
                            text,
                            span_start,
                            span_end,
                            &path[ancestor_len..],
                            Some(value),
                        )? {
                            flow_replacement = Some(updated);
                            break;
                        }
                    }
                    let mut base = match yaml_path_get(&existing_root, &path[..ancestor_len]) {
                        Some(Value::Null) | None => Value::Object(Map::new()),
                        Some(Value::Array(items)) if items.is_empty() => Value::Object(Map::new()),
                        Some(value) => value.clone(),
                    };
                    if !base.is_object() {
                        return Err(config_error("YAML path parent is not a mapping"));
                    }
                    base = yaml_expected_set(base, &path[ancestor_len..], value)?;
                    let replacement = serde_json::to_string(&base)
                        .map_err(|_| config_error("cannot render YAML flow mapping"))?;
                    flow_replacement =
                        Some(replace_range(text, span_start, span_end, &replacement));
                    break;
                }
                if let Some(updated) = flow_replacement {
                    updated
                } else if let Some(updated) =
                    yaml_replace_root_flow(text, &existing_root, path, value)?
                {
                    updated
                } else {
                    yaml_insert_yaml_block(text, &path[split..], value, parent_path, eol)?
                }
            }
        } else if let Some(open) = yaml_root_flow_open(text) {
            yaml_insert_flow_root_member(text, open, path, value)?
        } else {
            let block = yaml_render_mapping_chain(path, value, 0, eol);
            if text.is_empty() {
                block
            } else if text.ends_with('\n') {
                format!("{text}{block}")
            } else {
                format!("{text}{eol}{block}")
            }
        }
    };
    validate_yaml(&updated).map_err(|_| config_error("invalid YAML render result"))?;
    let parsed = parse_yaml_document(&updated)?;
    if parsed != expected_root {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "YAML semantic validation failed",
        ));
    }
    Ok(updated)
}

fn yaml_root_flow_open(text: &str) -> Option<usize> {
    for line in yaml_lines(text) {
        let raw = &text[line.start..line.content_end];
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let offset = raw.len() - trimmed.len();
        return trimmed.starts_with('{').then_some(line.start + offset);
    }
    None
}

fn yaml_flow_collection_close(text: &str, open: usize) -> Option<usize> {
    let open_byte = *text.as_bytes().get(open)?;
    if !matches!(open_byte, b'{' | b'[') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut stack = vec![open_byte];
    let mut index = open + 1;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
            index += 1;
            continue;
        }
        if let Some(active) = quote {
            if byte == b'\\' && active == b'"' {
                escaped = true;
            } else if byte == active {
                if active == b'\'' && bytes.get(index + 1) == Some(&b'\'') {
                    index += 2;
                    continue;
                }
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'#' if index == open + 1
                || matches!(
                    bytes[index - 1],
                    b' ' | b'\t' | b'\r' | b'\n' | b'{' | b'[' | b','
                ) =>
            {
                while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                    index += 1;
                }
                continue;
            }
            b'{' | b'[' => stack.push(byte),
            b'}' | b']' => {
                let expected = if byte == b'}' { b'{' } else { b'[' };
                if stack.pop() != Some(expected) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn yaml_flow_mapping_close(text: &str, open: usize) -> Option<usize> {
    if text.as_bytes().get(open) != Some(&b'{') {
        return None;
    }
    let close = yaml_flow_collection_close(text, open)?;
    (text.as_bytes().get(close) == Some(&b'}')).then_some(close)
}

#[derive(Debug, Clone)]
struct YamlFlowMember {
    key: String,
    entry_start: usize,
    value_start: usize,
    value_end: usize,
    comma: Option<usize>,
}

fn yaml_flow_skip_trivia(text: &str, mut position: usize, limit: usize) -> usize {
    let bytes = text.as_bytes();
    while position < limit {
        match bytes[position] {
            b' ' | b'\t' | b'\r' | b'\n' => position += 1,
            b'#' => {
                while position < limit && !matches!(bytes[position], b'\r' | b'\n') {
                    position += 1;
                }
            }
            _ => break,
        }
    }
    position
}

fn yaml_flow_is_trailing_trivia(text: &str, position: usize, limit: usize) -> bool {
    yaml_flow_skip_trivia(text, position, limit) == limit
}

fn yaml_flow_unquote_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        return serde_json::from_str::<String>(trimmed).ok();
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        return Some(trimmed[1..trimmed.len() - 1].replace("''", "'"));
    }
    if trimmed.contains(['{', '}', '[', ']', ',']) {
        return None;
    }
    Some(trimmed.to_string())
}

fn yaml_flow_value_end(text: &str, value_start: usize, limit: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let first = *bytes.get(value_start)?;
    if matches!(first, b'{' | b'[') {
        let close = yaml_flow_collection_close(text, value_start)?;
        if close >= limit || !yaml_flow_is_trailing_trivia(text, close + 1, limit) {
            return None;
        }
        return Some(close + 1);
    }
    if matches!(first, b'"' | b'\'') {
        let quote = first;
        let mut cursor = value_start + 1;
        let mut escaped = false;
        while cursor < limit {
            let byte = bytes[cursor];
            if escaped {
                escaped = false;
            } else if byte == b'\\' && quote == b'"' {
                escaped = true;
            } else if byte == quote {
                if quote == b'\'' && bytes.get(cursor + 1) == Some(&b'\'') && cursor + 1 < limit {
                    cursor += 2;
                    continue;
                }
                if yaml_flow_is_trailing_trivia(text, cursor + 1, limit) {
                    return Some(cursor + 1);
                }
                return None;
            }
            cursor += 1;
        }
        return None;
    }
    let mut cursor = value_start;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    while cursor < limit {
        let byte = bytes[cursor];
        if escaped {
            escaped = false;
            cursor += 1;
            continue;
        }
        if let Some(active) = quote {
            if byte == b'\\' && active == b'"' {
                escaped = true;
            } else if byte == active {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b'#' if depth == 0
                && (cursor == value_start || bytes[cursor - 1].is_ascii_whitespace()) =>
            {
                break;
            }
            _ => {}
        }
        cursor += 1;
    }
    let mut end = cursor;
    while end > value_start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == value_start || depth != 0 || quote.is_some() {
        return None;
    }
    Some(end)
}

fn yaml_flow_members(text: &str, start: usize, end: usize) -> Option<Vec<YamlFlowMember>> {
    if text.as_bytes().get(start) != Some(&b'{')
        || end <= start + 1
        || text.as_bytes().get(end - 1) != Some(&b'}')
    {
        return None;
    }
    let bytes = text.as_bytes();
    let limit = end - 1;
    let mut members = Vec::new();
    let mut position = yaml_flow_skip_trivia(text, start + 1, limit);
    while position < limit {
        if bytes[position] == b',' {
            position = yaml_flow_skip_trivia(text, position + 1, limit);
            continue;
        }
        let entry_start = position;
        let mut cursor = position;
        let mut quote: Option<u8> = None;
        let mut escaped = false;
        let mut depth = 0i32;
        let mut colon = None;
        let mut comma = None;
        let mut comment_before_colon = false;
        while cursor < limit {
            let byte = bytes[cursor];
            if escaped {
                escaped = false;
                cursor += 1;
                continue;
            }
            if let Some(active) = quote {
                if byte == b'\\' && active == b'"' {
                    escaped = true;
                } else if byte == active {
                    if active == b'\''
                        && bytes.get(cursor + 1) == Some(&b'\'')
                        && cursor + 1 < limit
                    {
                        cursor += 2;
                        continue;
                    }
                    quote = None;
                }
                cursor += 1;
                continue;
            }
            match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                b':' if depth == 0 && colon.is_none() => colon = Some(cursor),
                b',' if depth == 0 => {
                    comma = Some(cursor);
                    break;
                }
                b'#' if depth == 0
                    && (cursor == entry_start || bytes[cursor - 1].is_ascii_whitespace()) =>
                {
                    if colon.is_none() {
                        comment_before_colon = true;
                    }
                    while cursor < limit && !matches!(bytes[cursor], b'\r' | b'\n') {
                        cursor += 1;
                    }
                    continue;
                }
                _ => {}
            }
            cursor += 1;
        }
        if depth != 0 || quote.is_some() || comment_before_colon {
            return None;
        }
        let colon = colon?;
        let key = yaml_flow_unquote_key(&text[entry_start..colon])?;
        let entry_end = comma.unwrap_or(limit);
        let value_start = yaml_flow_skip_trivia(text, colon + 1, entry_end);
        if value_start >= entry_end {
            return None;
        }
        let value_end = yaml_flow_value_end(text, value_start, entry_end)?;
        members.push(YamlFlowMember {
            key,
            entry_start,
            value_start,
            value_end,
            comma,
        });
        if let Some(comma_pos) = comma {
            position = yaml_flow_skip_trivia(text, comma_pos + 1, limit);
        } else {
            break;
        }
    }
    Some(members)
}

fn yaml_flow_render_value(value: &Value, existing: Option<&str>) -> Result<String, AppError> {
    if let Some(raw) = existing {
        if !matches!(value, Value::Object(_) | Value::Array(_)) {
            return Ok(yaml_scalar_like(Some(raw), value));
        }
    }
    let anchor = existing
        .map(str::trim_start)
        .and_then(|trimmed| trimmed.strip_prefix('&'))
        .and_then(|rest| {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (end > 0).then(|| format!("&{} ", &rest[..end]))
        })
        .unwrap_or_default();
    let compact =
        serde_json::to_string(value).map_err(|_| config_error("cannot render YAML flow value"))?;
    Ok(format!("{anchor}{compact}"))
}

fn yaml_flow_value_is_nullish(raw: &str) -> bool {
    let mut trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('&') {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end == 0 || end == rest.len() {
            return false;
        }
        trimmed = rest[end..].trim_start();
    }
    matches!(trimmed.to_ascii_lowercase().as_str(), "null" | "~" | "[]")
}

fn yaml_flow_edit(
    text: &str,
    start: usize,
    end: usize,
    path: &[String],
    value: Option<&Value>,
) -> Result<Option<String>, AppError> {
    if path.is_empty() {
        return Ok(None);
    }
    let Some(members) = yaml_flow_members(text, start, end) else {
        return Ok(None);
    };
    if let Some(index) = members.iter().position(|member| member.key == path[0]) {
        let member = &members[index];
        if path.len() == 1 {
            if let Some(value) = value {
                let existing = &text[member.value_start..member.value_end];
                let rendered = yaml_flow_render_value(value, Some(existing))?;
                return Ok(Some(replace_range(
                    text,
                    member.value_start,
                    member.value_end,
                    &rendered,
                )));
            }
            let mut edits = Vec::new();
            if index + 1 == members.len() && index > 0 {
                if let Some(comma) = members[index - 1].comma {
                    edits.push((comma, comma + 1, String::new()));
                }
            }
            let remove_end = member.comma.map_or(member.value_end, |comma| comma + 1);
            edits.push((member.entry_start, remove_end, String::new()));
            return Ok(Some(apply_edits(text, edits)));
        }
        if text.as_bytes().get(member.value_start) == Some(&b'{') {
            let Some(close) = yaml_flow_mapping_close(text, member.value_start) else {
                return Ok(None);
            };
            if close + 1 != member.value_end {
                return Ok(None);
            }
            if let Some(updated) =
                yaml_flow_edit(text, member.value_start, close + 1, &path[1..], value)?
            {
                return Ok(Some(updated));
            }
            return Ok(None);
        }
        let existing = &text[member.value_start..member.value_end];
        if let Some(value) = value {
            if yaml_flow_value_is_nullish(existing) {
                let mut nested = value.clone();
                for segment in path[1..].iter().rev() {
                    let mut object = Map::new();
                    object.insert(segment.clone(), nested);
                    nested = Value::Object(object);
                }
                let rendered = yaml_flow_render_value(&nested, Some(existing))?;
                return Ok(Some(replace_range(
                    text,
                    member.value_start,
                    member.value_end,
                    &rendered,
                )));
            }
        }
        return Ok(None);
    }
    let Some(value) = value else {
        return Ok(None);
    };
    let mut nested = value.clone();
    for segment in path[1..].iter().rev() {
        let mut object = Map::new();
        object.insert(segment.clone(), nested);
        nested = Value::Object(object);
    }
    let rendered = yaml_flow_render_value(&nested, None)?;
    let member = format!("{}: {rendered}", yaml_render_key(&path[0]));
    let (position, insertion) = if let Some(last) = members.last() {
        if let Some(comma) = last.comma {
            (comma + 1, format!(" {member}"))
        } else {
            (last.value_end, format!(", {member}"))
        }
    } else {
        (end - 1, member)
    };
    Ok(Some(insert_at(text, position, &insertion)))
}

fn yaml_expanded_value_span(text: &str, span: sms_config::yaml_doc::ByteSpan) -> (usize, usize) {
    let raw = &text[span.start..span.end];
    let (offset, _) = yaml_value_after_properties(raw);
    let start = span.start + offset;
    if text.as_bytes().get(start) == Some(&b'{') {
        if let Some(close) = yaml_flow_mapping_close(text, start) {
            return (start, close + 1);
        }
    }
    (span.start, span.end)
}

fn yaml_set_in_flow_ancestor(
    text: &str,
    existing_root: &Value,
    path: &[String],
    value: &Value,
    max_ancestor_len: usize,
) -> Result<Option<String>, AppError> {
    if path.len() < 2 || max_ancestor_len == 0 {
        return Ok(None);
    }
    let document = YamlSpanDocument::new(text)?;
    let upper = max_ancestor_len.min(path.len() - 1);
    for ancestor_len in (1..=upper).rev() {
        let ancestor_refs: Vec<&str> = path[..ancestor_len].iter().map(String::as_str).collect();
        let Some(span) = document.value_span(&ancestor_refs) else {
            continue;
        };
        let (start, end) = yaml_expanded_value_span(text, span);
        let raw_trimmed = text[start..end].trim();
        if !raw_trimmed.starts_with('{') {
            if raw_trimmed.starts_with('[') {
                return Err(config_error("YAML path parent is not a mapping"));
            }
            continue;
        }
        if let Some(updated) = yaml_flow_edit(text, start, end, &path[ancestor_len..], Some(value))?
        {
            return Ok(Some(updated));
        }
        let Some(mut base) = yaml_path_get(existing_root, &path[..ancestor_len]).cloned() else {
            continue;
        };
        if base.as_object().is_none() {
            return Err(config_error("YAML path parent is not a mapping"));
        }
        base = yaml_expected_set(base, &path[ancestor_len..], value)?;
        let replacement = serde_json::to_string(&base)
            .map_err(|_| config_error("cannot render YAML flow mapping"))?;
        return Ok(Some(replace_range(text, start, end, &replacement)));
    }
    Ok(None)
}

fn yaml_replace_root_flow(
    text: &str,
    existing_root: &Value,
    path: &[String],
    value: &Value,
) -> Result<Option<String>, AppError> {
    let Some(open) = yaml_root_flow_open(text) else {
        return Ok(None);
    };
    let close = yaml_flow_mapping_close(text, open)
        .ok_or_else(|| config_error("unterminated YAML flow mapping"))?;
    if let Some(updated) = yaml_flow_edit(text, open, close + 1, path, Some(value))? {
        return Ok(Some(updated));
    }
    let updated = yaml_expected_set(existing_root.clone(), path, value)?;
    let replacement = serde_json::to_string(&updated)
        .map_err(|_| config_error("cannot render YAML flow mapping"))?;
    Ok(Some(replace_range(text, open, close + 1, &replacement)))
}

fn yaml_insert_flow_root_member(
    text: &str,
    open: usize,
    path: &[String],
    value: &Value,
) -> Result<String, AppError> {
    let close = yaml_flow_mapping_close(text, open)
        .ok_or_else(|| config_error("unterminated YAML flow mapping"))?;
    let key = path
        .first()
        .ok_or_else(|| invalid_argument("YAML path must not be empty"))?;
    let mut nested = value.clone();
    for segment in path.iter().skip(1).rev() {
        let mut object = Map::new();
        object.insert(segment.clone(), nested);
        nested = Value::Object(object);
    }
    let value_text = serde_json::to_string(&nested)
        .map_err(|_| config_error("cannot render YAML flow value"))?;
    let member = format!("{}: {value_text}", yaml_render_key(key));
    let inner = &text[open + 1..close];
    let has_content = !inner.trim().is_empty()
        && !inner
            .lines()
            .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'));
    let insertion = if has_content {
        format!(", {member}")
    } else {
        member
    };
    Ok(insert_at(text, close, &insertion))
}

fn yaml_insert_yaml_block(
    text: &str,
    missing: &[String],
    value: &Value,
    parent_path: &[String],
    eol: &str,
) -> Result<String, AppError> {
    if parent_path.is_empty() {
        let block = yaml_render_mapping_chain(missing, value, 0, eol);
        if text.is_empty() {
            return Ok(block);
        }
        if text.ends_with('\n') {
            return Ok(format!("{text}{block}"));
        }
        return Ok(format!("{text}{eol}{block}"));
    }
    let info = yaml_mapping_block_info(text, parent_path)
        .ok_or_else(|| config_error("cannot locate YAML parent mapping"))?;
    let nested = yaml_render_mapping_chain(missing, value, info.child_indent, eol);
    let insertion = if text[..info.last_content_end].ends_with('\n') {
        nested
    } else {
        format!("{eol}{nested}")
    };
    Ok(insert_at(text, info.last_content_end, &insertion))
}

fn yaml_mark_empty_mapping_header(text: &str, path: &[String]) -> Option<String> {
    let info = yaml_mapping_block_info(text, path)?;
    let raw = &text[info.line_start..info.content_end];
    let colon = yaml_find_colon(raw)?;
    let after_colon = &raw[colon + 1..];
    let trimmed = after_colon.trim_start();
    let insert_offset = if let Some(rest) = trimmed.strip_prefix('&') {
        let leading = after_colon.len() - trimmed.len();
        let anchor_len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if anchor_len == 0 {
            return None;
        }
        colon + 1 + leading + 1 + anchor_len
    } else if trimmed.is_empty() || trimmed.starts_with('#') {
        colon + 1
    } else {
        return None;
    };
    Some(insert_at(text, info.line_start + insert_offset, " {}"))
}

pub(crate) fn yaml_remove_path(text: &str, path: &[String]) -> Result<String, AppError> {
    if path.is_empty() {
        return Err(invalid_argument("YAML path must not be empty"));
    }
    validate_yaml(text).map_err(|_| config_error("invalid YAML document"))?;
    let existing_root = parse_yaml_document(text)?;
    if yaml_path_get(&existing_root, path).is_none() {
        return Ok(text.to_string());
    }
    let mut expected_root = existing_root.clone();
    yaml_remove_from_value(&mut expected_root, path);
    let refs: Vec<&str> = path.iter().map(String::as_str).collect();
    let document = YamlSpanDocument::new(text)?;
    let block_info = yaml_mapping_block_info(text, path);
    let has_block_children = block_info
        .as_ref()
        .is_some_and(|info| info.last_content_end > info.line_end);
    let empties_parent = path.len() > 1
        && yaml_path_get(&existing_root, &path[..path.len() - 1]).is_some_and(Value::is_object)
        && yaml_path_get(&expected_root, &path[..path.len() - 1])
            .and_then(Value::as_object)
            .is_some_and(Map::is_empty);
    let mut updated = if has_block_children {
        block_info.map(|info| replace_range(text, info.line_start, info.last_content_end, ""))
    } else {
        document.remove_key(&refs)?
    };
    if updated.is_none() {
        updated = yaml_remove_in_flow_ancestor(text, &existing_root, path)?;
    }
    if updated.is_none() {
        updated = yaml_replace_root_flow_removed(text, &expected_root, path)?;
    }
    if updated.is_none() {
        if let Some(info) = yaml_mapping_block_info(text, path) {
            updated = Some(replace_range(
                text,
                info.line_start,
                info.last_content_end,
                "",
            ));
        }
    }
    let Some(mut updated) = updated else {
        return Err(config_error("cannot locate YAML value to remove"));
    };
    validate_yaml(&updated).map_err(|_| config_error("invalid YAML render result"))?;
    let mut parsed = parse_yaml_document(&updated)?;
    if parsed != expected_root && empties_parent {
        if let Some(fixed) = yaml_mark_empty_mapping_header(&updated, &path[..path.len() - 1]) {
            if validate_yaml(&fixed).is_ok() {
                updated = fixed;
                parsed = parse_yaml_document(&updated)?;
            }
        }
    }
    if parsed != expected_root {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "YAML semantic validation failed",
        ));
    }
    Ok(updated)
}

fn yaml_remove_from_value(value: &mut Value, path: &[String]) {
    if path.is_empty() {
        return;
    }
    if let Some(object) = value.as_object_mut() {
        if path.len() == 1 {
            object.remove(&path[0]);
        } else if let Some(child) = object.get_mut(&path[0]) {
            yaml_remove_from_value(child, &path[1..]);
        }
    }
}

fn yaml_remove_in_flow_ancestor(
    text: &str,
    existing_root: &Value,
    path: &[String],
) -> Result<Option<String>, AppError> {
    if path.len() < 2 {
        return Ok(None);
    }
    let document = YamlSpanDocument::new(text)?;
    for ancestor_len in (1..path.len()).rev() {
        let ancestor_refs: Vec<&str> = path[..ancestor_len].iter().map(String::as_str).collect();
        let Some(span) = document.value_span(&ancestor_refs) else {
            continue;
        };
        let (start, end) = yaml_expanded_value_span(text, span);
        if text.as_bytes().get(start) != Some(&b'{') {
            continue;
        }
        if let Some(updated) = yaml_flow_edit(text, start, end, &path[ancestor_len..], None)? {
            return Ok(Some(updated));
        }
        let Some(mut base) = yaml_path_get(existing_root, &path[..ancestor_len]).cloned() else {
            continue;
        };
        if base.as_object().is_none() {
            continue;
        }
        yaml_remove_from_value(&mut base, &path[ancestor_len..]);
        let replacement = serde_json::to_string(&base)
            .map_err(|_| config_error("cannot render YAML flow mapping"))?;
        return Ok(Some(replace_range(text, start, end, &replacement)));
    }
    Ok(None)
}

fn yaml_replace_root_flow_removed(
    text: &str,
    expected_root: &Value,
    path: &[String],
) -> Result<Option<String>, AppError> {
    let Some(open) = yaml_root_flow_open(text) else {
        return Ok(None);
    };
    let close = yaml_flow_mapping_close(text, open)
        .ok_or_else(|| config_error("unterminated YAML flow mapping"))?;
    if let Some(updated) = yaml_flow_edit(text, open, close + 1, path, None)? {
        return Ok(Some(updated));
    }
    let compact = serde_json::to_string(expected_root)
        .map_err(|_| config_error("cannot render YAML flow document"))?;
    Ok(Some(replace_range(text, open, close + 1, &compact)))
}

fn yaml_remove_auth_header(
    text: &str,
    existing: &Value,
    base_path: &[String],
) -> Result<String, AppError> {
    let Some(headers) = existing.get("headers").and_then(Value::as_object) else {
        return Ok(text.to_string());
    };
    if !headers.contains_key("Authorization") {
        return Ok(text.to_string());
    }
    let mut path = base_path.to_vec();
    path.push("headers".to_string());
    if headers.len() > 1 {
        path.push("Authorization".to_string());
    }
    yaml_remove_path(text, &path)
}

fn patch_yaml_entry(
    original: &str,
    existing: &Value,
    base_path: &[String],
    spec: &EntrySpec,
) -> Result<String, AppError> {
    let mut updated = original.to_string();
    let child_path = |field: &str| {
        let mut path = base_path.to_vec();
        path.push(field.to_string());
        path
    };
    if entry_is_stdio(spec) {
        let command = required_command(spec).map_err(AppError::from)?;
        if existing.get("command").and_then(Value::as_str) != Some(command) {
            updated = yaml_set_path(
                &updated,
                &child_path("command"),
                &Value::String(command.to_string()),
            )?;
        }
        if spec.args.is_empty() {
            let should_remove = match existing.get("args") {
                None | Some(Value::Null) => false,
                Some(Value::Array(items)) => !items.is_empty(),
                Some(_) => true,
            };
            if should_remove {
                updated = yaml_remove_path(&updated, &child_path("args"))?;
            }
        } else {
            let args_match = existing
                .get("args")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.len() == spec.args.len()
                        && items
                            .iter()
                            .filter_map(Value::as_str)
                            .eq(spec.args.iter().map(String::as_str))
                });
            if !args_match {
                updated = yaml_set_path(
                    &updated,
                    &child_path("args"),
                    &Value::Array(spec.args.iter().cloned().map(Value::String).collect()),
                )?;
            }
        }
    } else {
        let url = required_url(spec).map_err(AppError::from)?;
        if existing.get("url").and_then(Value::as_str) != Some(url) {
            updated = yaml_set_path(
                &updated,
                &child_path("url"),
                &Value::String(url.to_string()),
            )?;
        }
        match auth_header_value(spec).map_err(AppError::from)? {
            Some(header) => {
                if existing
                    .get("headers")
                    .is_some_and(|headers| !headers.is_object())
                {
                    updated = yaml_set_path(
                        &updated,
                        &child_path("headers"),
                        &Value::Object(Map::new()),
                    )?;
                }
                if entry_header_authorization(existing) != Some(header.as_str()) {
                    let mut header_path = child_path("headers");
                    header_path.push("Authorization".to_string());
                    updated = yaml_set_path(&updated, &header_path, &Value::String(header))?;
                }
            }
            None => {
                updated = yaml_remove_auth_header(&updated, existing, base_path)?;
            }
        }
    }
    if let Some(entry_type) = spec_entry_type(spec) {
        if existing.get("type").and_then(Value::as_str) != Some(entry_type) {
            updated = yaml_set_path(
                &updated,
                &child_path("type"),
                &Value::String(entry_type.to_string()),
            )?;
        }
    }
    Ok(updated)
}

fn render_yaml_entry(
    original: &str,
    key_path: &[String],
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    let desired_entry = entry_json(spec)?;
    let key_path = if key_path.is_empty() {
        vec!["mcp_servers".to_string()]
    } else {
        key_path.to_vec()
    };
    if original.trim().is_empty() {
        let mut map = Map::new();
        map.insert(spec.name.clone(), desired_entry);
        let mut value = Value::Object(map);
        for segment in key_path.iter().rev() {
            let mut parent = Map::new();
            parent.insert(segment.clone(), value);
            value = Value::Object(parent);
        }
        if let Some((style, var)) = root_env_value(spec, ConfigFormat::Yaml) {
            if let Some(object) = value.as_object_mut() {
                let mut env_map = object
                    .get(&style)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                env_map.insert(var, Value::String(spec.auth.evaluated_token.clone()));
                object.insert(style, Value::Object(env_map));
            }
        }
        let eol = detect_eol(original);
        let rendered =
            prepend_preserved_whitespace(original, yaml_render_value_block(&value, 0, eol), eol);
        validate_config_text("yaml", &rendered)
            .map_err(|_| RenderError::Invalid("rendered YAML failed validation".to_string()))?;
        return Ok(rendered);
    }
    validate_config_text("yaml", original)
        .map_err(|_| RenderError::Invalid("invalid YAML configuration".to_string()))?;
    let root = parse_yaml_document(original)
        .map_err(|_| RenderError::Invalid("invalid YAML configuration".to_string()))?;
    let mut path = key_path.clone();
    path.push(spec.name.clone());
    let existing_entry = if let Some(existing) = yaml_path_get(&root, &path) {
        if let Some(message) = entry_conflict(Some(existing), spec) {
            return Err(RenderError::Conflict(message));
        }
        Some(existing.clone())
    } else {
        None
    };
    let mut rendered = match existing_entry.as_ref() {
        Some(existing) if existing.is_object() => {
            patch_yaml_entry(original, existing, &path, spec)?
        }
        _ => yaml_set_path(original, &path, &desired_entry)?,
    };
    if let Some((style, var)) = root_env_value(spec, ConfigFormat::Yaml) {
        rendered = yaml_set_path(
            &rendered,
            &[style, var],
            &Value::String(spec.auth.evaluated_token.clone()),
        )?;
    }
    validate_config_text("yaml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered YAML failed validation".to_string()))?;
    Ok(rendered)
}

fn remove_yaml_entries(
    original: &str,
    key_path: &[String],
    keys: &[String],
) -> Result<String, RenderError> {
    if original.trim().is_empty() || keys.is_empty() {
        return Ok(original.to_string());
    }
    validate_config_text("yaml", original)
        .map_err(|_| RenderError::Invalid("invalid YAML configuration".to_string()))?;
    let root = parse_yaml_document(original)
        .map_err(|_| RenderError::Invalid("invalid YAML configuration".to_string()))?;
    let mut current = &root;
    for segment in key_path {
        let Some(child) = current.get(segment) else {
            return Ok(original.to_string());
        };
        if child.is_null() {
            return Ok(original.to_string());
        }
        current = child;
    }
    let Some(servers) = current.as_object() else {
        return Err(RenderError::Invalid(
            "configured MCP key is not an object".to_string(),
        ));
    };
    let targets: Vec<String> = keys
        .iter()
        .filter(|key| servers.contains_key(key.as_str()))
        .cloned()
        .collect();
    if targets.is_empty() {
        return Ok(original.to_string());
    }
    let mut rendered = original.to_string();
    for target in targets {
        let mut path = key_path.to_vec();
        path.push(target);
        rendered = yaml_remove_path(&rendered, &path).map_err(RenderError::from)?;
    }
    validate_config_text("yaml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered YAML failed validation".to_string()))?;
    Ok(rendered)
}

// ---------------------------------------------------------------------------
// TOML / Reasonix TOML
// ---------------------------------------------------------------------------

fn toml_item_table_like(item: &Item) -> Option<&dyn TableLike> {
    match item {
        Item::Table(table) => Some(table),
        Item::Value(TomlValue::InlineTable(table)) => Some(table),
        _ => None,
    }
}

fn toml_item_table_like_mut(item: &mut Item) -> Option<&mut dyn TableLike> {
    match item {
        Item::Table(table) => Some(table),
        Item::Value(TomlValue::InlineTable(table)) => Some(table),
        _ => None,
    }
}

fn toml_lookup<'a>(root: &'a Table, path: &[String]) -> Option<&'a dyn TableLike> {
    let mut current: &dyn TableLike = root;
    for segment in path {
        let item = current.get(segment)?;
        current = toml_item_table_like(item)?;
    }
    Some(current)
}

fn toml_descend<'a>(
    current: &'a mut dyn TableLike,
    path: &[String],
) -> Result<&'a mut dyn TableLike, RenderError> {
    if path.is_empty() {
        return Ok(current);
    }
    let item = current.entry(&path[0]).or_insert(Item::Table(Table::new()));
    let next = toml_item_table_like_mut(item).ok_or_else(|| {
        RenderError::Invalid(format!("TOML path segment {:?} is not a table", path[0]))
    })?;
    toml_descend(next, &path[1..])
}

fn toml_ensure_container<'a>(
    document: &'a mut DocumentMut,
    path: &[String],
) -> Result<&'a mut dyn TableLike, RenderError> {
    let mut current: &mut dyn TableLike = document.as_table_mut();
    for (index, segment) in path.iter().enumerate() {
        let is_last = index + 1 == path.len();
        let item = current.entry(segment).or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(!is_last);
            Item::Table(table)
        });
        current = toml_item_table_like_mut(item).ok_or_else(|| {
            RenderError::Invalid(format!("TOML path segment {segment:?} is not a table"))
        })?;
    }
    Ok(current)
}

fn toml_get_string(table: &dyn TableLike, key: &str) -> Option<String> {
    table
        .get(key)
        .and_then(Item::as_value)
        .and_then(TomlValue::as_str)
        .map(str::to_string)
}

fn toml_get_string_list(table: &dyn TableLike, key: &str) -> Option<Vec<String>> {
    let array = table.get(key)?.as_array()?;
    let mut values = Vec::new();
    for value in array.iter() {
        values.push(value.as_str()?.to_string());
    }
    Some(values)
}

fn toml_insert_preserving_decor(table: &mut dyn TableLike, key: &str, mut item: Item) {
    if let Some(existing) = table.get_mut(key) {
        if let (Some(old_value), Some(new_value)) = (existing.as_value(), item.as_value_mut()) {
            *new_value.decor_mut() = old_value.decor().clone();
        }
        *existing = item;
    } else {
        table.insert(key, item);
    }
}

fn toml_set_string(table: &mut dyn TableLike, key: &str, value: &str) {
    toml_insert_preserving_decor(table, key, toml_edit::value(value));
}

fn toml_set_string_array(table: &mut dyn TableLike, key: &str, values: &[String]) {
    let mut array = TomlArray::new();
    for value in values {
        array.push(value.as_str());
    }
    toml_insert_preserving_decor(table, key, Item::Value(TomlValue::Array(array)));
}

fn toml_header_authorization(table: &dyn TableLike) -> Option<String> {
    let item = table.get("http_headers")?;
    let headers = toml_item_table_like(item)?;
    toml_get_string(headers, "Authorization")
}

fn toml_remove_header(table: &mut dyn TableLike, table_key: &str, header: &str) {
    let remove_whole = if let Some(item) = table.get_mut(table_key) {
        match item {
            Item::Table(headers) => {
                headers.remove(header);
                headers.is_empty()
            }
            Item::Value(TomlValue::InlineTable(headers)) => {
                headers.remove(header);
                headers.is_empty()
            }
            _ => false,
        }
    } else {
        false
    };
    if remove_whole {
        table.remove(table_key);
    }
}

fn toml_remove_authorization(table: &mut dyn TableLike) {
    toml_remove_header(table, "http_headers", "Authorization");
}

fn toml_set_authorization(table: &mut dyn TableLike, header: &str) {
    if let Some(item) = table.get_mut("http_headers") {
        match item {
            Item::Table(headers) => {
                toml_insert_preserving_decor(headers, "Authorization", toml_edit::value(header));
                return;
            }
            Item::Value(TomlValue::InlineTable(headers)) => {
                toml_insert_preserving_decor(headers, "Authorization", toml_edit::value(header));
                return;
            }
            _ => {}
        }
    }
    let mut inline = InlineTable::new();
    inline.insert("Authorization", toml_edit::Value::from(header));
    table.insert("http_headers", Item::Value(TomlValue::InlineTable(inline)));
}

fn toml_expected_authorization(spec: &EntrySpec) -> Result<Option<String>, RenderError> {
    let mode = auth_mode(spec)?;
    if mode == AuthMode::Token {
        return Ok((!spec.auth.token.trim().is_empty())
            .then(|| format!("Bearer {}", spec.auth.token.trim())));
    }
    if let Some(message) = auth_reference_error(spec) {
        return Err(RenderError::Unsupported(message));
    }
    Ok(None)
}

fn toml_expected_env_var(spec: &EntrySpec) -> Option<String> {
    let mode = auth_mode(spec).ok()?;
    if mode == AuthMode::Token {
        return None;
    }
    let var = env_var_for(&spec.auth, "");
    (!var.is_empty()).then_some(var)
}

fn toml_entry_matches(table: &dyn TableLike, spec: &EntrySpec) -> Result<bool, RenderError> {
    if entry_is_stdio(spec) {
        let command = required_command(spec)?;
        let args = toml_get_string_list(table, "args").unwrap_or_default();
        return Ok(
            toml_get_string(table, "command").as_deref() == Some(command)
                && args == spec.args
                && table.get("url").is_none(),
        );
    }
    let url = required_url(spec)?;
    if toml_get_string(table, "url").as_deref() != Some(url) {
        return Ok(false);
    }
    let mode = auth_mode(spec)?;
    if mode == AuthMode::Token {
        let expected = toml_expected_authorization(spec)?;
        if toml_header_authorization(table) != expected {
            return Ok(false);
        }
        if table.get("bearer_token_env_var").is_some() {
            return Ok(false);
        }
        return Ok(true);
    }
    let expected_var = toml_expected_env_var(spec).ok_or_else(|| {
        RenderError::Unsupported(
            "reference auth mode has no valid environment variable name".to_string(),
        )
    })?;
    Ok(
        toml_get_string(table, "bearer_token_env_var").as_deref() == Some(expected_var.as_str())
            && toml_header_authorization(table).is_none(),
    )
}

fn toml_apply_entry(
    table: &mut dyn TableLike,
    spec: &EntrySpec,
    existing: bool,
) -> Result<(), RenderError> {
    if entry_is_stdio(spec) {
        if existing && table.get("url").is_some() {
            return Err(RenderError::Conflict(format!(
                "`{}` is occupied by an HTTP entry; remove it before writing a stdio endpoint",
                spec.name
            )));
        }
        toml_set_string(table, "command", required_command(spec)?);
        if spec.args.is_empty() {
            table.remove("args");
        } else {
            toml_set_string_array(table, "args", &spec.args);
        }
        table.remove("url");
        table.remove("http_headers");
        table.remove("bearer_token_env_var");
        return Ok(());
    }
    if existing && (table.get("command").is_some() || table.get("args").is_some()) {
        return Err(RenderError::Conflict(format!(
            "`{}` is occupied by a stdio entry; remove it before writing an HTTP endpoint",
            spec.name
        )));
    }
    if let Some(entry_type) = spec
        .entry_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        toml_set_string(table, "type", entry_type);
    }
    toml_set_string(table, "url", required_url(spec)?);
    let mode = auth_mode(spec)?;
    if mode == AuthMode::Token {
        table.remove("bearer_token_env_var");
        match toml_expected_authorization(spec)? {
            Some(header) => toml_set_authorization(table, &header),
            None => toml_remove_authorization(table),
        }
    } else {
        if let Some(message) = auth_reference_error(spec) {
            return Err(RenderError::Unsupported(message));
        }
        let var = toml_expected_env_var(spec).ok_or_else(|| {
            RenderError::Unsupported(
                "reference auth mode has no valid environment variable name".to_string(),
            )
        })?;
        toml_set_string(table, "bearer_token_env_var", &var);
        toml_remove_authorization(table);
    }
    Ok(())
}

fn render_toml_entry(
    original: &str,
    key_path: &[String],
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    let existed = !original.trim().is_empty();
    if existed {
        validate_config_text("toml", original)
            .map_err(|_| RenderError::Invalid("invalid TOML configuration".to_string()))?;
    }
    let path = if key_path.is_empty() {
        vec!["mcp_servers".to_string()]
    } else {
        key_path.to_vec()
    };
    if existed {
        if let Ok(document) = original.parse::<DocumentMut>() {
            if let Some(container) = toml_lookup(document.as_table(), &path) {
                if let Some(item) = container.get(&spec.name) {
                    let table = toml_item_table_like(item).ok_or_else(|| {
                        RenderError::Invalid(format!("TOML entry {:?} is not a table", spec.name))
                    })?;
                    if toml_entry_matches(table, spec)? {
                        return Ok(original.to_string());
                    }
                }
            }
        }
    }
    let mut document = if existed {
        original
            .parse::<DocumentMut>()
            .map_err(|_| RenderError::Invalid("invalid TOML configuration".to_string()))?
    } else {
        DocumentMut::new()
    };
    let container = toml_ensure_container(&mut document, &path)?;
    let existing = container.get(&spec.name).is_some();
    let item = container
        .entry(&spec.name)
        .or_insert(Item::Table(Table::new()));
    let table = toml_item_table_like_mut(item).ok_or_else(|| {
        RenderError::Invalid(format!("TOML entry {:?} is not a table", spec.name))
    })?;
    toml_apply_entry(table, spec, existing)?;
    let rendered = restore_toml_crlf(document.to_string(), original);
    let rendered = if existed {
        rendered
    } else {
        prepend_preserved_whitespace(original, rendered, detect_eol(original))
    };
    validate_config_text("toml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered TOML failed validation".to_string()))?;
    Ok(rendered)
}

fn toml_remove_entries(
    original: &str,
    key_path: &[String],
    keys: &[String],
) -> Result<String, RenderError> {
    if original.trim().is_empty() || keys.is_empty() {
        return Ok(original.to_string());
    }
    validate_config_text("toml", original)
        .map_err(|_| RenderError::Invalid("invalid TOML configuration".to_string()))?;
    let path = if key_path.is_empty() {
        vec!["mcp_servers".to_string()]
    } else {
        key_path.to_vec()
    };
    let mut document = original
        .parse::<DocumentMut>()
        .map_err(|_| RenderError::Invalid("invalid TOML configuration".to_string()))?;
    let changed = {
        let Some(container) = toml_lookup(document.as_table(), &path) else {
            return Ok(original.to_string());
        };
        keys.iter().any(|key| container.contains_key(key))
    };
    if !changed {
        return Ok(original.to_string());
    }
    let container = toml_descend(document.as_table_mut(), &path)
        .map_err(|_| RenderError::Invalid("configured TOML path is not a table".to_string()))?;
    for key in keys {
        container.remove(key);
    }
    let rendered = restore_toml_crlf(document.to_string(), original);
    validate_config_text("toml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered TOML failed validation".to_string()))?;
    Ok(rendered)
}

/// `toml_edit` preserves string contents but normalizes document-level line
/// endings to LF. Restore CRLF outside string literals when the original file
/// used CRLF, without changing line breaks inside multi-line strings.
fn restore_toml_crlf(rendered: String, original: &str) -> String {
    if !original.contains("\r\n") {
        return rendered;
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum State {
        Normal,
        Comment,
        Basic,
        Literal,
        MultiBasic,
        MultiLiteral,
    }

    let bytes = rendered.as_bytes();
    let mut output = String::with_capacity(rendered.len() + rendered.matches('\n').count());
    let mut state = State::Normal;
    let mut index = 0usize;
    while index < bytes.len() {
        let remaining = &rendered[index..];
        match state {
            State::Normal => {
                if remaining.starts_with("\"\"\"") {
                    output.push_str("\"\"\"");
                    index += 3;
                    state = State::MultiBasic;
                } else if remaining.starts_with("'''") {
                    output.push_str("'''");
                    index += 3;
                    state = State::MultiLiteral;
                } else if bytes[index] == b'"' {
                    output.push('"');
                    index += 1;
                    state = State::Basic;
                } else if bytes[index] == b'\'' {
                    output.push('\'');
                    index += 1;
                    state = State::Literal;
                } else if bytes[index] == b'#' {
                    output.push('#');
                    index += 1;
                    state = State::Comment;
                } else if remaining.starts_with("\r\n") {
                    output.push_str("\r\n");
                    index += 2;
                } else if bytes[index] == b'\n' {
                    output.push_str("\r\n");
                    index += 1;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
            State::Comment => {
                if remaining.starts_with("\r\n") {
                    output.push_str("\r\n");
                    index += 2;
                    state = State::Normal;
                } else if bytes[index] == b'\n' {
                    output.push_str("\r\n");
                    index += 1;
                    state = State::Normal;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
            State::Basic => {
                if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    output.push('\\');
                    index += 1;
                    let ch = rendered[index..].chars().next().expect("escape target");
                    output.push(ch);
                    index += ch.len_utf8();
                } else if bytes[index] == b'"' {
                    output.push('"');
                    index += 1;
                    state = State::Normal;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
            State::Literal => {
                if bytes[index] == b'\'' {
                    output.push('\'');
                    index += 1;
                    state = State::Normal;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
            State::MultiBasic => {
                if remaining.starts_with("\"\"\"") {
                    output.push_str("\"\"\"");
                    index += 3;
                    state = State::Normal;
                } else if bytes[index] == b'\\' && index + 1 < bytes.len() {
                    output.push('\\');
                    index += 1;
                    if rendered[index..].starts_with("\r\n") {
                        output.push_str("\r\n");
                        index += 2;
                    } else {
                        let ch = rendered[index..].chars().next().expect("escape target");
                        output.push(ch);
                        index += ch.len_utf8();
                    }
                } else if remaining.starts_with("\r\n") {
                    output.push_str("\r\n");
                    index += 2;
                } else if bytes[index] == b'\n' {
                    output.push('\n');
                    index += 1;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
            State::MultiLiteral => {
                if remaining.starts_with("'''") {
                    output.push_str("'''");
                    index += 3;
                    state = State::Normal;
                } else if remaining.starts_with("\r\n") {
                    output.push_str("\r\n");
                    index += 2;
                } else if bytes[index] == b'\n' {
                    output.push('\n');
                    index += 1;
                } else {
                    let ch = remaining.chars().next().expect("non-empty slice");
                    output.push(ch);
                    index += ch.len_utf8();
                }
            }
        }
    }
    output
}

fn reasonix_toml_table_matches(
    table: &dyn TableLike,
    spec: &EntrySpec,
) -> Result<bool, RenderError> {
    if toml_get_string(table, "name").as_deref() != Some(spec.name.as_str()) {
        return Ok(false);
    }
    if entry_is_stdio(spec) {
        let args = toml_get_string_list(table, "args").unwrap_or_default();
        return Ok(
            toml_get_string(table, "command").as_deref() == Some(required_command(spec)?)
                && args == spec.args,
        );
    }
    if toml_get_string(table, "url").as_deref() != Some(required_url(spec)?) {
        return Ok(false);
    }
    if toml_get_string(table, "type").as_deref() != Some("http") {
        return Ok(false);
    }
    let expected_header = toml_expected_authorization(spec)?;
    let current = table
        .get("headers")
        .and_then(toml_item_table_like)
        .and_then(|headers| toml_get_string(headers, "Authorization"));
    Ok(current == expected_header)
}

fn reasonix_toml_apply(
    table: &mut dyn TableLike,
    spec: &EntrySpec,
    existing: bool,
) -> Result<(), RenderError> {
    if toml_get_string(table, "name").as_deref() != Some(spec.name.as_str()) {
        toml_set_string(table, "name", &spec.name);
    }
    if entry_is_stdio(spec) {
        table.remove("type");
        table.remove("url");
        if existing && table.get("command").is_none() && table.get("args").is_some() {
            table.remove("args");
        }
        toml_set_string(table, "command", required_command(spec)?);
        if spec.args.is_empty() {
            table.remove("args");
        } else {
            toml_set_string_array(table, "args", &spec.args);
        }
    } else {
        if existing && table.get("url").is_some() && table.get("command").is_some() {
            return Err(RenderError::Conflict(format!(
                "`{}` is occupied by a stdio plugin",
                spec.name
            )));
        }
        toml_set_string(table, "type", "http");
        toml_set_string(table, "url", required_url(spec)?);
        table.remove("command");
        table.remove("args");
    }
    match toml_expected_authorization(spec)? {
        Some(header) => {
            if let Some(item) = table.get_mut("headers") {
                if let Some(headers) = toml_item_table_like_mut(item) {
                    toml_insert_preserving_decor(
                        headers,
                        "Authorization",
                        toml_edit::value(header),
                    );
                    return Ok(());
                }
            }
            let mut inline = InlineTable::new();
            inline.insert("Authorization", toml_edit::Value::from(header));
            table.insert("headers", Item::Value(TomlValue::InlineTable(inline)));
        }
        None => {
            toml_remove_header(table, "headers", "Authorization");
        }
    }
    Ok(())
}

fn new_reasonix_toml_table(spec: &EntrySpec) -> Result<Table, RenderError> {
    let mut table = Table::new();
    toml_set_string(&mut table, "name", &spec.name);
    reasonix_toml_apply(&mut table, spec, false)?;
    Ok(table)
}

fn new_reasonix_toml_inline(spec: &EntrySpec) -> Result<InlineTable, RenderError> {
    let mut table = InlineTable::new();
    toml_set_string(&mut table, "name", &spec.name);
    reasonix_toml_apply(&mut table, spec, false)?;
    Ok(table)
}

fn render_reasonix_toml_entry(original: &str, spec: &EntrySpec) -> Result<String, RenderError> {
    let existed = !original.trim().is_empty();
    if existed {
        validate_config_text("reasonix_toml", original)
            .map_err(|_| RenderError::Invalid("invalid Reasonix TOML".to_string()))?;
    }
    let mut document = if existed {
        original
            .parse::<DocumentMut>()
            .map_err(|_| RenderError::Invalid("invalid Reasonix TOML".to_string()))?
    } else {
        DocumentMut::new()
    };
    if existed {
        if let Some(item) = document.get("plugins") {
            match item {
                Item::ArrayOfTables(array) => {
                    let matches: Vec<usize> = array
                        .iter()
                        .enumerate()
                        .filter_map(|(index, table)| {
                            (toml_get_string(table, "name").as_deref() == Some(spec.name.as_str()))
                                .then_some(index)
                        })
                        .collect();
                    if matches.len() > 1 {
                        return Err(RenderError::Invalid(
                            "duplicate canonical Reasonix plugins".to_string(),
                        ));
                    }
                    if let Some(index) = matches.first().copied() {
                        if reasonix_toml_table_matches(array.get(index).unwrap(), spec)? {
                            return Ok(original.to_string());
                        }
                    }
                }
                Item::Value(TomlValue::Array(array)) => {
                    let matches: Vec<usize> = array
                        .iter()
                        .enumerate()
                        .filter_map(|(index, value)| {
                            let TomlValue::InlineTable(table) = value else {
                                return None;
                            };
                            (toml_get_string(table, "name").as_deref() == Some(spec.name.as_str()))
                                .then_some(index)
                        })
                        .collect();
                    if matches.len() > 1 {
                        return Err(RenderError::Invalid(
                            "duplicate canonical Reasonix plugins".to_string(),
                        ));
                    }
                    if let Some(index) = matches.first().copied() {
                        if let TomlValue::InlineTable(table) = array.get(index).unwrap() {
                            if reasonix_toml_table_matches(table, spec)? {
                                return Ok(original.to_string());
                            }
                        }
                    }
                }
                _ => {
                    return Err(RenderError::Invalid(
                        "Reasonix plugins must be an array of tables".to_string(),
                    ));
                }
            }
        }
    }
    let plugins = document
        .entry("plugins")
        .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    match plugins {
        Item::ArrayOfTables(array) => {
            let found = array.iter().enumerate().find_map(|(index, table)| {
                (toml_get_string(table, "name").as_deref() == Some(spec.name.as_str()))
                    .then_some(index)
            });
            if let Some(index) = found {
                let table = array.get_mut(index).expect("index from iteration");
                reasonix_toml_apply(table, spec, true)?;
            } else {
                array.push(new_reasonix_toml_table(spec)?);
            }
        }
        Item::Value(TomlValue::Array(array)) => {
            let found = array.iter().enumerate().find_map(|(index, value)| {
                let TomlValue::InlineTable(table) = value else {
                    return None;
                };
                (toml_get_string(table, "name").as_deref() == Some(spec.name.as_str()))
                    .then_some(index)
            });
            if let Some(index) = found {
                let value = array.get_mut(index).expect("index from iteration");
                if let TomlValue::InlineTable(table) = value {
                    reasonix_toml_apply(table, spec, true)?;
                }
            } else {
                array.push(TomlValue::InlineTable(new_reasonix_toml_inline(spec)?));
            }
        }
        other => {
            *other = Item::ArrayOfTables(ArrayOfTables::new());
            if let Item::ArrayOfTables(array) = other {
                array.push(new_reasonix_toml_table(spec)?);
            }
        }
    }
    let rendered = restore_toml_crlf(document.to_string(), original);
    let rendered = if existed {
        rendered
    } else {
        prepend_preserved_whitespace(original, rendered, detect_eol(original))
    };
    validate_config_text("reasonix_toml", &rendered).map_err(|_| {
        RenderError::Invalid("rendered Reasonix TOML failed validation".to_string())
    })?;
    Ok(rendered)
}

fn remove_reasonix_toml_entries(original: &str, keys: &[String]) -> Result<String, RenderError> {
    if original.trim().is_empty() || keys.is_empty() {
        return Ok(original.to_string());
    }
    validate_config_text("reasonix_toml", original)
        .map_err(|_| RenderError::Invalid("invalid Reasonix TOML".to_string()))?;
    let mut document = original
        .parse::<DocumentMut>()
        .map_err(|_| RenderError::Invalid("invalid Reasonix TOML".to_string()))?;
    let targets: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let Some(plugins) = document.get_mut("plugins") else {
        return Ok(original.to_string());
    };
    let changed;
    match plugins {
        Item::ArrayOfTables(array) => {
            let remove: Vec<usize> = array
                .iter()
                .enumerate()
                .filter_map(|(index, table)| {
                    let name = toml_get_string(table, "name")?;
                    targets.contains(name.as_str()).then_some(index)
                })
                .collect();
            changed = !remove.is_empty();
            for index in remove.into_iter().rev() {
                array.remove(index);
            }
        }
        Item::Value(TomlValue::Array(array)) => {
            let remove: Vec<usize> = array
                .iter()
                .enumerate()
                .filter_map(|(index, value)| {
                    let TomlValue::InlineTable(table) = value else {
                        return None;
                    };
                    let name = toml_get_string(table, "name")?;
                    targets.contains(name.as_str()).then_some(index)
                })
                .collect();
            changed = !remove.is_empty();
            for index in remove.into_iter().rev() {
                array.remove(index);
            }
        }
        _ => {
            return Err(RenderError::Invalid(
                "Reasonix plugins must be an array of tables".to_string(),
            ));
        }
    }
    if !changed {
        return Ok(original.to_string());
    }
    let rendered = restore_toml_crlf(document.to_string(), original);
    validate_config_text("reasonix_toml", &rendered).map_err(|_| {
        RenderError::Invalid("rendered Reasonix TOML failed validation".to_string())
    })?;
    Ok(rendered)
}

// ---------------------------------------------------------------------------
// Cordis YAML
// ---------------------------------------------------------------------------

fn cordis_block_entries(text: &str) -> Vec<(usize, usize, Option<Value>)> {
    let lines = yaml_lines(text);
    let mut starts = Vec::new();
    for line in &lines {
        if line.indent == 0 {
            let raw = &text[line.start..line.content_end];
            if raw.starts_with("- ") || raw == "-" {
                starts.push(line.start);
            }
        }
    }
    let mut blocks = Vec::new();
    for (index, start) in starts.iter().copied().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(text.len());
        let parsed = parse_yaml_tolerant(&text[start..end]).ok();
        let entry = parsed.and_then(|value| {
            if let Value::Array(mut items) = value {
                (items.len() == 1).then(|| items.remove(0))
            } else {
                None
            }
        });
        blocks.push((start, end, entry));
    }
    blocks
}

fn cordis_empty_sequence_span(text: &str) -> Option<(usize, usize)> {
    if !matches!(
        parse_yaml_tolerant(text).ok(),
        Some(Value::Array(items)) if items.is_empty()
    ) {
        return None;
    }
    for line in yaml_lines(text) {
        let raw = &text[line.start..line.content_end];
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(rest) = trimmed.strip_prefix("[]") else {
            continue;
        };
        if rest
            .chars()
            .next()
            .is_some_and(|ch| !ch.is_whitespace() && ch != '#')
        {
            continue;
        }
        let start = line.start + (raw.len() - trimmed.len());
        let end = if rest.is_empty() && line.end > line.content_end {
            line.end
        } else {
            start + 2
        };
        return Some((start, end));
    }
    None
}

fn cordis_entry_server_name(entry: &Value) -> Option<&str> {
    entry
        .get("config")
        .and_then(Value::as_object)
        .and_then(|config| config.get("serverName"))
        .and_then(Value::as_str)
}

fn cordis_entry_id(entry: &Value) -> Option<&str> {
    entry.get("id").and_then(Value::as_str)
}

fn cordis_transport(spec: &EntrySpec) -> String {
    if entry_is_stdio(spec) {
        "stdio".to_string()
    } else if spec.transport.trim().is_empty() {
        "streamable-http".to_string()
    } else {
        spec.transport.clone()
    }
}

fn cordis_config_header_authorization(config: &Map<String, Value>) -> Option<&str> {
    config
        .get("headers")
        .and_then(Value::as_object)
        .and_then(|headers| headers.get("Authorization"))
        .and_then(Value::as_str)
}

fn cordis_entry_managed_match(entry: &Value, spec: &EntrySpec) -> Result<bool, RenderError> {
    let Some(config) = entry.get("config").and_then(Value::as_object) else {
        return Ok(false);
    };
    if config.get("serverName").and_then(Value::as_str) != Some(spec.name.as_str()) {
        return Ok(false);
    }
    let expected_transport = cordis_transport(spec);
    if config.get("transport").and_then(Value::as_str) != Some(expected_transport.as_str()) {
        return Ok(false);
    }
    if entry_is_stdio(spec) {
        if config.contains_key("url") {
            return Ok(false);
        }
        if config.get("command").and_then(Value::as_str) != Some(required_command(spec)?) {
            return Ok(false);
        }
        let args: Vec<String> = match config.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            Some(_) => return Ok(false),
        };
        return Ok(args == spec.args);
    }
    if config.contains_key("command") || config.contains_key("args") {
        return Ok(false);
    }
    if config.get("url").and_then(Value::as_str) != Some(required_url(spec)?) {
        return Ok(false);
    }
    let expected_header = auth_header_value(spec)?;
    Ok(cordis_config_header_authorization(config) == expected_header.as_deref())
}

fn cordis_mapping_view(block: &str) -> Option<(String, &'static str)> {
    if let Some(rest) = block.strip_prefix("- ") {
        let mut view = String::with_capacity(block.len());
        view.push_str("  ");
        view.push_str(rest);
        Some((view, "- "))
    } else if block == "-" || block.starts_with("-\r\n") || block.starts_with("-\n") {
        let mut view = String::with_capacity(block.len());
        view.push(' ');
        view.push_str(&block[1..]);
        Some((view, "-"))
    } else {
        None
    }
}

fn cordis_remove_auth_header(view: &str, config: &Map<String, Value>) -> Result<String, AppError> {
    let Some(headers) = config.get("headers").and_then(Value::as_object) else {
        return Ok(view.to_string());
    };
    if !headers.contains_key("Authorization") {
        return Ok(view.to_string());
    }
    let mut path = vec!["config".to_string(), "headers".to_string()];
    if headers.len() > 1 {
        path.push("Authorization".to_string());
    }
    yaml_remove_path(view, &path)
}

fn patch_cordis_entry(
    block: &str,
    existing: &Value,
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    let Some((mut view, marker)) = cordis_mapping_view(block) else {
        return Err(RenderError::Invalid(
            "cannot edit Cordis sequence entry".to_string(),
        ));
    };
    let Some(config) = existing.get("config").and_then(Value::as_object) else {
        return Err(RenderError::Invalid(
            "Cordis entry config must be a mapping".to_string(),
        ));
    };
    if config.get("serverName").and_then(Value::as_str) != Some(spec.name.as_str()) {
        view = yaml_set_path(
            &view,
            &["config".to_string(), "serverName".to_string()],
            &Value::String(spec.name.clone()),
        )?;
    }
    let expected_transport = cordis_transport(spec);
    if config.get("transport").and_then(Value::as_str) != Some(expected_transport.as_str()) {
        view = yaml_set_path(
            &view,
            &["config".to_string(), "transport".to_string()],
            &Value::String(expected_transport),
        )?;
    }
    if entry_is_stdio(spec) {
        if config.contains_key("url") {
            view = yaml_remove_path(&view, &["config".to_string(), "url".to_string()])?;
        }
        view = cordis_remove_auth_header(&view, config).map_err(RenderError::from)?;
        let command = required_command(spec)?;
        if config.get("command").and_then(Value::as_str) != Some(command) {
            view = yaml_set_path(
                &view,
                &["config".to_string(), "command".to_string()],
                &Value::String(command.to_string()),
            )?;
        }
        if spec.args.is_empty() {
            let should_remove = match config.get("args") {
                None | Some(Value::Null) => false,
                Some(Value::Array(items)) => !items.is_empty(),
                Some(_) => true,
            };
            if should_remove {
                view = yaml_remove_path(&view, &["config".to_string(), "args".to_string()])?;
            }
        } else {
            let args_match = config
                .get("args")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.len() == spec.args.len()
                        && items
                            .iter()
                            .filter_map(Value::as_str)
                            .eq(spec.args.iter().map(String::as_str))
                });
            if !args_match {
                view = yaml_set_path(
                    &view,
                    &["config".to_string(), "args".to_string()],
                    &Value::Array(spec.args.iter().cloned().map(Value::String).collect()),
                )?;
            }
        }
    } else {
        if config.contains_key("command") {
            view = yaml_remove_path(&view, &["config".to_string(), "command".to_string()])?;
        }
        if config.contains_key("args") {
            view = yaml_remove_path(&view, &["config".to_string(), "args".to_string()])?;
        }
        let url = required_url(spec)?;
        if config.get("url").and_then(Value::as_str) != Some(url) {
            view = yaml_set_path(
                &view,
                &["config".to_string(), "url".to_string()],
                &Value::String(url.to_string()),
            )?;
        }
        match auth_header_value(spec)? {
            Some(header) => {
                if config
                    .get("headers")
                    .is_some_and(|headers| !headers.is_object())
                {
                    view = yaml_set_path(
                        &view,
                        &["config".to_string(), "headers".to_string()],
                        &Value::Object(Map::new()),
                    )?;
                }
                if cordis_config_header_authorization(config) != Some(header.as_str()) {
                    view = yaml_set_path(
                        &view,
                        &[
                            "config".to_string(),
                            "headers".to_string(),
                            "Authorization".to_string(),
                        ],
                        &Value::String(header),
                    )?;
                }
            }
            None => {
                view = cordis_remove_auth_header(&view, config).map_err(RenderError::from)?;
            }
        }
    }
    let mut output = String::with_capacity(view.len());
    output.push_str(marker);
    output.push_str(&view[marker.len()..]);
    Ok(output)
}

fn cordis_entry_block(spec: &EntrySpec, eol: &str) -> Result<String, RenderError> {
    let mut output = String::new();
    output.push_str(&format!(
        "- id: {}{eol}",
        yaml_render_scalar(&Value::String(format!("mcp-{}", spec.name)))
    ));
    output.push_str(&format!("  name: '@deepseek-ai/dsh-mcp-client'{eol}"));
    output.push_str(&format!("  config:{eol}"));
    output.push_str(&format!(
        "    serverName: {}{eol}",
        yaml_render_scalar(&Value::String(spec.name.clone()))
    ));
    if entry_is_stdio(spec) {
        output.push_str(&format!("    transport: stdio{eol}"));
        output.push_str(&format!(
            "    command: {}{eol}",
            yaml_render_scalar(&Value::String(required_command(spec)?.to_string()))
        ));
        if !spec.args.is_empty() {
            output.push_str(&format!("    args:{eol}"));
            for arg in &spec.args {
                output.push_str(&format!(
                    "      - {}{eol}",
                    yaml_render_scalar(&Value::String(arg.clone()))
                ));
            }
        }
    } else {
        output.push_str(&format!(
            "    transport: {}{eol}",
            yaml_render_scalar(&Value::String(if spec.transport.trim().is_empty() {
                "streamable-http".to_string()
            } else {
                spec.transport.clone()
            }))
        ));
        output.push_str(&format!(
            "    url: {}{eol}",
            yaml_render_scalar(&Value::String(required_url(spec)?.to_string()))
        ));
        if let Some(header) = auth_header_value(spec)? {
            output.push_str(&format!("    headers:{eol}"));
            output.push_str(&format!(
                "      Authorization: {}{eol}",
                serde_json::to_string(&header).unwrap_or_else(|_| "\"\"".to_string())
            ));
        }
    }
    Ok(output)
}

fn render_cordis_entry(original: &str, spec: &EntrySpec) -> Result<String, RenderError> {
    let eol = detect_eol(original);
    let blocks = cordis_block_entries(original);
    let entry_id = format!("mcp-{}", spec.name);
    let matching: Vec<_> = blocks
        .iter()
        .filter(|(_, _, entry)| {
            entry.as_ref().is_some_and(|entry| {
                cordis_entry_id(entry) == Some(entry_id.as_str())
                    || cordis_entry_server_name(entry) == Some(spec.name.as_str())
            })
        })
        .collect();
    if matching.len() > 1 {
        return Err(RenderError::Invalid(format!(
            "duplicate Cordis entries for serverName {:?}",
            spec.name
        )));
    }
    let rendered = if let Some((start, end, entry)) = matching.first().copied() {
        let (start, end) = (*start, *end);
        let parsed = entry.as_ref().ok_or_else(|| {
            RenderError::Invalid("cannot parse matching Cordis entry".to_string())
        })?;
        if cordis_entry_managed_match(parsed, spec)? {
            return Ok(original.to_string());
        }
        let patched = patch_cordis_entry(&original[start..end], parsed, spec)?;
        let mut output = String::with_capacity(original.len() + 256);
        output.push_str(&original[..start]);
        output.push_str(&patched);
        output.push_str(&original[end..]);
        output
    } else {
        let block = cordis_entry_block(spec, eol)?;
        if let Some((start, end)) = cordis_empty_sequence_span(original) {
            replace_range(original, start, end, &block)
        } else {
            let separator = if original.is_empty()
                || original.ends_with("\n\n")
                || original.ends_with("\r\n\r\n")
            {
                ""
            } else if original.ends_with('\n') {
                eol
            } else if eol == "\r\n" {
                "\r\n\r\n"
            } else {
                "\n\n"
            };
            format!("{original}{separator}{block}")
        }
    };
    validate_config_text("cordis_yaml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered Cordis YAML failed validation".to_string()))?;
    Ok(rendered)
}

fn remove_cordis_entries(original: &str, keys: &[String]) -> Result<String, RenderError> {
    if original.trim().is_empty() || keys.is_empty() {
        return Ok(original.to_string());
    }
    let blocks = cordis_block_entries(original);
    if blocks.is_empty() {
        return Ok(original.to_string());
    }
    let targets: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let prefix = &original[..blocks[0].0];
    let mut kept = String::new();
    let mut kept_block = false;
    let mut removed = false;
    for (start, end, entry) in blocks {
        let matched = entry
            .as_ref()
            .and_then(cordis_entry_server_name)
            .is_some_and(|name| targets.contains(name));
        if matched {
            removed = true;
            let block = &original[start..end];
            let lines = yaml_lines(block);
            let mut suffix_start = block.len();
            for line in lines.iter().rev() {
                let raw = &block[line.start..line.content_end];
                if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
                    suffix_start = line.start;
                } else {
                    break;
                }
            }
            kept.push_str(&block[suffix_start..]);
        } else {
            kept.push_str(&original[start..end]);
            kept_block = true;
        }
    }
    if !removed {
        return Ok(original.to_string());
    }
    let eol = detect_eol(original);
    let rendered = if !kept_block {
        let head = prefix.trim_end_matches(['\r', '\n']);
        let mut output = String::new();
        if !head.is_empty() {
            output.push_str(head);
            output.push_str(eol);
        }
        output.push_str("[]");
        if kept.is_empty() {
            output.push_str(eol);
        } else if kept.starts_with('\r') || kept.starts_with('\n') {
            output.push_str(&kept);
        } else {
            output.push_str(eol);
            output.push_str(&kept);
        }
        output
    } else {
        format!("{prefix}{kept}")
    };
    validate_config_text("cordis_yaml", &rendered)
        .map_err(|_| RenderError::Invalid("rendered Cordis YAML failed validation".to_string()))?;
    Ok(rendered)
}

// ---------------------------------------------------------------------------
// Public entry points and semantic verification
// ---------------------------------------------------------------------------

pub fn render_mcp_entry(
    format: ConfigFormat,
    key_path: &[String],
    spec: &EntrySpec,
    original: &str,
) -> Result<String, RenderError> {
    let rendered = match format {
        ConfigFormat::Json | ConfigFormat::Jsonc => {
            render_json_entry(original, format, key_path, spec)?
        }
        ConfigFormat::Reasonix => render_reasonix_json_entry(original, key_path, spec)?,
        ConfigFormat::Toml => render_toml_entry(original, key_path, spec)?,
        ConfigFormat::ReasonixToml => render_reasonix_toml_entry(original, spec)?,
        ConfigFormat::Yaml => render_yaml_entry(original, key_path, spec)?,
        ConfigFormat::CordisYaml => render_cordis_entry(original, spec)?,
    };
    validate_config_text(format.as_str(), &rendered)
        .map_err(|_| RenderError::Invalid("rendered config failed validation".to_string()))?;
    Ok(rendered)
}

pub fn render_entry_for_tool(
    tool: &Value,
    original: &str,
    spec: &EntrySpec,
) -> Result<String, RenderError> {
    let format = ConfigFormat::parse(tool.get("format").and_then(Value::as_str).unwrap_or("json"))?;
    let key_path = tool
        .get("mcp_key_path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec!["mcpServers".to_string()]);
    render_mcp_entry(format, &key_path, spec, original)
}

pub fn render_without_entries(
    format: ConfigFormat,
    key_path: &[String],
    original: &str,
    keys: &[String],
) -> Result<String, RenderError> {
    if keys.is_empty() {
        return Ok(original.to_string());
    }
    let rendered = match format {
        ConfigFormat::Json | ConfigFormat::Jsonc => {
            if original.trim().is_empty() {
                return Ok(original.to_string());
            }
            validate_config_text(format.as_str(), original)
                .map_err(|_| RenderError::Invalid("invalid JSON configuration".to_string()))?;
            let path_refs: Vec<&str> = key_path.iter().map(String::as_str).collect();
            let key_refs: Vec<&str> = keys.iter().map(String::as_str).collect();
            remove_object_members(original, &path_refs, &key_refs).map_err(RenderError::from)?
        }
        ConfigFormat::Reasonix => remove_reasonix_json_entries(original, key_path, keys)?,
        ConfigFormat::Yaml => remove_yaml_entries(original, key_path, keys)?,
        ConfigFormat::Toml => toml_remove_entries(original, key_path, keys)?,
        ConfigFormat::ReasonixToml => remove_reasonix_toml_entries(original, keys)?,
        ConfigFormat::CordisYaml => remove_cordis_entries(original, keys)?,
    };
    validate_config_text(format.as_str(), &rendered)
        .map_err(|_| RenderError::Invalid("rendered config failed validation".to_string()))?;
    Ok(rendered)
}

fn value_nested<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    let mut current = value;
    for segment in path {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

fn collect_cordis_entries(
    value: &Value,
    inherited_disabled: bool,
    visit: &mut dyn FnMut(&Value, bool),
) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_cordis_entries(item, inherited_disabled, visit);
            }
        }
        Value::Object(object) => {
            let disabled =
                inherited_disabled || object.get("disabled").and_then(Value::as_bool) == Some(true);
            if object
                .get("config")
                .and_then(Value::as_object)
                .is_some_and(|config| config.get("serverName").is_some())
            {
                visit(value, disabled);
            }
            for key in ["insert", "entries", "plugins"] {
                if let Some(items) = object.get(key) {
                    collect_cordis_entries(items, disabled, visit);
                }
            }
        }
        _ => {}
    }
}

fn parse_render_text(
    format: ConfigFormat,
    key_path: &[String],
    text: &str,
) -> Result<Map<String, Value>, AppError> {
    match format {
        ConfigFormat::Json | ConfigFormat::Jsonc => {
            let cleaned = if format == ConfigFormat::Jsonc {
                sms_config::mask_jsonc_comments(text)
            } else {
                text.to_string()
            };
            let value: Value = serde_json::from_str(&cleaned)
                .map_err(|error| config_error(format!("JSON parse error: {error}")))?;
            Ok(value_nested(&value, key_path)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default())
        }
        ConfigFormat::Yaml => {
            let value = parse_yaml_tolerant(text)?;
            Ok(value_nested(&value, key_path)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default())
        }
        ConfigFormat::Toml => {
            let value = parse_toml_to_json(text)?;
            Ok(value_nested(&value, key_path)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default())
        }
        ConfigFormat::Reasonix => Ok(parse_reasonix_json(text)?.into_iter().collect()),
        ConfigFormat::ReasonixToml => Ok(parse_reasonix_toml(text)?.into_iter().collect()),
        ConfigFormat::CordisYaml => {
            let value = parse_yaml_tolerant(text)?;
            let mut servers = Map::new();
            collect_cordis_entries(&value, false, &mut |entry, disabled| {
                if disabled {
                    return;
                }
                let Some(config) = entry.get("config") else {
                    return;
                };
                let Some(name) = config.get("serverName").and_then(Value::as_str) else {
                    return;
                };
                servers.insert(name.to_string(), config.clone());
            });
            Ok(servers)
        }
    }
}

pub fn semantic_patch_matches(
    format: ConfigFormat,
    key_path: &[String],
    text: &str,
    spec: &EntrySpec,
) -> Result<bool, AppError> {
    validate_config_text(format.as_str(), text)?;
    let servers = parse_render_text(format, key_path, text)?;
    let Some(entry) = servers.get(&spec.name) else {
        return Ok(false);
    };
    if entry_is_stdio(spec) {
        let command = required_command(spec).map_err(AppError::from)?;
        let args: Vec<String> = entry
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        return Ok(
            entry.get("command").and_then(Value::as_str) == Some(command)
                && args == spec.args
                && entry.get("url").is_none(),
        );
    }
    let url = required_url(spec).map_err(AppError::from)?;
    if format == ConfigFormat::Reasonix {
        let actual_url = entry
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| entry.get("command").and_then(Value::as_str));
        let args_empty = entry
            .get("args")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
        if actual_url != Some(url) || !args_empty {
            return Ok(false);
        }
    } else if entry.get("url").and_then(Value::as_str) != Some(url) {
        return Ok(false);
    }
    let mode = auth_mode(spec).map_err(AppError::from)?;
    match format {
        ConfigFormat::Toml => {
            if mode == AuthMode::Token {
                let expected = toml_expected_authorization(spec).map_err(AppError::from)?;
                let actual = entry
                    .get("http_headers")
                    .and_then(Value::as_object)
                    .and_then(|headers| headers.get("Authorization"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                return Ok(actual == expected && entry.get("bearer_token_env_var").is_none());
            }
            let expected = toml_expected_env_var(spec).ok_or_else(|| {
                AppError::new(
                    ErrorCode::UnsupportedFormat,
                    "reference auth mode has no valid environment variable name",
                )
            })?;
            let actual_header = entry
                .get("http_headers")
                .and_then(Value::as_object)
                .and_then(|headers| headers.get("Authorization"))
                .and_then(Value::as_str);
            return Ok(entry.get("bearer_token_env_var").and_then(Value::as_str)
                == Some(expected.as_str())
                && actual_header.is_none());
        }
        ConfigFormat::Reasonix => return Ok(true),
        ConfigFormat::ReasonixToml => {
            if mode == AuthMode::Token {
                let expected = toml_expected_authorization(spec).map_err(AppError::from)?;
                let actual = entry
                    .get("headers")
                    .and_then(Value::as_object)
                    .and_then(|headers| headers.get("Authorization"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                return Ok(actual == expected);
            }
            return Ok(entry.get("headers").is_none());
        }
        _ => {}
    }
    let expected = if mode == AuthMode::Token {
        (!spec.auth.token.trim().is_empty()).then(|| format!("Bearer {}", spec.auth.token.trim()))
    } else {
        if let Some(message) = auth_reference_error(spec) {
            return Err(AppError::new(ErrorCode::UnsupportedFormat, message));
        }
        auth_header_value(spec).map_err(AppError::from)?
    };
    let actual = entry
        .get("headers")
        .and_then(Value::as_object)
        .and_then(|headers| headers.get("Authorization"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Ok(actual == expected)
}

pub fn emit_yaml_document(value: &Value) -> Result<String, AppError> {
    sms_config::yaml_doc::emit_yaml_deterministic(value)
}

pub(crate) fn parse_servers_for_semantic(
    format: ConfigFormat,
    key_path: &[String],
    text: &str,
) -> Result<Map<String, Value>, AppError> {
    parse_render_text(format, key_path, text)
}
