use std::fs;
use std::sync::Arc;

use serde_json::{json, Value};
use sms_config::codec_jsonc::mask_jsonc_comments;
use sms_config::codec_toml::{parse_reasonix_json, parse_reasonix_toml, parse_toml_to_json};
use sms_config::validate_config_text;
use sms_foundation::{AllowedRoots, FakeSecretStore, PathPolicy, SymlinkPolicy};
use sms_mcp::endpoint_store::{
    add_endpoint, remove_endpoint, update_endpoint, AddEndpointOptions, EndpointWriteContext,
    RemoveEndpointOptions, UpdateEndpointOptions,
};
use sms_mcp::render::{
    parse_yaml_document, render_mcp_entry, render_without_entries, semantic_patch_matches,
    ConfigFormat, EntrySpec,
};

fn keys(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

fn http_spec(name: &str, url: &str) -> EntrySpec {
    EntrySpec::http(name, url)
}

fn assert_crlf_only(text: &str) {
    assert!(
        !text.replace("\r\n", "").contains('\n'),
        "found a bare LF in CRLF-preserving output"
    );
}

#[test]
fn byte_preserving_renders() {
    jsonc_preserves_comments_multibyte_slashes_and_round_trips();
    plain_yaml_preserves_comments_anchors_js_quotes_crlf_and_multibyte();
    toml_uses_toml_edit_and_preserves_comments_multiline_strings_and_dotted_keys();
}

fn overlay_context(root: &std::path::Path) -> EndpointWriteContext {
    let policy = PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    );
    EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy,
        Arc::new(FakeSecretStore::new()),
    )
}

#[test]
fn jsonc_preserves_comments_multibyte_slashes_and_round_trips() {
    let original = concat!(
        "{\n",
        "  // 顶部注释 // 不是字符串\n",
        "  \"theme\": \"dark // keep\",\n",
        "  \"label\": \"中文🙂\",\n",
        "  \"mcpServers\": {\n",
        "    // 容器注释\n",
        "    \"keep\": {\n",
        "      \"url\": \"https://keep.example.invalid/a//b\", // 字符串含 //\n",
        "      \"headers\": {\"Authorization\": \"Bearer keep-token\"}\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let spec = http_spec("test", "https://test.example.invalid/mcp");

    let rendered = render_mcp_entry(ConfigFormat::Jsonc, &keys(&["mcpServers"]), &spec, original)
        .expect("render jsonc");
    assert!(rendered.contains("  // 顶部注释 // 不是字符串\n"));
    assert!(rendered.contains("  \"theme\": \"dark // keep\",\n"));
    assert!(rendered.contains("  \"label\": \"中文🙂\",\n"));
    assert!(rendered.contains("    // 容器注释\n"));
    assert!(rendered.contains("\"url\": \"https://keep.example.invalid/a//b\", // 字符串含 //"));
    assert!(rendered.ends_with("}\n"));

    let parsed: serde_json::Value =
        serde_json::from_str(&mask_jsonc_comments(&rendered)).expect("parse jsonc");
    assert_eq!(
        parsed["mcpServers"]["test"]["url"],
        "https://test.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcpServers"]["keep"]["url"],
        "https://keep.example.invalid/a//b"
    );
    assert!(semantic_patch_matches(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &rendered,
        &spec
    )
    .expect("semantic check"));

    let updated_spec = http_spec("test", "https://test.example.invalid/mcp/v2");
    let updated = render_mcp_entry(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &updated_spec,
        &rendered,
    )
    .expect("update jsonc");
    assert!(updated.contains("  // 顶部注释 // 不是字符串\n"));
    assert!(updated.contains("\"url\": \"https://keep.example.invalid/a//b\", // 字符串含 //"));
    assert!(updated.contains("  \"label\": \"中文🙂\",\n"));
    assert!(semantic_patch_matches(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &updated,
        &updated_spec
    )
    .expect("updated semantic check"));

    let removed = render_without_entries(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &updated,
        &keys(&["test"]),
    )
    .expect("remove jsonc entry");
    assert!(removed.contains("  // 顶部注释 // 不是字符串\n"));
    assert!(removed.contains("\"url\": \"https://keep.example.invalid/a//b\", // 字符串含 //"));
    assert!(removed.contains("  \"label\": \"中文🙂\",\n"));
    let parsed_removed: serde_json::Value =
        serde_json::from_str(&mask_jsonc_comments(&removed)).expect("parse removed jsonc");
    assert!(parsed_removed["mcpServers"].get("test").is_none());
    assert!(parsed_removed["mcpServers"].get("keep").is_some());
}

