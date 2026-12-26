//! Port of `mcdreforged/plugin/plugin_event.py`.

use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use super::si::plugin_server_interface::PluginServerInterface;
use super::types::plugin::PluginRef;
use crate::info_reactor::info::Info;
use crate::utils::future::{Future, TaskError};
use crate::utils::pyformat::repr_str;

/// A plugin event has an [`id`](Self::id) field as its identifier.
///
/// It is either a literal event, which is all that a plugin needs to dispatch its own event,
/// or an event of MCDR itself, which has the name of the function that a plugin listens to it with by default.
/// Generally, only MCDR is supposed to construct the latter
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PluginEvent {
    /// The id of the plugin event
    pub id: Cow<'static, str>,
    default_method_name: Option<&'static str>,
}

impl PluginEvent {
    /// Create a literal event. Port of `LiteralEvent`
    pub fn literal(event_id: impl Into<String>) -> Self {
        Self { id: Cow::Owned(event_id.into()), default_method_name: None }
    }

    const fn mcdr(event_id: &'static str, default_method_name: &'static str) -> Self {
        Self { id: Cow::Borrowed(event_id), default_method_name: Some(default_method_name) }
    }

    /// The name of the function in the entrypoint of a plugin that listens to this event by default. Only an event of MCDR has it
    pub fn default_method_name(&self) -> Option<&'static str> {
        self.default_method_name
    }
}

impl fmt::Display for PluginEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.default_method_name {
            Some(method) => write!(f, "MCDREvent(id={}, default_method_name={})", repr_str(&self.id), repr_str(method)),
            None => write!(f, "LiteralEvent(id={})", repr_str(&self.id)),
        }
    }
}

impl From<&str> for PluginEvent {
    fn from(event_id: &str) -> Self {
        Self::literal(event_id)
    }
}

/// A collection of all possible events used in MCDR
pub struct MCDRPluginEvents;

impl MCDRPluginEvents {
    pub const GENERAL_INFO: PluginEvent = PluginEvent::mcdr("mcdr.general_info", "on_info");
    pub const USER_INFO: PluginEvent = PluginEvent::mcdr("mcdr.user_info", "on_user_info");

    pub const SERVER_START_PRE: PluginEvent = PluginEvent::mcdr("mcdr.server_start_pre", "on_server_start_pre");
    pub const SERVER_START: PluginEvent = PluginEvent::mcdr("mcdr.server_start", "on_server_start");
    pub const SERVER_STARTUP: PluginEvent = PluginEvent::mcdr("mcdr.server_startup", "on_server_startup");
    pub const SERVER_STOP: PluginEvent = PluginEvent::mcdr("mcdr.server_stop", "on_server_stop");

    pub const MCDR_START: PluginEvent = PluginEvent::mcdr("mcdr.mcdr_start", "on_mcdr_start");
    pub const MCDR_STOP: PluginEvent = PluginEvent::mcdr("mcdr.mcdr_stop", "on_mcdr_stop");

    pub const PLAYER_JOINED: PluginEvent = PluginEvent::mcdr("mcdr.player_joined", "on_player_joined");
    pub const PLAYER_LEFT: PluginEvent = PluginEvent::mcdr("mcdr.player_left", "on_player_left");

    pub const PLUGIN_LOADED: PluginEvent = PluginEvent::mcdr("mcdr.plugin_loaded", "on_load");
    pub const PLUGIN_UNLOADED: PluginEvent = PluginEvent::mcdr("mcdr.plugin_unloaded", "on_unload");

    pub fn get_event_list() -> [PluginEvent; 12] {
        [
            Self::GENERAL_INFO,
            Self::USER_INFO,
            Self::SERVER_START_PRE,
            Self::SERVER_START,
            Self::SERVER_STARTUP,
            Self::SERVER_STOP,
            Self::MCDR_START,
            Self::MCDR_STOP,
            Self::PLAYER_JOINED,
            Self::PLAYER_LEFT,
            Self::PLUGIN_LOADED,
            Self::PLUGIN_UNLOADED,
        ]
    }

