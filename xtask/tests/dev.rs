mod support;

use std::cell::RefCell;
use std::rc::Rc;

use support::{copy_dir_all, workspace_root, TempDir};
use xtask::{build_gui, dev};

fn seed_gui(root: &std::path::Path) {
    let source = workspace_root().join("gui");
    copy_dir_all(&source.join("assets"), &root.join("gui").join("assets"))
        .expect("copy gui assets");
    std::fs::create_dir_all(root.join("gui")).expect("create gui dir");
    for name in ["dashboard.html", "popover.html"] {
        std::fs::copy(source.join(name), root.join("gui").join(name)).expect("copy gui source");
    }
}

#[test]
fn dev_runs_build_gui_before_tauri_and_injects_config_once() {
    let temp = TempDir::new("dev-order");
    seed_gui(temp.path());
    let events = Rc::new(RefCell::new(Vec::<String>::new()));
    let build_events = Rc::clone(&events);
    let run_events = Rc::clone(&events);

    dev::run_with(
        temp.path(),
        &[
            "--".to_string(),
            "--no-bundle".to_string(),
            "--target".to_string(),
            "aarch64-apple-darwin".to_string(),
        ],
        |root| {
            build_events.borrow_mut().push("build-gui".to_string());
            build_gui::build(root).map(|_| ())
        },
        |root, args| {
            run_events
                .borrow_mut()
                .push(format!("tauri:{}", args.join(" ")));
            assert!(root
                .join("gui")
                .join("dist")
                .join("dashboard.html")
                .is_file());
            Ok(())
        },
    )
    .expect("dev sequence");

    let events = events.borrow();
    assert_eq!(events[0], "build-gui");
    let expected = concat!(
        "tauri:dev --config src-tauri/tauri.dev.conf.json ",
        "--no-bundle --target aarch64-apple-darwin"
    );
    assert_eq!(events[1], expected);
    let config_count = events[1].matches("--config").count();
    assert_eq!(
        config_count, 1,
        "fixed config must be injected exactly once"
    );
}

#[test]
fn user_config_override_is_rejected_before_side_effects() {
    for args in [
        vec!["--config".to_string(), "evil.json".to_string()],
        vec!["--config=evil.json".to_string()],
    ] {
        let temp = TempDir::new("dev-config-reject");
        let events = Rc::new(RefCell::new(Vec::<&'static str>::new()));
        let build_events = Rc::clone(&events);
        let run_events = Rc::clone(&events);
        let error = dev::run_with(
            temp.path(),
            &args,
            |_| {
                build_events.borrow_mut().push("build");
                Ok(())
            },
            |_, _| {
                run_events.borrow_mut().push("run");
                Ok(())
            },
        )
        .expect_err("user --config must be rejected");
        assert!(error.contains("--config"), "unexpected error: {error}");
        assert!(events.borrow().is_empty());
    }
}

#[test]
fn build_failure_stops_before_tauri_runner() {
    let temp = TempDir::new("dev-build-fail");
    let runner_called = Rc::new(RefCell::new(false));
    let called = Rc::clone(&runner_called);
    let error = dev::run_with(
        temp.path(),
        &[],
        |_| Err("build failed".to_string()),
        |_, _| {
            *called.borrow_mut() = true;
            Ok(())
        },
    )
    .expect_err("build failure must propagate");
    assert_eq!(error, "build failed");
    assert!(!*runner_called.borrow());
}

#[test]
fn dev_plan_contains_dev_subcommand_fixed_config_and_user_args() {
    let args = dev::build_tauri_args(&["--debug".to_string()]).expect("args");
    assert_eq!(
        args,
        vec![
            "dev",
            "--config",
            "src-tauri/tauri.dev.conf.json",
            "--debug"
        ]
    );
}
