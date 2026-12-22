use xtask::branch_policy;

fn push_line(local_ref: &str, local_sha: &str, remote_ref: &str, remote_sha: &str) -> String {
    format!("{local_ref} {local_sha} {remote_ref} {remote_sha}")
}

#[test]
fn allows_master_and_tags_when_github_push_is_explicitly_authorized() {
    let stdin = format!(
        "{}\n{}\n",
        push_line("refs/heads/master", "aaaa", "refs/heads/master", "bbbb"),
        push_line("refs/tags/v1.0.0", "cccc", "refs/tags/v1.0.0", "0000")
    );
    let lines = branch_policy::evaluate_push(&stdin, true).expect("authorized master and tag");
    assert_eq!(lines.len(), 2);
}

#[test]
fn requires_github_push_allow_gate_even_for_master_or_tag() {
    let master = push_line("refs/heads/master", "aaaa", "refs/heads/master", "bbbb");
    let tag = push_line("refs/tags/v1.0.0", "cccc", "refs/tags/v1.0.0", "0000");
    for input in [master, tag] {
        let error = branch_policy::evaluate_push(&input, false).expect_err("missing authorization");
        assert!(
            error.contains("GITHUB_PUSH_ALLOW=1"),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn rejects_dev_refactor_and_dependabot_branch_updates() {
    for branch in [
        "refs/heads/dev",
        "refs/heads/refactor/cleanup",
        "refs/heads/dependabot/npm/demo",
    ] {
        let input = push_line(branch, "aaaa", branch, "0000");
        let error =
            branch_policy::evaluate_push(&input, true).expect_err("non-master branch must fail");
        assert!(
            error.contains("master") && error.contains(branch.trim_start_matches("refs/heads/")),
            "unexpected error: {error}"
        );
    }
}

#[test]
fn branch_policy_problems_rejects_extra_remote_branches_and_master_deletion() {
    let current = vec![
        "refs/heads/master".to_string(),
        "refs/heads/dev".to_string(),
    ];
    let push_master = vec![push_line(
        "refs/heads/master",
        "aaaa",
        "refs/heads/master",
        "bbbb",
    )];
    let problems = branch_policy::branch_policy_problems(&current, &push_master);
    assert!(problems.iter().any(|item| item.contains("额外分支")));
    assert!(problems.iter().any(|item| item.contains("dev")));

    let delete_master = vec![push_line(
        "(delete)",
        "0000000000000000000000000000000000000000",
        "refs/heads/master",
        "bbbb",
    )];
    let problems = branch_policy::branch_policy_problems(&current, &delete_master);
    assert!(problems.iter().any(|item| item.contains("禁止删除")));

    let delete_dev = vec![push_line(
        "(delete)",
        "0000000000000000000000000000000000000000",
        "refs/heads/dev",
        "bbbb",
    )];
    assert!(branch_policy::branch_policy_problems(&current, &delete_dev).is_empty());
}

#[test]
fn rejects_empty_stdin_and_accepts_help_but_rejects_unknown_args() {
    assert!(branch_policy::evaluate_push("", true).is_err());
    assert!(branch_policy::parse_args(&["--help".to_string()]).is_ok());
    assert!(branch_policy::parse_args(&["--wat".to_string()]).is_err());
    assert!(branch_policy::parse_args(&[String::new()]).is_err());
}
