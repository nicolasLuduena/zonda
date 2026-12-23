//! Says what the Rust app shows and plays for a list of spans: `tools/measure/spans-check` compares
//! the player with it.
//!
//!     zonda-media-oracle SPANS TICKS PCM
//!
//! SPANS has a line `duration T`, then one line `span TIMELINE_IN DURATION SOURCE_IN PATH` per clip,
//! in ticks. TICKS has one timeline position per line. For each one this prints
//!
//!     T gap                       no clip there: the background shows
//!     T SPAN PTS WxH HASH         the clip, and the time and contents of its source frame
//!
//! and it writes the export mixer's 48 kHz stereo `f32` samples to PCM (empty: no sound at all).
//! It goes the way of `zondad`'s export: one project, `eval` per position, one session per file.

use std::collections::HashMap;
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage, Project, SmartMedia,
    Timeline, Track, TrackKind, Transform2D, eval, eval_audio_plan, resolve_smart_media_path,
};
use zonda_media::{VideoDecoderSession, VideoFrame, mix_audio_plan, probe_video};
use zonda_time::{FrameRate, Rational, Ticks};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const COMPOSITION: &str = "comp";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [spans, ticks, pcm] = args.as_slice() else {
        return Err("usage: zonda-media-oracle SPANS TICKS PCM".into());
    };
    let project = project(&std::fs::read_to_string(spans)?)?;
    let ticks = std::fs::read_to_string(ticks)?;
    print!("{}", pictures(&project, &ticks)?);

    // Files are named by absolute path, so the project needs no folder of its own.
    let plan = eval_audio_plan(&project, COMPOSITION)?;
    let samples =
        mix_audio_plan(Path::new("/"), &project, &plan)?.map_or(Vec::new(), |mix| mix.samples);
    std::fs::write(
        pcm,
        samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<u8>>(),
    )?;
    Ok(())
}

fn project(spans: &str) -> Result<Project> {
    let mut project = Project::new("spans", "2026-01-01T00:00:00Z")?;
    let mut duration = Ticks::ZERO;
    let mut clips = Vec::new();
    let mut ids: HashMap<String, String> = HashMap::new();
    for line in spans.lines() {
        let mut words = line.splitn(5, ' ');
        let mut word = || words.next().ok_or_else(|| format!("short line: {line}"));
        match word()? {
            "duration" => duration = Ticks::new(word()?.parse()?),
            "span" => {
                let [timeline_in, duration, source_in] =
                    [word()?.parse()?, word()?.parse()?, word()?.parse()?].map(Ticks::new);
                let path = word()?.to_string();
                let next = format!("media-{}", ids.len());
                let media_id = ids.entry(path.clone()).or_insert(next).clone();
                if !project.media.contains_key(&media_id) {
                    project
                        .media
                        .insert(media_id.clone(), media(&media_id, path)?);
                }
                clips.push(Clip {
                    id: format!("clip-{}", clips.len()),
                    name: "clip".into(),
                    media_id,
                    timeline_in,
                    duration,
                    source_in,
                    playback_rate: Rational::ONE,
                    opacity: 1.0,
                    transform: Transform2D::identity(),
                });
            }
            other => return Err(format!("unknown line: {other}").into()),
        }
    }
    let timeline = Timeline {
        width: 1920,
        height: 1080,
        background: ColorRgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        },
        frame_rate: FrameRate::FPS_30,
        duration,
        tracks: vec![Track {
            id: "video".into(),
            name: "Video".into(),
            kind: TrackKind::Video,
            visible: true,
            clips,
        }],
    };
    project.compositions.insert(
        COMPOSITION.into(),
        Composition {
            id: COMPOSITION.into(),
            name: "Spans".into(),
            body: CompositionKind::Timed { timeline },
        },
    );
    project.validate()?;
    Ok(project)
}

fn media(id: &str, path: String) -> Result<SmartMedia> {
    let probe = probe_video(Path::new(&path))?;
    Ok(SmartMedia {
        id: id.into(),
        kind: MediaKind::Video,
        storage: MediaStorage::PathReference,
        size_bytes: std::fs::metadata(&path)?.len(),
        asset_path: path,
        sha256: "0".repeat(64),
        width: probe.width,
        height: probe.height,
        // A project may leave this out. With it, `validate` refuses clips that outlast their file, and
        // what a decoder shows there could not be compared.
        duration: None,
    })
}

fn pictures(project: &Project, ticks: &str) -> Result<String> {
    let mut sessions: HashMap<PathBuf, VideoDecoderSession> = HashMap::new();
    let mut out = String::new();
    for t in ticks.lines() {
        let frame = eval(project, COMPOSITION, Ticks::new(t.parse()?))?;
        let Some(layer) = frame.video_layers().first().copied() else {
            writeln!(out, "{t} gap")?;
            continue;
        };
        let path = resolve_smart_media_path(Path::new("/"), &project.media[&layer.media_id])?;
        let session = match sessions.entry(path.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(VideoDecoderSession::open(&path)?)
            }
        };
        let picture = session.decode_at(layer.source_time)?;
        let span = layer.clip_id.trim_start_matches("clip-");
        let VideoFrame {
            pts, width, height, ..
        } = picture;
        writeln!(
            out,
            "{t} {span} {} {width}x{height} {:016x}",
            pts.as_i64(),
            hash(&picture)
        )?;
    }
    Ok(out)
}

/// The same sum as `picture_hash` in `apps/player/decode.c`: rows in 8-byte words, zero-padded.
fn hash(picture: &VideoFrame) -> u64 {
    let chroma = picture.width.div_ceil(2) as usize;
    let planes = [
        (&picture.y_plane, picture.y_stride, picture.width as usize),
        (&picture.u_plane, picture.uv_stride, chroma),
        (&picture.v_plane, picture.uv_stride, chroma),
    ];
    let mut sum = 0xcbf2_9ce4_8422_2325_u64;
    for (plane, stride, width) in planes {
        for row in plane.chunks(stride as usize) {
            for part in row[..width].chunks(8) {
                let mut word = [0; 8];
                word[..part.len()].copy_from_slice(part);
                sum = (sum ^ u64::from_le_bytes(word))
                    .wrapping_mul(0x0100_0000_01b3)
                    .rotate_left(29);
            }
        }
    }
    sum
}
