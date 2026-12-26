//! Port of `mcdreforged/plugin/type/common.py`.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginState {
    /// just created the instance
    Uninitialized,
    /// loading the .py entrance file / metadata of a multi-file plugin
    Loading,
    /// loaded the .py entrance file / metadata of a multi-file plugin
    Loaded,
    /// registered module & default listeners & translations, now it's ready to do anything
    Ready,
    /// just removed from the plugin list, ready to call "on unload" event
    Unloading,
    /// unloaded, should never access it
    Unloaded,
}

impl fmt::Display for PluginState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Uninitialized => "PluginState.UNINITIALIZED",
            Self::Loading => "PluginState.LOADING",
            Self::Loaded => "PluginState.LOADED",
            Self::Ready => "PluginState.READY",
            Self::Unloading => "PluginState.UNLOADING",
            Self::Unloaded => "PluginState.UNLOADED",
        })
    }
}

/// Format of the plugin
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginType {
    /// MCDR builtin plugin
    Builtin,
    /// Solo Plugin
    Solo,
    /// Packed Plugin
    Packed,
    /// Directory Plugin
    Directory,
    /// Linked Directory Plugin
    LinkedDirectory,
}

impl PluginType {
    pub const ALL: [Self; 5] = [Self::Builtin, Self::Solo, Self::Packed, Self::Directory, Self::LinkedDirectory];

    pub fn name(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Solo => "solo",
            Self::Packed => "packed",
            Self::Directory => "directory",
            Self::LinkedDirectory => "linked_directory",
        }
    }
}

impl fmt::Display for PluginType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PluginType.{}", self.name())
    }
}
