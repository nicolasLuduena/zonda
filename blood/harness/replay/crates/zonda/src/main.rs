//! Exec wrapper for `CARGO_BIN_EXE_zonda` in frozen CLI integration tests.

use std::os::unix::process::CommandExt;

fn main() {
    let bin = std::env::var_os("ZT_ZONDA").expect("ZT_ZONDA must name the CLI under test");
    let err = std::process::Command::new(&bin)
        .args(std::env::args_os().skip(1))
        .exec();
    panic!("cannot execute CLI under test ({bin:?}): {err}");
}
