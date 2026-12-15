use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, DocError, INTERNALS_DIR_NAME,
    PROJECT_FILE_NAME, ParseLimits, Project, SCHEMA_VERSION, init_project_in_dir,
    init_project_in_root, load_project_dir, load_project_dir_with_limits, save_project_dir,
    validate_json_depth,
};

fn assert_file_too_large(err: DocError) {
    match err {
        DocError::FileTooLarge { actual, max } => {
            assert!(
                actual > max as u64,
                "expected actual ({actual}) > max ({max})"
            );
        }
        other => panic!("expected DocError::FileTooLarge, got: {other:?}"),
    }
}

fn assert_nesting_too_deep(err: DocError) {
    match err {
        DocError::NestingTooDeep { max_depth } => {
            assert!(max_depth > 0);
        }
        other => panic!("expected DocError::NestingTooDeep, got: {other:?}"),
    }
}

fn assert_path_traversal_or_invalid_name(err: DocError) {
    match err {
        DocError::PathTraversal { path } => {
            assert!(!path.as_os_str().is_empty());
        }
        DocError::InvalidProjectName { name, reason } => {
            let _ = name;
            assert!(!reason.is_empty());
        }
        other => panic!("expected PathTraversal or InvalidProjectName, got: {other:?}"),
    }
}

#[test]
fn project_json_pretty_printed_stable_key_order_trailing_newline_and_byte_identical_roundtrip() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("summer-launch");

    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "Summer Launch", "2026-12-15T10:00:00Z")
            .expect("init project");

    assert_eq!(project.schema_version, SCHEMA_VERSION);
    assert_eq!(project.title, "Summer Launch");
    assert_eq!(project.created_at, "2026-12-15T10:00:00Z");
    assert_eq!(project.updated_at, "2026-12-15T10:00:00Z");

    // Insert extension keys out of lexicographical order to verify deterministic key order.
    project.ext.insert(
        "zeta".to_string(),
        serde_json::json!({ "z_key": 1, "a_key": 2 }),
    );
    project
        .ext
        .insert("alpha".to_string(), serde_json::json!("first"));

    let json_text = project.to_json_pretty().expect("serialize pretty");
    assert!(
        json_text.ends_with('\n'),
        "zonda.json must end with a trailing newline"
    );
    assert!(
        !json_text.ends_with("\n\n"),
        "zonda.json must end with a single trailing newline"
    );
    assert!(
        json_text.contains("\n  \"schema_version\""),
        "zonda.json must be pretty-printed with stable indentation"
    );

    // Top-level keys must appear in stable declaration order.
    let idx_schema = json_text.find("\"schema_version\"").expect("schema_version");
    let idx_title = json_text.find("\"title\"").expect("title");
    let idx_created = json_text.find("\"created_at\"").expect("created_at");
    let idx_updated = json_text.find("\"updated_at\"").expect("updated_at");
    let idx_ext = json_text.find("\"ext\"").expect("ext");
    assert!(idx_schema < idx_title);
    assert!(idx_title < idx_created);
    assert!(idx_created < idx_updated);
    assert!(idx_updated < idx_ext);

    // Extension keys and nested object keys must appear in sorted deterministic order.
    let idx_alpha = json_text.find("\"alpha\"").expect("alpha");
    let idx_zeta = json_text.find("\"zeta\"").expect("zeta");
    assert!(idx_alpha < idx_zeta);
    let idx_a_key = json_text.find("\"a_key\"").expect("a_key");
    let idx_z_key = json_text.find("\"z_key\"").expect("z_key");
    assert!(idx_a_key < idx_z_key);

    // Save -> read bytes -> reload -> re-save unmodified -> read bytes must be byte-identical.
    let saved_path = save_project_dir(&canonical_dir, &project).expect("save project");
    let bytes_first = fs::read(&saved_path).expect("read first save");

    let (reloaded_dir, reloaded_project) =
        load_project_dir(&canonical_dir).expect("reload project");
    assert_eq!(reloaded_dir, canonical_dir);
    assert_eq!(reloaded_project, project);

    save_project_dir(&reloaded_dir, &reloaded_project).expect("re-save unmodified project");
    let bytes_second = fs::read(&saved_path).expect("read second save");
    assert_eq!(
        bytes_first, bytes_second,
        "loading and re-saving an unmodified Project must produce byte-identical zonda.json"
    );
}

