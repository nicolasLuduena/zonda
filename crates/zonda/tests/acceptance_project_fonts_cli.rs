//! Frozen acceptance tests for Issue #169 (Project fonts through the `zonda` CLI):
//! - An imported `.ttf`/`.otf` is usable by family name in still, exported, and MP4 output.
//! - Rendering depends only on Project content: a copied Project renders the same in a fresh
//!   process with another home directory and without the original source font.
//! - Fonts installed on the host are never used, and importing a font leaves other text alone.
//! - Rejected font files change neither `zonda.json` nor `assets/`.
//!
//! Every printable character of the fixture fonts is a solid 1 em wide rectangle: 0.7 em tall in
//! `Zonda Fixture Block` and 0.4 em tall in `Zonda Fixture Slab`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zonda_doc::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CaptionAnimationMode, CaptionEasing,
    CaptionScaleCurve, CaptionStyle, CaptionTrackStyle, Clip, ColorRgba, Composition,
    CompositionKind, EXPORTS_DIR_NAME, Layer, LayerKind, Page, TextAlignment, TextStyle, Timeline,
    Track, TrackKind, TranscriptDocument, TranscriptWord, Transform2D, load_project_dir,
    save_project_dir, save_transcript_asset, write_caption_styles_ext,
};
use zonda_media::decode_frame_at;
use zonda_render::{RgbaImageBuffer, compare_rgba_images, decode_png_bytes};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::DISCOVERY_FILE_NAME;

const BLOCK_FAMILY: &str = "Zonda Fixture Block";
const SLAB_FAMILY: &str = "Zonda Fixture Slab";
const FONT_SIZE: f32 = 100.0;
const DAEMON_STOP_TIMEOUT: Duration = Duration::from_secs(10);

fn font_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .join("tests")
        .join("fixtures")
        .join("fonts")
        .join(name)
}

/// One simulated machine: its own home, config, font, and daemon runtime directories.
///
/// Dropping it stops the `zondad` its commands started, also when an assertion failed. Create it
/// after the `TempDir` that holds it, so that it is dropped first.
struct Machine {
    home: PathBuf,
}

impl Machine {
    fn new(tmp: &TempDir, name: &str) -> Self {
        let home = tmp.path().join(name);
        fs::create_dir_all(&home).expect("mkdir home");
        Self { home }
    }

    fn runtime_dir(&self) -> PathBuf {
        self.home.join("runtime")
    }

    /// Installs a font the way a desktop user would, in every per-user font directory.
    fn install_host_font(&self, font: &Path) {
        let file_name = font.file_name().expect("font file name");
        for dir in [".local/share/fonts", ".fonts", "Library/Fonts"] {
            let dir = self.home.join(dir);
            fs::create_dir_all(&dir).expect("mkdir host fonts");
            fs::copy(font, dir.join(file_name)).expect("install host font");
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zonda"))
            .args(args)
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", self.home.join(".local/share"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("XDG_CACHE_HOME", self.home.join(".cache"))
            .env("ZONDA_CONFIG_DIR", self.home.join("zonda-cfg"))
            .env("ZONDA_PROJECTS_DIR", self.home.join("projects"))
            .env("ZONDA_RUNTIME_DIR", self.runtime_dir())
            .output()
            .expect("execute zonda binary")
    }

    fn run_ok(&self, args: &[&str]) {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "zonda {args:?} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn new_project(&self, dir: &Path) {
        self.run_ok(&["project", "new", "Fonts", "--dir", path_str(dir)]);
    }

    fn import(&self, dir: &Path, source: &Path, id: &str) {
        self.run_ok(&["import", path_str(source), "--project", path_str(dir), "--id", id]);
    }

    fn render(&self, dir: &Path, composition: &str) -> RgbaImageBuffer {
        let out = format!("{composition}.png");
        self.run_ok(&[
            "render-frame",
            "--t",
            "0",
            "--project",
            path_str(dir),
            "--composition",
            composition,
            "--out",
            &out,
        ]);
        read_png(&dir.join(EXPORTS_DIR_NAME).join(out))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        // Only commands that need a daemon create the runtime directory.
        if !self.runtime_dir().exists() {
            return;
        }
        let discovery = self.runtime_dir().join(DISCOVERY_FILE_NAME);
        let deadline = Instant::now() + DAEMON_STOP_TIMEOUT;
        // A command that failed early may leave a daemon that has not published itself yet.
        while !discovery.exists() && Instant::now() < deadline {
            sleep(Duration::from_millis(20));
        }
        // `zonda daemon stop` never starts a daemon. No panic here: it would abort an unwinding test.
        let stop = Command::new(env!("CARGO_BIN_EXE_zonda"))
            .args(["daemon", "stop"])
            .env("HOME", &self.home)
            .env("ZONDA_CONFIG_DIR", self.home.join("zonda-cfg"))
            .env("ZONDA_RUNTIME_DIR", self.runtime_dir())
            .output();
        // The daemon removes its discovery file when it has shut down.
        while discovery.exists() && Instant::now() < deadline {
            sleep(Duration::from_millis(20));
        }
        if discovery.exists() {
            eprintln!("the test daemon in {discovery:?} did not stop: {stop:?}");
        }
    }
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("UTF-8 test path")
}

fn read_png(path: &Path) -> RgbaImageBuffer {
    decode_png_bytes(&fs::read(path).expect("read rendered PNG")).expect("decode rendered PNG")
}

fn add_text_composition(dir: &Path, id: &str, text: &str, font_family: &str) {
    let (canonical_dir, mut project) = load_project_dir(dir).expect("load project");
    project.compositions.insert(
        id.to_string(),
        Composition {
            id: id.to_string(),
            name: id.to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page".to_string(),
                    width: 640,
                    height: 200,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    layers: vec![Layer {
                        id: "layer-text".to_string(),
                        name: "Text".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 320.0,
                            y: 100.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: text.to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: font_family.to_string(),
                                font_size: FONT_SIZE,
                                font_weight: 400,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Left,
                                max_width: None,
                            },
                        },
                    }],
                }],
            },
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");
}

