//! Port of `mcdreforged/handler/server_handler.py`.

use crate::info_reactor::info::Info;
use crate::info_reactor::server_information::ServerInformation;
use crate::minecraft::rtext::MessageText;

/// The interface for server handlers: the specific way to parse the standard output text of the server,
/// and the correct commands for server control
///
/// ```text
/// ServerHandler (interface)
/// ├── BasicHandler
/// ├── MinecraftHandler: vanilla, beta18, forge, bukkit, bukkit14, cat_server, arclight
/// ├── BungeecordHandler: bungeecord, waterfall
/// └── VelocityHandler
/// ```
pub trait ServerHandler: Send + Sync {
    // ---------------------
    //   Basic Information
    // ---------------------

    /// The name of the server handler. It is used as the identifier of this server handler in MCDR configuration
    fn get_name(&self) -> String;

    // ------------------
    //   Server control
    // ------------------

    /// The command to stop the server
    fn get_stop_command(&self) -> String;

    /// The command to send a message to a target
    fn get_send_message_command(
        &self,
        target: &str,
        message: &MessageText,
        server_information: &ServerInformation,
    ) -> Option<String>;

    /// The command to broadcast a message in the server
    fn get_broadcast_message_command(&self, message: &MessageText, server_information: &ServerInformation) -> Option<String>;

    // -------------------------
    //   Server output parsing
    // -------------------------

    /// A parsing preprocessor. Invoked before any parsing operation.
    /// Remove useless / annoying things like control characters in the text before parsing
    fn pre_parse_server_stdout(&self, text: &str) -> String {
        text.to_string()
    }

    /// Parse console input
    fn parse_console_command(&self, text: &str) -> Info;

    /// Main parsing operation. Parse a string from the stdout of the server and output a parsed info.
    /// It returns an error if the format of the input string is not correct
    fn parse_server_stdout(&self, text: &str) -> Result<Info, String>;

    /// Check if the info indicating a player joined message. If it is, returns the name of the player
    fn parse_player_joined(&self, info: &Info) -> Option<String>;

    /// Check if the info indicates a player left message. If it is, returns the name of the player
    fn parse_player_left(&self, info: &Info) -> Option<String>;

    /// Check if the info contains a server version message. If it is, returns the server version
    fn parse_server_version(&self, info: &Info) -> Option<String>;

    /// Check if the info contains the address which the server is listening on.
    /// If it is, returns the ip and the port the server is listening on
    fn parse_server_address(&self, info: &Info) -> Option<(String, u32)>;

    /// Check if the info indicates a server startup message
    fn test_server_startup_done(&self, info: &Info) -> bool;

    /// Check if rcon has started
    fn test_rcon_started(&self, info: &Info) -> bool;

    /// Check if the server is stopping
    fn test_server_stopping(&self, info: &Info) -> bool;

    /// Check if the given player name is valid
    fn validate_player_name(&self, name: &str) -> bool;
}
