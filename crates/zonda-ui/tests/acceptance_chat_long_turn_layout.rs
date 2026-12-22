//! Ticket #171, headless: in a long agent turn nothing in the chat pane is drawn on top of
//! anything else, the newest step stays above the composer while the turn runs, and assistant text
//! stays between the tool calls it came between.
//!
//! Every check reads Rune's element tree (`--tree`): the box a text is laid out in, extended to
//! the size its lines really take, and cut by every clipping ancestor, is where it paints. The
//! snapshot (`--snap`) then confirms that no pixel is painted outside those boxes.
#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::RgbaImage;
use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_ui::daemon::DaemonConnection;

/// Slack for sub-pixel rounding, in logical points.
const SLACK: f64 = 1.0;
const SNAP_SCALE: f64 = 2.0;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_zondad() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && Path::new(&explicit).is_file()
    {
        return PathBuf::from(explicit);
    }
    let current = std::env::current_exe().expect("current_exe");
    let dir = current.parent().expect("test binary dir");
    let profile_dir = if dir.file_name().is_some_and(|n| n == "deps") {
        dir.parent().expect("target profile dir")
    } else {
        dir
    };
    let candidate = profile_dir.join("zondad");
    if !candidate.is_file() {
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
            .current_dir(repo_root());
        if profile_dir.file_name().is_some_and(|n| n == "release") {
            cmd.arg("--release");
        }
        assert!(cmd.status().expect("build zondad").success());
    }
    assert!(candidate.is_file(), "missing {}", candidate.display());
    candidate
}

// ---------------------------------------------------------------------------------------------
// Studio: one temporary project, its daemon, and headless `zonda-ui` runs against it.
// ---------------------------------------------------------------------------------------------

struct Studio {
    tmp: TempDir,
    zondad: PathBuf,
    agent: PathBuf,
    project_dir: PathBuf,
}

struct Shot {
    trees: Vec<Tree>,
    snap: RgbaImage,
}

