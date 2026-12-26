//! Port of `mcdreforged/plugin/installer/types.py`.

use chrono::NaiveDateTime;
use indexmap::IndexMap;

use crate::constants::core;
use crate::plugin::meta::version::Version;

pub type PluginId = String;
/// The versions that the plugins are resolved to, in the order that they got chosen
pub type PluginResolution = IndexMap<PluginId, Version>;
pub type PackageRequirements = Vec<String>;

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseData {
    pub version: String,
    pub tag_name: String,
    pub url: String,
    pub created_at: NaiveDateTime,
    pub dependencies: IndexMap<PluginId, String>,
    pub requirements: Vec<String>,
    pub asset_id: i64,
    pub file_name: String,
    pub file_size: u64,
    pub file_url: String,
    pub file_sha256: String,
    /// If it stands for a plugin that is installed, instead of a release in the catalogue.
    /// Upstream has the subclass `LocalReleaseData` for it
    pub is_local: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginData {
    pub id: PluginId,
    pub name: Option<String>,
    pub repos_url: String,
    pub repos_owner: String,
    pub repos_name: String,
    pub latest_version: Option<String>,
    /// lang -> text
    pub description: IndexMap<String, String>,
    pub releases: IndexMap<String, ReleaseData>,
}

impl PluginData {
    pub fn latest_version_parsed(&self) -> Option<Version> {
        self.latest_version.as_deref().and_then(|version| Version::new(version).ok())
    }

    pub fn repos_pair(&self) -> String {
        format!("{}/{}", self.repos_owner, self.repos_name)
    }

    pub fn description_for(&self, language: &str) -> Option<&str> {
        self.description.get(language).or_else(|| self.description.get(core::DEFAULT_LANGUAGE)).map(String::as_str)
    }
}

/// The plugins that are known, with their releases. Port of `MetaRegistry` and its subclasses
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetaRegistry {
    pub plugins: IndexMap<PluginId, PluginData>,
}

impl MetaRegistry {
    pub fn new(plugins: IndexMap<PluginId, PluginData>) -> Self {
        Self { plugins }
    }

    pub fn get(&self, plugin_id: &str) -> Option<&PluginData> {
        self.plugins.get(plugin_id)
    }

    pub fn contains(&self, plugin_id: &str) -> bool {
        self.plugins.contains_key(plugin_id)
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// The plugins of all the registries: the releases of a plugin are put together, and the newest latest version wins.
    /// Port of `MergedMetaRegistry`
    pub fn merged<'a>(sources: impl IntoIterator<Item = &'a MetaRegistry>) -> Self {
        let mut plugins: IndexMap<PluginId, PluginData> = IndexMap::new();
        for source in sources {
            for (plugin_id, plugin_data) in &source.plugins {
                let Some(existing) = plugins.get_mut(plugin_id) else {
                    plugins.insert(plugin_id.clone(), plugin_data.clone());
                    continue;
                };
                existing.releases.extend(plugin_data.releases.clone());
                let is_newer = match (existing.latest_version_parsed(), plugin_data.latest_version_parsed()) {
                    (None, _) => existing.latest_version.is_none(),
                    (Some(existing_version), Some(version)) => existing_version < version,
                    (Some(_), None) => false,
                };
                if is_newer {
                    existing.latest_version = plugin_data.latest_version.clone();
                    existing.description = plugin_data.description.clone();
                }
            }
        }
        Self { plugins }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plugin with the releases `(version, dependencies)`, the first one is the latest
    pub(crate) fn plugin(plugin_id: &str, releases: &[(&str, &[(&str, &str)])]) -> PluginData {
        let release = |(version, dependencies): &(&str, &[(&str, &str)])| ReleaseData {
            version: version.to_string(),
            tag_name: format!("v{version}"),
            url: format!("https://github.com/owner/{plugin_id}/releases/tag/v{version}"),
            created_at: NaiveDateTime::default(),
            dependencies: dependencies.iter().map(|(id, requirement)| (id.to_string(), requirement.to_string())).collect(),
            requirements: Vec::new(),
            asset_id: 1,
            file_name: format!("{plugin_id}-v{version}.mcdr"),
            file_size: 0,
            file_url: String::new(),
            file_sha256: String::new(),
            is_local: false,
        };
        PluginData {
            id: plugin_id.to_string(),
            name: Some(plugin_id.to_uppercase()),
            repos_url: format!("https://github.com/owner/{plugin_id}"),
            repos_owner: "owner".to_string(),
            repos_name: plugin_id.to_string(),
            latest_version: releases.first().map(|(version, _)| version.to_string()),
            description: IndexMap::from([("en_us".to_string(), format!("The {plugin_id} plugin"))]),
            releases: releases.iter().map(|r| (r.0.to_string(), release(r))).collect(),
        }
    }

    pub(crate) fn registry(plugins: Vec<PluginData>) -> MetaRegistry {
        MetaRegistry::new(plugins.into_iter().map(|plugin| (plugin.id.clone(), plugin)).collect())
    }

    #[test]
    fn merging() {
        let mut local = plugin("a", &[("1.0.0", &[])]);
        local.description = IndexMap::from([("en_us".to_string(), "local".to_string())]);
        let catalogue = registry(vec![plugin("a", &[("1.2.0", &[]), ("1.1.0", &[])]), plugin("b", &[])]);
        let merged = MetaRegistry::merged([&catalogue, &registry(vec![local.clone(), plugin("c", &[("3.0.0", &[])])])]);
        assert_eq!(merged.plugins.keys().collect::<Vec<_>>(), ["a", "b", "c"]);
        let a = merged.get("a").unwrap();
        assert_eq!(a.releases.keys().collect::<Vec<_>>(), ["1.2.0", "1.1.0", "1.0.0"]);
        assert_eq!((a.latest_version.as_deref(), a.description_for("zh_cn")), (Some("1.2.0"), Some("The a plugin")));
        assert_eq!(a.repos_pair(), "owner/a");
        assert_eq!(a.latest_version_parsed().unwrap().to_string(), "1.2.0");

        // the other way around: the newer latest version takes over, with its description
        let merged = MetaRegistry::merged([&registry(vec![local]), &catalogue]);
        let a = merged.get("a").unwrap();
        assert_eq!(a.releases.keys().collect::<Vec<_>>(), ["1.0.0", "1.2.0", "1.1.0"]);
        assert_eq!((a.latest_version.as_deref(), a.description_for("en_us")), (Some("1.2.0"), Some("The a plugin")));
        // a plugin without a release takes the latest version of the other one
        assert_eq!(merged.get("b").unwrap().latest_version, None);
        assert!(merged.contains("b") && !merged.contains("c") && merged.len() == 2 && !merged.is_empty());
    }
}
