//! What Rust decides about texts, for `run` to compare with main.blood:
//!
//! oracle expand CASES OUT                    one line for every case and width
//! oracle answer EXPANDED OUT PICTURES [DIR]  the same as `text answer` in main.blood
//! oracle effects OUT                         the same as `text effects`
//! oracle golden EXPANDED STEP OUT            every STEPth case and a hash of its layout
//! oracle random SEED COUNT OUT [FAMILY..]    made-up cases, always the same for a seed
//! oracle scripts SEED COUNT OUT [SCRIPT=FAMILY..]  made-up cases, each in one of 12 scripts
//! oracle texts DIR OUT                       every text the Project in DIR shows at any time
//! oracle project DIR [--rename] FONT..       makes a Project that owns these fonts
//! oracle bench EXPANDED NAME RUNS [DIR]      time to lay out one case, and to draw it too
//!
//! DIR is a Project folder whose fonts are used.
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use text_parity::{Answer, Engine, ProjectFonts, Random, cases, effects, fnv};
use text_parity::{imported_font, measure_text};
use zonda_doc::{
    EvaluatedCaptionLayer, EvaluatedLayer, EvaluatedTextLayer, EvaluatedVisualSource, FontUsage,
    MediaKind, TextAlignment, eval, eval_deliverable_at, eval_deliverable_pages,
    eval_static_composition_pages,
};
use zonda_time::{TICKS_PER_SECOND, Ticks};

fn bits(v: f32) -> String {
    format!(" {:08x}", v.to_bits())
}

/// The layout as text, with the bits of every number. `describe` in main.blood writes the same.
fn describe(answer: &Answer) -> String {
    let mut text = String::new();
    writeln!(text, "box{}{}", bits(answer.width), bits(answer.height)).unwrap();
    for line in &answer.lines {
        let numbers = [line.baseline, line.offset, line.advance, line.hanging].map(bits);
        writeln!(text, "line {} {}{}", line.start, line.end, numbers.concat()).unwrap();
        for run in &line.runs {
            writeln!(text, "run {}{}", run.font, bits(run.size)).unwrap();
            for g in &run.glyphs {
                writeln!(text, "g {}{}{}", g.id, bits(g.x), bits(g.y)).unwrap();
            }
        }
    }
    text
}

fn answer(expanded: &str, out: &str, pictures: &str, dir: Option<&str>) {
    let (opened, fonts) = cases::open(dir);
    let (mut text, mut bytes) = (String::new(), Vec::new());
    if let Some((dir, project)) = &opened {
        for media in project.media.values().filter(|m| m.kind == MediaKind::Font) {
            let font = imported_font(dir, project, media).expect("a font");
            let usage = match font.usage {
                FontUsage::Used => "used",
                FontUsage::Shadowed => "shadowed",
                FontUsage::NotLoaded => "not-loaded",
            };
            let replaces = font.replaces.join(",");
            writeln!(
                text,
                "font {} {usage} {replaces} {}",
                media.id, font.family_name
            )
            .unwrap();
        }
    }
    let mut engine = Engine::new(&fonts);
    for case in cases::read(&std::fs::read_to_string(expanded).expect("cases")) {
        writeln!(text, "case {}", case.name).unwrap();
        let layer = &case.layer;
        let answer = match engine.layout(layer) {
            Ok(answer) => answer,
            Err(error) => {
                writeln!(text, "refused {error}").unwrap();
                continue;
            }
        };
        text += &describe(&answer);
        let measured =
            measure_text(&layer.text, &layer.language, &layer.style, &fonts).expect("size");
        let [size, bounds] = [&measured.size[..], &measured.visual_bounds[..]]
            .map(|numbers| numbers.iter().map(|v| bits(*v)).collect::<String>());
        writeln!(text, "measured{size}{bounds}").unwrap();
        if let Some(fallback) = measured.font_fallback {
            writeln!(text, "fallback {}", fallback.resolved).unwrap();
        }
        match engine.picture(layer) {
            Ok(Some(p)) => {
                let place = [p.offset_x, p.offset_y].map(|v| v as i64);
                writeln!(
                    text,
                    "picture {} {} {} {}",
                    p.width, p.height, place[0], place[1]
                )
                .unwrap();
                bytes.extend_from_slice(&p.rgba8);
            }
            Ok(None) => writeln!(text, "picture none").unwrap(),
            Err(error) => writeln!(text, "not drawn {error}").unwrap(),
        }
    }
    std::fs::write(out, text).expect("write");
    std::fs::write(pictures, bytes).expect("write");
}

