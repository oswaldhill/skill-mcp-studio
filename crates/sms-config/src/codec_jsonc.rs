use sms_contracts::{AppError, ErrorCode};

use crate::yaml_doc::ByteSpan;

#[derive(Debug, Clone)]
struct JsoncObject {
    open: usize,
    close: usize,
    members: Vec<JsoncMember>,
}

#[derive(Debug, Clone)]
struct JsoncMember {
    key: String,
    key_start: usize,
    value_end: usize,
    comma_pos: Option<usize>,
    value: JsoncNode,
}

#[derive(Debug, Clone)]
enum JsoncNode {
    Object(JsoncObject),
    Array,
    Null,
    Scalar,
}

pub fn validate_jsonc(text: &str) -> Result<(), AppError> {
    let mut parser = JsoncParser::new(text, false);
    parser.parse_document()?;
    Ok(())
}

pub fn mask_jsonc_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = bytes.to_vec();
    let mut index = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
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
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' => {
                quote = Some(b'"');
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                output[index] = b' ';
                output[index + 1] = b' ';
                index += 2;
                while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                    output[index] = b' ';
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                output[index] = b' ';
                output[index + 1] = b' ';
                index += 2;
                while index < bytes.len() {
                    if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                        output[index] = b' ';
                        output[index + 1] = b' ';
                        index += 2;
                        break;
                    }
                    if bytes[index] != b'\n' && bytes[index] != b'\r' {
                        output[index] = b' ';
                    }
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    String::from_utf8(output).unwrap_or_else(|_| text.to_string())
}

pub fn member_ranges(text: &str, path: &[&str], keys: &[&str]) -> Result<Vec<ByteSpan>, AppError> {
    let mut parser = JsoncParser::new(text, true);
    let root = parser.parse_document()?;
    let Some(object) = find_object(&root, path)? else {
        return Ok(Vec::new());
    };
    let mut spans = Vec::new();
    for member in &object.members {
        if keys.contains(&member.key.as_str()) {
            spans.push(ByteSpan {
                start: member.key_start,
                end: member.value_end,
            });
        }
    }
    Ok(spans)
}

pub fn remove_object_members(text: &str, path: &[&str], keys: &[&str]) -> Result<String, AppError> {
    let mut parser = JsoncParser::new(text, true);
    let root = parser.parse_document()?;
    let Some(object) = find_object(&root, path)? else {
        return Ok(text.to_string());
    };
    let remove_indices: Vec<usize> = object
        .members
        .iter()
        .enumerate()
        .filter_map(|(index, member)| keys.contains(&member.key.as_str()).then_some(index))
        .collect();
    if remove_indices.is_empty() {
        return Ok(text.to_string());
    }

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for &index in &remove_indices {
        let member = &object.members[index];
        edits.push((member.key_start, member.value_end, String::new()));
        if let Some(comma) = member.comma_pos {
            edits.push((comma, comma + 1, String::new()));
        }
    }
    let remaining_indices: Vec<usize> = object
        .members
        .iter()
        .enumerate()
        .filter_map(|(index, _)| (!remove_indices.contains(&index)).then_some(index))
        .collect();
    if let Some(&last_remaining) = remaining_indices.last() {
        if let Some(comma) = object.members[last_remaining].comma_pos {
            let comma_is_after_removed =
                object.members.iter().enumerate().any(|(index, member)| {
                    remove_indices.contains(&index) && member.key_start > comma
                });
            if comma_is_after_removed {
                edits.push((comma, comma + 1, String::new()));
            }
        }
    }
    let _ = (object.open, object.close);
    Ok(apply_edits(text, edits))
}

fn find_object<'a>(
    root: &'a JsoncNode,
    path: &[&str],
) -> Result<Option<&'a JsoncObject>, AppError> {
    let mut current = root;
    for segment in path {
        let JsoncNode::Object(object) = current else {
            if matches!(current, JsoncNode::Null) {
                return Ok(None);
            }
            return Err(config_error("JSONC path target is not an object"));
        };
        let Some(member) = object.members.iter().find(|member| member.key == *segment) else {
            return Ok(None);
        };
        current = &member.value;
    }
    match current {
        JsoncNode::Object(object) => Ok(Some(object)),
        JsoncNode::Null => Ok(None),
        _ => Err(config_error("JSONC path target is not an object")),
    }
}

fn apply_edits(text: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    edits.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    let mut output = text.to_string();
    for (start, end, replacement) in edits {
        output.replace_range(start..end, &replacement);
    }
    output
}

struct JsoncParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
    allow_trailing_commas: bool,
}

