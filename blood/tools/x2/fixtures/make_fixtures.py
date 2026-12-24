#!/usr/bin/env python3
"""Deterministic temp fixture generator for Phase 2 X2 tours and soak tests.

Generates self-contained temporary project copies, synthetic media clips, fixture
transcripts, and local mock Media Tool plugin manifests without mutating any
tracked files or committing binary media to git.
"""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
X2_DIR = HERE.parent
sys.path.insert(0, str(X2_DIR))

from common import (
    MOCK_MEDIA_TOOL,
    TICKS_PER_SECOND,
    run_cmd,
    scratch_root,
    sha256_bytes,
    sha256_file,
)
from mock_tools.mock_media_tool import generate_pattern_rgba, write_png_rgba


def ensure_sample_mp4(cache_dir: pathlib.Path | None = None) -> pathlib.Path:
    """Create (or reuse from scratch cache) a deterministic 4s 640x360 30fps MP4 with audio."""
    base = cache_dir if cache_dir is not None else (scratch_root() / "x2" / "media-cache")
    base.mkdir(parents=True, exist_ok=True)
    mp4 = base / "x2-sample-4s.mp4"
    if mp4.is_file() and mp4.stat().st_size > 10_000:
        return mp4
    # The soak and the tours may both get here at once.
    tmp = base / f"x2-sample-4s.{os.getpid()}.tmp.mp4"
    run_cmd(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=30:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "30",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-movflags",
            "+faststart",
            str(tmp),
        ],
        timeout=60,
    )
    tmp.replace(mp4)
    return mp4


def media_duration_ticks(mp4: pathlib.Path) -> int:
    r = run_cmd(
        [
            "ffprobe",
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            mp4,
        ],
        timeout=20,
    )
    secs = float(r.stdout.strip())
    frame = TICKS_PER_SECOND // 30
    return max(frame, int(round(secs * 30)) * frame)


def _init_project_skeleton(dest: pathlib.Path) -> None:
    if dest.exists():
        shutil.rmtree(dest)
    (dest / "assets").mkdir(parents=True)
    (dest / ".zonda").mkdir(parents=True)
    (dest / ".gitignore").write_text(".zonda/\n", encoding="utf-8")


def _write_zonda_json(dest: pathlib.Path, doc: dict) -> pathlib.Path:
    out = dest / "zonda.json"
    out.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return out


def install_mock_media_plugins(config_dir: pathlib.Path) -> None:
    """Install local subprocess mock `image_gen` and `inpaint_edit` plugins into `<config>/plugins/`."""
    plugins_dir = config_dir / "plugins"
    img_dir = plugins_dir / "x2-mock-image-gen"
    inp_dir = plugins_dir / "x2-mock-inpaint-edit"
    img_dir.mkdir(parents=True, exist_ok=True)
    inp_dir.mkdir(parents=True, exist_ok=True)

    img_manifest = {
        "schema_version": 1,
        "id": "x2.mock.image_gen",
        "name": "X2 Mock Image Generator",
        "version": "1.0.0",
        "description": "Deterministic local subprocess mock image_gen provider for X2 tours.",
        "kind": "image_gen",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": "python3",
            "args_template": [
                str(MOCK_MEDIA_TOOL),
                "image-gen",
                "--output",
                "{output_path}",
                "--prompt",
                "{prompt}",
                "--aspect-ratio",
                "{aspect_ratio}",
            ],
            "env": {},
            "timeout_ms": 30000,
            "max_output_bytes": 4194304,
            "output_extension": "png",
        },
    }
    (img_dir / "tool.json").write_text(json.dumps(img_manifest, indent=2) + "\n", encoding="utf-8")

    inp_manifest = {
        "schema_version": 1,
        "id": "x2.mock.inpaint_edit",
        "name": "X2 Mock Inpaint Editor",
        "version": "1.0.0",
        "description": "Deterministic local subprocess mock inpaint_edit provider for X2 tours.",
        "kind": "inpaint_edit",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": "python3",
            "args_template": [
                str(MOCK_MEDIA_TOOL),
                "inpaint-edit",
                "--input",
                "{input_path}",
                "--mask",
                "{mask_path}",
                "--output",
                "{output_path}",
                "--mode",
                "{mode}",
                "--prompt",
                "{prompt}",
            ],
            "env": {},
            "timeout_ms": 30000,
            "max_output_bytes": 4194304,
            "output_extension": "png",
        },
    }
    (inp_dir / "tool.json").write_text(json.dumps(inp_manifest, indent=2) + "\n", encoding="utf-8")


