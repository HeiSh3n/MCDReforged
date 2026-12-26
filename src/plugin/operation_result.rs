//! Port of `mcdreforged/plugin/operation_result.py`.

use std::path::PathBuf;

use super::types::plugin::{same_plugin, PluginRef};
use crate::fmt_args;
use crate::mcdr_server::MCDReforgedServer;
use crate::minecraft::rtext::{RClickEvent, RTextBase, RTextBuilder, RTextList};
use crate::translation::translator::Translator;

/// What failed in a plugin operation: a plugin, or the path of a plugin that cannot become one
#[derive(Clone)]
pub enum FailedItem {
    Plugin(PluginRef),
    Path(PathBuf),
}

impl FailedItem {
    fn text(&self) -> String {
        match self {
            Self::Plugin(plugin) => plugin.get_name(),
            Self::Path(path) => path.display().to_string(),
        }
    }
}

#[derive(Clone, Default)]
pub struct SingleOperationResult {
    pub success_list: Vec<PluginRef>,
    pub failed_list: Vec<FailedItem>,
}

impl SingleOperationResult {
    pub fn succeed(&mut self, plugin: PluginRef) {
        self.success_list.push(plugin);
    }

    pub fn fail(&mut self, plugin: impl Into<FailedItem>) {
        self.failed_list.push(plugin.into());
    }

    pub fn record(&mut self, plugin: PluginRef, result: bool) {
        if result {
            self.succeed(plugin);
        } else {
            self.fail(plugin);
        }
    }

    pub fn len(&self) -> usize {
        self.success_list.len() + self.failed_list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_success_or_empty(&self) -> bool {
        self.has_success() || self.is_empty()
    }

    pub fn has_success(&self) -> bool {
        !self.success_list.is_empty()
    }

    pub fn has_failed(&self) -> bool {
        !self.failed_list.is_empty()
    }

    pub fn contains_success(&self, plugin: &PluginRef) -> bool {
        self.success_list.iter().any(|item| same_plugin(item, plugin))
    }
}

impl From<PluginRef> for FailedItem {
    fn from(plugin: PluginRef) -> Self {
        Self::Plugin(plugin)
    }
}

impl From<PathBuf> for FailedItem {
    fn from(path: PathBuf) -> Self {
        Self::Path(path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginResultType {
    Load,
    Unload,
    Reload,
}

impl PluginResultType {
    fn check_dependency(self) -> bool {
        self != Self::Unload
    }
}

#[derive(Clone, Default)]
pub struct PluginOperationResult {
    pub load_result: SingleOperationResult,
    pub unload_result: SingleOperationResult,
    pub reload_result: SingleOperationResult,
    pub dependency_check_result: SingleOperationResult,
}

impl PluginOperationResult {
    pub fn of_empty() -> Self {
        Self::default()
    }

    /// Check if there's any plugin inside the given operation result (load result / reload result etc.).
    /// Then check if the plugin passed the dependency check, if that is what the result type needs
    pub fn get_if_success(&self, result_type: PluginResultType) -> bool {
        let target_result = match result_type {
            PluginResultType::Load => &self.load_result,
            PluginResultType::Unload => &self.unload_result,
            PluginResultType::Reload => &self.reload_result,
        };
        match target_result.success_list.first() {
            Some(plugin) if result_type.check_dependency() => self.dependency_check_result.contains_success(plugin),
            Some(_) => true,
            None => false,
        }
    }

    /// `_show_path` has no effect, like in upstream, where a failed path is not a `str` and so its full path is always what is shown
    pub fn to_rtext(&self, mcdr_server: &MCDReforgedServer, _show_path: bool) -> RTextBase {
        let tr = Translator::internal("plugin_operation_result");
        let mut message = RTextList::default();
        let mut add_if_not_empty = |lst: Vec<String>, key: &str| {
            if !lst.is_empty() {
                message.append(tr.rtr(key, fmt_args![lst.len() as i64]).h(lst.join("\n")));
                message.append("; ");
            }
        };
        let names = |plugins: &[PluginRef]| plugins.iter().map(|plugin| plugin.get_name()).collect::<Vec<_>>();
        let failed = |items: &[FailedItem]| items.iter().map(FailedItem::text).collect::<Vec<_>>();

        let loaded: Vec<PluginRef> = self
            .load_result
            .success_list
            .iter()
            .filter(|plugin| self.dependency_check_result.contains_success(plugin))
            .cloned()
            .collect();
        add_if_not_empty(names(&loaded), "info_loaded_succeeded");
        add_if_not_empty(names(&self.unload_result.success_list), "info_unloaded_succeeded");
        add_if_not_empty(names(&self.reload_result.success_list), "info_reloaded_succeeded");
        add_if_not_empty(failed(&self.load_result.failed_list), "info_loaded_failed");
        add_if_not_empty(failed(&self.unload_result.failed_list), "info_unloaded_failed");
        add_if_not_empty(failed(&self.reload_result.failed_list), "info_reloaded_failed");
        add_if_not_empty(failed(&self.dependency_check_result.failed_list), "info_dependency_check_failed");
        if message.is_empty() {
            message.append(tr.rtr("info_none", fmt_args![]));
            message.append("; ");
        }
        let all_plugins = mcdr_server.plugin_manager.get_all_plugins();
        message.append(
            tr.rtr("info_plugin_count", fmt_args![all_plugins.len() as i64])
                .h(names(&all_plugins).join("\n"))
                .c(RClickEvent::suggest_command("!!MCDR plugin list")),
        );
        message.into()
    }
}
