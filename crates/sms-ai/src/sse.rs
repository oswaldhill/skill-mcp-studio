use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sms_contracts::{AiStreamChunk, AiStreamEvent};

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";

pub const STREAM_LIMIT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamKind {
    Reasoning,
    Content,
    Stage,
    Done,
    Error,
}

impl StreamKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reasoning => "reasoning",
            Self::Content => "content",
            Self::Stage => "stage",
            Self::Done => "done",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reasoning" => Some(Self::Reasoning),
            "content" => Some(Self::Content),
            "stage" => Some(Self::Stage),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkMode {
    Outside,
    Inside,
    After,
}

#[derive(Debug, Clone)]
pub struct ThinkSplitter {
    mode: ThinkMode,
    pending: String,
}

impl Default for ThinkSplitter {
    fn default() -> Self {
        Self {
            mode: ThinkMode::Outside,
            pending: String::new(),
        }
    }
}

impl ThinkSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn in_think(&self) -> bool {
        self.mode == ThinkMode::Inside
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn feed(&mut self, chunk: &str) -> Vec<(StreamKind, String)> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return out;
        }
        let mut buffer = std::mem::take(&mut self.pending);
        buffer.push_str(chunk);
        loop {
            match self.mode {
                ThinkMode::Outside => {
                    if let Some(index) = buffer.find(THINK_OPEN) {
                        if index > 0 {
                            out.push((StreamKind::Content, buffer[..index].to_string()));
                        }
                        buffer.drain(..index + THINK_OPEN.len());
                        self.mode = ThinkMode::Inside;
                        if buffer.is_empty() {
                            break;
                        }
                        continue;
                    }
                    let keep = partial_suffix_len(&buffer, THINK_OPEN);
                    let emit_len = buffer.len().saturating_sub(keep);
                    if emit_len > 0 {
                        out.push((StreamKind::Content, buffer[..emit_len].to_string()));
                    }
                    self.pending = buffer[emit_len..].to_string();
                    break;
                }
                ThinkMode::Inside => {
                    if let Some(index) = buffer.find(THINK_CLOSE) {
                        if index > 0 {
                            out.push((StreamKind::Reasoning, buffer[..index].to_string()));
                        }
                        buffer.drain(..index + THINK_CLOSE.len());
                        self.mode = ThinkMode::After;
                        if buffer.is_empty() {
                            break;
                        }
                        continue;
                    }
                    let keep = partial_suffix_len(&buffer, THINK_CLOSE);
                    let emit_len = buffer.len().saturating_sub(keep);
                    if emit_len > 0 {
                        out.push((StreamKind::Reasoning, buffer[..emit_len].to_string()));
                    }
                    self.pending = buffer[emit_len..].to_string();
                    break;
                }
                ThinkMode::After => {
                    if !buffer.is_empty() {
                        out.push((StreamKind::Content, buffer.clone()));
                    }
                    self.pending.clear();
                    break;
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<(StreamKind, String)> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let kind = if self.mode == ThinkMode::Inside {
                StreamKind::Reasoning
            } else {
                StreamKind::Content
            };
            out.push((kind, std::mem::take(&mut self.pending)));
        }
        out
    }
}

