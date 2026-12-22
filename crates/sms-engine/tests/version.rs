use sms_engine::version;

#[test]
fn current_version_comes_from_version_json() {
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../../../version.json")).unwrap();
    let info = version::current();
    assert_eq!(info.version, expected["version"].as_str().unwrap());
    assert_eq!(info.build, expected["build"].as_u64().unwrap());
    assert_eq!(info.build_number, info.build);
    assert!(info.semver_ok);
    assert_eq!(
        info.full,
        format!("v{} (build {})", info.version, info.build)
    );
}

#[test]
fn invalid_version_is_not_misreported_as_semver() {
    let info = version::parse(r#"{"version":"dev","build":"12"}"#);
    assert!(!info.semver_ok);
    assert_eq!(info.version, "dev");
    assert_eq!(info.build, 12);
    assert_eq!(info.build_number, 12);
    assert_eq!(info.full, "dev (build 12)");
}
