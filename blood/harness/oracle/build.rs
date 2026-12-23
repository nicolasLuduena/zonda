//! Generates `$OUT_DIR/canvas_transform_frozen.rs` from the frozen
//! `crates/zonda-ui/src/canvas_transform.rs` without modifying `crates/`, redirecting
//! only the two `zonda_render` paths to `crate::zonda_render` and dropping the `#[cfg(test)]` tail.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src_path = manifest_dir.join("../../../crates/zonda-ui/src/canvas_transform.rs");
    println!("cargo:rerun-if-changed={}", src_path.display());

    let raw = fs::read_to_string(&src_path).expect("read frozen canvas_transform.rs");
    let body = raw
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .expect("canvas_transform body");
    let adapted = body
        .replace(
            "use zonda_render::ProjectFonts;",
            "use crate::zonda_render::ProjectFonts;",
        )
        .replace(
            "zonda_render::measure_text(",
            "crate::zonda_render::measure_text(",
        );

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("canvas_transform_frozen.rs"), adapted)
        .expect("write canvas_transform_frozen.rs");
}