impl Studio {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let project = tmp.path().join("projects").join("LongTurn");
        let (project_dir, doc) =
            init_project_in_dir(&project, "Long Turn", "2026-12-21T00:00:00Z").expect("project");
        save_project_dir(&project_dir, &doc).expect("save project");
        fs::create_dir_all(project_dir.join(".zonda/cache/qa")).expect("qa cache");
        fs::create_dir_all(project_dir.join(".zonda/chats")).expect("chats dir");
        let agent = tmp.path().join("scripted-agent.sh");
        let studio = Self {
            zondad: ensure_zondad(),
            agent,
            project_dir,
            tmp,
        };
        studio.write_agent();
        studio
    }

    fn write_png(&self, name: &str, width: u32, height: u32) {
        let img = RgbaImage::from_fn(width, height, |x, y| {
            if (x * 8 / width + y * 8 / height).is_multiple_of(2) {
                image::Rgba([245, 158, 11, 255])
            } else {
                image::Rgba([56, 189, 248, 255])
            }
        });
        img.save(self.project_dir.join(".zonda/cache/qa").join(name))
            .expect("write preview png");
    }

    fn write_thread(&self, id: &str, raw: &str) {
        let path = self
            .project_dir
            .join(".zonda/chats")
            .join(format!("{id}.json"));
        fs::write(path, raw).expect("write chat thread");
    }

    /// An ACP stdio agent that answers a prompt by streaming `part-1.ndjson`, then `part-2.ndjson`
    /// and so on while they exist. Before each later part it waits for the file `gate-<part>`
    /// names, or pauses when there is no such gate. It ends the turn unless `hold-turn` exists.
    fn write_agent(&self) {
        let script = r#"#!/bin/sh
dir='DIR'
while IFS= read -r line; do
  id=${line#*\"id\":}
  id=${id%%[,\}]*}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{}}}\n' "$id" ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"sess-171"}}\n' "$id" ;;
    *'"method":"session/prompt"'*)
      cat "$dir/part-1.ndjson"
      part=2
      while [ -f "$dir/part-$part.ndjson" ]; do
        if [ -f "$dir/gate-$part" ]; then
          gate=$(cat "$dir/gate-$part")
          until [ -f "$gate" ]; do sleep 0.05; done
        else
          sleep 2
        fi
        cat "$dir/part-$part.ndjson"
        part=$((part + 1))
      done
      if [ ! -f "$dir/hold-turn" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      fi ;;
  esac
done
"#
        .replace("DIR", &self.tmp.path().to_string_lossy());
        fs::write(&self.agent, script).expect("write agent");
        fs::set_permissions(&self.agent, fs::Permissions::from_mode(0o755)).expect("chmod agent");
    }

    fn write_agent_part(&self, part: u32, updates: &[Value]) {
        let lines: String = updates
            .iter()
            .map(|update| {
                let frame = json!({
                    "jsonrpc": "2.0", "method": "session/update",
                    "params": { "sessionId": "sess-171", "update": update }
                });
                format!("{frame}\n")
            })
            .collect();
        fs::write(self.tmp.path().join(format!("part-{part}.ndjson")), lines)
            .expect("write agent part");
    }

    /// Makes the agent hold `part` back until the run `name` has captured its tree number `look`,
    /// so what the script did before that look has happened when the part arrives.
    fn gate_agent_part(&self, part: u32, name: &str, look: usize) {
        let dir = self.tmp.path();
        let tree = dir.join(format!("{name}.{look}.json"));
        fs::write(
            dir.join(format!("gate-{part}")),
            tree.to_string_lossy().as_bytes(),
        )
        .expect("write agent gate");
    }

    /// Runs the real UI headless on `thread`, driven by `script`, and returns the element tree at
    /// each time in `tree_at` followed by the one at `at`, with the snapshot taken at `at`.
    fn run(
        &self,
        name: &str,
        thread: &str,
        prompt: Option<&str>,
        script: &[Value],
        tree_at: &[f64],
        at: f64,
    ) -> Shot {
        let dir = self.tmp.path();
        let script_path = dir.join(format!("{name}.script.json"));
        fs::write(&script_path, Value::from(script.to_vec()).to_string()).expect("write script");
        let snap = dir.join(format!("{name}.png"));
        let tree = dir.join(format!("{name}.json"));
        let times: Vec<String> = tree_at.iter().map(|t| format!("{t:.3}")).collect();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zonda-ui"));
        cmd.env("ZONDA_DAEMON_BIN", &self.zondad)
            .env("ZONDA_MOCK_ACP_BIN", &self.agent)
            .arg("--script")
            .arg(&script_path)
            .arg("--snap")
            .arg(&snap)
            .arg("--tree")
            .arg(&tree)
            .args(["--tree-at", &times.join(",")])
            .args(["--fps", "60", "--at", &format!("{at:.3}")])
            .args(["--scale", &SNAP_SCALE.to_string()])
            .arg("--")
            .arg("--runtime-dir")
            .arg(dir.join("runtime"))
            .arg("--config-dir")
            .arg(dir.join("config"))
            .arg("--projects-dir")
            .arg(dir.join("projects"))
            .arg("--project")
            .arg(&self.project_dir)
            .args(["--layout", "chat-first", "--locale", "en"])
            .args(["--chat-profile", "mock", "--chat-thread", thread]);
        if let Some(prompt) = prompt {
            cmd.args(["--chat-prompt", prompt]);
        }
        let out = cmd.output().expect("run zonda-ui");
        assert!(
            out.status.success(),
            "headless run `{name}` failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut trees: Vec<Tree> = (0..tree_at.len())
            .map(|i| {
                Tree::read(
                    &dir.join(format!("{name}.{i}.json")),
                    format!("{name}@{}", times[i]),
                )
            })
            .collect();
        trees.push(Tree::read(&tree, format!("{name}@{at:.3}")));
        Shot {
            trees,
            snap: image::open(&snap).expect("open snapshot").to_rgba8(),
        }
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
            if let Ok(conn) =
                DaemonConnection::connect_existing(&self.tmp.path().join("runtime")).await
            {
                let _ = conn.shutdown().await;
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Element tree: where things paint.
// ---------------------------------------------------------------------------------------------

/// `[left, top, right, bottom]` in logical points.
#[derive(Clone, Copy, Debug)]
struct Area([f64; 4]);

impl Area {
    fn of(rect: [f64; 4]) -> Self {
        Self([rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]])
    }

    fn cut(self, by: Self) -> Self {
        let (a, b) = (self.0, by.0);
        Self([
            a[0].max(b[0]),
            a[1].max(b[1]),
            a[2].min(b[2]),
            a[3].min(b[3]),
        ])
    }

    fn is_empty(self) -> bool {
        self.0[2] - self.0[0] <= 0.0 || self.0[3] - self.0[1] <= 0.0
    }

    fn overlaps(self, other: Self) -> bool {
        let cut = self.cut(other).0;
        cut[2] - cut[0] > SLACK && cut[3] - cut[1] > SLACK
    }

    fn contains(self, other: Self) -> bool {
        let (a, b) = (self.0, other.0);
        b[0] >= a[0] - SLACK && b[1] >= a[1] - SLACK && b[2] <= a[2] + SLACK && b[3] <= a[3] + SLACK
    }
}

struct Node {
    path: String,
    key: String,
    text: String,
    is_text: bool,
    rect: Area,
    /// `rect`, grown to what the laid-out text takes, cut by every clipping ancestor.
    painted: Area,
    /// Draws something of its own other than text: a fill, a border or an icon.
    surface: bool,
}

struct Tree {
    at: String,
    nodes: Vec<Node>,
    content: Area,
}

fn four(v: &Value) -> [f64; 4] {
    let mut out = [0.0; 4];
    for (slot, n) in out.iter_mut().zip(v.as_array().expect("rect array")) {
        *slot = n.as_f64().expect("rect number");
    }
    out
}

fn is_inside(path: &str, ancestor: &str) -> bool {
    path.strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

impl Tree {
    fn read(path: &Path, at: String) -> Self {
        let raw: Value = serde_json::from_str(&fs::read_to_string(path).expect("read tree"))
            .expect("parse tree");
        assert_eq!(raw["warnings"], json!([]), "{at}: Rune warnings");
        let elements = raw["elements"].as_array().expect("elements");
        let str_of = |e: &Value, k: &str| e[k].as_str().unwrap_or_default().to_string();
        let clips: Vec<(String, Area)> = elements
            .iter()
            .filter(|e| e["clips"] == json!(true))
            .map(|e| (str_of(e, "path"), Area::of(four(&e["rect"]))))
            .collect();
        let nodes: Vec<Node> = elements
            .iter()
            .filter(|e| e["opacity"].as_f64().unwrap_or(1.0) > 0.01 && e["exiting"] != json!(true))
            .map(|e| {
                let path = str_of(e, "path");
                let rect = four(&e["rect"]);
                let mut grown = rect;
                if let Some(size) = e["textSize"].as_array() {
                    grown[2] = grown[2].max(size[0].as_f64().unwrap_or(0.0));
                    grown[3] = grown[3].max(size[1].as_f64().unwrap_or(0.0));
                }
                let painted = clips
                    .iter()
                    .filter(|(clip, _)| *clip == path || is_inside(&path, clip))
                    .fold(Area::of(grown), |area, (_, clip)| area.cut(*clip));
                let fill = str_of(e, "fill");
                Node {
                    key: str_of(e, "key"),
                    text: str_of(e, "text"),
                    is_text: e["textSize"].is_array(),
                    rect: Area::of(rect),
                    painted,
                    surface: e["role"] == json!("icon")
                        || (fill.len() == 9 && !fill.ends_with("00"))
                        || e["borderColor"].is_string(),
                    path,
                }
            })
            .collect();
        let area_of = |key: &str| {
            nodes
                .iter()
                .find(|n| n.key == key)
                .unwrap_or_else(|| panic!("{at}: missing `{key}`"))
                .rect
        };
        let content = area_of("slot-chat-content");
        let composer = area_of("slot-chat-composer");
        assert!(
            content.0[3] <= composer.0[1] + SLACK,
            "{at}: the message list {content:?} runs behind the composer {composer:?}"
        );
        Self { at, nodes, content }
    }

    fn find(&self, key: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.key == key)
    }

    fn get(&self, key: &str) -> &Node {
        self.find(key)
            .unwrap_or_else(|| panic!("{}: missing `{key}`", self.at))
    }

    /// Everything of the conversation that puts something on screen: texts, preview images, and the
    /// step, detail and preview boxes they belong to.
    fn drawn(&self) -> Vec<&Node> {
        let messages = &self.get("chat-thread-messages").path;
        self.nodes
            .iter()
            .filter(|n| is_inside(&n.path, messages))
            .filter(|n| {
                (n.is_text && !n.text.trim().is_empty())
                    || [
                        "chat-step-card-",
                        "chat-step-details-",
                        "chat-preview-card-",
                        "chat-preview-image-",
                        "chat-preview-loading-",
                        "chat-preview-error-",
                    ]
                    .iter()
                    .any(|prefix| n.key.starts_with(prefix))
            })
            .filter(|n| !n.painted.is_empty())
            .collect()
    }

    /// No two things of the conversation paint over each other, and no step or preview card paints
    /// outside its own box.
    fn assert_no_overlap(&self) {
        let drawn = self.drawn();
        let name = |n: &Node| {
            if n.key.is_empty() || n.is_text {
                format!("text {:?}", n.text.chars().take(60).collect::<String>())
            } else {
                format!("`{}`", n.key)
            }
        };
        for (i, a) in drawn.iter().enumerate() {
            for b in &drawn[i + 1..] {
                let (outer, inner) = if is_inside(&b.path, &a.path) {
                    (a, b)
                } else if is_inside(&a.path, &b.path) {
                    (b, a)
                } else {
                    assert!(
                        !a.painted.overlaps(b.painted),
                        "{}: {} at {:?} is drawn over {} at {:?}",
                        self.at,
                        name(a),
                        a.painted,
                        name(b),
                        b.painted
                    );
                    continue;
                };
                assert!(
                    outer.painted.contains(inner.painted),
                    "{}: {} paints {:?}, outside its card {} at {:?}",
                    self.at,
                    name(inner),
                    inner.painted,
                    name(outer),
                    outer.painted
                );
            }
        }
    }

    /// Asserts that everything in `expected` that is mounted sits below what precedes it, and
    /// returns which entries are mounted.
    fn assert_order(&self, expected: &[Item]) -> BTreeSet<usize> {
        let mut seen = BTreeSet::new();
        let mut last: Option<(&Item, Area)> = None;
        for (idx, item) in expected.iter().enumerate() {
            let node = match item {
                Item::Key(key) => self.find(key),
                Item::Text(marker) => self
                    .nodes
                    .iter()
                    .find(|n| n.is_text && n.text.contains(marker.as_str())),
            };
            let Some(node) = node else { continue };
            seen.insert(idx);
            if let Some((before, area)) = last {
                assert!(
                    node.rect.0[1] >= area.0[3] - SLACK,
                    "{}: {item:?} at {:?} must come after {before:?} at {area:?}",
                    self.at,
                    node.rect
                );
            }
            last = Some((item, node.rect));
        }
        seen
    }

    /// The step's whole card is on screen, between the top of the message list and the composer.
    fn assert_fully_visible(&self, key: &str) {
        let node = self.get(key);
        assert!(
            self.content.contains(node.rect),
            "{}: `{key}` at {:?} is not fully inside the message list {:?}",
            self.at,
            node.rect,
            self.content
        );
    }
}

/// One entry of a turn, top to bottom.
#[derive(Clone, Debug)]
enum Item {
    Key(String),
    /// A marker word of an assistant text segment.
    Text(String),
}

fn card(id: &str) -> Item {
    Item::Key(format!("chat-step-card-{id}"))
}

fn assert_all_seen(trees: &[Tree], expected: &[Item], what: &str) {
    let mut seen = BTreeSet::new();
    for tree in trees {
        seen.extend(tree.assert_order(expected));
    }
    let missing: Vec<&Item> = expected
        .iter()
        .enumerate()
        .filter(|(idx, _)| !seen.contains(idx))
        .map(|(_, item)| item)
        .collect();
    assert!(missing.is_empty(), "{what}: never shown: {missing:?}");
}

/// Checks the pixels of the conversation: whatever is painted lies inside the box of something the
/// tree says is there, every fully visible step title and preview image has ink, and the rest is
/// plain background.
fn assert_ink_stays_in_boxes(snap: &RgbaImage, tree: &Tree) {
    let messages = tree.get("chat-thread-messages");
    let region = messages.painted;
    let px = |v: f64| (v * SNAP_SCALE).round().max(0.0) as u32;
    let background = *snap.get_pixel(px(tree.content.0[0] + 4.0), px(region.0[3] - 6.0));
    let is_ink = |x: u32, y: u32| {
        let p = snap.get_pixel(x, y);
        (0..3).any(|c| p.0[c].abs_diff(background.0[c]) > 40)
    };

    let width = (px(region.0[2]) - px(region.0[0])) as usize;
    let height = (px(region.0[3]) - px(region.0[1])) as usize;
    let mut allowed = vec![false; width * height];
    for node in &tree.nodes {
        let draws = (node.is_text && !node.text.trim().is_empty())
            || node.surface
            || node.key.starts_with("chat-preview-image-");
        if !draws || !is_inside(&node.path, &messages.path) || node.painted.is_empty() {
            continue;
        }
        let a = node.painted.0;
        // Antialiasing and side bearings may reach a little past the box.
        let grown = Area([a[0] - 2.0, a[1] - 1.5, a[2] + 2.0, a[3] + 1.5]).cut(region);
        if grown.is_empty() {
            continue;
        }
        for y in px(grown.0[1])..px(grown.0[3]) {
            for x in px(grown.0[0])..px(grown.0[2]) {
                let at = (y - px(region.0[1])) as usize * width + (x - px(region.0[0])) as usize;
                if let Some(slot) = allowed.get_mut(at) {
                    *slot = true;
                }
            }
        }
    }
    let mut stray = 0usize;
    let mut first = None;
    for row in 0..height {
        for column in 0..width {
            let (x, y) = (
                px(region.0[0]) + column as u32,
                px(region.0[1]) + row as u32,
            );
            if !allowed[row * width + column] && is_ink(x, y) {
                stray += 1;
                first.get_or_insert((f64::from(x) / SNAP_SCALE, f64::from(y) / SNAP_SCALE));
            }
        }
    }
    assert_eq!(
        stray, 0,
        "{}: {stray} pixels are painted outside every element, the first at {first:?}",
        tree.at
    );

    let has_ink = |area: Area| {
        (px(area.0[1])..px(area.0[3])).any(|y| (px(area.0[0])..px(area.0[2])).any(|x| is_ink(x, y)))
    };
    let mut checked = 0;
    for node in tree.drawn() {
        let is_title = node.is_text && node.text.contains("STEP-");
        if (is_title || node.key.starts_with("chat-preview-image-")) && region.contains(node.rect) {
            assert!(
                has_ink(node.painted),
                "{}: nothing painted for {:?}",
                tree.at,
                node.painted
            );
            checked += 1;
        }
    }
    assert!(
        checked > 0,
        "{}: the snapshot shows no step at all",
        tree.at
    );
}

/// Compares `snap` with a golden under `tests/snapshots/`, within the cross-adapter tolerance of
/// `docs/agents/verification.md`. `ZONDA_UPDATE_GOLDENS=1` records it instead.
fn assert_matches_golden(snap: &RgbaImage, name: &str) {
    let path = repo_root().join("tests/snapshots").join(name);
    if std::env::var("ZONDA_UPDATE_GOLDENS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        snap.save(&path).expect("write snapshot golden");
    }
    let golden = image::open(&path)
        .unwrap_or_else(|err| panic!("open golden {}: {err}", path.display()))
        .to_rgba8();
    assert_eq!(snap.dimensions(), golden.dimensions(), "size of `{name}`");
    let mut max_delta = 0u8;
    let mut squares = 0.0f64;
    for (a, b) in snap.as_raw().iter().zip(golden.as_raw()) {
        let delta = a.abs_diff(*b);
        max_delta = max_delta.max(delta);
        squares += f64::from(delta).powi(2);
    }
    let mse = squares / golden.as_raw().len() as f64;
    let psnr = if mse > 0.0 {
        10.0 * (255.0f64.powi(2) / mse).log10()
    } else {
        f64::INFINITY
    };
    assert!(
        max_delta <= 2 || psnr >= 45.0,
        "snapshot `{name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
    );
}

// ---------------------------------------------------------------------------------------------
// Turns
// ---------------------------------------------------------------------------------------------

/// Tool-call titles as agents really send them (whole shell commands), plus hostile ones. Each
/// starts with a marker that must stay readable on the step's row.
fn title(idx: usize) -> String {
    let tail = match idx % 9 {
        0 => "cat > /tmp/issue.md <<'EOF'\n## What happens\n\nIn a long agent turn the rows overlap.\n\n- [ ] Step cards never overlap\n- [ ] The newest step stays visible\nEOF\ngh issue create --body-file /tmp/issue.md".to_string(),
        1 => "ls -la".to_string(),
        2 => "printf 'uno'\r\nprintf 'dos'\r\n\r\nprintf 'tres'\r\n".to_string(),
        3 => "x".repeat(4_000),
        4 => "line\u{2028}separator\u{2029}paragraph\u{85}next\u{2028}\u{2029}end".to_string(),
        5 => "words ".repeat(400),
        6 => "render_frame".to_string(),
        7 => "a\rb\u{b}c\u{c}d\n\n\n\n\n\n\n\ne".to_string(),
        _ => format!("{}\n{}", "日本語のとても長いコマンド".repeat(30), "🙂 ".repeat(200)),
    };
    format!("STEP-{idx:02} {tail}")
}

/// A completed turn built from text and steps in order, and what must be shown for it.
#[derive(Default)]
struct LongTurn {
    text: String,
    steps: Vec<Value>,
    expected: Vec<Item>,
    segments: usize,
}

impl LongTurn {
    fn say(&mut self, body: &str) {
        let marker = format!("SEGMENT-{:02}", self.segments);
        self.segments += 1;
        self.text.push_str(&format!("{marker} {body}"));
        self.expected.push(Item::Text(marker));
    }

    /// Adds a step; `previews` are PNG names under `.zonda/cache/qa/`.
    fn step(&mut self, previews: &[&str]) {
        let idx = self.steps.len();
        let id = format!("s{idx:02}");
        let raw_output = if previews.is_empty() {
            json!({ "stdout": format!("line one {idx}\nline two\n{}", "out ".repeat(80)) })
        } else {
            let renders: Vec<Value> = previews
                .iter()
                .map(|name| {
                    json!({
                        "relative_path": format!(".zonda/cache/qa/{name}"), "mime_type": "image/png",
                        "width": 1080, "height": 1350, "deliverable_id": "deliv-carousel"
                    })
                })
                .collect();
            json!({ "renders": renders })
        };
        self.steps.push(json!({
            "tool_call_id": id, "title": title(idx), "kind": "execute",
            "status": if idx % 10 == 9 { "failed" } else { "completed" },
            "raw_input": { "command": title(idx), "payload": vec!["línea uno\nlínea dos"; 6] },
            "raw_output": raw_output,
            "text_offset": self.text.len()
        }));
        self.expected.push(card(&id));
    }

    fn thread_json(&self, id: &str) -> Value {
        json!({
            "schema_version": 1, "id": id, "project_dir": "/projects/long-turn", "profile": "mock",
            "title": "Long turn",
            "created_at": "2026-12-21T10:00:00Z", "updated_at": "2026-12-21T10:30:00Z",
            "turns": [{
                "turn_id": "turn-1", "turn_index": 1, "prompt": "Render and check every slide",
                "assistant_text": self.text, "steps": self.steps, "status": "completed",
                "stop_reason": "end_turn", "started_at": "2026-12-21T10:00:00Z",
                "completed_at": "2026-12-21T10:30:00Z"
            }]
        })
    }
}

/// Accumulates a headless script: each call happens `dt` virtual seconds after the previous one,
/// and `look` records a time to capture the tree at.
#[derive(Default)]
struct Script {
    t: f64,
    events: Vec<Value>,
    looks: Vec<f64>,
}

impl Script {
    fn event(&mut self, dt: f64, mut event: Value) -> &mut Self {
        self.t += dt;
        event["t"] = json!((self.t * 1000.0).round() / 1000.0);
        self.events.push(event);
        self
    }

    fn wait_for(&mut self, key: &str) -> &mut Self {
        self.event(0.05, json!({ "type": "move", "key": key, "wait_s": 20.0 }))
    }

    fn tap(&mut self, key: &str) -> &mut Self {
        self.event(
            0.1,
            json!({ "type": "tap", "key": key, "hold": 0.02, "wait_s": 5.0 }),
        )
    }

    /// Scrolls the message list by `down` points, with the pointer over its left padding so no
    /// nested scroll area takes the wheel.
    fn scroll(&mut self, down: f64) -> &mut Self {
        self.event(
            0.1,
            json!({ "type": "wheel", "x": 272.0, "y": 300.0, "dy": -down }),
        )
    }

    fn look(&mut self, dt: f64) -> &mut Self {
        self.t += dt;
        self.looks.push(self.t);
        self
    }
}

const FAR: f64 = 1_000_000.0;

/// Scrolls from the top to past the end of a turn in steps shorter than the message list.
fn sweep(script: &mut Script, height: f64) {
    script.scroll(-FAR).look(0.1);
    let mut covered = 0.0;
    while covered < height {
        script.scroll(330.0).look(0.05);
        covered += 330.0;
    }
    script.scroll(FAR).look(0.1);
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

/// The bug as reported: a chat written by v0.3.0, whose step titles are whole multi-line shell
/// commands. It must open with every step and all text, readable at every scroll position.
#[test]
fn v0_3_0_thread_with_multiline_command_titles_shows_everything_without_overlap() {
    let studio = Studio::new();
    let raw = fs::read_to_string(repo_root().join("tests/fixtures/chat_thread_v0_3_0.json"))
        .expect("v0.3.0 fixture");
    studio.write_thread("thread-v030", &raw);
    // Two of the five previews still exist; the rest were cleaned up.
    studio.write_png("slide-1.png", 216, 270);
    studio.write_png("slide-3.png", 216, 270);

    let mut script = Script::default();
    script.wait_for("chat-turn-0").look(0.0).look(0.02);
    sweep(&mut script, 2_000.0);
    let shot = studio.run(
        "v030",
        "thread-v030",
        None,
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    for tree in &shot.trees {
        tree.assert_no_overlap();
    }

    let mut expected: Vec<Item> = (1..=12).map(|n| card(&format!("toolu_{n:02}"))).collect();
    expected.extend(
        ["V030-C", "V030-D", "V030-END"]
            .iter()
            .map(|marker| Item::Text((*marker).to_string())),
    );
    assert_all_seen(&shot.trees, &expected, "v0.3.0 thread");
    for marker in ["V030-A", "V030-B"] {
        assert!(
            shot.trees
                .iter()
                .any(|t| t.nodes.iter().any(|n| n.is_text && n.text.contains(marker))),
            "text `{marker}` of the v0.3.0 turn is never shown"
        );
    }
}

/// A finished turn of 36 steps with previews (some missing or broken), hostile titles and text in between; steps are expanded and collapsed along the way.
#[test]
fn long_turn_with_previews_and_expanded_steps_never_overlaps_and_reads_in_order() {
    let studio = Studio::new();
    studio.write_png("large.png", 1600, 1200);
    studio.write_png("wide.png", 640, 180);
    studio.write_png("tall.png", 180, 640);
    fs::write(
        studio.project_dir.join(".zonda/cache/qa/broken.png"),
        b"not a png",
    )
    .expect("write broken png");

    let mut turn = LongTurn::default();
    turn.say("I will read the project first.");
    turn.step(&[]);
    turn.step(&["large.png"]);
    turn.step(&[]);
    turn.say("Rendering all five slides for QA:\n\n- one\n- two\n\nThen `code`.");
    for group in 0..10 {
        turn.step(&[]);
        match group % 5 {
            0 => turn.step(&["wide.png", "tall.png"]),
            1 => turn.step(&["missing.png"]),
            2 => turn.step(&["broken.png"]),
            3 => turn.step(&["tall.png"]),
            _ => turn.step(&[]),
        }
        turn.step(&[]);
        turn.say(&format!("Progress note {group}, long enough to wrap over more than one line of a narrow chat pane, as real notes do."));
    }
    turn.step(&[]);
    turn.step(&[]);
    turn.step(&[]);
    turn.say("Finished.");
    assert_eq!(turn.steps.len(), 36);
    studio.write_thread("thread-long", &turn.thread_json("thread-long").to_string());

    // Expand steps at the top, sweep, expand the last steps at
    // the bottom, sweep again, collapse, sweep a last time, and end on the first preview.
    let mut script = Script::default();
    script.wait_for("chat-turn-0");
    script.look(0.0).look(0.02).look(0.02);
    script.scroll(-FAR).look(0.02);
    script.tap("chat-step-toggle-s00").look(0.05);
    script.tap("chat-step-toggle-s01").look(0.05).look(0.3);
    let first_expanded = script.looks.len() - 1;
    script.scroll(200.0).look(0.02);
    script.wait_for("chat-preview-image-s01-0").look(0.02);
    sweep(&mut script, 4_000.0);
    script.tap("chat-step-toggle-s34").look(0.05).look(0.3);
    script.scroll(FAR).look(0.05);
    script.tap("chat-step-toggle-s35").look(0.05).look(0.3);
    script.scroll(FAR).look(0.05);
    let last_expanded = script.looks.len() - 1;
    sweep(&mut script, 4_400.0);
    script.tap("chat-step-toggle-s35").look(0.05).look(0.3);
    script.scroll(FAR).look(0.05);
    let collapsed = script.looks.len() - 1;
    script.scroll(-FAR).look(0.05);
    script.tap("chat-step-toggle-s00").look(0.05);
    script.scroll(200.0);
    let shot = studio.run(
        "long",
        "thread-long",
        None,
        &script.events,
        &script.looks,
        script.t + 0.4,
    );

    for tree in &shot.trees {
        tree.assert_no_overlap();
    }
    assert_all_seen(&shot.trees, &turn.expected, "long turn");

    // Each step keeps a readable row: its marker is on it, inside the card.
    let mut titled = BTreeSet::new();
    for tree in &shot.trees {
        for (idx, _) in turn.steps.iter().enumerate() {
            let marker = format!("STEP-{idx:02}");
            let Some(card) = tree.find(&format!("chat-step-card-s{idx:02}")) else {
                continue;
            };
            if tree.nodes.iter().any(|n| {
                n.is_text
                    && n.text.contains(&marker)
                    && is_inside(&n.path, &card.path)
                    && !n.painted.is_empty()
            }) {
                titled.insert(idx);
            }
        }
    }
    assert_eq!(
        titled.len(),
        turn.steps.len(),
        "steps with a visible title: {titled:?}"
    );

    // Previews belong to their step: below its card and above the text that came after it.
    for tree in &shot.trees {
        for (idx, step) in turn.steps.iter().enumerate() {
            let renders = step["raw_output"]["renders"].as_array().map_or(0, Vec::len);
            let position = turn
                .expected
                .iter()
                .position(|item| matches!(item, Item::Key(k) if *k == format!("chat-step-card-s{idx:02}")))
                .expect("step position");
            let next_text = turn.expected[position..]
                .iter()
                .find(|item| matches!(item, Item::Text(_)))
                .expect("text after step")
                .clone();
            for n in 0..renders {
                let preview = format!("chat-preview-card-s{idx:02}-{n}");
                if tree.find(&preview).is_some() {
                    let step_card = tree.find(&format!("chat-step-card-s{idx:02}"));
                    // A preview may also live inside its step's card.
                    if step_card.is_some_and(|c| is_inside(&tree.get(&preview).path, &c.path)) {
                        tree.assert_order(&[card(&format!("s{idx:02}")), next_text.clone()]);
                    } else {
                        tree.assert_order(&[
                            card(&format!("s{idx:02}")),
                            Item::Key(preview),
                            next_text.clone(),
                        ]);
                    }
                }
            }
        }
    }

    // The run really went through the states it claims to cover.
    let details = |tree: &Tree| -> Vec<String> {
        tree.nodes
            .iter()
            .filter_map(|n| n.key.strip_prefix("chat-step-details-"))
            // The step's id alone; its scroll area derives longer keys from it.
            .filter(|id| id.len() == 3)
            .map(ToOwned::to_owned)
            .collect()
    };
    assert_eq!(details(&shot.trees[first_expanded]), ["s00", "s01"]);
    let end = &shot.trees[last_expanded];
    assert!(end.find("chat-step-details-s35").is_some());
    let end = &shot.trees[collapsed];
    assert!(end.find("chat-step-details-s35").is_none());

    // Growing and shrinking steps move the end of the conversation with them: scrolled all the
    // way down, the last words are on screen above the composer.
    let last = format!("SEGMENT-{:02}", turn.segments - 1);
    for index in [last_expanded, collapsed] {
        let tree = &shot.trees[index];
        let node = tree
            .nodes
            .iter()
            .find(|n| n.is_text && n.text.contains(&last))
            .unwrap_or_else(|| panic!("{}: `{last}` missing at the end", tree.at));
        assert!(
            tree.content.contains(node.rect),
            "{}: scrolled to the end, `{last}` at {:?} is not inside {:?}",
            tree.at,
            node.rect,
            tree.content
        );
    }

    // The snapshot: loaded preview, one expanded step, collapsed ones and text in between.
    let tree = shot.trees.last().expect("final tree");
    tree.assert_fully_visible("chat-preview-image-s01-0");
    assert_eq!(details(tree).iter().filter(|id| *id == "s01").count(), 1);
    assert_ink_stays_in_boxes(&shot.snap, tree);
    assert_matches_golden(&shot.snap, "chat_long_turn_en_golden.png");

    // And one from the middle of the turn.
    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .scroll(-FAR)
        .wait_for("chat-preview-image-s01-0")
        .scroll(900.0);
    let shot = studio.run(
        "middle",
        "thread-long",
        None,
        &script.events,
        &[script.t + 0.1],
        script.t + 0.5,
    );
    let tree = shot.trees.last().expect("final tree");
    tree.assert_no_overlap();
    assert_ink_stays_in_boxes(&shot.snap, tree);
}

fn agent_say(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

fn agent_call(id: &str, title: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute",
        "status": "in_progress", "rawInput": { "command": title }
    })
}

fn agent_done(id: &str, raw_output: Value) -> Value {
    json!({
        "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
        "rawOutput": raw_output
    })
}

/// Makes the composer show one more control. The composer is always on screen, so waiting for the
/// control waits until the UI has taken in everything the agent sent before it.
fn agent_checkpoint(ids: &[&str]) -> Value {
    let options: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "id": id, "name": id, "category": id, "type": "select", "currentValue": "one",
                "options": [{ "value": "one", "name": "One" }, { "value": "two", "name": "Two" }]
            })
        })
        .collect();
    json!({ "sessionUpdate": "config_option_update", "configOptions": options })
}

