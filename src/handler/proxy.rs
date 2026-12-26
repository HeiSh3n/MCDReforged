//! Handlers for proxy servers. Port of `bungeecord_handler.py`, `waterfall_handler.py` and `velocity_handler.py`
//! in `mcdreforged/handler/impl/`.

use std::sync::LazyLock;

use regex::Regex;

use super::abstract_server_handler::{self as base, full_match_regex, match_address, match_name, matches};
use super::minecraft::format_message;
use super::server_handler::ServerHandler;
use crate::info_reactor::info::Info;
use crate::info_reactor::server_information::ServerInformation;
use crate::minecraft::rtext::MessageText;

// [02:18:30 INFO]: Enabled plugin cmd_list version git:cmd_list:1.15-SNAPSHOT:f1c32f8:1489 by SpigotMC
// [02:18:29 INFO] [ViaVersion]: Loading 1.12.2 -> 1.13 mappings...", where the logger name is useless
pub(crate) const PAPER_LIKE_CONTENT: &str =
    r"\[(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+) (?P<logging>[^]]+)]( \[[^]]+])?: (?P<content>.*)";
// 09:00:02 [信息] Listening on /0.0.0.0:25565
// 09:00:01 [信息] [Steve] -> UpstreamBridge has disconnected
pub(crate) const BUNGEECORD_CONTENT: &str = r"(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+) \[(?P<logging>[^]]+)] (?P<content>.*)";

// Listening on /0.0.0.0:25577
// Listening on /192.168.0.1:25577
// Listening on /[0:0:0:0:0:0:0:0%0]:25577
// Listening on /0:0:0:0:0:0:0:0%0:25577
static LISTENING_ON: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"Listening on /(?P<ip>\S+):(?P<port>\d+)"));

fn parse_server_stdout(text: &str, content_parser: &Regex) -> Result<Info, String> {
    let mut info = base::get_server_stdout_raw_result(text);
    base::content_parse(&mut info, std::slice::from_ref(content_parser))?;
    Ok(info)
}

/// A handler for Bungeecord servers, and Waterfall servers, the PaperMC's bungeecord fork.
/// The logging format of a Waterfall server is paper like
pub struct BungeecordHandler {
    waterfall: bool,
    content_parser: Regex,
}

impl BungeecordHandler {
    /// A handler for Bungeecord servers
    pub fn bungeecord() -> Self {
        Self { waterfall: false, content_parser: full_match_regex(BUNGEECORD_CONTENT) }
    }

    /// A handler for Waterfall servers
    pub fn waterfall() -> Self {
        Self { waterfall: true, content_parser: full_match_regex(PAPER_LIKE_CONTENT) }
    }
}

static BUNGEECORD_PROMPT_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^>*\r").unwrap());
// [Steve,/127.0.0.1:3631] <-> InitialHandler has connected
static BUNGEECORD_PLAYER_JOINED: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"\[(?P<name>[^,]+),/(.*?)] <-> InitialHandler has connected"));
// [Steve] -> UpstreamBridge has disconnected
static BUNGEECORD_PLAYER_LEFT: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"\[(?P<name>[^]]+)] -> UpstreamBridge has disconnected"));
// [/127.0.0.1:14426|Fallen_Breath] -> UpstreamBridge has disconnected
static WATERFALL_PLAYER_LEFT: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"\[/[^|]+\|(?P<name>[^]]+)] -> UpstreamBridge has disconnected"));
// Closing listener [id: 0x3acae0b0, L:/0:0:0:0:0:0:0:0:25565]
static BUNGEECORD_SERVER_STOPPING: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"Closing listener \[id: .+, L:[\d:/]+]"));

impl ServerHandler for BungeecordHandler {
    fn get_name(&self) -> String {
        if self.waterfall { "waterfall_handler" } else { "bungeecord_handler" }.to_string()
    }

    fn get_stop_command(&self) -> String {
        "end".to_string()
    }

    fn get_send_message_command(
        &self,
        _target: &str,
        _message: &MessageText,
        _server_information: &ServerInformation,
    ) -> Option<String> {
        None
    }

    fn get_broadcast_message_command(&self, message: &MessageText, server_information: &ServerInformation) -> Option<String> {
        Some(format!("alertraw {}", format_message(message, Some(server_information))))
    }

    fn pre_parse_server_stdout(&self, text: &str) -> String {
        BUNGEECORD_PROMPT_TEXT.replace(text, "").into_owned()
    }

    fn parse_console_command(&self, text: &str) -> Info {
        base::parse_console_command(text)
    }

    fn parse_server_stdout(&self, text: &str) -> Result<Info, String> {
        parse_server_stdout(text, &self.content_parser)
    }

    fn parse_player_joined(&self, info: &Info) -> Option<String> {
        // [02:18:52 INFO]: [/127.0.0.1:14426] <-> InitialHandler has connected
        // sadly waterfall has no player id display here
        if self.waterfall || info.is_user() {
            return None;
        }
        match_name(&BUNGEECORD_PLAYER_JOINED, info)
    }

