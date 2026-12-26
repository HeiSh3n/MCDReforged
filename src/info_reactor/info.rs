//! Info and InfoSource. Port of `mcdreforged/info_reactor/info.py`.

use std::fmt;
use std::ops::BitOr;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use crate::command::command_source::{CommandSource, ConsoleCommandSource, PlayerCommandSource};
use crate::mcdr_server::MCDReforgedServer;
use crate::plugin::si::server_interface::ServerInterface;

/// Sources where an [`Info`] object comes from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InfoSource {
    /// From the standard output / standard error stream of the server
    Server = 0,
    /// From input from console
    Console = 1,
}

/// A flag variable controlling what actions MCDR will do next with an [`Info`] object
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InfoActionFlag(u8);

impl InfoActionFlag {
    /// Send the content from console stdin to server stdin
    pub const SEND_TO_SERVER: Self = Self(1);
    /// Print the server output to the console stdout
    pub const ECHO_TO_CONSOLE: Self = Self(2);
    /// Allow subsequent info reactor processing, such as plugin event dispatching
    pub const PROCESS: Self = Self(4);

    /// The flag set that performs the subsequent actions silently, without echoing the server output to the console
    pub const fn hidden() -> Self {
        Self(Self::SEND_TO_SERVER.0 | Self::PROCESS.0)
    }

    /// Discard the info object right now, no more future processing
    pub const fn discarded() -> Self {
        Self(0)
    }

    /// The flags as a number, like the value of the flag of upstream
    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 7)
    }

    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    pub fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }
}

/// The default flag set that allows all actions to be performed
impl Default for InfoActionFlag {
    fn default() -> Self {
        Self::SEND_TO_SERVER | Self::ECHO_TO_CONSOLE | Self::PROCESS
    }
}

impl BitOr for InfoActionFlag {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Where the [`InfoActionFlag`] of an [`Info`] is stored.
/// It can be changed with a shared reference of the info, since an info is shared by MCDR and the plugins while it is being processed
pub struct InfoActionFlagCell(Arc<AtomicU8>);

impl InfoActionFlagCell {
    pub fn new(flag: InfoActionFlag) -> Self {
        Self(Arc::new(AtomicU8::new(flag.0)))
    }

    pub fn get(&self) -> InfoActionFlag {
        InfoActionFlag(self.0.load(Ordering::Acquire))
    }

    pub fn set(&self, flag: InfoActionFlag) {
        self.0.store(flag.0, Ordering::Release);
    }

    pub fn contains(&self, flag: InfoActionFlag) -> bool {
        self.get().contains(flag)
    }

    pub fn remove(&self, flag: InfoActionFlag) {
        self.0.fetch_and(!flag.0, Ordering::AcqRel);
    }
}

impl Default for InfoActionFlagCell {
    fn default() -> Self {
        Self::new(InfoActionFlag::default())
    }
}

/// The clone has its own flag
impl Clone for InfoActionFlagCell {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

impl PartialEq for InfoActionFlagCell {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl fmt::Debug for InfoActionFlagCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

static INFO_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The command source of an info. One of the two owns the other, never both
enum CommandSourceRef {
    /// The info is what MCDR processes, and the command source is created from it
    Owned(Arc<dyn CommandSource>),
    /// The command source is what a plugin asks for, and the info is created for it
    Owner(Weak<dyn CommandSource>),
}

struct InfoControlData {
    mcdr_server: Weak<MCDReforgedServer>,
    command_source: Option<CommandSourceRef>,
}

/// An [`Info`] instance contains the parsed result from the server or from the console
pub struct Info {
    /// The type of the info: from the server, or from the console
    pub source: InfoSource,
    /// Very raw unparsed content from the server stdout / stderr.
    /// It's also the content to be echoed to the console stdout
    pub raw_content: String,
    /// A monotonously increasing unique id
    pub id: u64,
    /// Time information from the parsed text - hour
    pub hour: Option<i64>,
    /// Time information from the parsed text - minute
    pub min: Option<i64>,
    /// Time information from the parsed text - second
    pub sec: Option<i64>,
    /// The parsed message text.
    ///
    /// If the text is sent by a player it will be what the player said.
    /// Otherwise it will be the content that removes stuffs like timestamp or thread name
    pub content: Option<String>,
    /// The name of the player. If it's not sent by a player the value will be None
    pub player: Option<String>,
    /// The logging level of the server's output, such as `"INFO"` or `"WARN"`
    pub logging_level: Option<String>,
    /// A flag variable controlling what actions MCDR will do next with this Info object
    pub action_flag: InfoActionFlagCell,
    /// Set when MCDR starts to process the info
    control_data: OnceLock<InfoControlData>,
}

/// The clone is an info that has not been finalized, with its own action flag
impl Clone for Info {
    fn clone(&self) -> Self {
        Self {
            source: self.source,
            raw_content: self.raw_content.clone(),
            id: self.id,
            hour: self.hour,
            min: self.min,
            sec: self.sec,
            content: self.content.clone(),
            player: self.player.clone(),
            logging_level: self.logging_level.clone(),
            action_flag: self.action_flag.clone(),
            control_data: OnceLock::new(),
        }
    }
}

impl PartialEq for Info {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.raw_content == other.raw_content
            && self.id == other.id
            && (self.hour, self.min, self.sec) == (other.hour, other.min, other.sec)
            && self.content == other.content
            && self.player == other.player
            && self.logging_level == other.logging_level
            && self.action_flag == other.action_flag
    }
}

impl fmt::Debug for Info {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Info")
            .field("source", &self.source)
            .field("raw_content", &self.raw_content)
            .field("id", &self.id)
            .field("hour", &self.hour)
            .field("min", &self.min)
            .field("sec", &self.sec)
            .field("content", &self.content)
            .field("player", &self.player)
            .field("logging_level", &self.logging_level)
            .field("action_flag", &self.action_flag)
            .finish()
    }
}

impl Info {
    pub fn new(source: InfoSource, raw_content: impl Into<String>) -> Self {
        Self {
            source,
            raw_content: raw_content.into(),
            id: INFO_ID_COUNTER.fetch_add(1, Ordering::Relaxed),
            hour: None,
            min: None,
            sec: None,
            content: None,
            player: None,
            logging_level: None,
            action_flag: InfoActionFlagCell::default(),
            control_data: OnceLock::new(),
        }
    }

