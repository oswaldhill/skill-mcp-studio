use serde_json::Value;
use sms_ai::{
    legacy_ndjson_line, parse_legacy_stream_line, AiStreamBuffer, SseParser, StreamKind,
    ThinkSplitter, ToolCallAccumulator,
};
use sms_contracts::AiStreamEvent;

#[test]
fn think_splitter_handles_tags_split_across_chunks() {
    let mut splitter = ThinkSplitter::new();
    assert!(splitter.feed("<th").is_empty());
    let first = splitter.feed("ink>abc</thi");
    assert_eq!(first, vec![(StreamKind::Reasoning, "abc".to_string())]);
    let second = splitter.feed("nk>def");
    assert_eq!(second, vec![(StreamKind::Content, "def".to_string())]);
    assert!(splitter.finish().is_empty());

    let mut splitter = ThinkSplitter::new();
    let out = splitter.feed("before<think>inside");
    assert_eq!(
        out,
        vec![
            (StreamKind::Content, "before".to_string()),
            (StreamKind::Reasoning, "inside".to_string()),
        ]
    );
    let tail = splitter.finish();
    assert_eq!(tail, Vec::new());

    let mut unfinished = ThinkSplitter::new();
    assert_eq!(
        unfinished.feed("<think>pending</thi"),
        vec![(StreamKind::Reasoning, "pending".to_string())]
    );
    assert_eq!(
        unfinished.finish(),
        vec![(StreamKind::Reasoning, "</thi".to_string())]
    );
}

#[test]
fn sse_parser_orders_events_handles_crlf_utf8_and_done() {
    let mut parser = SseParser::new();
    let body = concat!(
        ": comment\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"<think>r1</think>\",",
        "\"reasoning_content\":\"explicit\"}}]}\r\n\r\n",
        "data: not-json\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"晓\"}}]}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    );
    let bytes = body.as_bytes();
    let split = bytes
        .windows(3)
        .position(|window| window == [0xE6, 0x99, 0x93].as_slice())
        .unwrap()
        + 1;
    let mut events = parser.push_bytes(&bytes[..split]);
    events.extend(parser.push_bytes(&bytes[split..]));
    assert_eq!(parser.invalid_json_lines(), 1);
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["reasoning", "reasoning", "content", "done"]);
    assert_eq!(events[0].text, "explicit");
    assert_eq!(events[1].text, "r1");
    assert_eq!(events[2].text, "晓");
    assert!(events
        .windows(2)
        .all(|pair| pair[0].offset <= pair[1].offset));
    assert!(events.last().unwrap().done);
    assert!(parser.is_done());
    assert!(parser.finish().is_empty());
}

#[test]
fn sse_parser_accumulates_tool_calls_and_finish_reason() {
    let mut parser = SseParser::new();
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",",
        "\"function\":{\"name\":\"search_market\",\"arguments\":\"{\\\"query\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",",
        "\"function\":{\"name\":\"list_skills\",\"arguments\":\"{\\\"keyword\\\":\\\"a\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,",
        "\"function\":{\"arguments\":\"\\\"pdf\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],",
        "\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3,\"total_tokens\":10}}\n\n",
        "data: [DONE]\n\n"
    );
    let events = parser.push_str(body);
    assert!(events.last().unwrap().done);
    assert_eq!(parser.finish_reason(), Some("tool_calls"));
    let calls = parser.take_tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].id, "call_a");
    assert_eq!(calls[0].name, "list_skills");
    assert_eq!(
        calls[0].parse_arguments().unwrap()["keyword"],
        Value::String("a".to_string())
    );
    assert_eq!(calls[1].id, "call_b");
    assert_eq!(
        calls[1].parse_arguments().unwrap()["query"],
        Value::String("pdf".to_string())
    );
    assert_eq!(parser.token_map()["total"], Value::from(10));
}

#[test]
fn sse_parser_reports_error_payloads() {
    let mut parser = SseParser::new();
    let events = parser.push_str("data: {\"error\":{\"message\":\"bad request\"}}\n\n");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "error");
    assert_eq!(parser.error_message(), Some("bad request"));
    assert!(!parser.is_done());
}

#[test]
fn legacy_ndjson_and_stream_buffer_roundtrip_and_reset() {
    let event = AiStreamEvent {
        done: false,
        kind: "content".to_string(),
        offset: 12,
        text: "hello".to_string(),
    };
    let line = legacy_ndjson_line(&event);
    let parsed = parse_legacy_stream_line(&line).unwrap();
    assert_eq!(parsed.kind, "content");
    assert_eq!(parsed.text, "hello");
    assert!(!parsed.done);

    let mut buffer = AiStreamBuffer::new(1024, 7);
    buffer.push_event(&event);
    buffer.push_event(&AiStreamEvent {
        done: true,
        kind: "done".to_string(),
        offset: 17,
        text: String::new(),
    });
    let first = buffer.read(0);
    assert!(!first.reset_required);
    assert!(first.done);
    assert!(first.text.contains("\"k\":\"content\""));
    assert_eq!(first.offset, buffer.byte_len());
    assert!(!buffer.read(first.offset).reset_required);
    assert!(buffer.read(first.offset + 1).reset_required);
    assert!(buffer.read_with_generation(0, 8).reset_required);

    let mut tiny = AiStreamBuffer::new(5, 1);
    tiny.push_event(&event);
    assert!(tiny.read(0).reset_required);
}

#[test]
fn tool_call_accumulator_handles_missing_ids_and_object_arguments() {
    let mut accumulator = ToolCallAccumulator::new();
    accumulator.apply_delta(&serde_json::json!([
        {"function": {"name": "list_skills", "arguments": {"keyword": "x"}}}
    ]));
    let calls = accumulator.finish();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_0");
    assert_eq!(
        calls[0].parse_arguments().unwrap()["keyword"],
        Value::String("x".to_string())
    );
}
