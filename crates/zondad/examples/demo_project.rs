//! Authors the content of the "Zonda Showcase" demo Project.
//!
//! `scripts/demo-project.sh` creates an empty Project with `zonda project new`, generates the
//! media, and then runs this example to fill the Project in. Everything goes through the running
//! (or auto-spawned) `zondad` exactly as the editor would do it: Smart Media Import, Brand Kit and
//! Platform Preset application, Transactions, and Time Travel Snapshots. Nothing writes
//! `zonda.json` by hand, so the revision counter, undo history, and validation are real.
//!
//! The one direct file write is the transcript JSON under `assets/transcripts/`, written with
//! `zonda_doc::save_transcript_asset` and registered with the same caption Transaction builder the
//! Whisper Media Tool path uses. No Whisper binary runs: the words are authored here.
//!
//! Run through the script rather than by hand:
//!
//! ```text
//! scripts/demo-project.sh --help
//! ```

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable,
    ExportFormat, Layer, LayerKind, LayerProperty, MediaKind, Page, SmartMedia,
    TRANSCRIPT_SCHEMA_VERSION, TextAlignment, TextStyle, Timeline, Track, TrackKind,
    TranscriptDocument, TranscriptWord, Transform2D, VariableId, save_transcript_asset,
};
use zonda_plugin::{
    BUILTIN_BRAND_KIT_STUDIO_ID, CAPTION_STYLE_WORD_HIGHLIGHT_ID, CaptionLayoutOptions,
    PRESET_ID_1_1, PRESET_ID_4_5, PRESET_ID_9_16, build_transcript_caption_transaction,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};
use zondad::{
    ApplyCaptionStyleRequest, DaemonClient, DaemonError, ImportMediaRequest, resolve_config_dir,
    resolve_runtime_dir,
};

type AnyError = Box<dyn Error + Send + Sync>;

const FONT: &str = "Liberation Sans";
const LANGUAGE: &str = "en";

const CAROUSEL_COMP: &str = "comp-carousel";
const CAROUSEL_DELIV: &str = "deliv-carousel";
const REEL_COMP: &str = "comp-reel";
const REEL_DELIV: &str = "deliv-reel";
const POSTER_COMP: &str = "comp-poster";
const POSTER_DELIV: &str = "deliv-poster";

const VIDEO_TRACK: &str = "track-video";
const OVERLAY_TRACK: &str = "track-overlay";
const CAPTION_TRACK: &str = "track-captions";
const TRANSCRIPT_ID: &str = "transcript-reel-en";

/// Voiceover script, one inner slice per phrase.
///
/// The words sit on a 400 ms grid starting at 400 ms (300 ms spoken, 100 ms gap), with one empty
/// grid slot between phrases. `scripts/demo-project.sh` generates the voiceover tone pulses on
/// the same grid, so the audio waveform lines up with the caption clips. Keep the two in step.
const VOICEOVER_PHRASES: &[&[&str]] = &[
    &["Design", "once,", "ship", "every", "format."],
    &["Carousels,", "reels,", "and", "posters."],
    &["Cut", "video", "by", "editing", "text."],
    &["All", "on", "your", "machine."],
];
const WORD_SLOT_MS: i64 = 400;
const WORD_SPOKEN_MS: i64 = 300;
/// Footage length the word grid was laid out for; shorter footage compresses the grid to fit.
const REFERENCE_FOOTAGE_MS: i64 = 9_000;

const REEL_CAPTION_MD: &str = "\
# Reel caption

Design once, ship every format.

One Project, three Deliverables: a 4:5 carousel, a 9:16 reel and a 1:1 poster, all cut from the \
same Smart Media and styled by the same Brand Kit. Nothing leaves your machine, and every edit is \
a Transaction you can undo.

## Call to action

Open the showcase Project, press play, then click a word in the Transcript tab and cut it. Link \
in bio.

#localfirst #creativetools #videoediting #madewithzonda
";

const REEL_SCRIPT_MD: &str = "\
# Voiceover script

Design once, ship every format.

Carousels, reels, and posters.

Cut video by editing text.

All on your machine.

---

Notes: four phrases, about two seconds each. The pauses between phrases are deliberate, so the \
Transcript tab has silences to remove.
";

const CAROUSEL_CAPTION_MD: &str = "\
# Carousel caption

One Project. Every format.

Slide 1 sets the promise, slide 2 shows how it works in three steps, and slide 3 asks for the \
save. The headline colors are bound to Brand Kit Variables, so applying another Brand Kit \
restyles all three slides at once.

- Import once: Smart Media never touches your source files.
- Compose: Pages, Layers and Timelines share one Project.
- Export: PNG, PDF and H.264 MP4 from the same document.

## Call to action

Save this carousel for your next launch, and share it with the person who still exports every \
size by hand.

#localfirst #carousel #designsystem #brandkit #madewithzonda
";

const POSTER_POST_MD: &str = "\
# Poster post

Zonda Showcase: a local-first creative studio in one Project folder.

A carousel, a reel and a poster, built from the same media and the same Brand Kit. Open it, \
change it, undo it.

#localfirst #madewithzonda
";

/// Fills an empty Zonda Project with the "Zonda Showcase" demo content through `zondad`.
#[derive(Debug, Parser)]
#[command(name = "demo_project")]
struct Args {
    /// Runtime discovery directory (same resolution as the `zonda` CLI).
    #[arg(long, env = "ZONDA_RUNTIME_DIR")]
    runtime_dir: Option<PathBuf>,

