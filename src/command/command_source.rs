//! Port of `mcdreforged/command/command_source.py`.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, Weak};

use crate::info_reactor::info::{Info, InfoSource};
use crate::logging::MCDReforgedLogger;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::minecraft::rtext::MessageText;
use crate::permission::permission_level::PermissionLevel;
use crate::plugin::si::server_interface::ServerInterface;
use crate::plugin::types::plugin::PluginRef;
use crate::preference::PreferenceItem;
use crate::translation::translation_text::{LanguageContext, RTextMCDRTranslation};
use crate::utils::misc_utils;
use crate::utils::pyformat::repr_str;

/// The optional arguments of [`CommandSource::reply_with`]
#[derive(Debug, Clone, Default)]
pub struct ReplyOptions {
    /// The encoding method for the message. It's only used by a player command source
    pub encoding: Option<String>,
    /// Message override when it's a console command source
    pub console_text: Option<MessageText>,
}

/// [`CommandSource`] is an abstracted command executor model. It provides several methods for command execution
///
/// ```text
/// CommandSource
/// ├── InfoCommandSource
/// │   ├── PlayerCommandSource
/// │   └── ConsoleCommandSource
/// └── PluginCommandSource
/// ```
///
/// Plugins can implement this trait to create their own command source
pub trait CommandSource: Send + Sync + fmt::Display {
    /// If the command source is a player command source
    fn is_player(&self) -> bool {
        false
    }

    /// If the command source is a console command source
    fn is_console(&self) -> bool {
        false
    }

    /// Return the server interface instance. It is `None` if MCDR is not running
    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        ServerInterface::get_instance()
    }

    /// Return the permission level that the command source has
    fn get_permission_level(&self) -> i32;

    /// Return the preference of the command source. By default, it is the default preference of MCDR
    fn get_preference(&self) -> PreferenceItem {
        PreferenceItem::default_preference()
    }

    /// Send a message to the command source
    fn reply_with(&self, message: MessageText, options: ReplyOptions);

    /// For the downcast to the actual type of the command source
    fn as_any(&self) -> &dyn Any;

    /// The info that this command source is created from, if it is created from one
    fn get_info(&self) -> Option<Arc<Info>> {
        None
    }

    /// The text of the command source for debugging, which is what `repr()` gives in upstream
    fn repr(&self) -> String {
        self.to_string()
    }

    /// The name of the player, if it is a player command source
    fn player(&self) -> Option<&str> {
        None
    }

    /// If this is the same command source as the other one
    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        std::ptr::addr_eq(self.as_any(), other.as_any())
    }
}

impl dyn CommandSource + '_ {
    /// Send a message to the command source. The message can be a str or a text component
    pub fn reply(&self, message: impl Into<MessageText>) {
        self.reply_with(message.into(), ReplyOptions::default());
    }

    /// A helper method for testing permission requirement:
    /// if the command source has not less permission level than the given permission level
    pub fn has_permission(&self, level: i32) -> bool {
        self.get_permission_level() >= level
    }

    /// Just like [`Self::has_permission`], but this time it is a greater than judgment
    pub fn has_permission_higher_than(&self, level: i32) -> bool {
        self.get_permission_level() > level
    }

    /// A quick helper method to use the language value in preference to create a context
    /// with [`RTextMCDRTranslation::language_context`]
    #[must_use = "the language context ends as soon as the guard is dropped"]
    pub fn preferred_language_context(&self) -> LanguageContext {
        RTextMCDRTranslation::language_context(self.get_preference().language)
    }
}

// ---------------------------
//   The command sources
// ---------------------------

/// The info of a command source
enum InfoRef {
    /// The info that the command source is created from.
    /// The info owns the command source, so the command source does not keep the info alive
    Source { info: Weak<Info>, detached: Info },
    /// The info that is created for the command source
    Owned(Arc<Info>),
}

impl InfoRef {
    fn new(info: &Arc<Info>) -> Self {
        Self::Source { info: Arc::downgrade(info), detached: info.detached_copy() }
    }

    fn get(&self) -> Arc<Info> {
        match self {
            Self::Source { info, detached } => info.upgrade().unwrap_or_else(|| Arc::new(detached.detached_copy())),
            Self::Owned(info) => info.clone(),
        }
    }
}

/// Player command source: the command source that represents a player
pub struct PlayerCommandSource {
    mcdr_server: ServerHandle,
    info: InfoRef,
    /// The name of the player
    pub player: String,
}

impl PlayerCommandSource {
    /// It is an error if the info is not from the server
    pub fn new(mcdr_server: &Arc<MCDReforgedServer>, info: &Arc<Info>, player: &str) -> Result<Self, String> {
        if !info.is_from_server() {
            return Err("PlayerCommandSource should be built from server info".to_string());
        }
        Ok(Self { mcdr_server: mcdr_server.handle(), info: InfoRef::new(info), player: player.to_string() })
    }

    /// The command source of a player, which is not from what the player said
    pub fn of_player(mcdr_server: &Arc<MCDReforgedServer>, player: &str) -> Arc<Self> {
        let mut info = Info::new(InfoSource::Server, "");
        info.player = Some(player.to_string()); // some plugins may expect this
        let info = Arc::new(info);
        let command_source =
            Arc::new(Self { mcdr_server: mcdr_server.handle(), info: InfoRef::Owned(info.clone()), player: player.to_string() });
        let weak: Weak<Self> = Arc::downgrade(&command_source);
        info.attach_to_command_source(mcdr_server, weak);
        command_source
    }
}

