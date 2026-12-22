use std::fs;
use std::time::Duration;

use sms_foundation::process::{ProcessRunner, ProcessSpec, SystemProcessRunner};
use sms_foundation::CancellationToken;
use sms_skills::workspace_cleaner::{
    check_workspace_cleanliness, classify_untracked, clean_temp_files, ensure_workspace_clean,
    is_large_file, is_suspicious_file, is_temp_file, scan_temp_files, WorkspaceCleanOptions,
};
use tempfile::tempdir;

fn write(path: &std::path::Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

#[test]
fn classifies_temp_suspicious_large_and_source_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write(&root.join("__pycache__/x.pyc"), "x");
    write(&root.join(".env"), "SECRET=x");
    write(&root.join("main.rs"), "fn main() {}");
    write(&root.join("unknown.xyz"), "?");
    assert!(is_temp_file(&root.join("__pycache__/x.pyc")));
    assert!(is_temp_file(&root.join("something.log")));
    assert!(is_suspicious_file(&root.join(".env")));
    assert!(!is_large_file(&root.join("main.rs"), 10));
    let classified = classify_untracked(
        root,
        &[
            "__pycache__/x.pyc".to_string(),
            ".env".to_string(),
            "main.rs".to_string(),
            "unknown.xyz".to_string(),
        ],
    );
    assert!(classified
        .auto_delete
        .contains(&"__pycache__/x.pyc".to_string()));
    assert!(classified.ask.contains(&".env".to_string()));
    assert!(classified.auto_add.contains(&"main.rs".to_string()));
    assert!(classified.ask.contains(&"unknown.xyz".to_string()));
}

#[test]
fn temp_cleanup_dry_run_and_actual_backup() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write(&root.join("__pycache__/x.pyc"), "cache");
    write(&root.join("keep.rs"), "fn main() {}");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(&root.join(".git/inside.log"), "do not scan");
    let found = scan_temp_files(root);
    assert!(found.iter().all(|path| !path.contains(".git/")));
    let dry = clean_temp_files(root, true);
    assert!(dry.dry_run);
    assert_eq!(dry.removed_count, 1);
    assert!(root.join("__pycache__/x.pyc").exists());

    let actual = clean_temp_files(root, false);
    assert_eq!(actual.removed_count, 1);
    assert!(!root.join("__pycache__").exists());
    assert!(root.join("keep.rs").exists());
    let backup = actual.backup.unwrap();
    assert!(std::path::Path::new(&backup)
        .join("__pycache__/x.pyc")
        .is_file());
}

#[tokio::test]
async fn git_status_and_clean_flow_use_process_runner() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    let runner = SystemProcessRunner::new();
    for args in [
        vec!["init"],
        vec!["config", "user.name", "Test"],
        vec!["config", "user.email", "test@example.invalid"],
    ] {
        let mut spec = ProcessSpec::new("git");
        spec.args = args.iter().map(|arg| (*arg).to_string()).collect();
        spec.cwd = Some(root.clone());
        spec.timeout = Duration::from_secs(30);
        let output = runner.run(spec, CancellationToken::new()).await.unwrap();
        assert_eq!(output.status, Some(0));
    }
    write(&root.join("tracked.txt"), "v1\n");
    let mut spec = ProcessSpec::new("git");
    spec.args = vec!["add".to_string(), "tracked.txt".to_string()];
    spec.cwd = Some(root.clone());
    runner.run(spec, CancellationToken::new()).await.unwrap();
    let mut spec = ProcessSpec::new("git");
    spec.args = vec!["commit".to_string(), "-m".to_string(), "init".to_string()];
    spec.cwd = Some(root.clone());
    runner.run(spec, CancellationToken::new()).await.unwrap();

    write(&root.join("tracked.txt"), "v2\n");
    write(&root.join("new.rs"), "fn x() {}\n");
    write(&root.join("temp.tmp"), "tmp\n");
    let cleanliness = check_workspace_cleanliness(&runner, &root).await;
    assert!(cleanliness.is_git_repo);
    assert!(!cleanliness.is_clean);
    assert!(cleanliness.modified.contains(&"tracked.txt".to_string()));
    assert!(cleanliness.untracked.contains(&"new.rs".to_string()));
    assert!(cleanliness.temp_file_count >= 1);

    let no_commit = ensure_workspace_clean(&runner, &root, &WorkspaceCleanOptions::default()).await;
    assert!(!no_commit.final_clean);
    assert!(root.join("new.rs").is_file());

    let committed = ensure_workspace_clean(
        &runner,
        &root,
        &WorkspaceCleanOptions {
            allow_commit: true,
            allow_push: false,
            dry_run: false,
            commit_message: Some("chore: clean workspace".to_string()),
        },
    )
    .await;
    assert!(committed
        .commit_result
        .as_ref()
        .is_some_and(|result| result.committed));
    assert!(!root.join("temp.tmp").exists());
}
