//! Port of `mcdreforged/cli/cmd_version.py`.

use crate::constants::core;

pub fn show_version(quiet: bool) {
    if quiet {
        return;
    }
    println!("{} {}", core::NAME, core::VERSION);
}