impl<'a> JsoncParser<'a> {
    fn new(text: &'a str, allow_trailing_commas: bool) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            position: 0,
            allow_trailing_commas,
        }
    }

    fn parse_document(&mut self) -> Result<JsoncNode, AppError> {
        self.skip_trivia();
        let node = self.parse_value()?;
        self.skip_trivia();
        if self.position != self.bytes.len() {
            return Err(config_error("unexpected content after JSONC document"));
        }
        Ok(node)
    }

    fn parse_value(&mut self) -> Result<JsoncNode, AppError> {
        self.skip_trivia();
        let Some(byte) = self.bytes.get(self.position).copied() else {
            return Err(config_error("unexpected end of JSONC input"));
        };
        match byte {
            b'{' => self.parse_object().map(JsoncNode::Object),
            b'[' => self.parse_array().map(|_| JsoncNode::Array),
            b'"' => {
                self.parse_string()?;
                Ok(JsoncNode::Scalar)
            }
            b't' => {
                self.expect_literal("true")?;
                Ok(JsoncNode::Scalar)
            }
            b'f' => {
                self.expect_literal("false")?;
                Ok(JsoncNode::Scalar)
            }
            b'n' => {
                self.expect_literal("null")?;
                Ok(JsoncNode::Null)
            }
            b'-' | b'0'..=b'9' => {
                self.parse_number()?;
                Ok(JsoncNode::Scalar)
            }
            _ => Err(config_error(format!(
                "unexpected JSONC token at byte {}",
                self.position
            ))),
        }
    }

    fn parse_object(&mut self) -> Result<JsoncObject, AppError> {
        let open = self.position;
        self.position += 1;
        let mut members = Vec::new();
        self.skip_trivia();
        if self.bytes.get(self.position) == Some(&b'}') {
            let close = self.position;
            self.position += 1;
            return Ok(JsoncObject {
                open,
                close,
                members,
            });
        }
        loop {
            self.skip_trivia();
            if self.bytes.get(self.position) != Some(&b'"') {
                return Err(config_error("JSONC object keys must be strings"));
            }
            let key_start = self.position;
            let key = self.parse_string()?;
            self.skip_trivia();
            if self.bytes.get(self.position) != Some(&b':') {
                return Err(config_error("JSONC object member is missing a colon"));
            }
            self.position += 1;
            self.skip_trivia();
            let value = self.parse_value()?;
            let value_end = self.position;
            self.skip_trivia();
            let mut comma_pos = None;
            if self.bytes.get(self.position) == Some(&b',') {
                comma_pos = Some(self.position);
                self.position += 1;
                self.skip_trivia();
                if self.bytes.get(self.position) == Some(&b'}') {
                    if !self.allow_trailing_commas {
                        return Err(config_error("trailing commas are not allowed"));
                    }
                    members.push(JsoncMember {
                        key,
                        key_start,
                        value_end,
                        comma_pos,
                        value,
                    });
                    let close = self.position;
                    self.position += 1;
                    return Ok(JsoncObject {
                        open,
                        close,
                        members,
                    });
                }
            }
            members.push(JsoncMember {
                key,
                key_start,
                value_end,
                comma_pos,
                value,
            });
            if self.bytes.get(self.position) == Some(&b'}') {
                let close = self.position;
                self.position += 1;
                return Ok(JsoncObject {
                    open,
                    close,
                    members,
                });
            }
            if comma_pos.is_none() {
                return Err(config_error("JSONC object member is missing a comma"));
            }
        }
    }

    fn parse_array(&mut self) -> Result<Vec<JsoncNode>, AppError> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_trivia();
        if self.bytes.get(self.position) == Some(&b']') {
            self.position += 1;
            return Ok(items);
        }
        loop {
            let value = self.parse_value()?;
            items.push(value);
            self.skip_trivia();
            if self.bytes.get(self.position) == Some(&b',') {
                self.position += 1;
                self.skip_trivia();
                if self.bytes.get(self.position) == Some(&b']') {
                    if !self.allow_trailing_commas {
                        return Err(config_error("trailing commas are not allowed"));
                    }
                    self.position += 1;
                    return Ok(items);
                }
            } else if self.bytes.get(self.position) == Some(&b']') {
                self.position += 1;
                return Ok(items);
            } else {
                return Err(config_error(
                    "JSONC array is missing a comma or closing bracket",
                ));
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
                return Err(config_error("unterminated JSONC string"));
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
                    .map_err(|error| config_error(format!("invalid JSONC string: {error}")));
            }
            self.position += 1;
        }
        Err(config_error("unterminated JSONC string"))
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
        serde_json::from_str::<serde_json::Value>(raw)
            .map(|_| ())
            .map_err(|_| config_error(format!("invalid JSONC number: {raw}")))
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), AppError> {
        if self.text[self.position..].starts_with(literal) {
            self.position += literal.len();
            Ok(())
        } else {
            Err(config_error(format!("expected JSONC literal {literal}")))
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            while self.position < self.bytes.len()
                && matches!(self.bytes[self.position], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.position += 1;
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

fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}