fn partial_suffix_len(buffer: &str, tag: &str) -> usize {
    let max = (tag.len() - 1).min(buffer.len());
    for len in (1..=max).rev() {
        if buffer.ends_with(&tag[..len]) {
            return len;
        }
    }
    0
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl ToolCall {
    pub fn parse_arguments(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Value>, sms_contracts::AppError> {
        let trimmed = self.arguments.trim();
        if trimmed.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        let value: Value = serde_json::from_str(trimmed).map_err(|_| {
            sms_contracts::AppError::new(
                sms_contracts::ErrorCode::InvalidArgument,
                "AI tool call arguments are not valid JSON",
            )
        })?;
        let object = value.as_object().ok_or_else(|| {
            sms_contracts::AppError::new(
                sms_contracts::ErrorCode::InvalidArgument,
                "AI tool call arguments must be a JSON object",
            )
        })?;
        Ok(object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }
}

#[derive(Debug, Clone, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Clone, Default)]
pub struct ToolCallAccumulator {
    calls: BTreeMap<u64, PartialToolCall>,
}

impl ToolCallAccumulator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_delta(&mut self, tool_calls: &Value) {
        let Some(items) = tool_calls.as_array() else {
            return;
        };
        for (position, item) in items.iter().enumerate() {
            let Some(object) = item.as_object() else {
                continue;
            };
            let index = object
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or(position as u64);
            let entry = self.calls.entry(index).or_default();
            if let Some(id) = object.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    entry.id = id.to_string();
                }
            }
            if let Some(function) = object.get("function").and_then(Value::as_object) {
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        entry.name = name.to_string();
                    }
                }
                if let Some(arguments) = function.get("arguments") {
                    match arguments {
                        Value::String(text) => entry.arguments.push_str(text),
                        Value::Null => {}
                        other => {
                            if let Ok(text) = serde_json::to_string(other) {
                                entry.arguments.push_str(&text);
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn finish(self) -> Vec<ToolCall> {
        self.calls
            .into_iter()
            .map(|(index, call)| ToolCall {
                id: if call.id.is_empty() {
                    format!("call_{index}")
                } else {
                    call.id
                },
                name: call.name,
                arguments: call.arguments,
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct SseParser {
    line_buf: Vec<u8>,
    data_lines: Vec<String>,
    think: ThinkSplitter,
    tool_calls: ToolCallAccumulator,
    next_offset: usize,
    done: bool,
    finish_reason: Option<String>,
    usage: Option<Value>,
    error: Option<String>,
    invalid_json_lines: usize,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            line_buf: Vec::new(),
            data_lines: Vec::new(),
            think: ThinkSplitter::new(),
            tool_calls: ToolCallAccumulator::new(),
            next_offset: 0,
            done: false,
            finish_reason: None,
            usage: None,
            error: None,
            invalid_json_lines: 0,
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn invalid_json_lines(&self) -> usize {
        self.invalid_json_lines
    }

    pub fn finish_reason(&self) -> Option<&str> {
        self.finish_reason.as_deref()
    }

    pub fn usage(&self) -> Option<&Value> {
        self.usage.as_ref()
    }

    pub fn next_offset(&self) -> usize {
        self.next_offset
    }

    pub fn push_str(&mut self, chunk: &str) -> Vec<AiStreamEvent> {
        self.push_bytes(chunk.as_bytes())
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) -> Vec<AiStreamEvent> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        self.line_buf.extend_from_slice(bytes);
        while let Some(position) = self.line_buf.iter().position(|byte| *byte == b'\n') {
            let mut line_bytes: Vec<u8> = self.line_buf.drain(..=position).collect();
            line_bytes.pop();
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            self.process_line(&line, &mut out);
            if self.done {
                self.line_buf.clear();
                self.data_lines.clear();
                break;
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<AiStreamEvent> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        if !self.line_buf.is_empty() {
            let mut line_bytes = std::mem::take(&mut self.line_buf);
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            self.process_line(&line, &mut out);
        }
        if !self.data_lines.is_empty() {
            let payload = std::mem::take(&mut self.data_lines).join("\n");
            self.dispatch_payload(&payload, &mut out);
        }
        for (kind, text) in self.think.finish() {
            self.emit(&mut out, kind, &text);
        }
        if !self.done && self.error.is_none() {
            self.emit(&mut out, StreamKind::Done, "");
        }
        out
    }

    pub fn take_tool_calls(&mut self) -> Vec<ToolCall> {
        std::mem::take(&mut self.tool_calls).finish()
    }

    pub fn token_map(&self) -> BTreeMap<String, Value> {
        let mut map = BTreeMap::new();
        let Some(usage) = self.usage.as_ref().and_then(Value::as_object) else {
            return map;
        };
        let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        map.insert("in".to_string(), Value::from(number("prompt_tokens")));
        map.insert("out".to_string(), Value::from(number("completion_tokens")));
        map.insert("total".to_string(), Value::from(number("total_tokens")));
        let reasoning = usage
            .get("completion_tokens_details")
            .and_then(Value::as_object)
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        map.insert("reasoning".to_string(), Value::from(reasoning));
        map
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<AiStreamEvent>) {
        if line.is_empty() {
            if !self.data_lines.is_empty() {
                let payload = std::mem::take(&mut self.data_lines).join("\n");
                self.dispatch_payload(&payload, out);
            }
            return;
        }
        if line.starts_with(':') {
            return;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(value.to_string());
        }
    }

    fn dispatch_payload(&mut self, payload: &str, out: &mut Vec<AiStreamEvent>) {
        let trimmed = payload.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            for (kind, text) in self.think.finish() {
                self.emit(out, kind, &text);
            }
            if !self.done {
                self.emit(out, StreamKind::Done, "");
            }
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            self.invalid_json_lines = self.invalid_json_lines.saturating_add(1);
            return;
        };
        if let Some(error) = value.get("error") {
            let message = error
                .as_str()
                .or_else(|| error.get("message").and_then(Value::as_str))
                .unwrap_or("upstream stream error");
            let sanitized = sanitize_error_text(message);
            self.error = Some(sanitized.clone());
            self.emit(out, StreamKind::Error, &sanitized);
            return;
        }
        if let Some(usage) = value.get("usage").filter(|value| value.is_object()) {
            self.usage = Some(usage.clone());
        }
        let Some(choice) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
        else {
            return;
        };
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_string());
        }
        let delta = choice
            .get("delta")
            .or_else(|| choice.get("message"))
            .and_then(Value::as_object);
        let Some(delta) = delta else {
            return;
        };
        if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str) {
            if !reasoning.is_empty() {
                self.emit(out, StreamKind::Reasoning, reasoning);
            }
        }
        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            for (kind, text) in self.think.feed(content) {
                self.emit(out, kind, &text);
            }
        }
        if let Some(tool_calls) = delta.get("tool_calls") {
            self.tool_calls.apply_delta(tool_calls);
        }
    }

    fn emit(&mut self, out: &mut Vec<AiStreamEvent>, kind: StreamKind, text: &str) {
        if kind == StreamKind::Done {
            let offset = self.next_offset;
            self.done = true;
            out.push(AiStreamEvent {
                done: true,
                kind: kind.as_str().to_string(),
                offset,
                text: String::new(),
            });
            return;
        }
        if text.is_empty() {
            return;
        }
        let offset = self.next_offset;
        self.next_offset = self.next_offset.saturating_add(text.len());
        out.push(AiStreamEvent {
            done: false,
            kind: kind.as_str().to_string(),
            offset,
            text: text.to_string(),
        });
    }
}

fn sanitize_error_text(message: &str) -> String {
    let cleaned: String = message
        .chars()
        .map(|character| {
            if character.is_control() && character != '\n' && character != '\t' {
                ' '
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= 300 {
        trimmed.to_string()
    } else {
        let mut clipped: String = trimmed.chars().take(299).collect();
        clipped.push('…');
        clipped
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyStreamLine {
    pub k: String,
    pub t: String,
}

pub fn legacy_ndjson_line(event: &AiStreamEvent) -> String {
    let line = LegacyStreamLine {
        k: event.kind.clone(),
        t: event.text.clone(),
    };
    let mut encoded =
        serde_json::to_string(&line).unwrap_or_else(|_| "{\"k\":\"done\",\"t\":\"\"}".to_string());
    encoded.push('\n');
    encoded
}

pub fn parse_legacy_stream_line(line: &str) -> Option<AiStreamEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: LegacyStreamLine = serde_json::from_str(trimmed).ok()?;
    let kind = StreamKind::parse(&parsed.k)?;
    Some(AiStreamEvent {
        done: kind == StreamKind::Done,
        kind: parsed.k,
        offset: 0,
        text: parsed.t,
    })
}

#[derive(Debug, Clone)]
pub struct AiStreamBuffer {
    data: String,
    done: bool,
    overflowed: bool,
    limit_bytes: usize,
    generation: u64,
}

impl Default for AiStreamBuffer {
    fn default() -> Self {
        Self::new(STREAM_LIMIT_BYTES, 1)
    }
}

impl AiStreamBuffer {
    pub fn new(limit_bytes: usize, generation: u64) -> Self {
        Self {
            data: String::new(),
            done: false,
            overflowed: false,
            limit_bytes: limit_bytes.max(1),
            generation,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    pub fn push_event(&mut self, event: &AiStreamEvent) {
        if self.overflowed {
            return;
        }
        let line = legacy_ndjson_line(event);
        if self.data.len().saturating_add(line.len()) > self.limit_bytes {
            self.overflowed = true;
            self.data.clear();
            return;
        }
        self.data.push_str(&line);
        if event.done {
            self.done = true;
        }
    }

    pub fn push_events(&mut self, events: &[AiStreamEvent]) {
        for event in events {
            self.push_event(event);
        }
    }

    pub fn read(&self, offset: usize) -> AiStreamChunk {
        self.read_with_generation(offset, self.generation)
    }

    pub fn read_with_generation(&self, offset: usize, generation: u64) -> AiStreamChunk {
        if self.overflowed
            || generation != self.generation
            || offset > self.data.len()
            || !self.data.is_char_boundary(offset)
        {
            return AiStreamChunk {
                done: false,
                offset: 0,
                reset_required: true,
                text: String::new(),
            };
        }
        AiStreamChunk {
            done: self.done,
            offset: self.data.len(),
            reset_required: false,
            text: self.data[offset..].to_string(),
        }
    }
}

#[derive(Debug, Default)]
pub struct StreamEventQueue {
    events: VecDeque<AiStreamEvent>,
}

impl StreamEventQueue {
    pub fn push(&mut self, event: AiStreamEvent) {
        self.events.push_back(event);
    }

    pub fn pop(&mut self) -> Option<AiStreamEvent> {
        self.events.pop_front()
    }
}

pub fn ordered_text(events: &[AiStreamEvent]) -> String {
    events
        .iter()
        .filter(|event| event.kind == "content")
        .map(|event| event.text.as_str())
        .collect::<Vec<_>>()
        .join("")
}
