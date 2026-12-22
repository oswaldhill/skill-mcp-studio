mod support;

use std::fs;
use std::path::PathBuf;

use support::workspace_root;

fn guard_path() -> PathBuf {
    workspace_root().join("scripts/macos_keychain_guard.sh")
}

#[cfg(target_os = "macos")]
mod harness {
    use super::*;
    use std::path::Path;
    use std::process::{Command, Output};

    use support::TempDir;

    const SECURITY_STUB: &str = r#"#!/usr/bin/env bash
set -u
STATE_DIR="${STUB_STATE_DIR:?}"
case "${1:-}" in
  list-keychains)
    if [ "${2:-}" = "-d" ] && [ "${3:-}" = "user" ]; then
      case "${4:-}" in
        -s)
          if [ "${SECURITY_SILENT_FAIL:-0}" = "1" ]; then exit 0; fi
          shift 4
          : > "$STATE_DIR/list"
          for kc in "$@"; do
            case "$kc" in
              "") ;;
              *) printf '"%s"\n' "$kc" >> "$STATE_DIR/list" ;;
            esac
          done
          exit 0
          ;;
        "")
          cat "$STATE_DIR/list" 2>/dev/null
          exit 0
          ;;
      esac
    fi
    exit 0
    ;;
  default-keychain)
    if [ "${2:-}" = "-s" ]; then
      if [ "${SECURITY_SILENT_FAIL:-0}" = "1" ]; then exit 0; fi
      printf '%s' "${3:-}" > "$STATE_DIR/default"
      exit 0
    fi
    if [ -f "$STATE_DIR/default" ]; then
      printf '    "%s"\n' "$(cat "$STATE_DIR/default")"
    fi
    exit 0
    ;;
esac
exit 0
"#;

    const DEFAULTS_STUB: &str = r#"#!/usr/bin/env bash
set -u
STATE_DIR="${STUB_STATE_DIR:?}"
case "${1:-}" in
  write)
    if [ "${2:-}" = "com.apple.security" ] && [ "${3:-}" = "DLDBSearchList" ]; then
      shift 4
      : > "$STATE_DIR/defaults-args"
      for a in "$@"; do printf '%s\n' "$a" >> "$STATE_DIR/defaults-args"; done
      : > "$STATE_DIR/list"
      for a in "$@"; do
        rest="${a#*<key>DbName</key><string>}"
        [ "$rest" = "$a" ] && continue
        path="${rest%%</string>*}"
        [ -n "$path" ] && printf '"%s"\n' "$path" >> "$STATE_DIR/list"
      done
      exit 0
    fi
    ;;
  export)
    if [ -f "$STATE_DIR/list" ]; then
      cp "$STATE_DIR/list" "${3:-/dev/null}"
    else
      : > "${3:-/dev/null}"
    fi
    exit 0
    ;;
  import)
    if [ -f "${3:-}" ]; then cp "${3:-}" "$STATE_DIR/list"; fi
    exit 0
    ;;
esac
exit 0
"#;

    pub struct GuardHarness {
        pub temp: TempDir,
        pub bin: PathBuf,
        pub state: PathBuf,
        pub home: PathBuf,
        pub valid_kc: PathBuf,
        pub other_kc: PathBuf,
        pub ghost_kc: PathBuf,
    }

    fn write_executable(path: &Path, content: &str) {
        fs::write(path, content).expect("write stub");
        let mut permissions = fs::metadata(path).expect("stub metadata").permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o755);
        }
        fs::set_permissions(path, permissions).expect("chmod stub");
    }

    impl GuardHarness {
        pub fn new(label: &str) -> Self {
            let temp = TempDir::new(label);
            let bin = temp.path().join("bin");
            let state = temp.path().join("state");
            let home = temp.path().join("home");
            let prefix = temp.path().join("tmp");
            fs::create_dir_all(&bin).expect("bin dir");
            fs::create_dir_all(&state).expect("state dir");
            fs::create_dir_all(&home).expect("home dir");
            fs::create_dir_all(&prefix).expect("tmp dir");
            write_executable(&bin.join("security"), SECURITY_STUB);
            write_executable(&bin.join("defaults"), DEFAULTS_STUB);
            let valid_kc = temp.path().join("login.keychain-db");
            let other_kc = temp.path().join("synthetic-other.keychain-db");
            let ghost_kc = temp.path().join("does-not-exist.keychain");
            fs::write(&valid_kc, b"").expect("valid keychain");
            fs::write(&other_kc, b"").expect("other keychain");
            Self {
                temp,
                bin,
                state,
                home,
                valid_kc,
                other_kc,
                ghost_kc,
            }
        }

        pub fn seed(&self, keychains: &[&Path], default: Option<&Path>) {
            let mut text = String::new();
            for keychain in keychains {
                text.push_str(&format!("\"{}\"\n", keychain.display()));
            }
            fs::write(self.state.join("list"), text).expect("seed list");
            if let Some(default) = default {
                fs::write(self.state.join("default"), default.display().to_string())
                    .expect("seed default");
            } else {
                let _ = fs::remove_file(self.state.join("default"));
            }
        }

        pub fn run(&self, args: &[&str], silent_fail: bool) -> Output {
            let path = std::env::join_paths([
                self.bin.clone(),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/usr/sbin"),
                PathBuf::from("/sbin"),
            ])
            .expect("PATH");
            Command::new("/bin/bash")
                .arg(guard_path())
                .args(args)
                .env_clear()
                .env("PATH", path)
                .env("HOME", &self.home)
                .env("TMPDIR", self.temp.path().join("tmp"))
                .env("STUB_STATE_DIR", &self.state)
                .env("SECURITY_SILENT_FAIL", if silent_fail { "1" } else { "0" })
                .env("LC_ALL", "C")
                .output()
                .expect("run keychain guard")
        }

        pub fn list_lines(&self) -> Vec<String> {
            let path = self.state.join("list");
            let Ok(text) = fs::read_to_string(path) else {
                return Vec::new();
            };
            text.lines()
                .map(|line| line.trim().trim_matches('"').to_string())
                .filter(|line| !line.is_empty())
                .collect()
        }
    }
}