fn golden(expanded: &str, step: usize, out: &str) {
    let mut engine = Engine::new(&ProjectFonts::default());
    let source = std::fs::read_to_string(expanded).expect("cases");
    let mut text = String::new();
    for (line, case) in source.lines().zip(cases::read(&source)).step_by(step) {
        let answer = engine.layout(&case.layer).expect("layout");
        writeln!(text, "{line}\t{:016x}", fnv(describe(&answer).as_bytes())).unwrap();
    }
    std::fs::write(out, text).expect("write");
}

fn bench(expanded: &str, name: &str, runs: usize, dir: Option<&str>) {
    let cases = cases::read(&std::fs::read_to_string(expanded).expect("cases"));
    let case = cases
        .iter()
        .find(|c| c.name == name)
        .expect("a case of that name");
    let mut engine = Engine::new(&cases::open(dir).1);
    let (mut layouts, mut both) = (Vec::new(), Vec::new());
    for _ in 0..runs {
        let start = Instant::now();
        std::hint::black_box(engine.layout(&case.layer).expect("layout"));
        layouts.push(start.elapsed());
        let start = Instant::now();
        let _ = std::hint::black_box(engine.picture(&case.layer).expect("picture"));
        both.push(start.elapsed());
    }
    layouts.sort();
    both.sort();
    println!(
        "{name}: layout {:.3} ms, layout and picture {:.3} ms (medians of {runs}; worst {:.3} and {:.3})",
        layouts[runs / 2].as_secs_f64() * 1e3,
        both[runs / 2].as_secs_f64() * 1e3,
        layouts[runs - 1].as_secs_f64() * 1e3,
        both[runs - 1].as_secs_f64() * 1e3,
    );
}

/// Characters by what they stress. Each case mixes a few of these.
const ALPHABETS: [&str; 14] = [
    "etaoin shrdlu ETAOIN fi fl ff AVTo.",
    "áéíóúñü¿¡çàèß ÁÉÑ",
    " \t\u{a0}\u{3000}\u{200b}\u{2009}\u{202f}",
    "\n\r\u{2028}\u{2029}\u{b}\u{c}\u{85}",
    "()[]{}<>«»“”‘’\"'/\\|-–—…!?.,:;%$€#@&*+=~",
    "0123456789",
    "אבגדהוזחטיכלם ְִֵַ",
    "ابتثجحخد ٠١٢٣ ًٌٍ، ؟",
    "\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}",
    "漢字今天、。「」ァィゥーかなカナ々〜！？한국어",
    "😀🎉👨👩👧🏽🇦🇷❤☺\u{200d}\u{fe0f}\u{fe0e}\u{20e3}",
    "\u{301}\u{303}\u{308}\u{323}\u{302}\u{34f}\u{ad}\u{2060}\u{feff}\u{200c}",
    "ไทยภาษาລາວខ្មែរမြန်မာ",
    "नमस्तेक्षत्रिॐ தமிழ் తెలుగు ᭄ᬓ᭄ᬱ ꦏ꧀ꦱ",
];

const FAMILIES: [&str; 5] = [
    "sans-serif",
    "serif",
    "monospace",
    "Liberation Sans",
    "Nothing",
];

fn random(seed: u64, count: usize, out: &str, families: &[&str]) {
    let mut r = Random(seed);
    let mut text = String::new();
    for i in 0..count {
        let kinds: Vec<Vec<char>> = (0..1 + r.below(4))
            .map(|_| r.pick(&ALPHABETS).chars().collect())
            .collect();
        // One case in eight takes characters from all of Unicode.
        let anywhere = r.below(8) == 0;
        let mut words = String::new();
        for _ in 0..1 + r.below(60) {
            let kind = r.pick(&kinds).clone();
            let mut c = *r.pick(&kind);
            if anywhere && r.below(3) == 0 {
                c = char::from_u32(1 + r.below(0x1_ffff) as u32).unwrap_or('x');
            }
            words.push(c);
            if r.below(7) == 0 {
                words.push(' ');
            }
        }
        let family = r.pick(families);
        text += &made_up(&mut r, &format!("random-{seed}-{i}"), family, "en", &words);
    }
    std::fs::write(out, text).expect("write");
}

/// A case with this text in a made-up size, weight, width and alignment.
fn made_up(r: &mut Random, name: &str, family: &str, language: &str, text: &str) -> String {
    let width = if r.below(6) == 0 {
        "-".into()
    } else {
        (10 + r.below(600)).to_string()
    };
    let size = r.pick(&["9", "16", "21.3", "32", "57"]);
    let weight = r.pick(&["300", "400", "700"]);
    let align = r.pick(&["left", "center", "right", "start", "end"]);
    let text = cases::escape(text);
    format!("{name}\t{family}\t{size}\t{weight}\t{align}\t{width}\t{language}\t{text}\n")
}

