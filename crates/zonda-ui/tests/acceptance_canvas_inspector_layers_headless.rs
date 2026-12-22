//! Frozen acceptance tests for Issue #178, through the headless `zonda-ui` against a private daemon:
//! - The Inspector shows what a Variable binding makes the canvas draw. A control whose property is
//!   bound does nothing, and the other properties of the same Layer stay editable.
//! - A stepper moves in its own direction for every value the document accepts, commits nothing at
//!   its bound, and never rewrites a scale it was not asked to change.
//! - A locked or hidden Layer opens in the Inspector from the Layers tree, without canvas handles.
//! - Choosing the open Deliverable or Page again keeps page, selection, zoom and mask.
//! - A mask and its prompt survive a rejected submission and can be sent again, but never move to
//!   another image or Project.
//! - The brush overlay covers the pixels the daemon will mask.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, GradientStop, Layer,
    LayerKind, LayerProperty, LayerVariableBinding, MAX_FONT_SIZE, MAX_SHAPE_STROKE_WIDTH,
    MIN_FONT_SIZE, Page, Project, ShapeFill, ShapeGeometry, ShapeLayer, ShapeStroke, TextAlignment,
    TextStyle, Transform2D, Variable, VariableId, VariableValue, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_proto::{Command, Transaction};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::canvas_transform::CanvasViewportTransform;
use zonda_ui::daemon::{DaemonConnection, MediaJobState};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::inpaint_mask::{
    DEFAULT_MASK_BRUSH_RADIUS, INPAINT_MASK_ERASE_BTN_KEY, INPAINT_MASK_FILL_BTN_KEY,
    INPAINT_MASK_OVERLAY_KEY, INPAINT_MASK_PROMPT_INPUT_KEY, INPAINT_MASK_REGION_PREFIX,
    INPAINT_MASK_TOOL_BRUSH_BTN_KEY, INPAINT_MASK_TOOLBAR_KEY,
};

const COMP: &str = "comp-1";
const CANVAS: [u32; 2] = [320, 240];
/// Generous, because the machine may be busy. Nothing waits this long when it works.
const PATIENCE: Duration = Duration::from_secs(60);
/// Snapshot pixels per logical point.
const SCALE: f32 = 2.0;
const RED: ColorRgba = rgb(255, 0, 0);
const TEAL: ColorRgba = rgb(140, 184, 197);
const HANDLES: [&str; 5] = [
    "canvas-selection-bounds",
    "canvas-handle-top-left",
    "canvas-handle-top-right",
    "canvas-handle-bottom-left",
    "canvas-handle-bottom-right",
];

const fn rgb(r: u8, g: u8, b: u8) -> ColorRgba {
    ColorRgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

// --- Projects ------------------------------------------------------------------------------------

fn at(x: f32, y: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        ..Transform2D::identity()
    }
}

fn scaled(x: f32, y: f32, scale_x: f32, scale_y: f32) -> Transform2D {
    Transform2D {
        scale_x,
        scale_y,
        ..at(x, y)
    }
}

fn layer(id: &str, transform: Transform2D, content: LayerKind) -> Layer {
    Layer {
        id: id.to_string(),
        name: format!("Layer {id}"),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform,
        content,
    }
}

fn text(content: &str, font_size: f32) -> LayerKind {
    LayerKind::Text {
        text: content.to_string(),
        language: "en".to_string(),
        style: TextStyle {
            font_family: "serif".to_string(),
            font_size,
            font_weight: 400,
            color: RED,
            alignment: TextAlignment::Left,
            max_width: None,
        },
    }
}

fn rect(size: f32, corner_radius: f32, stroke_width: Option<f32>, fill: ShapeFill) -> LayerKind {
    LayerKind::Shape(ShapeLayer {
        geometry: ShapeGeometry::Rect {
            width: size,
            height: size,
            corner_radius,
        },
        fill,
        stroke: stroke_width.map(|width| ShapeStroke { color: RED, width }),
    })
}

fn plain_rect() -> LayerKind {
    rect(40.0, 0.0, None, ShapeFill::Solid(TEAL))
}

fn image(media_id: &str) -> LayerKind {
    LayerKind::Image {
        media_id: media_id.to_string(),
    }
}

fn page(id: &str, layers: Vec<Layer>) -> Page {
    Page {
        id: id.to_string(),
        name: format!("Page {id}"),
        width: CANVAS[0],
        height: CANVAS[1],
        background: rgb(24, 36, 54),
        layers,
    }
}

fn add_deliverable(project: &mut Project, id: &str, comp_id: &str, pages: Vec<Page>) {
    project.compositions.insert(
        comp_id.to_string(),
        Composition {
            id: comp_id.to_string(),
            name: comp_id.to_string(),
            body: CompositionKind::Static { pages },
        },
    );
    project.deliverables.insert(
        id.to_string(),
        Deliverable {
            id: id.to_string(),
            name: format!("Deliverable {id}"),
            composition_id: comp_id.to_string(),
            format: ExportFormat::Png,
            width: CANVAS[0],
            height: CANVAS[1],
            copy_docs: Vec::new(),
        },
    );
}

/// Binds properties of a Layer on `page-1`, each to a Variable of its own.
fn bind<const N: usize>(
    project: &mut Project,
    layer_id: &str,
    values: [(LayerProperty, VariableValue); N],
) {
    for (property, value) in values {
        let variable_id = VariableId::new(format!("{layer_id}-{property}")).expect("variable id");
        project.variables.insert(
            variable_id.clone(),
            Variable {
                id: variable_id.clone(),
                name: None,
                value,
                ext: BTreeMap::new(),
            },
        );
        project.variable_bindings.push(LayerVariableBinding {
            composition_id: COMP.to_string(),
            page_id: "page-1".to_string(),
            layer_id: layer_id.to_string(),
            property,
            variable_id,
        });
    }
}

