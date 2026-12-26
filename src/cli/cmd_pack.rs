//! Port of `mcdreforged/cli/cmd_pack.py`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::constants::plugin as plugin_constant;
use crate::minecraft::rtext::FmtArg;
use crate::plugin::meta::metadata::{Metadata, PluginMetadataJsonModel, RequirementsFileMode};
use crate::utils::file_utils;
use crate::utils::pyformat::{self, repr_bytes, repr_str};

#[derive(Args, Debug, Clone)]
pub struct PackArgs {
    /// The input directory which the plugin is in
    #[arg(short, long, default_value = ".")]
    pub input: String,

    /// The output directory to store the zipped plugin
    #[arg(short, long, default_value = ".")]
    pub output: String,

    /// A specific name for the output zipped plugin file. If not provided, the metadata-specific name or a default name will be used
    #[arg(short, long)]
    pub name: Option<String>,

    /// A list of gitignore-like patterns specifying files and directories to ignore during plugin packing,
    /// relative to the --input path. Overrides values from --ignore-file
    #[arg(long, num_args = 1.., value_name = "IGNORE_PATTERN")]
    pub ignore_patterns: Vec<String>,

    /// The path to a UTF-8-encoded gitignore-like file whose contents are used as the --ignore-patterns parameter.
    /// The file path and patterns must be relative to the --input path
    #[arg(long, default_value = ".gitignore")]
    pub ignore_file: String,

    /// Add a "#!"-prefixed shebang line to the packed plugin, making it executable on POSIX.
    /// By default, no shebang line is added. Example: --shebang "/usr/bin/env python3"
    #[arg(long)]
    pub shebang: Option<String>,
}

type Writeln<'a> = &'a mut dyn FnMut(String);

fn create_ignore_filter<'a>(lines: impl IntoIterator<Item = &'a str>) -> Result<Gitignore, String> {
    let mut builder = GitignoreBuilder::new("");
    for line in lines {
        builder.add_line(None, line).map_err(|e| e.to_string())?;
    }
    builder.build().map_err(|e| e.to_string())
}

fn read_ignore_file(file: &Path, writeln: Writeln) -> Option<Gitignore> {
    let result = fs::read_to_string(file).map_err(|e| e.to_string()).and_then(|text| create_ignore_filter(text.lines()));
    match result {
        Ok(ignore_filter) => Some(ignore_filter),
        Err(e) => {
            writeln(format!("Failed to read ignore file {}: {e}", file.display()));
            None
        }
    }
}

struct Packer<'a> {
    zip_file: ZipWriter<File>,
    ignore_filter: Gitignore,
    file_counter: usize,
    written_arc_names: HashSet<String>,
    writeln: Writeln<'a>,
}

