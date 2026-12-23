//! Rust reference picture server for Zonda.
//!
//! Reads one JSON request per line on standard input and answers with one JSON line:
//! `{"id":N,"ok":..}` or `{"id":N,"err":{"kind":..,"message":..}}` / `{"id":N,"bad_request":..}`.
//! It keeps one wgpu device and `SceneRenderer` for the lifetime of the process, so a run of many
//! pictures does not pay device start-up per picture.
//!
//! Operations (see `README.md` for arguments and examples):
//! - `eval`: evaluate a composition or deliverable to a scene/frame JSON.
//! - `pages`: evaluate every page of a static composition or deliverable.
//! - `audio_plan`: evaluate `eval_audio_plan` to JSON.
//! - `text`: shaped text sizes, counts and line breaks for a scene/frame.
//! - `render`: render a scene JSON or a project selection to raw RGBA8 pixels.
//! - `gpu`: report the adapter wgpu selected.

mod scene_json;
mod text_lines;

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use scene_json::{
    AudioPlanJson, CaptionLayerJson, LayerJson, Picture, TextLayerJson, VisualSourceJson,
};
use zonda_doc::{
    ColorRgba, DocError, EvaluatedCaptionLayer, EvaluatedFrame, EvaluatedScene, EvaluatedTextLayer,
    MediaStorage, Project, eval, eval_audio_plan, eval_deliverable_at, eval_deliverable_pages,
    eval_static_composition_pages, load_project_dir, sha256_bytes,
};
use zonda_media::{ColorRange, ColorSpace, decode_frame_at};
use zonda_render::{
    GuideOverlayConfig, GuideRect, OffscreenGpu, ProjectFonts, RenderError, SceneRenderer,
    Yuv420pPlaneData, YuvColorRange, YuvColorSpace, encode_png_bytes, yuv_layer_cache_key,
};
use zonda_time::Ticks;

#[derive(Deserialize)]
struct Request {
    id: u64,
    op: String,
    #[serde(default)]
    args: Map<String, Value>,
}

enum Fail {
    Domain { kind: String, message: String },
    BadRequest(String),
}

impl Fail {
    fn doc(err: DocError) -> Self {
        Self::Domain {
            kind: format!("Doc.{}", variant_name(&err)),
            message: err.to_string(),
        }
    }

    fn render(err: RenderError) -> Self {
        Self::Domain {
            kind: format!("Render.{}", variant_name(&err)),
            message: err.to_string(),
        }
    }

    fn media(err: zonda_media::MediaError) -> Self {
        Self::Domain {
            kind: format!("Media.{}", variant_name(&err)),
            message: err.to_string(),
        }
    }

    fn line_layout(message: String) -> Self {
        Self::Domain {
            kind: "Text.LineLayout".to_string(),
            message,
        }
    }
}

fn variant_name<T: std::fmt::Debug>(value: &T) -> String {
    let text = format!("{value:?}");
    text.split([' ', '{', '('])
        .next()
        .unwrap_or("Error")
        .to_string()
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Picture(Picture),
    Pages(PagesReply),
    Text(TextReply),
    Render(RenderReply),
    AudioPlan(AudioPlanJson),
    Gpu(GpuInfo),
}

#[derive(Serialize)]
struct PagesReply {
    scenes: Vec<Picture>,
}

#[derive(Serialize)]
struct TextReply {
    texts: Vec<TextMetricJson>,
}

#[derive(Serialize)]
struct TextMetricJson {
    kind: String,
    id: String,
    context: String,
    width: f32,
    height: f32,
    line_count: usize,
    glyph_count: usize,
    language: String,
    line_breaks: Vec<usize>,
    lines: Vec<String>,
}

#[derive(Serialize)]
struct RenderReply {
    width: u32,
    height: u32,
    format: &'static str,
    bytes: u64,
    sha256: String,
    out: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    png: Option<String>,
}

#[derive(Serialize)]
struct GpuInfo {
    name: String,
    vendor: u32,
    device: u32,
    driver: String,
    driver_info: String,
    backend: String,
    device_type: String,
}

struct Server {
    gpu: Option<OffscreenGpu>,
    renderer: SceneRenderer,
}

