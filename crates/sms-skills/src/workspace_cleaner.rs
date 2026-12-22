use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sms_foundation::process::{ProcessRunner, ProcessSpec};
use sms_foundation::CancellationToken;

use crate::backup::copy_tree;

pub const TEMP_PATTERNS: &[&str] = &[
    "__pycache__",
    "*.pyc",
    "*.pyo",
    ".DS_Store",
    "Thumbs.db",
    "*.bak",
    "*.tmp",
    "*.temp",
    ".coverage",
    "coverage.xml",
    "*.log",
    ".ruff_cache",
    ".mypy_cache",
    ".pytest_cache",
];

const PRUNE_DIRS: &[&str] = &[
    ".git",
    ".gitignore",
    "node_modules",
    "venv",
    ".venv",
    ".sms-cleanup-backup",
];

const AUTO_EXTENSIONS: &[&str] = &[
    ".py",
    ".md",
    ".yaml",
    ".yml",
    ".json",
    ".sh",
    ".txt",
    ".toml",
    ".cfg",
    ".ini",
    ".rs",
    ".go",
    ".ts",
    ".tsx",
    ".jsx",
    ".js",
    ".java",
    ".c",
    ".cpp",
    ".h",
    ".hpp",
    ".rb",
    ".php",
    ".swift",
    ".kt",
    ".scala",
    ".lua",
    ".r",
    ".sql",
    ".html",
    ".css",
    ".xml",
    ".csv",
    ".lock",
    ".editorconfig",
    ".prettierrc",
    ".eslintrc",
    ".ps1",
    ".psm1",
    ".bat",
    ".cmd",
    ".makefile",
    ".mk",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempCleanResult {
    pub removed_count: usize,
    pub removed: Vec<String>,
    pub errors: Vec<String>,
    pub dry_run: bool,
    pub backup: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCleanliness {
    pub is_git_repo: bool,
    pub has_uncommitted: bool,
    pub is_clean: bool,
    pub untracked: Vec<String>,
    pub modified: Vec<String>,
    pub staged: Vec<String>,
    pub temp_files_found: Vec<String>,
    pub temp_file_count: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrackedClassification {
    pub auto_add: Vec<String>,
    pub ask: Vec<String>,
    pub auto_delete: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCleanOptions {
    pub allow_commit: bool,
    pub allow_push: bool,
    pub dry_run: bool,
    pub commit_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCommitResult {
    pub committed: bool,
    pub hash: String,
    pub count: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsureWorkspaceResult {
    pub workspace_dir: String,
    pub initial_clean: bool,
    pub final_clean: bool,
    pub commit_result: Option<WorkspaceCommitResult>,
    pub untracked_result: Option<UntrackedClassification>,
    pub temp_clean_result: Option<TempCleanResult>,
    pub message: String,
    pub errors: Vec<String>,
}

pub fn is_temp_file(path: &Path) -> bool {
    let Some(basename) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    for pattern in TEMP_PATTERNS {
        if let Some(ext) = pattern.strip_prefix("*.") {
            if basename.ends_with(&format!(".{ext}")) {
                return true;
            }
        } else if basename == *pattern {
            return true;
        }
    }
    false
}

pub fn is_suspicious_file(path: &Path) -> bool {
    let Some(basename) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    matches!(
        basename,
        ".env"
            | ".env.local"
            | ".env.production"
            | "secret"
            | "token"
            | "credentials"
            | "id_rsa"
            | "id_ed25519"
    ) || [".key", ".pem", ".p12", ".pfx"]
        .iter()
        .any(|extension| basename.ends_with(extension))
}

pub fn is_large_file(path: &Path, threshold_mb: u64) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.len() > threshold_mb * 1024 * 1024)
        .unwrap_or(false)
}

pub fn scan_temp_files(workspace_dir: &Path) -> Vec<String> {
    let mut temp_files = Vec::new();
    scan_temp_dir(workspace_dir, true, &mut temp_files);
    temp_files
}

fn scan_temp_dir(directory: &Path, root: bool, output: &mut Vec<String>) {
    if output.len() >= 50 {
        return;
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if output.len() >= 50 {
            return;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let _ = root;
        if metadata.is_dir() && PRUNE_DIRS.contains(&name) {
            continue;
        }
        if is_temp_file(&path) {
            output.push(path.to_string_lossy().into_owned());
            continue;
        }
        if metadata.is_dir() {
            scan_temp_dir(&path, false, output);
        }
    }
}

pub fn classify_untracked(workspace_dir: &Path, untracked: &[String]) -> UntrackedClassification {
    let mut auto_add = Vec::new();
    let mut ask = Vec::new();
    let mut auto_delete = Vec::new();
    for relative in untracked {
        let full = workspace_dir.join(relative);
        if is_temp_file(&full) {
            auto_delete.push(relative.clone());
        } else if is_suspicious_file(&full) || is_large_file(&full, 10) {
            ask.push(relative.clone());
        } else {
            let extension = full
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| format!(".{}", extension.to_lowercase()))
                .unwrap_or_default();
            if AUTO_EXTENSIONS.contains(&extension.as_str()) {
                auto_add.push(relative.clone());
            } else {
                ask.push(relative.clone());
            }
        }
    }
    UntrackedClassification {
        auto_add,
        ask,
        auto_delete,
    }
}

pub fn clean_temp_files(workspace_dir: &Path, dry_run: bool) -> TempCleanResult {
    let candidates = scan_temp_files(workspace_dir);
    if dry_run {
        let count = candidates.len();
        return TempCleanResult {
            removed_count: count,
            removed: candidates,
            errors: Vec::new(),
            dry_run: true,
            backup: None,
            message: if count == 0 {
                "✅ 无临时文件需要清理".to_string()
            } else {
                format!("🔍 预览: 将清理 {count} 个临时文件")
            },
        };
    }
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%.6f").to_string();
    let backup_root = workspace_dir.join(".sms-cleanup-backup").join(stamp);
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    let mut backup_used = false;
    for path in candidates {
        let full = PathBuf::from(&path);
        let Ok(relative) = full.strip_prefix(workspace_dir) else {
            continue;
        };
        let backup_path = backup_root.join(relative);
        let backup_result = if let Some(parent) = backup_path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())
        } else {
            Ok(())
        }
        .and_then(|_| {
            if full.is_dir() {
                copy_tree(&full, &backup_path).map_err(|error| error.to_string())
            } else if full.is_file() {
                fs::copy(&full, &backup_path)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            } else {
                Ok(())
            }
        });
        if let Err(error) = backup_result {
            errors.push(format!("{path}: 备份失败：{error}"));
            continue;
        }
        backup_used = true;
        let delete_result = if full.is_dir() && !full.is_symlink() {
            fs::remove_dir_all(&full)
        } else {
            fs::remove_file(&full)
        };
        match delete_result {
            Ok(()) => removed.push(path),
            Err(error) => errors.push(format!("{path}: {error}")),
        }
    }
    let message = if removed.is_empty() {
        "✅ 无临时文件需要清理".to_string()
    } else if errors.is_empty() {
        format!("🧹 已清理 {} 个临时文件", removed.len())
    } else {
        format!(
            "🧹 已清理 {} 个临时文件，{} 个失败",
            removed.len(),
            errors.len()
        )
    };
    TempCleanResult {
        removed_count: removed.len(),
        removed,
        errors,
        dry_run: false,
        backup: backup_used.then(|| backup_root.to_string_lossy().into_owned()),
        message,
    }
}

async fn run_git(
    runner: &dyn ProcessRunner,
    workspace_dir: &Path,
    args: &[&str],
) -> Result<String, String> {
    let mut spec = ProcessSpec::new("git");
    spec.args = args.iter().map(|arg| (*arg).to_string()).collect();
    spec.cwd = Some(workspace_dir.to_path_buf());
    spec.timeout = Duration::from_secs(30);
    match runner.run(spec, CancellationToken::new()).await {
        Ok(output) if output.status == Some(0) => {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
        Ok(output) => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        Err(error) => Err(error.message),
    }
}

async fn run_git_with_confirmation(
    runner: &dyn ProcessRunner,
    workspace_dir: &Path,
    args: &[&str],
    allow_commit: bool,
    allow_push: bool,
) -> Result<String, String> {
    let is_commit = args.first().is_some_and(|arg| *arg == "commit");
    let is_push = args.first().is_some_and(|arg| *arg == "push");
    if is_commit && !allow_commit {
        return Err("commit requires explicit confirmation".to_string());
    }
    if is_push && !allow_push {
        return Err("push requires explicit confirmation".to_string());
    }
    run_git(runner, workspace_dir, args).await
}

pub async fn check_workspace_cleanliness(
    runner: &dyn ProcessRunner,
    workspace_dir: &Path,
) -> WorkspaceCleanliness {
    let mut result = WorkspaceCleanliness {
        is_git_repo: false,
        has_uncommitted: false,
        is_clean: true,
        untracked: Vec::new(),
        modified: Vec::new(),
        staged: Vec::new(),
        temp_files_found: Vec::new(),
        temp_file_count: 0,
        message: String::new(),
    };
    if !workspace_dir.join(".git").exists() {
        result.message = "⏭️ 非 git 仓库，跳过工作区检查".to_string();
        return result;
    }
    result.is_git_repo = true;
    match run_git(runner, workspace_dir, &["diff", "--name-only"]).await {
        Ok(stdout) => result.modified = lines(&stdout),
        Err(error) => {
            result.message = format!("❌ git status 异常: {error}");
            return result;
        }
    }
    match run_git(
        runner,
        workspace_dir,
        &["ls-files", "--others", "--exclude-standard"],
    )
    .await
    {
        Ok(stdout) => result.untracked = lines(&stdout),
        Err(error) => {
            result.message = format!("❌ git status 异常: {error}");
            return result;
        }
    }
    match run_git(runner, workspace_dir, &["diff", "--cached", "--name-only"]).await {
        Ok(stdout) => result.staged = lines(&stdout),
        Err(error) => {
            result.message = format!("❌ git status 异常: {error}");
            return result;
        }
    }
    result.has_uncommitted =
        !result.modified.is_empty() || !result.untracked.is_empty() || !result.staged.is_empty();
    result.is_clean = !result.has_uncommitted;
    result.temp_files_found = scan_temp_files(workspace_dir);
    result.temp_file_count = result.temp_files_found.len();
    result.message = if result.is_clean && result.temp_file_count == 0 {
        "✅ 工作区整洁，无未提交文件，无临时文件".to_string()
    } else if result.is_clean {
        format!(
            "✅ 无未提交文件，但有 {} 个临时文件可清理",
            result.temp_file_count
        )
    } else {
        let mut parts = Vec::new();
        if !result.modified.is_empty() {
            parts.push(format!("{} 个已修改", result.modified.len()));
        }
        if !result.untracked.is_empty() {
            parts.push(format!("{} 个未跟踪", result.untracked.len()));
        }
        if !result.staged.is_empty() {
            parts.push(format!("{} 个已暂存", result.staged.len()));
        }
        format!("⚠️ 工作区有变更: {}", parts.join("，"))
    };
    result
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

pub async fn ensure_workspace_clean(
    runner: &dyn ProcessRunner,
    workspace_dir: &Path,
    options: &WorkspaceCleanOptions,
) -> EnsureWorkspaceResult {
    let mut result = EnsureWorkspaceResult {
        workspace_dir: workspace_dir.to_string_lossy().into_owned(),
        initial_clean: false,
        final_clean: false,
        commit_result: None,
        untracked_result: None,
        temp_clean_result: None,
        message: String::new(),
        errors: Vec::new(),
    };
    let cleanliness = check_workspace_cleanliness(runner, workspace_dir).await;
    if !cleanliness.is_git_repo {
        result.message = "⏭️ 非 git 仓库，跳过清理".to_string();
        return result;
    }
    result.initial_clean = cleanliness.is_clean;
    if cleanliness.is_clean && cleanliness.temp_file_count == 0 {
        result.final_clean = true;
        result.message = "✅ 工作区初始即为干净状态".to_string();
        return result;
    }
    if options.dry_run {
        result.message = format!("🔍 预览: {}", cleanliness.message);
        return result;
    }
    let mut modified = cleanliness.modified.clone();
    modified.extend(cleanliness.staged.iter().cloned());
    modified.sort();
    modified.dedup();
    if !modified.is_empty() && options.allow_commit {
        let mut add_args = vec!["add", "--"];
        add_args.extend(modified.iter().map(String::as_str));
        match run_git_with_confirmation(runner, workspace_dir, &add_args, true, false).await {
            Ok(_) => {
                let message = options
                    .commit_message
                    .as_deref()
                    .unwrap_or("chore: auto-commit workspace changes");
                match run_git_with_confirmation(
                    runner,
                    workspace_dir,
                    &["commit", "-m", message],
                    options.allow_commit,
                    false,
                )
                .await
                {
                    Ok(_) => {
                        let hash =
                            run_git(runner, workspace_dir, &["rev-parse", "--short", "HEAD"])
                                .await
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                        result.commit_result = Some(WorkspaceCommitResult {
                            committed: true,
                            hash: hash.clone(),
                            count: modified.len(),
                            message: format!("✅ 已提交 {} 个文件 → {hash}", modified.len()),
                        });
                        if options.allow_push {
                            match run_git_with_confirmation(
                                runner,
                                workspace_dir,
                                &["push"],
                                true,
                                options.allow_push,
                            )
                            .await
                            {
                                Ok(_) => {}
                                Err(error) => result.errors.push(format!("push: {error}")),
                            }
                        }
                    }
                    Err(error) => result.errors.push(format!("commit: {error}")),
                }
            }
            Err(error) => result.errors.push(format!("git add: {error}")),
        }
    }
    let classification = classify_untracked(workspace_dir, &cleanliness.untracked);
    if options.allow_commit && !classification.auto_add.is_empty() {
        let mut add_args = vec!["add", "--"];
        add_args.extend(classification.auto_add.iter().map(String::as_str));
        match run_git(runner, workspace_dir, &add_args).await {
            Ok(_) => {
                let message = options
                    .commit_message
                    .as_deref()
                    .unwrap_or("chore: add new workspace files");
                match run_git_with_confirmation(
                    runner,
                    workspace_dir,
                    &["commit", "-m", message],
                    options.allow_commit,
                    false,
                )
                .await
                {
                    Ok(_) => {}
                    Err(error) => result.errors.push(format!("commit untracked: {error}")),
                }
            }
            Err(error) => result.errors.push(format!("git add untracked: {error}")),
        }
    }
    result.untracked_result = Some(classification);
    if cleanliness.temp_file_count > 0 {
        let temp = clean_temp_files(workspace_dir, false);
        for error in &temp.errors {
            result.errors.push(format!("temp_clean: {error}"));
        }
        result.temp_clean_result = Some(temp);
    }
    let final_state = check_workspace_cleanliness(runner, workspace_dir).await;
    result.final_clean = final_state.is_clean && final_state.temp_file_count == 0;
    result.message = if result.final_clean {
        "✅ 工作区已完全清理干净".to_string()
    } else {
        "⚠️ 清理完成，但仍有遗留".to_string()
    };
    result
}

pub fn format_cleanliness_report(cleanliness: &WorkspaceCleanliness) -> String {
    if !cleanliness.is_git_repo {
        return format!(
            "{}\n{}\n{}",
            "-".repeat(60),
            cleanliness.message,
            "-".repeat(60)
        );
    }
    let mut lines = vec![
        "-".repeat(60),
        format!(
            "  {} Git 工作区状态:",
            if cleanliness.is_clean {
                "✅"
            } else {
                "⚠️"
            }
        ),
        String::new(),
    ];
    for (label, values) in [
        ("已修改", &cleanliness.modified),
        ("未跟踪", &cleanliness.untracked),
        ("已暂存", &cleanliness.staged),
    ] {
        if !values.is_empty() {
            lines.push(format!("    {label} ({}):", values.len()));
            for value in values.iter().take(5) {
                lines.push(format!("      {value}"));
            }
            if values.len() > 5 {
                lines.push(format!("      ... 还有 {} 个", values.len() - 5));
            }
        }
    }
    if cleanliness.temp_file_count > 0 {
        lines.push(format!("    临时文件: {} 个", cleanliness.temp_file_count));
    }
    if cleanliness.modified.is_empty()
        && cleanliness.untracked.is_empty()
        && cleanliness.staged.is_empty()
    {
        lines.push("    ✅ 无未提交文件".to_string());
    }
    if cleanliness.temp_file_count == 0 {
        lines.push("    ✅ 无临时文件".to_string());
    }
    lines.push(String::new());
    lines.push(format!("  {}", cleanliness.message));
    lines.push("-".repeat(60));
    lines.join("\n")
}

pub fn format_clean_result(result: &EnsureWorkspaceResult) -> String {
    let mut lines = vec![
        String::new(),
        "=".repeat(60),
        "  工作区清理报告".to_string(),
        "=".repeat(60),
        format!("  工作区: {}", result.workspace_dir),
        format!(
            "  初始状态: {}",
            if result.initial_clean {
                "✅ 干净"
            } else {
                "⚠️ 有变更"
            }
        ),
        String::new(),
    ];
    if let Some(commit) = &result.commit_result {
        lines.push(format!("  已修改文件提交: {}", commit.message));
    }
    if let Some(untracked) = &result.untracked_result {
        lines.push(format!(
            "  未跟踪文件处理: {} 自动添加 / {} 需确认 / {} 自动删除",
            untracked.auto_add.len(),
            untracked.ask.len(),
            untracked.auto_delete.len()
        ));
    }
    if let Some(temp) = &result.temp_clean_result {
        lines.push(format!("  临时文件清理: {}", temp.message));
    }
    lines.push(String::new());
    lines.push(format!(
        "  最终状态: {}",
        if result.final_clean {
            "✅ 干净"
        } else {
            "⚠️ 仍有遗留"
        }
    ));
    lines.push(format!("  {}", result.message));
    if !result.errors.is_empty() {
        lines.push(format!("  ⚠️ 错误 ({}):", result.errors.len()));
        for error in result.errors.iter().take(5) {
            lines.push(format!("    - {error}"));
        }
    }
    lines.push("=".repeat(60));
    lines.join("\n")
}

#[allow(dead_code)]
fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect()
}