def write_projects_registry(config_dir: pathlib.Path, entries: list[tuple[pathlib.Path, str]]) -> None:
    """Pre-populate `<config>/projects.json` so the Projects Switcher shows seeded projects."""
    config_dir.mkdir(parents=True, exist_ok=True)
    registry = {
        "schema_version": 1,
        "projects": [
            {
                "path": str(path.resolve()),
                "title": title,
                "last_opened": "2026-12-20T12:00:00Z",
            }
            for path, title in entries
        ],
    }
    (config_dir / "projects.json").write_text(json.dumps(registry, indent=2) + "\n", encoding="utf-8")


def build_video_cut_project(dest: pathlib.Path, title: str = "X2 Video Cut") -> pathlib.Path:
    """Seed a timed 1-clip video project ready for timeline split + MP4 export."""
    _init_project_skeleton(dest)
    src_mp4 = ensure_sample_mp4()
    dst_mp4 = dest / "assets" / "sample-clip.mp4"
    shutil.copy2(src_mp4, dst_mp4)
    dur = media_duration_ticks(dst_mp4)

    doc = {
        "schema_version": 1,
        "title": title,
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {
            "media-main": {
                "id": "media-main",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/sample-clip.mp4",
                "sha256": sha256_file(dst_mp4),
                "size_bytes": dst_mp4.stat().st_size,
                "width": 640,
                "height": 360,
                "duration": dur,
            }
        },
        "compositions": {
            "comp-reel": {
                "id": "comp-reel",
                "name": "Main Cut",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 640,
                        "height": 360,
                        "background": {"r": 0.05, "g": 0.06, "b": 0.08, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": dur,
                        "tracks": [
                            {
                                "id": "track-video-1",
                                "name": "Video 1",
                                "kind": "video",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-main",
                                        "name": "Main Clip",
                                        "media_id": "media-main",
                                        "timeline_in": 0,
                                        "duration": dur,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 320.0,
                                            "y": 180.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            }
                        ],
                    },
                },
            }
        },
        "deliverables": {
            "deliv-reel": {
                "id": "deliv-reel",
                "name": "Main Video",
                "composition_id": "comp-reel",
                "format": "mp4",
                "width": 640,
                "height": 360,
            }
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest


def build_carousel_project(dest: pathlib.Path, title: str = "X2 Carousel Deck") -> pathlib.Path:
    """Seed a multi-slide static carousel project with text and shape layers."""
    _init_project_skeleton(dest)
    doc = {
        "schema_version": 1,
        "title": title,
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {},
        "compositions": {
            "comp-carousel": {
                "id": "comp-carousel",
                "name": "Launch Carousel",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "slide-1",
                            "name": "Slide 1 — Cover",
                            "width": 1080,
                            "height": 1350,
                            "background": {"r": 0.06, "g": 0.08, "b": 0.12, "a": 1.0},
                            "layers": [
                                {
                                    "id": "shape-badge",
                                    "name": "Accent Card",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 675.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "shape",
                                        "geometry": {
                                            "primitive": "rect",
                                            "width": 840.0,
                                            "height": 420.0,
                                            "corner_radius": 24.0,
                                        },
                                        "fill": {
                                            "kind": "solid",
                                            "r": 0.15,
                                            "g": 0.35,
                                            "b": 0.72,
                                            "a": 1.0,
                                        },
                                        "stroke": {
                                            "color": {"r": 0.95, "g": 0.68, "b": 0.25, "a": 1.0},
                                            "width": 6.0,
                                        },
                                    },
                                },
                                {
                                    "id": "text-headline",
                                    "name": "Headline",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 640.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "text",
                                        "text": "Design Studio Q4 — Diseño rápido",
                                        "language": "en",
                                        "style": {
                                            "font_family": "Liberation Sans",
                                            "font_size": 56.0,
                                            "font_weight": 700,
                                            "color": {"r": 0.98, "g": 0.99, "b": 1.0, "a": 1.0},
                                            "alignment": "center",
                                        },
                                    },
                                },
                            ],
                        },
                        {
                            "id": "slide-2",
                            "name": "Slide 2 — Highlights",
                            "width": 1080,
                            "height": 1350,
                            "background": {"r": 0.10, "g": 0.07, "b": 0.12, "a": 1.0},
                            "layers": [
                                {
                                    "id": "shape-pill",
                                    "name": "Highlight Circle",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 0.95,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 540.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "shape",
                                        "geometry": {
                                            "primitive": "ellipse",
                                            "width": 360.0,
                                            "height": 360.0,
                                        },
                                        "fill": {
                                            "kind": "solid",
                                            "r": 0.90,
                                            "g": 0.32,
                                            "b": 0.28,
                                            "a": 1.0,
                                        },
                                    },
                                },
                                {
                                    "id": "text-body",
                                    "name": "Callout Text",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 900.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "text",
                                        "text": "Export every slide as crisp PNGs",
                                        "language": "en",
                                        "style": {
                                            "font_family": "Liberation Sans",
                                            "font_size": 44.0,
                                            "font_weight": 600,
                                            "color": {"r": 0.95, "g": 0.96, "b": 0.98, "a": 1.0},
                                            "alignment": "center",
                                        },
                                    },
                                },
                            ],
                        },
                    ],
                },
            }
        },
        "deliverables": {
            "deliv-carousel": {
                "id": "deliv-carousel",
                "name": "Carousel Pictures",
                "composition_id": "comp-carousel",
                "format": "png",
                "width": 1080,
                "height": 1350,
            }
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest


def build_chat_edit_project(dest: pathlib.Path, title: str = "X2 Chat Edit") -> pathlib.Path:
    """Seed a static project with `comp-main`/`page-1` matching `zonda-mock-acp` `[mcp-edit]`."""
    _init_project_skeleton(dest)
    doc = {
        "schema_version": 1,
        "title": title,
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {},
        "compositions": {
            "comp-main": {
                "id": "comp-main",
                "name": "Main Carousel",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "page-1",
                            "name": "Original Slide 1",
                            "width": 1080,
                            "height": 1350,
                            "background": {"r": 0.06, "g": 0.08, "b": 0.12, "a": 1.0},
                            "layers": [
                                {
                                    "id": "shape-hero",
                                    "name": "Hero Card",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 675.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "shape",
                                        "geometry": {
                                            "primitive": "rect",
                                            "width": 820.0,
                                            "height": 420.0,
                                            "corner_radius": 24.0,
                                        },
                                        "fill": {
                                            "kind": "solid",
                                            "r": 0.18,
                                            "g": 0.42,
                                            "b": 0.78,
                                            "a": 1.0,
                                        },
                                    },
                                },
                                {
                                    "id": "text-cover",
                                    "name": "Cover Title",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 660.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "text",
                                        "text": "Before AI Edit",
                                        "language": "en",
                                        "style": {
                                            "font_family": "Liberation Sans",
                                            "font_size": 56.0,
                                            "font_weight": 700,
                                            "color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0},
                                            "alignment": "center",
                                        },
                                    },
                                },
                            ],
                        }
                    ],
                },
            }
        },
        "deliverables": {
            "deliv-carousel": {
                "id": "deliv-carousel",
                "name": "Chat Deliverable",
                "composition_id": "comp-main",
                "format": "png",
                "width": 1080,
                "height": 1350,
            }
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest


def build_captions_transcript_project(
    dest: pathlib.Path,
    *,
    locale: str = "en",
    title: str = "X2 Captions Cut",
) -> pathlib.Path:
    """Seed a timed project with a video clip + persisted Whisper-style fixture transcript."""
    _init_project_skeleton(dest)
    src_mp4 = ensure_sample_mp4()
    dst_mp4 = dest / "assets" / "speech-clip.mp4"
    shutil.copy2(src_mp4, dst_mp4)
    dur = media_duration_ticks(dst_mp4)

    words_en = ["Welcome", "to", "Zonda", "um", "actually", "let's", "ship", "fast"]
    words_es = ["Bienvenidos", "a", "Zonda", "eh", "bueno", "vamos", "a", "crear"]
    word_list = words_es if locale.startswith("es") else words_en
    lang_tag = "es" if locale.startswith("es") else "en"

    step = dur // len(word_list)
    words_json = []
    for i, w_text in enumerate(word_list):
        start = i * step
        end = min(dur, (i + 1) * step - (TICKS_PER_SECOND // 60))
        if end <= start:
            end = start + (TICKS_PER_SECOND // 30)
        words_json.append(
            {
                "index": i,
                "text": w_text,
                "start": start,
                "end": end,
                "confidence_bps": 9650,
            }
        )

    tr_doc = {
        "schema_version": 1,
        "id": "tr-main",
        "source_media_id": "media-speech",
        "language": lang_tag,
        "words": words_json,
    }
    tr_dir = dest / "assets" / "transcripts"
    tr_dir.mkdir(parents=True, exist_ok=True)
    tr_path = tr_dir / "tr-main.json"
    tr_bytes = (json.dumps(tr_doc, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
    tr_path.write_bytes(tr_bytes)
    tr_dur = words_json[-1]["end"]

    doc = {
        "schema_version": 1,
        "title": title,
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {
            "media-speech": {
                "id": "media-speech",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/speech-clip.mp4",
                "sha256": sha256_file(dst_mp4),
                "size_bytes": dst_mp4.stat().st_size,
                "width": 640,
                "height": 360,
                "duration": dur,
            }
        },
        "transcripts": {
            "tr-main": {
                "id": "tr-main",
                "source_media_id": "media-speech",
                "language": lang_tag,
                "asset_path": "assets/transcripts/tr-main.json",
                "sha256": sha256_bytes(tr_bytes),
                "size_bytes": len(tr_bytes),
                "word_count": len(words_json),
                "duration": tr_dur,
            }
        },
        "compositions": {
            "comp-talk": {
                "id": "comp-talk",
                "name": "Talking Head",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 640,
                        "height": 360,
                        "background": {"r": 0.04, "g": 0.05, "b": 0.07, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": dur,
                        "tracks": [
                            {
                                "id": "track-video-1",
                                "name": "Video 1",
                                "kind": "video",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-talk",
                                        "name": "Speech Clip",
                                        "media_id": "media-speech",
                                        "timeline_in": 0,
                                        "duration": dur,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 320.0,
                                            "y": 180.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            },
                            {
                                "id": "track-captions-1",
                                "name": "Captions",
                                "kind": "caption",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-cap-1",
                                        "name": "Speech Captions",
                                        "media_id": "tr-main",
                                        "timeline_in": 0,
                                        "duration": tr_dur,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 320.0,
                                            "y": 300.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            },
                        ],
                    },
                },
            }
        },
        "deliverables": {
            "deliv-talk": {
                "id": "deliv-talk",
                "name": "Captioned Reel",
                "composition_id": "comp-talk",
                "format": "mp4",
                "width": 640,
                "height": 360,
            }
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest


def build_image_mask_project(dest: pathlib.Path, title: str = "X2 Image Gen & Mask") -> pathlib.Path:
    """Seed a static project with an initial image layer (ready for generation + mask inpainting)."""
    _init_project_skeleton(dest)
    seed_png = dest / "assets" / "seed-photo.png"
    write_png_rgba(seed_png, 512, 512, generate_pattern_rgba(512, 512, "x2-seed-photo"))

    doc = {
        "schema_version": 1,
        "title": title,
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {
            "media-seed-photo": {
                "id": "media-seed-photo",
                "kind": "image",
                "storage": "copied_asset",
                "asset_path": "assets/seed-photo.png",
                "sha256": sha256_file(seed_png),
                "size_bytes": seed_png.stat().st_size,
                "width": 512,
                "height": 512,
            }
        },
        "compositions": {
            "comp-poster": {
                "id": "comp-poster",
                "name": "Hero Poster",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "page-1",
                            "name": "Page 1",
                            "width": 1080,
                            "height": 1080,
                            "background": {"r": 0.08, "g": 0.09, "b": 0.12, "a": 1.0},
                            "layers": [
                                {
                                    "id": "layer-photo-1",
                                    "name": "Hero Photo",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 540.0,
                                        "scale_x": 1.5,
                                        "scale_y": 1.5,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "image",
                                        "media_id": "media-seed-photo",
                                    },
                                }
                            ],
                        }
                    ],
                },
            }
        },
        "deliverables": {
            "deliv-poster": {
                "id": "deliv-poster",
                "name": "Square Poster",
                "composition_id": "comp-poster",
                "format": "png",
                "width": 1080,
                "height": 1080,
            }
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest


def build_soak_project(dest: pathlib.Path) -> pathlib.Path:
    """Seed a rich combined project (static carousel + timed video + transcript + image) for soak testing."""
    _init_project_skeleton(dest)
    src_mp4 = ensure_sample_mp4()
    dst_mp4 = dest / "assets" / "soak-clip.mp4"
    shutil.copy2(src_mp4, dst_mp4)
    dur = media_duration_ticks(dst_mp4)

    seed_png = dest / "assets" / "soak-hero.png"
    write_png_rgba(seed_png, 512, 512, generate_pattern_rgba(512, 512, "x2-soak-hero"))

    words = ["Start", "creating", "your", "next", "story", "inside", "Zonda", "today"]
    step = dur // len(words)
    tr_words = [
        {
            "index": i,
            "text": w,
            "start": i * step,
            "end": min(dur, (i + 1) * step - (TICKS_PER_SECOND // 60)),
            "confidence_bps": 9500,
        }
        for i, w in enumerate(words)
    ]
    tr_doc = {
        "schema_version": 1,
        "id": "tr-soak",
        "source_media_id": "media-soak-video",
        "language": "en",
        "words": tr_words,
    }
    tr_dir = dest / "assets" / "transcripts"
    tr_dir.mkdir(parents=True, exist_ok=True)
    tr_bytes = (json.dumps(tr_doc, indent=2) + "\n").encode("utf-8")
    (tr_dir / "tr-soak.json").write_bytes(tr_bytes)

    doc = {
        "schema_version": 1,
        "title": "X2 Soak Workspace",
        "created_at": "2026-12-20T00:00:00Z",
        "updated_at": "2026-12-20T00:00:00Z",
        "media": {
            "media-soak-video": {
                "id": "media-soak-video",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/soak-clip.mp4",
                "sha256": sha256_file(dst_mp4),
                "size_bytes": dst_mp4.stat().st_size,
                "width": 640,
                "height": 360,
                "duration": dur,
            },
            "media-soak-hero": {
                "id": "media-soak-hero",
                "kind": "image",
                "storage": "copied_asset",
                "asset_path": "assets/soak-hero.png",
                "sha256": sha256_file(seed_png),
                "size_bytes": seed_png.stat().st_size,
                "width": 512,
                "height": 512,
            },
        },
        "transcripts": {
            "tr-soak": {
                "id": "tr-soak",
                "source_media_id": "media-soak-video",
                "language": "en",
                "asset_path": "assets/transcripts/tr-soak.json",
                "sha256": sha256_bytes(tr_bytes),
                "size_bytes": len(tr_bytes),
                "word_count": len(tr_words),
                "duration": tr_words[-1]["end"],
            }
        },
        "compositions": {
            "comp-carousel": {
                "id": "comp-carousel",
                "name": "Carousel",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "page-1",
                            "name": "Slide 1",
                            "width": 1080,
                            "height": 1350,
                            "background": {"r": 0.08, "g": 0.10, "b": 0.14, "a": 1.0},
                            "layers": [
                                {
                                    "id": "layer-bg-shape",
                                    "name": "Card",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 675.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "shape",
                                        "geometry": {
                                            "primitive": "rect",
                                            "width": 800.0,
                                            "height": 420.0,
                                            "corner_radius": 20.0,
                                        },
                                        "fill": {
                                            "kind": "solid",
                                            "r": 0.18,
                                            "g": 0.36,
                                            "b": 0.65,
                                            "a": 1.0,
                                        },
                                    },
                                },
                                {
                                    "id": "layer-photo",
                                    "name": "Hero Photo",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 420.0,
                                        "scale_x": 0.9,
                                        "scale_y": 0.9,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "image",
                                        "media_id": "media-soak-hero",
                                    },
                                },
                                {
                                    "id": "layer-title",
                                    "name": "Title",
                                    "visible": True,
                                    "locked": False,
                                    "opacity": 1.0,
                                    "transform": {
                                        "x": 540.0,
                                        "y": 980.0,
                                        "scale_x": 1.0,
                                        "scale_y": 1.0,
                                        "rotation_deg": 0.0,
                                    },
                                    "content": {
                                        "kind": "text",
                                        "text": "Soak Test Slide",
                                        "language": "en",
                                        "style": {
                                            "font_family": "Liberation Sans",
                                            "font_size": 52.0,
                                            "font_weight": 700,
                                            "color": {"r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0},
                                            "alignment": "center",
                                        },
                                    },
                                },
                            ],
                        }
                    ],
                },
            },
            "comp-reel": {
                "id": "comp-reel",
                "name": "Soak Reel",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 640,
                        "height": 360,
                        "background": {"r": 0.04, "g": 0.04, "b": 0.06, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": dur,
                        "tracks": [
                            {
                                "id": "track-v1",
                                "name": "Video 1",
                                "kind": "video",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-soak-1",
                                        "name": "Soak Clip",
                                        "media_id": "media-soak-video",
                                        "timeline_in": 0,
                                        "duration": dur,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 320.0,
                                            "y": 180.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            },
                            {
                                "id": "track-c1",
                                "name": "Captions",
                                "kind": "caption",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-cap-soak",
                                        "name": "Captions",
                                        "media_id": "tr-soak",
                                        "timeline_in": 0,
                                        "duration": tr_words[-1]["end"],
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 320.0,
                                            "y": 300.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            },
                        ],
                    },
                },
            },
        },
        "deliverables": {
            "deliv-carousel": {
                "id": "deliv-carousel",
                "name": "Soak Carousel",
                "composition_id": "comp-carousel",
                "format": "png",
                "width": 1080,
                "height": 1350,
            },
            "deliv-reel": {
                "id": "deliv-reel",
                "name": "Soak Reel",
                "composition_id": "comp-reel",
                "format": "mp4",
                "width": 640,
                "height": 360,
            },
        },
        "ext": {},
    }
    _write_zonda_json(dest, doc)
    return dest