impl Server {
    fn new() -> Self {
        Self {
            gpu: None,
            renderer: SceneRenderer::new(),
        }
    }
}

fn main() -> io::Result<()> {
    let mut input = BufReader::with_capacity(1 << 16, io::stdin().lock());
    let mut out = io::BufWriter::with_capacity(1 << 16, io::stdout().lock());
    let mut server = Server::new();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return out.flush();
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(err) => {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"bad_request": format!("request is not valid JSON: {err}")})
                )?;
                out.flush()?;
                continue;
            }
        };
        let id = request.id;
        match run(&mut server, &request) {
            Ok(reply) => {
                write!(out, "{{\"id\":{id},\"ok\":")?;
                serde_json::to_writer(&mut out, &reply).map_err(io::Error::other)?;
                writeln!(out, "}}")?;
            }
            Err(Fail::Domain { kind, message }) => {
                let value = serde_json::json!({
                    "id": id,
                    "err": {"kind": kind, "message": message}
                });
                writeln!(out, "{value}")?;
            }
            Err(Fail::BadRequest(why)) => {
                let value = serde_json::json!({"id": id, "bad_request": why});
                writeln!(out, "{value}")?;
            }
        }
        if !input.buffer().contains(&b'\n') {
            out.flush()?;
        }
    }
}

fn run(server: &mut Server, request: &Request) -> Result<Reply, Fail> {
    match request.op.as_str() {
        "eval" => {
            let (canonical_dir, project) = load_project_arg(&request.args)?;
            let picture = eval_selection(&canonical_dir, &project, &request.args)?;
            Ok(Reply::Picture(picture))
        }
        "pages" => {
            let (_canonical_dir, project) = load_project_arg(&request.args)?;
            let scenes = eval_pages(&project, &request.args)?;
            Ok(Reply::Pages(PagesReply { scenes }))
        }
        "audio_plan" => {
            let (_canonical_dir, project) = load_project_arg(&request.args)?;
            let composition = str_arg(&request.args, "composition")?;
            let plan = eval_audio_plan(&project, composition).map_err(Fail::doc)?;
            Ok(Reply::AudioPlan(AudioPlanJson::from(&plan)))
        }
        "text" => {
            let (canonical_dir, project) = load_project_arg(&request.args)?;
            let picture = picture_arg(&request.args, &canonical_dir, &project)?;
            let texts = text_metrics(server, &canonical_dir, &project, &picture)?;
            Ok(Reply::Text(TextReply { texts }))
        }
        "roundtrip" => {
            let picture = supplied_picture(&request.args)?.ok_or_else(|| {
                Fail::BadRequest("roundtrip needs `scene` or `scene_file`".into())
            })?;
            Ok(Reply::Picture(picture))
        }
        "render" => {
            let (canonical_dir, project) = load_project_arg(&request.args)?;
            let picture = picture_arg(&request.args, &canonical_dir, &project)?;
            let out_path = str_arg(&request.args, "out")?.to_string();
            let png_path = opt_str_arg(&request.args, "png")?.map(str::to_string);
            let guides = parse_guides(request.args.get("guides"))?;
            let rendered =
                render_picture(server, &canonical_dir, &project, &picture, guides.as_ref())?;
            let bytes = rendered.pixels.clone();
            if let Some(parent) = Path::new(&out_path).parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|err| {
                    Fail::BadRequest(format!("cannot create output folder: {err}"))
                })?;
            }
            fs::write(&out_path, &bytes)
                .map_err(|err| Fail::BadRequest(format!("cannot write {}: {err}", out_path)))?;
            if let Some(png_path) = &png_path {
                let png = encode_png_bytes(&rendered).map_err(Fail::render)?;
                if let Some(parent) = Path::new(png_path).parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent).map_err(|err| {
                        Fail::BadRequest(format!("cannot create output folder: {err}"))
                    })?;
                }
                fs::write(png_path, png)
                    .map_err(|err| Fail::BadRequest(format!("cannot write {png_path}: {err}")))?;
            }
            Ok(Reply::Render(RenderReply {
                width: rendered.width,
                height: rendered.height,
                format: "rgba8",
                bytes: bytes.len() as u64,
                sha256: sha256_bytes(&bytes),
                out: out_path,
                png: png_path,
            }))
        }
        "gpu" => Ok(Reply::Gpu(query_gpu_info()?)),
        other => Err(Fail::BadRequest(format!("unknown op {other}"))),
    }
}

