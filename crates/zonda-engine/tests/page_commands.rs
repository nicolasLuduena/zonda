use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Page, Project,
};
use zonda_engine::CommandBus;
use zonda_proto::{Command, DiffOp, Transaction};

fn sample_static_project() -> Project {
    let mut project = Project::new("Slides Test", "2026-12-15T00:00:00Z").expect("new project");
    let comp = Composition {
        id: "comp-1".to_string(),
        name: "Carousel".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Intro".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: Vec::new(),
                },
                Page {
                    id: "page-2".to_string(),
                    name: "Feature".to_string(),
                    width: 1080,
                    height: 1080,
                    background: ColorRgba::from_u8(40, 24, 20, 255),
                    layers: Vec::new(),
                },
            ],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);
    project
}

fn page_ids(project: &Project) -> Vec<&str> {
    match &project.compositions["comp-1"].body {
        CompositionKind::Static { pages } => pages.iter().map(|p| p.id.as_str()).collect(),
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
}

#[test]
fn add_page_and_reorder_page_commit_undo_redo_atomically() {
    let mut bus = CommandBus::new(sample_static_project()).expect("init bus");
    assert_eq!(page_ids(bus.project()), vec!["page-1", "page-2"]);

    // 1. AddPage appends page-3
    let page3 = Page {
        id: "page-3".to_string(),
        name: "Outro".to_string(),
        width: 1080,
        height: 1080,
        background: ColorRgba::from_u8(16, 40, 32, 255),
        layers: Vec::new(),
    };
    let add_tx = Transaction::single(
        "Add slide 3",
        Command::AddPage {
            composition_id: "comp-1".to_string(),
            page: page3.clone(),
            index: None,
        },
    )
    .expect("valid add tx");
    let add_diff = bus
        .commit(add_tx, "2026-12-15T00:01:00Z")
        .expect("commit add page");
    assert_eq!(add_diff.revision, 1);
    assert!(matches!(
        add_diff.ops.as_slice(),
        [DiffOp::PageAdded { index: 2, .. }]
    ));
    assert_eq!(page_ids(bus.project()), vec!["page-1", "page-2", "page-3"]);

    // 2. ReorderPage moves page-3 to index 0
    let reorder_tx = Transaction::single(
        "Move slide 3 first",
        Command::ReorderPage {
            composition_id: "comp-1".to_string(),
            page_id: "page-3".to_string(),
            to_index: 0,
        },
    )
    .expect("valid reorder tx");
    let reorder_diff = bus
        .commit(reorder_tx, "2026-12-15T00:02:00Z")
        .expect("commit reorder");
    assert_eq!(reorder_diff.revision, 2);
    assert!(matches!(
        reorder_diff.ops.as_slice(),
        [DiffOp::PageReordered {
            from_index: 2,
            to_index: 0,
            ..
        }]
    ));
    assert_eq!(page_ids(bus.project()), vec!["page-3", "page-1", "page-2"]);

    // 3. Undo reorder -> restores ["page-1", "page-2", "page-3"]
    let undo1 = bus.undo().expect("undo reorder");
    assert_eq!(undo1.revision, 3);
    assert_eq!(page_ids(bus.project()), vec!["page-1", "page-2", "page-3"]);

    // 4. Undo add -> restores ["page-1", "page-2"]
    let undo2 = bus.undo().expect("undo add");
    assert_eq!(undo2.revision, 4);
    assert_eq!(page_ids(bus.project()), vec!["page-1", "page-2"]);

    // 5. Redo add + reorder -> restores ["page-3", "page-1", "page-2"]
    let _ = bus.redo().expect("redo add");
    assert_eq!(page_ids(bus.project()), vec!["page-1", "page-2", "page-3"]);
    let _ = bus.redo().expect("redo reorder");
    assert_eq!(page_ids(bus.project()), vec!["page-3", "page-1", "page-2"]);

    // 6. Reject duplicate page id & out-of-bounds reorder without mutating state
    let dup_tx = Transaction::single(
        "Duplicate page",
        Command::AddPage {
            composition_id: "comp-1".to_string(),
            page: page3,
            index: None,
        },
    )
    .expect("valid tx structure");
    assert!(bus.commit(dup_tx, "2026-12-15T00:03:00Z").is_err());

    let oob_tx = Transaction::single(
        "OOB reorder",
        Command::ReorderPage {
            composition_id: "comp-1".to_string(),
            page_id: "page-1".to_string(),
            to_index: 99,
        },
    )
    .expect("valid tx structure");
    assert!(bus.commit(oob_tx, "2026-12-15T00:04:00Z").is_err());

    assert_eq!(page_ids(bus.project()), vec!["page-3", "page-1", "page-2"]);
}
