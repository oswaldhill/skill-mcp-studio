use std::collections::BTreeMap;

use sms_contracts::{AppError, ErrorCode};
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceItem {
    pub start: usize,
    pub end: usize,
    pub scalar_fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct YamlLine<'a> {
    start: usize,
    content_end: usize,
    end: usize,
    indent: usize,
    text: &'a str,
}

#[derive(Debug, Clone)]
struct MappingNode {
    path: Vec<String>,
    indent: usize,
    line_index: usize,
    value_span: Option<ByteSpan>,
    comment_start: Option<usize>,
    block_last_content_end: usize,
    is_empty_value: bool,
    is_block_scalar: bool,
}

pub struct YamlSpanDocument<'a> {
    text: &'a str,
    lines: Vec<YamlLine<'a>>,
    nodes: Vec<MappingNode>,
    eol: &'static str,
}

impl<'a> YamlSpanDocument<'a> {
    pub fn new(text: &'a str) -> Result<Self, AppError> {
        validate_yaml(text)?;
        let lines = split_lines(text);
        let eol = detect_eol(text);
        let mut document = Self {
            text,
            lines,
            nodes: Vec::new(),
            eol,
        };
        document.build_mapping_nodes()?;
        Ok(document)
    }

    pub fn text(&self) -> &'a str {
        self.text
    }

    pub fn value_span(&self, path: &[&str]) -> Option<ByteSpan> {
        self.find_node(path).and_then(|node| node.value_span)
    }

    pub fn has_key(&self, path: &[&str]) -> bool {
        self.find_node(path).is_some()
    }

    pub fn set_value(&self, path: &[&str], value: &serde_json::Value) -> Result<String, AppError> {
        if path.is_empty() {
            return Err(config_error("YAML key path must not be empty"));
        }
        if let Some(node) = self.find_node(path).cloned() {
            return self.replace_node_value(&node, value);
        }
        self.insert_missing_value(path, value)
    }

    pub fn remove_key(&self, path: &[&str]) -> Result<Option<String>, AppError> {
        let Some(node) = self.find_node(path).cloned() else {
            return Ok(None);
        };
        let line = &self.lines[node.line_index];
        let end = if node.is_empty_value {
            node.block_last_content_end
        } else {
            line.end
        };
        let mut output = String::with_capacity(self.text.len());
        output.push_str(&self.text[..line.start]);
        output.push_str(&self.text[end..]);
        Ok(Some(output))
    }

    pub fn append_sequence_value(&self, path: &[&str], scalar: &str) -> Result<String, AppError> {
        let rendered = render_yaml_scalar(scalar);
        let Some(node) = self.find_node(path).cloned() else {
            return self.set_value(
                path,
                &serde_json::Value::Array(vec![serde_json::Value::String(scalar.to_string())]),
            );
        };
        let line = &self.lines[node.line_index];
        if let Some(span) = node.value_span {
            let value_text = &self.text[span.start..span.end];
            if !value_text.trim_start().starts_with('[') {
                return Err(config_error(format!(
                    "YAML key {} is not a sequence",
                    path.join(".")
                )));
            }
            let closing = value_text
                .rfind(']')
                .ok_or_else(|| config_error("unterminated YAML flow sequence"))?;
            let inner = value_text[..closing].trim_end();
            let before_close = &value_text[..closing];
            let trimmed = before_close.trim();
            let replacement = if trimmed == "[" {
                format!("[{rendered}]")
            } else {
                let insert_at = inner.len();
                let separator = if inner.ends_with(',') { " " } else { ", " };
                format!("{}{}{}]", &inner[..insert_at], separator, rendered)
            };
            return Ok(replace_range(self.text, span.start, span.end, &replacement));
        }
        // Block sequence under the key.
        let mut indent = line.indent + 2;
        let mut insert_at = line.end;
        let mut found_item = false;
        for candidate in self.lines.iter().skip(node.line_index + 1) {
            if candidate.start >= node.block_last_content_end {
                break;
            }
            let trimmed = candidate.text.trim_start();
            if trimmed.starts_with("- ") || trimmed == "-" {
                found_item = true;
                indent = candidate.indent;
                insert_at = candidate.end;
            }
        }
        let insertion = format!("{}- {}{}", " ".repeat(indent), rendered, self.eol);
        if !found_item {
            insert_at = line.end;
        }
        Ok(insert_at_string(self.text, insert_at, &insertion))
    }

    pub fn sequence_items(&self) -> Vec<SequenceItem> {
        let mut items = Vec::new();
        let mut index = 0;
        while index < self.lines.len() {
            let line = &self.lines[index];
            let trimmed = line.text.trim_start();
            if line.indent != 0 || !(trimmed.starts_with("- ") || trimmed == "-") {
                index += 1;
                continue;
            }
            let start = line.start;
            let mut end = line.end;
            let mut scalar_fields = BTreeMap::new();
            if let Some((key, value)) = parse_inline_dash_mapping(line.text) {
                scalar_fields.insert(key, value);
            }
            let mut cursor = index + 1;
            while cursor < self.lines.len() {
                let next = &self.lines[cursor];
                let next_trimmed = next.text.trim_start();
                if next.indent == 0 {
                    if next_trimmed.is_empty() || next_trimmed.starts_with('#') {
                        break;
                    }
                    if next_trimmed.starts_with("- ") || next_trimmed == "-" {
                        break;
                    }
                    break;
                }
                if let Some((key, value)) = parse_mapping_line(next.text) {
                    scalar_fields.entry(key).or_insert(value);
                }
                end = next.end;
                cursor += 1;
            }
            items.push(SequenceItem {
                start,
                end,
                scalar_fields,
            });
            index = cursor;
        }
        items
    }

    pub fn find_sequence_item(&self, field: &str, value: &str) -> Option<SequenceItem> {
        self.sequence_items().into_iter().find(|item| {
            item.scalar_fields
                .get(field)
                .is_some_and(|candidate| candidate == value)
        })
    }

    pub fn replace_sequence_item(&self, item: &SequenceItem, block: &str) -> String {
        let trailing_newline = item.end <= self.text.len()
            && item.end > item.start
            && self.text.as_bytes()[item.end - 1] == b'\n';
        let normalized = if trailing_newline {
            format!("{}{}", block.trim_end_matches(['\r', '\n']), self.eol)
        } else {
            block.trim_end_matches(['\r', '\n']).to_string()
        };
        replace_range(self.text, item.start, item.end, &normalized)
    }

    pub fn remove_sequence_item(&self, item: &SequenceItem) -> String {
        if self.sequence_items().len() <= 1 {
            return format!(
                "[]{}{}",
                self.eol,
                if self.text.ends_with('\n') {
                    self.eol
                } else {
                    ""
                }
            );
        }
        replace_range(self.text, item.start, item.end, "")
    }

    pub fn append_sequence_item(&self, block: &str) -> String {
        let normalized = format!("{}{}", block.trim_end_matches(['\r', '\n']), self.eol);
        if self.text.is_empty() {
            return normalized;
        }
        if self.text.ends_with('\n') {
            format!("{}{}", self.text, normalized)
        } else {
            format!(
                "{}{}{}",
                self.text,
                self.eol,
                block.trim_end_matches(['\r', '\n'])
            )
        }
    }

    fn find_node(&self, path: &[&str]) -> Option<&MappingNode> {
        self.nodes.iter().find(|node| {
            node.path.len() == path.len() && node.path.iter().zip(path).all(|(a, b)| a == b)
        })
    }

    fn build_mapping_nodes(&mut self) -> Result<(), AppError> {
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut block_scalar_owner: Option<usize> = None;
        let mut flow_depth = 0_i32;
        let mut nodes = Vec::new();
        for (line_index, line) in self.lines.iter().enumerate() {
            let trimmed = line.text.trim_start();
            if let Some(owner_indent) = block_scalar_owner {
                if trimmed.is_empty() || line.indent > owner_indent {
                    continue;
                }
                block_scalar_owner = None;
            }
            if flow_depth > 0 {
                flow_depth = scan_flow_depth(&line.text[line.indent..], flow_depth);
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed.starts_with("- ") || trimmed == "-" {
                continue;
            }
            let Some((key, colon_pos, value_raw, value_offset)) =
                parse_mapping_parts(&line.text[line.indent..])
            else {
                continue;
            };
            while stack
                .last()
                .is_some_and(|(indent, _)| *indent >= line.indent)
            {
                stack.pop();
            }
            let mut path: Vec<String> = stack.iter().map(|(_, key)| key.clone()).collect();
            path.push(key.clone());
            let _ = colon_pos;
            let rest_start = line.start + line.indent + value_offset;
            let rest = &self.text[rest_start..line.content_end];
            let (value_span, comment_start, is_block_scalar) =
                scan_yaml_value(self.text, rest_start, rest);
            let is_empty_value = value_span.is_none() && !is_block_scalar;
            if !value_span.is_none() || is_block_scalar {
                let after = rest.trim_start();
                if after.starts_with('|') || after.starts_with('>') {
                    block_scalar_owner = Some(line.indent);
                } else {
                    let depth = scan_flow_depth(rest, 0);
                    if depth > 0 {
                        flow_depth = depth;
                    }
                }
            }
            let block_last_content_end = if is_empty_value || is_block_scalar {
                compute_block_end(&self.lines, line_index, line.indent, self.text)
            } else {
                line.end
            };
            let before = &line.text[line.indent..];
            let _ = (value_raw, before);
            nodes.push(MappingNode {
                path,
                indent: line.indent,
                line_index,
                value_span,
                comment_start,
                block_last_content_end,
                is_empty_value,
                is_block_scalar,
            });
            if is_empty_value || before_has_mapping_children(trimmed) {
                // Only push empty-valued mapping keys; sequence/scalar values cannot own child mappings.
            }
            if is_empty_value {
                stack.push((line.indent, key));
            }
        }
        self.nodes = nodes;
        Ok(())
    }

    fn replace_node_value(
        &self,
        node: &MappingNode,
        value: &serde_json::Value,
    ) -> Result<String, AppError> {
        let line = &self.lines[node.line_index];
        let is_inline = matches!(
            value,
            serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::String(_)
        );
        if is_inline {
            let rendered = render_yaml_scalar_value(value);
            if let Some(span) = node.value_span {
                return Ok(replace_range(self.text, span.start, span.end, &rendered));
            }
            let comment = node
                .comment_start
                .map(|start| self.text[start..line.content_end].to_string());
            let prefix = format!(
                "{} {}{}",
                &line.text[..line.indent + key_and_colon_len(&line.text[node.indent..])],
                rendered,
                comment.map(|text| format!("  {text}")).unwrap_or_default()
            );
            let mut output = self.text.to_string();
            output.replace_range(
                line.start..node.block_last_content_end,
                &(prefix + self.eol),
            );
            return Ok(output);
        }
        let indent = node.indent + 2;
        let rendered = render_yaml_block(value, indent, self.eol);
        if let Some(span) = node.value_span {
            let key_line = &self.text[line.start..span.start];
            let comment = node
                .comment_start
                .map(|start| self.text[start..line.content_end].to_string());
            let replacement = format!(
                "{}{}{}{}{}",
                key_line.trim_end(),
                self.eol,
                rendered,
                comment
                    .map(|text| format!("{}  {}{}", " ".repeat(node.indent), text, self.eol))
                    .unwrap_or_default(),
                ""
            );
            return Ok(replace_range(self.text, line.start, line.end, &replacement));
        }
        let key_prefix = &line.text[..line.indent + key_and_colon_len(&line.text[node.indent..])];
        let comment = node
            .comment_start
            .map(|start| format!("  {}", &self.text[start..line.content_end]))
            .unwrap_or_default();
        let replacement = format!("{}{}{}{}", key_prefix, comment, self.eol, rendered);
        let end = node.block_last_content_end.max(line.end);
        Ok(replace_range(self.text, line.start, end, &replacement))
    }

    fn insert_missing_value(
        &self,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<String, AppError> {
        let parent_path = &path[..path.len() - 1];
        let key = path[path.len() - 1];
        if parent_path.is_empty() && self.text.trim() == "{}" {
            return Ok(render_key_value_lines(key, value, 0, self.eol));
        }
        if let Some(parent) = self.find_node(parent_path).cloned() {
            if !parent.is_empty_value && !parent.is_block_scalar {
                return Err(config_error(format!(
                    "YAML parent {} is not a mapping",
                    parent_path.join(".")
                )));
            }
            let child_indent = self
                .lines
                .iter()
                .skip(parent.line_index + 1)
                .take_while(|line| line.start < parent.block_last_content_end)
                .filter(|line| {
                    !line.text.trim().is_empty() && !line.text.trim_start().starts_with('#')
                })
                .map(|line| line.indent)
                .min()
                .unwrap_or(parent.indent + 2);
            let entry = render_key_value_lines(key, value, child_indent, self.eol);
            let insert_at = if parent.block_last_content_end > self.lines[parent.line_index].end {
                parent.block_last_content_end
            } else {
                self.lines[parent.line_index].end
            };
            return Ok(insert_at_string(self.text, insert_at, &entry));
        }
        // Missing parent chain: append at end of document.
        let mut block = String::new();
        let mut indent = 0usize;
        for segment in parent_path {
            block.push_str(&format!(
                "{}{}:{}",
                " ".repeat(indent),
                render_yaml_key(segment),
                self.eol
            ));
            indent += 2;
        }
        block.push_str(&render_key_value_lines(key, value, indent, self.eol));
        Ok(self.append_document_block(&block))
    }

    fn append_document_block(&self, block: &str) -> String {
        if self.text.is_empty() {
            return format!("{}{}", block.trim_end_matches(['\r', '\n']), self.eol);
        }
        if self.text.ends_with('\n') {
            format!(
                "{}{}{}",
                self.text,
                block.trim_end_matches(['\r', '\n']),
                self.eol
            )
        } else {
            format!(
                "{}{}{}",
                self.text,
                self.eol,
                block.trim_end_matches(['\r', '\n'])
            )
        }
    }
}

pub fn parse_yaml_tolerant(text: &str) -> Result<serde_json::Value, AppError> {
    let docs = YamlLoader::load_from_str(text)
        .map_err(|error| config_error(format!("YAML parse error: {error}")))?;
    if docs.len() > 1 {
        return Err(config_error("multiple YAML documents are not supported"));
    }
    match docs.first() {
        Some(value) => yaml_to_json(value),
        None => Ok(serde_json::Value::Null),
    }
}

pub fn validate_yaml(text: &str) -> Result<(), AppError> {
    parse_yaml_tolerant(text).map(|_| ())
}

fn yaml_to_json(value: &Yaml) -> Result<serde_json::Value, AppError> {
    match value {
        Yaml::Null => Ok(serde_json::Value::Null),
        Yaml::Boolean(value) => Ok(serde_json::Value::Bool(*value)),
        Yaml::Integer(value) => Ok(serde_json::Value::Number((*value).into())),
        Yaml::Real(text) => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .ok_or_else(|| config_error(format!("unsupported YAML float: {text}"))),
        Yaml::String(text) => Ok(serde_json::Value::String(text.clone())),
        Yaml::Array(items) => items
            .iter()
            .map(yaml_to_json)
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        Yaml::Hash(map) => {
            let mut object = serde_json::Map::new();
            for (key, value) in map {
                let Yaml::String(key) = key else {
                    return Err(config_error("YAML mapping keys must be strings"));
                };
                object.insert(key.clone(), yaml_to_json(value)?);
            }
            Ok(serde_json::Value::Object(object))
        }
        Yaml::Alias(_) => Err(config_error("unresolved YAML alias")),
        Yaml::BadValue => Err(config_error("invalid YAML value")),
    }
}

pub fn emit_yaml_deterministic(value: &serde_json::Value) -> Result<String, AppError> {
    let mut output = String::new();
    match value {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {
            output.push_str(&render_yaml_scalar_value(value));
            output.push('\n');
        }
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            output.push_str(&render_yaml_block(value, 0, "\n"));
        }
    }
    Ok(output)
}