fn load_project_arg(args: &Map<String, Value>) -> Result<(PathBuf, Project), Fail> {
    let path = str_arg(args, "project")?;
    let (canonical, project) = load_project_dir(Path::new(path)).map_err(Fail::doc)?;
    Ok((canonical, project))
}

fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, Fail> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| Fail::BadRequest(format!("missing string argument `{key}`")))
}

fn opt_str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, Fail> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(Fail::BadRequest(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn t_arg(args: &Map<String, Value>) -> Result<Ticks, Fail> {
    match args.get("t") {
        None | Some(Value::Null) => Ok(Ticks::ZERO),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Ticks::new)
            .ok_or_else(|| Fail::BadRequest("argument `t` must be an integer tick count".into())),
        Some(Value::String(s)) => s
            .parse::<i64>()
            .map(Ticks::new)
            .map_err(|_| Fail::BadRequest("argument `t` must be an integer tick count".into())),
        Some(_) => Err(Fail::BadRequest(
            "argument `t` must be an integer tick count".into(),
        )),
    }
}

fn page_arg(args: &Map<String, Value>) -> Result<Option<usize>, Fail> {
    match args.get("page") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let page = n.as_u64().ok_or_else(|| {
                Fail::BadRequest("argument `page` must be a non-negative integer".into())
            })?;
            usize::try_from(page)
                .map(Some)
                .map_err(|_| Fail::BadRequest("argument `page` is too large".into()))
        }
        Some(_) => Err(Fail::BadRequest(
            "argument `page` must be a non-negative integer".into(),
        )),
    }
}

fn eval_selection(
    _canonical_dir: &Path,
    project: &Project,
    args: &Map<String, Value>,
) -> Result<Picture, Fail> {
    let page = page_arg(args)?;
    let t = t_arg(args)?;
    if let Some(deliverable_id) = opt_str_arg(args, "deliverable")? {
        if let Some(page) = page {
            let mut pages = eval_deliverable_pages(project, deliverable_id).map_err(Fail::doc)?;
            if pages.is_empty() {
                return Err(Fail::BadRequest("deliverable has no static pages".into()));
            }
            if page >= pages.len() {
                return Err(Fail::BadRequest(format!(
                    "page {page} out of range (0..{})",
                    pages.len()
                )));
            }
            return Ok(Picture::from_scene(&pages.swap_remove(page)));
        }
        let frame = eval_deliverable_at(project, deliverable_id, t).map_err(Fail::doc)?;
        return Ok(Picture::from_frame(&frame));
    }
    let composition_id = str_arg(args, "composition")?;
    if let Some(page) = page {
        let mut pages =
            eval_static_composition_pages(project, composition_id).map_err(Fail::doc)?;
        if pages.is_empty() {
            return Err(Fail::BadRequest("composition has no static pages".into()));
        }
        if page >= pages.len() {
            return Err(Fail::BadRequest(format!(
                "page {page} out of range (0..{})",
                pages.len()
            )));
        }
        return Ok(Picture::from_scene(&pages.swap_remove(page)));
    }
    let frame = eval(project, composition_id, t).map_err(Fail::doc)?;
    Ok(Picture::from_frame(&frame))
}

fn eval_pages(project: &Project, args: &Map<String, Value>) -> Result<Vec<Picture>, Fail> {
    let scenes = if let Some(deliverable_id) = opt_str_arg(args, "deliverable")? {
        eval_deliverable_pages(project, deliverable_id).map_err(Fail::doc)?
    } else {
        let composition_id = str_arg(args, "composition")?;
        eval_static_composition_pages(project, composition_id).map_err(Fail::doc)?
    };
    Ok(scenes.iter().map(Picture::from_scene).collect())
}

