//! Where the python side plugs in.
//!
//! What a regular plugin is, and what a class path in the configuration refers to, is python code.
//! The core of MCDR reaches them with this trait, so it works the same with or without a python interpreter

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::types::common::PluginType;
use super::types::plugin::{PluginResult, RegularPlugin};
use crate::handler::ServerHandler;
use crate::info_reactor::abstract_info_reactor::AbstractInfoReactor;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::utils::future::TaskError;

/// What a thread is doing in python
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStack {
    pub name: String,
    pub id: u64,
    /// If python did not make the thread: it is a thread of MCDR that is running python code now
    pub native: bool,
    /// The lines of the stack trace, the most recent call last
    pub lines: Vec<String>,
}

pub trait PluginRuntime: Send + Sync {
    /// The version of the python interpreter, like `3.12.4`, or `3.14.0-beta.1`
    fn python_version(&self) -> String;

    /// The python interpreter that the plugins run on, whose pip installs the packages that the plugins need
    fn python_executable(&self) -> Option<PathBuf> {
        None
    }

    /// Create the server handler of the class at the path, like `my.custom.Handler`
    fn load_server_handler(&self, class_path: &str) -> Result<Arc<dyn ServerHandler>, TaskError>;

    /// Create the info reactor of the class at the path, like `my.custom.Reactor`
    fn load_info_reactor(
        &self,
        class_path: &str,
        mcdr_server: &Arc<MCDReforgedServer>,
    ) -> Result<Arc<dyn AbstractInfoReactor>, TaskError>;

    /// The threads that are in python code now, and the lines of their stacks
    fn thread_stacks(&self) -> Vec<ThreadStack> {
        Vec::new()
    }

    /// Have `callback` called by what runs the coroutines of the plugins, which shows that it still responds.
    /// It gives `false` if nothing runs coroutines now, and then `callback` is never called
    fn probe_coroutine_executor(&self, _callback: Box<dyn FnOnce() + Send>) -> bool {
        false
    }

    /// MCDR is stopping, and its task executors have stopped. It is where what runs the coroutines of the plugins stops
    fn stop(&self) {}

    /// Create the plugin of the given file. The plugin is not loaded yet
    fn create_regular_plugin(
        &self,
        mcdr_server: &ServerHandle,
        file_path: &Path,
        plugin_type: PluginType,
    ) -> PluginResult<Arc<dyn RegularPlugin>>;
}