fn split_lines(text: &str) -> Vec<YamlLine<'_>> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        let mut content_end = start;
        while content_end < bytes.len()
            && bytes[content_end] != b'\n'
            && bytes[content_end] != b'\r'
        {
            content_end += 1;
        }
        let mut end = content_end;
        if end < bytes.len() && bytes[end] == b'\r' {
            end += 1;
        }
        if end < bytes.len() && bytes[end] == b'\n' {
            end += 1;
        }
        let mut indent = 0usize;
        for byte in &bytes[start..content_end] {
            if *byte == b' ' {
                indent += 1;
            } else {
                break;
            }
        }
        lines.push(YamlLine {
            start,
            content_end,
            end,
            indent,
            text: &text[start..content_end],
        });
        start = end;
    }
    if text.is_empty() {
        return lines;
    }
    if text.ends_with('\n') || text.ends_with('\r') {
        return lines;
    }
    lines
}

fn detect_eol(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn compute_block_end(
    lines: &[YamlLine<'_>],
    line_index: usize,
    indent: usize,
    text: &str,
) -> usize {
    let mut last_content_end = lines[line_index].end;
    for line in lines.iter().skip(line_index + 1) {
        let trimmed = line.text.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') && line.indent <= indent {
            break;
        }
        if line.indent > indent
            || (line.indent == indent && (trimmed.starts_with("- ") || trimmed == "-"))
        {
            last_content_end = line.end;
        } else {
            break;
        }
    }
    let _ = text;
    last_content_end
}

fn parse_mapping_parts(text: &str) -> Option<(String, usize, String, usize)> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut bracket_depth = 0i32;
    let mut colon = None;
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
            b'[' | b'{' => bracket_depth += 1,
            b']' | b'}' => bracket_depth -= 1,
            b':' if bracket_depth == 0 => {
                let next = bytes.get(index + 1).copied();
                if next.is_none() || next.is_some_and(|next| next == b' ' || next == b'\t') {
                    colon = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let colon = colon?;
    let raw_key = text[..colon].trim();
    if raw_key.is_empty() {
        return None;
    }
    let key = unquote_yaml_key(raw_key)?;
    let mut value_offset = colon + 1;
    while value_offset < text.len() && matches!(bytes[value_offset], b' ' | b'\t') {
        value_offset += 1;
    }
    let value_raw = text[value_offset..].to_string();
    Some((key, colon, value_raw, value_offset))
}

fn parse_mapping_line(text: &str) -> Option<(String, String)> {
    let indent = text.len() - text.trim_start_matches(' ').len();
    let rest = &text[indent..];
    if rest.starts_with("- ") || rest == "-" {
        return None;
    }
    let (key, _, value_raw, _) = parse_mapping_parts(&text[indent..])?;
    let value = value_raw
        .split(" #")
        .next()
        .unwrap_or(&value_raw)
        .trim()
        .trim_matches(['"', '\''])
        .to_string();
    Some((key, value))
}

fn parse_inline_dash_mapping(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix("- ")?;
    if rest.starts_with(' ') {
        return None;
    }
    let (key, _, value_raw, _) = parse_mapping_parts(rest)?;
    Some((key, scalar_text(&value_raw)))
}

fn scalar_text(raw: &str) -> String {
    let value = raw.split(" #").next().unwrap_or(raw).trim();
    value.trim_matches(['"', '\'']).to_string()
}

fn unquote_yaml_key(raw: &str) -> Option<String> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        return serde_json::from_str::<String>(raw).ok();
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Some(raw[1..raw.len() - 1].replace("''", "'"));
    }
    if raw.contains(['[', ']', '{', '}', ',']) {
        return None;
    }
    Some(raw.to_string())
}

