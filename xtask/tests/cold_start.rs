mod support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use support::{write_file, TempDir};
use xtask::cold_start::{self, ColdStartHost, ColdStartOptions, ColdStartStatus};

struct FakeHost {
    preflight_error: Option<String>,
    texts: Rc<RefCell<Vec<String>>>,
    running: Vec<u32>,
    launched: Rc<RefCell<Vec<(PathBuf, PathBuf, PathBuf)>>>,
    activated: Rc<RefCell<usize>>,
    terminated: Rc<RefCell<usize>>,
    required_empty_home: bool,
    home_was_empty: Rc<RefCell<Option<bool>>>,
}

impl FakeHost {
    fn new(texts: Vec<&str>) -> Self {
        Self {
            preflight_error: None,
            texts: Rc::new(RefCell::new(
                texts.into_iter().map(str::to_string).collect(),
            )),
            running: vec![4242],
            launched: Rc::new(RefCell::new(Vec::new())),
            activated: Rc::new(RefCell::new(0)),
            terminated: Rc::new(RefCell::new(0)),
            required_empty_home: true,
            home_was_empty: Rc::new(RefCell::new(None)),
        }
    }
}

impl ColdStartHost for FakeHost {
    fn preflight(&self, _app: &Path) -> Result<(), String> {
        match &self.preflight_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn running_pids(&self, _app: &Path) -> Result<Vec<u32>, String> {
        Ok(self.running.clone())
    }

    fn quit(&self, _pids: &[u32]) -> Result<(), String> {
        Ok(())
    }

    fn spawn(&self, binary: &Path, home: &Path, log: &Path) -> Result<(), String> {
        if self.required_empty_home {
            let empty = std::fs::read_dir(home)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            *self.home_was_empty.borrow_mut() = Some(empty);
        }
        self.launched.borrow_mut().push((
            binary.to_path_buf(),
            home.to_path_buf(),
            log.to_path_buf(),
        ));
        Ok(())
    }

    fn activate(&self) -> Result<(), String> {
        *self.activated.borrow_mut() += 1;
        Ok(())
    }

    fn read_text(&self) -> Result<String, String> {
        let mut texts = self.texts.borrow_mut();
        if texts.len() > 1 {
            Ok(texts.remove(0))
        } else {
            Ok(texts.first().cloned().unwrap_or_default())
        }
    }

    fn terminate(&self, _app: &Path) -> Result<(), String> {
        *self.terminated.borrow_mut() += 1;
        Ok(())
    }
}

fn seed_app(temp: &TempDir) -> PathBuf {
    let app = temp.path().join("Synthetic.app");
    write_file(
        temp.path(),
        "Synthetic.app/Contents/MacOS/skill-mcp-studio",
        b"binary",
    );
    app
}

#[test]
fn cold_start_uses_empty_home_and_waits_for_version_footer() {
    let temp = TempDir::new("cold-start-pass");
    let app = seed_app(&temp);
    let host = FakeHost::new(vec!["…", "加载中\nv1.2.3 (build 248)\n"]);
    let options = ColdStartOptions {
        app: app.clone(),
        timeout_secs: 1.0,
    };
    let report = cold_start::execute_with(&options, &host, Duration::from_millis(1));
    assert_eq!(report.status, ColdStartStatus::Passed, "{}", report.detail);
    assert_eq!(report.footer.as_deref(), Some("v1.2.3 (build 248)"));
    assert_eq!(*host.home_was_empty.borrow(), Some(true));
    assert_eq!(host.launched.borrow().len(), 1);
    let launched = &host.launched.borrow()[0];
    assert_eq!(launched.0, app.join("Contents/MacOS/skill-mcp-studio"));
    assert_ne!(
        launched.1,
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
    );
    assert!(*host.activated.borrow() >= 1);
    assert_eq!(*host.terminated.borrow(), 1);
    assert!(!launched.1.exists(), "temporary HOME must be cleaned up");
}

#[test]
fn cold_start_fails_on_error_markers_and_timeout() {
    let temp = TempDir::new("cold-start-fail");
    let app = seed_app(&temp);

    let host = FakeHost::new(vec!["v1.2.3 (build 248)\nnot allowed by ACL\n"]);
    let report = cold_start::execute_with(
        &ColdStartOptions {
            app: app.clone(),
            timeout_secs: 1.0,
        },
        &host,
        Duration::from_millis(1),
    );
    assert_eq!(report.status, ColdStartStatus::Failed);
    assert!(report.detail.contains("错误文案"));
    assert_eq!(*host.terminated.borrow(), 1);

    let host = FakeHost::new(vec!["…"]);
    let report = cold_start::execute_with(
        &ColdStartOptions {
            app,
            timeout_secs: 0.02,
        },
        &host,
        Duration::from_millis(2),
    );
    assert_eq!(report.status, ColdStartStatus::Failed);
    assert!(report.detail.contains("超时") || report.detail.contains("占位"));
    assert_eq!(*host.terminated.borrow(), 1);
}

#[test]
fn unsupported_environment_is_reported_not_silently_skipped() {
    let temp = TempDir::new("cold-start-unsupported");
    let app = seed_app(&temp);
    let mut host = FakeHost::new(vec!["v1.2.3 (build 248)"]);
    host.preflight_error = Some("屏幕已锁定".to_string());
    let report = cold_start::execute_with(
        &ColdStartOptions {
            app,
            timeout_secs: 1.0,
        },
        &host,
        Duration::from_millis(1),
    );
    assert_eq!(report.status, ColdStartStatus::Unsupported);
    assert!(report.detail.contains("屏幕已锁定"));
    assert_eq!(host.launched.borrow().len(), 0);
    assert_eq!(*host.terminated.borrow(), 1);
}

#[test]
fn options_are_required_and_timeout_must_be_positive_finite() {
    assert!(cold_start::parse_args(&["--help".to_string()])
        .expect("help")
        .is_none());
    assert!(cold_start::parse_args(&[]).is_err());
    assert!(cold_start::parse_args(&["--app".to_string(), "Synthetic.app".to_string()]).is_err());
    assert!(cold_start::parse_args(&["--timeout".to_string(), "5".to_string()]).is_err());
    for bad in ["0", "-1", "NaN", "inf", "abc", ""] {
        assert!(
            cold_start::parse_args(&[
                "--app".to_string(),
                "Synthetic.app".to_string(),
                "--timeout".to_string(),
                bad.to_string(),
            ])
            .is_err(),
            "timeout {bad:?} must fail"
        );
    }
    let options = cold_start::parse_args(&[
        "--timeout".to_string(),
        "12.5".to_string(),
        "--app".to_string(),
        "Synthetic.app".to_string(),
    ])
    .expect("valid options")
    .expect("not help");
    assert_eq!(options.timeout_secs, 12.5);
    assert!(cold_start::parse_args(&[
        "--app".to_string(),
        "Synthetic.app".to_string(),
        "--timeout".to_string(),
        "5".to_string(),
        "--wat".to_string(),
    ])
    .is_err());
}