/// Sends a prompt under earlier history to an agent that takes 34 steps, pauses, takes 6 more and
/// keeps working. Captures the pane as the first batch lands, then once each batch has settled; `open_newest` then also expands the newest
/// step and captures it again.
fn run_live_turn(open_newest: bool) -> Shot {
    let studio = Studio::new();
    // Several large images, so previews near the newest step are still loading when the first
    // batch lands and finish loading (and grow) while the turn goes on.
    studio.write_png("slide-2.png", 3000, 2400);
    let qa = studio.project_dir.join(".zonda/cache/qa");
    for idx in [8, 14, 20, 26, 32, 38] {
        fs::copy(qa.join("slide-2.png"), qa.join(format!("slide-{idx}.png"))).expect("copy png");
    }
    let mut history = LongTurn::default();
    for _ in 0..30 {
        history.step(&[]);
    }
    history.say("Earlier turn.");
    // Written before steps recorded their position, as every thread open during the upgrade is.
    for step in &mut history.steps {
        step.as_object_mut()
            .expect("step object")
            .remove("text_offset");
    }
    studio.write_thread(
        "thread-live",
        &history.thread_json("thread-live").to_string(),
    );

    let render = |idx: usize| {
        json!({
            "relative_path": format!(".zonda/cache/qa/slide-{idx}.png"),
            "mime_type": "image/png", "width": 3000, "height": 2400
        })
    };
    let mut first = Vec::new();
    let mut second = Vec::new();
    for idx in 0..40 {
        let part = if idx < 34 { &mut first } else { &mut second };
        let id = format!("live-{idx:02}");
        if idx % 4 == 0 {
            part.push(agent_say(&format!("Note before step {idx}.")));
        }
        part.push(agent_call(&id, &title(idx + 1)));
        // The newest step of each part is still working.
        if idx != 33 && idx != 39 {
            let output = if idx % 6 == 2 {
                render(idx)
            } else {
                json!({ "ok": true })
            };
            part.push(agent_done(&id, output));
        }
    }
    first.push(agent_checkpoint(&["model"]));
    second.push(agent_checkpoint(&["model", "effort"]));
    studio.write_agent_part(1, &first);
    studio.write_agent_part(2, &second);
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .look(0.05)
        .look(0.75)
        .wait_for("chat-effort-picker-btn")
        .look(0.8);
    if open_newest {
        script.tap("chat-step-toggle-live-39");
    }
    studio.run(
        "live",
        "thread-live",
        Some("Now render every slide"),
        &script.events,
        &script.looks,
        script.t + 0.8,
    )
}

