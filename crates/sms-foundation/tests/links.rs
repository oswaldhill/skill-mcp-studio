use std::fs;
use std::path::Path;

use sms_foundation::links::{
    create_dir_link, read_link_target, remove_link, remove_tree_no_follow, resolve_link_target,
};
#[cfg(windows)]
use sms_foundation::paths::is_link_like;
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

#[cfg(windows)]
#[test]
fn windows_junction_is_a_reparse_directory_and_keeps_target_intact() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), "# skill\n").unwrap();
    let link = temp.path().join("client").join("alpha");

    create_dir_link(&link, &target).unwrap();

    assert!(is_link_like(&fs::symlink_metadata(&link).unwrap()));
    assert!(fs::metadata(&link).unwrap().is_dir());
    assert_eq!(
        fs::canonicalize(read_link_target(&link).unwrap()).unwrap(),
        fs::canonicalize(&target).unwrap()
    );
    assert_eq!(
        fs::read_to_string(link.join("SKILL.md")).unwrap(),
        "# skill\n"
    );

    remove_link(&link).unwrap();
    assert!(!link.exists());
    assert_eq!(
        fs::read_to_string(target.join("SKILL.md")).unwrap(),
        "# skill\n"
    );
    assert!(!fs::read_dir(link.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with(".sms-junction-")));
}

#[cfg(windows)]
#[test]
fn windows_junction_handles_spaces_and_cmd_metacharacters() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target & 100% (v1) ^ ! 中文");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), "# skill\n").unwrap();
    let link = temp
        .path()
        .join("client dir & 100% (v1) ^ ! 中文")
        .join("alpha");

    create_dir_link(&link, &target).unwrap();

    assert!(is_link_like(&fs::symlink_metadata(&link).unwrap()));
    assert_eq!(
        fs::canonicalize(read_link_target(&link).unwrap()).unwrap(),
        fs::canonicalize(&target).unwrap()
    );
    assert_eq!(
        fs::read_to_string(link.join("SKILL.md")).unwrap(),
        "# skill\n"
    );
    remove_link(&link).unwrap();
    assert!(!link.exists());
    assert!(target.join("SKILL.md").is_file());
}

#[cfg(windows)]
#[test]
fn windows_junction_does_not_add_a_staging_suffix_near_max_path() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("SKILL.md"), "# skill\n").unwrap();
    let deep = temp
        .path()
        .join("a".repeat(70))
        .join("b".repeat(70))
        .join("c".repeat(30));
    fs::create_dir_all(&deep).unwrap();
    let link = deep.join("skill");
    assert!(link.as_os_str().len() > 200);

    create_dir_link(&link, &target).unwrap();

    assert!(is_link_like(&fs::symlink_metadata(&link).unwrap()));
    assert_eq!(
        fs::canonicalize(read_link_target(&link).unwrap()).unwrap(),
        fs::canonicalize(&target).unwrap()
    );
    remove_link(&link).unwrap();
    assert!(!link.exists());
}

#[cfg(windows)]
#[test]
fn windows_junction_creation_failure_does_not_overwrite_existing_entry() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target");
    fs::create_dir_all(&target).unwrap();
    let parent = temp.path().join("client");
    let link = parent.join("alpha");
    fs::create_dir_all(&link).unwrap();
    fs::write(link.join("keep.txt"), "keep").unwrap();

    let error = create_dir_link(&link, &target).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(link.join("keep.txt")).unwrap(), "keep");
    assert!(!fs::read_dir(&parent).unwrap().flatten().any(|entry| entry
        .file_name()
        .to_string_lossy()
        .starts_with(".sms-junction-")));
}

#[cfg(windows)]
#[test]
fn windows_junction_requires_an_existing_directory_target() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("target.txt");
    fs::write(&target, "file").unwrap();
    let link = temp.path().join("client").join("alpha");

    let error = create_dir_link(&link, &target).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!link.exists());
}