    /// Config directory (same resolution as the `zonda` CLI).
    #[arg(long, env = "ZONDA_CONFIG_DIR")]
    config_dir: Option<PathBuf>,

    /// Projects root, passed on to `zondad` only if this example has to start it.
    #[arg(long, env = "ZONDA_PROJECTS_DIR")]
    projects_dir: Option<PathBuf>,

    /// Only check that the zondad already running knows every route this example calls, then
    /// exit (status 3 when a route is missing). Creates and changes nothing.
    #[arg(long)]
    check_daemon: bool,

    /// Empty Project folder created by `zonda project new`.
    #[arg(long, required_unless_present = "check_daemon")]
    project: Option<PathBuf>,

    /// Vertical H.264 + AAC video used for the reel's video and voiceover tracks.
    #[arg(long, required_unless_present = "check_daemon")]
    video: Option<PathBuf>,

    /// Audio-only file for the reel's music track (the track is left out when absent).
    #[arg(long)]
    music: Option<PathBuf>,

    /// Carousel cover background (4:5).
    #[arg(long)]
    hero: Option<PathBuf>,

    /// Carousel inner-slide background (4:5).
    #[arg(long)]
    pattern: Option<PathBuf>,

    /// Poster background (1:1).
    #[arg(long)]
    poster: Option<PathBuf>,

    /// Brand mark with an alpha channel.
    #[arg(long)]
    mark: Option<PathBuf>,

    /// Translucent bar with an alpha channel, placed behind the reel's captions.
    #[arg(long)]
    backdrop: Option<PathBuf>,

    /// Still image used for every image role that was not given its own file.
    #[arg(long)]
    still: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    if args.check_daemon {
        return match check_daemon(&args).await {
            Ok(missing) if missing.is_empty() => ExitCode::SUCCESS,
            Ok(missing) => {
                eprintln!("zondad does not know: {}", missing.join(", "));
                ExitCode::from(3)
            }
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        };
    }
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            if let Some(DaemonError::HttpStatus { status, .. }) = err.downcast_ref::<DaemonError>()
            {
                eprintln!(
                    "zondad answered HTTP {status}. If that daemon was started from an older \
                     build it may not know this request."
                );
            }
            ExitCode::FAILURE
        }
    }
}

/// Resolves `(runtime_dir, config_dir)` the way the `zonda` CLI does.
fn resolve_dirs(args: &Args) -> Result<(PathBuf, PathBuf), AnyError> {
    let config_dir = absolutize(resolve_config_dir(args.config_dir.clone())?)?;
    let runtime_dir = absolutize(resolve_runtime_dir(
        args.runtime_dir.clone(),
        Some(config_dir.clone()),
    )?)?;
    Ok((runtime_dir, config_dir))
}

/// Returns the routes the running `zondad` answers with a bare 404, which is how a daemon built
/// before a route existed responds (`DAEMON_PROTOCOL_VERSION` has not changed since the first
/// daemon, so the health probe cannot tell builds apart).
///
/// Every probe targets a Project directory that does not exist, so a daemon that knows the route
/// rejects the request with an error message and nothing is created or changed. This checks
/// routes only, not which `zonda-proto` Commands the daemon accepts inside a Transaction.
async fn check_daemon(args: &Args) -> Result<Vec<&'static str>, AnyError> {
    let (runtime_dir, config_dir) = resolve_dirs(args)?;
    let client = DaemonClient::connect_existing(&runtime_dir).await?;
    let nowhere = PathBuf::from("/nonexistent/zonda-demo-project-route-probe");
    let nowhere_str = nowhere.to_string_lossy().into_owned();
    let probe_tx = Transaction::single(
        "Route probe",
        Command::SetProjectExt {
            namespace: "zonda.demo_project.route_probe".to_string(),
            value: None,
        },
    )?;

    let mut missing = Vec::new();
    let mut record = |route: &'static str, error: Option<DaemonError>| {
        if let Some(DaemonError::HttpStatus {
            status: 404,
            message,
        }) = error
            && message.is_empty()
        {
            missing.push(route);
        }
    };
    record(
        "/v1/projects/open",
        client.open_project(&nowhere, Some(&config_dir)).await.err(),
    );
    record(
        "/v1/projects/snapshot",
        client.snapshot(&nowhere).await.err(),
    );
    record(
        "/v1/projects/tx",
        client.dispatch_tx(&nowhere, probe_tx).await.err(),
    );
    record("/v1/projects/undo", client.undo(&nowhere).await.err());
    record(
        "/v1/projects/media/import",
        client
            .import_media(&ImportMediaRequest {
                project_dir: nowhere_str.clone(),
                source_path: nowhere_str.clone(),
                media_id: None,
                asset_file_name: None,
                is_ai_generated: false,
            })
            .await
            .err(),
    );
    record(
        "/v1/projects/snapshots/create",
        client
            .create_time_travel_snapshot(&nowhere, "Route probe")
            .await
            .err(),
    );
    record(
        "/v1/plugins/brand-kits/apply",
        client
            .apply_brand_kit(&nowhere, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
            .await
            .err(),
    );
    record(
        "/v1/plugins/presets/apply",
        client
            .apply_platform_preset(&nowhere, REEL_COMP, PRESET_ID_9_16, Some(&config_dir))
            .await
            .err(),
    );
    record(
        "/v1/plugins/caption-styles/apply",
        client
            .apply_caption_style(&ApplyCaptionStyleRequest {
                project_dir: nowhere_str,
                composition_id: REEL_COMP.to_string(),
                track_id: CAPTION_TRACK.to_string(),
                preset_id: CAPTION_STYLE_WORD_HIGHLIGHT_ID.to_string(),
                clip_ids: None,
                config_dir: Some(config_dir.to_string_lossy().into_owned()),
            })
            .await
            .err(),
    );
    Ok(missing)
}

