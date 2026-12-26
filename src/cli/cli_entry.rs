//! Port of `mcdreforged/cli/cli_entry.py`.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, CommandFactory, Parser, Subcommand};

use super::cmd_gendefault::generate_default_stuffs;
use super::cmd_init::initialize_environment;
use super::cmd_pack::{make_packed_plugin, PackArgs};
use super::cmd_pim::{self, PimArgs};
use super::cmd_reformat_config::reformat_config;
use super::cmd_run::run_mcdr;
use super::cmd_version::show_version;
use crate::constants::core;
use crate::mcdr_server::MCDReforgedServerArgs;

#[derive(Parser, Debug)]
#[command(name = core::CLI_COMMAND, about = "MCDReforged CLI", disable_version_flag = true)]
struct Cli {
    /// Disable CLI output
    #[arg(short, long)]
    quiet: bool,

    /// Print MCDReforged version and exit
    #[arg(short = 'V', long)]
    version: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args, Debug)]
struct ConfigPermissionPathArgs {
    /// Path to the MCDReforged configuration file
    #[arg(long, value_name = "CONFIG_FILE", default_value = core::CONFIG_FILE_PATH)]
    config: PathBuf,

    /// Path to the MCDReforged permission file
    #[arg(long, value_name = "PERMISSION_FILE", default_value = core::PERMISSION_FILE_PATH)]
    permission: PathBuf,
}

#[derive(Subcommand, Debug)]
#[command(subcommand_help_heading = "Command")]
enum Command {
    /// Generate default configuration and permission files in the current working directory. Overwrites existing files
    #[command(name = "gen-default", alias = "gendefault")]
    GenDefault(ConfigPermissionPathArgs),

    /// Prepare the MCDReforged working environment: create common folders, generate default configuration and permission files
    Init(ConfigPermissionPathArgs),

    /// Pack plugin files into a packed plugin
    Pack(PackArgs),

    /// A simple version of Plugin Installer for MCDReforged
    Pim(PimArgs),

    /// Reformat the MCDReforged configuration file
    #[command(name = "reformat-config")]
    ReformatConfig {
        /// The configuration file of MCDReforged to be reformatted
        #[arg(short, long)]
        input: PathBuf,

        /// Path to the reformatted configuration file. If not provided, output to the input file
        #[arg(short, long)]
        output: Option<PathBuf>,
    },

    /// Launch MCDReforged
    Start {
        /// Automatically initialize the working environment if needed
        #[arg(long)]
        auto_init: bool,

        /// Do not start the server on MCDR startup
        #[arg(long)]
        no_server_start: bool,

        #[command(flatten)]
        paths: ConfigPermissionPathArgs,
    },
}