fn find_layer<'a>(project: &'a Project, layer_id: &str) -> &'a Layer {
    let CompositionKind::Static { pages } = &project.compositions[COMP].body else {
        panic!("expected a static composition");
    };
    pages
        .iter()
        .flat_map(|page| &page.layers)
        .find(|layer| layer.id == layer_id)
        .unwrap_or_else(|| panic!("no layer {layer_id}"))
}

fn font_size(project: &Project, layer_id: &str) -> f32 {
    match &find_layer(project, layer_id).content {
        LayerKind::Text { style, .. } => style.font_size,
        other => panic!("{layer_id} is not text: {other:?}"),
    }
}

fn shape(project: &Project, layer_id: &str) -> ShapeLayer {
    match &find_layer(project, layer_id).content {
        LayerKind::Shape(shape) => shape.clone(),
        other => panic!("{layer_id} is not a shape: {other:?}"),
    }
}

fn corner_radius(project: &Project, layer_id: &str) -> f32 {
    match shape(project, layer_id).geometry {
        ShapeGeometry::Rect { corner_radius, .. } => corner_radius,
        other => panic!("{layer_id} is not a rect: {other:?}"),
    }
}

fn stroke_width(project: &Project, layer_id: &str) -> f32 {
    shape(project, layer_id).stroke.expect("stroke").width
}

// --- Private daemon and headless runs ------------------------------------------------------------

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(future)
}

/// A binary of another workspace crate, built next to this test unless it is already there.
fn ensure_bin(package: &str, bin: &str) -> PathBuf {
    let current = std::env::current_exe().expect("current_exe");
    let profile_dir = current
        .parent()
        .and_then(Path::parent)
        .expect("test binaries live in <profile>/deps");
    let candidate = profile_dir.join(format!("{bin}{}", std::env::consts::EXE_SUFFIX));
    if !candidate.is_file() {
        let mut cmd = Process::new("cargo");
        cmd.args(["build", "-p", package, "--bin", bin, "--target-dir"])
            .arg(profile_dir.parent().expect("<target>/<profile>"))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        if profile_dir.ends_with("release") {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("run cargo build");
        assert!(
            candidate.is_file(),
            "building {bin} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    candidate
}

fn zondad_bin() -> PathBuf {
    match std::env::var("ZONDA_DAEMON_BIN") {
        Ok(explicit) if Path::new(&explicit).is_file() => PathBuf::from(explicit),
        _ => ensure_bin("zondad", "zondad"),
    }
}

/// Steps of a headless run on virtual time, each given time to settle before the next.
#[derive(Default)]
struct Script {
    now: f64,
    steps: Vec<Value>,
    looks: Vec<String>,
}

impl Script {
    fn step(mut self, mut step: Value, takes: f64) -> Self {
        self.now += 0.1;
        step["t"] = json!(self.now);
        self.steps.push(step);
        self.now += takes;
        self
    }

    fn tap(self, key: &str) -> Self {
        self.step(json!({ "type": "tap", "key": key, "hold": 0.02 }), 0.02)
    }

    fn tap_at(self, [x, y]: [f32; 2]) -> Self {
        self.step(json!({ "type": "tap", "x": x, "y": y, "hold": 0.02 }), 0.02)
    }

    fn command(self, name: &str, shift: bool) -> Self {
        let step = json!({ "type": "key", "name": name, "cmd": true, "shift": shift });
        self.step(step, 0.0)
    }

    fn type_text(self, text: &str) -> Self {
        let step = json!({ "type": "type", "text": text, "every": 0.01 });
        self.step(step, 0.01 * text.len() as f64)
    }

    fn drag(self, from: [f32; 2], to: [f32; 2]) -> Self {
        let step = json!({
            "type": "drag", "x": from[0], "y": from[1],
            "dx": to[0] - from[0], "dy": to[1] - from[1], "dur": 0.1,
        });
        self.step(step, 0.14)
    }

    /// Presses at the first point and moves over the others, without releasing.
    fn press_along(mut self, points: &[[f32; 2]]) -> Self {
        for (i, [x, y]) in points.iter().enumerate() {
            let kind = if i == 0 { "down" } else { "move" };
            self = self.step(json!({ "type": kind, "x": x, "y": y }), 0.0);
        }
        self
    }

    fn release_at(self, [x, y]: [f32; 2]) -> Self {
        self.step(json!({ "type": "up", "x": x, "y": y }), 0.0)
    }

    /// Waits in real time, with the script clock stopped, until `key` is on screen.
    fn wait_for(self, key: &str) -> Self {
        let step = json!({ "type": "move", "key": key, "wait_s": PATIENCE.as_secs() });
        // What the change removed fades out first.
        self.step(step, 1.0)
    }

    fn open_layers_and_inspector(self) -> Self {
        self.tap("resource-slot-layers").tap("chat-tab-inspector")
    }

    fn select(self, layer_id: &str) -> Self {
        self.tap(&layer_row("page-1", layer_id))
    }

    /// Captures the element tree once everything so far has settled.
    fn look(mut self) -> Self {
        self.now += 0.5;
        self.looks.push(format!("{:.3}", self.now));
        self
    }
}

fn layer_row(page_id: &str, layer_id: &str) -> String {
    format!("layer-item-{page_id}-{layer_id}")
}

struct Studio {
    tmp: TempDir,
    projects_dir: PathBuf,
    runtime_dir: PathBuf,
    config_dir: PathBuf,
    dir: PathBuf,
}

impl Drop for Studio {
    fn drop(&mut self) {
        block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&self.runtime_dir).await {
                let _ = conn.shutdown().await;
            }
        });
    }
}