async fn run(args: Args) -> Result<(), AnyError> {
    let (runtime_dir, config_dir) = resolve_dirs(&args)?;
    let project_arg = args.project.clone().ok_or("--project is required")?;
    let video_arg = args.video.clone().ok_or("--video is required")?;
    let projects_dir = match args.projects_dir.clone() {
        Some(dir) => Some(absolutize(dir)?),
        None => None,
    };

    let client =
        DaemonClient::connect_or_spawn(&runtime_dir, Some(&config_dir), projects_dir.as_deref())
            .await?;
    let opened = client
        .open_project(&absolutize(project_arg)?, Some(&config_dir))
        .await?;
    if !opened.project.deliverables.is_empty()
        || !opened.project.compositions.is_empty()
        || !opened.project.media.is_empty()
    {
        return Err(format!(
            "project at {} already has content; this example only fills an empty Project",
            opened.project_dir
        )
        .into());
    }

    let author = Author {
        client,
        dir: PathBuf::from(opened.project_dir),
        config_dir,
    };

    author.note("Applying Brand Kit");
    author
        .client
        .apply_brand_kit(
            &author.dir,
            BUILTIN_BRAND_KIT_STUDIO_ID,
            Some(&author.config_dir),
        )
        .await?;

    author.note("Importing Smart Media");
    let media = author.import_all(&args, &video_arg).await?;

    author.note("Building the carousel");
    author.build_carousel(&media).await?;
    author.snapshot("Carousel first draft").await?;

    author.note("Building the reel");
    author.build_reel(&media).await?;
    author.snapshot("Reel rough cut with captions").await?;

    author.note("Building the poster");
    author.build_poster(&media).await?;
    author.snapshot("Showcase ready").await?;

    author.leave_redo_entry().await?;

    let end = author.client.snapshot(&author.dir).await?;
    author.note(&format!(
        "Done: revision {}, {} Deliverables, {} Smart Media assets, can_undo={}, can_redo={}",
        end.revision,
        end.project.deliverables.len(),
        end.project.media.len(),
        end.can_undo,
        end.can_redo
    ));
    println!("{}", author.dir.display());
    Ok(())
}

fn absolutize(path: PathBuf) -> Result<PathBuf, AnyError> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// An imported still image and the pixel size its layer scale is computed from.
#[derive(Debug, Clone)]
struct Still {
    id: String,
    width: u32,
    height: u32,
}

struct ImportedMedia {
    video: SmartMedia,
    music: Option<SmartMedia>,
    hero: Still,
    pattern: Still,
    poster: Still,
    mark: Still,
    backdrop: Still,
}

struct Author {
    client: DaemonClient,
    dir: PathBuf,
    config_dir: PathBuf,
}

impl Author {
    fn note(&self, message: &str) {
        eprintln!("  {message}");
    }

    async fn tx(&self, label: &str, commands: Vec<Command>) -> Result<(), AnyError> {
        let tx = Transaction::new(label, commands)?;
        self.client.dispatch_tx(&self.dir, tx).await?;
        Ok(())
    }

    async fn snapshot(&self, label: &str) -> Result<(), AnyError> {
        self.client
            .create_time_travel_snapshot(&self.dir, label)
            .await?;
        self.note(&format!("Time Travel Snapshot: {label}"));
        Ok(())
    }

    async fn import(&self, source: &Path, id: &str) -> Result<SmartMedia, AnyError> {
        let source = absolutize(source.to_path_buf())?;
        let extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .ok_or_else(|| format!("{} has no file extension", source.display()))?;
        let file_stem = id.strip_prefix("media-").unwrap_or(id);
        let req = ImportMediaRequest {
            project_dir: self.dir.to_string_lossy().into_owned(),
            source_path: source.to_string_lossy().into_owned(),
            media_id: Some(id.to_string()),
            asset_file_name: Some(format!("{file_stem}.{extension}")),
            is_ai_generated: false,
        };
        Ok(self.client.import_media(&req).await?.media)
    }

    async fn import_all(&self, args: &Args, video: &Path) -> Result<ImportedMedia, AnyError> {
        let video_path = video;
        let video = self.import(video_path, "media-reel-footage").await?;
        if !matches!(video.kind, MediaKind::Video) {
            return Err(format!("{} is not a video", video_path.display()).into());
        }
        let music = match &args.music {
            Some(path) => Some(self.import(path, "media-music-bed").await?),
            None => None,
        };

        let roles = [
            (&args.hero, "media-hero-gradient"),
            (&args.pattern, "media-pattern-grid"),
            (&args.poster, "media-poster-sunset"),
            (&args.mark, "media-brand-mark"),
            (&args.backdrop, "media-caption-backdrop"),
        ];
        let shared = if roles.iter().any(|(path, _)| path.is_none()) {
            let path = args
                .still
                .as_ref()
                .ok_or("pass --still when an image role has no file of its own")?;
            Some(still_of(&self.import(path, "media-sample-still").await?))
        } else {
            None
        };

        let mut stills = Vec::with_capacity(roles.len());
        for (path, id) in roles {
            let still = match (path, &shared) {
                (Some(path), _) => still_of(&self.import(path, id).await?),
                (None, Some(shared)) => shared.clone(),
                (None, None) => return Err("missing still image".into()),
            };
            stills.push(still);
        }
        let mut stills = stills.into_iter();
        let mut next = || stills.next().ok_or("missing still image");
        Ok(ImportedMedia {
            video,
            music,
            hero: next()?,
            pattern: next()?,
            poster: next()?,
            mark: next()?,
            backdrop: next()?,
        })
    }

