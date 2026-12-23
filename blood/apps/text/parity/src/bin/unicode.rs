//! unicode OUT: writes ../unicode_data.blood, the character data Rust's text stack decides with.
//!
//! It asks the same crates the renderer is built from, so the Blood tables can't be from another
//! Unicode version or from another reading of the line breaking rules.
use std::fmt::Write as _;

use icu_properties::props::{
    BidiMirroringGlyph, BidiPairedBracketType, GeneralCategory, GraphemeClusterBreak, Script,
};
use icu_properties::{CodePointMapData, PropertyNamesShort};
use icu_segmenter::provider::{Baked, BreakState, RuleBreakData};
use parley_data::Properties;

/// The scripts whose words need a dictionary, as `get_complex_script` in icu_segmenter lists them.
fn dictionary_group(c: u32) -> u32 {
    match c {
        0xE01..=0xE3A | 0xE40..=0xE4E => 1,
        0xE81
        | 0xE82
        | 0xE84
        | 0xE86..=0xE8A
        | 0xE8C..0xEA3
        | 0xEA5
        | 0xEA7..=0xEBD
        | 0xEC0..=0xEC4
        | 0xEC6
        | 0xEC8..=0xECE
        | 0xEDC..=0xEDF => 2,
        0x1000..=0x103F
        | 0x1050..=0x108F
        | 0x109A..=0x109F
        | 0xA9E0..=0xA9EF
        | 0xA9FA..=0xA9FE
        | 0xAA60..=0xAA7F => 3,
        0x1780..=0x17D3 | 0x17D7 | 0x17DC | 0x17DD => 4,
        _ => 0,
    }
}

fn contributes_to_shaping(gc: GeneralCategory, script: Script) -> bool {
    use GeneralCategory as G;
    !matches!(gc, G::Control | G::LineSeparator | G::ParagraphSeparator)
        && !(gc == G::Format && script != Script::Inherited)
}

fn force_normalize(c: u32, p: Properties) -> bool {
    match p.grapheme_cluster_break() {
        GraphemeClusterBreak::Extend => c != 0x200C && !p.is_variation_selector(),
        GraphemeClusterBreak::SpacingMark => true,
        _ => false,
    }
}

fn array(out: &mut String, doc: &str, name: &str, kind: &str, values: &[u32]) {
    write!(
        out,
        "\n/// {doc}\npub const {name}: [{kind}; {}] = [",
        values.len()
    )
    .unwrap();
    for (i, value) in values.iter().enumerate() {
        out.push_str(if i % 16 == 0 { "\n    " } else { " " });
        write!(out, "{value},").unwrap();
    }
    out.push_str("\n]\n");
}

fn states(data: &RuleBreakData<'_>) -> Vec<u32> {
    data.break_state_table
        .iter()
        .map(|state| match state {
            BreakState::Break => 0,
            BreakState::Keep => 1,
            BreakState::NoMatch => 2,
            BreakState::Intermediate(i) => 256 + u32::from(i),
            BreakState::Index(i) => 512 + u32::from(i),
        })
        .collect()
}

fn main() {
    let out_path = std::env::args().nth(1).expect("usage: unicode OUT");
    let line = Baked::SINGLETON_SEGMENTER_BREAK_LINE_V1;
    let grapheme = Baked::SINGLETON_SEGMENTER_BREAK_GRAPHEME_CLUSTER_V1;
    let mut scripts = vec![Script::Common, Script::Inherited, Script::Unknown];
    let (mut starts, mut values) = (Vec::new(), Vec::new());
    for c in 0..=0x10_FFFFu32 {
        let Some(ch) = char::from_u32(c) else {
            continue;
        };
        let p = Properties::get(ch);
        let script = p.script();
        let index = scripts
            .iter()
            .position(|s| *s == script)
            .unwrap_or_else(|| {
                scripts.push(script);
                scripts.len() - 1
            });
        let line_class = u32::from(line.property_table.get32(c));
        let grapheme_class = u32::from(grapheme.property_table.get32(c));
        #[allow(deprecated)]
        let bidi = u32::from(p.bidi_class().to_icu4c_value());
        assert!(line_class < 128 && grapheme_class < 32 && bidi < 32 && index < 256);
        let value = line_class
            | grapheme_class << 7
            | bidi << 12
            | (index as u32) << 17
            | u32::from(contributes_to_shaping(p.general_category(), script)) << 25
            | u32::from(force_normalize(c, p)) << 26
            | u32::from(p.is_mandatory_linebreak()) << 27
            | u32::from(p.is_emoji_or_pictograph()) << 28
            | dictionary_group(c) << 29;
        if values.last() != Some(&value) {
            starts.push(c);
            values.push(value);
        }
    }
    let names = PropertyNamesShort::<Script>::new();
    let tags: Vec<u32> = scripts
        .iter()
        .map(|s| {
            u32::from_be_bytes(
                names
                    .get(*s)
                    .unwrap_or("Zzzz")
                    .as_bytes()
                    .try_into()
                    .unwrap(),
            )
        })
        .collect();
    let brackets = CodePointMapData::<BidiMirroringGlyph>::new();
    let (mut from, mut to) = (Vec::new(), Vec::new());
    for c in 0..=0x10_FFFFu32 {
        let glyph = brackets.get32(c);
        let mirror = glyph.mirroring_glyph.map_or(0, u32::from);
        match glyph.paired_bracket_type {
            BidiPairedBracketType::Open => to.push(mirror),
            BidiPairedBracketType::Close => to.push(0),
            _ => continue,
        }
        from.push(c);
    }

    let mut out = String::from(
        "/// Written by parity/src/bin/unicode.rs from the crates the Rust renderer uses. Don't edit.\n\
         namespace text\n",
    );
    array(
        &mut out,
        "Where each run of characters with the same `PROPERTIES` starts.",
        "STARTS",
        "u32",
        &starts,
    );
    array(
        &mut out,
        "Line breaking class, grapheme class << 7, bidi class << 12, script << 17, then one bit each\n\
         /// for: takes part in shaping, try its composed form, ends a line, emoji; then the dictionary\n\
         /// script << 29.",
        "PROPERTIES",
        "u32",
        &values,
    );
    array(
        &mut out,
        "ISO 15924 tags of the scripts. The first three are Common, Inherited and Unknown.",
        "SCRIPT_TAGS",
        "u32",
        &tags,
    );
    array(
        &mut out,
        "Characters that open or close a bracket pair (UAX #9), ascending.",
        "BRACKETS",
        "u32",
        &from,
    );
    array(
        &mut out,
        "The closing bracket of each opening one, 0 for a closing one.",
        "CLOSED_BY",
        "u32",
        &to,
    );
    for (name, data) in [("LINE", line), ("GRAPHEME", grapheme)] {
        array(
            &mut out,
            "0 break, 1 keep, 2 no match, 256 + a state seen before looking on, 512 + a state.",
            &format!("{name}_STATES"),
            "u16",
            &states(data),
        );
        writeln!(
            out,
            "pub const {name}_CLASSES: u64 = {}\npub const {name}_LAST_CLASS: u64 = {}\npub const {name}_START: u64 = {}\npub const {name}_END: u64 = {}\npub const {name}_DICTIONARY: u64 = {}",
            data.property_count, data.last_codepoint_property, data.sot_property, data.eot_property, data.complex_property
        )
        .unwrap();
    }
    std::fs::write(&out_path, &out).expect("write");
    println!(
        "{} runs, {} scripts, {} brackets, {} bytes",
        starts.len(),
        tags.len(),
        from.len(),
        out.len()
    );
}
