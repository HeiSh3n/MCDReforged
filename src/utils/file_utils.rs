//! Port of `mcdreforged/utils/file_utils.py`.

use std::path::{Path, PathBuf};
use std::{fs, io};

/// List the files in the directory whose name ends with the suffix
pub fn list_file_with_suffix(directory: impl AsRef<Path>, suffix: &str) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_file() && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with(suffix)) {
            files.push(path);
        }
    }
    Ok(files)
}

pub fn touch_directory(directory_path: impl AsRef<Path>) -> io::Result<()> {
    fs::create_dir_all(directory_path)
}

/// The suffix of the file name, with the dot, e.g. `.py`. An empty str if there is no dot
pub fn get_file_suffix(file_path: impl AsRef<Path>) -> String {
    let file_name = file_path.as_ref().file_name().and_then(|name| name.to_str()).unwrap_or("");
    file_name.rfind('.').map(|index| file_name[index..].to_string()).unwrap_or_default()
}

/// Write the file through a temp file next to it, so the file never ends up half written
pub fn safe_write(target_file_path: impl AsRef<Path>, content: &[u8]) -> io::Result<()> {
    let target = target_file_path.as_ref();
    let mut temp_name = target.file_name().unwrap_or_default().to_os_string();
    temp_name.push(".tmp");
    let temp = target.with_file_name(temp_name);
    fs::write(&temp, content)?;
    fs::rename(&temp, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix() {
        assert_eq!(get_file_suffix("plugins/my_plugin.mcdr"), ".mcdr");
        assert_eq!(get_file_suffix("a.b/plugin"), "");
        assert_eq!(get_file_suffix("a.tar.gz"), ".gz");
    }
}