    async fn build_carousel(&self, media: &ImportedMedia) -> Result<(), AnyError> {
        let (w, h) = (1080, 1350);
        let cover = Page {
            id: "slide-cover".to_string(),
            name: "Cover".to_string(),
            width: w,
            height: h,
            background: brand_background(),
            layers: vec![
                cover_layer(
                    "layer-cover-background",
                    "Cover Background",
                    &media.hero,
                    w,
                    h,
                ),
                image_layer(
                    "layer-cover-mark",
                    "Brand Mark",
                    &media.mark,
                    540.0,
                    330.0,
                    240.0,
                ),
                text_layer(TextSpec {
                    id: "layer-cover-headline",
                    name: "Headline",
                    text: "One Project. Every format.",
                    x: 540.0,
                    y: 700.0,
                    size: 108.0,
                    weight: 700,
                    max_width: 900.0,
                }),
                text_layer(TextSpec {
                    id: "layer-cover-headline-alt",
                    name: "Headline (alternate)",
                    text: "Make it once. Ship it everywhere.",
                    x: 540.0,
                    y: 700.0,
                    size: 100.0,
                    weight: 700,
                    max_width: 900.0,
                }),
                text_layer(TextSpec {
                    id: "layer-cover-subhead",
                    name: "Subhead",
                    text: "Carousels, reels and posters from a single local workspace.",
                    x: 540.0,
                    y: 960.0,
                    size: 46.0,
                    weight: 400,
                    max_width: 800.0,
                }),
                text_layer(TextSpec {
                    id: "layer-cover-swipe",
                    name: "Swipe Cue",
                    text: "Swipe to see how it works",
                    x: 540.0,
                    y: 1200.0,
                    size: 36.0,
                    weight: 700,
                    max_width: 800.0,
                }),
            ],
        };
        self.tx(
            "Create Launch Carousel",
            vec![
                Command::CreateComposition {
                    composition: Composition {
                        id: CAROUSEL_COMP.to_string(),
                        name: "Launch Carousel 4:5".to_string(),
                        body: CompositionKind::Static { pages: vec![cover] },
                    },
                },
                Command::CreateDeliverable {
                    deliverable: Deliverable {
                        id: CAROUSEL_DELIV.to_string(),
                        name: "Launch Carousel".to_string(),
                        composition_id: CAROUSEL_COMP.to_string(),
                        format: ExportFormat::Png,
                        width: w,
                        height: h,
                        copy_docs: Vec::new(),
                    },
                },
            ],
        )
        .await?;

        let steps = [
            (
                "layer-steps-one",
                "Step 1",
                "1. Import once. Smart Media never touches your source files.",
                500.0,
            ),
            (
                "layer-steps-two",
                "Step 2",
                "2. Compose. Pages, Layers and Timelines share one Project.",
                740.0,
            ),
            (
                "layer-steps-three",
                "Step 3",
                "3. Export. PNG, PDF and H.264 MP4 from the same document.",
                980.0,
            ),
        ];
        let mut step_layers = vec![
            cover_layer(
                "layer-steps-background",
                "Grid Background",
                &media.pattern,
                w,
                h,
            ),
            text_layer(TextSpec {
                id: "layer-steps-heading",
                name: "Heading",
                text: "How it works",
                x: 540.0,
                y: 240.0,
                size: 92.0,
                weight: 700,
                max_width: 900.0,
            }),
        ];
        for (id, name, text, y) in steps {
            step_layers.push(text_layer(TextSpec {
                id,
                name,
                text,
                x: 540.0,
                y,
                size: 46.0,
                weight: 400,
                max_width: 820.0,
            }));
        }
        step_layers.push(text_layer(TextSpec {
            id: "layer-steps-draft-note",
            name: "Draft Note",
            text: "Draft: swap step 2 for a screenshot of the Timeline.",
            x: 540.0,
            y: 1140.0,
            size: 30.0,
            weight: 400,
            max_width: 820.0,
        }));
        step_layers.push(image_layer(
            "layer-steps-mark",
            "Brand Mark",
            &media.mark,
            540.0,
            1230.0,
            96.0,
        ));
        self.tx(
            "Add slide: How it works",
            vec![Command::AddPage {
                composition_id: CAROUSEL_COMP.to_string(),
                page: Page {
                    id: "slide-steps".to_string(),
                    name: "How it works".to_string(),
                    width: w,
                    height: h,
                    background: brand_surface(),
                    layers: step_layers,
                },
                index: None,
            }],
        )
        .await?;

        self.tx(
            "Add slide: Call to action",
            vec![Command::AddPage {
                composition_id: CAROUSEL_COMP.to_string(),
                page: Page {
                    id: "slide-cta".to_string(),
                    name: "Call to action".to_string(),
                    width: w,
                    height: h,
                    background: brand_background(),
                    layers: vec![
                        cover_layer("layer-cta-background", "CTA Background", &media.hero, w, h),
                        text_layer(TextSpec {
                            id: "layer-cta-headline",
                            name: "Headline",
                            text: "Open it. Change it. Undo it.",
                            x: 540.0,
                            y: 470.0,
                            size: 96.0,
                            weight: 700,
                            max_width: 900.0,
                        }),
                        text_layer(TextSpec {
                            id: "layer-cta-body",
                            name: "Body",
                            text: "Every edit is a Transaction, so undo and Time Travel \
                                   Snapshots are always one click away.",
                            x: 540.0,
                            y: 800.0,
                            size: 44.0,
                            weight: 400,
                            max_width: 800.0,
                        }),
                        text_layer(TextSpec {
                            id: "layer-cta-action",
                            name: "Call to Action",
                            text: "Save this carousel for your next launch",
                            x: 540.0,
                            y: 1040.0,
                            size: 40.0,
                            weight: 700,
                            max_width: 860.0,
                        }),
                        image_layer(
                            "layer-cta-mark",
                            "Brand Mark",
                            &media.mark,
                            540.0,
                            1210.0,
                            120.0,
                        ),
                    ],
                },
                index: None,
            }],
        )
        .await?;

        self.client
            .apply_platform_preset(
                &self.dir,
                CAROUSEL_COMP,
                PRESET_ID_4_5,
                Some(&self.config_dir),
            )
            .await?;

        // Bind text colors while the layers are still unlocked, then lock and hide.
        let text = VariableId::new("color.text")?;
        let accent = VariableId::new("color.accent")?;
        let bindings = [
            ("slide-cover", "layer-cover-headline", &text),
            ("slide-cover", "layer-cover-headline-alt", &text),
            ("slide-cover", "layer-cover-subhead", &text),
            ("slide-cover", "layer-cover-swipe", &accent),
            ("slide-steps", "layer-steps-heading", &accent),
            ("slide-steps", "layer-steps-one", &text),
            ("slide-steps", "layer-steps-two", &text),
            ("slide-steps", "layer-steps-three", &text),
            ("slide-steps", "layer-steps-draft-note", &accent),
            ("slide-cta", "layer-cta-headline", &text),
            ("slide-cta", "layer-cta-body", &text),
            ("slide-cta", "layer-cta-action", &accent),
        ];
        self.tx(
            "Bind carousel text to Brand Kit colors",
            bindings
                .into_iter()
                .map(|(page, layer, variable)| bind_color(CAROUSEL_COMP, page, layer, variable))
                .collect(),
        )
        .await?;

        let locked = [
            ("slide-cover", "layer-cover-background"),
            ("slide-steps", "layer-steps-background"),
            ("slide-cta", "layer-cta-background"),
            ("slide-cta", "layer-cta-mark"),
        ];
        self.tx(
            "Lock carousel backgrounds",
            locked
                .into_iter()
                .map(|(page, layer)| Command::SetLayerLock {
                    composition_id: CAROUSEL_COMP.to_string(),
                    page_id: page.to_string(),
                    layer_id: layer.to_string(),
                    locked: true,
                })
                .collect(),
        )
        .await?;

        let hidden = [
            ("slide-cover", "layer-cover-headline-alt"),
            ("slide-steps", "layer-steps-draft-note"),
        ];
        self.tx(
            "Hide alternate headline and draft note",
            hidden
                .into_iter()
                .map(|(page, layer)| Command::SetLayerVisibility {
                    composition_id: CAROUSEL_COMP.to_string(),
                    page_id: page.to_string(),
                    layer_id: layer.to_string(),
                    visible: false,
                })
                .collect(),
        )
        .await?;

        self.tx(
            "Write carousel caption",
            vec![create_copy_doc(
                CAROUSEL_DELIV,
                "copy-carousel-caption",
                "Carousel Caption",
                "docs/carousel-caption.md",
                CAROUSEL_CAPTION_MD,
            )],
        )
        .await
    }