#[test]
fn init_project_creates_zonda_json_dot_zonda_and_gitignore() {
    let tmp = TempDir::new().expect("tempdir");
    let projects_root = tmp.path().join("ZondaProjects");

    let (dir, project) = init_project_in_root(&projects_root, "Studio Cut", "2026-12-15T10:00:00Z")
        .expect("init project in root");

    assert_eq!(project.title, "Studio Cut");
    assert!(dir.join(PROJECT_FILE_NAME).is_file());
    assert!(dir.join(INTERNALS_DIR_NAME).is_dir());

    let gitignore_path = dir.join(".gitignore");
    assert!(gitignore_path.is_file(), "project .gitignore must exist");
    let gitignore = fs::read_to_string(&gitignore_path).expect("read .gitignore");
    assert!(
        gitignore.lines().any(|line| line.trim() == ".zonda/"),
        "project .gitignore must exclude .zonda/, got:\n{gitignore}"
    );

    // Re-initializing an existing project directory must fail rather than overwrite.
    let dup_err = init_project_in_root(&projects_root, "Studio Cut", "2026-12-15T11:00:00Z")
        .expect_err("duplicate init must fail");
    match dup_err {
        DocError::ProjectAlreadyExists { path } => assert_eq!(path, dir),
        other => panic!("expected ProjectAlreadyExists, got: {other:?}"),
    }
}

#[test]
fn load_project_recreates_missing_dot_zonda_internals_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("cloned-project");

    let (canonical_dir, original) =
        init_project_in_dir(&project_dir, "Cloned Project", "2026-12-15T10:00:00Z")
            .expect("init project");

    // Simulate a Git clone where .zonda/ was gitignored and not yet created locally.
    fs::remove_dir_all(canonical_dir.join(INTERNALS_DIR_NAME)).expect("remove .zonda");
    assert!(!canonical_dir.join(INTERNALS_DIR_NAME).exists());

    let (_, loaded) = load_project_dir(&canonical_dir).expect("load project");
    assert_eq!(loaded, original);
    assert!(canonical_dir.join(INTERNALS_DIR_NAME).is_dir());
}

#[test]
fn untrusted_malformed_json_returns_structured_error_without_panicking() {
    let invalid_inputs: [&[u8]; 7] = [
        b"",
        b"{not valid json",
        b"[]",
        b"\xff\xfe\xfd",
        br#"{"schema_version": 999, "title": "Future", "created_at": "2026-12-15T00:00:00Z", "updated_at": "2026-12-15T00:00:00Z", "ext": {}}"#,
        br#"{"schema_version": 1, "title": "   ", "created_at": "2026-12-15T00:00:00Z", "updated_at": "2026-12-15T00:00:00Z", "ext": {}}"#,
        br#"{"schema_version": 1, "title": "Rogue", "created_at": "2026-12-15T00:00:00Z", "updated_at": "2026-12-15T00:00:00Z", "ext": {}, "unknown_field": true}"#,
    ];

    for input in invalid_inputs {
        let res = Project::from_json_bytes(input);
        assert!(res.is_err(), "malformed/invalid input must be rejected");
    }
}

#[test]
fn untrusted_oversized_json_rejected_pre_decode() {
    let oversized = vec![b' '; DEFAULT_MAX_JSON_BYTES + 1];
    let err = Project::from_json_bytes(&oversized).expect_err("oversized bytes must fail");
    assert_file_too_large(err);

    // Also verify disk load rejects oversized files before decoding.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("huge-project");
    fs::create_dir_all(&project_dir).expect("mkdir");
    fs::write(project_dir.join(PROJECT_FILE_NAME), &oversized).expect("write huge file");

    let disk_err = load_project_dir(&project_dir).expect_err("oversized file must fail");
    assert_file_too_large(disk_err);

    // Also verify custom strict ParseLimits on load_project_dir_with_limits.
    let small_dir = tmp.path().join("custom-limit");
    init_project_in_dir(&small_dir, "Custom Limit", "2026-12-15T10:00:00Z").expect("init");
    let custom_err = load_project_dir_with_limits(
        &small_dir,
        ParseLimits {
            max_bytes: 16,
            max_depth: DEFAULT_MAX_JSON_DEPTH,
        },
    )
    .expect_err("exceeding custom max_bytes must fail");
    assert_file_too_large(custom_err);
}