    /// If the source of the info is from the console
    pub fn is_from_console(&self) -> bool {
        self.source == InfoSource::Console
    }

    /// If the source of the info is from the server
    pub fn is_from_server(&self) -> bool {
        self.source == InfoSource::Server
    }

    /// If the source is from a player in the server
    pub fn is_player(&self) -> bool {
        self.is_from_server() && self.player.is_some()
    }

    /// If the source is from a user, i.e. if the source is from the console or from a player in the server
    pub fn is_user(&self) -> bool {
        self.is_from_console() || self.is_player()
    }

    /// Return the server interface instance. It is `None` if this info instance has not been finalized, or MCDR is gone
    pub fn get_server(&self) -> Option<Arc<ServerInterface>> {
        Some(self.control_data.get()?.mcdr_server.upgrade()?.basic_server_interface.clone())
    }

    /// Extract a command source object from this object:
    ///
    /// * [`ConsoleCommandSource`] if this info is from console
    /// * [`PlayerCommandSource`] if this info is from a player in the server
    /// * Otherwise: return None
    ///
    /// It is `None` as well if this info instance has not been finalized
    pub fn get_command_source(&self) -> Option<Arc<dyn CommandSource>> {
        match self.control_data.get()?.command_source.as_ref()? {
            CommandSourceRef::Owned(command_source) => Some(command_source.clone()),
            CommandSourceRef::Owner(command_source) => command_source.upgrade(),
        }
    }

    /// If MCDR should send the content to the standard input stream of the server, if this info is input from the console
    pub fn should_send_to_server(&self) -> bool {
        self.action_flag.contains(InfoActionFlag::SEND_TO_SERVER)
    }

    /// Prevent this info from being sent to the standard input stream of the server
    pub fn cancel_send_to_server(&self) {
        self.action_flag.remove(InfoActionFlag::SEND_TO_SERVER);
    }

    // -------------------------------
    //      Non-API Section Below
    // -------------------------------

    /// A copy that is not finalized, which shares the action flag with this one.
    /// It is what a command source falls back to when the info it comes from has been dropped
    pub(crate) fn detached_copy(&self) -> Self {
        let mut copy = self.clone();
        copy.action_flag = InfoActionFlagCell(self.action_flag.0.clone());
        copy
    }

    /// MCDR starts to process the info: attach it to MCDR, and create its command source if there is not a given one
    pub fn attach_and_finalize(
        self: &Arc<Self>,
        mcdr_server: &Arc<MCDReforgedServer>,
        command_source: Option<Arc<dyn CommandSource>>,
    ) {
        let command_source =
            command_source.or_else(|| {
                if self.is_from_console() {
                    Some(Arc::new(ConsoleCommandSource::new(mcdr_server, self).expect("from console")) as Arc<dyn CommandSource>)
                } else if let (true, Some(player)) = (self.is_player(), &self.player) {
                    Some(Arc::new(PlayerCommandSource::new(mcdr_server, self, player).expect("from server"))
                        as Arc<dyn CommandSource>)
                } else {
                    None
                }
            });
        let command_source = command_source.map(CommandSourceRef::Owned);
        let _ = self.control_data.set(InfoControlData { mcdr_server: Arc::downgrade(mcdr_server), command_source });
    }

    /// Attach the info to MCDR, as the info of a command source that is not from what MCDR processes
    pub(crate) fn attach_to_command_source(&self, mcdr_server: &Arc<MCDReforgedServer>, command_source: Weak<dyn CommandSource>) {
        let command_source = Some(CommandSourceRef::Owner(command_source));
        let _ = self.control_data.set(InfoControlData { mcdr_server: Arc::downgrade(mcdr_server), command_source });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_flag() {
        let info = Info::new(InfoSource::Console, "!!MCDR");
        assert!(info.should_send_to_server());
        assert!(info.is_user() && info.is_from_console() && !info.is_player());
        let copy = info.clone();
        let detached = info.detached_copy();
        info.cancel_send_to_server();
        assert!(!info.should_send_to_server() && !detached.should_send_to_server() && copy.should_send_to_server());
        assert!(info.action_flag.contains(InfoActionFlag::PROCESS));
        assert!(!InfoActionFlag::hidden().contains(InfoActionFlag::ECHO_TO_CONSOLE));
        assert!(Info::new(InfoSource::Server, "").id > info.id);
        assert!(info.get_command_source().is_none() && info.get_server().is_none());
        info.action_flag.set(InfoActionFlag::discarded());
        assert_eq!(info.action_flag.get(), InfoActionFlag::discarded());
        assert_ne!(info, copy);
    }
}
