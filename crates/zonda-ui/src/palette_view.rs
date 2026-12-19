//! Command palette view (Wave 0 stub; Wave 1 replaces this module with the `rune-kit-core`
//! palette without touching `lib.rs`).

#![allow(dead_code)]

use rune::{El, col};
use crate::shell::ShellState;

/// Placeholder entry point replaced by Wave 1's rune-kit-core command palette.
pub(crate) fn view_command_palette_overlay(_s: &ShellState) -> El {
    col()
}
