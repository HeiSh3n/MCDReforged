//! Port of `mcdreforged/cli/cmd_pim.py`.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitCode};

use clap::{Args, Subcommand};
use zip::ZipArchive;

use crate::constants::plugin as plugin_constant;
use crate::minecraft::rtext::MessageText;
use crate::plugin::builtin::mcdr::commands::pim_internal::handler_install::shlex_split;
use crate::plugin::installer::catalogue_access::PluginCatalogueAccess;
use crate::plugin::installer::dependency_resolver::{default_python_executable, package_requirement_name};
use crate::plugin::installer::meta_holder::CatalogueMetaRegistryHolder;
use crate::plugin::installer::types::MetaRegistry;
use crate::plugin::meta::metadata::{PluginMetadataJsonModel, RequirementsFileMode, RequirementsFileSpec};
use crate::utils::pyformat::repr_str;
use crate::utils::replier::{NoopReplier, Replier, StdoutReplier};

/// A simple version of Plugin Installer for MCDReforged
#[derive(Args, Debug)]
pub struct PimArgs {
    #[command(subcommand)]
    pub pim_command: Option<PimCommand>,
}

#[derive(Subcommand, Debug)]
#[command(subcommand_help_heading = "Command")]
pub enum PimCommand {
    /// Browse plugins in the official plugin catalogue
    Browse {
        /// Search keyword to filter the plugins
        keyword: Option<String>,
    },

    /// Download given plugins. No dependency resolution will be made, i.e. only the given plugins will be downloaded
    Download {
        /// IDs of the plugins to be downloaded
        #[arg(required = true)]
        plugin_ids: Vec<String>,

        /// Path of the directory to store the downloaded plugins
        #[arg(short, long, default_value = ".")]
        output: String,
    },

    /// Call "pip install" with the Python requirements file declared by the given packed plugin
    Pipi {
        /// The packed plugin files to be processed
        #[arg(required = true)]
        plugin_paths: Vec<String>,

        /// Extra arguments passing to the pip process, e.g. --args "--proxy http://localhost:8080", --args "-i https://pypi.org/simple/"
        #[arg(short, long, allow_hyphen_values = true)]
        args: Option<String>,
    },
}

type CommandResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Run the pim command. `print_help` shows the help of it, which is what happens without a command
pub fn entry(args: &PimArgs, quiet: bool, print_help: impl FnOnce()) -> ExitCode {
    let Some(pim_command) = &args.pim_command else {
        print_help();
        return ExitCode::from(1);
    };

    let replier: &dyn Replier = if quiet { &NoopReplier } else { &StdoutReplier };
    let meta_holder = CatalogueMetaRegistryHolder::new(None, None);
    let result = match pim_command {
        PimCommand::Browse { keyword } => cmd_browse(&meta_holder, replier, keyword.as_deref()),
        PimCommand::Download { plugin_ids, output } => cmd_download(&meta_holder, replier, plugin_ids, output).map(|_| ()),
        // like upstream, what it returns is not the exit code
        PimCommand::Pipi { plugin_paths, args } => cmd_pipi(plugin_paths, args.as_deref(), quiet).map(|_| ()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

fn fetch_meta(meta_holder: &CatalogueMetaRegistryHolder, replier: &dyn Replier) -> CommandResult<MetaRegistry> {
    replier.reply(MessageText::from("Fetching catalogue meta"));
    Ok(meta_holder.fetch_and_get_registry()?)
}

pub fn cmd_browse(meta_holder: &CatalogueMetaRegistryHolder, replier: &dyn Replier, keyword: Option<&str>) -> CommandResult {
    let meta = fetch_meta(meta_holder, replier)?;
    PluginCatalogueAccess::list_plugin(&meta, replier, keyword, None);
    Ok(())
}

pub fn cmd_download(
    meta_holder: &CatalogueMetaRegistryHolder,
    replier: &dyn Replier,
    plugin_reqs: &[String],
    output_dir: &str,
) -> CommandResult<bool> {
    let meta = fetch_meta(meta_holder, replier)?;
    Ok(PluginCatalogueAccess::download_plugin(&meta, replier, plugin_reqs, Path::new(output_dir))?)
}

/// The lines of the python requirements file in a packed plugin, without the one for MCDR itself.
/// `Ok(Err(code))` is the code that the command ends with if the plugin does not have the file that it declares
fn read_requirement_lines(plugin_path: &str, writeln: &dyn Fn(String)) -> CommandResult<Result<Vec<String>, u8>> {
    let mut zip_file = ZipArchive::new(File::open(plugin_path)?)?;
    let mut read = |name: &str| -> Result<Vec<u8>, zip::result::ZipError> {
        let mut content = Vec::new();
        zip_file.by_name(name)?.read_to_end(&mut content)?;
        Ok(content)
    };
    let metadata = read(plugin_constant::PLUGIN_META_FILE)?;
    let metadata_model = PluginMetadataJsonModel::validate(&serde_json::from_slice(&metadata)?)?;
    let schema_version = metadata_model.get("schema_version").and_then(serde_json::Value::as_u64).unwrap_or(1);
    if schema_version > u64::from(plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION) {
        writeln(format!(
            "[WARN] Plugin metadata schema version {schema_version} in {} is newer than the latest supported version {}, parsing known fields only",
            repr_str(plugin_path),
            plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION,
        ));
    }
    let declared = metadata_model.get("requirements_file");
    let requirements_file =
        RequirementsFileSpec::from_declaration(declared.and_then(serde_json::Value::as_str), declared.is_some())?;
    let Some(req_file_name) = requirements_file.path().filter(|_| requirements_file.mode() != RequirementsFileMode::Disabled)
    else {
        return Ok(Ok(Vec::new()));
    };
    let requirements_content = match read(req_file_name) {
        Ok(content) => content,
        Err(zip::result::ZipError::FileNotFound) => {
            if requirements_file.mode() == RequirementsFileMode::Auto {
                return Ok(Ok(Vec::new()));
            }
            writeln(format!(
                "Plugin {} does not contain required requirements file {}",
                repr_str(plugin_path),
                repr_str(req_file_name)
            ));
            return Ok(Err(1));
        }
        Err(error) => return Err(error.into()),
    };

    let mut requirement_lines = Vec::new();
    for line in requirements_content.split(|byte| *byte == b'\n') {
        let line = line.split(|byte| *byte == b'#').next().unwrap_or_default();
        // a line that is not a requirement of a package, like an option of pip, is left out, like upstream does
        let Ok(line) = std::str::from_utf8(line).map(|line| line.trim_end_matches('\r').trim_start()) else {
            continue;
        };
        if package_requirement_name(line).is_some_and(|(name, _)| name != "mcdreforged") {
            requirement_lines.push(line.to_string());
        }
    }
    Ok(Ok(requirement_lines))
}

/// Returns the code of what went wrong, which is 0 if pip got called
pub fn cmd_pipi(plugin_paths: &[String], extra_args: Option<&str>, quiet: bool) -> CommandResult<u8> {
    let writeln = |line: String| {
        if !quiet {
            println!("{line}");
        }
    };

    let mut requirement_lines: Vec<String> = Vec::new();
    for plugin_path in plugin_paths {
        match read_requirement_lines(plugin_path, &writeln) {
            Ok(Ok(lines)) => requirement_lines.extend(lines),
            Ok(Err(code)) => return Ok(code),
            Err(error) => {
                writeln(format!("Failed to read plugin from {}: {error}", repr_str(plugin_path)));
                return Ok(2);
            }
        }
    }

    writeln(format!("Installing requirements from {}", plugin_paths.join(", ")));
    let python = default_python_executable();
    Command::new(&python).args(["-m", "pip", "-V"]).status()?;

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |duration| duration.subsec_nanos());
    let temp_file = std::env::temp_dir().join(format!("mcdr_pipi_{}_{nanos}.txt", std::process::id()));
    fs::write(&temp_file, requirement_lines.join("\n"))?;
    let install = || -> CommandResult {
        let mut command = Command::new(&python);
        command.args(["-m", "pip", "install", "-r"]).arg(&temp_file);
        if let Some(extra_args) = extra_args {
            command.args(shlex_split(extra_args)?);
        }
        if quiet {
            command.arg("-q");
        }
        let status = command.status()?;
        if status.success() {
            writeln("Pip install succeeded".to_string());
        } else {
            let code = status.code().map_or_else(|| "?".to_string(), |code| code.to_string());
            writeln(format!("Pip process failed with return code {code}"));
        }
        Ok(())
    };
    let result = install();
    let _ = fs::remove_file(&temp_file);
    result.map(|()| 0)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;
    use crate::plugin::installer::downloader::tests::Recorder;
    use crate::plugin::installer::meta_holder::tests::catalogue_json;
    use crate::utils::request_utils::tests::serve;

    #[test]
    fn catalogue() {
        let url = serve(move |request| {
            let base_url = format!("http://{}", request.headers.iter().find_map(|line| line.strip_prefix("host: ")).unwrap());
            let meta = catalogue_json(
                &base_url,
                &[
                    ("first", "https://github.com/owner/first", &[("1.1.0", serde_json::json!({}), b"the first plugin")]),
                    ("second", "https://github.com/owner/second", &[]),
                ],
            );
            match request.request_line.split(' ').nth(1).unwrap() {
                "/meta.json" => ("200 OK", meta.to_string().into_bytes()),
                "/download/first-v1.1.0.mcdr" => ("200 OK", b"the first plugin".to_vec()),
                _ => ("404 Not Found", Vec::new()),
            }
        });
        let meta_holder = CatalogueMetaRegistryHolder::new(Some(&format!("{url}/meta.json")), None);
        let replier = Recorder { is_console: true, ..Default::default() };

        cmd_browse(&meta_holder, &replier, None).unwrap();
        assert_eq!(
            replier.take(),
            [
                "Fetching catalogue meta",
                "ID       Name     Version   Description",
                "first    FIRST    1.1.0     The first plugin",
                "second   SECOND   N/A       Nothing yet",
            ]
        );
        cmd_browse(&meta_holder, &replier, Some("sec")).unwrap();
        assert_eq!(replier.take()[2..], ["second   SECOND   N/A       Nothing yet"]);

        let dir = std::env::temp_dir().join(format!("mcdr_cmd_pim_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let output = dir.display().to_string();
        assert!(cmd_download(&meta_holder, &replier, &["first".to_string()], &output).unwrap());
        assert_eq!(fs::read(dir.join("first-v1.1.0.mcdr")).unwrap(), b"the first plugin");
        assert_eq!(replier.take().last().unwrap(), "Downloaded 1 plugins: first");
        assert!(!cmd_download(&meta_holder, &replier, &["second".to_string()], &output).unwrap());
        assert_eq!(replier.take(), ["Fetching catalogue meta", "Plugin 'second' does not have any release"]);

        meta_holder.set_meta_json_url(Some(&format!("{url}/nothing.json")));
        assert!(cmd_browse(&meta_holder, &replier, None).unwrap_err().to_string().starts_with("404 Client Error"));

        // the python requirements of a packed plugin
        let pack = |name: &str, files: &[(&str, &str)]| -> String {
            let path = dir.join(name);
            let mut zip_file = ZipWriter::new(File::create(&path).unwrap());
            for (file_name, content) in files {
                zip_file.start_file(*file_name, SimpleFileOptions::default()).unwrap();
                zip_file.write_all(content.as_bytes()).unwrap();
            }
            zip_file.finish().unwrap();
            path.display().to_string()
        };
        let lines: std::cell::RefCell<Vec<String>> = Default::default();
        let writeln = |line: String| lines.borrow_mut().push(line);
        let requirements =
            "# what it needs\r\nmcdreforged>=2.0.0\nrequests >= 2.0  # http\n\n  ruamel.yaml\n--index-url https://example.com\n";
        let with_file = pack(
            "a.mcdr",
            &[("mcdreforged.plugin.json", r#"{"id": "a", "version": "1.0.0"}"#), ("requirements.txt", requirements)],
        );
        assert_eq!(
            read_requirement_lines(&with_file, &writeln).unwrap(),
            Ok(vec!["requests >= 2.0  ".to_string(), "ruamel.yaml".to_string()])
        );
        let without_file =
            pack("b.mcdr", &[("mcdreforged.plugin.json", r#"{"id": "b", "version": "1.0.0", "schema_version": 9}"#)]);
        assert_eq!(read_requirement_lines(&without_file, &writeln).unwrap(), Ok(Vec::new()));
        assert!(lines.borrow()[0].starts_with("[WARN] Plugin metadata schema version 9 in "), "{lines:?}");
        let missing_file =
            pack("c.mcdr", &[("mcdreforged.plugin.json", r#"{"id": "c", "version": "1.0.0", "requirements_file": "deps.txt"}"#)]);
        assert_eq!(read_requirement_lines(&missing_file, &writeln).unwrap(), Err(1));
        assert!(lines.borrow()[1].ends_with("does not contain required requirements file 'deps.txt'"), "{lines:?}");
        let disabled = pack(
            "d.mcdr",
            &[
                ("mcdreforged.plugin.json", r#"{"id": "d", "version": "1.0.0", "requirements_file": null}"#),
                ("requirements.txt", "requests"),
            ],
        );
        assert_eq!(read_requirement_lines(&disabled, &writeln).unwrap(), Ok(Vec::new()));
        assert!(read_requirement_lines(&pack("e.mcdr", &[]), &writeln).is_err());
        assert_eq!(cmd_pipi(&[dir.join("nothing.mcdr").display().to_string()], None, true).unwrap(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
