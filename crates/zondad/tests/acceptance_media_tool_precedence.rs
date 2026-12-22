//! Ticket #182: without a `tool_id`, `matte_segment`, `audio_synth`, `inpaint_edit` and `video_gen`
//! all pick the same way: a project-local tool before a global one before a built-in one, then the
//! lexicographically smallest id.
//!
//! The tools fail as soon as they run. These tests only look at which tool the daemon picked.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    BUILTIN_VIDEO_GEN_STARTER_TOOL_ID, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend,
    MediaToolKind, MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION,
    PLUGINS_DIR_NAME, SubprocessBackendConfig,
};
use zonda_proto::{
    AudioSynthRequest, InpaintApplyMode, InpaintEditRequest, InpaintMask, MatteApplyMode,
    NormalizedMaskRect, VideoGenRequest,
};
use zondad::{
    DaemonClient, DaemonConfig, InpaintMediaJobRequest, MatteSegmentJobStartRequest, RunningDaemon,
    VideoGenStartRequest, start_daemon,
};

const KINDS: [MediaToolKind; 4] = [
    MediaToolKind::MatteSegment,
    MediaToolKind::AudioSynth,
    MediaToolKind::InpaintEdit,
    MediaToolKind::VideoGen,
];

/// Where a test installs a tool.
#[derive(Debug, Clone, Copy)]
enum Source {
    Global,
    Project,
}

fn failing_binary() -> String {
    ["/bin/false", "/usr/bin/false"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .expect("a `false` program")
        .to_string()
}

fn manifest(kind: MediaToolKind, id: &str) -> MediaToolManifest {
    let output_extension = match kind {
        MediaToolKind::AudioSynth => "wav",
        MediaToolKind::VideoGen => "mp4",
        _ => "png",
    };
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: format!("Tool {id}"),
        version: "1.0.0".to_string(),
        description: None,
        kind,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 30_000,
        max_output_bytes: 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: failing_binary(),
            args_template: vec!["{output_path}".to_string()],
            env: BTreeMap::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024,
            output_extension: Some(output_extension.to_string()),
        })),
    }
}

/// Stops the daemon when a test panics before it can shut it down itself.
struct StopOnDrop(tokio::sync::watch::Sender<bool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

struct Harness {
    _stop: StopOnDrop,
    tmp: TempDir,
    daemon: RunningDaemon,
    client: DaemonClient,
    next: usize,
}

impl Harness {
    async fn start() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let daemon = start_daemon(DaemonConfig {
            bind_addr: "127.0.0.1:0".parse().expect("loopback"),
            runtime_dir: tmp.path().join("rt"),
            config_dir: Some(tmp.path().join("cfg")),
            projects_dir: Some(tmp.path().join("projects")),
        })
        .await
        .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        Self {
            _stop: StopOnDrop(daemon.shutdown_handle()),
            tmp,
            daemon,
            client,
            next: 0,
        }
    }

    /// Installs `tools` for a new Project with its own config folder, runs `kind` once and returns
    /// the id of the tool the daemon started.
    async fn started_tool(
        &mut self,
        kind: MediaToolKind,
        tools: &[(Source, &str)],
        explicit: Option<&str>,
    ) -> String {
        self.next += 1;
        let root = self.tmp.path().join(format!("case-{}", self.next));
        let config_dir = root.join("cfg");
        let project_dir = new_project(&root);
        for (index, (source, id)) in tools.iter().enumerate() {
            let base = match source {
                Source::Global => &config_dir,
                Source::Project => &project_dir,
            };
            // Folder names in the opposite order of `tools`, so discovery order cannot help.
            let folder = base
                .join(PLUGINS_DIR_NAME)
                .join(format!("pack-{}", tools.len() - index));
            fs::create_dir_all(&folder).expect("mkdir plugin");
            let rendered = serde_json::to_vec_pretty(&manifest(kind, id)).expect("manifest");
            fs::write(folder.join(MEDIA_TOOL_MANIFEST_FILE_NAME), rendered).expect("tool.json");
        }
        let plugins = self
            .client
            .reload_plugins(Some(&project_dir), Some(&config_dir))
            .await
            .expect("reload plugins");
        assert!(plugins.warnings.is_empty(), "{:?}", plugins.warnings);

        self.run(kind, &project_dir, &config_dir, explicit).await;
        let jobs = self
            .client
            .list_media_jobs(&project_dir)
            .await
            .expect("list jobs")
            .jobs;
        assert_eq!(jobs.len(), 1, "{kind:?}: {jobs:?}");
        assert_eq!(jobs[0].tool_kind, kind);
        jobs[0].tool_id.clone()
    }

    async fn run(
        &self,
        kind: MediaToolKind,
        project_dir: &Path,
        config_dir: &Path,
        explicit: Option<&str>,
    ) {
        let project = project_dir.to_string_lossy().into_owned();
        let config = Some(config_dir.to_string_lossy().into_owned());
        let tool_id = explicit.map(ToOwned::to_owned);
        match kind {
            MediaToolKind::MatteSegment => {
                self.client
                    .start_matte_segment_job(&MatteSegmentJobStartRequest {
                        project_dir: project,
                        asset_id: Some("photo".to_string()),
                        composition_id: None,
                        page_id: None,
                        layer_id: None,
                        tool_id,
                        foreground_hint: None,
                        apply_mode: MatteApplyMode::ImportOnly,
                        config_dir: config,
                    })
                    .await
                    .expect("start matte_segment");
            }
            MediaToolKind::AudioSynth => {
                // Answers only once the tool is done, and the tool fails.
                let request = AudioSynthRequest {
                    text: Some("Hello".to_string()),
                    copy_doc_path: None,
                    language: "en".to_string(),
                    tool_id,
                    voice_id: None,
                    speed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                };
                self.client
                    .audio_synth(project_dir, &request, Some(config_dir))
                    .await
                    .expect_err("the tool fails");
            }
            MediaToolKind::InpaintEdit => {
                self.client
                    .start_inpaint_job(&InpaintMediaJobRequest {
                        project_dir: project,
                        request: InpaintEditRequest {
                            asset_id: Some("photo".to_string()),
                            composition_id: None,
                            page_id: None,
                            layer_id: None,
                            tool_id,
                            mask: InpaintMask::NormalizedRects {
                                rects: vec![NormalizedMaskRect {
                                    x: 0.25,
                                    y: 0.25,
                                    width: 0.5,
                                    height: 0.5,
                                }],
                            },
                            prompt: None,
                            seed: None,
                            apply_mode: InpaintApplyMode::ImportOnly,
                        },
                        config_dir: config,
                    })
                    .await
                    .expect("start inpaint_edit");
            }
            MediaToolKind::VideoGen => {
                self.client
                    .start_video_gen(&VideoGenStartRequest {
                        project_dir: project,
                        request: VideoGenRequest {
                            tool_id,
                            prompt: "a slow pan".to_string(),
                            reference_image_asset_id: None,
                            end_frame_asset_id: None,
                            aspect_ratio: None,
                            duration_secs: None,
                            seed: None,
                            deliverable_id: None,
                            track_id: None,
                            timeline_start_ticks: None,
                        },
                        config_dir: config,
                    })
                    .await
                    .expect("start video_gen");
            }
            other => panic!("not an auto-selected kind: {other:?}"),
        }
    }

    async fn stop(self) {
        self.daemon.shutdown().await.expect("shutdown");
    }
}

