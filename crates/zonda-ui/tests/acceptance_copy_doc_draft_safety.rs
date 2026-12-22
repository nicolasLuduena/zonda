//! Frozen acceptance tests for Issue #172 (Copy Doc editor draft safety):
//! - Unsaved text never disappears unless the user reverts, reloads or discards it.
//! - A draft whose Copy Doc is gone, or whose Project is not open, is a *recoverable draft*: listed
//!   with its text, discardable, and never a reason to block Time Travel Restore or Turn Undo.
//! - Drafts belong to one Project (`ReadOnlyMirror::project_dir()`) and come back with it.
//! - Undo/Redo/restore/template syncs never drop text they did not replace, and keep what they did.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use fluent_bundle::FluentArgs;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat,
    MAX_COPY_DOC_BYTES, Page, Project, init_project_in_dir, save_project_dir,
    write_copy_doc_atomic,
};
use zonda_proto::Command as ProtoCommand;
use zonda_ui::copy_doc_editor::{
    COPY_DOC_CHAR_COUNTER_KEY, COPY_DOC_DIRTY_BADGE_KEY, COPY_DOC_EDITOR_INPUT_KEY,
    CopyDocEditorState, RecoverableDraft, count_graphemes,
};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths, ReadOnlyMirror};
use zonda_ui::i18n::I18nCatalog;

const DIR_A: &str = "/zonda-tests/project-a";
const DIR_B: &str = "/zonda-tests/project-b";
const TITLE_A: &str = "Studio A";
const TITLE_B: &str = "Studio B";

const CAPTION: &str = "Caption committed text.";
const SCRIPT: &str = "Script committed text.";
const TEASER: &str = "Teaser committed text.";
const DRAFT: &str = "Unsaved caption draft: ¡áéñ! 👨‍👩‍👧‍👦\n\nsecond line\n";

/// `(id, title, path, committed text)`
type Doc<'a> = (&'a str, &'a str, &'a str, &'a str);

const CAPTION_DOC: Doc<'static> = ("copy-caption", "Hero Caption", "docs/caption.md", CAPTION);
const SCRIPT_DOC: Doc<'static> = ("copy-script", "Voiceover Script", "docs/script.md", SCRIPT);
const TEASER_DOC: Doc<'static> = ("copy-teaser", "Teaser Post", "docs/teaser.md", TEASER);

fn with_text<'a>(doc: Doc<'a>, text: &'a str) -> Doc<'a> {
    (doc.0, doc.1, doc.2, text)
}

fn social_composition() -> Composition {
    Composition {
        id: "comp-social".to_string(),
        name: "Social Cut".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Slide 1".to_string(),
                width: 1080,
                height: 1350,
                background: ColorRgba::from_u8(20, 24, 34, 255),
                layers: Vec::new(),
            }],
        },
    }
}