#[cfg(target_os = "macos")]
use harness::GuardHarness;

#[cfg(target_os = "macos")]
fn output_text(output: &std::process::Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[cfg(target_os = "macos")]
#[test]
fn test_check_passes_when_all_entries_exist() {
    let harness = GuardHarness::new("guard-check-healthy");
    harness.seed(
        &[&harness.valid_kc, &harness.other_kc],
        Some(&harness.valid_kc),
    );
    let output = harness.run(&["check"], false);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(stdout.contains("健康"), "{stdout}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_check_rejects_ghost_entry() {
    let harness = GuardHarness::new("guard-check-ghost");
    harness.seed(
        &[&harness.ghost_kc, &harness.valid_kc],
        Some(&harness.valid_kc),
    );
    let output = harness.run(&["check"], false);
    let (_stdout, stderr) = output_text(&output);
    assert!(!output.status.success());
    assert!(stderr.contains("幽灵条目"), "{stderr}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_check_rejects_missing_login() {
    let harness = GuardHarness::new("guard-check-login");
    harness.seed(&[&harness.other_kc], Some(&harness.other_kc));
    let output = harness.run(&["check"], false);
    let (_stdout, stderr) = output_text(&output);
    assert!(!output.status.success());
    assert!(stderr.contains("login.keychain"), "{stderr}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_check_rejects_dangling_default_keychain() {
    let harness = GuardHarness::new("guard-check-default");
    harness.seed(&[&harness.valid_kc], Some(&harness.ghost_kc));
    let output = harness.run(&["check"], false);
    let (_stdout, stderr) = output_text(&output);
    assert!(!output.status.success());
    assert!(stderr.contains("默认钥匙串"), "{stderr}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_repair_removes_ghost_and_keeps_valid() {
    let harness = GuardHarness::new("guard-repair-ghost");
    harness.seed(
        &[&harness.ghost_kc, &harness.valid_kc, &harness.other_kc],
        Some(&harness.valid_kc),
    );
    let output = harness.run(&["repair"], false);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert_eq!(
        harness.list_lines(),
        vec![
            harness.valid_kc.display().to_string(),
            harness.other_kc.display().to_string()
        ]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn test_repair_falls_back_to_defaults_when_security_is_silent() {
    let harness = GuardHarness::new("guard-repair-fallback");
    harness.seed(
        &[&harness.ghost_kc, &harness.valid_kc],
        Some(&harness.valid_kc),
    );
    let output = harness.run(&["repair"], true);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(harness.state.join("defaults-args").exists());
    assert_eq!(
        harness.list_lines(),
        vec![harness.valid_kc.display().to_string()]
    );
    assert!(stderr.contains("回退 defaults"), "{stderr}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_repair_deduplicates_entries() {
    let harness = GuardHarness::new("guard-repair-dedupe");
    harness.seed(
        &[&harness.valid_kc, &harness.valid_kc, &harness.other_kc],
        Some(&harness.valid_kc),
    );
    let output = harness.run(&["repair"], false);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(!stdout.contains("无需修复"), "{stdout}");
    assert_eq!(
        harness.list_lines(),
        vec![
            harness.valid_kc.display().to_string(),
            harness.other_kc.display().to_string()
        ]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn test_repair_dry_run_changes_nothing() {
    let harness = GuardHarness::new("guard-repair-dry-run");
    harness.seed(
        &[&harness.ghost_kc, &harness.valid_kc],
        Some(&harness.valid_kc),
    );
    let before = harness.list_lines();
    let output = harness.run(&["repair", "--dry-run"], false);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert_eq!(harness.list_lines(), before);
    assert!(stdout.contains("dry-run"), "{stdout}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_repair_does_not_invent_missing_keychains() {
    let harness = GuardHarness::new("guard-repair-no-invent");
    harness.seed(
        &[&harness.ghost_kc, &harness.other_kc],
        Some(&harness.other_kc),
    );
    let unrelated = harness.temp.path().join("unrelated.keychain-db");
    fs::write(&unrelated, b"").expect("unrelated keychain");
    let output = harness.run(&["repair"], false);
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    let lines = harness.list_lines();
    assert!(!lines.contains(&unrelated.display().to_string()));
    assert!(lines.contains(&harness.other_kc.display().to_string()));
    assert!(!lines.contains(&harness.ghost_kc.display().to_string()));
}

#[cfg(target_os = "macos")]
#[test]
fn test_snapshot_and_restore_round_trip() {
    let harness = GuardHarness::new("guard-snapshot-restore");
    harness.seed(
        &[&harness.valid_kc, &harness.other_kc],
        Some(&harness.valid_kc),
    );
    let snapshot = harness.temp.path().join("snap/kc.plist");
    let output = harness.run(
        &["snapshot", snapshot.to_str().expect("snapshot path")],
        false,
    );
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert!(snapshot.exists());
    let default_file = PathBuf::from(format!("{}.default-keychain", snapshot.display()));
    assert!(default_file.exists());

    let original_list = harness.list_lines();
    fs::write(harness.state.join("list"), "").expect("clear list");
    let _ = fs::remove_file(harness.state.join("default"));
    let output = harness.run(
        &["restore", snapshot.to_str().expect("snapshot path")],
        false,
    );
    let (stdout, stderr) = output_text(&output);
    assert!(output.status.success(), "{stdout}{stderr}");
    assert_eq!(harness.list_lines(), original_list);
    assert_eq!(
        fs::read_to_string(harness.state.join("default")).expect("restored default"),
        harness.valid_kc.display().to_string()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn test_unknown_subcommand_fails() {
    let harness = GuardHarness::new("guard-unknown");
    let output = harness.run(&["bogus"], false);
    let (_stdout, stderr) = output_text(&output);
    assert!(!output.status.success());
    assert!(stderr.contains("未知子命令"), "{stderr}");
}

#[test]
fn test_guard_is_executable() {
    let guard = guard_path();
    assert!(guard.exists(), "守卫脚本缺失");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&guard)
            .expect("guard metadata")
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "守卫脚本没有可执行位");
    }
}

#[test]
fn test_guard_uses_readback_verification() {
    let text = fs::read_to_string(guard_path()).expect("read guard");
    assert!(text.contains("same_list"));
    assert!(text.contains("security 写入未生效"));
}

#[test]
fn test_guard_never_touches_system_keychain_domain() {
    let text = fs::read_to_string(guard_path()).expect("read guard");
    assert!(!text.contains("-d system"));
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or("");
        let mut cursor = 0usize;
        while let Some(found) = code[cursor..].find("sudo") {
            let index = cursor + found;
            let after = &code[index + 4..];
            if after.chars().next().is_some_and(char::is_whitespace) {
                let before = code[..index].trim_end();
                let executable = before.is_empty()
                    || before.ends_with(';')
                    || before.ends_with('&')
                    || before.ends_with('|')
                    || before.ends_with("$(");
                assert!(!executable, "脚本里出现提权调用: {}", line.trim());
            }
            cursor = index + 4;
        }
    }
}

#[test]
fn test_build_dmg_invokes_guard() {
    let text =
        fs::read_to_string(workspace_root().join("scripts/build_dmg.sh")).expect("read build_dmg");
    assert!(text.contains("macos_keychain_guard.sh"));
    assert!(text.contains("ensure"));
}

#[test]
fn test_release_checks_but_does_not_mutate() {
    let text =
        fs::read_to_string(workspace_root().join("scripts/release.sh")).expect("read release");
    assert!(text.contains("macos_keychain_guard.sh"));
    assert!(text.contains("check"));
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or("");
        assert!(!code.contains("\"$ROOT/scripts/macos_keychain_guard.sh\" repair"));
        assert!(!code.contains("\"$ROOT/scripts/macos_keychain_guard.sh\" ensure"));
    }
}