fn scan_yaml_value(
    text: &str,
    start: usize,
    rest: &str,
) -> (Option<ByteSpan>, Option<usize>, bool) {
    let bytes = rest.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index >= bytes.len() || bytes[index] == b'#' {
        let comment = if index < bytes.len() && bytes[index] == b'#' {
            Some(start + index)
        } else {
            None
        };
        return (None, comment, false);
    }
    let value_start = index;
    let trimmed_first = &rest[value_start..];
    let is_block_scalar = trimmed_first.starts_with('|') || trimmed_first.starts_with('>');
    if is_block_scalar {
        let token_end = rest[value_start..]
            .find(|ch: char| ch.is_whitespace())
            .map(|offset| start + value_start + offset)
            .unwrap_or(start + rest.len());
        return (
            Some(ByteSpan {
                start: start + value_start,
                end: token_end,
            }),
            None,
            true,
        );
    }
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    let mut comment = None;
    let mut value_end = rest.len();
    let mut cursor = value_start;
    while cursor < bytes.len() {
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
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            b'#' if depth == 0
                && (cursor == value_start || bytes[cursor - 1].is_ascii_whitespace()) =>
            {
                comment = Some(start + cursor);
                value_end = cursor;
                break;
            }
            _ => {}
        }
        cursor += 1;
    }
    let mut end = value_end;
    while end > value_start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let _ = text;
    (
        Some(ByteSpan {
            start: start + value_start,
            end: start + end,
        }),
        comment,
        false,
    )
}

