//! Exec wrapper for `CARGO_BIN_EXE_zondad` in frozen daemon integration tests.

use std::os::unix::process::CommandExt;

fn main() {
    let bin = std::env::var_os("ZT_DAEMON").expect("ZT_DAEMON must name the daemon under test");
    let err = std::process::Command::new(&bin)
        .args(std::env::args_os().skip(1))
        .exec();
    panic!("cannot execute daemon under test ({bin:?}): {err}");
}