fn supplied_picture(args: &Map<String, Value>) -> Result<Option<Picture>, Fail> {
    if let Some(path) = opt_str_arg(args, "scene_file")? {
        let text = fs::read_to_string(path)
            .map_err(|err| Fail::BadRequest(format!("cannot read scene file {path}: {err}")))?;
        return parse_picture_text(&text).map(Some);
    }
    if let Some(value) = args.get("scene") {
        if let Value::String(text) = value {
            return parse_picture_text(text).map(Some);
        }
        let inner = value.get("ok").cloned().unwrap_or_else(|| value.clone());
        let text = serde_json::to_string(&inner)
            .map_err(|err| Fail::BadRequest(format!("scene is not serializable: {err}")))?;
        return parse_picture_text(&text).map(Some);
    }
    Ok(None)
}

fn picture_arg(
    args: &Map<String, Value>,
    canonical_dir: &Path,
    project: &Project,
) -> Result<Picture, Fail> {
    if let Some(picture) = supplied_picture(args)? {
        return Ok(picture);
    }
    eval_selection(canonical_dir, project, args)
}

fn parse_picture_text(text: &str) -> Result<Picture, Fail> {
    match serde_json::from_str::<Picture>(text) {
        Ok(picture) => Ok(picture),
        Err(direct) => {
            let value: Value = serde_json::from_str(text)
                .map_err(|_| Fail::BadRequest(format!("scene JSON is invalid: {direct}")))?;
            if let Some(inner) = value.get("ok") {
                let text = serde_json::to_string(inner)
                    .map_err(|err| Fail::BadRequest(format!("scene is not serializable: {err}")))?;
                return serde_json::from_str::<Picture>(&text)
                    .map_err(|err| Fail::BadRequest(format!("scene JSON is invalid: {err}")));
            }
            Err(Fail::BadRequest(format!("scene JSON is invalid: {direct}")))
        }
    }
}

fn parse_guides(value: Option<&Value>) -> Result<Option<GuideOverlayConfig>, Fail> {
    let Some(value) = value else { return Ok(None) };
    if value.is_null() {
        return Ok(None);
    }
    let object = value
        .as_object()
        .ok_or_else(|| Fail::BadRequest("`guides` must be an object".into()))?;
    if object.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Ok(None);
    }
    if let Some(zones) = object.get("safe_zones") {
        let zones = zones
            .as_object()
            .ok_or_else(|| Fail::BadRequest("`guides.safe_zones` must be an object".into()))?;
        let action = f32_quad_arg(zones, "action_safe")?;
        let title = f32_quad_arg(zones, "title_safe")?;
        return Ok(Some(GuideOverlayConfig::safe_zones(action, title)));
    }
    let rects = object
        .get("rects")
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::BadRequest("`guides` needs `safe_zones` or `rects`".into()))?;
    let mut out = Vec::with_capacity(rects.len());
    for rect in rects {
        let r = rect
            .as_object()
            .ok_or_else(|| Fail::BadRequest("guide rect must be an object".into()))?;
        let x = f32_field(r, "x")?;
        let y = f32_field(r, "y")?;
        let width = f32_field(r, "width")?;
        let height = f32_field(r, "height")?;
        let stroke_px = match r.get("stroke_px") {
            None | Some(Value::Null) => 2.0,
            Some(v) => v
                .as_f64()
                .filter(|n| n.is_finite())
                .map(|n| n as f32)
                .ok_or_else(|| Fail::BadRequest("guide rect stroke_px must be a finite number".into()))?,
        };
        let color = match r.get("color") {
            Some(color) => parse_color(color)?,
            None => ColorRgba::from_u8(0, 229, 255, 220),
        };
        out.push(GuideRect {
            x,
            y,
            width,
            height,
            color,
            stroke_px,
        });
    }
    Ok(Some(GuideOverlayConfig {
        enabled: true,
        rects: out,
    }))
}

fn f32_field(object: &Map<String, Value>, key: &str) -> Result<f32, Fail> {
    object
        .get(key)
        .and_then(Value::as_f64)
        .map(|n| n as f32)
        .ok_or_else(|| Fail::BadRequest(format!("missing number `{key}`")))
}

fn f32_quad_arg(object: &Map<String, Value>, key: &str) -> Result<[f32; 4], Fail> {
    let array = object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| Fail::BadRequest(format!("missing array `{key}`")))?;
    if array.len() != 4 {
        return Err(Fail::BadRequest(format!("`{key}` must have four numbers")));
    }
    let mut out = [0.0f32; 4];
    for (idx, value) in array.iter().enumerate() {
        out[idx] = value
            .as_f64()
            .map(|n| n as f32)
            .ok_or_else(|| Fail::BadRequest(format!("`{key}` must have numbers")))?;
    }
    Ok(out)
}