#[test]
fn plain_yaml_preserves_comments_anchors_js_quotes_crlf_and_multibyte() {
    let original = concat!(
        "# 顶部注释\r\n",
        "model: sample\r\n",
        "custom_anchor: &base  # anchor comment\r\n",
        "  keep: true\r\n",
        "  nested: [one, two]\r\n",
        "custom_ref: *base\r\n",
        "disabled: !!js process.env.DISABLE === '1'\r\n",
        "quoted: \"keep // # not comment\"\r\n",
        "single: 'single ''quote'''\r\n",
        "unicode: \"中文🙂\"\r\n",
        "mcp_servers:\r\n",
        "  keep:\r\n",
        "    url: https://keep.example.invalid/a//b  # keep comment\r\n",
        "    headers:\r\n",
        "      Authorization: \"Bearer keep\"\r\n",
        "\r\n",
        "\r\n",
    );
    let spec = http_spec("test", "https://test.example.invalid/mcp");

    let rendered = render_mcp_entry(ConfigFormat::Yaml, &keys(&["mcp_servers"]), &spec, original)
        .expect("render yaml");
    assert_crlf_only(&rendered);
    assert!(rendered.starts_with(concat!(
        "# 顶部注释\r\n",
        "model: sample\r\n",
        "custom_anchor: &base  # anchor comment\r\n",
        "  keep: true\r\n",
        "  nested: [one, two]\r\n",
        "custom_ref: *base\r\n",
        "disabled: !!js process.env.DISABLE === '1'\r\n",
        "quoted: \"keep // # not comment\"\r\n",
        "single: 'single ''quote'''\r\n",
        "unicode: \"中文🙂\"\r\n",
    )));
    assert!(rendered.contains("    url: https://keep.example.invalid/a//b  # keep comment\r\n"));
    assert!(rendered.contains("\r\n\r\n\r\n") || rendered.ends_with("\r\n\r\n\r\n"));
    assert!(rendered.ends_with("\r\n\r\n\r\n"));

    let parsed = parse_yaml_document(&rendered).expect("parse yaml");
    assert_eq!(
        parsed["mcp_servers"]["test"]["url"],
        "https://test.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcp_servers"]["keep"]["url"],
        "https://keep.example.invalid/a//b"
    );
    assert_eq!(parsed["unicode"], "中文🙂");
    assert!(semantic_patch_matches(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &rendered,
        &spec
    )
    .expect("semantic check"));

    let updated_spec = http_spec("test", "https://test.example.invalid/mcp/v2");
    let updated = render_mcp_entry(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &updated_spec,
        &rendered,
    )
    .expect("update yaml");
    assert_crlf_only(&updated);
    assert!(updated.contains("custom_anchor: &base  # anchor comment\r\n"));
    assert!(updated.contains("custom_ref: *base\r\n"));
    assert!(updated.contains("disabled: !!js process.env.DISABLE === '1'\r\n"));
    assert!(updated.contains("quoted: \"keep // # not comment\"\r\n"));
    assert!(updated.contains("unicode: \"中文🙂\"\r\n"));
    assert!(updated.ends_with("\r\n\r\n\r\n"));
    assert!(semantic_patch_matches(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &updated,
        &updated_spec
    )
    .expect("updated semantic check"));

    let removed = render_without_entries(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &updated,
        &keys(&["test"]),
    )
    .expect("remove yaml entry");
    assert_crlf_only(&removed);
    assert!(removed.contains("custom_anchor: &base  # anchor comment\r\n"));
    assert!(removed.contains("disabled: !!js process.env.DISABLE === '1'\r\n"));
    assert!(removed.contains("unicode: \"中文🙂\"\r\n"));
    let parsed_removed = parse_yaml_document(&removed).expect("parse removed yaml");
    assert!(parsed_removed["mcp_servers"].get("test").is_none());
    assert!(parsed_removed["mcp_servers"].get("keep").is_some());
}

