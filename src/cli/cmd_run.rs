//! Port of `mcdreforged/cli/cmd_run.py`.

use std::process::ExitCode;

use crate::constants::core;
use crate::mcdr_server::{MCDReforgedServer, MCDReforgedServerArgs};
use crate::python::runtime::PythonRuntime;

pub fn run_mcdr(args: MCDReforgedServerArgs) -> ExitCode {
    println!("{} {} is starting up", core::NAME, core::VERSION);
    println!("{} is open source, u can find it here: {}", core::NAME, core::GITHUB_URL);

    let _main_thread = crate::utils::thread_utils::register_current_thread("MainThread");
    // the plugins are python code, they run on the python interpreter that is embedded
    let mut args = args;
    let mut notice = None;
    if args.plugin_runtime.is_none() {
        match PythonRuntime::new() {
            Ok(runtime) => {
                notice = runtime.missing_upstream_packages_notice();
                args.plugin_runtime = Some(runtime);
            }
            Err(error) => eprintln!("The python interpreter cannot work, the plugins of python cannot be loaded: {error}"),
        }
    }
    let mcdreforged_server = MCDReforgedServer::new(args);
    if mcdreforged_server.is_initialized() {
        if let Some(notice) = notice {
            mcdreforged_server.logger.info(notice);
        }
        if let Err(e) = mcdreforged_server.run_mcdr() {
            eprintln!("{}: {e}", e.type_name());
            return ExitCode::FAILURE;
        }
    }
    // If it's not initialized, config file or permission file is missing
    // Just don't do anything to let the user check the files
    ExitCode::SUCCESS
}