fn parse_color(value: &Value) -> Result<ColorRgba, Fail> {
    let object = value
        .as_object()
        .ok_or_else(|| Fail::BadRequest("color must be an object".into()))?;
    Ok(ColorRgba {
        r: f32_field(object, "r")?,
        g: f32_field(object, "g")?,
        b: f32_field(object, "b")?,
        a: f32_field(object, "a")?,
    })
}

fn text_metrics(
    server: &mut Server,
    canonical_dir: &Path,
    project: &Project,
    picture: &Picture,
) -> Result<Vec<TextMetricJson>, Fail> {
    let fonts = ProjectFonts::load(canonical_dir, project);
    server.renderer.set_project_fonts(&fonts);
    let layers: &[LayerJson] = match picture {
        Picture::Scene(scene) => &scene.layers,
        Picture::Frame(frame) => &frame.layers,
    };
    let mut out = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        let context = format!("layers[{index}]");
        collect_text_json(server, canonical_dir, project, layer, &context, &mut out)?;
    }
    Ok(out)
}

fn collect_text_json(
    server: &mut Server,
    canonical_dir: &Path,
    project: &Project,
    layer: &LayerJson,
    context: &str,
    out: &mut Vec<TextMetricJson>,
) -> Result<(), Fail> {
    match layer {
        LayerJson::Text(layer) => {
            let layer: EvaluatedTextLayer = layer.clone().into();
            collect_visual_text(
                server,
                canonical_dir,
                project,
                &VisualSourceJson::Text(TextLayerJson::from(&layer)),
                context,
                out,
            )
        }
        LayerJson::Caption(layer) => {
            let layer: EvaluatedCaptionLayer = layer.clone().into();
            collect_visual_text(
                server,
                canonical_dir,
                project,
                &VisualSourceJson::Caption(CaptionLayerJson::from(&layer)),
                context,
                out,
            )
        }
        LayerJson::Filtered(filtered) => collect_visual_text(
            server,
            canonical_dir,
            project,
            &filtered.source,
            &format!("{context}.source"),
            out,
        ),
        LayerJson::Transition(transition) => {
            collect_visual_text(
                server,
                canonical_dir,
                project,
                &transition.from.source,
                &format!("{context}.from.source"),
                out,
            )?;
            collect_visual_text(
                server,
                canonical_dir,
                project,
                &transition.to.source,
                &format!("{context}.to.source"),
                out,
            )
        }
        _ => Ok(()),
    }
}

