//! A Project that is not kept leaves the disk as it was before.

use std::fs;

use tempfile::TempDir;
use zonda_doc::{
    INTERNALS_DIR_NAME, PROJECT_FILE_NAME, create_project_in_dir, create_project_in_root,
    load_project_dir,
};

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

#[test]
fn a_dropped_project_takes_the_folders_it_made_with_it() {
    let tmp = TempDir::new().expect("tempdir");
    let deep = tmp.path().join("a/b/c");
    let new = create_project_in_dir(&deep, "Deep", TIMESTAMP).expect("create");
    load_project_dir(new.dir()).expect("load");
    drop(new);
    assert!(!tmp.path().join("a").exists());

    fs::create_dir(tmp.path().join("a")).expect("mkdir");
    drop(create_project_in_root(&deep, "Deep", TIMESTAMP).expect("create"));
    assert_eq!(fs::read_dir(tmp.path().join("a")).expect("a").count(), 0);
}

#[test]
fn a_kept_project_stays() {
    let tmp = TempDir::new().expect("tempdir");
    let new = create_project_in_root(tmp.path(), "Kept", TIMESTAMP).expect("create");
    let (dir, project) = new.keep();
    assert_eq!(load_project_dir(&dir).expect("load").1, project);
}

#[test]
fn a_file_that_someone_else_adds_meanwhile_survives() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path().join("proj");
    let new = create_project_in_dir(&dir, "Shared", TIMESTAMP).expect("create");
    fs::write(dir.join("notes.md"), b"mine").expect("write");
    drop(new);
    assert_eq!(fs::read(dir.join("notes.md")).expect("notes"), b"mine");
    assert!(!dir.join(PROJECT_FILE_NAME).exists());
    assert!(!dir.join(INTERNALS_DIR_NAME).exists());
}

#[test]
fn a_file_in_the_way_is_not_touched() {
    let tmp = TempDir::new().expect("tempdir");
    let file = tmp.path().join("file");
    fs::write(&file, b"mine").expect("write");
    for dir in [file.clone(), file.join("below")] {
        assert!(create_project_in_dir(&dir, "Blocked", TIMESTAMP).is_err());
    }
    assert_eq!(fs::read(&file).expect("file"), b"mine");
}

#[cfg(unix)]
#[test]
fn a_linked_gitignore_stays_a_link() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path().join("proj");
    fs::create_dir_all(dir.join("dotfiles")).expect("mkdir");
    let target = dir.join("dotfiles/ignore");
    fs::write(&target, b"target/\n").expect("write");
    let link = dir.join(".gitignore");
    std::os::unix::fs::symlink("dotfiles/ignore", &link).expect("symlink");

    drop(create_project_in_dir(&dir, "Linked", TIMESTAMP).expect("create"));
    assert_eq!(fs::read(&target).expect("read"), b"target/\n");
    assert!(link.is_symlink());

    create_project_in_dir(&dir, "Linked", TIMESTAMP)
        .expect("create")
        .keep();
    assert_eq!(fs::read(&target).expect("read"), b"target/\n.zonda/\n");
    assert!(link.is_symlink());
}

#[cfg(unix)]
#[test]
fn a_gitignore_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");
    let gitignore = tmp.path().join(".gitignore");
    fs::write(&gitignore, b"target/\n").expect("write");
    fs::set_permissions(&gitignore, fs::Permissions::from_mode(0o600)).expect("chmod");
    let mode = || fs::metadata(&gitignore).expect("stat").permissions().mode() & 0o777;

    let new = create_project_in_dir(tmp.path(), "Private", TIMESTAMP).expect("create");
    assert_eq!(mode(), 0o600, "while the Project exists");
    drop(new);
    assert_eq!(mode(), 0o600, "after undoing the create");
    assert_eq!(fs::read(&gitignore).expect("read"), b"target/\n");
}
