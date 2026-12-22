use std::fs;
use std::io::Cursor;
use std::sync::Arc;

use chrono::Duration;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{json, Value};
use sms_contracts::{DshMarketRequest, ErrorCode};
use sms_dsh::{
    plan_install, plan_uninstall, repo_key, summary_from_catalog_plugin, verify_sha256,
    DshMarketService, DshPaths, MARKET_SOURCE_LABEL,
};
use sms_foundation::hash::sha256_bytes;
use sms_foundation::TestEnvironment;

fn setup() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    let dsh_home = env.root_path().join("dsh-home");
    fs::create_dir_all(dsh_home.join("profiles")).expect("profiles directory");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

fn write_profile(paths: &DshPaths, name: &str, deps: Value, bundles: Value) {
    let profile = paths.profiles_dir().join(name);
    fs::create_dir_all(&profile).expect("profile directory");
    let manifest = json!({
        "name": format!("profile-{name}"),
        "dependencies": deps,
        "dsh": {"profile": {"bundles": bundles}},
    });
    fs::write(
        profile.join("package.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
}

fn build_catalog_fixture() -> (String, Vec<u8>) {
    let plugins = json!({
        "plugins": [
            {
                "name": "example-plugin",
                "version": "1.0.0",
                "repository": "https://example.invalid/demo/example-plugin.git",
                "publishedAt": "2026-01-02T00:00:00Z",
                "catalog": {
                    "category": "tool",
                    "summary": {"en": "Example tool"}
                }
            },
            {
                "name": "@deepseek-ai/dsh-base",
                "version": "2.0.0",
                "repository": "https://example.invalid/deepseek-ai/dsh-base",
                "publishedAt": "2026-01-01T00:00:00Z",
                "catalog": {
                    "category": "integration",
                    "summary": {"zh": "基础插件"}
                }
            }
        ]
    });
    let stars = json!({"stars": {"demo/example-plugin": 12}});
    let plugins_bytes = serde_json::to_vec(&plugins).expect("plugins json");
    let stars_bytes = serde_json::to_vec(&stars).expect("stars json");
    let plugins_sha = sha256_bytes(&plugins_bytes);
    let stars_sha = sha256_bytes(&stars_bytes);
    let index = json!({
        "schemaVersion": 1,
        "count": 2,
        "builtAt": "2026-01-03T00:00:00Z",
        "plugins": {"url": "plugins.shard.json", "sha256": plugins_sha},
        "stars": {"url": "stars.shard.json", "sha256": stars_sha},
    });
    let index_bytes = serde_json::to_vec(&index).expect("index json");

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        for (name, bytes) in [
            ("package/v1/index.json", index_bytes.as_slice()),
            ("package/v1/plugins.shard.json", plugins_bytes.as_slice()),
            ("package/v1/stars.shard.json", stars_bytes.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_path(name).expect("tar path");
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, name, Cursor::new(bytes))
                .expect("append tar entry");
        }
        builder.finish().expect("finish tar");
    }
    let tarball = encoder.finish().expect("finish gzip");
    let metadata = json!({
        "dist-tags": {"latest": "1.0.0"},
        "versions": {
            "1.0.0": {
                "dist": {"tarball": "https://registry.invalid/catalog-1.0.0.tgz"}
            }
        }
    });
    (
        serde_json::to_string(&metadata).expect("metadata json"),
        tarball,
    )
}

#[tokio::test]
async fn market_cache_ranking_and_refresh_are_deterministic() {
    let (env, paths) = setup();
    let (metadata, tarball) = build_catalog_fixture();
    env.http.push_response(200, metadata.clone().into_bytes());
    env.http.push_response(200, tarball.clone());
    let service = DshMarketService::new(
        paths.clone(),
        Arc::clone(&env.http) as Arc<dyn sms_foundation::HttpClient>,
        Arc::clone(&env.clock) as Arc<dyn sms_foundation::Clock>,
    );
    let request = DshMarketRequest {
        category: None,
        mode: "featured".to_string(),
        query: None,
    };
    let first = service
        .query(&request, sms_foundation::CancellationToken::new())
        .await
        .expect("first market query");
    assert!(!first.cache_hit);
    assert_eq!(first.source, MARKET_SOURCE_LABEL);
    assert_eq!(first.items[0].name, "example-plugin");
    assert!(first.items[1].official);
    assert!(first.categories.contains(&"tool".to_string()));
    assert!(paths.market_cache_path().is_file());
    assert_eq!(env.http.requests().len(), 2);

    let second = service
        .query(&request, sms_foundation::CancellationToken::new())
        .await
        .expect("cached market query");
    assert!(second.cache_hit);
    assert_eq!(env.http.requests().len(), 2);

    env.clock.advance(Duration::hours(25));
    env.http.push_response(200, metadata.into_bytes());
    env.http.push_response(200, tarball);
    let third = service
        .query(&request, sms_foundation::CancellationToken::new())
        .await
        .expect("refreshed market query");
    assert!(!third.cache_hit);
    assert_eq!(env.http.requests().len(), 4);
    env.assert_unchanged()
        .expect("only isolated temp cache was written");
}

#[tokio::test]
async fn market_search_and_categories_modes() {
    let (env, paths) = setup();
    let (metadata, tarball) = build_catalog_fixture();
    env.http.push_response(200, metadata.into_bytes());
    env.http.push_response(200, tarball);
    let service = DshMarketService::new(
        paths.clone(),
        Arc::clone(&env.http) as Arc<dyn sms_foundation::HttpClient>,
        Arc::clone(&env.clock) as Arc<dyn sms_foundation::Clock>,
    );
    let search = service
        .query(
            &DshMarketRequest {
                category: Some("tool".to_string()),
                mode: "search".to_string(),
                query: Some("example".to_string()),
            },
            sms_foundation::CancellationToken::new(),
        )
        .await
        .expect("search");
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].name, "example-plugin");

    let categories = service
        .query(
            &DshMarketRequest {
                category: None,
                mode: "categories".to_string(),
                query: None,
            },
            sms_foundation::CancellationToken::new(),
        )
        .await
        .expect("categories");
    assert!(categories.items.is_empty());
    assert_eq!(categories.categories, vec!["integration", "tool"]);

    let error = service
        .query(
            &DshMarketRequest {
                category: None,
                mode: "search".to_string(),
                query: Some("   ".to_string()),
            },
            sms_foundation::CancellationToken::new(),
        )
        .await
        .expect_err("empty search must fail");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn tampered_shard_digest_is_rejected() {
    let (env, paths) = setup();
    let plugins = serde_json::to_vec(&json!({"plugins": [{"name": "x"}]})).expect("plugins");
    let stars = serde_json::to_vec(&json!({"stars": {}})).expect("stars");
    let index = json!({
        "plugins": {"url": "plugins.json", "sha256": "0".repeat(64)},
        "stars": {"url": "stars.json", "sha256": sha256_bytes(&stars)},
    });
    let index_bytes = serde_json::to_vec(&index).expect("index");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        for (name, bytes) in [
            ("package/v1/index.json", index_bytes.as_slice()),
            ("package/v1/plugins.json", plugins.as_slice()),
            ("package/v1/stars.json", stars.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_path(name).expect("path");
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, name, Cursor::new(bytes))
                .expect("append");
        }
        builder.finish().expect("finish tar");
    }
    let tarball = encoder.finish().expect("finish gzip");
    let metadata = json!({
        "dist-tags": {"latest": "1.0.0"},
        "versions": {
            "1.0.0": {"dist": {"tarball": "https://registry.invalid/tampered.tgz"}}
        }
    });
    env.http
        .push_response(200, serde_json::to_vec(&metadata).expect("metadata"));
    env.http.push_response(200, tarball);
    let service = DshMarketService::new(
        paths.clone(),
        Arc::clone(&env.http) as Arc<dyn sms_foundation::HttpClient>,
        Arc::clone(&env.clock) as Arc<dyn sms_foundation::Clock>,
    );
    let error = service
        .query(
            &DshMarketRequest {
                category: None,
                mode: "featured".to_string(),
                query: None,
            },
            sms_foundation::CancellationToken::new(),
        )
        .await
        .expect_err("tampered shard must be rejected");
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
}

