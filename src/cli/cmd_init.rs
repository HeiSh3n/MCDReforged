//! Port of `mcdreforged/cli/cmd_init.py`.

use std::path::PathBuf;

use crate::constants::core;
use crate::mcdr_server::{MCDReforgedServer, MCDReforgedServerArgs};

pub fn initialize_environment(config_file_path: PathBuf, permission_file_path: PathBuf, quiet: bool) {
    MCDReforgedServer::new(MCDReforgedServerArgs {
        initialize_environment: true,
        config_file_path,
        permission_file_path,
        ..Default::default()
    });
    if !quiet {
        let cwd = std::env::current_dir().map(|path| path.display().to_string()).unwrap_or_default();
        println!("Initialized environment for {} in {cwd}", core::NAME);
    }
}