#[test]
fn yaml_scalar_update_preserves_quotes_comments_anchors_crlf_and_permissions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    let original = concat!(
        "# 顶部注释 // 保留\r\n",
        "custom_anchor: &base  # anchor comment\r\n",
        "  keep: true\r\n",
        "custom_ref: *base\r\n",
        "profiles:\r\n",
        "  keep:\r\n",
        "    name: 'old name'  # keep tail\r\n",
        "    url: \"https://keep.example.invalid/a//b\"\r\n",
        "    note: \"中文 // 不是注释\"\r\n",
        "\r\n",
        "\r\n",
    );
    fs::write(&overlay, original).expect("write overlay");
    let policy = PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    );
    let context = EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy,
        Arc::new(FakeSecretStore::new()),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "keep": {
                "name": "old name",
                "url": "https://keep.example.invalid/a//b"
            }
        }
    });

    update_endpoint(
        &context,
        &config,
        "keep",
        &UpdateEndpointOptions {
            name: Some("新的名字".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update scalar name");

    let written = fs::read_to_string(&overlay).expect("read overlay");
    assert_crlf_only(&written);
    assert!(written.contains("# 顶部注释 // 保留\r\n"));
    assert!(written.contains("custom_anchor: &base  # anchor comment\r\n"));
    assert!(written.contains("custom_ref: *base\r\n"));
    assert!(written.contains("    name: '新的名字'  # keep tail\r\n"));
    assert!(written.contains("    url: \"https://keep.example.invalid/a//b\"\r\n"));
    assert!(written.contains("    note: \"中文 // 不是注释\"\r\n"));
    assert!(written.ends_with("\r\n\r\n\r\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&overlay).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn yaml_flow_mapping_edits_preserve_unrelated_members_and_comments() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    let original = concat!(
        "# flow header\r\n",
        "profiles: {\"keep\": { \"name\": \"keep\", \"url\": \"https://keep.example.invalid/mcp\" }, \"demo\": {'name': 'old', \"url\": \"https://demo.example.invalid/mcp\"}} # map comment\r\n",
        "other: \"中文 // keep\"\r\n",
    );
    fs::write(&overlay, original).expect("write overlay");
    let policy = PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    );
    let context = EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy,
        Arc::new(FakeSecretStore::new()),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "keep": {
                "name": "keep",
                "url": "https://keep.example.invalid/mcp"
            },
            "demo": {
                "name": "old",
                "url": "https://demo.example.invalid/mcp"
            }
        }
    });
    update_endpoint(
        &context,
        &config,
        "demo",
        &UpdateEndpointOptions {
            name: Some("new".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update flow member");
    let updated = fs::read_to_string(&overlay).expect("updated overlay");
    assert_crlf_only(&updated);
    assert!(updated.contains("# flow header\r\n"));
    assert!(updated.contains(
        "{\"keep\": { \"name\": \"keep\", \"url\": \"https://keep.example.invalid/mcp\" }, "
    ));
    assert!(updated.contains(
        "\"demo\": {'name': 'new', \"url\": \"https://demo.example.invalid/mcp\"}} # map comment\r\n"
    ));
    assert!(updated.contains("other: \"中文 // keep\"\r\n"));

    remove_endpoint(&context, &config, "keep", &RemoveEndpointOptions::default())
        .expect("remove flow member");
    let removed = fs::read_to_string(&overlay).expect("removed overlay");
    assert_crlf_only(&removed);
    assert!(!removed.contains("\"keep\": {"));
    assert!(removed.contains(
        "\"demo\": {'name': 'new', \"url\": \"https://demo.example.invalid/mcp\"}} # map comment\r\n"
    ));
    assert!(removed.contains("# flow header\r\n"));
    assert!(removed.contains("other: \"中文 // keep\"\r\n"));
    let parsed = parse_yaml_document(&removed).expect("parse removed");
    assert!(parsed["profiles"].get("keep").is_none());
    assert_eq!(parsed["profiles"]["demo"]["name"], "new");
}

#[test]
fn toml_uses_toml_edit_and_preserves_comments_multiline_strings_and_dotted_keys() {
    let original = concat!(
        "# toml comment preserved by toml_edit // keep\r\n",
        "[mcp_servers.example]\r\n",
        "url = \"https://example.invalid/mcp?x=a//b\"\r\n",
        "command = \"\"\"multi\r\n",
        "line\r\n",
        "value\"\"\"\r\n",
        "note = \"中文🙂\"\r\n",
        "[mcp_servers.\"dotted.name\"]\r\n",
        "url = \"https://dotted.example.invalid/mcp\"\r\n",
        "\r\n",
    );
    let spec = http_spec("test", "https://test.example.invalid/mcp");

    let rendered = render_mcp_entry(ConfigFormat::Toml, &keys(&["mcp_servers"]), &spec, original)
        .expect("render toml");
    assert_crlf_only(&rendered);
    assert!(rendered.contains("# toml comment preserved by toml_edit // keep"));
    assert!(
        rendered.contains("command = \"\"\"multi\r\nline\r\nvalue\"\"\""),
        "multiline TOML string changed: {rendered:?}"
    );
    assert!(rendered.contains("[mcp_servers.\"dotted.name\"]"));
    assert!(rendered.contains("url = \"https://example.invalid/mcp?x=a//b\""));
    assert!(rendered.contains("note = \"中文🙂\""));
    assert!(rendered.contains("[mcp_servers.test]"));
    assert!(semantic_patch_matches(
        ConfigFormat::Toml,
        &keys(&["mcp_servers"]),
        &rendered,
        &spec
    )
    .expect("semantic check"));

    let parsed = parse_toml_to_json(&rendered).expect("parse toml");
    assert_eq!(
        parsed["mcp_servers"]["test"]["url"],
        "https://test.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcp_servers"]["dotted.name"]["url"],
        "https://dotted.example.invalid/mcp"
    );

    let removed = render_without_entries(
        ConfigFormat::Toml,
        &keys(&["mcp_servers"]),
        original,
        &keys(&["dotted.name"]),
    )
    .expect("remove dotted toml section");
    assert_crlf_only(&removed);
    assert!(removed.contains("# toml comment preserved by toml_edit // keep"));
    assert!(removed.contains("command = \"\"\"multi\r\nline\r\nvalue\"\"\""));
    assert!(!removed.contains("[mcp_servers.\"dotted.name\"]"));
    assert!(removed.contains("note = \"中文🙂\""));
    let parsed_removed = parse_toml_to_json(&removed).expect("parse removed toml");
    assert!(parsed_removed["mcp_servers"].get("dotted.name").is_none());
    assert!(parsed_removed["mcp_servers"].get("example").is_some());
}

#[test]
fn reasonix_json_preserves_array_formatting_and_supports_stdio_and_http() {
    let original = concat!(
        "{\n",
        "  \"mcp\": [\n",
        "    \"keep=keep --flag\",\n",
        "    \"old=npx -y old-server\"\n",
        "  ]\n",
        "}\n",
    );
    let http = http_spec("test", "https://test.example.invalid/mcp");
    let rendered = render_mcp_entry(ConfigFormat::Reasonix, &keys(&["mcp"]), &http, original)
        .expect("render reasonix json");
    assert!(rendered.contains("    \"keep=keep --flag\",\n"));
    assert!(rendered.contains("    \"old=npx -y old-server\",\n"));
    assert!(rendered.contains("    \"test=https://test.example.invalid/mcp\"\n"));
    let parsed = parse_reasonix_json(&rendered).expect("parse reasonix json");
    assert_eq!(
        parsed["test"].get("command").and_then(|v| v.as_str()),
        Some("https://test.example.invalid/mcp")
    );
    assert!(
        semantic_patch_matches(ConfigFormat::Reasonix, &keys(&["mcp"]), &rendered, &http)
            .expect("http semantic check")
    );

    let stdio = EntrySpec::stdio("local", "node", ["server.js", "--stdio"]);
    let with_stdio = render_mcp_entry(ConfigFormat::Reasonix, &keys(&["mcp"]), &stdio, &rendered)
        .expect("render reasonix stdio");
    assert!(with_stdio.contains("\"local=node server.js --stdio\""));
    assert!(
        semantic_patch_matches(ConfigFormat::Reasonix, &keys(&["mcp"]), &with_stdio, &stdio)
            .expect("stdio semantic check")
    );

    let removed = render_without_entries(
        ConfigFormat::Reasonix,
        &keys(&["mcp"]),
        &with_stdio,
        &keys(&["old"]),
    )
    .expect("remove reasonix item");
    assert!(removed.contains("\"keep=keep --flag\""));
    assert!(removed.contains("\"test=https://test.example.invalid/mcp\""));
    assert!(!removed.contains("old="));
    let parsed_removed = parse_reasonix_json(&removed).expect("parse removed reasonix");
    assert!(!parsed_removed.contains_key("old"));
    assert!(parsed_removed.contains_key("keep"));
}

#[test]
fn reasonix_toml_preserves_inline_plugins_and_comment() {
    let original = concat!(
        "# reasonix plugin array\r\n",
        "plugins = [\r\n",
        "  { name = \"keep\", command = \"keep --flag\" },\r\n",
        "  { name = \"old\", command = \"npx -y old-server\" },\r\n",
        "]\r\n",
    );
    let spec = http_spec("test", "https://test.example.invalid/mcp");
    let rendered = render_mcp_entry(
        ConfigFormat::ReasonixToml,
        &keys(&["plugins"]),
        &spec,
        original,
    )
    .expect("render reasonix toml");
    assert_crlf_only(&rendered);
    assert!(rendered.contains("# reasonix plugin array"));
    assert!(rendered.contains("{ name = \"keep\", command = \"keep --flag\" }"));
    assert!(rendered.contains("{ name = \"old\", command = \"npx -y old-server\" }"));
    assert!(rendered.contains("name = \"test\""));
    let parsed = parse_reasonix_toml(&rendered).expect("parse reasonix toml");
    assert_eq!(parsed["test"]["url"], "https://test.example.invalid/mcp");
    assert!(semantic_patch_matches(
        ConfigFormat::ReasonixToml,
        &keys(&["plugins"]),
        &rendered,
        &spec
    )
    .expect("semantic check"));

    let removed = render_without_entries(
        ConfigFormat::ReasonixToml,
        &keys(&["plugins"]),
        &rendered,
        &keys(&["old"]),
    )
    .expect("remove reasonix toml item");
    assert_crlf_only(&removed);
    assert!(removed.contains("# reasonix plugin array"));
    assert!(removed.contains("name = \"keep\""));
    assert!(!removed.contains("name = \"old\""));
    let parsed_removed = parse_reasonix_toml(&removed).expect("parse removed reasonix toml");
    assert!(!parsed_removed.contains_key("old"));
    assert!(parsed_removed.contains_key("keep"));
}

#[test]
fn cordis_yaml_preserves_js_tag_comments_crlf_and_removes_one_block() {
    let original = concat!(
        "# cordis patch with custom tag\r\n",
        "- id: mcp-remote\r\n",
        "  config:\r\n",
        "    serverName: example-remote\r\n",
        "    url: https://example.invalid/mcp\r\n",
        "  disabled: !!js process.env.DISABLE === '1'\r\n",
        "- id: mcp-old\r\n",
        "  config:\r\n",
        "    serverName: old\r\n",
        "    url: https://old.example.invalid/mcp\r\n",
        "- id: keep-entry\r\n",
        "  config:\r\n",
        "    note: keep-me\r\n",
    );
    let spec = http_spec("test", "https://test.example.invalid/mcp");
    let rendered = render_mcp_entry(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &spec,
        original,
    )
    .expect("render cordis");
    assert_crlf_only(&rendered);
    assert!(rendered.starts_with(original));
    assert!(rendered.contains("  disabled: !!js process.env.DISABLE === '1'\r\n"));
    assert!(rendered.contains("    serverName: test\r\n"));
    assert!(semantic_patch_matches(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &rendered,
        &spec
    )
    .expect("semantic check"));

    let removed = render_without_entries(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        original,
        &keys(&["old"]),
    )
    .expect("remove cordis block");
    assert_crlf_only(&removed);
    assert!(removed.contains("# cordis patch with custom tag\r\n"));
    assert!(removed.contains("  disabled: !!js process.env.DISABLE === '1'\r\n"));
    assert!(removed.contains("serverName: example-remote"));
    assert!(removed.contains("note: keep-me"));
    assert!(!removed.contains("serverName: old"));
    let parsed = parse_yaml_document(&removed).expect("parse cordis");
    assert_eq!(parsed.as_array().expect("cordis array").len(), 2);
}

#[test]
fn cordis_yaml_removal_preserves_inter_block_comments_and_blank_lines() {
    let original = concat!(
        "# header\r\n",
        "- id: mcp-drop\r\n",
        "  config:\r\n",
        "    serverName: drop\r\n",
        "    url: https://drop.example.invalid/mcp\r\n",
        "\r\n",
        "# keep comment for next block\r\n",
        "- id: mcp-keep\r\n",
        "  config:\r\n",
        "    serverName: keep\r\n",
        "    url: https://keep.example.invalid/mcp\r\n",
        "\r\n",
    );
    let removed = render_without_entries(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        original,
        &keys(&["drop"]),
    )
    .expect("remove cordis block");
    assert_crlf_only(&removed);
    assert!(removed.contains("# header\r\n"));
    assert!(removed.contains("# keep comment for next block\r\n"));
    assert!(removed.contains("- id: mcp-keep\r\n"));
    assert!(!removed.contains("serverName: drop"));
    let parsed = parse_yaml_document(&removed).expect("parse cordis");
    assert_eq!(parsed.as_array().expect("cordis array").len(), 1);
}

#[test]
fn new_files_for_every_format_emit_parseable_documents() {
    let formats = [
        ConfigFormat::Json,
        ConfigFormat::Jsonc,
        ConfigFormat::Yaml,
        ConfigFormat::Toml,
        ConfigFormat::Reasonix,
        ConfigFormat::ReasonixToml,
        ConfigFormat::CordisYaml,
    ];
    for format in formats {
        let spec = http_spec("test", "https://test.example.invalid/mcp");
        let key_path = match format {
            ConfigFormat::Reasonix => keys(&["mcp"]),
            ConfigFormat::ReasonixToml => keys(&["plugins"]),
            ConfigFormat::CordisYaml => keys(&["hermes"]),
            _ => keys(&["mcpServers"]),
        };
        let rendered = render_mcp_entry(format, &key_path, &spec, "")
            .unwrap_or_else(|error| panic!("render empty {format:?}: {error}"));
        validate_config_text(format.as_str(), &rendered)
            .unwrap_or_else(|error| panic!("validate empty {format:?}: {error}"));
        assert!(
            semantic_patch_matches(format, &key_path, &rendered, &spec)
                .unwrap_or_else(|error| panic!("semantic empty {format:?}: {error}")),
            "new {format:?} file failed semantic validation: {rendered}"
        );
        assert!(!rendered.trim().is_empty());
    }
}

#[test]
fn whitespace_only_existing_files_preserve_prefix_and_crlf() {
    let original = " \r\n";
    for format in [
        ConfigFormat::Json,
        ConfigFormat::Jsonc,
        ConfigFormat::Yaml,
        ConfigFormat::Toml,
        ConfigFormat::Reasonix,
        ConfigFormat::ReasonixToml,
        ConfigFormat::CordisYaml,
    ] {
        let spec = http_spec("test", "https://test.example.invalid/mcp");
        let key_path = match format {
            ConfigFormat::Reasonix => keys(&["mcp"]),
            ConfigFormat::ReasonixToml => keys(&["plugins"]),
            ConfigFormat::CordisYaml => keys(&["hermes"]),
            _ => keys(&["mcpServers"]),
        };
        let rendered = render_mcp_entry(format, &key_path, &spec, original)
            .unwrap_or_else(|error| panic!("render whitespace {format:?}: {error}"));
        assert!(
            rendered.starts_with(original),
            "whitespace prefix lost for {format:?}: {rendered:?}"
        );
        assert!(
            !rendered.replace("\r\n", "").contains('\n'),
            "bare LF introduced for {format:?}: {rendered:?}"
        );
        validate_config_text(format.as_str(), &rendered)
            .unwrap_or_else(|error| panic!("validate whitespace {format:?}: {error}"));
    }
}

#[test]
fn fixture_render_and_remove_cases_match_v1_contract() {
    let cases: Value =
        serde_json::from_str(include_str!("../../../fixtures/parity/mcp/mcp_cases.json"))
            .expect("parse mcp cases");
    let target_url = cases["target_url"].as_str().expect("target url");
    let golden: Value = serde_json::from_str(include_str!("../../../parity/golden/mcp.json"))
        .expect("parse mcp golden");
    let golden_render = &golden["cases"]["render"];
    let golden_remove = &golden["cases"]["remove"];

    let json_input = include_str!("../../../fixtures/parity/mcp/json_client.json");
    let json_rendered = render_mcp_entry(
        ConfigFormat::Json,
        &keys(&["mcpServers"]),
        &http_spec("test", target_url),
        json_input,
    )
    .expect("render json fixture");
    assert_eq!(
        json_rendered,
        golden_render["json"]["result"]
            .as_str()
            .expect("json golden")
    );
    let json_removed = render_without_entries(
        ConfigFormat::Json,
        &keys(&["mcpServers"]),
        json_input,
        &keys(&["old"]),
    )
    .expect("remove json no-op");
    assert_eq!(json_removed, json_input);
    let compact_json = "{\"mcpServers\":{\"keep\":{\"url\":\"https://example.invalid/keep\"}}}\n";
    let compact_json_removed = render_without_entries(
        ConfigFormat::Json,
        &keys(&["mcpServers"]),
        compact_json,
        &keys(&["old"]),
    )
    .expect("remove compact json no-op");
    assert_eq!(
        compact_json_removed,
        golden_remove["json"]["result"]
            .as_str()
            .expect("json remove golden")
    );

    let toml_input = include_str!("../../../fixtures/parity/mcp/toml_client.toml");
    let toml_rendered = render_mcp_entry(
        ConfigFormat::Toml,
        &keys(&["mcp_servers"]),
        &http_spec("test", target_url),
        toml_input,
    )
    .expect("render toml fixture");
    assert_eq!(
        toml_rendered,
        golden_render["toml"]["result"]
            .as_str()
            .expect("toml golden")
    );
    let toml_removed = render_without_entries(
        ConfigFormat::Toml,
        &keys(&["mcp_servers"]),
        toml_input,
        &keys(&["old"]),
    )
    .expect("remove toml no-op");
    assert_eq!(
        toml_removed,
        golden_remove["toml"]["result"]
            .as_str()
            .expect("toml remove golden")
    );

    let reasonix_input = include_str!("../../../fixtures/parity/mcp/reasonix.json");
    let reasonix_rendered = render_mcp_entry(
        ConfigFormat::Reasonix,
        &keys(&["mcp"]),
        &http_spec("test", target_url),
        reasonix_input,
    )
    .expect("render reasonix fixture");
    assert_eq!(
        reasonix_rendered,
        golden_render["reasonix"]["result"]
            .as_str()
            .expect("reasonix golden")
    );
    let reasonix_removed = render_without_entries(
        ConfigFormat::Reasonix,
        &keys(&["mcp"]),
        reasonix_input,
        &keys(&["old"]),
    )
    .expect("remove reasonix fixture");
    assert_eq!(
        reasonix_removed,
        golden_remove["reasonix"]["result"]
            .as_str()
            .expect("reasonix remove golden")
    );

    let cordis_input = include_str!("../../../fixtures/parity/mcp/cordis_client.yml");
    let cordis_rendered = render_mcp_entry(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &http_spec("test", target_url),
        cordis_input,
    )
    .expect("render cordis fixture");
    assert_eq!(
        cordis_rendered,
        golden_render["cordis_yaml"]["result"]
            .as_str()
            .expect("cordis golden")
    );
    let cordis_removed = render_without_entries(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        cordis_input,
        &keys(&["old"]),
    )
    .expect("remove cordis no-op");
    assert_eq!(
        cordis_removed,
        golden_remove["cordis_yaml"]["result"]
            .as_str()
            .expect("cordis remove golden")
    );

    let yaml_input = include_str!("../../../fixtures/parity/mcp/yaml_client.yaml");
    let yaml_rendered = render_mcp_entry(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &http_spec("test", target_url),
        yaml_input,
    )
    .expect("render yaml fixture");
    assert!(yaml_rendered.starts_with("# keep this comment\n"));
    assert_eq!(
        parse_yaml_document(&yaml_rendered).expect("parse yaml render")["mcp_servers"]["test"]
            ["url"],
        Value::String(target_url.to_string())
    );
    let yaml_removed = render_without_entries(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        yaml_input,
        &keys(&["old"]),
    )
    .expect("remove yaml no-op");
    assert_eq!(
        yaml_removed,
        golden_remove["yaml"]["result"]
            .as_str()
            .expect("yaml remove golden")
    );

    let reasonix_toml_input = include_str!("../../../fixtures/parity/mcp/reasonix.toml");
    let reasonix_toml_rendered = render_mcp_entry(
        ConfigFormat::ReasonixToml,
        &keys(&["plugins"]),
        &http_spec("test", target_url),
        reasonix_toml_input,
    )
    .expect("render reasonix toml fixture");
    assert!(reasonix_toml_rendered.starts_with("# reasonix plugin array"));
    assert!(reasonix_toml_rendered.contains("name = \"keep\""));
    assert!(reasonix_toml_rendered.contains("name = \"old\""));
    let parsed_rendered = parse_reasonix_toml(&reasonix_toml_rendered).expect("parse reasonix");
    assert_eq!(
        parsed_rendered["test"]["url"],
        Value::String(target_url.to_string())
    );
    let reasonix_toml_removed = render_without_entries(
        ConfigFormat::ReasonixToml,
        &keys(&["plugins"]),
        reasonix_toml_input,
        &keys(&["old"]),
    )
    .expect("remove reasonix toml fixture");
    assert!(reasonix_toml_removed.starts_with("# reasonix plugin array"));
    let parsed_removed =
        parse_reasonix_toml(&reasonix_toml_removed).expect("parse removed reasonix");
    assert!(parsed_removed.contains_key("keep"));
    assert!(!parsed_removed.contains_key("old"));
}

#[test]
fn toml_update_preserves_inline_comment_crlf_and_trailing_blank_lines() {
    let original = concat!(
        "# header\r\n",
        "[mcp_servers.hermes]\r\n",
        "url = \"https://old.example.invalid/mcp\" # keep url comment\r\n",
        "retries = 2\r\n",
        "\r\n",
        "\r\n",
    );
    let rendered = render_mcp_entry(
        ConfigFormat::Toml,
        &keys(&["mcp_servers"]),
        &http_spec("hermes", "https://new.example.invalid/mcp"),
        original,
    )
    .expect("update toml url");
    assert_crlf_only(&rendered);
    assert!(rendered.contains("url = \"https://new.example.invalid/mcp\" # keep url comment\r\n"));
    assert!(rendered.contains("retries = 2\r\n"));
    assert!(rendered.ends_with("\r\n\r\n\r\n"));
}

#[test]
fn yaml_null_empty_list_and_reserved_keys_edit_in_place() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let context = overlay_context(root);

    let null_overlay = root.join("null.yaml");
    let null_original = "# top\r\nprofiles: null # keep note\r\nother: keep\r\n\r\n";
    fs::write(&null_overlay, null_original).expect("write null overlay");
    let null_config = json!({"profile_sources": [&null_overlay], "profiles": {}});
    add_endpoint(
        &context,
        &null_config,
        "demo",
        &json!({"name": "demo", "url": "https://demo.example.invalid/mcp"}),
        &AddEndpointOptions::default(),
    )
    .expect("insert under null");
    let null_written = fs::read_to_string(&null_overlay).expect("read null overlay");
    assert_crlf_only(&null_written);
    assert!(null_written.contains("# top\r\n"));
    assert!(null_written.contains("# keep note"));
    assert!(null_written.contains("other: keep\r\n"));
    assert_eq!(
        parse_yaml_document(&null_written).unwrap()["profiles"]["demo"]["url"],
        "https://demo.example.invalid/mcp"
    );

    let list_overlay = root.join("list.yaml");
    fs::write(
        &list_overlay,
        "# list\r\nprofiles: [] # empty list\r\nother: keep\r\n",
    )
    .expect("write list overlay");
    let list_config = json!({"profile_sources": [&list_overlay], "profiles": {}});
    add_endpoint(
        &context,
        &list_config,
        "demo",
        &json!({"name": "demo", "url": "https://demo.example.invalid/mcp"}),
        &AddEndpointOptions::default(),
    )
    .expect("insert under empty list");
    let list_written = fs::read_to_string(&list_overlay).expect("read list overlay");
    assert_crlf_only(&list_written);
    assert!(list_written.contains("# list\r\n"));
    assert!(list_written.contains("# empty list"));
    assert!(list_written.contains("other: keep\r\n"));
    assert_eq!(
        parse_yaml_document(&list_written).unwrap()["profiles"]["demo"]["url"],
        "https://demo.example.invalid/mcp"
    );

    let numeric_overlay = root.join("numeric.yaml");
    fs::write(&numeric_overlay, "profiles: {}\n").expect("write numeric overlay");
    let numeric_config = json!({"profile_sources": [&numeric_overlay], "profiles": {}});
    add_endpoint(
        &context,
        &numeric_config,
        "123",
        &json!({"name": "numeric", "url": "https://numeric.example.invalid/mcp"}),
        &AddEndpointOptions::default(),
    )
    .expect("insert numeric key");
    let numeric_written = fs::read_to_string(&numeric_overlay).expect("read numeric");
    assert!(parse_yaml_document(&numeric_written)
        .expect("numeric key must remain a string")
        .get("profiles")
        .and_then(Value::as_object)
        .is_some_and(|profiles| profiles.contains_key("123")));
}