/// Width and height of the bounding box around all bright pixels.
fn ink_size(image: &RgbaImageBuffer) -> (u32, u32) {
    let width = usize::try_from(image.width).expect("width");
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    for (index, pixel) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[0] < 128 {
            continue;
        }
        let (x, y) = (index % width, index / width);
        let (left, top, right, bottom) = bounds.unwrap_or((x, y, x, y));
        bounds = Some((left.min(x), top.min(y), right.max(x), bottom.max(y)));
    }
    bounds.map_or((0, 0), |(left, top, right, bottom)| {
        (
            u32::try_from(right - left + 1).expect("ink width"),
            u32::try_from(bottom - top + 1).expect("ink height"),
        )
    })
}

fn assert_ink(image: &RgbaImageBuffer, expected: (u32, u32), what: &str) {
    let (width, height) = ink_size(image);
    assert!(
        width.abs_diff(expected.0) <= 4 && height.abs_diff(expected.1) <= 4,
        "{what}: expected ink of about {expected:?}px, got ({width}, {height})px"
    );
}

/// `docs/agents/verification.md` cross-process tolerance: max per-channel delta 2/255.
fn assert_same_across_processes(a: &RgbaImageBuffer, b: &RgbaImageBuffer, what: &str) {
    assert_eq!((a.width, a.height), (b.width, b.height), "{what}: dimensions");
    let metrics = compare_rgba_images(a, b).expect("compare renders");
    assert!(metrics.max_channel_delta <= 2, "{what}: {metrics:?}");
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir copy");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

fn asset_files(dir: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    let mut pending = vec![dir.join("assets")];
    while let Some(current) = pending.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path);
            }
        }
    }
    files
}

#[test]
fn imported_ttf_and_otf_render_and_export_by_family_name() {
    let tmp = TempDir::new().expect("tempdir");
    let machine = Machine::new(&tmp, "machine");
    let dir = tmp.path().join("project");
    machine.new_project(&dir);
    machine.import(&dir, &font_fixture("zonda-fixture-block.ttf"), "font-block");
    machine.import(&dir, &font_fixture("zonda-fixture-slab.otf"), "font-slab");
    add_text_composition(&dir, "comp-block", "iiii", BLOCK_FAMILY);
    add_text_composition(&dir, "comp-slab", "iiii", SLAB_FAMILY);

    let block = machine.render(&dir, "comp-block");
    assert_ink(&block, (400, 70), "TTF family by name");
    assert_ink(&machine.render(&dir, "comp-slab"), (400, 40), "OTF family by name");

    machine.run_ok(&[
        "export",
        "--png",
        "--project",
        path_str(&dir),
        "--composition",
        "comp-block",
        "--out",
        "exported.png",
    ]);
    assert_same_across_processes(
        &read_png(&dir.join(EXPORTS_DIR_NAME).join("exported.png")),
        &block,
        "`export --png` must use the same Project font as `render-frame`",
    );
}