    async fn build_reel(&self, media: &ImportedMedia) -> Result<(), AnyError> {
        let (w, h) = (1080, 1920);
        let frame_rate = FrameRate::FPS_30;
        let frame = frame_rate.ticks_per_frame()?.as_i64();
        let footage = media
            .video
            .duration
            .filter(|duration| *duration > Ticks::ZERO)
            .ok_or("the reel video has no probed duration")?;
        // Whole frames only, and at least three so the footage can be cut into three shots.
        let frames = footage.as_i64() / frame;
        if frames < 3 {
            return Err("the reel video is shorter than three frames".into());
        }
        let at_frame = |n: i64| Ticks::new(n * frame);
        let duration = at_frame(frames);
        let first_cut = at_frame(frames / 3);
        let second_cut = at_frame(frames * 2 / 3);

        let video_scale = cover_scale(media.video.width, media.video.height, w, h);
        let backdrop_in = at_frame(frames / 18);
        let backdrop_scale = fit_width_scale(&media.backdrop, 1080.0);
        let mark_scale = fit_width_scale(&media.mark, 320.0);

        let timeline = Timeline {
            width: w,
            height: h,
            background: brand_background(),
            frame_rate,
            duration,
            tracks: vec![
                Track {
                    id: VIDEO_TRACK.to_string(),
                    name: "Footage".to_string(),
                    kind: TrackKind::Video,
                    visible: true,
                    clips: vec![Clip {
                        id: "clip-shot-hook".to_string(),
                        name: "Shot 1: Hook".to_string(),
                        media_id: media.video.id.clone(),
                        timeline_in: Ticks::ZERO,
                        duration,
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        opacity: 1.0,
                        transform: centered(540.0, 960.0, video_scale),
                    }],
                },
                Track {
                    id: OVERLAY_TRACK.to_string(),
                    name: "Graphics".to_string(),
                    kind: TrackKind::Overlay,
                    visible: true,
                    clips: vec![
                        Clip {
                            id: "clip-caption-backdrop".to_string(),
                            name: "Caption Backdrop".to_string(),
                            media_id: media.backdrop.id.clone(),
                            timeline_in: backdrop_in,
                            duration: Ticks::new(first_cut.as_i64() - backdrop_in.as_i64()),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            // Captions are laid out at 85% of the canvas height.
                            transform: centered(540.0, h as f32 * 0.85, backdrop_scale),
                        },
                        Clip {
                            id: "clip-end-mark".to_string(),
                            name: "End Card Mark".to_string(),
                            media_id: media.mark.id.clone(),
                            timeline_in: second_cut,
                            duration: Ticks::new(duration.as_i64() - second_cut.as_i64()),
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: centered(540.0, 640.0, mark_scale),
                        },
                    ],
                },
            ],
        };
        self.tx(
            "Create Launch Reel",
            vec![
                Command::CreateComposition {
                    composition: Composition {
                        id: REEL_COMP.to_string(),
                        name: "Launch Reel 9:16".to_string(),
                        body: CompositionKind::Timed { timeline },
                    },
                },
                Command::CreateDeliverable {
                    deliverable: Deliverable {
                        id: REEL_DELIV.to_string(),
                        name: "Launch Reel".to_string(),
                        composition_id: REEL_COMP.to_string(),
                        format: ExportFormat::Mp4,
                        width: w,
                        height: h,
                        copy_docs: Vec::new(),
                    },
                },
            ],
        )
        .await?;

        self.tx(
            "Split footage into three shots",
            vec![
                Command::SplitClip {
                    composition_id: REEL_COMP.to_string(),
                    track_id: VIDEO_TRACK.to_string(),
                    clip_id: "clip-shot-hook".to_string(),
                    split_at: first_cut,
                    new_clip_id: "clip-shot-formats".to_string(),
                    new_clip_name: Some("Shot 2: Formats".to_string()),
                },
                Command::SplitClip {
                    composition_id: REEL_COMP.to_string(),
                    track_id: VIDEO_TRACK.to_string(),
                    clip_id: "clip-shot-formats".to_string(),
                    split_at: second_cut,
                    new_clip_id: "clip-shot-payoff".to_string(),
                    new_clip_name: Some("Shot 3: Payoff".to_string()),
                },
            ],
        )
        .await?;

        self.attach_audio_tracks(media, duration).await?;

        self.client
            .apply_platform_preset(&self.dir, REEL_COMP, PRESET_ID_9_16, Some(&self.config_dir))
            .await?;

        self.register_transcript(media, footage, w, h).await?;

        self.client
            .apply_caption_style(&ApplyCaptionStyleRequest {
                project_dir: self.dir.to_string_lossy().into_owned(),
                composition_id: REEL_COMP.to_string(),
                track_id: CAPTION_TRACK.to_string(),
                preset_id: CAPTION_STYLE_WORD_HIGHLIGHT_ID.to_string(),
                clip_ids: None,
                config_dir: Some(self.config_dir.to_string_lossy().into_owned()),
            })
            .await?;

        self.tx(
            "Write reel caption and voiceover script",
            vec![
                create_copy_doc(
                    REEL_DELIV,
                    "copy-reel-caption",
                    "Reel Caption",
                    "docs/reel-caption.md",
                    REEL_CAPTION_MD,
                ),
                create_copy_doc(
                    REEL_DELIV,
                    "copy-reel-script",
                    "Voiceover Script",
                    "docs/reel-voiceover-script.md",
                    REEL_SCRIPT_MD,
                ),
            ],
        )
        .await
    }

