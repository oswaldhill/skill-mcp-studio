use std::fs;
use std::path::Path;

use sms_foundation::links::{
    create_dir_link, read_link_target, remove_link, remove_tree_no_follow, resolve_link_target,
};
use sms_foundation::test_env::scoped_tempdir as tempdir;

#[test]
fn directory_link_round_trips_and_remove_leaves_the_target_intact() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), "# skill\n").unwrap();
    let link = temp.path().join("client").join("alpha");
    create_dir_link(&link, &target).unwrap();

    assert!(fs::metadata(&link).unwrap().is_dir());
    let read = read_link_target(&link).unwrap();
    assert_eq!(
        fs::canonicalize(read).unwrap(),
        fs::canonicalize(&target).unwrap()
    );
    remove_link(&link).unwrap();
    assert!(!link.exists());
    assert_eq!(
        fs::read_to_string(target.join("SKILL.md")).unwrap(),
        "# skill\n"
    );
}

#[test]
fn remove_tree_never_follows_directory_links() {
    let temp = tempdir().unwrap();
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "keep").unwrap();
    let container = temp.path().join("container");
    fs::create_dir_all(&container).unwrap();
    create_dir_link(&container.join("linked"), &outside).unwrap();

    remove_tree_no_follow(&container).unwrap();
    assert!(!container.exists());
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn relative_link_targets_are_resolved_from_the_link_parent() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("unified").join("alpha");
    fs::create_dir_all(&target).unwrap();
    let link = temp.path().join("client").join("alpha");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let resolved = resolve_link_target(&link, Path::new("../unified/alpha")).unwrap();
    assert_eq!(resolved, fs::canonicalize(&target).unwrap_or(target));
}
