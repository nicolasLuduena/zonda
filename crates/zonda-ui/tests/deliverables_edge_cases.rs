use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project, Timeline,
};
use zonda_time::{FrameRate, Ticks};
use zonda_ui::deliverables::{
    DeliverableActionError, DeliverableCompositionKind, DeliverablesPanelState,
    build_create_deliverable_transaction, build_rename_deliverable_transaction,
    list_project_deliverables, localize_deliverable_action_error, resolve_active_deliverable_id,
    resolve_active_deliverable_item,
};
use zonda_ui::i18n::I18nCatalog;

fn make_two_comp_project() -> Project {
    let mut project = Project::new("Studio", "2026-12-16T00:00:00Z").expect("new project");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Carousel".to_string(),
            body: CompositionKind::Static {
                pages: vec![
                    Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 1080,
                        height: 1080,
                        background: ColorRgba::from_u8(20, 24, 30, 255),
                        layers: Vec::new(),
                    },
                    Page {
                        id: "page-2".to_string(),
                        name: "Slide 2".to_string(),
                        width: 1080,
                        height: 1080,
                        background: ColorRgba::from_u8(30, 24, 20, 255),
                        layers: Vec::new(),
                    },
                ],
            },
        },
    );
    project.compositions.insert(
        "comp-2".to_string(),
        Composition {
            id: "comp-2".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1920,
                    height: 1080,
                    background: ColorRgba::from_u8(16, 18, 22, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(10).expect("10s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-a".to_string(),
        Deliverable {
            id: "deliv-a".to_string(),
            name: "Alpha".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-b".to_string(),
        Deliverable {
            id: "deliv-b".to_string(),
            name: "Beta".to_string(),
            composition_id: "comp-2".to_string(),
            format: ExportFormat::Mp4,
            width: 1920,
            height: 1080,
            copy_docs: Vec::new(),
        },
    );
    project
}

#[test]
fn unicode_deliverable_names_and_page_fallback_sanitize_cleanly() {
    let project = Project::new("Estudio", "2026-12-16T00:00:00Z").expect("new project");
    let created = build_create_deliverable_transaction(
        &project,
        DeliverableCompositionKind::Static,
        "  Campaña Verano 2026  ",
        "   ",
        "Crear entregable".to_string(),
    )
    .expect("create unicode deliverable");
    assert_eq!(created.deliverable_id, "deliv-1");
    assert_eq!(created.composition_id, "comp-1");
    assert!(created.transaction.validate().is_ok());

    let mut proj2 = project.clone();
    if let zonda_proto::Command::CreateComposition { composition } = &created.transaction.commands[0]
    {
        if let CompositionKind::Static { pages } = &composition.body {
            assert_eq!(pages[0].name, "Page 1");
        }
        proj2
            .compositions
            .insert(composition.id.clone(), composition.clone());
    }
    if let zonda_proto::Command::CreateDeliverable { deliverable } = &created.transaction.commands[1]
    {
        assert_eq!(deliverable.name, "Campaña Verano 2026");
        proj2
            .deliverables
            .insert(deliverable.id.clone(), deliverable.clone());
    }

    let items = list_project_deliverables(&proj2, None);
    assert_eq!(items.len(), 1);
    assert!(items[0].is_active);
    assert_eq!(items[0].name, "Campaña Verano 2026");

    assert_eq!(
        build_rename_deliverable_transaction(
            &proj2,
            "deliv-1",
            "Campaña Verano 2026",
            "Renombrar".to_string(),
        ),
        Err(DeliverableActionError::UnchangedName {
            id: "deliv-1".to_string()
        })
    );
}

#[test]
fn panel_state_promotes_pending_selection_and_resets_cleanly() {
    let project = make_two_comp_project();

    let mut panel = DeliverablesPanelState::new();
    panel.set_pending_select("deliv-b".to_string());
    let resolved = panel.reconcile_with_project(&project, Some("deliv-a"));
    assert_eq!(resolved.as_deref(), Some("deliv-b"));

    // Subsequent reconcile preserves current selection since pending was consumed.
    let kept = panel.reconcile_with_project(&project, Some("deliv-a"));
    assert_eq!(kept.as_deref(), Some("deliv-a"));

    // Reset clears both renaming and pending states.
    panel.begin_rename("deliv-a".to_string());
    panel.set_pending_select("deliv-b".to_string());
    panel.reset();
    assert_eq!(panel.renaming_id(), None);
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-b")).as_deref(),
        Some("deliv-b")
    );
}

#[test]
fn startup_reconciliation_preserves_cli_composition_and_page_selection() {
    let project = make_two_comp_project();
    let mut panel = DeliverablesPanelState::new();

    // Startup with `--composition comp-2` (no `--deliverable`): infers `deliv-b` and does NOT
    // clobber `selected_composition_id` / `selected_page_id`.
    let (resolved, should_clear) =
        panel.reconcile_with_project_and_composition(&project, None, Some("comp-2"));
    assert_eq!(resolved.as_deref(), Some("deliv-b"));
    assert!(
        !should_clear,
        "matching initial deliverable for --composition must not clear canvas selection"
    );

    // Startup with `--page page-2` only (no `--deliverable`, no `--composition`): falls back to
    // first deliverable without clearing `selected_page_id`.
    let (resolved_default, should_clear_default) =
        panel.reconcile_with_project_and_composition(&project, None, None);
    assert_eq!(resolved_default.as_deref(), Some("deliv-a"));
    assert!(
        !should_clear_default,
        "initial fallback without --composition must preserve --page"
    );

    // Startup with unknown `--composition comp-missing`: falls back to `deliv-a` (`comp-1`) and
    // clears the mismatched composition selection.
    let (resolved_mismatch, should_clear_mismatch) =
        panel.reconcile_with_project_and_composition(&project, None, Some("comp-missing"));
    assert_eq!(resolved_mismatch.as_deref(), Some("deliv-a"));
    assert!(
        should_clear_mismatch,
        "mismatched --composition must clear stale canvas selection"
    );

    // Switching from an existing Deliverable (`deliv-a`) via pending create clears prior selection.
    panel.set_pending_select("deliv-b".to_string());
    let (switched, should_clear_switch) =
        panel.reconcile_with_project_and_composition(&project, Some("deliv-a"), Some("comp-1"));
    assert_eq!(switched.as_deref(), Some("deliv-b"));
    assert!(
        should_clear_switch,
        "switching from an existing deliverable must clear prior canvas selection"
    );
}

#[test]
fn deliverable_action_errors_localize_in_en_and_es_without_english_leakage() {
    let mut en = I18nCatalog::bundled().expect("en catalog");
    en.set_locale("en").expect("set en locale");
    let mut es = I18nCatalog::bundled().expect("es catalog");
    es.set_locale("es").expect("set es locale");

    let cases = [
        DeliverableActionError::InvalidName,
        DeliverableActionError::DeliverableNotFound {
            id: "deliv-99".to_string(),
        },
        DeliverableActionError::UnchangedName {
            id: "deliv-1".to_string(),
        },
        DeliverableActionError::Protocol {
            reason: "tx-limit".to_string(),
        },
    ];

    for err in &cases {
        let en_msg = localize_deliverable_action_error(&en, err);
        let es_msg = localize_deliverable_action_error(&es, err);
        assert!(!en_msg.is_empty(), "EN error message must not be empty");
        assert!(!es_msg.is_empty(), "ES error message must not be empty");
        assert_ne!(
            en_msg, es_msg,
            "ES error message must be localized and differ from EN for {err:?}"
        );
        assert_ne!(
            es_msg,
            err.to_string(),
            "ES error message must not leak hardcoded English Display text for {err:?}"
        );
    }

    assert!(localize_deliverable_action_error(&es, &cases[0]).contains("entregable"));
    assert!(localize_deliverable_action_error(&es, &cases[1]).contains("deliv-99"));
    assert!(localize_deliverable_action_error(&es, &cases[2]).contains("deliv-1"));
    assert!(localize_deliverable_action_error(&es, &cases[3]).contains("tx-limit"));
}

#[test]
fn resolve_active_deliverable_item_matches_full_list_without_allocating_list() {
    let project = make_two_comp_project();

    let active_b = resolve_active_deliverable_item(&project, Some("deliv-b")).expect("deliv-b");
    assert_eq!(active_b.id, "deliv-b");
    assert_eq!(active_b.name, "Beta");
    assert_eq!(active_b.kind, DeliverableCompositionKind::Timed);
    assert!(active_b.is_active);

    let fallback = resolve_active_deliverable_item(&project, Some("deliv-missing")).expect("first");
    assert_eq!(fallback.id, "deliv-a");
    assert_eq!(fallback.kind, DeliverableCompositionKind::Static);

    let empty = Project::new("Empty", "2026-12-16T00:00:00Z").expect("empty");
    assert_eq!(resolve_active_deliverable_item(&empty, None), None);
}
