//! Port of `mcdreforged/cli/cmd_reformat_config.py`.

use std::path::Path;
use std::process::ExitCode;
use std::{fs, io};

use crate::utils::pyformat::repr_str;
use crate::utils::resources_utils;
use crate::utils::yaml_data_storage::{parse_yaml_map, update_yaml_text, YamlDataStorage};

/// Write the configuration again in the layout of the default configuration file, with the values of the input file
fn reformat(input_text: &str) -> Result<String, String> {
    let data = parse_yaml_map(input_text)?;
    let mut new_data = parse_yaml_map(resources_utils::DEFAULT_CONFIG)?;
    YamlDataStorage::merge_dict(&data, &mut new_data);
    Ok(update_yaml_text(resources_utils::DEFAULT_CONFIG, &new_data))
}

pub fn reformat_config(input_path: &Path, output_path: Option<&Path>) -> ExitCode {
    let output_path = output_path.unwrap_or(input_path);
    let repr = |path: &Path| repr_str(&path.display().to_string());

    println!("Reformatting configuration file {} to {}", repr(input_path), repr(output_path));

    let input_text = match fs::read_to_string(input_path) {
        Ok(input_text) => input_text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            println!("Input file {} does not exist", repr(input_path));
            return ExitCode::FAILURE;
        }
        Err(e) => {
            println!("Failed to read input file {}: {e}", repr(input_path));
            return ExitCode::FAILURE;
        }
    };
    let output_text = match reformat(&input_text) {
        Ok(output_text) => output_text,
        Err(e) => {
            println!("Failed to load yaml from file {}: {e}", repr(input_path));
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = fs::write(output_path, output_text) {
        println!("Failed to write output file {}: {e}", repr(output_path));
        return ExitCode::FAILURE;
    }

    println!("Reformatting completed");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reformatting() {
        let output = reformat(
            "handler: bukkit_handler\nrcon:\n  enable: true\n  port: 12345\nplugin_directories: [a, b]\nunknown_option: 1\n",
        )
        .unwrap();
        // the comments of the default configuration file are there, with the values of the input
        assert!(output.lines().filter(|line| line.trim_start().starts_with('#')).count() > 20, "{output}");
        let data = parse_yaml_map(&output).unwrap();
        assert_eq!(data["handler"], "bukkit_handler");
        assert_eq!((&data["rcon"]["enable"], &data["rcon"]["port"]), (&serde_json::json!(true), &serde_json::json!(12345)));
        assert_eq!(data["plugin_directories"], serde_json::json!(["a", "b"]));
        // what is not in the input keeps its default
        assert_eq!(data["language"], "en_us");
        let default_data = parse_yaml_map(resources_utils::DEFAULT_CONFIG).unwrap();
        assert_eq!(data["rcon"]["password"], default_data["rcon"]["password"]);

        assert!(reformat("a: [1, 2").is_err());
    }
}
