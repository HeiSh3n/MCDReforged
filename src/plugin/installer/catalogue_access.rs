//! Port of `mcdreforged/plugin/installer/catalogue_access.py`.

use std::path::{Component, Path, PathBuf};

use super::downloader::{width_limited, DownloadError, ReleaseDownloader, ShowProgressPolicy};
use super::types::{MetaRegistry, PluginData};
use crate::minecraft::rtext::{MessageText, RColor, RText, RTextBuilder};
use crate::utils::pyformat::repr_str;
use crate::utils::replier::Replier;
use crate::utils::text_utils::Table;

/// If the chars of the keyword are in the text, in their order
pub fn is_subsequence(keyword: &str, s: &str) -> bool {
    let mut keyword = keyword.chars().peekable();
    for ch in s.chars() {
        keyword.next_if_eq(&ch);
    }
    keyword.peek().is_none()
}

pub struct PluginCatalogueAccess;

impl PluginCatalogueAccess {
    /// The plugins that the keyword matches: the ones whose id matches go first, then the ones whose name matches,
    /// then the ones whose description has it
    pub fn filter_sort<'a>(
        plugins_input: impl IntoIterator<Item = &'a PluginData>,
        keyword: Option<&str>,
    ) -> Vec<&'a PluginData> {
        let plugins: Vec<&PluginData> = plugins_input.into_iter().collect();
        let Some(keyword) = keyword else {
            return plugins;
        };
        let keyword = keyword.to_lowercase();
        // ponytail: a plugin without a name does not match with its name. Upstream cannot compare such a plugin with the others
        let score = |plugin: &PluginData| {
            (
                is_subsequence(&keyword, &plugin.id.to_lowercase()),
                plugin.name.as_ref().is_some_and(|name| !name.is_empty() && is_subsequence(&keyword, &name.to_lowercase())),
                plugin.description.values().any(|text| !text.is_empty() && text.to_lowercase().contains(&keyword)),
            )
        };
        let mut scored: Vec<((bool, bool, bool), &PluginData)> =
            plugins.into_iter().map(|plugin| (score(plugin), plugin)).collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        scored.into_iter().filter(|((id, name, description), _)| *id || *name || *description).map(|(_, plugin)| plugin).collect()
    }

    /// Show the plugins as a table. Returns the count of them
    pub fn list_plugin(
        meta: &MetaRegistry,
        replier: &dyn Replier,
        keyword: Option<&str>,
        table_header: Option<[MessageText; 4]>,
    ) -> usize {
        fn na_or_width_limited(s: Option<&str>, n: usize) -> MessageText {
            match s {
                None => MessageText::RText(RText::new("N/A").color(RColor::Gray)),
                Some(s) => width_limited(s, n),
            }
        }

        let plugins = Self::filter_sort(meta.plugins.values(), keyword);
        let table_header = table_header.unwrap_or_else(|| ["ID", "Name", "Version", "Description"].map(MessageText::from));
        let mut table = Table::new(Some(table_header.to_vec()));
        for plugin in &plugins {
            table.add_row(vec![
                MessageText::Str(plugin.id.clone()),
                na_or_width_limited(plugin.name.as_deref(), 48),
                na_or_width_limited(plugin.latest_version.as_deref(), 30),
                na_or_width_limited(plugin.description_for(&replier.language()), 256),
            ]);
        }
        table.dump_to(replier);
        plugins.len()
    }

    /// Download the latest release of the plugins to the directory. Returns if all of them got downloaded
    pub fn download_plugin(
        meta: &MetaRegistry,
        replier: &dyn Replier,
        plugin_ids: &[String],
        target_dir: &Path,
    ) -> Result<bool, DownloadError> {
        let reply = |message: String| replier.reply(MessageText::Str(message));
        if !target_dir.is_dir() {
            reply(format!("{} is not a valid directory", target_dir.display()));
            return Ok(false);
        }
        if let Some(plugin_id) = plugin_ids.iter().find(|plugin_id| !meta.contains(plugin_id)) {
            reply(format!("Plugin {} does not exist", repr_str(plugin_id)));
            return Ok(false);
        }

        for plugin_id in plugin_ids {
            let plugin = &meta.plugins[plugin_id];
            let Some(latest_version) = &plugin.latest_version else {
                reply(format!("Plugin {} does not have any release", repr_str(plugin_id)));
                return Ok(false);
            };
            let release = plugin.releases.get(latest_version).ok_or_else(|| DownloadError::Failed(repr_str(latest_version)))?;

            // like pathlib, without the `.` of the current directory
            let is_current = |component: &Component| matches!(component, Component::CurDir);
            let file_path =
                target_dir.components().filter(|component| !is_current(component)).collect::<PathBuf>().join(&release.file_name);
            let size = release.file_size as f64 / 1024.0;
            reply(format!("Downloading {plugin_id}@{} to {} ({size:.1}KiB)", release.version, file_path.display()));
            ReleaseDownloader::new(release, file_path, replier)
                .download(ShowProgressPolicy::Full, ReleaseDownloader::DEFAULT_RETRY_COUNT)?;
        }

        // upstream has the plural for one plugin as well
        reply(format!(
            "Downloaded {} plugin{}: {}",
            plugin_ids.len(),
            if plugin_ids.is_empty() { "" } else { "s" },
            plugin_ids.join(", ")
        ));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::plugin::installer::downloader::tests::{release, Recorder};
    use crate::plugin::installer::types::tests::{plugin, registry};
    use crate::utils::request_utils::tests::serve;

    #[test]
    fn filtering() {
        assert!(is_subsequence("", "abc") && is_subsequence("ac", "abc") && is_subsequence("abc", "abc"));
        assert!(!is_subsequence("ca", "abc") && !is_subsequence("abcd", "abc") && !is_subsequence("a", ""));

        let mut nameless = plugin("zzz", &[]);
        (nameless.name, nameless.description) = (None, [("en_us".to_string(), "Makes a BACKUP of things".to_string())].into());
        let mut named = plugin("qqq", &[("1.0.0", &[])]);
        named.name = Some("Quick Backup".to_string());
        let meta = registry(vec![
            nameless,
            plugin("other", &[]),
            named,
            plugin("backup_tool", &[("2.0.0", &[])]),
            plugin("b_a_c_k_u_p", &[]),
        ]);
        let ids = |keyword: Option<&str>| -> Vec<&str> {
            PluginCatalogueAccess::filter_sort(meta.plugins.values(), keyword).iter().map(|plugin| plugin.id.as_str()).collect()
        };
        assert_eq!(ids(None), ["zzz", "other", "qqq", "backup_tool", "b_a_c_k_u_p"]);
        // by id (and name, which is the id in upper case here), by name, by description
        assert_eq!(ids(Some("BackUp")), ["backup_tool", "b_a_c_k_u_p", "qqq", "zzz"]);
        assert_eq!(ids(Some("the other")), ["other"]);
        assert!(ids(Some("nothing like it")).is_empty());

        let replier = Recorder::default();
        assert_eq!(PluginCatalogueAccess::list_plugin(&meta, &replier, Some("backup"), None), 4);
        assert_eq!(
            replier.take(),
            [
                "ID            Name           Version   Description",
                "backup_tool   BACKUP_TOOL    2.0.0     The backup_tool plugin",
                "b_a_c_k_u_p   B_A_C_K_U_P    N/A       The b_a_c_k_u_p plugin",
                "qqq           Quick Backup   1.0.0     The qqq plugin",
                "zzz           N/A            N/A       Makes a BACKUP of things",
            ]
        );
        let header = ["a", "b", "c", "d"].map(MessageText::from);
        assert_eq!(PluginCatalogueAccess::list_plugin(&meta, &replier, Some("nothing like it"), Some(header)), 0);
        assert_eq!(replier.take(), ["a   b   c   d"]);
    }

    #[test]
    fn downloading() {
        let url = serve(|_| ("200 OK", b"the plugin file".to_vec()));
        let mut thing = plugin("thing", &[("1.0.0", &[])]);
        thing.releases[0] = release(&format!("{url}/thing.mcdr"), b"the plugin file");
        let meta = registry(vec![thing, plugin("unreleased", &[])]);
        let dir = std::env::temp_dir().join(format!("mcdr_catalogue_access_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let replier = Recorder::default();
        let download = |plugin_ids: &[&str]| {
            let plugin_ids: Vec<String> = plugin_ids.iter().map(|plugin_id| plugin_id.to_string()).collect();
            let result = PluginCatalogueAccess::download_plugin(&meta, &replier, &plugin_ids, &dir);
            (result, replier.take())
        };

        assert_eq!(download(&["thing"]), (Ok(false), vec![format!("{} is not a valid directory", dir.display())]));
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(download(&["thing", "what"]), (Ok(false), vec!["Plugin 'what' does not exist".to_string()]));
        assert_eq!(download(&["unreleased"]), (Ok(false), vec!["Plugin 'unreleased' does not have any release".to_string()]));

        let (result, lines) = download(&["thing"]);
        let file_path = dir.join("thing-v1.0.0.mcdr");
        assert_eq!(result, Ok(true));
        assert_eq!(lines.first().unwrap(), &format!("Downloading thing@1.0.0 to {} (0.0KiB)", file_path.display()));
        assert_eq!(lines.last().unwrap(), "Downloaded 1 plugins: thing");
        assert_eq!(fs::read(&file_path).unwrap(), b"the plugin file");
        let _ = fs::remove_dir_all(&dir);
    }
}