fn collect_visual_text(
    server: &mut Server,
    canonical_dir: &Path,
    project: &Project,
    source: &VisualSourceJson,
    context: &str,
    out: &mut Vec<TextMetricJson>,
) -> Result<(), Fail> {
    match source {
        VisualSourceJson::Text(layer) => {
            let evaluated: EvaluatedTextLayer = layer.clone().into();
            let metrics = server
                .renderer
                .shape_text_layer(&evaluated)
                .map_err(Fail::render)?;
            let lines = text_lines::text_line_layout(canonical_dir, project, &evaluated)
                .map_err(Fail::line_layout)?;
            push_metric(
                "text",
                &evaluated.layer_id,
                context,
                metrics.width,
                metrics.height,
                metrics.line_count,
                metrics.glyph_count,
                metrics.language,
                lines,
                out,
            )?;
        }
        VisualSourceJson::Caption(layer) => {
            let evaluated: EvaluatedCaptionLayer = layer.clone().into();
            let metrics = server
                .renderer
                .shape_caption_layer(&evaluated)
                .map_err(Fail::render)?;
            let lines = text_lines::caption_line_layout(canonical_dir, project, &evaluated)
                .map_err(Fail::line_layout)?;
            push_metric(
                "caption",
                &evaluated.track_id,
                context,
                metrics.width,
                metrics.height,
                metrics.line_count,
                metrics.glyph_count,
                metrics.language,
                lines,
                out,
            )?;
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn push_metric(
    kind: &str,
    id: &str,
    context: &str,
    width: f32,
    height: f32,
    line_count: usize,
    glyph_count: usize,
    language: String,
    lines: text_lines::LineLayout,
    out: &mut Vec<TextMetricJson>,
) -> Result<(), Fail> {
    if lines.line_breaks.len() != line_count || lines.lines.len() != line_count {
        return Err(Fail::line_layout(format!(
            "{kind} {id}: renderer reported {line_count} lines, line layout found {}",
            lines.line_breaks.len()
        )));
    }
    out.push(TextMetricJson {
        kind: kind.to_string(),
        id: id.to_string(),
        context: context.to_string(),
        width,
        height,
        line_count,
        glyph_count,
        language,
        line_breaks: lines.line_breaks,
        lines: lines.lines,
    });
    Ok(())
}

fn render_picture(
    server: &mut Server,
    canonical_dir: &Path,
    project: &Project,
    picture: &Picture,
    guides: Option<&GuideOverlayConfig>,
) -> Result<zonda_render::RgbaImageBuffer, Fail> {
    let fonts = ProjectFonts::load(canonical_dir, project);
    server.renderer.set_project_fonts(&fonts);
    if server.gpu.is_none() {
        server.gpu = Some(OffscreenGpu::new().map_err(Fail::render)?);
    }
    let gpu = server
        .gpu
        .as_ref()
        .ok_or_else(|| Fail::BadRequest("gpu unavailable".to_string()))?;
    match picture {
        Picture::Scene(scene_json) => {
            let scene: EvaluatedScene = EvaluatedScene::from(scene_json.clone());
            gpu.render_scene_rgba_with_guides(&mut server.renderer, canonical_dir, &scene, guides)
                .map_err(Fail::render)
        }
        Picture::Frame(frame_json) => {
            let frame: EvaluatedFrame = EvaluatedFrame::from(frame_json.clone());
            server
                .renderer
                .ensure_device(gpu.device_key(), gpu.device());
            for video in frame.video_layers() {
                let path = media_asset_path(canonical_dir, video.storage, &video.asset_path);
                let decoded = decode_frame_at(&path, video.source_time).map_err(Fail::media)?;
                let key = yuv_layer_cache_key(&video.track_id, &video.clip_id);
                let color_space = match decoded.color_space {
                    ColorSpace::Bt709 => YuvColorSpace::Bt709,
                    ColorSpace::Bt601 => YuvColorSpace::Bt601,
                };
                let color_range = match decoded.color_range {
                    ColorRange::Limited => YuvColorRange::Limited,
                    ColorRange::Full => YuvColorRange::Full,
                };
                server
                    .renderer
                    .upload_yuv420p(
                        gpu.device(),
                        gpu.queue(),
                        &key,
                        Yuv420pPlaneData {
                            width: decoded.width,
                            height: decoded.height,
                            y_plane: &decoded.y_plane,
                            u_plane: &decoded.u_plane,
                            v_plane: &decoded.v_plane,
                            y_stride: decoded.y_stride,
                            uv_stride: decoded.uv_stride,
                            color_space,
                            color_range,
                        },
                    )
                    .map_err(Fail::render)?;
            }
            gpu.render_frame_rgba_with_guides(&mut server.renderer, canonical_dir, &frame, guides)
                .map_err(Fail::render)
        }
    }
}

fn media_asset_path(project_dir: &Path, storage: MediaStorage, asset_path: &str) -> PathBuf {
    match storage {
        MediaStorage::PathReference => PathBuf::from(asset_path),
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => project_dir.join(asset_path),
    }
}

fn query_gpu_info() -> Result<GpuInfo, Fail> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(request_adapter_with_fallback(&instance)).ok_or_else(|| {
            Fail::Domain {
                kind: "Gpu.NoAdapter".to_string(),
                message: "no wgpu adapter found".to_string(),
            }
        })?;
    let info = adapter.get_info();
    Ok(GpuInfo {
        name: info.name,
        vendor: info.vendor,
        device: info.device,
        driver: info.driver,
        driver_info: info.driver_info,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
    })
}

async fn request_adapter_with_fallback(instance: &wgpu::Instance) -> Option<wgpu::Adapter> {
    if let Ok(adapter) = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
    {
        return Some(adapter);
    }
    instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
            apply_limit_buckets: false,
        })
        .await
        .ok()
}