impl Studio {
    fn new(build: impl FnOnce(&Path, &mut Project)) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let projects_dir = tmp.path().join("ZondaProjects");
        Self {
            runtime_dir: tmp.path().join("runtime"),
            config_dir: tmp.path().join("config"),
            dir: seed_project(&projects_dir.join("studio-a"), "Studio A", build),
            projects_dir,
            tmp,
        }
    }

    fn with_layers(layers: Vec<Layer>, more: impl FnOnce(&mut Project)) -> Self {
        Self::new(|_, project| {
            add_deliverable(project, "deliv-1", COMP, vec![page("page-1", layers)]);
            more(project);
        })
    }

    /// Runs `script` and returns the tree of every look. No frame may carry a layout warning.
    fn run(&self, script: Script) -> Vec<Value> {
        self.run_with_snapshot(script, None)
    }

    /// The snapshot shows the last look.
    fn run_with_snapshot(&self, script: Script, snapshot: Option<&Path>) -> Vec<Value> {
        let script_path = self.tmp.path().join("script.json");
        let tree_path = self.tmp.path().join("tree.json");
        fs::write(&script_path, json!(script.steps).to_string()).expect("write script");
        let (last, earlier) = script.looks.split_last().expect("a script must look");
        let mut cmd = Process::new(env!("CARGO_BIN_EXE_zonda-ui"));
        cmd.env("ZONDA_DAEMON_BIN", zondad_bin())
            .env("ZONDA_RUNTIME_DIR", &self.runtime_dir)
            .arg("--script")
            .arg(&script_path)
            .arg("--tree")
            .arg(&tree_path);
        if !earlier.is_empty() {
            cmd.args(["--tree-at", &earlier.join(",")]);
        }
        if let Some(path) = snapshot {
            cmd.arg("--snap").arg(path);
        }
        cmd.args(["--at", last, "--fps", "60", "--scale", &SCALE.to_string()])
            // Tall enough to show every Layer row and Inspector control without scrolling.
            .args(["--size", "1400x1500", "--"])
            .arg("--runtime-dir")
            .arg(&self.runtime_dir)
            .arg("--config-dir")
            .arg(&self.config_dir)
            .arg("--projects-dir")
            .arg(&self.projects_dir)
            .arg("--project")
            .arg(&self.dir)
            .args(["--deliverable", "deliv-1", "--layout", "editor-first"])
            .args(["--locale", "en"]);
        let out = cmd.output().expect("run zonda-ui");
        assert!(
            out.status.success(),
            "zonda-ui failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let earlier = (0..earlier.len()).map(|i| tree_path.with_extension(format!("{i}.json")));
        earlier
            .chain([tree_path.clone()])
            .map(|path| {
                let json = fs::read_to_string(&path).expect("read tree");
                let tree: Value = serde_json::from_str(&json).expect("parse tree");
                assert_eq!(tree["warnings"], json!([]), "{}", path.display());
                tree
            })
            .collect()
    }

    fn connect(&self) -> DaemonConnection {
        block_on(DaemonConnection::connect_existing(&self.runtime_dir)).expect("connect to zondad")
    }

    /// Revision and document of a Project as the daemon holds them.
    fn saved(&self, dir: &Path) -> (u64, Project) {
        let snapshot = block_on(self.connect().snapshot(dir)).expect("project snapshot");
        (snapshot.revision, snapshot.project)
    }

    /// Waits, from outside the app, until an edit made in it has reached the daemon.
    fn wait_for_revision(&self, revision: u64) -> DaemonConnection {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let reached = block_on(async {
                let conn = DaemonConnection::connect_existing(&self.runtime_dir)
                    .await
                    .ok()?;
                let snapshot = conn.snapshot(&self.dir).await.ok()?;
                (snapshot.revision >= revision).then_some(conn)
            });
            if let Some(conn) = reached {
                return conn;
            }
            assert!(Instant::now() < deadline, "revision {revision} never came");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn seed_project(dir: &Path, title: &str, build: impl FnOnce(&Path, &mut Project)) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(dir, title, "2026-12-22T00:00:00Z").expect("init project");
    build(&dir, &mut project);
    save_project_dir(&dir, &project).expect("save project");
    dir
}

/// Imports a one-color image as Smart Media `id`.
fn add_image(dir: &Path, project: &mut Project, id: &str, [w, h]: [u32; 2], color: [u8; 4]) {
    let source = tempfile::Builder::new()
        .suffix(".png")
        .tempfile()
        .expect("temp image");
    fs::write(source.path(), solid_png([w, h], color)).expect("write image");
    let media = import_image_copy(dir, source.path(), id, None).expect("import image");
    project.media.insert(id.to_string(), media);
}

fn solid_png([w, h]: [u32; 2], color: [u8; 4]) -> Vec<u8> {
    let image = RgbaImageBuffer::new(w, h, color.repeat((w * h) as usize)).expect("image");
    encode_png_bytes(&image).expect("encode png")
}

// --- Reading the element tree --------------------------------------------------------------------

fn elements(tree: &Value) -> &[Value] {
    tree["elements"].as_array().expect("elements")
}

fn rect_of(tree: &Value, key: &str) -> Option<[f64; 4]> {
    let element = elements(tree).iter().find(|el| el["key"] == key)?;
    Some([0, 1, 2, 3].map(|i| element["rect"][i].as_f64().expect("rect")))
}

fn shows(tree: &Value, key: &str) -> bool {
    rect_of(tree, key).is_some()
}

fn expect_rect(tree: &Value, key: &str) -> [f64; 4] {
    rect_of(tree, key).unwrap_or_else(|| panic!("`{key}` is not on screen"))
}

/// The middle of `key`, for a control that may be hidden when it has nothing to do.
fn middle(tree: &Value, key: &str) -> Option<[f32; 2]> {
    let [x, y, w, h] = rect_of(tree, key)?;
    Some([(x + w * 0.5) as f32, (y + h * 0.5) as f32])
}

/// All text drawn inside `key`.
fn text_in(tree: &Value, key: &str) -> String {
    let [x, y, w, h] = expect_rect(tree, key);
    let parts: Vec<&str> = elements(tree)
        .iter()
        .filter(|el| {
            let [ex, ey, ew, eh] = [0, 1, 2, 3].map(|i| el["rect"][i].as_f64().unwrap_or(-1.0));
            let (cx, cy) = (ex + ew * 0.5, ey + eh * 0.5);
            cx >= x && cx <= x + w && cy >= y && cy <= y + h
        })
        .filter_map(|el| el["text"].as_str())
        .collect();
    parts.join(" ")
}

fn assert_no_handles(tree: &Value, when: &str) {
    for key in HANDLES {
        assert!(!shows(tree, key), "`{key}` must not be shown {when}");
    }
}

/// Maps canvas pixels of a page to window points, with the default zoom.
fn canvas_mapper(tree: &Value) -> impl Fn([f32; 2]) -> [f32; 2] + use<> {
    let slot = expect_rect(tree, "canvas-gpu-viewport").map(|v| v as f32);
    let map = CanvasViewportTransform::new(
        slot,
        CANVAS[0],
        CANVAS[1],
        1.0,
        [0.0, 0.0],
        [0.0, 0.0],
        SCALE,
    )
    .expect("viewport transform");
    move |point| map.canvas_to_viewport(point).expect("canvas point")
}

fn region(index: usize) -> String {
    format!("{INPAINT_MASK_REGION_PREFIX}{index}")
}

// --- Inspector -----------------------------------------------------------------------------------

#[test]
fn inspector_shows_bound_values_and_leaves_only_unbound_properties_editable() {
    let gradient = ShapeFill::LinearGradient {
        angle_deg: 90.0,
        stops: [(0.0, RED), (1.0, rgb(0, 0, 255))]
            .map(|(offset, color)| GradientStop { offset, color })
            .to_vec(),
    };
    let studio = Studio::with_layers(
        vec![
            layer("bound", at(160.0, 60.0), text("Raw words", 20.0)),
            layer("mixed", at(160.0, 120.0), text("Raw words", 20.0)),
            layer(
                "panel",
                at(60.0, 180.0),
                rect(40.0, 8.0, Some(3.0), gradient),
            ),
        ],
        |project| {
            use LayerProperty as P;
            let words = || VariableValue::String("Bound words".to_string());
            let family = || VariableValue::Font("monospace".to_string());
            bind(
                project,
                "bound",
                [
                    (P::TextContent, words()),
                    (P::TextFontFamily, family()),
                    (P::TextFontSize, VariableValue::Scalar(48.0)),
                    (P::TextColor, VariableValue::Color(TEAL)),
                    (P::Opacity, VariableValue::Scalar(0.35)),
                ],
            );
            bind(
                project,
                "mixed",
                [
                    (P::TextContent, words()),
                    (P::TextFontFamily, family()),
                    (P::TextColor, VariableValue::Color(TEAL)),
                ],
            );
            bind(
                project,
                "panel",
                [
                    (P::ShapeFillColor, VariableValue::Color(TEAL)),
                    (P::Opacity, VariableValue::Scalar(0.6)),
                ],
            );
        },
    );
    let trees = studio.run(
        Script::default()
            .open_layers_and_inspector()
            .select("bound")
            .look()
            .select("mixed")
            .look()
            .select("panel")
            .look(),
    );
    let [bound, mixed, panel] = &trees[..] else {
        panic!("expected three looks");
    };

    for (tree, opacity, size) in [(bound, "35%", "48 pt"), (mixed, "100%", "20 pt")] {
        assert_eq!(text_in(tree, "inspector-opacity-value"), opacity);
        assert_eq!(text_in(tree, "inspector-font-size-value"), size);
        let group = text_in(tree, "inspector-text-group");
        for drawn in ["Bound words", "monospace", "#8CB8C5"] {
            assert!(
                group.contains(drawn),
                "`{drawn}` is drawn, but got: {group}"
            );
        }
        for overridden in ["Raw words", "serif", "#FF0000"] {
            assert!(
                !group.contains(overridden),
                "`{overridden}` is not drawn: {group}"
            );
        }
    }
    assert_eq!(text_in(panel, "inspector-opacity-value"), "60%");
    let catalog = I18nCatalog::bundled().expect("catalog");
    let fill = text_in(panel, "inspector-shape-fill-row");
    for drawn in ["#8CB8C5", &catalog.lookup("inspector-shape-fill-solid")] {
        assert!(fill.contains(drawn), "`{drawn}` is drawn, but got: {fill}");
    }
    let gradient_label = catalog.lookup("inspector-shape-fill-gradient");
    assert!(
        !fill.contains(&gradient_label),
        "no gradient is drawn: {fill}"
    );

    // Press every overridden control where it was shown, then edit what is not bound.
    let mut script = Script::default().open_layers_and_inspector();
    for (layer_id, tree, controls) in [
        (
            "bound",
            bound,
            &[
                "inspector-opacity-dec",
                "inspector-opacity-inc",
                "inspector-font-size-dec",
                "inspector-font-size-inc",
            ][..],
        ),
        (
            "panel",
            panel,
            &[
                "inspector-opacity-dec",
                "inspector-opacity-inc",
                "inspector-shape-fill-cycle",
                "inspector-shape-fill-swatch-amber",
                "inspector-shape-gradient-angle-dec",
                "inspector-shape-gradient-angle-inc",
            ][..],
        ),
    ] {
        script = script.select(layer_id);
        for point in controls.iter().filter_map(|key| middle(tree, key)) {
            script = script.tap_at(point);
        }
    }
    studio.run(
        script
            .tap("inspector-shape-stroke-width-inc")
            .tap("inspector-shape-corner-radius-dec")
            .select("bound")
            .tap("inspector-pos-x-inc")
            .select("mixed")
            .tap("inspector-font-size-inc")
            .tap("inspector-opacity-dec")
            .look(),
    );

    let (revision, project) = studio.saved(&studio.dir);
    // The bound values are not written into the Layers: unbinding must give the old look back.
    let gradient = find_layer(&project, "panel").content.clone();
    assert!(
        matches!(
            &gradient,
            LayerKind::Shape(ShapeLayer { fill: ShapeFill::LinearGradient { angle_deg, .. }, .. })
                if *angle_deg == 90.0
        ),
        "the overridden fill must not change: {gradient:?}"
    );
    assert_eq!(
        find_layer(&project, "bound").content,
        text("Raw words", 20.0)
    );
    assert_eq!(find_layer(&project, "bound").opacity, 1.0);
    assert_eq!(find_layer(&project, "panel").opacity, 1.0);
    assert_eq!(stroke_width(&project, "panel"), 4.0);
    assert_eq!(corner_radius(&project, "panel"), 4.0);
    assert_eq!(find_layer(&project, "bound").transform, at(170.0, 60.0));
    let mixed = find_layer(&project, "mixed");
    assert_eq!(mixed.content, text("Raw words", 24.0));
    assert_eq!(mixed.opacity, 0.9);
    assert_eq!(revision, 5, "only the five unbound edits may be committed");
}

#[test]
fn inspector_steppers_go_their_own_way_and_commit_nothing_at_a_bound() {
    let faded = |mut layer: Layer| {
        layer.opacity = 0.0;
        layer
    };
    let fill = || ShapeFill::Solid(TEAL);
    let center = |scale_x, scale_y| scaled(160.0, 120.0, scale_x, scale_y);
    let studio = Studio::with_layers(
        vec![
            layer("small", at(160.0, 30.0), text("a", 4.0)),
            layer("large", at(160.0, 120.0), text("a", 400.0)),
            faded(layer("smallest", at(160.0, 60.0), text("a", MIN_FONT_SIZE))),
            layer("largest", at(160.0, 120.0), text("a", MAX_FONT_SIZE)),
            layer(
                "square",
                at(60.0, 60.0),
                rect(40.0, 0.0, Some(0.25), fill()),
            ),
            layer(
                "round",
                at(60.0, 120.0),
                rect(40.0, 20.0, Some(MAX_SHAPE_STROKE_WIDTH), fill()),
            ),
            layer("mirror", center(-1.0, 1.0), plain_rect()),
            layer("mirror-scaled", center(1.0, -1.0), plain_rect()),
            layer("uneven", center(-100.0, 0.01), plain_rect()),
            layer("speck", center(0.01, 0.01), plain_rect()),
            layer("giant", center(-100.0, 100.0), plain_rect()),
        ],
        |_| {},
    );
    studio.run(
        Script::default()
            .open_layers_and_inspector()
            // At the bound: nothing.
            .select("smallest")
            .tap("inspector-font-size-dec")
            .tap("inspector-opacity-dec")
            .select("largest")
            .tap("inspector-font-size-inc")
            .tap("inspector-opacity-inc")
            .select("square")
            .tap("inspector-shape-corner-radius-dec")
            .tap("inspector-shape-stroke-width-dec")
            .select("round")
            .tap("inspector-shape-corner-radius-inc")
            .tap("inspector-shape-stroke-width-inc")
            // Away from the bound: one edit each.
            .select("smallest")
            .tap("inspector-opacity-inc")
            .select("small")
            .tap("inspector-font-size-dec")
            .select("large")
            .tap("inspector-font-size-inc")
            // A move or a turn leaves both scales alone.
            .select("mirror")
            .tap("inspector-pos-x-inc")
            .tap("inspector-rotation-inc")
            .select("uneven")
            .tap("inspector-pos-y-dec")
            .select("mirror-scaled")
            .tap("inspector-scale-inc")
            // Beyond what the stepper offers: it may stay or go its own way, never the other.
            .select("speck")
            .tap("inspector-scale-dec")
            .select("giant")
            .tap("inspector-scale-inc")
            .look(),
    );

    let (revision, project) = studio.saved(&studio.dir);
    assert_eq!(font_size(&project, "smallest"), MIN_FONT_SIZE);
    assert_eq!(font_size(&project, "largest"), MAX_FONT_SIZE);
    assert_eq!(find_layer(&project, "largest").opacity, 1.0);
    assert_eq!(find_layer(&project, "smallest").opacity, 0.1);
    assert_eq!(corner_radius(&project, "square"), 0.0);
    assert_eq!(corner_radius(&project, "round"), 20.0);
    assert_eq!(stroke_width(&project, "square"), 0.25);
    assert_eq!(stroke_width(&project, "round"), MAX_SHAPE_STROKE_WIDTH);
    let small = font_size(&project, "small");
    assert!(
        (MIN_FONT_SIZE..4.0).contains(&small),
        "4 pt went to {small} pt"
    );
    assert_eq!(font_size(&project, "large"), 404.0);

    let transform = |id| find_layer(&project, id).transform;
    assert_eq!(
        transform("mirror"),
        Transform2D {
            rotation_deg: 15.0,
            ..scaled(170.0, 120.0, -1.0, 1.0)
        }
    );
    assert_eq!(transform("uneven"), scaled(160.0, 110.0, -100.0, 0.01));
    let grown = transform("mirror-scaled");
    assert!(
        grown.scale_x > 1.0 && (grown.scale_y + grown.scale_x).abs() < 1e-4,
        "+ enlarges a mirrored Layer evenly and keeps it mirrored: {grown:?}"
    );
    let (speck, giant) = (transform("speck"), transform("giant"));
    for scale in [speck.scale_x, speck.scale_y] {
        assert!(
            (0.0..=0.01).contains(&scale),
            "- enlarged a tiny Layer: {speck:?}"
        );
    }
    assert!(
        giant.scale_x <= -100.0 && giant.scale_y >= 100.0,
        "+ shrank or flipped a huge Layer: {giant:?}"
    );
    let moved_on = [speck != center(0.01, 0.01), giant != center(-100.0, 100.0)];
    let expected = 7 + moved_on.iter().filter(|moved| **moved).count() as u64;
    assert_eq!(
        revision, expected,
        "a press at a bound must not be an undo step"
    );
}

// --- Selection -----------------------------------------------------------------------------------

#[test]
fn locked_and_hidden_layers_open_in_the_inspector_but_not_on_the_canvas() {
    let mut frame = layer("frame", at(80.0, 80.0), plain_rect());
    frame.locked = true;
    let mut ghost = layer("ghost", at(240.0, 80.0), plain_rect());
    ghost.visible = false;
    let card = layer("card", at(160.0, 180.0), plain_rect());
    let studio = Studio::with_layers(vec![frame, ghost, card], |_| {});
    let lock_btn = "inspector-layer-lock-btn";
    let catalog = I18nCatalog::bundled().expect("catalog");
    let [lock, unlock] = ["layers-action-lock", "layers-action-unlock"].map(|k| catalog.lookup(k));
    let assert_only_inspected = |tree: &Value, name: &str, label: &str, when: &str| {
        assert!(
            shows(tree, "inspector-layer-section"),
            "no Inspector {when}"
        );
        assert_eq!(text_in(tree, "inspector-layer-name"), name, "{when}");
        assert_eq!(text_in(tree, lock_btn), label, "{when}");
        assert_no_handles(tree, when);
    };

    let trees = studio.run(
        Script::default()
            .open_layers_and_inspector()
            .select("frame")
            .look()
            .select("ghost")
            .look(),
    );
    assert_only_inspected(&trees[0], "Layer frame", &unlock, "for a locked Layer");
    assert_only_inspected(&trees[1], "Layer ghost", &lock, "for a hidden Layer");
    let canvas = canvas_mapper(&trees[0]);

    let trees = studio.run(
        Script::default()
            .open_layers_and_inspector()
            .select("frame")
            .drag(canvas([80.0, 80.0]), canvas([120.0, 110.0]))
            .select("ghost")
            .drag(canvas([240.0, 80.0]), canvas([200.0, 110.0]))
            .select("frame")
            .tap(lock_btn)
            .look()
            // Now it is unlocked, so the same drag moves it.
            .drag(canvas([80.0, 80.0]), canvas([120.0, 110.0]))
            .select("card")
            .look()
            .tap(lock_btn)
            .look(),
    );
    let [unlocked, card, card_locked] = &trees[..] else {
        panic!("expected three looks");
    };
    assert_eq!(text_in(unlocked, "inspector-layer-name"), "Layer frame");
    assert_eq!(
        text_in(unlocked, lock_btn),
        lock,
        "the Inspector unlocks the Layer"
    );
    assert!(
        shows(card, HANDLES[0]),
        "an ordinary Layer keeps its canvas selection"
    );
    assert_only_inspected(
        card_locked,
        "Layer card",
        &unlock,
        "after locking the selected Layer",
    );

    let (revision, project) = studio.saved(&studio.dir);
    let moved = find_layer(&project, "frame").transform;
    assert!(
        (moved.x - 120.0).abs() < 3.0 && (moved.y - 110.0).abs() < 3.0,
        "only the drag after unlocking moves the Layer: {moved:?}"
    );
    assert_eq!(find_layer(&project, "ghost").transform, at(240.0, 80.0));
    assert!(find_layer(&project, "card").locked);
    assert_eq!(revision, 3, "unlock, move, lock");
}

#[test]
fn choosing_the_open_deliverable_or_page_again_changes_nothing() {
    let studio = Studio::new(|dir, project| {
        add_image(dir, project, "media-photo", [160, 120], [232, 93, 74, 255]);
        let photo = layer("photo", at(160.0, 120.0), image("media-photo"));
        let pages = vec![
            page(
                "page-1",
                vec![layer("card", at(160.0, 120.0), plain_rect())],
            ),
            page("page-2", vec![photo]),
        ];
        add_deliverable(project, "deliv-1", COMP, pages);
        let other = layer("other", at(160.0, 120.0), plain_rect());
        add_deliverable(
            project,
            "deliv-2",
            "comp-2",
            vec![page("page-1", vec![other])],
        );
    });
    let base = studio.run(Script::default().look());
    let canvas = canvas_mapper(&base[0]);
    let open_photo = || {
        Script::default()
            .open_layers_and_inspector()
            .tap(&layer_row("page-2", "photo"))
            .command("=", false)
    };
    // Looks before, after choosing the open Deliverable, and after choosing the open Page.
    let choose_again = |script: Script| {
        script
            .look()
            .tap("resource-slot-deliverables")
            .tap("deliverable-item-deliv-1")
            .look()
            .tap("resource-slot-layers")
            .tap("layer-page-header-page-2")
            .look()
    };
    let selected = studio.run(choose_again(open_photo()));
    let masked = studio.run(
        choose_again(
            open_photo()
                .command("m", true)
                .drag(canvas([140.0, 100.0]), canvas([180.0, 140.0]))
                .tap(INPAINT_MASK_PROMPT_INPUT_KEY)
                .type_text("a red kite"),
        )
        .tap("resource-slot-deliverables")
        .tap("deliverable-item-deliv-2")
        .look(),
    );

    let mask = region(0);
    let zoom = "canvas-zoom-readout";
    for (looks, keys) in [
        (&selected, [HANDLES[0], HANDLES[4], zoom]),
        (&masked, [INPAINT_MASK_OVERLAY_KEY, &mask, zoom]),
    ] {
        for (tree, chosen) in looks[1..3].iter().zip(["Deliverable", "Page"]) {
            for key in keys {
                assert_eq!(
                    rect_of(tree, key),
                    Some(expect_rect(&looks[0], key)),
                    "`{key}` after choosing the open {chosen} again"
                );
            }
            assert_eq!(text_in(tree, zoom), text_in(&looks[0], zoom));
        }
    }
    for tree in &masked[..3] {
        assert_eq!(text_in(tree, INPAINT_MASK_PROMPT_INPUT_KEY), "a red kite");
    }
    assert!(
        !shows(&masked[3], INPAINT_MASK_OVERLAY_KEY),
        "another Deliverable drops the mask"
    );
    assert_eq!(studio.saved(&studio.dir).0, 0);
}

// --- Inpaint mask --------------------------------------------------------------------------------

/// A Page with a photo to mask, and a Layer that only serves to signal the test from the app.
fn photo_page(dir: &Path, project: &mut Project) {
    add_image(dir, project, "media-photo", [160, 120], [232, 93, 74, 255]);
    let layers = vec![
        layer("photo", at(160.0, 100.0), image("media-photo")),
        layer("signal", at(20.0, 220.0), plain_rect()),
    ];
    add_deliverable(project, "deliv-1", COMP, vec![page("page-1", layers)]);
}

const SIGNAL_BTN: &str = "btn-layer-visibility-page-1-signal";

/// Adds a Layer that the script waits for, together with `edit`.
fn reply_to_app(conn: &DaemonConnection, dir: &Path, edit: Option<Command>) {
    let reply = Command::AddLayer {
        composition_id: COMP.to_string(),
        page_id: "page-1".to_string(),
        layer: layer("reply", at(300.0, 220.0), plain_rect()),
        index: None,
    };
    let commands = edit.into_iter().chain([reply]).collect();
    let tx = Transaction::new("Edit from outside", commands).expect("transaction");
    block_on(conn.dispatch_tx(dir, &tx)).expect("edit from outside");
}

/// Waits until `revision` shows that the app got past the rejected submission, then runs `act`.
/// The script waits for the Layer `reply` in turn, so neither side depends on speed.
fn run_answered(
    studio: &Studio,
    script: Script,
    act: impl FnOnce(&DaemonConnection) + Send,
) -> Vec<Value> {
    std::thread::scope(|scope| {
        let answer = scope.spawn(|| act(&studio.wait_for_revision(1)));
        let trees = studio.run(script);
        answer.join().expect("answer from outside");
        trees
    })
}

#[test]
fn rejected_inpaint_keeps_mask_and_prompt_and_the_same_mask_can_be_sent_again() {
    let studio = Studio::new(photo_page);
    let base = studio.run(Script::default().open_layers_and_inspector().look());
    let canvas = canvas_mapper(&base[0]);

    // No inpaint tool is installed, so the daemon rejects both ways to submit.
    let masked = || {
        Script::default()
            .open_layers_and_inspector()
            .select("photo")
            .command("m", true)
            .drag(canvas([140.0, 80.0]), canvas([180.0, 120.0]))
            .tap(INPAINT_MASK_PROMPT_INPUT_KEY)
            .type_text("a red kite")
            .look()
            .tap(INPAINT_MASK_FILL_BTN_KEY)
            .look()
    };
    let trees = studio.run(masked());
    let assert_kept = |before: &Value, after: &Value| {
        for key in [INPAINT_MASK_OVERLAY_KEY, &region(0)] {
            assert_eq!(
                rect_of(after, key),
                Some(expect_rect(before, key)),
                "`{key}`"
            );
        }
        assert_eq!(text_in(before, INPAINT_MASK_PROMPT_INPUT_KEY), "a red kite");
        assert_eq!(text_in(after, INPAINT_MASK_PROMPT_INPUT_KEY), "a red kite");
    };
    assert_kept(&trees[0], &trees[1]);
    assert_eq!(studio.saved(&studio.dir).0, 0);

    let edited = studio.tmp.path().join("edited.png");
    fs::write(&edited, solid_png([160, 120], [24, 169, 153, 255])).expect("write edited image");
    let tool = json!({
        "schema_version": 1,
        "id": "mock.inpaint.retry",
        "name": "Mock Inpaint",
        "version": "0.1.0",
        "kind": "inpaint_edit",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": ensure_bin("zonda-plugin", "zonda-mock-media-tool"),
            "args_template": [
                "--input-image", "{input_image_path}",
                "--mask", "{mask_path}",
                "--mode", "{mode}",
                "--prompt", "{prompt}",
                "--fixture", edited,
                "--out", "{output_path}"
            ],
            "env": {},
            "timeout_ms": 60000,
            "max_output_bytes": 2097152,
            "output_extension": "png"
        }
    });
    let script = masked()
        .tap(INPAINT_MASK_ERASE_BTN_KEY)
        .tap(SIGNAL_BTN)
        .wait_for(&layer_row("page-1", "reply"))
        .look()
        .tap(INPAINT_MASK_FILL_BTN_KEY)
        .look();
    let trees = run_answered(&studio, script, |conn| {
        let tool_dir = studio.dir.join("plugins/mock-inpaint-retry");
        fs::create_dir_all(&tool_dir).expect("mkdir tool");
        fs::write(tool_dir.join("tool.json"), tool.to_string()).expect("install tool");
        block_on(conn.reload_plugins(Some(&studio.dir), Some(&studio.config_dir)))
            .expect("reload plugins");
        reply_to_app(conn, &studio.dir, None);
    });
    assert_kept(&trees[0], &trees[1]);
    assert_kept(&trees[0], &trees[2]);
    assert!(
        !shows(&trees[3], INPAINT_MASK_OVERLAY_KEY),
        "an accepted submission closes the overlay"
    );

    let conn = studio.connect();
    let deadline = Instant::now() + PATIENCE;
    let asset = loop {
        let jobs = block_on(conn.list_media_jobs(&studio.dir)).expect("media jobs");
        assert!(jobs.len() <= 1, "only the retry may start a job: {jobs:?}");
        match jobs.first().map(|job| &job.state) {
            Some(MediaJobState::Succeeded { asset_id, .. }) => break asset_id.clone(),
            Some(MediaJobState::Failed { .. }) => panic!("the retry failed: {jobs:?}"),
            _ => assert!(
                Instant::now() < deadline,
                "the retry never finished: {jobs:?}"
            ),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (_, project) = studio.saved(&studio.dir);
    assert_eq!(find_layer(&project, "photo").content, image(&asset));
}

#[test]
fn mask_kept_after_a_rejection_never_moves_to_another_image_or_project() {
    let studio = Studio::new(|dir, project| {
        photo_page(dir, project);
        add_image(dir, project, "media-swap", [160, 120], [24, 169, 153, 255]);
    });
    // The other Project uses the same ids, so a mask carried over would find its Layer there.
    let other = seed_project(
        &studio.projects_dir.join("studio-b"),
        "Studio B",
        |dir, project| {
            photo_page(dir, project);
            let CompositionKind::Static { pages } = &mut project
                .compositions
                .get_mut(COMP)
                .expect("composition")
                .body
            else {
                unreachable!("photo_page is static");
            };
            pages[0]
                .layers
                .push(layer("only-in-b", at(300.0, 20.0), plain_rect()));
        },
    );
    let base = studio.run(Script::default().open_layers_and_inspector().look());
    let canvas = canvas_mapper(&base[0]);
    block_on(
        studio
            .connect()
            .open_project(&other, Some(&studio.config_dir)),
    )
    .expect("list the other Project");

    let submit_mask = |script: Script| {
        script
            .select("photo")
            .command("m", true)
            .drag(canvas([140.0, 80.0]), canvas([180.0, 120.0]))
            .tap(INPAINT_MASK_ERASE_BTN_KEY)
            .look()
    };
    let script = submit_mask(Script::default().open_layers_and_inspector())
        .tap(SIGNAL_BTN)
        .wait_for(&layer_row("page-1", "reply"))
        .look();
    let trees = run_answered(&studio, script, |conn| {
        let swap = Command::UpdateLayer {
            composition_id: COMP.to_string(),
            page_id: "page-1".to_string(),
            layer_id: "photo".to_string(),
            name: None,
            opacity: None,
            transform: None,
            content: Some(image("media-swap")),
        };
        reply_to_app(conn, &studio.dir, Some(swap));
    });
    assert!(shows(&trees[0], &region(0)), "kept after the rejection");
    assert!(!shows(&trees[1], &region(0)), "drawn over another image");

    let trees = studio.run(
        submit_mask(Script::default().open_layers_and_inspector())
            // The open Project is listed first.
            .tap("recent-project-1")
            .wait_for(&layer_row("page-1", "only-in-b"))
            .look(),
    );
    assert!(shows(&trees[0], &region(0)), "kept after the rejection");
    assert!(
        !shows(&trees[1], INPAINT_MASK_OVERLAY_KEY),
        "shown over another Project"
    );
    assert_eq!(studio.saved(&other).0, 0);
}

#[test]
fn brush_overlay_covers_what_the_daemon_masks() {
    // Wide, stretched unevenly, flipped and turned: a radius in the wrong unit or axis shows.
    const IMAGE: [f32; 2] = [240.0, 80.0];
    const COLOR: [u8; 4] = [232, 93, 74, 255];
    let transform = Transform2D {
        rotation_deg: 12.0,
        ..scaled(160.0, 100.0, -1.1, 1.6)
    };
    let studio = Studio::new(|dir, project| {
        add_image(dir, project, "media-photo", IMAGE.map(|v| v as u32), COLOR);
        let layers = vec![layer("photo", transform, image("media-photo"))];
        add_deliverable(project, "deliv-1", COMP, vec![page("page-1", layers)]);
    });
    // In image pixels. The first stroke is released, the second is still being drawn.
    let strokes = [
        [[40.0, 15.0], [90.0, 60.0], [130.0, 20.0]],
        [[225.0, 20.0], [180.0, 25.0], [205.0, 65.0]],
    ];
    let (sin, cos) = transform.rotation_deg.to_radians().sin_cos();
    let to_canvas = |[x, y]: [f32; 2]| {
        let lx = (x - IMAGE[0] * 0.5) * transform.scale_x;
        let ly = (y - IMAGE[1] * 0.5) * transform.scale_y;
        [
            transform.x + lx * cos - ly * sin,
            transform.y + lx * sin + ly * cos,
        ]
    };
    let base = studio.run(Script::default().open_layers_and_inspector().look());
    let canvas = canvas_mapper(&base[0]);
    let [released, live] = strokes.map(|stroke| stroke.map(|point| canvas(to_canvas(point))));
    let snapshot = studio.tmp.path().join("brush.png");
    let trees = studio.run_with_snapshot(
        Script::default()
            .open_layers_and_inspector()
            .select("photo")
            .command("m", true)
            .tap(INPAINT_MASK_TOOL_BRUSH_BTN_KEY)
            .press_along(&released)
            .release_at(released[2])
            .press_along(&live)
            .look(),
        Some(&snapshot),
    );

    // The rule of the daemon: capsules around each segment, in image pixels.
    let radius = DEFAULT_MASK_BRUSH_RADIUS * IMAGE[0].min(IMAGE[1]);
    let distance = |p: [f32; 2]| {
        strokes
            .iter()
            .flat_map(|stroke| stroke.windows(2))
            .map(|segment| {
                let [a, b] = [segment[0], segment[1]];
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let along = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy);
                let along = along.clamp(0.0, 1.0);
                (p[0] - a[0] - along * dx).hypot(p[1] - a[1] - along * dy)
            })
            .fold(f32::INFINITY, f32::min)
    };
    let picture = image::open(&snapshot).expect("open snapshot").to_rgba8();
    let toolbar = expect_rect(&trees[0], INPAINT_MASK_TOOLBAR_KEY).map(|v| v as f32);
    let tinted = |p: [f32; 2]| {
        let [x, y] = canvas(to_canvas(p));
        assert!(
            y < toolbar[1],
            "fixture: the toolbar must not cover the image"
        );
        let pixel = picture.get_pixel((x * SCALE) as u32, (y * SCALE) as u32);
        (0..3).any(|c| pixel[c].abs_diff(COLOR[c]) > 6)
    };
    // The edge itself may be outlined or smoothed.
    const EDGE: f32 = 1.5;
    let mut wrong = Vec::new();
    for y in 4..IMAGE[1] as u32 - 4 {
        for x in 4..IMAGE[0] as u32 - 4 {
            let point = [x as f32 + 0.5, y as f32 + 0.5];
            let from_edge = distance(point) - radius;
            if from_edge.abs() > EDGE && tinted(point) != (from_edge < 0.0) {
                wrong.push(point);
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} image pixels are shown as masked but are not, or the reverse, for example {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(5)]
    );
}