#[test]
fn untrusted_deeply_nested_json_rejected_pre_decode_and_string_braces_ignored() {
    // 1. Extreme nesting (10_000 levels) would overflow naive recursive decoders.
    let mut extreme = Vec::with_capacity(20_000);
    extreme.extend(std::iter::repeat_n(b'[', 10_000));
    extreme.extend(std::iter::repeat_n(b']', 10_000));
    let extreme_err = Project::from_json_bytes(&extreme).expect_err("deep nesting must fail");
    assert_nesting_too_deep(extreme_err);

    // 2. Just over DEFAULT_MAX_JSON_DEPTH nested objects inside `ext`.
    let over_depth = DEFAULT_MAX_JSON_DEPTH + 1;
    let mut nested = String::from(
        r#"{"schema_version":1,"title":"Deep","created_at":"2026-12-15T00:00:00Z","updated_at":"2026-12-15T00:00:00Z","ext":{"a":"#,
    );
    for _ in 0..over_depth {
        nested.push_str(r#"{"x":"#);
    }
    nested.push('0');
    for _ in 0..over_depth {
        nested.push('}');
    }
    nested.push_str("}}");

    let tmp = TempDir::new().expect("tempdir");
    let deep_dir = tmp.path().join("deep-project");
    fs::create_dir_all(&deep_dir).expect("mkdir");
    fs::write(deep_dir.join(PROJECT_FILE_NAME), nested.as_bytes()).expect("write deep json");

    let deep_err = load_project_dir(&deep_dir).expect_err("nesting over max_depth must fail");
    assert_nesting_too_deep(deep_err);

    // 3. Braces/brackets inside quoted JSON strings (including escaped quotes) must NOT count as nesting.
    let tricky_string = format!(
        r#"{{"schema_version":1,"title":"{}","created_at":"2026-12-15T00:00:00Z","updated_at":"2026-12-15T00:00:00Z","ext":{{}}}}"#,
        r#"\"{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{{[["#
    );
    validate_json_depth(tricky_string.as_bytes(), DEFAULT_MAX_JSON_DEPTH)
        .expect("braces inside string literals must not trigger depth error");
    let parsed = Project::from_json_str(&tricky_string).expect("valid project with braces in title");
    assert!(parsed.title.contains("{{{{"));
}

#[test]
fn path_traversal_rejected_on_create_and_open() {
    let tmp = TempDir::new().expect("tempdir");
    let projects_root = tmp.path().join("projects");

    for bad_name in [
        "",
        "   ",
        ".",
        "..",
        "../escape",
        "nested/name",
        "nested\\name",
        "bad\0name",
    ] {
        let err = init_project_in_root(&projects_root, bad_name, "2026-12-15T10:00:00Z")
            .expect_err("traversal or invalid name must be rejected");
        assert_path_traversal_or_invalid_name(err);
    }

    // Explicit `..` segment in target dir on init must be rejected.
    let traversal_dir = tmp.path().join("sub").join("..").join("escape");
    let init_err = init_project_in_dir(&traversal_dir, "Escape", "2026-12-15T10:00:00Z")
        .expect_err(".. in init_project_in_dir must be rejected");
    assert_path_traversal_or_invalid_name(init_err);

    // Explicit `..` segment on open must be rejected even if the resolved target is valid.
    let valid_dir = tmp.path().join("valid");
    init_project_in_dir(&valid_dir, "Valid", "2026-12-15T10:00:00Z").expect("init valid");
    let traversal_open = valid_dir.join("..").join("valid");
    let open_err =
        load_project_dir(&traversal_open).expect_err(".. in load_project_dir must be rejected");
    assert_path_traversal_or_invalid_name(open_err);

    // Reject opening a non-directory path.
    let file_path = tmp.path().join("not-a-dir.txt");
    fs::write(&file_path, b"hello").expect("write file");
    let not_dir_err = load_project_dir(Path::new(&file_path)).expect_err("file is not a dir");
    match not_dir_err {
        DocError::NotADirectory { path } => assert!(!path.as_os_str().is_empty()),
        other => panic!("expected NotADirectory, got: {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_inside_project_folder_is_rejected() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().expect("tempdir");

    // External valid zonda.json outside the target project folder.
    let outside_dir = tmp.path().join("outside");
    let (_, _) = init_project_in_dir(&outside_dir, "Outside Secret", "2026-12-15T10:00:00Z")
        .expect("init outside");

    // 1. Project folder whose zonda.json symlinks outside the project root.
    let evil_json_dir = tmp.path().join("evil-json");
    fs::create_dir_all(&evil_json_dir).expect("mkdir");
    symlink(
        outside_dir.join(PROJECT_FILE_NAME),
        evil_json_dir.join(PROJECT_FILE_NAME),
    )
    .expect("symlink zonda.json");

    let err = load_project_dir(&evil_json_dir).expect_err("symlinked zonda.json escape must fail");
    assert_path_traversal_or_invalid_name(err);

    // 2. Project folder whose .zonda symlinks outside the project root.
    let evil_internals_dir = tmp.path().join("evil-internals");
    let (_, _) = init_project_in_dir(&evil_internals_dir, "Evil Internals", "2026-12-15T10:00:00Z")
        .expect("init");
    fs::remove_dir_all(evil_internals_dir.join(INTERNALS_DIR_NAME)).expect("rm .zonda");
    symlink(&outside_dir, evil_internals_dir.join(INTERNALS_DIR_NAME)).expect("symlink .zonda");

    let err2 =
        load_project_dir(&evil_internals_dir).expect_err("symlinked .zonda escape must fail");
    assert_path_traversal_or_invalid_name(err2);
}