/// Name, language and words. The words are joined with spaces, or with nothing where the script has
/// none between words, and mixed with characters made up from the same script's block.
const SCRIPTS: [(&str, &str, &str, (u32, u32)); 12] = [
    (
        "latin",
        "es",
        "Zonda office fluffy AVATAR WAVE Tó Ñandú pingüino, difficult ¿cuánto? (1/2) e-mail: «mañana» 3,14 % co-op.",
        (0xc0, 0x17f),
    ),
    (
        "cyrillic",
        "ru",
        "Съешь же ещё этих мягких французских булок, да выпей чаю. Їжак ґанок Љубав — 2026 г. «Привет»",
        (0x400, 0x4ff),
    ),
    (
        "greek",
        "el",
        "Ξεσκεπάζω την ψυχοφθόρα βδελυγμία. Ἀθῆναι ᾄδω; καλημέρα κόσμε, 25 €.",
        (0x370, 0x3ff),
    ),
    (
        "arabic",
        "ar",
        "مرحبا بالعالم، السَّلَامُ عَلَيْكُمْ ١٢٣ لا إله نص عربي؟ (قوس) محمد",
        (0x620, 0x65f),
    ),
    (
        "hebrew",
        "he",
        "שלום עולם, בְּרֵאשִׁית זהו טקסט (סוגריים) 123-456 צה״ל ש״ח.",
        (0x5b0, 0x5ea),
    ),
    (
        "devanagari",
        "hi",
        "नमस्ते दुनिया क्षत्रिय ज्ञान श्री कर्त्तव्य हिन्दी में लिखा। १२३ द्वितीय ॐ र्कि",
        (0x904, 0x94d),
    ),
    (
        "thai",
        "th",
        "สวัสดีชาวโลก ภาษาไทยไม่มีช่องว่าง น้ำ ที่นี่ ๑๒๓ กิ่งไม้ผู้ใหญ่ ฯลฯ",
        (0xe01, 0xe2e),
    ),
    (
        "han",
        "zh-Hans",
        "天地玄黄，宇宙洪荒。 今天天气很好！ 「漢字」 （括号） 二〇二六年 骨直令",
        (0x4e00, 0x9fa5),
    ),
    (
        "kana",
        "ja",
        "こんにちは世界。 カタカナとひらがな、 っゃゅょ ヴァイオリン ー々 ｶﾞｷﾞ パーティー！",
        (0x3041, 0x30fe),
    ),
    (
        "hangul",
        "ko",
        "안녕하세요 세계 한국어 텍스트, 띄어쓰기 값이 닭을 (괄호) 2026년 각 갂",
        (0xac00, 0xd7a3),
    ),
    (
        "emoji",
        "en",
        "👨‍👩‍👧‍👦 🏳️‍🌈 👋🏽 🇦🇷🇯🇵 ❤️ ❤︎ 1️⃣ ☺ 🎉 party 🧑🏿‍🚀 ©️ ™",
        (0x1f300, 0x1f64f),
    ),
    (
        "mixed",
        "he",
        "Zonda שלום 123 مرحبا (abc) אב\u{5b7}ג e\u{301}q\u{323}\u{307} \u{2067}rtl עברית\u{2069} \u{202b}embedded\u{202c} a\u{200f}! [עולם] 5% 漢字 נ\u{5bc}",
        (0x300, 0x36f),
    ),
];

/// COUNT cases, as many in each script. Text goes in the family given for its script, so that a font
/// that has the script shapes it.
fn scripts(seed: u64, count: usize, out: &str, families: &[&str]) {
    let mut r = Random(seed);
    let mut text = String::new();
    for i in 0..count {
        let (script, language, words, (first, last)) = SCRIPTS[i % SCRIPTS.len()];
        let own = families
            .iter()
            .find_map(|f| f.strip_prefix(script)?.strip_prefix('='));
        let family = own.unwrap_or(*r.pick(&["sans-serif", "serif", "monospace"]));
        let words: Vec<&str> = words.split(' ').collect();
        let gap = if matches!(script, "thai" | "han" | "kana") {
            ""
        } else {
            " "
        };
        let mut line = String::new();
        for _ in 0..1 + r.below(14) {
            if r.below(8) == 0 {
                for _ in 0..1 + r.below(4) {
                    let code = first as usize + r.below((last - first + 1) as usize);
                    line.extend(char::from_u32(code as u32));
                }
            } else {
                line += r.pick(&words);
            }
            line += match r.below(16) {
                0 => "\n",
                1 => "  ",
                2 => " 42 ",
                3 => " ",
                _ => gap,
            };
        }
        text += &made_up(&mut r, &format!("{script}-{i}"), family, language, &line);
    }
    std::fs::write(out, text).expect("write");
}

