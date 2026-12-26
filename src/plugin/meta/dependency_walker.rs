//! Port of `mcdreforged/plugin/meta/dependency_walker.py`.

use std::collections::HashSet;
use std::fmt;

use indexmap::IndexMap;

use super::version::{Version, VersionRequirement};
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::translation::translator::Translator;
use crate::utils::pyformat::repr_str;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencyErrorKind {
    /// The plugin failed in a previous visit
    AlreadyFailed,
    ParentFail,
    NotFound,
    NotMet,
    Loop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyError {
    pub kind: DependencyErrorKind,
    pub message: String,
}

impl fmt::Display for DependencyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DependencyError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisitingState {
    Unvisited,
    Pass,
    Fail,
}

impl fmt::Display for VisitingState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unvisited => "VisitingState.UNVISITED",
            Self::Pass => "VisitingState.PASS",
            Self::Fail => "VisitingState.FAIL",
        })
    }
}

struct PluginHolder {
    state: VisitingState,
    /// The plugins that depend on this one
    children: Vec<String>,
    topo_order: i64,
    error: Option<DependencyError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkResult {
    pub plugin_id: String,
    pub success: bool,
    pub reason: Option<DependencyError>,
}

/// What the walker needs to know about a loaded plugin
#[derive(Debug, Clone)]
pub struct WalkPlugin {
    pub id: String,
    /// The name of the plugin for display
    pub name: String,
    pub version: Version,
    pub dependencies: IndexMap<String, VersionRequirement>,
    pub is_builtin: bool,
}

/// What a query on the walk result fails with
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkQueryError {
    NotWalked,
    NotInWalkTarget(String),
    Dependency(DependencyError),
}

impl fmt::Display for WalkQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWalked => f.write_str("Haven't walked yet"),
            Self::NotInWalkTarget(plugin_id) => write!(f, "Given plugin {plugin_id} is not in walk target"),
            Self::Dependency(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for WalkQueryError {}

pub struct DependencyWalker {
    /// All plugins, including the builtin ones
    plugins: IndexMap<String, WalkPlugin>,
    tr: Translator,
    holders: IndexMap<String, PluginHolder>,
    /// The plugins that are being visited, from the first one to the current one
    stack: Vec<String>,
    topo_order: Vec<String>,
    walked: bool,
    walk_plugin_ids: HashSet<String>,
}

impl DependencyWalker {
    /// `plugins`: all loaded plugins. The regular ones, which are those that are not builtin, are what gets walked
    pub fn new(plugins: impl IntoIterator<Item = WalkPlugin>) -> Self {
        Self {
            plugins: plugins.into_iter().map(|plugin| (plugin.id.clone(), plugin)).collect(),
            tr: Translator::internal("dependency_walker"),
            holders: IndexMap::new(),
            stack: Vec::new(),
            topo_order: Vec::new(),
            walked: false,
            walk_plugin_ids: HashSet::new(),
        }
    }

    fn holder(&mut self, plugin_id: &str) -> &mut PluginHolder {
        self.holders.entry(plugin_id.to_string()).or_insert_with(|| PluginHolder {
            state: VisitingState::Unvisited,
            children: Vec::new(),
            topo_order: -1,
            error: None,
        })
    }

    fn error(&self, kind: DependencyErrorKind, key: &str, args: Vec<crate::minecraft::rtext::FmtArg>) -> DependencyError {
        DependencyError { kind, message: self.tr.tr(key, args).to_plain_text() }
    }

    fn ensure_loaded(&mut self, plugin_id: &str, requirement: Option<&VersionRequirement>) -> Result<(), DependencyError> {
        if self.holder(plugin_id).state == VisitingState::Fail {
            return Err(self.error(DependencyErrorKind::ParentFail, "dependency_parent_failed", fmt_args![plugin_id]));
        }
        if let Some(start) = self.stack.iter().position(|id| id == plugin_id) {
            let mut loop_list = self.stack[start..].to_vec();
            loop_list.push(plugin_id.to_string());
            return Err(self.error(DependencyErrorKind::Loop, "dependency_loop", fmt_args![plugin_id, loop_list.join(" -> ")]));
        }

        self.stack.push(plugin_id.to_string());
        let result = self.ensure_loaded_entered(plugin_id, requirement);
        self.stack.pop();
        result
    }

    fn ensure_loaded_entered(
        &mut self,
        plugin_id: &str,
        requirement: Option<&VersionRequirement>,
    ) -> Result<(), DependencyError> {
        let Some(plugin) = self.plugins.get(plugin_id).cloned() else {
            return Err(self.error(DependencyErrorKind::NotFound, "dependency_not_found", fmt_args![plugin_id]));
        };
        if let Some(requirement) = requirement.filter(|requirement| !requirement.accept(&plugin.version)) {
            return Err(self.error(
                DependencyErrorKind::NotMet,
                "dependency_not_met",
                fmt_args![&plugin.name, requirement.to_string()],
            ));
        }
        if self.holder(plugin_id).state == VisitingState::Pass {
            return Ok(()); // no need to do further dependencies check, already done
        }

        for dep_id in plugin.dependencies.keys() {
            self.holder(plugin_id);
            self.holder(dep_id).children.push(plugin_id.to_string());
        }
        for (dep_id, req) in &plugin.dependencies {
            if let Err(e) = self.ensure_loaded(dep_id, Some(req)) {
                self.holder(plugin_id).state = VisitingState::Fail;
                MCDReforgedLogger::get()
                    .mdebug(format!("Set visiting state of {} to FAIL: {e}", repr_str(plugin_id)), Some(DebugOption::Plugin));
                return Err(e);
            }
        }
        if !plugin.is_builtin {
            self.holder(plugin_id).topo_order = self.topo_order.len() as i64;
            self.topo_order.push(plugin_id.to_string());
        }
        self.holder(plugin_id).state = VisitingState::Pass;
        Ok(())
    }

    /// Check the dependencies of all regular plugins.
    /// The result has the failed plugins first, then the succeeded ones in topo order.
    /// It panics if it gets called twice
    pub fn walk(&mut self) -> Vec<WalkResult> {
        assert!(!self.walked, "Double walk not supported");
        self.walked = true;

        let plugin_ids: Vec<String> =
            self.plugins.values().filter(|plugin| !plugin.is_builtin).map(|plugin| plugin.id.clone()).collect();
        self.walk_plugin_ids = plugin_ids.iter().cloned().collect();

        for plugin_id in &plugin_ids {
            let state = self.holder(plugin_id).state;
            let outcome = if state != VisitingState::Fail {
                self.ensure_loaded(plugin_id, None)
            } else {
                Err(self.error(
                    DependencyErrorKind::AlreadyFailed,
                    "dependency_already_failed",
                    fmt_args![plugin_id, state.to_string()],
                ))
            };
            if let Err(e) = outcome {
                self.holder(plugin_id).error = Some(e);
            }
        }

        let mut result = Vec::new();
        for plugin_id in &plugin_ids {
            if let Some(error) = self.holder(plugin_id).error.clone() {
                result.push(WalkResult { plugin_id: plugin_id.clone(), success: false, reason: Some(error) });
            }
        }
        for plugin_id in &self.topo_order {
            result.push(WalkResult { plugin_id: plugin_id.clone(), success: true, reason: None });
        }
        result
    }

    fn holder_or_raise(&self, plugin_id: &str) -> Result<&PluginHolder, WalkQueryError> {
        if !self.walked {
            return Err(WalkQueryError::NotWalked);
        }
        let holder = self.holders.get(plugin_id).filter(|_| self.walk_plugin_ids.contains(plugin_id));
        let holder = holder.ok_or_else(|| WalkQueryError::NotInWalkTarget(plugin_id.to_string()))?;
        match &holder.error {
            Some(error) => Err(WalkQueryError::Dependency(error.clone())),
            None => Ok(holder),
        }
    }

    pub fn get_topo_order(&self, plugin_id: &str) -> Result<i64, WalkQueryError> {
        self.holder_or_raise(plugin_id).map(|holder| holder.topo_order)
    }

    /// The ids of the plugin and of those that depend on it, directly or not, in topo-order, i.e. parent first
    pub fn get_children(&self, plugin_id: &str) -> Result<Vec<String>, WalkQueryError> {
        self.holder_or_raise(plugin_id)?;
        let mut found: Vec<&str> = vec![plugin_id];
        let mut index = 0;
        while index < found.len() {
            let children = &self.holders[found[index]].children;
            index += 1;
            for child in children {
                if !found.contains(&child.as_str()) {
                    found.push(child);
                }
            }
        }
        found.retain(|id| self.walk_plugin_ids.contains(*id));
        found.sort_by_key(|id| (self.holders[*id].topo_order, *id));
        Ok(found.into_iter().map(str::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(id: &str, version: &str, dependencies: &[(&str, &str)]) -> WalkPlugin {
        WalkPlugin {
            id: id.to_string(),
            name: format!("{id}@{version}"),
            version: Version::new(version).unwrap(),
            dependencies: dependencies.iter().map(|(id, req)| (id.to_string(), VersionRequirement::new(req).unwrap())).collect(),
            is_builtin: id == "mcdreforged",
        }
    }

    #[test]
    fn walk() {
        let mut walker = DependencyWalker::new([
            plugin("mcdreforged", "2.16.3", &[]),
            plugin("app", "1.0.0", &[("lib", ">=1.0"), ("mcdreforged", ">=2.0")]),
            plugin("lib", "1.2.0", &[("base", "*")]),
            plugin("base", "0.1.0", &[]),
            plugin("old", "1.0.0", &[("lib", ">=2.0")]),
            plugin("lost", "1.0.0", &[("nowhere", "*")]),
            plugin("after_lost", "1.0.0", &[("lost", "*")]),
            plugin("loop_a", "1.0.0", &[("loop_b", "*")]),
            plugin("loop_b", "1.0.0", &[("loop_a", "*")]),
        ]);
        assert_eq!(walker.get_topo_order("app"), Err(WalkQueryError::NotWalked));
        let result = walker.walk();

        let failed: Vec<(&str, DependencyErrorKind)> = result
            .iter()
            .filter(|item| !item.success)
            .map(|item| (item.plugin_id.as_str(), item.reason.as_ref().unwrap().kind))
            .collect();
        assert_eq!(
            failed,
            [
                ("old", DependencyErrorKind::NotMet),
                ("lost", DependencyErrorKind::NotFound),
                ("after_lost", DependencyErrorKind::ParentFail),
                ("loop_a", DependencyErrorKind::Loop),
                // its dependency loop_a is the one that reports the loop, and it has failed with that already
                ("loop_b", DependencyErrorKind::AlreadyFailed),
            ]
        );
        let succeeded: Vec<&str> = result.iter().filter(|item| item.success).map(|item| item.plugin_id.as_str()).collect();
        assert_eq!(succeeded, ["base", "lib", "app"]);

        assert_eq!(walker.get_topo_order("lib"), Ok(1));
        // like upstream, a failed dependent plugin is included, and it goes first since it has no topo order
        assert_eq!(walker.get_children("base").unwrap(), ["old", "base", "lib", "app"]);
        assert_eq!(walker.get_children("app").unwrap(), ["app"]);
        assert!(matches!(walker.get_children("old"), Err(WalkQueryError::Dependency(_))));
        assert_eq!(walker.get_children("mcdreforged"), Err(WalkQueryError::NotInWalkTarget("mcdreforged".to_string())));
    }
}