    fn parse_player_left(&self, info: &Info) -> Option<String> {
        if info.is_user() {
            return None;
        }
        match_name(if self.waterfall { &WATERFALL_PLAYER_LEFT } else { &BUNGEECORD_PLAYER_LEFT }, info)
    }

    fn parse_server_version(&self, _info: &Info) -> Option<String> {
        None
    }

    fn parse_server_address(&self, info: &Info) -> Option<(String, u32)> {
        if info.is_user() {
            return None;
        }
        match_address(&LISTENING_ON, info)
    }

    fn test_server_startup_done(&self, info: &Info) -> bool {
        !info.is_user() && matches(&LISTENING_ON, info)
    }

    fn test_rcon_started(&self, info: &Info) -> bool {
        self.test_server_startup_done(info)
    }

    fn test_server_stopping(&self, info: &Info) -> bool {
        !info.is_user() && matches(&BUNGEECORD_SERVER_STOPPING, info)
    }

    fn validate_player_name(&self, name: &str) -> bool {
        base::validate_player_name(name)
    }
}

/// A handler for Velocity servers
pub struct VelocityHandler {
    content_parser: Regex,
}

impl VelocityHandler {
    pub fn new() -> Self {
        // It's the same as waterfall
        // [00:16:35 INFO] [foo]: bar
        // [00:16:33 WARN]: foo bar
        Self { content_parser: full_match_regex(PAPER_LIKE_CONTENT) }
    }
}

impl Default for VelocityHandler {
    fn default() -> Self {
        Self::new()
    }
}

// [connected player] Fallen_Breath (/127.0.0.1:12896) has connected
static VELOCITY_PLAYER_JOINED: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"\[connected player] (?P<name>[^ ]+) \(/[^ ]+:\d+\) has connected"));
// [connected player] Fallen_Breath (/127.0.0.1:12896) has disconnected
static VELOCITY_PLAYER_LEFT: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"\[connected player] (?P<name>[^ ]+) \(/[^ ]+:\d+\) has disconnected"));
// Done (3.05s)!
static VELOCITY_SERVER_STARTUP_DONE: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"Done \([0-9.]+s\)!"));

impl ServerHandler for VelocityHandler {
    fn get_name(&self) -> String {
        "velocity_handler".to_string()
    }

    fn get_stop_command(&self) -> String {
        "shutdown".to_string()
    }

    fn get_send_message_command(
        &self,
        _target: &str,
        _message: &MessageText,
        _server_information: &ServerInformation,
    ) -> Option<String> {
        None
    }

    fn get_broadcast_message_command(&self, _message: &MessageText, _server_information: &ServerInformation) -> Option<String> {
        None
    }

    fn parse_console_command(&self, text: &str) -> Info {
        base::parse_console_command(text)
    }

    fn parse_server_stdout(&self, text: &str) -> Result<Info, String> {
        parse_server_stdout(text, &self.content_parser)
    }

    fn parse_player_joined(&self, info: &Info) -> Option<String> {
        if info.is_user() {
            return None;
        }
        match_name(&VELOCITY_PLAYER_JOINED, info)
    }

    fn parse_player_left(&self, info: &Info) -> Option<String> {
        if info.is_user() {
            return None;
        }
        match_name(&VELOCITY_PLAYER_LEFT, info)
    }

    fn parse_server_version(&self, _info: &Info) -> Option<String> {
        None
    }

    fn parse_server_address(&self, info: &Info) -> Option<(String, u32)> {
        if info.is_user() {
            return None;
        }
        match_address(&LISTENING_ON, info)
    }

    fn test_server_startup_done(&self, info: &Info) -> bool {
        !info.is_user() && matches(&VELOCITY_SERVER_STARTUP_DONE, info)
    }

    fn test_rcon_started(&self, _info: &Info) -> bool {
        false
    }

    fn test_server_stopping(&self, info: &Info) -> bool {
        // Shutting down the proxy...
        !info.is_user() && info.content.as_deref() == Some("Shutting down the proxy...")
    }

    fn validate_player_name(&self, name: &str) -> bool {
        base::validate_player_name(name)
    }
}