fn scan_flow_depth(segment: &str, initial: i32) -> i32 {
    let mut depth = initial;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for byte in segment.bytes() {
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
            b'#' if depth == 0 => break,
            _ => {}
        }
    }
    depth
}

fn before_has_mapping_children(_trimmed: &str) -> bool {
    false
}

fn key_and_colon_len(text: &str) -> usize {
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for (index, byte) in text.bytes().enumerate() {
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
            b':' => return index + 1,
            _ => {}
        }
    }
    text.len()
}

fn render_key_value_lines(
    key: &str,
    value: &serde_json::Value,
    indent: usize,
    eol: &str,
) -> String {
    let prefix = " ".repeat(indent);
    let rendered_key = render_yaml_key(key);
    match value {
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {
            format!(
                "{prefix}{rendered_key}: {}{eol}",
                render_yaml_scalar_value(value)
            )
        }
        serde_json::Value::Array(items) if items.is_empty() => {
            format!("{prefix}{rendered_key}: []{eol}")
        }
        serde_json::Value::Object(map) if map.is_empty() => {
            format!("{prefix}{rendered_key}: {{}}{eol}")
        }
        _ => format!(
            "{prefix}{rendered_key}:{eol}{}",
            render_yaml_block(value, indent + 2, eol)
        ),
    }
}

