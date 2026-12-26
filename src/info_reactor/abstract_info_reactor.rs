//! Port of `mcdreforged/info_reactor/abstract_info_reactor.py`.

use std::sync::Arc;

use super::info::Info;
use crate::utils::future::TaskError;

/// What reacts to the infos that MCDR processes
pub trait AbstractInfoReactor: Send + Sync {
    /// The name of the class of the reactor
    fn name(&self) -> String;

    fn react(&self, info: &Arc<Info>) -> Result<(), TaskError>;

    fn on_server_start(&self) {}

    fn on_server_stop(&self) {}
}
