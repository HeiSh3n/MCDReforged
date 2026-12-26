//! Port of `mcdreforged/info_reactor/info_filter.py`.

use std::sync::Arc;

use super::info::Info;
use crate::plugin::types::plugin::PluginRef;

pub trait InfoFilter: Send + Sync {
    /// Filter an info object from the server output, check if it should be discarded
    ///
    /// If the server info object is discarded, it will not be echoed to the console output,
    /// and will not be processed by any of the remaining MCDR logic
    ///
    /// Do not affect innocent info objects; that is, do not discard those info that contains important messages
    /// (e.g. server start / stop), or MCDR might not work correctly
    ///
    /// This function is invoked right after an [`Info`] object is parsed from server output
    ///
    /// To precisely control what actions MCDR should take next for the info object,
    /// you can edit its [`action_flag`](Info::action_flag) in this function.
    /// Returning `Some(false)` is actually equivalent to `info.action_flag.set(InfoActionFlag::discarded())`
    ///
    /// Returns `Some(false)`: discard the info object; other: do nothing
    fn filter_server_info(&self, info: &Info) -> Option<bool>;

    /// The text of the filter for the debug logs
    fn repr(&self) -> String {
        "InfoFilter".to_string()
    }
}

#[derive(Clone)]
pub struct InfoFilterHolder {
    pub filter: Arc<dyn InfoFilter>,
    pub plugin: PluginRef,
}