fn assert_newest_step_visible(tree: &Tree) {
    assert!(
        tree.find("chat-cancel-btn").is_some() && tree.find("chat-turn-1").is_some(),
        "{}: the second turn must still be running",
        tree.at
    );
    let newest = (0..40)
        .rev()
        .map(|idx| format!("chat-step-card-live-{idx:02}"))
        .find(|key| tree.find(key).is_some())
        .unwrap_or_else(|| panic!("{}: no live step is shown", tree.at));
    tree.assert_fully_visible(&newest);
    tree.assert_no_overlap();
}

/// The newest step is on screen above the composer for as long as the turn runs: when the turn
/// starts under earlier history, after previews load, and as more steps arrive.
#[test]
fn newest_step_stays_above_the_composer_while_a_long_turn_runs() {
    let shot = run_live_turn(false);
    let (landing, settled) = shot.trees.split_first().expect("trees");
    landing.assert_no_overlap();
    for tree in settled {
        assert_newest_step_visible(tree);
    }
    assert!(settled[0].find("chat-step-card-live-33").is_some());
    let last = shot.trees.last().expect("final tree");
    assert!(last.find("chat-step-card-live-39").is_some());
    assert_ink_stays_in_boxes(&shot.snap, last);
}

/// Opening the newest step while the turn runs grows it by its details; it stays on screen.
#[test]
fn newest_step_stays_above_the_composer_when_opened_mid_turn() {
    let shot = run_live_turn(true);
    let opened = shot.trees.last().expect("final tree");
    assert!(opened.find("chat-step-details-live-39").is_some());
    assert_newest_step_visible(opened);
}