    pub fn contains_id(event_id: &str) -> bool {
        Self::get_event_list().iter().any(|event| event.id == event_id)
    }
}

/// An argument that an event is dispatched with
#[derive(Clone)]
pub enum EventArg {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Info(Arc<Info>),
    /// Anything else, like the object of a python plugin
    Object(Arc<dyn Any + Send + Sync>),
}

impl fmt::Debug for EventArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Bool(value) => f.write_str(if *value { "True" } else { "False" }),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value:?}"),
            Self::Str(value) => f.write_str(&repr_str(value)),
            Self::Info(info) => info.fmt(f),
            Self::Object(_) => f.write_str("<object>"),
        }
    }
}

macro_rules! impl_event_arg_from {
    ($($ty:ty => $variant:ident $(as $cast:ty)?),* $(,)?) => {
        $(
            impl From<$ty> for EventArg {
                fn from(value: $ty) -> Self {
                    Self::$variant(value $(as $cast)?)
                }
            }
        )*
    };
}

impl_event_arg_from!(bool => Bool, i64 => Int, i32 => Int as i64, f64 => Float, String => Str, Arc<Info> => Info);

impl From<&str> for EventArg {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl<T: Into<EventArg>> From<Option<T>> for EventArg {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::None, Into::into)
    }
}

/// The callback of an event listener. It gets the server interface of the plugin of the listener, and the arguments of the event
pub type EventCallback = Arc<dyn Fn(&Arc<PluginServerInterface>, &[EventArg]) -> Result<(), TaskError> + Send + Sync>;

/// The callback of an event listener that does its work somewhere else, like a coroutine in an event loop.
/// The future is done when the work is done. What the work fails with is the business of the callback
pub type FutureEventCallback = Arc<dyn Fn(&Arc<PluginServerInterface>, &[EventArg]) -> Future<()> + Send + Sync>;

#[derive(Clone)]
pub struct EventListener {
    pub plugin: PluginRef,
    pub callback: EventCallback,
    pub priority: i32,
    /// An async listener runs on the async task executor. It is what a coroutine function is in upstream
    pub is_async: bool,
    /// It is what gets called instead of the callback, if it is there
    pub future_callback: Option<FutureEventCallback>,
}

impl EventListener {
    pub fn new(plugin: PluginRef, callback: EventCallback, priority: i32) -> Self {
        Self { plugin, callback, priority, is_async: false, future_callback: None }
    }

    /// An async listener that runs by itself, see [`FutureEventCallback`]
    pub fn new_future(plugin: PluginRef, callback: FutureEventCallback, priority: i32) -> Self {
        Self { plugin, callback: Arc::new(|_, _| Ok(())), priority, is_async: true, future_callback: Some(callback) }
    }

    pub fn with_async(mut self, is_async: bool) -> Self {
        self.is_async = is_async;
        self
    }
}

impl fmt::Display for EventListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EventListener(plugin={}, priority={})", repr_str(&self.plugin.get_name()), self.priority)
    }
}

impl fmt::Debug for EventListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events() {
        assert!(MCDRPluginEvents::contains_id("mcdr.plugin_loaded"));
        assert!(!MCDRPluginEvents::contains_id("my_plugin.event"));
        assert_eq!(MCDRPluginEvents::PLUGIN_LOADED.default_method_name(), Some("on_load"));
        assert_eq!(
            MCDRPluginEvents::GENERAL_INFO.to_string(),
            "MCDREvent(id='mcdr.general_info', default_method_name='on_info')"
        );
        assert_eq!(PluginEvent::from("a.b").to_string(), "LiteralEvent(id='a.b')");
        let args: Vec<EventArg> = vec!["Steve".into(), 3.into(), None::<i32>.into(), true.into()];
        assert_eq!(format!("{args:?}"), "['Steve', 3, None, True]");
    }
}