/// Port of `test_bungeecord_handler.py`, `test_waterfall_handler.py` and `test_velocity_handler.py` in `tests/handler/`
#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::minecraft::tests::{check_lifecycle, fields, parse};

    fn name(name: &str) -> Option<String> {
        Some(name.to_string())
    }

    #[test]
    fn bungeecord() {
        let handler = BungeecordHandler::bungeecord();
        assert_eq!(handler.get_name(), "bungeecord_handler");
        assert_eq!(handler.get_stop_command(), "end");
        let line = r"02:06:38 [信息] Discovered module: ModuleSpec(name=cmd_alert, file=modules\cmd_alert.jar, provider=JenkinsModuleSource())";
        let content =
            r"Discovered module: ModuleSpec(name=cmd_alert, file=modules\cmd_alert.jar, provider=JenkinsModuleSource())";
        assert_eq!((2, 6, 38, "信息", content), fields(&parse(&handler, line)));
        let info = parse(&handler, "02:06:39 [警告] Forced host server pvp is not defined");
        assert_eq!((2, 6, 39, "警告", "Forced host server pvp is not defined"), fields(&info));

        let info = parse(&handler, "02:07:04 [信息] [Fallen_Breath,/127.0.0.1:13565] <-> InitialHandler has connected");
        assert_eq!(name("Fallen_Breath"), handler.parse_player_joined(&info));
        let info = parse(&handler, "02:07:42 [信息] [Fallen_Breath] -> UpstreamBridge has disconnected");
        assert_eq!(name("Fallen_Breath"), handler.parse_player_left(&info));

        // Proxy has no game version
        let info = parse(&handler, "02:07:26 [信息] Listening on /0.0.0.0:25777");
        assert_eq!(Some(("0.0.0.0".to_string(), 25777)), handler.parse_server_address(&info));
        assert!(handler.test_server_startup_done(&info));
        assert!(handler.test_rcon_started(&info)); // it uses test_server_startup_done
        let info = parse(&handler, "02:07:46 [信息] Closing listener [id: 0x8fc98cbe, L:/0:0:0:0:0:0:0:0:25777]");
        assert!(handler.test_server_stopping(&info));

        assert_eq!(handler.pre_parse_server_stdout(">>\r02:07:26 [信息] foo"), "02:07:26 [信息] foo");
        assert_eq!(
            Some(r#"alertraw "hi""#.to_string()),
            handler.get_broadcast_message_command(&MessageText::from("hi"), &ServerInformation::default())
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/bungeecord.txt"), Some("] "), &[]);
    }

    #[test]
    fn waterfall() {
        let handler = BungeecordHandler::waterfall();
        assert_eq!(handler.get_name(), "waterfall_handler");
        let content = "Loaded plugin cmd_list version git:cmd_list:1.15-SNAPSHOT:f1c32f8:1489 by SpigotMC";
        assert_eq!((2, 18, 29, "INFO", content), fields(&parse(&handler, &format!("[02:18:29 INFO]: {content}"))));

        // waterfall doesn't display player name during connection
        let info = parse(&handler, "[02:18:52 INFO]: [/127.0.0.1:14426] <-> InitialHandler has connected");
        assert_eq!(None, handler.parse_player_joined(&info));
        let info = parse(&handler, "[02:21:36 INFO]: [/127.0.0.1:14426|Fallen_Breath] -> UpstreamBridge has disconnected");
        assert_eq!(name("Fallen_Breath"), handler.parse_player_left(&info));

        let info = parse(&handler, "[02:18:40 INFO]: Listening on /0.0.0.0:25777");
        assert_eq!(Some(("0.0.0.0".to_string(), 25777)), handler.parse_server_address(&info));
        assert!(handler.test_server_startup_done(&info));
        assert!(handler.test_rcon_started(&info)); // it uses test_server_startup_done
        let info = parse(&handler, "[02:21:39 INFO]: Closing listener [id: 0x7c536f18, L:/0:0:0:0:0:0:0:0:25777]");
        assert!(handler.test_server_stopping(&info));
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/waterfall.txt"), Some("]: "), &[]);
    }

    #[test]
    fn velocity() {
        let handler = VelocityHandler::new();
        assert_eq!(handler.get_name(), "velocity_handler");
        assert_eq!(handler.get_stop_command(), "shutdown");
        let content = "Player info forwarding is disabled! All players will appear to be connecting from the proxy and will have offline-mode UUIDs.";
        assert_eq!((0, 16, 33, "WARN", content), fields(&parse(&handler, &format!("[00:16:33 WARN]: {content}"))));
        let content = "ViaVersion detected lowest supported version by the proxy: 1.7-1.7.5 (4)";
        assert_eq!((0, 16, 35, "INFO", content), fields(&parse(&handler, &format!("[00:16:35 INFO] [viaversion]: {content}"))));

        let info = parse(&handler, "[00:19:07 INFO]: [connected player] Fallen_Breath (/127.0.0.1:13394) has connected");
        assert_eq!(name("Fallen_Breath"), handler.parse_player_joined(&info));
        assert_eq!(None, handler.parse_player_left(&info));
        let info = parse(&handler, "[00:20:32 INFO]: [connected player] TestName (/127.0.0.1:13456) has disconnected");
        assert_eq!(name("TestName"), handler.parse_player_left(&info));

        // Proxy has no game version
        let info = parse(&handler, "[00:23:40 INFO]: Listening on /[0:0:0:0:0:0:0:0]:25577");
        assert_eq!(Some(("[0:0:0:0:0:0:0:0]".to_string(), 25577)), handler.parse_server_address(&info));
        assert!(handler.test_server_startup_done(&parse(&handler, "[00:19:04 INFO]: Done (3.11s)!")));
        assert!(handler.test_server_stopping(&parse(&handler, "[00:21:40 INFO]: Shutting down the proxy...")));
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/velocity.txt"), None, &[]);
    }
}