/// The step cards wholly inside the message list, with where they are.
fn cards_in_view(tree: &Tree) -> Vec<(String, Area)> {
    tree.nodes
        .iter()
        .filter(|n| n.key.starts_with("chat-step-card-") && tree.content.contains(n.rect))
        .map(|n| (n.key.clone(), n.rect))
        .collect()
}

/// What the person was reading in `before` is still exactly where it was in `after`.
fn assert_reader_left_alone(before: &Tree, after: &Tree, what: &str) {
    let reading = cards_in_view(before);
    assert!(
        reading.len() >= 3,
        "{}: the person is not reading steps: {reading:?}",
        before.at
    );
    for (key, was) in reading {
        let now = after.get(&key).rect;
        assert!(
            (0..4).all(|side| (now.0[side] - was.0[side]).abs() <= SLACK),
            "{}: {what} moved `{key}` from {was:?} to {now:?} under a person who had scrolled away",
            after.at
        );
    }
    after.assert_no_overlap();
}

/// Following the newest step is for a person at the end of the conversation. One who scrolled up
/// while the turn runs stays where they are, both when the turn takes its first step and when more
/// arrive; scrolling back to the end picks the newest step up again.
#[test]
fn scrolling_up_mid_turn_is_respected_and_scrolling_back_follows_the_newest_step_again() {
    let studio = Studio::new();
    let mut history = LongTurn::default();
    for _ in 0..40 {
        history.step(&[]);
    }
    history.say("Earlier turn.");
    studio.write_thread(
        "thread-reader",
        &history.thread_json("thread-reader").to_string(),
    );

    // No previews, so nothing but the pane's own scrolling can move a card.
    let steps = |range: std::ops::Range<usize>| -> Vec<Value> {
        range
            .flat_map(|idx| {
                let id = format!("live-{idx:02}");
                [
                    agent_say(&format!("Note before step {idx}.")),
                    agent_call(&id, &title(idx)),
                ]
            })
            .collect()
    };
    let mut parts = [
        vec![agent_say("LIVE-START Looking around first.")],
        steps(0..1),
        steps(1..13),
        steps(13..25),
        steps(25..37),
    ];
    // Each part shows one composer control and takes the other away, so that waiting for the
    // control waits for that part.
    let controls = ["model", "effort"];
    for (idx, part) in parts.iter_mut().enumerate() {
        part.push(agent_checkpoint(&[controls[idx % 2]]));
        studio.write_agent_part(idx as u32 + 1, part);
    }
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let arrived = |part: usize| format!("chat-{}-picker-btn", controls[(part - 1) % 2]);
    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for(&arrived(1))
        .look(0.5);
    // Into the earlier turn before this one takes a step.
    script.scroll(-500.0).look(0.8);
    studio.gate_agent_part(2, "reader", 1);
    script.wait_for(&arrived(2)).look(0.8);
    studio.gate_agent_part(3, "reader", 2);
    script.wait_for(&arrived(3)).look(0.8);
    // Back to the end.
    script.scroll(FAR).look(0.8);
    studio.gate_agent_part(4, "reader", 4);
    script.wait_for(&arrived(4)).look(0.8);
    // And a little way up within the running turn.
    script.scroll(-150.0).look(0.8);
    studio.gate_agent_part(5, "reader", 6);
    script.wait_for(&arrived(5)).look(0.8);

    let shot = studio.run(
        "reader",
        "thread-reader",
        Some("Now render every slide"),
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    let [
        started,
        away,
        first_step,
        more_steps,
        back,
        followed,
        nudged,
        still_nudged,
        _,
    ] = shot.trees.as_slice()
    else {
        panic!("expected 9 trees, got {}", shot.trees.len());
    };
    for tree in &shot.trees {
        assert!(
            tree.find("chat-cancel-btn").is_some(),
            "{}: the turn must still be running",
            tree.at
        );
    }

    // The person sees their turn start, then scrolls up into the earlier one.
    let start = |tree: &Tree| {
        tree.nodes
            .iter()
            .any(|n| n.is_text && n.text.contains("LIVE-START") && !n.painted.is_empty())
    };
    assert!(start(started) && !start(away));
    assert_reader_left_alone(away, first_step, "the turn's first step");
    assert_reader_left_alone(away, more_steps, "a later step");

    let newest = |tree: &Tree, idx: usize| {
        assert_newest_step_visible(tree);
        tree.assert_fully_visible(&format!("chat-step-card-live-{idx:02}"));
    };
    newest(back, 12);
    newest(followed, 24);

    assert!(
        !cards_in_view(nudged)
            .iter()
            .any(|(key, _)| key == "chat-step-card-live-24"),
        "{}: the newest step must be scrolled out of view",
        nudged.at
    );
    assert_reader_left_alone(nudged, still_nudged, "a later step");
}

/// The header of a reply sits just under the top of the message list, so the reply reads from its
/// start, while its end is still far below.
fn assert_long_reply_shown_from_its_start(tree: &Tree, turn_idx: usize, when: &str) {
    let height = |area: Area| area.0[3] - area.0[1];
    let reply = tree.get(&format!("chat-turn-reply-{turn_idx}")).rect;
    assert!(
        height(reply) > 3.0 * height(tree.content),
        "{}: the reply at {reply:?} must be several screens long",
        tree.at
    );
    let key = format!("chat-turn-reply-header-{turn_idx}");
    let header = tree.get(&key).rect;
    let below_top = header.0[1] - tree.content.0[1];
    assert!(
        tree.content.contains(header) && below_top <= 40.0,
        "{}: {when}, `{key}` at {header:?} is not at the top of the message list {:?}",
        tree.at,
        tree.content
    );
}

/// A long reply without steps is there to be read from its start. That holds while it streams in,
/// and also when the pane picks the turn up with the whole reply already there, as it does when the
/// person comes back from another tab. The turn's first step then comes into view as always.
#[test]
fn long_text_only_reply_is_shown_from_its_start_also_when_picked_up_with_the_text_already_there() {
    let studio = Studio::new();
    let mut history = LongTurn::default();
    for _ in 0..40 {
        history.step(&[]);
    }
    history.say("Earlier turn.");
    studio.write_thread(
        "thread-reply",
        &history.thread_json("thread-reply").to_string(),
    );

    // The turn is on screen before its long reply arrives, whatever the speed of the machine.
    studio.write_agent_part(
        1,
        &[agent_say("Here it is.\n\n"), agent_checkpoint(&["model"])],
    );
    let mut reply: Vec<Value> = (0..80)
        .map(|n| {
            agent_say(&format!(
                "Paragraph {n} of a long answer, with enough words in it to wrap over more than one line of a narrow chat pane.\n\n"
            ))
        })
        .collect();
    reply.push(agent_checkpoint(&["effort"]));
    studio.write_agent_part(2, &reply);
    studio.write_agent_part(
        3,
        &[
            agent_call("live-00", &title(0)),
            agent_checkpoint(&["model"]),
        ],
    );
    studio.gate_agent_part(2, "reply", 0);
    studio.gate_agent_part(3, "reply", 2);
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .look(0.5)
        .wait_for("chat-effort-picker-btn")
        .look(0.8)
        .tap("chat-tab-copy")
        // The other tab is really on screen before going back.
        .wait_for("copy-doc-editor-header")
        .tap("chat-tab-chat")
        .look(0.8)
        .wait_for("chat-model-picker-btn")
        .look(0.8);
    let shot = studio.run(
        "reply",
        "thread-reply",
        Some("Explain the project"),
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    let [_, streamed, back, first_step, _] = shot.trees.as_slice() else {
        panic!("expected 5 trees, got {}", shot.trees.len());
    };
    for tree in [streamed, back] {
        assert!(
            tree.find("chat-cancel-btn").is_some() && tree.find("chat-step-card-live-00").is_none(),
            "{}: the turn must still be running, without steps",
            tree.at
        );
        tree.assert_no_overlap();
    }

    assert_long_reply_shown_from_its_start(streamed, 1, "after the reply arrived");
    assert_long_reply_shown_from_its_start(back, 1, "back from another tab");

    assert_newest_step_visible(first_step);
    first_step.assert_fully_visible("chat-step-card-live-00");
}

/// A person who scrolls up and then back to the end before the turn takes its first step is
/// following it again, so that step comes into view even below more than a pane of text.
#[test]
fn scrolling_away_and_back_before_the_first_step_still_brings_that_step_into_view() {
    let studio = Studio::new();
    let mut history = LongTurn::default();
    for _ in 0..40 {
        history.step(&[]);
    }
    history.say("Earlier turn.");
    studio.write_thread(
        "thread-return",
        &history.thread_json("thread-return").to_string(),
    );

    studio.write_agent_part(
        1,
        &[agent_say("Here it is.\n\n"), agent_checkpoint(&["model"])],
    );
    let mut reply: Vec<Value> = (0..30)
        .map(|n| {
            agent_say(&format!(
                "Paragraph {n} of what the agent has to say first.\n\n"
            ))
        })
        .collect();
    reply.push(agent_checkpoint(&["effort"]));
    studio.write_agent_part(2, &reply);
    studio.write_agent_part(
        3,
        &[
            agent_call("live-00", &title(0)),
            agent_checkpoint(&["model"]),
        ],
    );
    studio.gate_agent_part(2, "return", 2);
    studio.gate_agent_part(3, "return", 3);
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .look(0.5)
        .scroll(-200.0)
        .look(0.8)
        .scroll(FAR)
        .look(0.8)
        .wait_for("chat-effort-picker-btn")
        .look(0.8)
        .wait_for("chat-model-picker-btn")
        .look(0.8);
    let shot = studio.run(
        "return",
        "thread-return",
        Some("Explain the project"),
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    let [started, away, returned, written, first_step, _] = shot.trees.as_slice() else {
        panic!("expected 6 trees, got {}", shot.trees.len());
    };

    let header = |tree: &Tree| tree.get("chat-turn-reply-header-1").rect;
    let in_view = |tree: &Tree| tree.content.contains(header(tree));
    assert!(
        in_view(started) && !in_view(away) && in_view(returned),
        "the person scrolls the reply out of view and back: {:?}, {:?}, {:?}",
        header(started),
        header(away),
        header(returned)
    );
    let reply = written.get("chat-turn-reply-1").rect;
    assert!(
        reply.0[3] - reply.0[1] > written.content.0[3] - written.content.0[1],
        "{}: the text before the first step must be taller than the pane: {reply:?}",
        written.at
    );
    assert!(written.find("chat-step-card-live-00").is_none());

    assert_newest_step_visible(first_step);
    first_step.assert_fully_visible("chat-step-card-live-00");
}

/// Previews that arrive for steps above the view must not push away what a person who scrolled up
/// is reading.
#[test]
fn previews_arriving_above_a_reader_do_not_move_what_they_are_reading() {
    let studio = Studio::new();
    studio.write_png("slide.png", 320, 240);
    studio.write_thread(
        "thread-above",
        &LongTurn::default().thread_json("thread-above").to_string(),
    );

    // Calls made in parallel, whose results come later.
    let mut calls: Vec<Value> = (0..40)
        .map(|idx| agent_call(&format!("live-{idx:02}"), &title(idx)))
        .collect();
    calls.push(agent_checkpoint(&["model"]));
    studio.write_agent_part(1, &calls);
    // One result at a time, each after a look: while a script waits, Rune commits changes without
    // drawing them, which no window does, so what follows a change must not land in the same wait.
    let rendered = [1, 3, 4];
    let controls = ["effort", "model"];
    for (n, idx) in rendered.iter().enumerate() {
        let part = n as u32 + 2;
        let result = agent_done(
            &format!("live-{idx:02}"),
            json!({
                "relative_path": ".zonda/cache/qa/slide.png", "mime_type": "image/png",
                "width": 320, "height": 240
            }),
        );
        studio.write_agent_part(part, &[result, agent_checkpoint(&[controls[n % 2]])]);
        studio.gate_agent_part(part, "above", n);
    }
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .scroll(-300.0)
        .look(0.8);
    for n in 0..rendered.len() {
        script
            .wait_for(&format!("chat-{}-picker-btn", controls[n % 2]))
            .look(0.8);
    }
    let shot = studio.run(
        "above",
        "thread-above",
        Some("Render every slide"),
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    let (before, after) = shot.trees.split_first().expect("trees");
    for idx in rendered {
        let step = before.get(&format!("chat-step-card-live-{idx:02}")).rect;
        assert!(
            step.0[3] < before.content.0[1],
            "{}: step {idx} at {step:?} must be above the view",
            before.at
        );
        assert!(
            before
                .find(&format!("chat-preview-card-live-{idx:02}-0"))
                .is_none()
        );
    }
    let newest = before.get("chat-step-card-live-39").rect;
    assert!(
        newest.0[1] > before.content.0[3],
        "{}: the person must be in the middle of the turn, not at its end: {newest:?}",
        before.at
    );
    for (n, tree) in after.iter().enumerate() {
        for idx in rendered.iter().take(n + 1) {
            tree.get(&format!("chat-preview-card-live-{idx:02}-0"));
        }
        assert_reader_left_alone(before, tree, "a preview above the view");
    }
}

/// A file that whoever opens it has to wait for, until it is released: a Linux write lease, which
/// holds up every `open` of the file. It keeps a preview loading for as long as a test needs.
#[cfg(target_os = "linux")]
struct HeldFile(fs::File);

#[cfg(target_os = "linux")]
impl HeldFile {
    /// `fcntl` command that picks the lease signal; the `libc` crate does not name it.
    const F_SETSIG: libc::c_int = 10;

    fn hold(path: &Path) -> Self {
        let file = fs::File::open(path).expect("open file to hold");
        assert!(
            // The kernel announces a waiting reader with a signal; SIGURG is ignored by default.
            Self::control(&file, Self::F_SETSIG, libc::SIGURG).is_ok(),
            "choose the lease signal"
        );
        // A process another test is just starting may still share the descriptor that wrote the
        // file, for an instant.
        for _ in 0..200 {
            match Self::control(&file, libc::F_SETLEASE, libc::F_WRLCK as libc::c_int) {
                Ok(()) => return Self(file),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(err) => panic!("hold {}: {err}", path.display()),
            }
        }
        panic!("{} stays open elsewhere", path.display());
    }

    fn release(self) {
        Self::control(&self.0, libc::F_SETLEASE, libc::F_UNLCK as libc::c_int)
            .expect("release held file");
    }

    fn control(file: &fs::File, command: libc::c_int, arg: libc::c_int) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open for the whole call, and F_SETSIG and F_SETLEASE take an
        // integer, so no memory is shared with the kernel.
        let result = unsafe { libc::fcntl(file.as_raw_fd(), command, arg) };
        if result == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
}

/// A preview takes the same room while it loads, once it has loaded and when it turns out to be
/// unavailable, so nothing around it moves when that is settled.
#[cfg(target_os = "linux")]
#[test]
fn preview_keeps_its_height_from_loading_to_loaded_or_unavailable() {
    let studio = Studio::new();
    studio.write_png("good.png", 320, 240);
    let qa = studio.project_dir.join(".zonda/cache/qa");
    fs::write(qa.join("bad.png"), b"not a png").expect("write broken png");
    let held = [qa.join("good.png"), qa.join("bad.png")].map(|path| HeldFile::hold(&path));
    studio.write_thread(
        "thread-height",
        &LongTurn::default().thread_json("thread-height").to_string(),
    );

    let ids = ["good", "bad", "after"];
    let mut updates: Vec<Value> = ids
        .iter()
        .map(|id| agent_call(id, &format!("STEP {id}")))
        .collect();
    for id in ["good", "bad"] {
        updates.push(agent_done(
            id,
            json!({
                "relative_path": format!(".zonda/cache/qa/{id}.png"), "mime_type": "image/png",
                "width": 320, "height": 240
            }),
        ));
    }
    updates.push(agent_checkpoint(&["model"]));
    studio.write_agent_part(1, &updates);
    fs::write(studio.tmp.path().join("hold-turn"), b"").expect("hold the turn open");

    let mut script = Script::default();
    script
        .wait_for("chat-turn-0")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .look(0.5)
        // Previews load one after the other, so both are settled once the second one is.
        .wait_for("chat-preview-error-bad-0")
        .look(0.5);
    // The files can be read only after the loading previews have been captured.
    let captured = studio.tmp.path().join("height.0.json");
    let release = std::thread::spawn(move || {
        for _ in 0..3_000 {
            if captured.is_file() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        held.into_iter().for_each(HeldFile::release);
    });
    let shot = studio.run(
        "height",
        "thread-height",
        Some("Render the slides"),
        &script.events,
        &script.looks,
        script.t + 0.1,
    );
    release.join().expect("release the held files");
    let [loading, settled, _] = shot.trees.as_slice() else {
        panic!("expected 3 trees, got {}", shot.trees.len());
    };

    let height = |tree: &Tree, key: &str| {
        let rect = tree.get(key).rect;
        rect.0[3] - rect.0[1]
    };
    let waiting = height(loading, "chat-preview-loading-good-0");
    assert_eq!(waiting, height(loading, "chat-preview-loading-bad-0"));
    let loaded = height(settled, "chat-preview-image-good-0");
    let unavailable = height(settled, "chat-preview-error-bad-0");
    assert!(
        (waiting - loaded).abs() <= SLACK,
        "a preview is {waiting} pt high while it loads and {loaded} pt once it has loaded"
    );
    assert!(
        (waiting - unavailable).abs() <= SLACK,
        "a preview is {waiting} pt high while it loads and {unavailable} pt when it is unavailable"
    );
    for id in ids {
        let key = format!("chat-step-card-{id}");
        let (was, now) = (loading.get(&key).rect, settled.get(&key).rect);
        assert!(
            (0..4).all(|side| (was.0[side] - now.0[side]).abs() <= SLACK),
            "`{key}` moved from {was:?} to {now:?} when the previews settled"
        );
    }
    loading.assert_no_overlap();
    settled.assert_no_overlap();
}

/// Marks stacked on a letter reach far above and below its line. The element tree does not know
/// that ink, so this compares pixels: a step whose title has them looks different from one with a
/// plain title only inside its own row.
#[test]
fn stacked_marks_in_a_step_title_paint_only_inside_its_own_row() {
    let rows = 12;
    let stacked = BTreeMap::from([
        (4, format!("STEP-04 a{} end", "\u{301}".repeat(40))),
        (8, format!("STEP-08 a{} end", "\u{323}".repeat(40))),
    ]);
    let run = |hostile: bool| {
        let studio = Studio::new();
        let mut turn = LongTurn::default();
        for idx in 0..rows {
            turn.step(&[]);
            let title = stacked.get(&idx).filter(|_| hostile);
            turn.steps[idx]["title"] = match title {
                Some(title) => json!(title),
                None => json!(format!("STEP-{idx:02} a end")),
            };
        }
        turn.say("Finished.");
        studio.write_thread(
            "thread-marks",
            &turn.thread_json("thread-marks").to_string(),
        );
        let mut script = Script::default();
        script.wait_for("chat-turn-0").scroll(FAR).look(0.5);
        studio.run(
            "marks",
            "thread-marks",
            None,
            &script.events,
            &script.looks,
            script.t + 0.1,
        )
    };
    let (plain, hostile) = (run(false), run(true));
    let tree = hostile.trees.last().expect("final tree");
    let plain_tree = plain.trees.last().expect("final tree");
    tree.assert_no_overlap();

    let own_rows: Vec<Area> = stacked
        .keys()
        .map(|idx| {
            let key = format!("chat-step-card-s{idx:02}");
            tree.assert_fully_visible(&key);
            let (row, same) = (tree.get(&key).rect, plain_tree.get(&key).rect);
            assert!(
                (0..4).all(|side| (row.0[side] - same.0[side]).abs() <= SLACK),
                "`{key}` is at {row:?}, and at {same:?} with a plain title"
            );
            row
        })
        .collect();
    assert_eq!(plain.snap.dimensions(), hostile.snap.dimensions());
    let mut stray = 0usize;
    let mut first = None;
    for (x, y, pixel) in hostile.snap.enumerate_pixels() {
        let (px, py) = (
            (f64::from(x) + 0.5) / SNAP_SCALE,
            (f64::from(y) + 0.5) / SNAP_SCALE,
        );
        let own = own_rows
            .iter()
            .any(|row| (row.0[0]..row.0[2]).contains(&px) && (row.0[1]..row.0[3]).contains(&py));
        let expected = plain.snap.get_pixel(x, y);
        if !own && (0..4).any(|c| pixel.0[c].abs_diff(expected.0[c]) > 2) {
            stray += 1;
            first.get_or_insert((px, py));
        }
    }
    assert_eq!(
        stray, 0,
        "stacked marks change {stray} pixels outside their own rows {own_rows:?}, the first at {first:?}"
    );
}

/// Text the agent writes between tool calls is shown between them, as the turn streams and again
/// when a new window loads the thread the daemon saved.
#[test]
fn text_between_tool_calls_keeps_its_place_live_and_after_a_reload() {
    let studio = Studio::new();
    studio.write_png("slide.png", 320, 240);
    let updates = [
        agent_call("o1", "STEP-01 inspect"),
        agent_done("o1", json!({ "ok": true })),
        agent_say("NOTE-A Rendering «all» "),
        agent_say("slides for QA ✓:"),
        agent_call("o2", "STEP-02 render"),
        agent_call("o3", "STEP-03 cat <<'EOF'\nbody\nEOF"),
        agent_done(
            "o2",
            json!({ "relative_path": ".zonda/cache/qa/slide.png", "mime_type": "image/png" }),
        ),
        agent_say("NOTE-B All slides look right."),
        agent_done("o3", json!({ "ok": true })),
        agent_call("o4", "STEP-04 export"),
        agent_done("o4", json!({ "ok": true })),
        agent_say("NOTE-C Done."),
        agent_checkpoint(&["model"]),
    ];
    studio.write_agent_part(1, &updates);
    let expected = [
        card("o1"),
        Item::Text("NOTE-A".to_string()),
        card("o2"),
        card("o3"),
        Item::Text("NOTE-B".to_string()),
        card("o4"),
        Item::Text("NOTE-C".to_string()),
    ];

    let mut live = Script::default();
    live.wait_for("chat-send-btn")
        .tap("chat-send-btn")
        .wait_for("chat-model-picker-btn")
        .wait_for("chat-send-btn")
        .look(0.3);
    let shot = studio.run(
        "order-live",
        "thread-order",
        Some("Render the slides"),
        &live.events,
        &live.looks,
        live.t + 0.3,
    );
    assert_all_seen(&shot.trees, &expected, "live turn");
    for tree in &shot.trees {
        tree.assert_no_overlap();
        for joined in [["NOTE-A", "NOTE-B"], ["NOTE-B", "NOTE-C"]] {
            assert!(
                !tree
                    .nodes
                    .iter()
                    .any(|n| n.is_text && joined.iter().all(|m| n.text.contains(m))),
                "{}: {joined:?} are merged into one text",
                tree.at
            );
        }
    }

    let saved = fs::read_to_string(studio.project_dir.join(".zonda/chats/thread-order.json"))
        .expect("the daemon persisted the turn");
    assert_eq!(
        saved.matches("NOTE-B").count(),
        1,
        "text is stored once: {saved}"
    );

    let mut reload = Script::default();
    reload.wait_for("chat-turn-0").look(0.3);
    let shot = studio.run(
        "order-reload",
        "thread-order",
        None,
        &reload.events,
        &reload.looks,
        reload.t + 0.3,
    );
    assert_all_seen(&shot.trees, &expected, "reloaded turn");
    for tree in &shot.trees {
        tree.assert_no_overlap();
    }
}

/// `.zonda/chats/` files are untrusted: positions that make no sense must not crash the UI or hide
/// a step or any text.
#[test]
fn hostile_step_positions_in_a_chat_file_still_show_every_step_and_all_text() {
    let studio = Studio::new();
    let text = "HEAD-MARK «é✓🙂»\n\nTAIL-MARK end.";
    let offsets = BTreeMap::from([
        ("h0", json!(u64::MAX)),
        ("h1", json!(0)),
        ("h2", json!(12)),
        ("h3", Value::Null),
        ("h4", json!(9_999)),
        ("h5", json!(13)),
    ]);
    let mut turn = LongTurn {
        text: text.to_string(),
        ..LongTurn::default()
    };
    let steps: Vec<Value> = offsets
        .iter()
        .enumerate()
        .map(|(idx, (id, offset))| {
            json!({
                "tool_call_id": id, "title": title(idx), "status": "completed",
                "text_offset": offset
            })
        })
        .collect();
    turn.steps = steps;
    studio.write_thread(
        "thread-hostile",
        &turn.thread_json("thread-hostile").to_string(),
    );

    let mut script = Script::default();
    script.wait_for("chat-turn-0").look(0.1);
    let shot = studio.run(
        "hostile",
        "thread-hostile",
        None,
        &script.events,
        &script.looks,
        script.t + 0.2,
    );
    for tree in &shot.trees {
        tree.assert_no_overlap();
        tree.assert_order(&[
            card("h0"),
            card("h1"),
            card("h2"),
            card("h3"),
            card("h4"),
            card("h5"),
        ]);
        for id in offsets.keys() {
            assert!(
                tree.find(&format!("chat-step-card-{id}")).is_some(),
                "step {id} is hidden"
            );
        }
        for marker in ["HEAD-MARK", "TAIL-MARK"] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|n| n.is_text && n.text.contains(marker)),
                "{}: text `{marker}` is hidden",
                tree.at
            );
        }
    }
}