impl fmt::Display for PlayerCommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Player {}", self.player)
    }
}

impl CommandSource for PlayerCommandSource {
    fn is_player(&self) -> bool {
        true
    }

    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        Some(self.mcdr_server.get().basic_server_interface.clone())
    }

    fn get_permission_level(&self) -> i32 {
        let server = self.mcdr_server.get();
        server.permission_manager.get_player_permission_level(&self.player).unwrap_or_else(|e| {
            server.logger.error(format!("Failed to get the permission level of player {}: {e}", self.player));
            PermissionLevel::MINIMUM_LEVEL
        })
    }

    fn get_preference(&self) -> PreferenceItem {
        self.mcdr_server.get().preference_manager.get_preference(self.player.as_str(), false)
    }

    /// `options.encoding`: encoding method to be used in [`ServerInterface::tell`]
    fn reply_with(&self, message: MessageText, options: ReplyOptions) {
        self.mcdr_server.get().basic_server_interface.tell(&self.player, message, options.encoding.as_deref());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_info(&self) -> Option<Arc<Info>> {
        Some(self.info.get())
    }

    fn player(&self) -> Option<&str> {
        Some(&self.player)
    }

    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        other.as_any().downcast_ref::<Self>().is_some_and(|other| other.player == self.player)
    }

    fn repr(&self) -> String {
        format!("PlayerCommandSource(player={}, info_id={})", repr_str(&self.player), self.info.get().id)
    }
}

/// Console command source: the command source that represents the console
pub struct ConsoleCommandSource {
    mcdr_server: ServerHandle,
    info: InfoRef,
}

impl ConsoleCommandSource {
    /// It is an error if the info is not from the console
    pub fn new(mcdr_server: &Arc<MCDReforgedServer>, info: &Arc<Info>) -> Result<Self, String> {
        if !info.is_from_console() {
            return Err("ConsoleCommandSource should be built from console info".to_string());
        }
        Ok(Self { mcdr_server: mcdr_server.handle(), info: InfoRef::new(info) })
    }

    /// The command source of the console, which is not from what is input in the console
    pub fn of_console(mcdr_server: &Arc<MCDReforgedServer>) -> Arc<Self> {
        let info = Arc::new(Info::new(InfoSource::Console, ""));
        let command_source = Arc::new(Self { mcdr_server: mcdr_server.handle(), info: InfoRef::Owned(info.clone()) });
        let weak: Weak<Self> = Arc::downgrade(&command_source);
        info.attach_to_command_source(mcdr_server, weak);
        command_source
    }
}

impl fmt::Display for ConsoleCommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Console")
    }
}

impl CommandSource for ConsoleCommandSource {
    fn is_console(&self) -> bool {
        true
    }

    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        Some(self.mcdr_server.get().basic_server_interface.clone())
    }

    fn get_permission_level(&self) -> i32 {
        PermissionLevel::CONSOLE_LEVEL
    }

    fn get_preference(&self) -> PreferenceItem {
        self.mcdr_server.get().preference_manager.get_console_preference()
    }

    /// `options.console_text`: If it's specified, overwrite the value of parameter `message` with it
    fn reply_with(&self, message: MessageText, options: ReplyOptions) {
        let message = options.console_text.unwrap_or(message);
        let _context = RTextMCDRTranslation::language_context(self.get_preference().language);
        misc_utils::print_text_to_console(&self.mcdr_server.get().logger, &message.into_rtext());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_info(&self) -> Option<Arc<Info>> {
        Some(self.info.get())
    }

    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        other.as_any().is::<Self>()
    }

    fn repr(&self) -> String {
        format!("ConsoleCommandSource(info_id={})", self.info.get().id)
    }
}

/// Plugin command source: the command source that represents a MCDR plugin
pub struct PluginCommandSource {
    mcdr_server: ServerHandle,
    logger: MCDReforgedLogger,
    plugin: Option<PluginRef>,
}

impl PluginCommandSource {
    pub fn new(mcdr_server: &Arc<MCDReforgedServer>, plugin: Option<PluginRef>) -> Self {
        Self { mcdr_server: mcdr_server.handle(), logger: mcdr_server.logger.clone(), plugin }
    }

    /// The plugin that the command source represents, if it is for a specific one
    pub fn plugin(&self) -> Option<&PluginRef> {
        self.plugin.as_ref()
    }
}

impl fmt::Display for PluginCommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.plugin {
            None => f.write_str("Plugin"),
            Some(plugin) => write!(f, "Plugin {}", plugin.get_name()),
        }
    }
}

impl CommandSource for PluginCommandSource {
    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        Some(self.mcdr_server.get().basic_server_interface.clone())
    }

    fn get_permission_level(&self) -> i32 {
        PermissionLevel::PLUGIN_LEVEL
    }

    fn reply_with(&self, message: MessageText, _options: ReplyOptions) {
        misc_utils::print_text_to_console(&self.logger, &message.into_rtext());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        other.as_any().downcast_ref::<Self>().is_some_and(|other| match (&self.plugin, &other.plugin) {
            (None, None) => true,
            (Some(a), Some(b)) => a.try_get_id().is_some() && a.try_get_id() == b.try_get_id(),
            _ => false,
        })
    }

    fn repr(&self) -> String {
        format!("PluginCommandSource(plugin={})", self.plugin.as_ref().map_or_else(|| "None".to_string(), |plugin| plugin.repr()))
    }
}