fn render_yaml_block(value: &serde_json::Value, indent: usize, eol: &str) -> String {
    let prefix = " ".repeat(indent);
    match value {
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                return format!("{prefix}[]{eol}");
            }
            let mut output = String::new();
            for item in items {
                match item {
                    serde_json::Value::Null
                    | serde_json::Value::Bool(_)
                    | serde_json::Value::Number(_)
                    | serde_json::Value::String(_) => {
                        output.push_str(&format!(
                            "{prefix}- {}{eol}",
                            render_yaml_scalar_value(item)
                        ));
                    }
                    serde_json::Value::Array(_) => {
                        output.push_str(&format!("{prefix}-{eol}"));
                        output.push_str(&render_yaml_block(item, indent + 2, eol));
                    }
                    serde_json::Value::Object(map) => {
                        if map.is_empty() {
                            output.push_str(&format!("{prefix}- {{}}{eol}"));
                        } else {
                            let sorted: BTreeMap<&String, &serde_json::Value> =
                                map.iter().collect();
                            for (index, (key, value)) in sorted.into_iter().enumerate() {
                                if index == 0 {
                                    match value {
                                        serde_json::Value::Null
                                        | serde_json::Value::Bool(_)
                                        | serde_json::Value::Number(_)
                                        | serde_json::Value::String(_) => {
                                            output.push_str(&format!(
                                                "{prefix}- {}: {}{eol}",
                                                render_yaml_key(key),
                                                render_yaml_scalar_value(value)
                                            ));
                                        }
                                        _ => {
                                            output.push_str(&format!(
                                                "{prefix}- {}:{eol}",
                                                render_yaml_key(key)
                                            ));
                                            output.push_str(&render_yaml_block(
                                                value,
                                                indent + 4,
                                                eol,
                                            ));
                                        }
                                    }
                                } else {
                                    output.push_str(&render_key_value_lines(
                                        key,
                                        value,
                                        indent + 2,
                                        eol,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            output
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return format!("{prefix}{{}}{eol}");
            }
            let sorted: BTreeMap<&String, &serde_json::Value> = map.iter().collect();
            let mut output = String::new();
            for (key, value) in sorted {
                output.push_str(&render_key_value_lines(key, value, indent, eol));
            }
            output
        }
        _ => format!("{prefix}{}{eol}", render_yaml_scalar_value(value)),
    }
}

fn render_yaml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        && !key.starts_with('-')
    {
        key.to_string()
    } else {
        render_yaml_quoted_string(key)
    }
}

fn render_yaml_scalar(value: &str) -> String {
    render_yaml_scalar_value(&serde_json::Value::String(value.to_string()))
}

fn render_yaml_scalar_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(value) => value.to_string(),
        serde_json::Value::String(text) => {
            if plain_yaml_string_safe(text) {
                text.clone()
            } else {
                render_yaml_quoted_string(text)
            }
        }
        _ => String::new(),
    }
}

fn plain_yaml_string_safe(text: &str) -> bool {
    if text.is_empty()
        || text.trim() != text
        || text.contains(['\n', '\r', '\t', '\0'])
        || text.contains(": ")
        || text.contains(" #")
        || text.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || matches!(
            text.to_ascii_lowercase().as_str(),
            "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off"
        )
        || text.parse::<i64>().is_ok()
        || text.parse::<f64>().is_ok()
    {
        return false;
    }
    true
}

fn render_yaml_quoted_string(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + 2);
    output.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            ch if ch.is_control() => output.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => output.push(ch),
        }
    }
    output.push('"');
    output
}

fn replace_range(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let mut output = String::with_capacity(text.len() - (end - start) + replacement.len());
    output.push_str(&text[..start]);
    output.push_str(replacement);
    output.push_str(&text[end..]);
    output
}

fn insert_at_string(text: &str, index: usize, insertion: &str) -> String {
    replace_range(text, index, index, insertion)
}

fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}