fn deliverable(id: &str, docs: &[Doc<'_>]) -> Deliverable {
    Deliverable {
        id: id.to_string(),
        name: format!("Deliverable {id}"),
        composition_id: "comp-social".to_string(),
        format: ExportFormat::Png,
        width: 1080,
        height: 1350,
        copy_docs: docs
            .iter()
            .map(|&(id, title, path, _)| CopyDoc {
                id: id.to_string(),
                title: title.to_string(),
                path: path.to_string(),
                language: Some("en".to_string()),
            })
            .collect(),
    }
}

/// An in-memory mirror. The Project directory does not exist on disk: draft safety must not
/// depend on files, and a Project may have been deleted while its drafts are still held.
fn mirror(dir: &str, title: &str, deliverables: &[(&str, &[Doc<'_>])]) -> ReadOnlyMirror {
    let mut project = Project::new(title, "2026-12-22T00:00:00Z").expect("new project");
    project
        .compositions
        .insert("comp-social".to_string(), social_composition());
    let mut copy_docs = BTreeMap::new();
    for &(id, docs) in deliverables {
        project
            .deliverables
            .insert(id.to_string(), deliverable(id, docs));
        for &(_, _, path, text) in docs {
            copy_docs.insert(path.to_string(), text.to_string());
        }
    }
    project.validate().expect("fixture project is valid");
    ReadOnlyMirror::from_parts_with_copy_docs(PathBuf::from(dir), 1, project, copy_docs)
}

/// Project A with one Deliverable holding a caption and a script.
fn project_a() -> ReadOnlyMirror {
    mirror(DIR_A, TITLE_A, &[("deliv-1", &[CAPTION_DOC, SCRIPT_DOC])])
}

/// The caller copies the returned text into the input. `None` therefore has to mean "the visible
/// text is unchanged", otherwise the input keeps showing (and later saves) another doc's text.
fn check_returned_text(editor: &CopyDocEditorState, before: &str, returned: Option<&str>) {
    match returned {
        Some(text) => assert_eq!(
            text,
            editor.draft_content(),
            "the text handed to the input must be the editor's visible draft"
        ),
        None => assert_eq!(
            before,
            editor.draft_content(),
            "the visible draft changed but the input was not told"
        ),
    }
}

fn sync_with(
    editor: &mut CopyDocEditorState,
    mirror: &ReadOnlyMirror,
    deliverable: Option<&str>,
    force: bool,
) {
    let before = editor.draft_content().to_string();
    let returned = editor.sync_with_mirror(mirror, deliverable, force);
    check_returned_text(editor, &before, returned.as_deref());
}

fn sync(editor: &mut CopyDocEditorState, mirror: &ReadOnlyMirror, deliverable: &str) {
    sync_with(editor, mirror, Some(deliverable), false);
}

fn force_sync(editor: &mut CopyDocEditorState, mirror: &ReadOnlyMirror, deliverable: &str) {
    sync_with(editor, mirror, Some(deliverable), true);
}

fn select(editor: &mut CopyDocEditorState, mirror: &ReadOnlyMirror, deliv: &str, doc: &str) {
    let before = editor.draft_content().to_string();
    let returned = editor.select_copy_doc(mirror, Some(deliv), doc);
    check_returned_text(editor, &before, returned.as_deref());
    assert_eq!(editor.active_copy_doc_id(), Some(doc));
}

/// An editor on Project A with an unsaved caption draft visible.
fn editor_with_dirty_caption(mirror: &ReadOnlyMirror) -> CopyDocEditorState {
    let mut editor = CopyDocEditorState::new();
    sync(&mut editor, mirror, "deliv-1");
    assert_eq!(editor.active_copy_doc_id(), Some("copy-caption"));
    editor.set_draft_content(DRAFT.to_string());
    assert!(editor.is_dirty());
    editor
}

fn assert_shows_draft(editor: &CopyDocEditorState, doc: &str, draft: &str) {
    assert_eq!(editor.active_copy_doc_id(), Some(doc));
    assert_eq!(editor.draft_content(), draft);
    assert!(editor.is_dirty(), "`{doc}` must show its unsaved draft");
    assert!(editor.has_any_dirty_draft());
    assert!(editor.has_unsaved_draft_in_current_project());
}

fn assert_shows_committed(editor: &CopyDocEditorState, doc: &str, committed: &str) {
    assert_eq!(editor.active_copy_doc_id(), Some(doc));
    assert_eq!(editor.committed_content(), committed);
    assert_eq!(editor.draft_content(), committed);
    assert!(!editor.is_dirty(), "`{doc}` must have no unsaved draft");
    assert!(!editor.has_external_update());
}

fn assert_nothing_unsaved(editor: &CopyDocEditorState) {
    assert!(
        !editor.has_any_dirty_draft(),
        "updater quit must be allowed"
    );
    assert!(!editor.has_unsaved_draft_in_current_project());
    assert_eq!(recoverable_texts(editor), BTreeSet::new());
}

/// Unsaved text exists only as recoverable drafts: it guards the updater quit, but does not lock
/// Time Travel Restore or Turn Undo.
fn assert_only_recoverable(editor: &CopyDocEditorState, texts: &[&str]) {
    assert_eq!(
        recoverable_texts(editor),
        texts.iter().map(|t| t.to_string()).collect::<BTreeSet<_>>()
    );
    assert_eq!(editor.recoverable_drafts().len(), texts.len());
    assert!(
        editor.has_any_dirty_draft(),
        "quitting would lose recoverable text, so it must still guard the quit"
    );
    assert!(
        !editor.has_unsaved_draft_in_current_project(),
        "recoverable drafts must not lock Restore or Turn Undo"
    );
}

fn recoverable_texts(editor: &CopyDocEditorState) -> BTreeSet<String> {
    editor
        .recoverable_drafts()
        .into_iter()
        .map(|d| d.text)
        .collect()
}

fn recoverable_with_text(editor: &CopyDocEditorState, text: &str) -> RecoverableDraft {
    editor
        .recoverable_drafts()
        .into_iter()
        .find(|d| d.text == text)
        .unwrap_or_else(|| panic!("no recoverable draft holds {text:?}"))
}

// --- AC1: Deliverable switches -------------------------------------------------------------------

#[test]
fn switching_to_a_deliverable_without_copy_docs_keeps_and_restores_the_draft() {
    let m = mirror(
        DIR_A,
        TITLE_A,
        &[
            ("deliv-1", &[CAPTION_DOC, SCRIPT_DOC]),
            ("deliv-empty", &[]),
        ],
    );
    let mut editor = editor_with_dirty_caption(&m);

    for _ in 0..2 {
        sync(&mut editor, &m, "deliv-empty");
        assert_eq!(editor.active_copy_doc_id(), None);
        assert_eq!(editor.active_copy_doc_path(), None);
        assert_eq!(editor.draft_content(), "");
        assert!(!editor.is_dirty());
        assert!(
            editor.build_save_transaction("Save".to_string()).is_err(),
            "nothing may be saved while no Copy Doc is shown"
        );
        // The Copy Doc still exists in this Project, so this is a normal unsaved draft.
        assert!(editor.has_any_dirty_draft());
        assert!(editor.has_unsaved_draft_in_current_project());
        assert_eq!(recoverable_texts(&editor), BTreeSet::new());
    }

    sync(&mut editor, &m, "deliv-1");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert_eq!(editor.committed_content(), CAPTION);
    assert!(!editor.has_external_update(), "nothing changed on disk");

    // Reverting is the user's choice, and nothing older may come back afterwards.
    assert_eq!(editor.revert_draft(), CAPTION);
    assert_nothing_unsaved(&editor);
    sync(&mut editor, &m, "deliv-empty");
    sync(&mut editor, &m, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", CAPTION);
    assert_nothing_unsaved(&editor);
}

#[test]
fn a_draft_survives_a_moment_without_any_deliverable() {
    let m = project_a();
    let no_deliverables = mirror(DIR_A, TITLE_A, &[]);

    for force in [false, true] {
        let mut editor = editor_with_dirty_caption(&m);
        sync_with(&mut editor, &no_deliverables, Some("deliv-1"), force);
        assert_eq!(editor.active_deliverable_id(), None);
        assert_eq!(editor.active_copy_doc_id(), None);
        assert_eq!(editor.draft_content(), "");
        assert!(!editor.is_dirty());
        assert_only_recoverable(&editor, &[DRAFT]);

        sync_with(&mut editor, &no_deliverables, None, force);
        assert_only_recoverable(&editor, &[DRAFT]);

        sync_with(&mut editor, &m, None, force);
        assert_shows_draft(&editor, "copy-caption", DRAFT);
        assert!(!editor.has_external_update());
        assert_eq!(recoverable_texts(&editor), BTreeSet::new());
    }
}

#[test]
fn deliverables_reusing_a_copy_doc_id_keep_separate_drafts() {
    let other: Doc<'_> = (
        "copy-caption",
        "Other Caption",
        "docs/other.md",
        "Other text.",
    );
    let m = mirror(
        DIR_A,
        TITLE_A,
        &[("deliv-1", &[CAPTION_DOC]), ("deliv-2", &[other])],
    );
    let mut editor = editor_with_dirty_caption(&m);

    sync(&mut editor, &m, "deliv-2");
    assert_eq!(editor.active_copy_doc_path(), Some("docs/other.md"));
    assert_shows_committed(&editor, "copy-caption", "Other text.");
    editor.set_draft_content("Other draft".to_string());

    sync(&mut editor, &m, "deliv-1");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    sync(&mut editor, &m, "deliv-2");
    assert_shows_draft(&editor, "copy-caption", "Other draft");

    // Only the Deliverable that is gone turns its draft into a recoverable one.
    let without_first = mirror(DIR_A, TITLE_A, &[("deliv-2", &[other])]);
    sync(&mut editor, &without_first, "deliv-2");
    assert_shows_draft(&editor, "copy-caption", "Other draft");
    assert_eq!(
        recoverable_texts(&editor),
        BTreeSet::from([DRAFT.to_string()])
    );
}

// --- AC2: Copy Docs and Deliverables that go away ------------------------------------------------

#[test]
fn removing_a_copy_doc_turns_its_draft_into_a_discardable_recoverable_draft() {
    let m = project_a();
    let caption_gone = mirror(DIR_A, TITLE_A, &[("deliv-1", &[SCRIPT_DOC])]);

    // The draft is visible in one round and put away behind another Copy Doc in the other.
    for put_away in [false, true] {
        let mut editor = editor_with_dirty_caption(&m);
        if put_away {
            select(&mut editor, &m, "deliv-1", "copy-script");
            assert!(editor.has_unsaved_draft_in_current_project());
        }

        sync(&mut editor, &caption_gone, "deliv-1");
        assert_shows_committed(&editor, "copy-script", SCRIPT);
        assert_only_recoverable(&editor, &[DRAFT]);

        let listed = recoverable_with_text(&editor, DRAFT);
        assert_eq!(listed.copy_doc_title, "Hero Caption");
        assert_eq!(listed.copy_doc_path, "docs/caption.md");
        assert_eq!(listed.project_title, TITLE_A);

        // Later syncs neither drop, duplicate nor renumber it.
        sync(&mut editor, &caption_gone, "deliv-1");
        force_sync(&mut editor, &caption_gone, "deliv-1");
        assert_only_recoverable(&editor, &[DRAFT]);

        assert!(!editor.discard_recoverable_draft(listed.id.wrapping_add(1_000_000)));
        assert_only_recoverable(&editor, &[DRAFT]);

        assert!(editor.discard_recoverable_draft(listed.id));
        assert_nothing_unsaved(&editor);
        assert_shows_committed(&editor, "copy-script", SCRIPT);
        assert!(
            !editor.discard_recoverable_draft(listed.id),
            "a draft can be discarded only once"
        );

        // A discarded draft does not come back with its Copy Doc.
        sync(&mut editor, &m, "deliv-1");
        select(&mut editor, &m, "deliv-1", "copy-caption");
        assert_shows_committed(&editor, "copy-caption", CAPTION);
        assert_nothing_unsaved(&editor);
    }
}

#[test]
fn removing_a_whole_deliverable_keeps_every_draft_and_discards_one_at_a_time() {
    let m = mirror(
        DIR_A,
        TITLE_A,
        &[
            ("deliv-1", &[CAPTION_DOC, SCRIPT_DOC]),
            ("deliv-2", &[TEASER_DOC]),
        ],
    );
    let mut editor = editor_with_dirty_caption(&m);
    select(&mut editor, &m, "deliv-1", "copy-script");
    editor.set_draft_content("Script draft".to_string());

    let first_gone = mirror(DIR_A, TITLE_A, &[("deliv-2", &[TEASER_DOC])]);
    // The layout still names the removed Deliverable; the editor falls back to one that exists.
    sync(&mut editor, &first_gone, "deliv-1");
    assert_eq!(editor.active_deliverable_id(), Some("deliv-2"));
    assert_shows_committed(&editor, "copy-teaser", TEASER);
    assert_only_recoverable(&editor, &[DRAFT, "Script draft"]);

    // A draft on a Copy Doc that exists still locks Restore/Turn Undo next to recoverable ones.
    editor.set_draft_content("Teaser draft".to_string());
    assert!(editor.has_unsaved_draft_in_current_project());
    editor.revert_draft();
    assert_only_recoverable(&editor, &[DRAFT, "Script draft"]);

    let script = recoverable_with_text(&editor, "Script draft");
    assert_eq!(script.copy_doc_title, "Voiceover Script");
    assert_eq!(script.copy_doc_path, "docs/script.md");
    assert!(editor.discard_recoverable_draft(script.id));
    assert_only_recoverable(&editor, &[DRAFT]);

    // Undo of the removal: only the draft that was kept comes back.
    sync(&mut editor, &m, "deliv-1");
    select(&mut editor, &m, "deliv-1", "copy-script");
    assert_shows_committed(&editor, "copy-script", SCRIPT);
    assert!(editor.has_unsaved_draft_in_current_project());
    select(&mut editor, &m, "deliv-1", "copy-caption");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert_eq!(recoverable_texts(&editor), BTreeSet::new());
}

#[test]
fn a_copy_doc_that_comes_back_gets_its_draft_back() {
    let m = project_a();
    let caption_gone = mirror(DIR_A, TITLE_A, &[("deliv-1", &[SCRIPT_DOC])]);

    // The undo of a deletion reaches the editor as a forced sync.
    for force in [false, true] {
        let mut editor = editor_with_dirty_caption(&m);
        sync(&mut editor, &caption_gone, "deliv-1");
        let stale_id = recoverable_with_text(&editor, DRAFT).id;

        sync_with(&mut editor, &m, Some("deliv-1"), force);
        assert_eq!(recoverable_texts(&editor), BTreeSet::new());
        assert!(
            editor.has_unsaved_draft_in_current_project(),
            "the draft belongs to an existing Copy Doc again"
        );

        // A discard aimed at the list as it was a moment ago must not hit the normal draft.
        assert!(!editor.discard_recoverable_draft(stale_id));

        select_if_needed(&mut editor, &m, "copy-caption");
        assert_shows_draft(&editor, "copy-caption", DRAFT);
        assert_eq!(editor.committed_content(), CAPTION);
        assert!(!editor.has_external_update());
    }

    // It came back with other content: the draft still wins, and the change is reported.
    let changed = mirror(
        DIR_A,
        TITLE_A,
        &[(
            "deliv-1",
            &[with_text(CAPTION_DOC, "Rewritten caption."), SCRIPT_DOC],
        )],
    );
    let mut editor = editor_with_dirty_caption(&m);
    sync(&mut editor, &caption_gone, "deliv-1");
    sync(&mut editor, &changed, "deliv-1");
    select_if_needed(&mut editor, &changed, "copy-caption");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert_eq!(editor.committed_content(), "Rewritten caption.");
    assert!(editor.has_external_update());

    // It came back already holding the draft's text: nothing is unsaved any more.
    let same = mirror(
        DIR_A,
        TITLE_A,
        &[("deliv-1", &[with_text(CAPTION_DOC, DRAFT), SCRIPT_DOC])],
    );
    let mut editor = editor_with_dirty_caption(&m);
    sync(&mut editor, &caption_gone, "deliv-1");
    sync(&mut editor, &same, "deliv-1");
    assert_nothing_unsaved(&editor);
    select_if_needed(&mut editor, &same, "copy-caption");
    assert_shows_committed(&editor, "copy-caption", DRAFT);
}

fn select_if_needed(editor: &mut CopyDocEditorState, mirror: &ReadOnlyMirror, doc: &str) {
    if editor.active_copy_doc_id() != Some(doc) {
        select(editor, mirror, "deliv-1", doc);
    }
}

// --- AC3: Projects -------------------------------------------------------------------------------

#[test]
fn drafts_follow_their_project_even_when_two_projects_use_the_same_ids() {
    let a = project_a();
    let b_caption = with_text(CAPTION_DOC, "Project B caption.");
    let b_script = with_text(SCRIPT_DOC, "Project B script.");
    let b = mirror(DIR_B, TITLE_B, &[("deliv-1", &[b_caption, b_script])]);

    let mut editor = editor_with_dirty_caption(&a);
    select(&mut editor, &a, "deliv-1", "copy-script");
    editor.set_draft_content("Script draft in A".to_string());

    // No Project open. The shell clears the editor on every sync without a mirror.
    for _ in 0..3 {
        editor.clear_for_project_switch();
        assert_eq!(editor.active_deliverable_id(), None);
        assert_eq!(editor.active_copy_doc_id(), None);
        assert_eq!(editor.active_copy_doc_path(), None);
        assert_eq!(editor.committed_content(), "");
        assert_eq!(editor.draft_content(), "");
        assert!(!editor.is_dirty());
        assert_only_recoverable(&editor, &[DRAFT, "Script draft in A"]);
    }

    // Project B opens: same ids and paths, none of A's text.
    sync(&mut editor, &b, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", "Project B caption.");
    select(&mut editor, &b, "deliv-1", "copy-script");
    assert_shows_committed(&editor, "copy-script", "Project B script.");
    assert_only_recoverable(&editor, &[DRAFT, "Script draft in A"]);
    assert_eq!(recoverable_with_text(&editor, DRAFT).project_title, TITLE_A);

    editor.set_draft_content("Script draft in B".to_string());
    assert!(editor.has_unsaved_draft_in_current_project());

    // Back to A: both drafts are normal again, and B's is now the recoverable one.
    editor.clear_for_project_switch();
    sync(&mut editor, &a, "deliv-1");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert!(!editor.has_external_update());
    assert_eq!(
        recoverable_texts(&editor),
        BTreeSet::from(["Script draft in B".to_string()])
    );
    let from_b = recoverable_with_text(&editor, "Script draft in B");
    assert_eq!(from_b.project_title, TITLE_B);
    assert_eq!(from_b.copy_doc_title, "Voiceover Script");
    assert_eq!(from_b.copy_doc_path, "docs/script.md");
    select(&mut editor, &a, "deliv-1", "copy-script");
    assert_shows_draft(&editor, "copy-script", "Script draft in A");

    // Discarding B's draft leaves A's draft for the same ids alone.
    assert!(editor.discard_recoverable_draft(from_b.id));
    assert_shows_draft(&editor, "copy-script", "Script draft in A");
    editor.clear_for_project_switch();
    sync(&mut editor, &b, "deliv-1");
    select(&mut editor, &b, "deliv-1", "copy-script");
    assert_shows_committed(&editor, "copy-script", "Project B script.");
    assert_only_recoverable(&editor, &[DRAFT, "Script draft in A"]);

    // A was deleted meanwhile: its drafts can still be cleared, which frees the updater quit.
    for draft in editor.recoverable_drafts() {
        assert!(editor.discard_recoverable_draft(draft.id));
    }
    assert_nothing_unsaved(&editor);
}

/// The Project is identified by the mirror, not by whether somebody announced the switch first.
#[test]
fn a_mirror_of_another_project_never_receives_the_visible_draft() {
    let a = project_a();
    let b = mirror(
        DIR_B,
        TITLE_B,
        // The committed text is the same as in A, so only the directory tells them apart.
        &[("deliv-1", &[CAPTION_DOC, SCRIPT_DOC])],
    );

    for force in [false, true] {
        let mut editor = editor_with_dirty_caption(&a);
        sync_with(&mut editor, &b, Some("deliv-1"), force);
        assert_shows_committed(&editor, "copy-caption", CAPTION);
        assert_only_recoverable(&editor, &[DRAFT]);

        sync_with(&mut editor, &a, Some("deliv-1"), force);
        assert_shows_draft(&editor, "copy-caption", DRAFT);
        assert_eq!(recoverable_texts(&editor), BTreeSet::new());
    }

    // Opening a specific Copy Doc can be the first thing that happens in a Project.
    let mut editor = editor_with_dirty_caption(&a);
    editor.clear_for_project_switch();
    select(&mut editor, &b, "deliv-1", "copy-caption");
    assert_shows_committed(&editor, "copy-caption", CAPTION);
    assert_only_recoverable(&editor, &[DRAFT]);
    editor.clear_for_project_switch();
    select(&mut editor, &a, "deliv-1", "copy-caption");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert_eq!(recoverable_texts(&editor), BTreeSet::new());
}

#[test]
fn a_recoverable_draft_of_a_removed_copy_doc_survives_project_switches() {
    let a_without_caption = mirror(DIR_A, TITLE_A, &[("deliv-1", &[SCRIPT_DOC])]);
    let b = mirror(DIR_B, TITLE_B, &[("deliv-1", &[CAPTION_DOC])]);
    let mut editor = editor_with_dirty_caption(&project_a());
    sync(&mut editor, &a_without_caption, "deliv-1");

    editor.clear_for_project_switch();
    assert_only_recoverable(&editor, &[DRAFT]);
    // B has a Copy Doc with the very same id. It is not the one that came back.
    sync(&mut editor, &b, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", CAPTION);
    assert_only_recoverable(&editor, &[DRAFT]);

    editor.clear_for_project_switch();
    sync(&mut editor, &a_without_caption, "deliv-1");
    assert_shows_committed(&editor, "copy-script", SCRIPT);
    assert_only_recoverable(&editor, &[DRAFT]);

    sync(&mut editor, &project_a(), "deliv-1");
    select_if_needed(&mut editor, &project_a(), "copy-caption");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
}

// --- Forced syncs (Undo, Redo, restore, template insertion) --------------------------------------

#[test]
fn a_forced_sync_leaves_drafts_alone_when_their_copy_doc_did_not_change() {
    let m = project_a();
    let mut editor = editor_with_dirty_caption(&m);

    // Undo changed something else in the Project, or another Copy Doc.
    force_sync(&mut editor, &m, "deliv-1");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    let script_changed = mirror(
        DIR_A,
        TITLE_A,
        &[(
            "deliv-1",
            &[CAPTION_DOC, with_text(SCRIPT_DOC, "Undone script.")],
        )],
    );
    force_sync(&mut editor, &script_changed, "deliv-1");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert!(!editor.has_external_update());
    assert_eq!(recoverable_texts(&editor), BTreeSet::new());

    // A draft put away behind the visible Copy Doc is not replaced either, only flagged.
    select(&mut editor, &script_changed, "deliv-1", "copy-script");
    let caption_changed = mirror(
        DIR_A,
        TITLE_A,
        &[(
            "deliv-1",
            &[with_text(CAPTION_DOC, "Undone caption."), SCRIPT_DOC],
        )],
    );
    force_sync(&mut editor, &caption_changed, "deliv-1");
    assert_shows_committed(&editor, "copy-script", SCRIPT);
    assert!(editor.has_unsaved_draft_in_current_project());
    assert_eq!(recoverable_texts(&editor), BTreeSet::new());
    select(&mut editor, &caption_changed, "deliv-1", "copy-caption");
    assert_shows_draft(&editor, "copy-caption", DRAFT);
    assert_eq!(editor.committed_content(), "Undone caption.");
    assert!(editor.has_external_update());
}

#[test]
fn a_forced_sync_that_replaces_the_visible_draft_keeps_the_replaced_text_recoverable() {
    let m = project_a();
    let undone_docs = [with_text(CAPTION_DOC, "Undone caption."), SCRIPT_DOC];
    let undone = mirror(DIR_A, TITLE_A, &[("deliv-1", &undone_docs)]);
    let mut editor = editor_with_dirty_caption(&m);

    force_sync(&mut editor, &undone, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", "Undone caption.");
    assert_only_recoverable(&editor, &[DRAFT]);
    let replaced = recoverable_with_text(&editor, DRAFT);
    assert_eq!(replaced.copy_doc_title, "Hero Caption");
    assert_eq!(replaced.copy_doc_path, "docs/caption.md");
    assert_eq!(replaced.project_title, TITLE_A);

    // Its Copy Doc exists, but it does not sneak back in as that doc's draft.
    sync(&mut editor, &undone, "deliv-1");
    select(&mut editor, &undone, "deliv-1", "copy-script");
    select(&mut editor, &undone, "deliv-1", "copy-caption");
    assert_shows_committed(&editor, "copy-caption", "Undone caption.");
    assert_only_recoverable(&editor, &[DRAFT]);

    // A second replaced draft of the same Copy Doc does not overwrite the first.
    editor.set_draft_content("Second draft".to_string());
    force_sync(&mut editor, &m, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", CAPTION);
    assert_only_recoverable(&editor, &[DRAFT, "Second draft"]);
    assert_ne!(
        recoverable_with_text(&editor, DRAFT).id,
        recoverable_with_text(&editor, "Second draft").id
    );

    // Nor does a third one whose Copy Doc is removed and brought back.
    editor.set_draft_content("Third draft".to_string());
    let caption_gone = mirror(DIR_A, TITLE_A, &[("deliv-1", &[SCRIPT_DOC])]);
    force_sync(&mut editor, &caption_gone, "deliv-1");
    assert_only_recoverable(&editor, &[DRAFT, "Second draft", "Third draft"]);
    force_sync(&mut editor, &m, "deliv-1");
    select_if_needed(&mut editor, &m, "copy-caption");
    assert_shows_draft(&editor, "copy-caption", "Third draft");
    assert_eq!(
        recoverable_texts(&editor),
        BTreeSet::from([DRAFT.to_string(), "Second draft".to_string()])
    );
}

#[test]
fn a_forced_sync_to_the_drafts_own_text_leaves_nothing_unsaved() {
    let m = project_a();
    let redone_docs = [with_text(CAPTION_DOC, DRAFT), SCRIPT_DOC];
    let redone = mirror(DIR_A, TITLE_A, &[("deliv-1", &redone_docs)]);
    let mut editor = editor_with_dirty_caption(&m);
    force_sync(&mut editor, &redone, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", DRAFT);
    assert_nothing_unsaved(&editor);
}

#[test]
fn a_forced_sync_that_removes_copy_docs_keeps_all_their_drafts() {
    let docs = [CAPTION_DOC, SCRIPT_DOC, TEASER_DOC];
    let m = mirror(DIR_A, TITLE_A, &[("deliv-1", &docs)]);
    let mut editor = editor_with_dirty_caption(&m);
    select(&mut editor, &m, "deliv-1", "copy-script");
    editor.set_draft_content("Script draft".to_string());

    // Restoring an old snapshot removes the visible and the put-away doc in the same sync, and
    // changes the one that takes their place.
    let restored_docs = [with_text(TEASER_DOC, "Old teaser.")];
    let restored = mirror(DIR_A, TITLE_A, &[("deliv-1", &restored_docs)]);
    force_sync(&mut editor, &restored, "deliv-1");
    assert_shows_committed(&editor, "copy-teaser", "Old teaser.");
    assert_only_recoverable(&editor, &[DRAFT, "Script draft"]);
}

// --- External updates and saves that land while a draft is put away ------------------------------

#[test]
fn showing_a_draft_again_reports_a_change_made_while_it_was_put_away() {
    let m = mirror(
        DIR_A,
        TITLE_A,
        &[
            ("deliv-1", &[CAPTION_DOC, SCRIPT_DOC]),
            ("deliv-empty", &[]),
        ],
    );
    let changed_docs = [with_text(CAPTION_DOC, "Agent rewrite."), SCRIPT_DOC];
    let changed = mirror(
        DIR_A,
        TITLE_A,
        &[("deliv-1", &changed_docs), ("deliv-empty", &[])],
    );
    let b = mirror(DIR_B, TITLE_B, &[("deliv-1", &[CAPTION_DOC])]);

    let assert_flagged = |editor: &mut CopyDocEditorState| {
        assert_shows_draft(editor, "copy-caption", DRAFT);
        assert_eq!(editor.committed_content(), "Agent rewrite.");
        assert!(
            editor.has_external_update(),
            "saving this draft would silently overwrite the agent's change"
        );
        assert_eq!(editor.accept_external_update(), "Agent rewrite.");
        assert_nothing_unsaved(editor);
    };

    // Behind another Copy Doc.
    let mut editor = editor_with_dirty_caption(&m);
    select(&mut editor, &m, "deliv-1", "copy-script");
    sync(&mut editor, &changed, "deliv-1");
    assert_shows_committed(&editor, "copy-script", SCRIPT);
    select(&mut editor, &changed, "deliv-1", "copy-caption");
    assert_flagged(&mut editor);

    // Behind a Deliverable without Copy Docs, seen only by the sync that brings it back.
    let mut editor = editor_with_dirty_caption(&m);
    sync(&mut editor, &m, "deliv-empty");
    sync(&mut editor, &changed, "deliv-1");
    assert_flagged(&mut editor);

    // While another Project was open.
    let mut editor = editor_with_dirty_caption(&m);
    editor.clear_for_project_switch();
    sync(&mut editor, &b, "deliv-1");
    editor.clear_for_project_switch();
    sync(&mut editor, &changed, "deliv-1");
    assert_flagged(&mut editor);

    // Reported while visible, not acted on, then put away: the report is not lost.
    let mut editor = editor_with_dirty_caption(&m);
    sync(&mut editor, &changed, "deliv-1");
    assert!(editor.has_external_update());
    select(&mut editor, &changed, "deliv-1", "copy-script");
    assert!(!editor.has_external_update(), "the script did not change");
    select(&mut editor, &changed, "deliv-1", "copy-caption");
    assert_flagged(&mut editor);
}

#[test]
fn a_save_that_lands_after_the_user_moved_on_clears_the_draft() {
    let m = project_a();
    let saved_docs = [with_text(CAPTION_DOC, DRAFT), SCRIPT_DOC];
    let saved = mirror(DIR_A, TITLE_A, &[("deliv-1", &saved_docs)]);

    let mut editor = editor_with_dirty_caption(&m);
    let tx = editor
        .build_save_transaction("Save".to_string())
        .expect("save tx");
    assert_eq!(
        tx.commands,
        vec![ProtoCommand::UpdateCopyDoc {
            deliverable_id: "deliv-1".to_string(),
            copy_doc_id: "copy-caption".to_string(),
            content: DRAFT.to_string(),
        }]
    );
    select(&mut editor, &m, "deliv-1", "copy-script");
    assert!(editor.has_unsaved_draft_in_current_project());
    sync(&mut editor, &saved, "deliv-1");
    assert_nothing_unsaved(&editor);
    select(&mut editor, &saved, "deliv-1", "copy-caption");
    assert_shows_committed(&editor, "copy-caption", DRAFT);

    // The user moved on to another Project before the save landed.
    let b = mirror(DIR_B, TITLE_B, &[("deliv-1", &[TEASER_DOC])]);
    let mut editor = editor_with_dirty_caption(&m);
    editor.clear_for_project_switch();
    sync(&mut editor, &b, "deliv-1");
    assert_only_recoverable(&editor, &[DRAFT]);
    editor.clear_for_project_switch();
    sync(&mut editor, &saved, "deliv-1");
    assert_shows_committed(&editor, "copy-caption", DRAFT);
    assert_nothing_unsaved(&editor);
}

// --- Volume and hostile content ------------------------------------------------------------------

#[test]
fn no_number_of_drafts_evicts_an_older_one() {
    const PER_DELIVERABLE: usize = 50;
    const DELIVERABLES: [&str; 3] = ["deliv-1", "deliv-2", "deliv-3"];
    let total = PER_DELIVERABLE * DELIVERABLES.len();

    let owned: Vec<Vec<[String; 3]>> = DELIVERABLES
        .iter()
        .map(|d| {
            (0..PER_DELIVERABLE)
                .map(|i| {
                    [
                        format!("copy-{i}"),
                        format!("Title {d} {i}"),
                        format!("docs/{d}-{i}.md"),
                    ]
                })
                .collect()
        })
        .collect();
    let docs: Vec<Vec<Doc<'_>>> = owned
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|[id, title, path]| (id.as_str(), title.as_str(), path.as_str(), "Committed."))
                .collect()
        })
        .collect();
    let groups: Vec<(&str, &[Doc<'_>])> = DELIVERABLES
        .iter()
        .zip(&docs)
        .map(|(d, docs)| (*d, docs.as_slice()))
        .collect();
    let m = mirror(DIR_A, TITLE_A, &groups);
    let draft_for = |path: &str| format!("Draft of {path}");

    let mut editor = CopyDocEditorState::new();
    for &(deliv, docs) in &groups {
        sync(&mut editor, &m, deliv);
        for &(id, _, path, _) in docs {
            select_in(&mut editor, &m, deliv, id);
            editor.set_draft_content(draft_for(path));
        }
    }

    // All of them are listed while the Project is closed, none are lost when it opens again.
    editor.clear_for_project_switch();
    let listed = editor.recoverable_drafts();
    assert_eq!(listed.len(), total);
    assert_eq!(
        listed.iter().map(|d| d.id).collect::<BTreeSet<_>>().len(),
        total,
        "every recoverable draft needs its own id"
    );
    for draft in &listed {
        assert_eq!(draft.text, draft_for(&draft.copy_doc_path));
    }

    for &(deliv, docs) in &groups {
        sync(&mut editor, &m, deliv);
        for &(id, _, path, _) in docs {
            select_in(&mut editor, &m, deliv, id);
            assert_eq!(editor.draft_content(), draft_for(path));
            assert!(editor.is_dirty());
        }
    }

    // Every Copy Doc is removed at once.
    sync(&mut editor, &mirror(DIR_A, TITLE_A, &[]), "deliv-1");
    assert_eq!(editor.recoverable_drafts().len(), total);
    assert!(!editor.has_unsaved_draft_in_current_project());
}

fn select_in(editor: &mut CopyDocEditorState, m: &ReadOnlyMirror, deliv: &str, doc: &str) {
    if editor.active_deliverable_id() != Some(deliv) || editor.active_copy_doc_id() != Some(doc) {
        select(editor, m, deliv, doc);
    }
}

/// A draft that cannot be saved is exactly the one the user must still be able to get back.
#[test]
fn drafts_that_cannot_be_saved_are_kept_verbatim() {
    let m = project_a();
    let caption_gone = mirror(DIR_A, TITLE_A, &[("deliv-1", &[SCRIPT_DOC])]);
    for hostile in [
        "x".repeat(MAX_COPY_DOC_BYTES + 1),
        "Pasted\0NUL and \u{202e}bidi\r\n".to_string(),
        // Deleting everything is an edit as well.
        String::new(),
    ] {
        let mut editor = editor_with_dirty_caption(&m);
        editor.set_draft_content(hostile.clone());
        sync(&mut editor, &caption_gone, "deliv-1");
        assert_eq!(editor.recoverable_drafts().len(), 1);
        assert!(editor.recoverable_drafts()[0].text == hostile);
        editor.clear_for_project_switch();
        sync(&mut editor, &m, "deliv-1");
        assert!(editor.draft_content() == hostile);
        assert!(editor.is_dirty());
    }
}

// --- UI ------------------------------------------------------------------------------------------

const RECOVERABLE_HEADING: &str = "copy-doc-recoverable-heading";
const RECOVERABLE_SOURCE: &str = "copy-doc-recoverable-source";
const RECOVERABLE_DISCARD_BTN: &str = "copy-doc-recoverable-discard-btn";

const PANEL_KEY: &str = "copy-doc-recoverable-panel";
const FIRST_SOURCE_KEY: &str = "copy-doc-recoverable-source-0";
const FIRST_TEXT_KEY: &str = "copy-doc-recoverable-text-0";
const FIRST_DISCARD_KEY: &str = "copy-doc-recoverable-discard-0";

#[test]
fn fluent_catalog_covers_recoverable_drafts_in_en_and_es() {
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");
    let mut args = FluentArgs::new();
    args.set("title", "Hero Caption");
    args.set("path", "docs/caption.md");
    args.set("project", TITLE_A);

    for key in [
        RECOVERABLE_HEADING,
        RECOVERABLE_SOURCE,
        RECOVERABLE_DISCARD_BTN,
    ] {
        for locale in ["en", "es"] {
            let text = catalog
                .lookup_exact_locale(locale, key)
                .unwrap_or_else(|| panic!("{locale} Fluent catalog missing `{key}`"));
            assert!(!text.trim().is_empty());
        }
    }
    for key in [RECOVERABLE_HEADING, RECOVERABLE_DISCARD_BTN] {
        assert_ne!(
            catalog.lookup_for("en", key, None),
            catalog.lookup_for("es", key, None),
            "`{key}` must be translated"
        );
    }
    for locale in ["en", "es"] {
        let source = catalog.lookup_for(locale, RECOVERABLE_SOURCE, Some(&args));
        for part in ["Hero Caption", "docs/caption.md", TITLE_A] {
            assert!(
                source.contains(part),
                "{locale}: `{part}` not in `{source}`"
            );
        }
    }
}

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.runtime_dir).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && Path::new(&explicit).is_file()
    {
        return PathBuf::from(explicit);
    }
    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
            let current = std::env::current_exe().expect("current_exe");
            let profile_dir = current
                .parent()
                .and_then(Path::parent)
                .expect("test binaries live in <profile>/deps");
            let candidate = profile_dir.join(format!("zondad{}", std::env::consts::EXE_SUFFIX));
            if candidate.is_file() {
                return candidate;
            }
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(root);
            if profile_dir.ends_with("release") {
                cmd.arg("--release");
            }
            let out = cmd.output().expect("build zondad binary");
            assert!(
                candidate.is_file(),
                "building zondad failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            candidate
        })
        .clone()
}

fn seed_project(dir: &Path, title: &str, docs: &[Doc<'_>]) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(dir, title, "2026-12-22T00:00:00Z").expect("init project");
    project
        .compositions
        .insert("comp-social".to_string(), social_composition());
    project
        .deliverables
        .insert("deliv-1".to_string(), deliverable("deliv-1", docs));
    for &(_, _, path, text) in docs {
        write_copy_doc_atomic(&dir, path, text).expect("write Copy Doc");
    }
    save_project_dir(&dir, &project).expect("save project");
    dir
}

fn read_tree(path: &Path) -> Value {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let tree: Value = serde_json::from_str(&raw).expect("parse Rune tree JSON");
    assert_eq!(
        tree["warnings"],
        Value::Array(vec![]),
        "layout warnings in {}",
        path.display()
    );
    assert_eq!(
        tree["settle"]["ready"],
        Value::Bool(true),
        "the app must install a `settle_ready` predicate and reach it, got: {}",
        tree["settle"]
    );
    tree
}

fn has_element(tree: &Value, key: &str) -> bool {
    tree["elements"]
        .as_array()
        .expect("elements")
        .iter()
        .any(|el| el["key"] == key)
}

fn element_text(tree: &Value, key: &str) -> String {
    tree["elements"]
        .as_array()
        .expect("elements")
        .iter()
        .find(|el| el["key"] == key)
        .and_then(|el| el["text"].as_str())
        .unwrap_or_else(|| panic!("expected text on element `{key}`"))
        .to_string()
}

fn assert_counter(tree: &Value, text: &str) {
    let counter = element_text(tree, COPY_DOC_CHAR_COUNTER_KEY);
    let expected = format!("{} /", count_graphemes(text));
    assert!(
        counter.starts_with(&expected),
        "counter must start with `{expected}`, got `{counter}`"
    );
}

/// Types into Project A, switches to Project B and back through the Projects Switcher, then
/// discards the draft from Project B. Nothing is ever saved.
#[test]
fn headless_project_switch_keeps_typed_text_until_it_is_discarded() {
    const TYPED: &str = " #zonda";
    const B_CAPTION: &str = "Other studio copy, much longer than the first one.";

    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    for dir in [&runtime_dir, &config_dir, &projects_dir] {
        fs::create_dir_all(dir).expect("mkdir");
    }
    let _guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    // Same Deliverable and Copy Doc ids and paths. Only A has a second Copy Doc, so
    // `copy-doc-card-1` tells the script which Project is on screen.
    let dir_a = seed_project(
        &projects_dir.join("studio-a"),
        TITLE_A,
        &[CAPTION_DOC, SCRIPT_DOC],
    );
    let dir_b = seed_project(
        &projects_dir.join("studio-b"),
        TITLE_B,
        &[with_text(CAPTION_DOC, B_CAPTION)],
    );

    // B is the second most recent Project once the app has opened A. Each switch swaps the two,
    // so `recent-project-1` is always the other one.
    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin.clone()),
    };
    block_on(async {
        let conn = DaemonConnection::connect_or_spawn(&paths)
            .await
            .expect("spawn zondad");
        for dir in [&dir_b, &dir_a] {
            conn.open_project(dir, Some(&config_dir))
                .await
                .expect("open project");
        }
    });

    // `wait_s` stops the virtual clock until the element is there, so no step depends on how fast
    // the daemon answers. Captures follow a second later, when removed rows have finished their
    // exit animation and left the tree.
    let script = tmp.path().join("script.json");
    fs::write(
        &script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02, "wait_s": 10.0}},
                {{"t": 0.16, "type": "tap", "key": "{COPY_DOC_EDITOR_INPUT_KEY}", "hold": 0.02, "wait_s": 10.0}},
                {{"t": 0.22, "type": "type", "text": "{TYPED}", "every": 0.01}},
                {{"t": 0.40, "type": "tap", "key": "recent-project-1", "hold": 0.02}},
                {{"t": 0.50, "type": "move", "key": "{FIRST_TEXT_KEY}", "wait_s": 10.0}},
                {{"t": 1.60, "type": "tap", "key": "recent-project-1", "hold": 0.02}},
                {{"t": 1.70, "type": "move", "key": "copy-doc-card-1", "wait_s": 10.0}},
                {{"t": 2.80, "type": "tap", "key": "recent-project-1", "hold": 0.02}},
                {{"t": 2.90, "type": "tap", "key": "{FIRST_DISCARD_KEY}", "hold": 0.02, "wait_s": 10.0}},
                {{"t": 4.00, "type": "tap", "key": "recent-project-1", "hold": 0.02}},
                {{"t": 4.10, "type": "move", "key": "copy-doc-card-1", "wait_s": 10.0}}
            ]"#
        ),
    )
    .expect("write script");

    let tree = tmp.path().join("tree.json");
    let out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .arg("--script")
        .arg(&script)
        .arg("--tree")
        .arg(&tree)
        .args([
            "--tree-at",
            "0.36,1.50,2.70,3.90",
            "--settle",
            "--fps",
            "120",
            "--at",
            "5.10",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
        ])
        .arg(&runtime_dir)
        .arg("--config-dir")
        .arg(&config_dir)
        .arg("--projects-dir")
        .arg(&projects_dir)
        .arg("--project")
        .arg(&dir_a)
        .args(["--locale", "en"])
        .output()
        .expect("run zonda-ui");
    assert!(
        out.status.success(),
        "zonda-ui failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let tree_at = |n: usize| read_tree(&tmp.path().join(format!("tree.{n}.json")));

    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let unsaved = catalog.lookup("copy-doc-dirty-badge");
    let saved = catalog.lookup("copy-doc-saved-badge");
    let edited = format!("{CAPTION}{TYPED}");

    // Typed in A. Nothing to recover yet, so no panel.
    let typed = tree_at(0);
    assert_counter(&typed, &edited);
    assert_eq!(element_text(&typed, COPY_DOC_DIRTY_BADGE_KEY), unsaved);
    assert!(!has_element(&typed, PANEL_KEY));

    // B shows its own text, and A's draft as recoverable.
    let in_b = tree_at(1);
    assert!(!has_element(&in_b, "copy-doc-card-1"), "B must be open");
    assert_counter(&in_b, B_CAPTION);
    assert_eq!(element_text(&in_b, COPY_DOC_DIRTY_BADGE_KEY), saved);
    assert!(has_element(&in_b, PANEL_KEY));
    let recovered = element_text(&in_b, FIRST_TEXT_KEY);
    assert!(
        recovered.contains(TYPED.trim()) && count_graphemes(&recovered) == count_graphemes(&edited),
        "the panel must show the whole typed text, got `{recovered}`"
    );
    let source = element_text(&in_b, FIRST_SOURCE_KEY);
    for part in ["Hero Caption", "docs/caption.md", TITLE_A] {
        assert!(source.contains(part), "`{part}` missing in `{source}`");
    }

    // Back in A the draft is the doc's normal unsaved draft again.
    let back_in_a = tree_at(2);
    assert!(has_element(&back_in_a, "copy-doc-card-1"), "A must be open");
    assert_counter(&back_in_a, &edited);
    assert_eq!(element_text(&back_in_a, COPY_DOC_DIRTY_BADGE_KEY), unsaved);
    assert!(!has_element(&back_in_a, PANEL_KEY));

    // Discarded from B: the panel goes away, B is untouched, and A opens with its saved text.
    let discarded = tree_at(3);
    assert!(
        !has_element(&discarded, "copy-doc-card-1"),
        "B must be open"
    );
    assert!(!has_element(&discarded, PANEL_KEY));
    assert_counter(&discarded, B_CAPTION);
    assert_eq!(element_text(&discarded, COPY_DOC_DIRTY_BADGE_KEY), saved);

    let clean_a = read_tree(&tree);
    assert!(has_element(&clean_a, "copy-doc-card-1"), "A must be open");
    assert_counter(&clean_a, CAPTION);
    assert_eq!(element_text(&clean_a, COPY_DOC_DIRTY_BADGE_KEY), saved);
    assert!(!has_element(&clean_a, PANEL_KEY));

    // Keeping drafts must not mean saving them.
    for (dir, text) in [(&dir_a, CAPTION), (&dir_b, B_CAPTION)] {
        assert_eq!(
            fs::read_to_string(dir.join("docs/caption.md")).expect("read caption"),
            text
        );
    }
}