#[tokio::test]
async fn invalid_market_request_fails_before_any_network_call() {
    let (env, paths) = setup();
    let service = DshMarketService::new(
        paths,
        Arc::clone(&env.http) as Arc<dyn sms_foundation::HttpClient>,
        Arc::clone(&env.clock) as Arc<dyn sms_foundation::Clock>,
    );
    let error = service
        .query(
            &DshMarketRequest {
                category: None,
                mode: "not-a-mode".to_string(),
                query: None,
            },
            sms_foundation::CancellationToken::new(),
        )
        .await
        .expect_err("invalid mode");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(env.http.requests().is_empty());
    env.assert_unchanged().expect("no writes");
}

#[test]
fn plan_install_uninstall_validate_profiles_packages_and_builtins() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"existing-plugin": "link:../../local-plugin"}),
        json!(["existing-plugin"]),
    );
    let plan = plan_install(&paths, "desktop", "example-plugin").expect("install plan");
    assert!(!plan.already_satisfied);
    assert_eq!(plan.profile_dir, paths.profiles_dir().join("desktop"));

    let existing = plan_install(&paths, "desktop", "existing-plugin").expect("existing plan");
    assert!(existing.already_satisfied);
    assert!(existing.notes.iter().any(|note| note.contains("link:")));

    for bad_name in [
        "",
        "--global",
        "bad;name",
        "../escape",
        "example-plugin@1.0.0",
    ] {
        let error = plan_install(&paths, "desktop", bad_name).expect_err("bad package");
        assert!(matches!(
            error.code,
            ErrorCode::BlockedPolicy | ErrorCode::InvalidArgument
        ));
    }
    for bad_profile in ["../etc", "a/b", ".."] {
        let error = plan_install(&paths, bad_profile, "example-plugin").expect_err("bad profile");
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }
    let empty_profile =
        plan_install(&paths, "", "example-plugin").expect_err("empty profile must fail");
    assert_eq!(empty_profile.code, ErrorCode::InvalidArgument);
    let missing = plan_install(&paths, "missing", "example-plugin").expect_err("missing");
    assert_eq!(missing.code, ErrorCode::InvalidArgument);
    let builtin = plan_uninstall(&paths, "desktop", "@deepseek-ai/dsh-base")
        .expect_err("builtin must be refused");
    assert_eq!(builtin.code, ErrorCode::BlockedPolicy);
    let unknown = plan_uninstall(&paths, "desktop", "other-plugin").expect_err("unknown");
    assert_eq!(unknown.code, ErrorCode::InvalidArgument);
    env.assert_unchanged().expect("planning is read-only");
}

#[test]
fn catalog_helpers_parse_repository_and_summary_without_network() {
    assert_eq!(
        repo_key("https://example.invalid/org/example-plugin.git"),
        ""
    );
    assert_eq!(
        repo_key("git+https://example.invalid/org/example-plugin.git"),
        ""
    );
    assert_eq!(repo_key("not-a-repository"), "");
    let plugin = json!({
        "catalog": {"summary": {"zh-CN": "中文摘要"}}
    });
    assert_eq!(summary_from_catalog_plugin(&plugin), "中文摘要");
    assert_eq!(summary_from_catalog_plugin(&json!({})), "");
    let blob = b"catalog";
    assert!(verify_sha256(blob, &sha256_bytes(blob)));
    assert!(!verify_sha256(blob, &"0".repeat(64)));
    assert!(verify_sha256(blob, ""));
}