#[test]
fn copied_project_renders_identically_on_another_machine_without_the_source_font() {
    let tmp = TempDir::new().expect("tempdir");
    let first = Machine::new(&tmp, "machine-a");
    let source = tmp.path().join("downloaded-font.ttf");
    fs::copy(font_fixture("zonda-fixture-block.ttf"), &source).expect("copy source font");

    let original_dir = tmp.path().join("original");
    first.new_project(&original_dir);
    first.import(&original_dir, &source, "font-block");
    add_text_composition(&original_dir, "comp-block", "Mi l", BLOCK_FAMILY);
    let original = first.render(&original_dir, "comp-block");
    assert_ink(&original, (400, 70), "original machine");

    let second = Machine::new(&tmp, "machine-b");
    // Same family name with other outlines: using it instead of the Project font shows up at once.
    second.install_host_font(&font_fixture("zonda-fixture-block-alt.ttf"));
    let copied_dir = tmp.path().join("elsewhere").join("copied");
    copy_dir(&original_dir, &copied_dir);
    fs::remove_dir_all(copied_dir.join(EXPORTS_DIR_NAME)).expect("drop copied renders");
    fs::remove_dir_all(&original_dir).expect("remove original project");
    fs::remove_file(&source).expect("remove source font");

    assert_same_across_processes(
        &second.render(&copied_dir, "comp-block"),
        &original,
        "a copied Project must render the same on another machine",
    );
}

#[test]
fn adversarial_host_fonts_and_unrelated_imports_never_change_rendering() {
    let tmp = TempDir::new().expect("tempdir");
    let machine = Machine::new(&tmp, "machine");
    machine.install_host_font(&font_fixture("zonda-fixture-block.ttf"));
    let dir = tmp.path().join("project");
    machine.new_project(&dir);
    add_text_composition(&dir, "comp-sans", "Rag 1l", "Liberation Sans");
    add_text_composition(&dir, "comp-host", "Rag 1l", BLOCK_FAMILY);
    add_text_composition(&dir, "comp-unknown", "Rag 1l", "Zonda No Such Family");

    let sans = machine.render(&dir, "comp-sans");
    assert_same_across_processes(
        &machine.render(&dir, "comp-host"),
        &sans,
        "a family installed only on the host must fall back to Liberation Sans",
    );

    // Importing one font must not change text that asks for something else.
    machine.import(&dir, &font_fixture("zonda-fixture-slab.otf"), "font-slab");
    for composition in ["comp-sans", "comp-host", "comp-unknown"] {
        assert_same_across_processes(
            &machine.render(&dir, composition),
            &sans,
            &format!("`{composition}` after importing an unrelated font"),
        );
    }
}

#[test]
fn adversarial_rejected_font_import_changes_neither_project_nor_assets() {
    let tmp = TempDir::new().expect("tempdir");
    let machine = Machine::new(&tmp, "machine");
    let dir = tmp.path().join("project");
    machine.new_project(&dir);
    // Anchor: a valid font imports, so the rejections below are meaningful.
    machine.import(&dir, &font_fixture("zonda-fixture-block.ttf"), "font-block");

    let valid = fs::read(font_fixture("zonda-fixture-block.ttf")).expect("font bytes");
    let json_before = fs::read(dir.join("zonda.json")).expect("zonda.json");
    let assets_before = asset_files(&dir);
    for (name, bytes) in [
        ("truncated.ttf", valid[..valid.len() / 2].to_vec()),
        ("text.otf", b"not a font".to_vec()),
        ("empty.ttf", Vec::new()),
    ] {
        let source = tmp.path().join(name);
        fs::write(&source, bytes).expect("write bad font");
        let output = machine.run(&[
            "import",
            path_str(&source),
            "--project",
            path_str(&dir),
            "--id",
            "font-bad",
        ]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "importing {name} must fail");
        assert!(!stderr.contains("panicked"), "importing {name} panicked: {stderr}");
        assert_eq!(
            fs::read(dir.join("zonda.json")).expect("zonda.json"),
            json_before,
            "importing {name} must not change the Project"
        );
        assert_eq!(asset_files(&dir), assets_before, "importing {name}");
    }
}