/// Run what the command line arguments of the process ask for
pub fn cli_main() -> ExitCode {
    if std::env::args_os().len() == 1 {
        return run_mcdr(MCDReforgedServerArgs::default());
    }
    let args = Cli::parse();

    if args.version {
        show_version(args.quiet);
        return ExitCode::SUCCESS;
    }
    match args.command {
        None => ExitCode::SUCCESS,
        Some(Command::GenDefault(paths)) => {
            generate_default_stuffs(paths.config, paths.permission, args.quiet);
            ExitCode::SUCCESS
        }
        Some(Command::Init(paths)) => {
            initialize_environment(paths.config, paths.permission, args.quiet);
            ExitCode::SUCCESS
        }
        Some(Command::Pack(pack_args)) => {
            make_packed_plugin(&pack_args, args.quiet);
            ExitCode::SUCCESS
        }
        Some(Command::Pim(pim_args)) => cmd_pim::entry(&pim_args, args.quiet, || {
            // built, so that the usage has the whole command
            let mut command = Cli::command();
            command.build();
            if let Some(pim) = command.find_subcommand_mut("pim") {
                let _ = pim.print_help();
            }
        }),
        Some(Command::ReformatConfig { input, output }) => reformat_config(&input, output.as_deref()),
        Some(Command::Start { auto_init, no_server_start, paths }) => run_mcdr(MCDReforgedServerArgs {
            auto_init,
            no_server_start,
            config_file_path: paths.config,
            permission_file_path: paths.permission,
            ..Default::default()
        }),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once(&"mcdreforged").chain(args))
    }

    #[test]
    fn definition() {
        Cli::command().debug_assert();
    }

    #[test]
    fn arguments() {
        let args = parse(&["-q", "-V"]).unwrap();
        assert!(args.quiet && args.version && args.command.is_none());

        for name in ["gen-default", "gendefault", "init"] {
            let args = parse(&[name, "--config", "a.yml"]).unwrap();
            let (Some(Command::GenDefault(paths)) | Some(Command::Init(paths))) = args.command else {
                panic!("{name}: {args:?}");
            };
            assert_eq!((paths.config, paths.permission), (PathBuf::from("a.yml"), PathBuf::from("permission.yml")));
        }

        let Some(Command::Start { auto_init, no_server_start, paths }) = parse(&["start", "--auto-init"]).unwrap().command else {
            panic!("not start");
        };
        assert!(auto_init && !no_server_start);
        assert_eq!(paths.config, PathBuf::from("config.yml"));

        let Some(Command::Pack(pack)) =
            parse(&["pack", "-i", "src", "--ignore-patterns", "*.pyc", "__pycache__/", "--shebang", "/usr/bin/env python3"])
                .unwrap()
                .command
        else {
            panic!("not pack");
        };
        assert_eq!((pack.input.as_str(), pack.output.as_str(), pack.name), ("src", ".", None));
        assert_eq!(
            (pack.ignore_patterns, pack.ignore_file.as_str()),
            (vec!["*.pyc".to_string(), "__pycache__/".to_string()], ".gitignore")
        );
        assert_eq!(pack.shebang.as_deref(), Some("/usr/bin/env python3"));

        let Some(Command::ReformatConfig { input, output }) = parse(&["reformat-config", "-i", "config.yml"]).unwrap().command
        else {
            panic!("not reformat-config");
        };
        assert_eq!((input, output), (PathBuf::from("config.yml"), None));

        let pim = |args: &[&str]| match parse(args).unwrap().command {
            Some(Command::Pim(pim)) => pim.pim_command,
            command => panic!("not pim: {command:?}"),
        };
        assert!(pim(&["pim"]).is_none());
        assert!(matches!(pim(&["pim", "browse"]), Some(cmd_pim::PimCommand::Browse { keyword: None })));
        assert!(
            matches!(pim(&["pim", "browse", "backup"]), Some(cmd_pim::PimCommand::Browse { keyword: Some(keyword) }) if keyword == "backup")
        );
        let Some(cmd_pim::PimCommand::Download { plugin_ids, output }) = pim(&["pim", "download", "a", "b", "-o", "plugins"])
        else {
            panic!("not download");
        };
        assert_eq!((plugin_ids, output.as_str()), (vec!["a".to_string(), "b".to_string()], "plugins"));
        let Some(cmd_pim::PimCommand::Pipi { plugin_paths, args }) =
            pim(&["pim", "pipi", "a.mcdr", "--args", "-i https://pypi.org/simple/"])
        else {
            panic!("not pipi");
        };
        assert_eq!((plugin_paths, args.as_deref()), (vec!["a.mcdr".to_string()], Some("-i https://pypi.org/simple/")));
        assert!(parse(&["pim", "download"]).is_err() && parse(&["pim", "pipi"]).is_err(), "something to work with is required");

        assert!(parse(&["reformat-config"]).is_err(), "the input is required");
        assert!(parse(&["nothing"]).is_err());
        assert!(parse(&["init", "-q"]).is_err(), "the quiet flag is not for the commands");
    }
}