    /// Adds the reel's audio tracks.
    ///
    /// `zonda-proto` has no command that edits `Project.audio_tracks`, so this replaces the
    /// document with a copy that carries the tracks, the way the Campaign Pack acceptance test
    /// does. It is still one validated, undoable Transaction.
    async fn attach_audio_tracks(
        &self,
        media: &ImportedMedia,
        duration: Ticks,
    ) -> Result<(), AnyError> {
        let current = self.client.snapshot(&self.dir).await?;
        let mut document = current.project;

        let mut tracks = vec![AudioTrack {
            id: "track-voiceover".to_string(),
            name: "Voiceover".to_string(),
            muted: false,
            gain: 1.0,
            clips: vec![AudioClip {
                id: "clip-voiceover".to_string(),
                name: "Voiceover Take".to_string(),
                media_id: media.video.id.clone(),
                timeline_in: Ticks::ZERO,
                duration,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            }],
        }];
        if let Some(music) = &media.music {
            let music_duration = music
                .duration
                .filter(|d| *d > Ticks::ZERO)
                .map_or(duration, |d| d.min(duration));
            tracks.push(AudioTrack {
                id: "track-music".to_string(),
                name: "Music Bed".to_string(),
                muted: false,
                gain: 0.35,
                clips: vec![AudioClip {
                    id: "clip-music-bed".to_string(),
                    name: "Music Bed".to_string(),
                    media_id: music.id.clone(),
                    timeline_in: Ticks::ZERO,
                    duration: music_duration,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            });
        }
        document.audio_tracks.insert(REEL_COMP.to_string(), tracks);

        self.tx(
            "Attach voiceover and music tracks",
            vec![Command::RestoreDocument {
                document: Box::new(document),
                copy_docs: current.copy_docs,
            }],
        )
        .await
    }

    /// Registers the authored transcript and its captions track without running Whisper.
    async fn register_transcript(
        &self,
        media: &ImportedMedia,
        footage: Ticks,
        canvas_width: u32,
        canvas_height: u32,
    ) -> Result<(), AnyError> {
        let document = TranscriptDocument {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            id: TRANSCRIPT_ID.to_string(),
            source_media_id: Some(media.video.id.clone()),
            language: LANGUAGE.to_string(),
            words: voiceover_words(footage)?,
        };
        let asset = save_transcript_asset(&self.dir, &document, None)?;
        let layout = CaptionLayoutOptions {
            track_id: CAPTION_TRACK.to_string(),
            track_name: "Captions (en)".to_string(),
            clip_id_prefix: format!("cap-{TRANSCRIPT_ID}"),
            canvas_width,
            canvas_height,
            timeline_offset: Ticks::ZERO,
        };
        let committed =
            match build_transcript_caption_transaction(REEL_COMP, &asset, &document, &layout) {
                Ok(tx) => self
                    .client
                    .dispatch_tx(&self.dir, tx)
                    .await
                    .map(|_| ())
                    .map_err(AnyError::from),
                Err(err) => Err(AnyError::from(err)),
            };
        if committed.is_err() {
            // Do not leave an unregistered transcript file behind.
            let _ = fs::remove_file(self.dir.join(&asset.asset_path));
        }
        committed
    }

    async fn build_poster(&self, media: &ImportedMedia) -> Result<(), AnyError> {
        let (w, h) = (1080, 1080);
        let page = Page {
            id: "poster-page".to_string(),
            name: "Poster".to_string(),
            width: w,
            height: h,
            background: brand_background(),
            layers: vec![
                cover_layer(
                    "layer-poster-background",
                    "Poster Background",
                    &media.poster,
                    w,
                    h,
                ),
                image_layer(
                    "layer-poster-mark",
                    "Brand Mark",
                    &media.mark,
                    540.0,
                    300.0,
                    300.0,
                ),
                text_layer(TextSpec {
                    id: "layer-poster-title",
                    name: "Title",
                    text: "Zonda Showcase",
                    x: 540.0,
                    y: 610.0,
                    size: 100.0,
                    weight: 700,
                    max_width: 960.0,
                }),
                text_layer(TextSpec {
                    id: "layer-poster-tagline",
                    name: "Tagline",
                    text: "A local-first creative studio",
                    x: 540.0,
                    y: 770.0,
                    size: 50.0,
                    weight: 400,
                    max_width: 900.0,
                }),
                text_layer(TextSpec {
                    id: "layer-poster-footer",
                    name: "Footer",
                    text: "One Project. Three Deliverables.",
                    x: 540.0,
                    y: 950.0,
                    size: 36.0,
                    weight: 700,
                    max_width: 900.0,
                }),
            ],
        };
        self.tx(
            "Create Launch Poster",
            vec![
                Command::CreateComposition {
                    composition: Composition {
                        id: POSTER_COMP.to_string(),
                        name: "Launch Poster 1:1".to_string(),
                        body: CompositionKind::Static { pages: vec![page] },
                    },
                },
                Command::CreateDeliverable {
                    deliverable: Deliverable {
                        id: POSTER_DELIV.to_string(),
                        name: "Launch Poster".to_string(),
                        composition_id: POSTER_COMP.to_string(),
                        format: ExportFormat::Png,
                        width: w,
                        height: h,
                        copy_docs: Vec::new(),
                    },
                },
            ],
        )
        .await?;

        self.client
            .apply_platform_preset(
                &self.dir,
                POSTER_COMP,
                PRESET_ID_1_1,
                Some(&self.config_dir),
            )
            .await?;

        let text = VariableId::new("color.text")?;
        let accent = VariableId::new("color.accent")?;
        let mut commands = vec![
            bind_color(POSTER_COMP, "poster-page", "layer-poster-title", &text),
            bind_color(POSTER_COMP, "poster-page", "layer-poster-tagline", &text),
            bind_color(POSTER_COMP, "poster-page", "layer-poster-footer", &accent),
        ];
        commands.push(Command::SetLayerLock {
            composition_id: POSTER_COMP.to_string(),
            page_id: "poster-page".to_string(),
            layer_id: "layer-poster-background".to_string(),
            locked: true,
        });
        commands.push(create_copy_doc(
            POSTER_DELIV,
            "copy-poster-post",
            "Poster Post",
            "docs/poster-post.md",
            POSTER_POST_MD,
        ));
        self.tx("Style poster and write its post", commands).await
    }

    /// Commits one more Transaction and undoes it, so the History drawer opens with both an
    /// Undo and a Redo entry. The Project is left exactly as the last snapshot captured it.
    async fn leave_redo_entry(&self) -> Result<(), AnyError> {
        let swap = |layer: &str, visible: bool| Command::SetLayerVisibility {
            composition_id: CAROUSEL_COMP.to_string(),
            page_id: "slide-cover".to_string(),
            layer_id: layer.to_string(),
            visible,
        };
        self.tx(
            "Try the alternate cover headline",
            vec![
                swap("layer-cover-headline", false),
                swap("layer-cover-headline-alt", true),
            ],
        )
        .await?;
        self.client.undo(&self.dir).await?;
        Ok(())
    }
}

fn still_of(media: &SmartMedia) -> Still {
    Still {
        id: media.id.clone(),
        width: media.width.max(1),
        height: media.height.max(1),
    }
}

fn brand_background() -> ColorRgba {
    ColorRgba::from_u8(15, 20, 25, 255)
}

fn brand_surface() -> ColorRgba {
    ColorRgba::from_u8(26, 34, 44, 255)
}

fn centered(x: f32, y: f32, scale: f32) -> Transform2D {
    Transform2D {
        x,
        y,
        scale_x: scale,
        scale_y: scale,
        rotation_deg: 0.0,
    }
}

/// Uniform scale that makes a `width` x `height` source cover a `canvas_w` x `canvas_h` canvas.
fn cover_scale(width: u32, height: u32, canvas_w: u32, canvas_h: u32) -> f32 {
    let sx = canvas_w as f32 / width.max(1) as f32;
    let sy = canvas_h as f32 / height.max(1) as f32;
    sx.max(sy)
}

fn fit_width_scale(still: &Still, target_width: f32) -> f32 {
    target_width / still.width as f32
}

fn image_layer(id: &str, name: &str, still: &Still, x: f32, y: f32, target_width: f32) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: centered(x, y, fit_width_scale(still, target_width)),
        content: LayerKind::Image {
            media_id: still.id.clone(),
        },
    }
}