#[test]
fn yaml_block_scalar_and_anchored_mappings_keep_surrounding_bytes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let context = overlay_context(root);

    let block_overlay = root.join("block.yaml");
    let block_original = concat!(
        "# block scalar\r\n",
        "profiles:\r\n",
        "  demo:\r\n",
        "    name: |-\r\n",
        "      old\r\n",
        "      name\r\n",
        "    url: \"https://demo.example.invalid/mcp\" # keep url\r\n",
        "tail: keep\r\n",
        "\r\n",
    );
    fs::write(&block_overlay, block_original).expect("write block overlay");
    let block_config = json!({
        "profile_sources": [&block_overlay],
        "profiles": {
            "demo": {
                "name": "old\nname",
                "url": "https://demo.example.invalid/mcp"
            }
        }
    });
    update_endpoint(
        &context,
        &block_config,
        "demo",
        &UpdateEndpointOptions {
            name: Some("new".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("replace block scalar");
    let block_written = fs::read_to_string(&block_overlay).expect("read block written");
    assert_crlf_only(&block_written);
    assert!(block_written.contains("# block scalar\r\n"));
    assert!(block_written.contains("    name: new\r\n"));
    assert!(block_written.contains("    url: \"https://demo.example.invalid/mcp\" # keep url\r\n"));
    assert!(block_written.contains("tail: keep\r\n"));
    assert!(block_written.ends_with("\r\n\r\n"));

    let anchored_overlay = root.join("anchored.yaml");
    let anchored_original = concat!(
        "# anchored\r\n",
        "defaults: &base\r\n",
        "  keep: true\r\n",
        "profiles: &profiles\r\n",
        "  demo: &demo\r\n",
        "    name: 'old'\r\n",
        "    url: https://demo.example.invalid/mcp\r\n",
        "  drop:\r\n",
        "    name: drop\r\n",
        "    url: https://drop.example.invalid/mcp\r\n",
        "other: *base\r\n",
    );
    fs::write(&anchored_overlay, anchored_original).expect("write anchored overlay");
    let anchored_config = json!({
        "profile_sources": [&anchored_overlay],
        "profiles": {
            "demo": {
                "name": "old",
                "url": "https://demo.example.invalid/mcp"
            },
            "drop": {
                "name": "drop",
                "url": "https://drop.example.invalid/mcp"
            }
        }
    });
    update_endpoint(
        &context,
        &anchored_config,
        "demo",
        &UpdateEndpointOptions {
            name: Some("new".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update under anchored mapping");
    remove_endpoint(
        &context,
        &anchored_config,
        "drop",
        &RemoveEndpointOptions::default(),
    )
    .expect("remove anchored child mapping");
    let anchored_written = fs::read_to_string(&anchored_overlay).expect("read anchored");
    assert_crlf_only(&anchored_written);
    assert!(anchored_written.contains("defaults: &base\r\n"));
    assert!(anchored_written.contains("profiles: &profiles\r\n"));
    assert!(anchored_written.contains("  demo: &demo\r\n"));
    assert!(anchored_written.contains("    name: 'new'\r\n"));
    assert!(anchored_written.contains("other: *base\r\n"));
    assert!(!anchored_written.contains("drop.example.invalid"));
    let parsed = parse_yaml_document(&anchored_written).expect("parse anchored result");
    assert_eq!(parsed["profiles"]["demo"]["name"], "new");
    assert!(parsed["profiles"].get("drop").is_none());
    assert_eq!(parsed["other"]["keep"], true);
}

#[test]
fn cordis_empty_sequence_replacement_preserves_comments_and_crlf() {
    let original = "# header\r\n[]\r\n# tail\r\n";
    let rendered = render_mcp_entry(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &http_spec("hermes", "https://hermes.example.invalid/mcp"),
        original,
    )
    .expect("render into empty cordis sequence");
    assert_crlf_only(&rendered);
    assert!(rendered.starts_with("# header\r\n"));
    assert!(rendered.contains("# tail\r\n"));
    assert!(rendered.contains("- id: mcp-hermes\r\n"));
    let parsed = parse_yaml_document(&rendered).expect("parse cordis");
    assert_eq!(parsed.as_array().expect("cordis array").len(), 1);
    assert_eq!(
        parsed[0]["config"]["serverName"],
        Value::String("hermes".to_string())
    );
}

#[test]
fn existing_entry_updates_preserve_unrelated_fields_headers_and_comments() {
    let auth_value = "example-auth-value";
    let mut spec = http_spec("demo", "https://new.example.invalid/mcp");
    spec.auth.token = auth_value.to_string();

    let json_original = concat!(
        "{\n",
        "  // top-level comment\n",
        "  \"mcpServers\": {\n",
        "    \"demo\": {\n",
        "      \"url\": \"https://old.example.invalid/mcp\", // keep url comment\n",
        "      \"type\": \"remote\",\n",
        "      \"timeout\": 42,\n",
        "      \"headers\": {\n",
        "        \"Authorization\": \"Bearer old-value\",\n",
        "        \"X-Custom\": \"keep//me\" // keep header comment\n",
        "      },\n",
        "      \"env\": {\"KEEP\": \"yes\"}\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let json_updated = render_mcp_entry(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &spec,
        json_original,
    )
    .expect("update jsonc entry");
    assert!(json_updated.contains("// top-level comment\n"));
    assert!(json_updated.contains("// keep url comment\n"));
    assert!(json_updated.contains("\"type\": \"remote\""));
    assert!(json_updated.contains("\"timeout\": 42"));
    assert!(json_updated.contains("\"X-Custom\": \"keep//me\" // keep header comment"));
    assert!(json_updated.contains("\"env\": {\"KEEP\": \"yes\"}"));
    assert!(json_updated.contains(&format!("\"Authorization\": \"Bearer {auth_value}\"")));
    assert_eq!(
        render_mcp_entry(
            ConfigFormat::Jsonc,
            &keys(&["mcpServers"]),
            &spec,
            &json_updated,
        )
        .expect("jsonc idempotent"),
        json_updated
    );
    spec.auth.token.clear();
    let json_cleared = render_mcp_entry(
        ConfigFormat::Jsonc,
        &keys(&["mcpServers"]),
        &spec,
        &json_updated,
    )
    .expect("clear jsonc auth");
    assert!(!json_cleared.contains("Authorization"));
    assert!(json_cleared.contains("\"X-Custom\": \"keep//me\""));

    let mut spec = http_spec("demo", "https://new.example.invalid/mcp");
    spec.auth.token = auth_value.to_string();
    let yaml_original = concat!(
        "# yaml header\r\n",
        "mcp_servers:\r\n",
        "  demo:\r\n",
        "    url: \"https://old.example.invalid/mcp\" # keep url comment\r\n",
        "    type: remote\r\n",
        "    timeout: 42\r\n",
        "    headers:\r\n",
        "      Authorization: \"Bearer old-value\"\r\n",
        "      X-Custom: keep-me\r\n",
        "    env:\r\n",
        "      KEEP: \"yes\"\r\n",
    );
    let yaml_updated = render_mcp_entry(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &spec,
        yaml_original,
    )
    .expect("update yaml entry");
    assert_crlf_only(&yaml_updated);
    assert!(yaml_updated.contains("# yaml header\r\n"));
    assert!(
        yaml_updated.contains("url: \"https://new.example.invalid/mcp\" # keep url comment\r\n")
    );
    assert!(yaml_updated.contains("    type: remote\r\n"));
    assert!(yaml_updated.contains("    timeout: 42\r\n"));
    assert!(yaml_updated.contains("      X-Custom: keep-me\r\n"));
    assert!(yaml_updated.contains("      KEEP: \"yes\"\r\n"));
    assert!(yaml_updated.contains("      Authorization:"));
    assert_eq!(
        render_mcp_entry(
            ConfigFormat::Yaml,
            &keys(&["mcp_servers"]),
            &spec,
            &yaml_updated,
        )
        .expect("yaml idempotent"),
        yaml_updated
    );
    spec.auth.token.clear();
    let yaml_cleared = render_mcp_entry(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        &spec,
        &yaml_updated,
    )
    .expect("clear yaml auth");
    assert!(!yaml_cleared.contains("Authorization"));
    assert!(yaml_cleared.contains("      X-Custom: keep-me\r\n"));

    let mut spec = http_spec("demo", "https://new.example.invalid/mcp");
    spec.auth.token = auth_value.to_string();
    let cordis_original = concat!(
        "# cordis header\r\n",
        "- id: mcp-demo\r\n",
        "  name: '@deepseek-ai/dsh-mcp-client'\r\n",
        "  note: keep-note # keep top-level comment\r\n",
        "  config:\r\n",
        "    serverName: demo\r\n",
        "    transport: streamable-http\r\n",
        "    url: \"https://old.example.invalid/mcp\" # keep url comment\r\n",
        "    timeout: 42\r\n",
        "    headers:\r\n",
        "      Authorization: \"Bearer old-value\"\r\n",
        "      X-Custom: \"keep-me\"\r\n",
        "  disabled: !!js process.env.DISABLE === '1'\r\n",
        "- id: keep-entry\r\n",
        "  config:\r\n",
        "    serverName: keep\r\n",
        "    url: https://keep.example.invalid/mcp\r\n",
        "\r\n",
    );
    let cordis_updated = render_mcp_entry(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &spec,
        cordis_original,
    )
    .expect("update cordis entry");
    assert_crlf_only(&cordis_updated);
    assert!(cordis_updated.contains("# cordis header\r\n"));
    assert!(cordis_updated.contains("  note: keep-note # keep top-level comment\r\n"));
    assert!(cordis_updated
        .contains("    url: \"https://new.example.invalid/mcp\" # keep url comment\r\n"));
    assert!(cordis_updated.contains("    timeout: 42\r\n"));
    assert!(cordis_updated.contains("      X-Custom: \"keep-me\"\r\n"));
    assert!(cordis_updated.contains("  disabled: !!js process.env.DISABLE === '1'\r\n"));
    assert!(cordis_updated.contains("- id: keep-entry\r\n"));
    assert_eq!(cordis_updated.matches("- id: mcp-demo\r\n").count(), 1);
    assert_eq!(
        render_mcp_entry(
            ConfigFormat::CordisYaml,
            &keys(&["hermes"]),
            &spec,
            &cordis_updated,
        )
        .expect("cordis idempotent"),
        cordis_updated
    );
    let cordis_parsed = parse_yaml_document(&cordis_updated).expect("parse cordis");
    assert_eq!(cordis_parsed.as_array().expect("array").len(), 2);
    assert_eq!(
        cordis_parsed[0]["config"]["headers"]["Authorization"],
        Value::String(format!("Bearer {auth_value}"))
    );
    spec.auth.token.clear();
    let cordis_cleared = render_mcp_entry(
        ConfigFormat::CordisYaml,
        &keys(&["hermes"]),
        &spec,
        &cordis_updated,
    )
    .expect("clear cordis auth");
    assert!(!cordis_cleared.contains("Authorization"));
    assert!(cordis_cleared.contains("      X-Custom: \"keep-me\"\r\n"));
    assert!(cordis_cleared.contains("  disabled: !!js process.env.DISABLE === '1'\r\n"));
}

#[test]
fn yaml_removing_last_entry_keeps_empty_mapping_and_comments() {
    let original = concat!(
        "# header\r\n",
        "mcp_servers: &servers # keep map comment\r\n",
        "  # keep inner note\r\n",
        "  only:\r\n",
        "    url: https://only.example.invalid/mcp\r\n",
        "\r\n",
        "other: keep\r\n",
    );
    let removed = render_without_entries(
        ConfigFormat::Yaml,
        &keys(&["mcp_servers"]),
        original,
        &keys(&["only"]),
    )
    .expect("remove last YAML mapping entry");
    assert_crlf_only(&removed);
    assert!(removed.starts_with("# header\r\n"));
    assert!(removed.contains("mcp_servers: &servers {} # keep map comment\r\n"));
    assert!(removed.contains("  # keep inner note\r\n"));
    assert!(removed.contains("\r\nother: keep\r\n"));
    let parsed = parse_yaml_document(&removed).expect("parse removed YAML");
    assert_eq!(parsed["mcp_servers"], json!({}));
    assert_eq!(parsed["other"], "keep");
}