/// Every text and caption that the Project in `dir` shows, ten times a second. A caption is written
/// as a plain text in its base style.
fn texts(dir: &str, out: &str) {
    let (Some((_, project)), _) = cases::open(Some(dir)) else {
        unreachable!()
    };
    let mut layers = Vec::new();
    for id in project.compositions.keys() {
        layers.extend(
            eval_static_composition_pages(&project, id)
                .into_iter()
                .flatten()
                .flat_map(|s| s.layers),
        );
    }
    for id in project.deliverables.keys() {
        layers.extend(
            eval_deliverable_pages(&project, id)
                .into_iter()
                .flatten()
                .flat_map(|s| s.layers),
        );
    }
    for tenth in 0..200 {
        let t = Ticks::new(TICKS_PER_SECOND / 10 * tenth);
        for id in project.compositions.keys() {
            layers.extend(eval(&project, id, t).into_iter().flat_map(|f| f.layers));
        }
        for id in project.deliverables.keys() {
            layers.extend(
                eval_deliverable_at(&project, id, t)
                    .into_iter()
                    .flat_map(|f| f.layers),
            );
        }
    }
    let mut lines = BTreeSet::new();
    let mut add_text = |t: &EvaluatedTextLayer| {
        lines.insert(case_line(
            &t.style.font_family,
            t.style.font_size,
            t.style.font_weight,
            t.style.alignment,
            t.style.max_width,
            &t.language,
            &t.text,
        ));
    };
    let mut captions = Vec::new();
    let mut add = |source: EvaluatedVisualSource| match source {
        EvaluatedVisualSource::Text(t) => add_text(&t),
        EvaluatedVisualSource::Caption(c) => captions.push(c),
        _ => {}
    };
    for layer in layers {
        match layer {
            EvaluatedLayer::Text(t) => add(EvaluatedVisualSource::Text(t)),
            EvaluatedLayer::Caption(c) => add(EvaluatedVisualSource::Caption(c)),
            EvaluatedLayer::Filtered(f) => add(f.source),
            EvaluatedLayer::Transition(t) => {
                add(t.from.source);
                add(t.to.source);
            }
            _ => {}
        }
    }
    for c in &captions {
        let c: &EvaluatedCaptionLayer = c;
        let weights: BTreeSet<u16> = c.words.iter().map(|w| w.font_weight).chain([400]).collect();
        for weight in weights {
            lines.insert(case_line(
                &c.font_family,
                c.font_size,
                weight,
                c.alignment,
                c.max_width,
                &c.language,
                &c.full_text,
            ));
        }
    }
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        writeln!(text, "text-{i}\t{line}").unwrap();
    }
    std::fs::write(out, text).expect("write");
}

fn case_line(
    family: &str,
    size: f32,
    weight: u16,
    align: TextAlignment,
    width: Option<f32>,
    language: &str,
    text: &str,
) -> String {
    let align = match align {
        TextAlignment::Left => "left",
        TextAlignment::Center => "center",
        TextAlignment::Right => "right",
        TextAlignment::Start => "start",
        TextAlignment::End => "end",
    };
    let width = width.map_or("-".to_string(), |w| w.to_string());
    let text = cases::escape(text);
    format!("{family}\t{size}\t{weight}\t{align}\t{width}\t{language}\t{text}")
}

fn number<T: std::str::FromStr>(text: &str) -> T {
    text.parse()
        .unwrap_or_else(|_| panic!("{text} is not a number"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let paths = |files: &[&str]| files.iter().map(PathBuf::from).collect::<Vec<_>>();
    match args[..] {
        ["expand", source, out] => {
            let source = std::fs::read_to_string(source).expect("cases");
            std::fs::write(out, cases::expand(&source)).expect("write");
        }
        ["answer", expanded, out, pictures] => answer(expanded, out, pictures, None),
        ["answer", expanded, out, pictures, dir] => answer(expanded, out, pictures, Some(dir)),
        ["effects", out] => std::fs::write(out, effects()).expect("write"),
        ["golden", expanded, step, out] => golden(expanded, number(step), out),
        ["random", seed, count, out] => random(number(seed), number(count), out, &FAMILIES),
        ["random", seed, count, out, ref families @ ..] => {
            random(number(seed), number(count), out, families)
        }
        ["scripts", seed, count, out, ref families @ ..] => {
            scripts(number(seed), number(count), out, families)
        }
        ["texts", dir, out] => texts(dir, out),
        ["project", dir, "--rename", ref files @ ..] => {
            cases::project(Path::new(dir), &paths(files), true)
        }
        ["project", dir, ref files @ ..] => cases::project(Path::new(dir), &paths(files), false),
        ["bench", expanded, name, runs] => bench(expanded, name, number(runs), None),
        ["bench", expanded, name, runs, dir] => bench(expanded, name, number(runs), Some(dir)),
        _ => {
            eprintln!("usage: see the top of oracle.rs");
            std::process::exit(2);
        }
    }
}