fn cover_layer(id: &str, name: &str, still: &Still, canvas_w: u32, canvas_h: u32) -> Layer {
    Layer {
        id: id.to_string(),
        name: name.to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: centered(
            canvas_w as f32 / 2.0,
            canvas_h as f32 / 2.0,
            cover_scale(still.width, still.height, canvas_w, canvas_h),
        ),
        content: LayerKind::Image {
            media_id: still.id.clone(),
        },
    }
}

struct TextSpec<'a> {
    id: &'a str,
    name: &'a str,
    text: &'a str,
    x: f32,
    y: f32,
    size: f32,
    weight: u16,
    max_width: f32,
}

fn text_layer(spec: TextSpec<'_>) -> Layer {
    Layer {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        visible: true,
        locked: false,
        opacity: 1.0,
        transform: centered(spec.x, spec.y, 1.0),
        content: LayerKind::Text {
            text: spec.text.to_string(),
            language: LANGUAGE.to_string(),
            style: TextStyle {
                font_family: FONT.to_string(),
                font_size: spec.size,
                font_weight: spec.weight,
                // Rebound to a Brand Kit color Variable right after creation.
                color: ColorRgba::from_u8(248, 250, 252, 255),
                alignment: TextAlignment::Center,
                max_width: Some(spec.max_width),
            },
        },
    }
}