/// A Project with one image, `photo`.
fn new_project(root: &Path) -> PathBuf {
    let (dir, mut project) =
        init_project_in_dir(&root.join("proj"), "Tools", "2026-12-22T10:00:00Z").expect("init");
    let photo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/a2_sample_quad.png")
        .canonicalize()
        .expect("fixture");
    let media =
        smart_media_import(&dir, &photo, "photo", ImportOptions::default()).expect("import photo");
    project.media.insert(media.id.clone(), media);
    save_project_dir(&dir, &project).expect("save");
    dir
}

#[tokio::test]
async fn a_project_tool_wins_over_a_global_tool_with_a_smaller_id() {
    let mut harness = Harness::start().await;
    for kind in KINDS {
        let picked = harness
            .started_tool(
                kind,
                &[(Source::Global, "a.global"), (Source::Project, "z.project")],
                None,
            )
            .await;
        assert_eq!(picked, "z.project", "{kind:?}");
    }
    harness.stop().await;
}

#[tokio::test]
async fn a_global_tool_wins_over_the_built_in_video_tool_with_a_smaller_id() {
    let mut harness = Harness::start().await;
    let id = "zz.global";
    assert!(BUILTIN_VIDEO_GEN_STARTER_TOOL_ID < id);
    let picked = harness
        .started_tool(MediaToolKind::VideoGen, &[(Source::Global, id)], None)
        .await;
    assert_eq!(picked, id);
    harness.stop().await;
}

#[tokio::test]
async fn the_smallest_id_wins_between_tools_from_the_same_source() {
    let mut harness = Harness::start().await;
    for kind in KINDS {
        for source in [Source::Global, Source::Project] {
            // Compared as text: `tie.10` comes before `tie.9`.
            let picked = harness
                .started_tool(
                    kind,
                    &[(source, "tie.9"), (source, "tie.10"), (source, "tie.11")],
                    None,
                )
                .await;
            assert_eq!(picked, "tie.10", "{kind:?} from {source:?}");
        }

        // The same with a smaller id in a lower source.
        let picked = harness
            .started_tool(
                kind,
                &[
                    (Source::Project, "p.second"),
                    (Source::Global, "a.global"),
                    (Source::Project, "p.first"),
                ],
                None,
            )
            .await;
        assert_eq!(picked, "p.first", "{kind:?}");
    }
    harness.stop().await;
}

#[tokio::test]
async fn a_project_tool_that_replaces_a_global_one_counts_as_a_project_tool() {
    let mut harness = Harness::start().await;
    for kind in KINDS {
        let picked = harness
            .started_tool(
                kind,
                &[
                    (Source::Global, "a.global"),
                    (Source::Global, "m.shared"),
                    (Source::Project, "m.shared"),
                ],
                None,
            )
            .await;
        assert_eq!(picked, "m.shared", "{kind:?}");
    }
    harness.stop().await;
}

#[tokio::test]
async fn video_tools_follow_the_same_order_when_a_project_replaces_the_built_in_one() {
    let mut harness = Harness::start().await;
    let picked = harness
        .started_tool(
            MediaToolKind::VideoGen,
            &[
                (Source::Project, "zz.project"),
                (Source::Project, BUILTIN_VIDEO_GEN_STARTER_TOOL_ID),
            ],
            None,
        )
        .await;
    assert_eq!(picked, BUILTIN_VIDEO_GEN_STARTER_TOOL_ID);
    harness.stop().await;
}

#[tokio::test]
async fn an_explicit_tool_id_wins_over_every_preferred_tool() {
    let mut harness = Harness::start().await;
    for kind in KINDS {
        let picked = harness
            .started_tool(
                kind,
                &[
                    (Source::Project, "a.project"),
                    (Source::Global, "b.global"),
                    (Source::Global, "z.global"),
                ],
                Some("z.global"),
            )
            .await;
        assert_eq!(picked, "z.global", "{kind:?}");
    }
    harness.stop().await;
}