fn add_caption_composition(dir: &Path, font_family: &str) {
    let (canonical_dir, mut project) = load_project_dir(dir).expect("load project");
    let second = Ticks::from_seconds(1).expect("1s");
    let transcript = save_transcript_asset(
        &canonical_dir,
        &TranscriptDocument {
            schema_version: 1,
            id: "tx-1".to_string(),
            source_media_id: None,
            language: "en".to_string(),
            words: vec![TranscriptWord {
                index: 0,
                text: "iiii".to_string(),
                start: Ticks::ZERO,
                end: second,
                confidence_bps: None,
            }],
        },
        None,
    )
    .expect("save transcript");
    project
        .transcripts
        .insert(transcript.id.clone(), transcript.clone());
    project.compositions.insert(
        "comp-captions".to_string(),
        Composition {
            id: "comp-captions".to_string(),
            name: "Captions".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 320,
                    height: 160,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: second,
                    tracks: vec![Track {
                        id: "track-captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips: vec![Clip {
                            id: "cap-0".to_string(),
                            name: "iiii".to_string(),
                            media_id: transcript.id,
                            timeline_in: Ticks::ZERO,
                            duration: second,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 160.0,
                                y: 80.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    let white = ColorRgba::from_u8(255, 255, 255, 255);
    let style = CaptionStyle {
        mode: CaptionAnimationMode::WordHighlight,
        font_family: font_family.to_string(),
        font_size: Some(50.0),
        font_weight: 400,
        active_font_weight: 400,
        alignment: TextAlignment::Center,
        max_width: None,
        max_words_per_line: 3,
        max_gap_ticks: None,
        base_color: white,
        active_color: white,
        spoken_color: white,
        scale_curve: CaptionScaleCurve {
            base_scale: 1.0,
            peak_scale: 1.0,
            settle_scale: 1.0,
            peak_at: 0.5,
            easing: CaptionEasing::EaseOutCubic,
        },
        background_pill: None,
        outline: None,
        shadow: None,
    };
    let track_style = CaptionTrackStyle {
        track_style: Some(AppliedCaptionStyleRef {
            preset_id: None,
            plugin_id: None,
            style,
        }),
        clip_styles: BTreeMap::new(),
    };
    let ext = AppliedCaptionStylesExt {
        tracks: BTreeMap::from([(
            "comp-captions".to_string(),
            BTreeMap::from([("track-captions".to_string(), track_style)]),
        )]),
        ..AppliedCaptionStylesExt::default()
    };
    write_caption_styles_ext(&mut project, &ext).expect("write caption styles");
    save_project_dir(&canonical_dir, &project).expect("save project");
}

#[test]
fn styled_captions_use_the_project_font_in_frames_and_mp4_export() {
    let tmp = TempDir::new().expect("tempdir");
    let machine = Machine::new(&tmp, "machine");
    let dir = tmp.path().join("project");
    machine.new_project(&dir);
    machine.import(&dir, &font_fixture("zonda-fixture-block.ttf"), "font-block");
    add_caption_composition(&dir, BLOCK_FAMILY);

    assert_ink(
        &machine.render(&dir, "comp-captions"),
        (200, 35),
        "caption frame",
    );

    machine.run_ok(&[
        "export",
        "--mp4",
        "--project",
        path_str(&dir),
        "--composition",
        "comp-captions",
        "--out",
        "captions.mp4",
    ]);
    let frame = decode_frame_at(
        &dir.join(EXPORTS_DIR_NAME).join("captions.mp4"),
        Ticks::from_millis(500).expect("500ms"),
    )
    .expect("decode exported MP4");
    let decoded = RgbaImageBuffer::new(
        frame.width,
        frame.height,
        frame.to_rgba8().expect("convert decoded frame"),
    )
    .expect("decoded frame buffer");
    assert_ink(&decoded, (200, 35), "caption in exported MP4");
}