fn bind_color(composition: &str, page: &str, layer: &str, variable: &VariableId) -> Command {
    Command::BindLayerVariable {
        composition_id: composition.to_string(),
        page_id: page.to_string(),
        layer_id: layer.to_string(),
        property: LayerProperty::TextColor,
        variable_id: Some(variable.clone()),
    }
}

fn create_copy_doc(deliverable: &str, id: &str, title: &str, path: &str, content: &str) -> Command {
    Command::CreateCopyDoc {
        deliverable_id: deliverable.to_string(),
        copy_doc: CopyDoc {
            id: id.to_string(),
            title: title.to_string(),
            path: path.to_string(),
            language: Some(LANGUAGE.to_string()),
        },
        content: content.to_string(),
    }
}

/// Lays the voiceover script out on its 400 ms grid, compressed to fit footage shorter than the
/// reference length.
fn voiceover_words(footage: Ticks) -> Result<Vec<TranscriptWord>, AnyError> {
    let reference = Ticks::from_millis(REFERENCE_FOOTAGE_MS)?.as_i64();
    let available = footage.as_i64().min(reference);
    let to_ticks = |ms: i64| -> Result<Ticks, AnyError> {
        let ticks = i128::from(Ticks::from_millis(ms)?.as_i64()) * i128::from(available)
            / i128::from(reference);
        Ok(Ticks::new(i64::try_from(ticks)?))
    };

    let mut words = Vec::new();
    let mut slot: i64 = 1;
    for phrase in VOICEOVER_PHRASES {
        for text in *phrase {
            let start_ms = slot * WORD_SLOT_MS;
            words.push(TranscriptWord {
                index: u32::try_from(words.len())?,
                text: (*text).to_string(),
                start: to_ticks(start_ms)?,
                end: to_ticks(start_ms + WORD_SPOKEN_MS)?,
                confidence_bps: Some(9_600),
            });
            slot += 1;
        }
        // One empty slot between phrases, so the transcript has silences to cut.
        slot += 1;
    }
    Ok(words)
}