/// The name in the archive: with forward slashes
fn as_posix(arc_name: &Path) -> String {
    arc_name.components().map(|component| component.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// The files, and then the directories, of the directory and all the directories inside, from the top to the bottom
fn walk(directory: &Path, result: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries: Vec<PathBuf> =
        fs::read_dir(directory)?.map(|entry| entry.map(|entry| entry.path())).collect::<io::Result<_>>()?;
    entries.sort();
    let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = entries.into_iter().partition(|path| path.is_dir());
    result.extend(files);
    result.extend(dirs.iter().cloned());
    for dir in dirs {
        walk(&dir, result)?;
    }
    Ok(())
}

impl Packer<'_> {
    fn is_ignored(&self, arc_name: &Path, is_dir: bool) -> bool {
        self.ignore_filter.matched_path_or_any_parents(arc_name, is_dir).is_ignore()
    }

    fn zip_write(&mut self, path: &Path, arc_name: &Path) -> io::Result<()> {
        let arc_name = as_posix(arc_name);
        if path.is_dir() {
            self.zip_file.add_directory(arc_name.clone(), SimpleFileOptions::default()).map_err(io::Error::other)?;
        } else {
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            self.zip_file.start_file(arc_name.clone(), options).map_err(io::Error::other)?;
            io::copy(&mut File::open(path)?, &mut self.zip_file)?;
        }
        self.written_arc_names.insert(arc_name);
        self.file_counter += 1;
        Ok(())
    }

    fn write(&mut self, base_path: &Path, directory_only: bool, arcname: Option<&str>) -> io::Result<()> {
        let arc_name = arcname.map_or_else(|| PathBuf::from(base_path.file_name().unwrap_or_default()), PathBuf::from);
        if self.is_ignored(&arc_name, base_path.is_dir()) {
            return Ok(());
        }
        if base_path.is_dir() {
            self.zip_write(base_path, &arc_name)?;
            (self.writeln)(format!("Creating directory: {} -> {}", base_path.display(), arc_name.display()));
            let mut paths = Vec::new();
            walk(base_path, &mut paths)?;
            for full_path in paths {
                let file_arc_name = arc_name.join(full_path.strip_prefix(base_path).unwrap_or(&full_path));
                if self.is_ignored(&file_arc_name, full_path.is_dir()) {
                    continue;
                }
                self.zip_write(&full_path, &file_arc_name)?;
                (self.writeln)(format!("  Written: {} -> {}", full_path.display(), file_arc_name.display()));
            }
        } else if base_path.is_file() && !directory_only {
            self.zip_write(base_path, &arc_name)?;
            (self.writeln)(format!("Writing single file: {} -> {}", base_path.display(), arc_name.display()));
        } else {
            (self.writeln)(format!("[WARN] {} not found! ignored", base_path.display()));
        }
        Ok(())
    }
}

pub fn make_packed_plugin(args: &PackArgs, quiet: bool) {
    let mut writeln = |line: String| {
        if !quiet {
            println!("{line}");
        }
    };
    if let Err(e) = pack(args, &mut writeln) {
        // upstream ends with the traceback of the error
        eprintln!("Failed to pack the plugin: {e}");
    }
}

fn pack(args: &PackArgs, writeln: Writeln) -> io::Result<()> {
    let input_dir = Path::new(&args.input);
    let output_dir = Path::new(&args.output);
    let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);

    let mut ignore_filter: Option<Gitignore> = None;
    if !args.ignore_patterns.is_empty() {
        let patterns: Vec<String> = args.ignore_patterns.iter().map(|pattern| repr_str(pattern)).collect();
        writeln(format!("Using ignore file patterns [{}]", patterns.join(", ")));
        ignore_filter = Some(create_ignore_filter(args.ignore_patterns.iter().map(String::as_str)).map_err(invalid)?);
    } else if !args.ignore_file.is_empty() {
        ignore_filter = read_ignore_file(&input_dir.join(&args.ignore_file), writeln);
        if ignore_filter.is_some() {
            writeln(format!("Loaded ignore file patterns from {}", args.ignore_file));
        }
    }
    let ignore_filter = ignore_filter.unwrap_or_else(Gitignore::empty);

    if !input_dir.is_dir() {
        writeln(format!("Invalid input directory {}", input_dir.display()));
        return Ok(());
    }
    if !output_dir.is_dir() {
        fs::create_dir(output_dir)?;
    }

    let meta_file_path = input_dir.join(plugin_constant::PLUGIN_META_FILE);
    if !meta_file_path.is_file() {
        writeln(format!("Plugin metadata file {} not found", meta_file_path.display()));
        return Ok(());
    }
    let loaded = fs::read_to_string(&meta_file_path)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string()))
        .and_then(|data| PluginMetadataJsonModel::validate(&data))
        .and_then(|meta_model| Ok((Metadata::create(&meta_model, None)?, meta_model)));
    let (meta, meta_model) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            writeln(format!("Fail to load plugin metadata from {}: {e}", meta_file_path.display()));
            return Ok(());
        }
    };
    writeln(format!("Plugin ID: {}", meta.id));
    writeln(format!("Plugin version: {}", meta.version));
    let schema_version = meta_model.get("schema_version").and_then(serde_json::Value::as_u64).unwrap_or(1);
    if schema_version > u64::from(plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION) {
        writeln(format!(
            "[WARN] Plugin metadata schema version {schema_version} is newer than the latest supported version {}, parsing known fields only",
            plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION,
        ));
    }
    let requirements_file = &meta.requirements_file;
    let mut requirements_to_pack: Option<(PathBuf, String)> = None;
    if let (false, Some(requirements_path)) =
        (requirements_file.mode() == RequirementsFileMode::Disabled, requirements_file.path())
    {
        let req_file_path = input_dir.join(requirements_path);
        let is_required = requirements_file.mode() == RequirementsFileMode::Required;
        if req_file_path.is_file() {
            if is_required && ignore_filter.matched_path_or_any_parents(requirements_path, false).is_ignore() {
                writeln(format!("Required requirements file {} is excluded by pack ignore rules", repr_str(requirements_path)));
                return Ok(());
            }
            requirements_to_pack = Some((req_file_path, requirements_path.to_string()));
        } else if is_required {
            writeln(format!("Requirements file {} not found", req_file_path.display()));
            return Ok(());
        }
    }
    let file_name = args.name.clone().or_else(|| meta.archive_name.clone()).unwrap_or_else(|| {
        let name = meta.name.replace(' ', "");
        format!("{}-v{}", if name.is_empty() { &meta.id } else { &name }, meta.version)
    });

    let format_kwargs =
        [("id".to_string(), FmtArg::from(&meta.id)), ("version".to_string(), FmtArg::from(meta.version.to_string()))];
    let mut file_name = pyformat::format::<FmtArg>(&file_name, &[], &format_kwargs).map_err(invalid)?;
    if !plugin_constant::PACKED_PLUGIN_FILE_SUFFIXES.contains(&file_utils::get_file_suffix(&file_name).as_str()) {
        file_name.push_str(plugin_constant::PACKED_PLUGIN_FILE_SUFFIXES[0]);
    }

    writeln(format!("Packing plugin {} into {} ...", repr_str(&meta.id), repr_str(&file_name)));
    let packed_plugin_path = output_dir.join(&file_name);
    let mut fd = File::create(&packed_plugin_path)?;
    if let Some(shebang) = args.shebang.as_deref().filter(|shebang| !shebang.is_empty()) {
        let shebang = format!("#!{shebang}\n").into_bytes();
        fd.write_all(&shebang)?;
        writeln(format!("Added shebang {}", repr_bytes(&shebang)));
    }

    let mut packer =
        Packer { zip_file: ZipWriter::new(fd), ignore_filter, file_counter: 0, written_arc_names: HashSet::new(), writeln };
    packer.write(&meta_file_path, false, None)?; // metadata
    packer.write(&input_dir.join(&meta.id), true, None)?; // source module
    for resource_path in meta.resources.iter().flatten() {
        packer.write(&input_dir.join(resource_path), false, None)?; // resources
    }
    if let Some((req_file_path, req_file_arcname)) = requirements_to_pack {
        if !packer.written_arc_names.contains(&req_file_arcname) {
            packer.write(&req_file_path, false, Some(&req_file_arcname))?;
        }
    }
    let Packer { zip_file, file_counter, writeln, .. } = packer;
    zip_file.finish().map_err(io::Error::other)?;

    #[cfg(unix)]
    if args.shebang.as_deref().is_some_and(|shebang| !shebang.is_empty()) {
        // chmod +x
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&packed_plugin_path)?.permissions();
        permissions.set_mode(permissions.mode() | 0o100);
        fs::set_permissions(&packed_plugin_path, permissions)?;
    }

    writeln(format!("Packed {file_counter} files/folders into {}", repr_str(&file_name)));
    writeln("Done".to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::utils::yaml_data_storage::tests::TempDir;

    fn run(args: &PackArgs) -> Vec<String> {
        let mut lines = Vec::new();
        pack(args, &mut |line| lines.push(line)).unwrap();
        lines
    }

    fn archive_names(path: &Path) -> Vec<String> {
        let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
        (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().unwrap().to_string()).collect()
    }

    #[test]
    fn packing() {
        let dir = TempDir::new("cmd_pack");
        let input = dir.0.join("my_plugin");
        let write = |path: &str, content: &str| {
            let path = input.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        };
        write(
            "mcdreforged.plugin.json",
            r#"{"id": "my_plugin", "version": "1.2.3", "name": "My Plugin", "resources": ["lang", "LICENSE", "nothing"]}"#,
        );
        write("my_plugin/__init__.py", "def on_load(server, old): pass\n");
        write("my_plugin/sub/tool.py", "X = 1\n");
        write("my_plugin/__pycache__/tool.pyc", "cache");
        write("lang/en_us.yml", "my_plugin:\n  hello: Hello\n");
        write("LICENSE", "free");
        write("requirements.txt", "requests\n");
        write("not_packed.txt", "x");
        write(".gitignore", "__pycache__/\n");

        let args = |name: Option<&str>, shebang: Option<&str>, ignore_patterns: &[&str]| PackArgs {
            input: input.display().to_string(),
            output: dir.0.join("out").display().to_string(),
            name: name.map(str::to_string),
            ignore_patterns: ignore_patterns.iter().map(|pattern| pattern.to_string()).collect(),
            ignore_file: ".gitignore".to_string(),
            shebang: shebang.map(str::to_string),
        };

        let lines = run(&args(None, None, &[]));
        assert_eq!(lines[..3], ["Loaded ignore file patterns from .gitignore", "Plugin ID: my_plugin", "Plugin version: 1.2.3"]);
        assert_eq!(lines[3], "Packing plugin 'my_plugin' into 'MyPlugin-v1.2.3.mcdr' ...");
        assert!(
            lines.iter().any(|line| line.starts_with("[WARN] ") && line.ends_with("nothing not found! ignored")),
            "{lines:#?}"
        );
        assert_eq!(lines[lines.len() - 2..], ["Packed 9 files/folders into 'MyPlugin-v1.2.3.mcdr'", "Done"]);
        let packed = dir.0.join("out").join("MyPlugin-v1.2.3.mcdr");
        assert_eq!(
            archive_names(&packed),
            [
                "mcdreforged.plugin.json",
                "my_plugin/",
                "my_plugin/__init__.py",
                "my_plugin/sub/",
                "my_plugin/sub/tool.py",
                "lang/",
                "lang/en_us.yml",
                "LICENSE",
                "requirements.txt"
            ]
        );
        let mut archive = zip::ZipArchive::new(File::open(&packed).unwrap()).unwrap();
        let mut content = String::new();
        archive.by_name("my_plugin/sub/tool.py").unwrap().read_to_string(&mut content).unwrap();
        assert_eq!(content, "X = 1\n");

        // a given name with the fields of the plugin, a shebang, and the patterns that replace the ignore file
        let lines = run(&args(Some("{id}_{version}.pyz"), Some("/usr/bin/env python3"), &["sub/", "*.yml"]));
        assert_eq!(lines[0], "Using ignore file patterns ['sub/', '*.yml']");
        assert!(lines.contains(&r"Added shebang b'#!/usr/bin/env python3\n'".to_string()), "{lines:#?}");
        let packed = dir.0.join("out").join("my_plugin_1.2.3.pyz");
        assert!(fs::read(&packed).unwrap().starts_with(b"#!/usr/bin/env python3\nPK"));
        assert_eq!(
            archive_names(&packed),
            [
                "mcdreforged.plugin.json",
                "my_plugin/",
                "my_plugin/__init__.py",
                "my_plugin/__pycache__/",
                "my_plugin/__pycache__/tool.pyc",
                "lang/",
                "LICENSE",
                "requirements.txt"
            ]
        );

        // what stops the packing
        write("mcdreforged.plugin.json", r#"{"id": "my_plugin", "version": "1.2.3", "requirements_file": "deps.txt"}"#);
        assert!(run(&args(None, None, &[])).last().unwrap().ends_with("deps.txt not found"));
        write("deps.txt", "requests\n");
        assert_eq!(
            run(&args(None, None, &["deps.txt"])).last().unwrap(),
            "Required requirements file 'deps.txt' is excluded by pack ignore rules"
        );
        assert!(archive_names(&{
            run(&args(Some("with_deps"), None, &[]));
            dir.0.join("out").join("with_deps.mcdr")
        })
        .contains(&"deps.txt".to_string()));
        write("mcdreforged.plugin.json", r#"{"id": "Bad Id", "version": "1.2.3"}"#);
        assert!(run(&args(None, None, &[])).last().unwrap().starts_with("Fail to load plugin metadata from "));
        fs::remove_file(input.join("mcdreforged.plugin.json")).unwrap();
        assert!(run(&args(None, None, &[])).last().unwrap().ends_with("mcdreforged.plugin.json not found"));
        let mut missing = args(None, None, &[]);
        missing.input = dir.0.join("nowhere").display().to_string();
        assert!(run(&missing).last().unwrap().starts_with("Invalid input directory "));
    }
}
