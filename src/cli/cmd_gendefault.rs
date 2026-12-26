//! Port of `mcdreforged/cli/cmd_gendefault.py`.

use std::path::PathBuf;

use crate::mcdr_server::{MCDReforgedServer, MCDReforgedServerArgs};

pub fn generate_default_stuffs(config_file_path: PathBuf, permission_file_path: PathBuf, quiet: bool) {
    MCDReforgedServer::new(MCDReforgedServerArgs {
        generate_default_only: true,
        config_file_path,
        permission_file_path,
        ..Default::default()
    });
    if !quiet {
        let cwd = std::env::current_dir().map(|path| path.display().to_string()).unwrap_or_default();
        println!("Generated default configuration and permission files in {cwd}");
    }
}
