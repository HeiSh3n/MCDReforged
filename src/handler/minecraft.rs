//! Handlers for Minecraft Java Edition servers. Port of `abstract_minecraft_handler.py` and the handlers derived from it:
//! `vanilla_handler.py`, `beta18_handler.py`, `forge_handler.py`, `bukkit_handler.py`, `bukkit14_handler.py`,
//! `cat_server_handler.py` and `arclight_handler.py` in `mcdreforged/handler/impl/`.

use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;

use super::abstract_server_handler::{self as base, full_match_regex, match_address, match_name, matches};
use super::server_handler::ServerHandler;
use crate::info_reactor::info::Info;
use crate::info_reactor::server_information::ServerInformation;
use crate::minecraft::rtext::{MessageText, RTextJsonFormat};
use crate::utils::{json_utils, string_utils};

/// Check if the Minecraft version is at least the given release version `(major, minor, patch)`,
/// or the given snapshot `(year, week)` for snapshot versions. Unknown versions never pass
pub fn check_mc_version_ge(version_name: Option<&str>, min_release: (u64, u64, u64), min_snapshot: (u64, u64)) -> bool {
    static RELEASE_REGEXPS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        let release = r"(?i)(?P<major>\d+)\.(?P<minor>\d+)(\.(?P<patch>\d+))?";
        [
            full_match_regex(release),                                      // "1.21", "1.17.1", "26.1"
            full_match_regex(&format!(r"{release} Pre-Release \d+")),       // "1.20.5 Pre-Release 4"
            full_match_regex(&format!(r"{release} Release Candidate \d+")), // "1.21 Release Candidate 1"
        ]
    });
    static SNAPSHOT_REGEXPS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            full_match_regex(r"(?i)(?P<year>\d+)w(?P<id>\d+)[a-z]"), // "22w45a"
            full_match_regex(r"(?i)(?P<year>\d+)(\.(?P<minor>\d+)(\.(?P<patch>\d+))?)? Snapshot (?P<id>\d+)"), // "26.1 Snapshot 1"
        ]
    });

    let Some(version_name) = version_name else { return false };
    let version_name = string_utils::remove_suffix(version_name, " Unobfuscated"); // "1.21.11 Unobfuscated"
    let int = |m: &regex::Captures, name: &str| m.name(name).map_or(Some(0), |group| group.as_str().parse::<u64>().ok());

    if let Some(m) = RELEASE_REGEXPS.iter().find_map(|regex| regex.captures(version_name)) {
        return (|| Some((int(&m, "major")?, int(&m, "minor")?, int(&m, "patch")?) >= min_release))().unwrap_or(false);
    }
    if let Some(m) = SNAPSHOT_REGEXPS.iter().find_map(|regex| regex.captures(version_name)) {
        return (|| Some((int(&m, "year")?, int(&m, "id")?) >= min_snapshot))().unwrap_or(false);
    }
    false // unknown version
}

/// `>= 18w30a`, the first 1.13.1 snapshot
pub fn does_mc_version_has_execute_command(version_name: Option<&str>) -> bool {
    check_mc_version_ge(version_name, (1, 13, 0), (18, 30))
}

/// `>= 25w03a`, an 1.21.5 snapshot
pub fn get_rtext_json_format(version_name: Option<&str>) -> RTextJsonFormat {
    if check_mc_version_ge(version_name, (1, 21, 5), (25, 3)) {
        RTextJsonFormat::V1_21_5
    } else {
        RTextJsonFormat::default()
    }
}

/// Convert a message into a valid argument used in the message sending commands of modern Minecraft servers
pub fn format_message(message: &MessageText, server_information: Option<&ServerInformation>) -> String {
    match message {
        MessageText::RText(text) => {
            let version = server_information.and_then(|information| information.version.as_deref());
            text.to_json_str_with(get_rtext_json_format(version))
        }
        MessageText::Str(text) => json_utils::dumps_compact(&Value::String(text.clone())), // quote it
    }
}

// [09:00:01] [Server thread/WARN]: Can't keep up!
pub(crate) const VANILLA_CONTENT: &str =
    r"\[(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+)] \[(?P<thread>[^]]+)/(?P<logging>[^]/]+)]: (?P<content>.*)";
// [00:12:10 INFO]: foo bar
pub(crate) const BUKKIT_CONTENT: &str = r"\[(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+) (?P<logging>[^]]+)]: (?P<content>.*)";
// [13:22:36 INFO] [Arclight]: foo bar, where the logger name is useless
pub(crate) const PAPER_LIKE_CONTENT: &str =
    r"\[(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+) (?P<logging>[^]]+)]( \[[^]]+])?: (?P<content>.*)";
// [18:26:03] [Server thread/INFO] [FML]: Unloading dimension 1, where the logger name is useless and optional
pub(crate) const FORGE_CONTENT: &str =
    r"\[(?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+)] \[(?P<thread>[^]]+)/(?P<logging>[^]/]+)]( \[[^]]+])?: (?P<content>.*)";
// 2020-12-27 02:56:35 [INFO] Loading properties
pub(crate) const BETA18_CONTENT: &str =
    r"(\d+)-(\d+)-(\d+) (?P<hour>\d+):(?P<min>\d+):(?P<sec>\d+) \[(?P<logging>[^]]+)] (?P<content>.*)";

// <Steve> hello, [Not Secure] <Steve> hello (mc1.19+ un-verified chat message)
pub(crate) const VANILLA_PLAYER_MESSAGE: &str = r"(\[Not Secure] )?<(?P<name>[^>]+)> (?P<message>.*)";
// [Not Secure] <Alex> hello, [world_nether]<Alex> world (with the dimension name)
pub(crate) const BUKKIT_PLAYER_MESSAGE: &str = r"(\[Not Secure] )?(\[[a-z0-9_:]+])?<(?P<name>[^>]+)> (?P<message>.*)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    Standard,
    /// Minecraft beta 1.8 and other legacy versions
    Beta18,
}

/// A handler for Minecraft Java Edition servers.
/// The server types differ in the format of their logging lines and their player chat messages
pub struct MinecraftHandler {
    name: String,
    content_parsers: Vec<Regex>,
    player_message_parsers: Vec<Regex>,
    flavor: Flavor,
    /// What validates the player names instead of the rule of vanilla Minecraft
    name_validator: Option<NameValidator>,
}

/// Tells if a text is a valid player name
pub type NameValidator = Arc<dyn Fn(&str) -> bool + Send + Sync>;

impl MinecraftHandler {
    /// Create a handler with custom regexes, which need to match the whole text.
    ///
    /// The content regexes are supposed to contain the groups `hour`, `min`, `sec`, `logging` and `content`.
    /// The player message regexes are supposed to contain the groups `name` and `message`
    pub fn new(name: impl Into<String>, content_parsers: Vec<Regex>, player_message_parsers: Vec<Regex>) -> Self {
        Self { name: name.into(), content_parsers, player_message_parsers, flavor: Flavor::Standard, name_validator: None }
    }

    /// Validate the player names with the given rule, instead of the one of vanilla Minecraft
    pub fn with_name_validator(mut self, name_validator: NameValidator) -> Self {
        self.name_validator = Some(name_validator);
        self
    }

    fn create(name: &str, content: &str, player_message: &str, flavor: Flavor) -> Self {
        Self { flavor, ..Self::new(name, vec![full_match_regex(content)], vec![full_match_regex(player_message)]) }
    }

    /// A handler for vanilla Minecraft servers
    pub fn vanilla() -> Self {
        Self::create("vanilla_handler", VANILLA_CONTENT, VANILLA_PLAYER_MESSAGE, Flavor::Standard)
    }

    /// Yes, a handler for Minecraft beta 1.8
    pub fn beta18() -> Self {
        Self::create("beta18_handler", BETA18_CONTENT, VANILLA_PLAYER_MESSAGE, Flavor::Beta18)
    }

    /// A handler for Forge Minecraft servers
    pub fn forge() -> Self {
        Self::create("forge_handler", FORGE_CONTENT, VANILLA_PLAYER_MESSAGE, Flavor::Standard)
    }

    /// A handler for bukkit and bukkit-like (e.g. Paper) Minecraft servers
    pub fn bukkit() -> Self {
        Self::create("bukkit_handler", BUKKIT_CONTENT, BUKKIT_PLAYER_MESSAGE, Flavor::Standard)
    }

    /// A handler for bukkit and spigot Minecraft servers in 1.14+.
    /// 1.14.4+ bukkit / spigot change its console logger into vanilla like format. Paper is not included
    pub fn bukkit14() -> Self {
        Self::create("bukkit14_handler", VANILLA_CONTENT, BUKKIT_PLAYER_MESSAGE, Flavor::Standard)
    }

    /// A handler for CatServer Minecraft servers.
    /// CatServer uses vanilla logging format but spigot like player joined message
    pub fn cat_server() -> Self {
        Self::create("cat_server_handler", VANILLA_CONTENT, BUKKIT_PLAYER_MESSAGE, Flavor::Standard)
    }

    /// A handler for Arclight servers
    pub fn arclight() -> Self {
        Self::create("arclight_handler", PAPER_LIKE_CONTENT, BUKKIT_PLAYER_MESSAGE, Flavor::Standard)
    }

    fn is_beta18(&self) -> bool {
        self.flavor == Flavor::Beta18
    }

    fn beta18_format_message(message: &MessageText) -> String {
        string_utils::clean_minecraft_color_code(&message.to_plain_text())
    }

    fn valid_name(&self, name: Option<String>) -> Option<String> {
        name.filter(|name| self.validate_player_name(name))
    }
}

// Steve[/127.0.0.1:9864] logged in with entity id 131 at (187.2703, 146.79014, 404.84718)
// Steve[/[2001:db8:85a3::8a2e:370:7334]:9864] logged in with entity id 131 at (187.2703, 146.79014, 404.84718)
// Steve[local] logged in with entity id 131 at (187.2703, 146.79014, 404.84718)
// Steve[IP hidden] logged in with entity id 131 at (187.2703, 146.79014, 404.84718)
static PLAYER_JOINED: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"(?P<name>[^\[]+)\[(.*?)] logged in with entity id \d+ at \(.+\)"));
// (beta1.8) Steve [/127.0.0.1:2993] logged in with entity id 3827 at (-130.5, 69.0, 253.5)
// (mc>=1.0) Alex[/127.0.0.1:5527] logged in with entity id 747 at (176.21, 65.0, 258.03)
static BETA18_PLAYER_JOINED: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"(?P<name>[^\[ ]+)( )?\[(.*?)] logged in with entity id \d+ at \(.+\)"));
// Steve left the game
// System chat: Steve left the game  # mc >= 26.3 snapshot 3
static PLAYER_LEFT: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"(System chat: )?(?P<name>[^ ]+) left the game"));
// Steve lost connection: disconnect.quitting
static BETA18_PLAYER_LEFT: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"(?P<name>[^ ]+) lost connection: .*"));
static SERVER_VERSION: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"Starting minecraft server version (?P<version>.+)"));
static SERVER_ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r"Starting Minecraft server on (?P<ip>\S+):(?P<port>\d+)"));
// 1.13+ Done (3.500s)! For help, type "help"
// 1.13- Done (3.500s)! For help, type "help" or "?"
static SERVER_STARTUP_DONE: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r#"Done \([0-9.]+s\)! For help, type "help"( or "\?")?"#));
// (beta1.8) Done (6368115300ns)! For help, type "help" or "?"
// (mc>=1.0) Done (0.295s)! For help, type "help" or "?"
static BETA18_SERVER_STARTUP_DONE: LazyLock<Regex> =
    LazyLock::new(|| full_match_regex(r#"Done \([0-9.]+n?s\)! For help, type "help" or "\?""#));
// RCON running on 0.0.0.0:25575
static RCON_STARTED: LazyLock<Regex> = LazyLock::new(|| full_match_regex(r"RCON running on [\w.]+:\d+"));

impl ServerHandler for MinecraftHandler {
    fn get_name(&self) -> String {
        self.name.clone()
    }

    fn get_stop_command(&self) -> String {
        "stop".to_string()
    }

    fn get_send_message_command(
        &self,
        target: &str,
        message: &MessageText,
        server_information: &ServerInformation,
    ) -> Option<String> {
        if self.is_beta18() {
            return Some(format!("tell {target} {}", Self::beta18_format_message(message)));
        }
        let command = format!("tellraw {target} {}", format_message(message, Some(server_information)));
        if does_mc_version_has_execute_command(server_information.version.as_deref()) {
            // Mute the "No player was found" output when no player is online by using the "execute at" command
            Some(format!("execute at @p run {command}"))
        } else {
            Some(command)
        }
    }

    fn get_broadcast_message_command(&self, message: &MessageText, server_information: &ServerInformation) -> Option<String> {
        if self.is_beta18() {
            return Some(format!("say {}", Self::beta18_format_message(message)));
        }
        self.get_send_message_command("@a", message, server_information)
    }

    fn parse_console_command(&self, text: &str) -> Info {
        base::parse_console_command(text)
    }

    fn parse_server_stdout(&self, text: &str) -> Result<Info, String> {
        let mut info = base::get_server_stdout_raw_result(text);
        // Minecraft <= 1.12.x might output minecraft color codes to the console. Just remove that
        info.content = info.content.as_deref().map(string_utils::clean_minecraft_color_code);
        base::content_parse(&mut info, &self.content_parsers)?;

        let content = info.content.clone().unwrap_or_default();
        for parser in &self.player_message_parsers {
            let Some(parsed) = parser.captures(&content) else { continue };
            let (Some(name), Some(message)) = (parsed.name("name"), parsed.name("message")) else { continue };
            if self.validate_player_name(name.as_str()) {
                info.player = Some(name.as_str().to_string());
                info.content = Some(message.as_str().to_string());
                break;
            }
        }
        Ok(info)
    }

    fn parse_player_joined(&self, info: &Info) -> Option<String> {
        if info.is_user() {
            return None;
        }
        let regex: &Regex = if self.is_beta18() { &BETA18_PLAYER_JOINED } else { &PLAYER_JOINED };
        self.valid_name(match_name(regex, info))
    }

    fn parse_player_left(&self, info: &Info) -> Option<String> {
        if self.is_beta18() {
            return if info.is_from_server() { match_name(&BETA18_PLAYER_LEFT, info) } else { None };
        }
        if info.is_user() {
            return None;
        }
        // CatServer has color codes around the player left message: §eSteve left the game§r
        let content = string_utils::clean_minecraft_color_code(info.content.as_deref()?);
        self.valid_name(Some(PLAYER_LEFT.captures(&content)?.name("name")?.as_str().to_string()))
    }

    fn parse_server_version(&self, info: &Info) -> Option<String> {
        if info.is_user() {
            return None;
        }
        Some(SERVER_VERSION.captures(info.content.as_deref()?)?.name("version")?.as_str().to_string())
    }

    fn parse_server_address(&self, info: &Info) -> Option<(String, u32)> {
        if info.is_user() {
            return None;
        }
        match_address(&SERVER_ADDRESS, info)
    }

    fn test_server_startup_done(&self, info: &Info) -> bool {
        if self.is_beta18() {
            !info.is_user() && matches(&BETA18_SERVER_STARTUP_DONE, info)
        } else {
            info.is_from_server() && matches(&SERVER_STARTUP_DONE, info)
        }
    }

    fn test_rcon_started(&self, info: &Info) -> bool {
        !self.is_beta18() && info.is_from_server() && matches(&RCON_STARTED, info)
    }

    fn test_server_stopping(&self, info: &Info) -> bool {
        let from_server = if self.is_beta18() { !info.is_user() } else { info.is_from_server() };
        from_server && info.content.as_deref() == Some("Stopping server")
    }

    fn validate_player_name(&self, name: &str) -> bool {
        match &self.name_validator {
            Some(name_validator) => name_validator(name),
            None => base::validate_player_name(name),
        }
    }
}

/// Port of the tests of these handlers in `tests/handler/`, and `tests/test_check_mc_version.py`
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::minecraft::rtext::{RColor, RText, RTextBuilder};

    pub(crate) fn parse(handler: &dyn ServerHandler, line: &str) -> Info {
        handler.parse_server_stdout(line).unwrap_or_else(|e| panic!("error when parsing line {line:?}: {e}"))
    }

    /// (hour, min, sec, logging_level, content)
    pub(crate) fn fields(info: &Info) -> (i64, i64, i64, &str, &str) {
        (
            info.hour.unwrap(),
            info.min.unwrap(),
            info.sec.unwrap(),
            info.logging_level.as_deref().unwrap(),
            info.content.as_deref().unwrap(),
        )
    }

    /// Every line of the server output sample should be parsed, with the content being the text after the separator
    pub(crate) fn check_lifecycle(handler: &dyn ServerHandler, text: &str, separator: Option<&str>, logging_levels: &[&str]) {
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let info = parse(handler, line);
            if let (Some(separator), false) = (separator, info.is_player()) {
                assert_eq!(line.split_once(separator).map(|parts| parts.1), info.content.as_deref(), "{line:?}");
            }
            if !logging_levels.is_empty() {
                assert!(logging_levels.contains(&info.logging_level.as_deref().unwrap()), "{line:?}");
            }
        }
    }

    fn check_player_message(handler: &dyn ServerHandler, line: &str, player: &str, content: &str) {
        let info = parse(handler, line);
        assert_eq!((Some(player), Some(content)), (info.player.as_deref(), info.content.as_deref()), "{line:?}");
        assert!(info.is_user() && info.is_player() && info.is_from_server());
    }

    fn check_joined(handler: &dyn ServerHandler, line: &str, player: &str) {
        assert_eq!(Some(player.to_string()), handler.parse_player_joined(&parse(handler, line)), "{line:?}");
    }

    fn check_left(handler: &dyn ServerHandler, line: &str, player: Option<&str>) {
        assert_eq!(player.map(str::to_string), handler.parse_player_left(&parse(handler, line)), "{line:?}");
    }

    /// The lines are: server version, server address, startup done, rcon started (optional), server stopping
    fn check_server(
        handler: &dyn ServerHandler,
        version: (&str, &str),
        address: &str,
        done: &[&str],
        rcon: Option<&str>,
        stopping: &str,
    ) {
        assert_eq!(Some(version.1.to_string()), handler.parse_server_version(&parse(handler, version.0)));
        assert_eq!(Some(("*".to_string(), 25565)), handler.parse_server_address(&parse(handler, address)));
        for line in done {
            assert!(handler.test_server_startup_done(&parse(handler, line)), "{line:?}");
        }
        if let Some(rcon) = rcon {
            assert!(handler.test_rcon_started(&parse(handler, rcon)));
        }
        assert!(handler.test_server_stopping(&parse(handler, stopping)));
        // those server events are not player events
        for line in done.iter().chain([&version.0, &address, &stopping]) {
            let info = parse(handler, line);
            assert_eq!((None, None), (handler.parse_player_joined(&info), handler.parse_player_left(&info)));
        }
    }

    #[test]
    fn vanilla() {
        let handler = MinecraftHandler::vanilla();
        assert_eq!(handler.get_name(), "vanilla_handler");
        assert_eq!(handler.get_stop_command(), "stop");
        let info = parse(&handler, "[09:00:01] [Server thread/WARN]: Can't keep up!");
        assert_eq!((9, 0, 1, "WARN", "Can't keep up!"), fields(&info));
        let info = parse(&handler, "[19:50:40] [main/INFO]: Loaded 0 recipes");
        assert_eq!((19, 50, 40, "INFO", "Loaded 0 recipes"), fields(&info));
        assert!(handler.parse_server_stdout(r#"[00:11:34 INFO]: Preparing level "world""#).is_err()); // bukkit thing

        // issue #287, complex thread name
        let info = parse(&handler, "[16:50:20] [RCON Client /127.0.0.1 #2/INFO]: Thread RCON Client /127.0.0.1 shutting down");
        assert_eq!(Some("Thread RCON Client /127.0.0.1 shutting down"), info.content.as_deref());

        check_player_message(&handler, "[09:00:00] [Server thread/INFO]: <Steve> Hello", "Steve", "Hello");
        check_player_message(&handler, "[09:00:00] [Server thread/INFO]: <Steve> <Alex> !!ping", "Steve", "<Alex> !!ping");
        assert_eq!(None, parse(&handler, "[09:00:00] [Server thread/INFO]: <Prefix Steve> Hello").player);
        assert_eq!(None, parse(&handler, "[09:00:00] [Server thread/INFO]: <[Prefix]Steve> Hello").player);
        // test color codes
        check_player_message(&handler, "[09:00:00] [Server thread/INFO]: <§eAlex§r> color", "Alex", "color");
        // test mc1.19 unverified message
        check_player_message(&handler, "[09:00:00] [Server thread/INFO]: [Not Secure] <OwO> !!MCDR", "OwO", "!!MCDR");

        for address in ["/127.0.0.1:9864", "/[2001:aaa:bbb::ccc:ddd:eeee]:9864", "local", "IP hidden"] {
            let line =
                format!("[00:04:13] [Server thread/INFO]: Steve[{address}] logged in with entity id 131 at (187.2, 146.7, NaN)");
            check_joined(&handler, &line, "Steve");
        }
        check_left(&handler, "[23:52:53] [Server thread/INFO]: Steve left the game", Some("Steve"));
        // the left game notification is a system chat message in mc >= 26.3 snapshot 3
        check_left(&handler, "[23:52:53] [Server thread/INFO]: System chat: Steve left the game", Some("Steve"));
        check_left(&handler, "[23:52:53] [Server thread/INFO]: System chat: System left the game", Some("System"));
        // player message shouldn't be treated as a player left event
        check_left(&handler, "[23:52:53] [Server thread/INFO]: <Steve> Steve left the game", None);
        check_left(&handler, "[23:52:53] [Server thread/INFO]: <Steve> System chat: Alex left the game", None);
        // invalid player name
        check_left(&handler, "[23:52:53] [Server thread/INFO]: System chat: ab left the game", None);
        check_left(&handler, "[23:52:53] [Server thread/INFO]: System chat: <Alex> left the game", None);

        check_server(
            &handler,
            ("[00:01:36] [Server thread/INFO]: Starting minecraft server version 1.13.2", "1.13.2"),
            "[00:01:36] [Server thread/INFO]: Starting Minecraft server on *:25565",
            &[
                r#"[00:01:46] [Server thread/INFO]: Done (3.276s)! For help, type "help""#,
                r#"[00:01:46] [Server thread/INFO]: Done (65.53s)! For help, type "help" or "?""#,
            ],
            Some("[00:01:46] [RCON Listener #1/INFO]: RCON running on 0.0.0.0:25575"),
            "[00:04:34] [Server Shutdown Thread/INFO]: Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/vanilla.txt"), Some("]: "), &["INFO", "WARN"]);
    }

    #[test]
    fn beta18() {
        let handler = MinecraftHandler::beta18();
        assert_eq!(handler.get_name(), "beta18_handler");
        let info = parse(&handler, "2021-01-09 01:41:09 [INFO] Starting minecraft server version Beta 1.8.1");
        assert_eq!((1, 41, 9, "INFO", "Starting minecraft server version Beta 1.8.1"), fields(&info));
        let info = parse(&handler, "2021-01-09 01:41:56 [INFO] CONSOLE: Stopping the server..");
        assert_eq!(Some("CONSOLE: Stopping the server.."), info.content.as_deref());

        check_player_message(&handler, "2021-01-09 01:41:49 [INFO] <Fallen_Breath> oopsi", "Fallen_Breath", "oopsi");
        check_joined(
            &handler,
            "2021-01-09 01:41:42 [INFO] Fallen_Breath [/127.0.0.1:10679] logged in with entity id 7777 at (-250.5, 68.62000000476837, 227.5)",
            "Fallen_Breath",
        );
        check_joined(
            &handler,
            "2024-11-15 10:52:51 [INFO] Alex[/127.0.0.1:55270] logged in with entity id 747 at (176.21951595672405, 65.0, 258.0349300144273)",
            "Alex",
        );
        check_left(&handler, "2021-01-09 01:41:52 [INFO] _somebody_ lost connection: disconnect.quitting", Some("_somebody_"));

        for (version, line) in [
            ("Beta 1.8.1", "2021-01-09 01:41:09 [INFO] Starting minecraft server version Beta 1.8.1"),
            ("12w49a", "2024-11-15 10:49:34 [INFO] Starting minecraft server version 12w49a"),
            ("1.6.4", "2024-11-20 12:12:29 [INFO] Starting minecraft server version 1.6.4"),
        ] {
            assert_eq!(Some(version.to_string()), handler.parse_server_version(&parse(&handler, line)));
        }
        check_server(
            &handler,
            ("2021-01-09 01:41:09 [INFO] Starting minecraft server version Beta 1.8.1", "Beta 1.8.1"),
            "2021-01-09 01:41:09 [INFO] Starting Minecraft server on *:25565",
            &[
                r#"2021-01-09 01:41:17 [INFO] Done (7202843100ns)! For help, type "help" or "?""#,
                r#"2024-11-20 12:10:07 [INFO] Done (2.335s)! For help, type "help" or "?""#,
            ],
            None, // No rcon
            "2021-01-09 01:41:56 [INFO] Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/beta18.txt"), Some("] "), &[]);

        // legacy servers have no tellraw command
        let information = ServerInformation::default();
        let message = MessageText::RText(RText::new("§ahi").color(RColor::Red));
        assert_eq!(Some("tell Steve hi".to_string()), handler.get_send_message_command("Steve", &message, &information));
        assert_eq!(Some("say hi".to_string()), handler.get_broadcast_message_command(&message, &information));
    }

    #[test]
    fn bukkit() {
        let handler = MinecraftHandler::bukkit();
        assert_eq!(handler.get_name(), "bukkit_handler");
        let info = parse(&handler, "[00:11:34 INFO]: Found new data pack file/bukkit, loading it automatically");
        assert_eq!((0, 11, 34, "INFO", "Found new data pack file/bukkit, loading it automatically"), fields(&info));
        let info = parse(&handler, "[00:11:37 INFO]: ---- Migration of old nether folder complete ----");
        assert_eq!((0, 11, 37, "INFO", "---- Migration of old nether folder complete ----"), fields(&info));
        assert!(handler.parse_server_stdout("[16:56:48] [main/INFO]: Loaded 0 advancements").is_err()); // vanilla thing

        check_player_message(&handler, "[00:12:10 INFO]: <Fallen_Breath> test", "Fallen_Breath", "test");
        check_player_message(&handler, "[09:00:04 INFO]: [world_nether]<Alex> hello", "Alex", "hello");
        check_joined(
            &handler,
            "[00:11:54 INFO]: Fallen_Breath[/127.0.0.1:11115] logged in with entity id 665 at ([world]124.37274191311167, 279.4052172954894, 141.89424426399407)",
            "Fallen_Breath",
        );
        check_left(&handler, "[00:12:25 INFO]: Fallen_Breath left the game", Some("Fallen_Breath"));
        check_server(
            &handler,
            ("[00:11:21 INFO]: Starting minecraft server version 1.13.2", "1.13.2"),
            "[00:11:22 INFO]: Starting Minecraft server on *:25565",
            &[r#"[00:11:46 INFO]: Done (12.080s)! For help, type "help""#],
            Some("[00:11:46 INFO]: RCON running on 0.0.0.0:25575"),
            "[00:12:27 INFO]: Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/bukkit.txt"), Some("]: "), &["INFO", "WARN"]);
    }

    #[test]
    fn bukkit14() {
        let handler = MinecraftHandler::bukkit14();
        assert_eq!(handler.get_name(), "bukkit14_handler");
        let info = parse(&handler, "[00:38:57] [pool-4-thread-5/INFO]: [ViaBackwards] Loading 1.13 -> 1.12.2 mappings...");
        assert_eq!((0, 38, 57, "INFO", "[ViaBackwards] Loading 1.13 -> 1.12.2 mappings..."), fields(&info));
        let info =
            parse(&handler, "[00:38:57] [Server thread/INFO]: Entity Tracking Range: Pl 48 / An 48 / Mo 48 / Mi 32 / Other 64");
        assert_eq!(Some("Entity Tracking Range: Pl 48 / An 48 / Mo 48 / Mi 32 / Other 64"), info.content.as_deref());
        let info = parse(&handler, "[00:38:57] [Server thread/INFO]: Tile Max Tick Time: 50ms Entity max Tick Time: 50ms");
        assert_eq!(Some("Tile Max Tick Time: 50ms Entity max Tick Time: 50ms"), info.content.as_deref());

        let line = "[00:39:30] [Async Chat Thread - #0/INFO]: <Fallen_Breath> a test text";
        check_player_message(&handler, line, "Fallen_Breath", "a test text");
        assert_eq!(Some("INFO"), parse(&handler, line).logging_level.as_deref());
        check_joined(
            &handler,
            "[00:39:24] [Server thread/INFO]: Fallen_Breath[/127.0.0.1:13635] logged in with entity id 451 at ([world]157.89301978882165, 279.4052172954894, 137.07224455363863)",
            "Fallen_Breath",
        );
        check_left(&handler, "[00:39:33] [Server thread/INFO]: Fallen_Breath left the game", Some("Fallen_Breath"));
        check_server(
            &handler,
            ("[00:38:41] [Server thread/INFO]: Starting minecraft server version 1.14.4", "1.14.4"),
            "[00:38:42] [Server thread/INFO]: Starting Minecraft server on *:25565",
            &[r#"[00:39:13] [Server thread/INFO]: Done (17.555s)! For help, type "help""#],
            Some("[00:39:13] [RCON Listener #1/INFO]: RCON running on 0.0.0.0:25575"),
            "[00:39:38] [Server thread/INFO]: Stopping server",
        );
        let text = include_str!("../../tests/fixtures/handler/bukkit14.txt");
        check_lifecycle(&handler, text, Some("]: "), &["INFO", "WARN", "ERROR"]);
    }

    #[test]
    fn forge() {
        let handler = MinecraftHandler::forge();
        assert_eq!(handler.get_name(), "forge_handler");
        let info = parse(
            &handler,
            "[00:53:00] [modloading-worker-9/INFO] [ne.mi.co.ForgeMod/FORGEMOD]: Forge mod loading, version 31.1.0, for MC 1.15.2 with MCP 20200122.131323",
        );
        assert_eq!(
            (0, 53, 0, "INFO", "Forge mod loading, version 31.1.0, for MC 1.15.2 with MCP 20200122.131323"),
            fields(&info)
        );
        let info = parse(
            &handler,
            "[00:53:01] [Forge Version Check/INFO] [ne.mi.fm.VersionChecker/]: [forge] Starting version check at https://files.minecraftforge.net/maven/net/minecraftforge/forge/promotions_slim.json",
        );
        assert_eq!(
            Some("[forge] Starting version check at https://files.minecraftforge.net/maven/net/minecraftforge/forge/promotions_slim.json"),
            info.content.as_deref()
        );
        let info =
            parse(&handler, "[00:53:15] [Server thread/INFO] [minecraft/DedicatedServer]: Starting remote control listener");
        assert_eq!(Some("Starting remote control listener"), info.content.as_deref());

        let line = "[00:55:36] [Server thread/INFO] [minecraft/DedicatedServer]: <Fallen_Breath> hi forge";
        check_player_message(&handler, line, "Fallen_Breath", "hi forge");
        // vanilla format compatibility
        check_player_message(&handler, "[09:00:00] [Server thread/INFO]: <Steve> Hello", "Steve", "Hello");
        check_joined(
            &handler,
            "[00:55:26] [Server thread/INFO] [minecraft/PlayerList]: _awa_[/127.0.0.1:2115] logged in with entity id 314 at (154.2220250783568, 279.4052172954894, 134.95837063704676)",
            "_awa_",
        );
        check_left(&handler, "[01:00:31] [Server thread/INFO] [minecraft/DedicatedServer]: _ovo_ left the game", Some("_ovo_"));
        check_server(
            &handler,
            ("[01:00:08] [Server thread/INFO] [minecraft/DedicatedServer]: Starting minecraft server version 1.12.2", "1.12.2"),
            "[01:00:08] [Server thread/INFO] [minecraft/DedicatedServer]: Starting Minecraft server on *:25565",
            &[r#"[01:00:17] [Server thread/INFO] [minecraft/DedicatedServer]: Done (3.985s)! For help, type "help""#],
            Some("[01:00:17] [RCON Listener #1/INFO] [minecraft/MinecraftServer]: RCON running on 0.0.0.0:25575"),
            "[01:01:13] [Server thread/INFO] [minecraft/MinecraftServer]: Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/forge.txt"), Some("]: "), &[]);
    }

    #[test]
    fn cat_server() {
        let handler = MinecraftHandler::cat_server();
        assert_eq!(handler.get_name(), "cat_server_handler");
        let info =
            parse(&handler, "[01:08:29] [main/INFO]: Calling tweak class net.minecraftforge.fml.common.launcher.TerminalTweaker");
        assert_eq!(
            (1, 8, 29, "INFO", "Calling tweak class net.minecraftforge.fml.common.launcher.TerminalTweaker"),
            fields(&info)
        );
        let info = parse(
            &handler,
            "[01:08:27] [main/WARN]: The coremod FMLForgePlugin (net.minecraftforge.classloading.FMLForgePlugin) is not signed!",
        );
        assert_eq!(
            Some("The coremod FMLForgePlugin (net.minecraftforge.classloading.FMLForgePlugin) is not signed!"),
            info.content.as_deref()
        );

        check_player_message(
            &handler,
            "[01:09:31] [Netty Server IO #2/INFO]: <Fallen_Breath> hey cat",
            "Fallen_Breath",
            "hey cat",
        );
        check_joined(
            &handler,
            "[01:09:11] [Server thread/INFO]: Fallen_Breath[/127.0.0.1:5165] logged in with entity id 2179 at ([world]-240.5, 66.0, 166.5)",
            "Fallen_Breath",
        );
        check_left(&handler, "[01:09:36] [Server thread/INFO]: §eSteve left the game§r", Some("Steve")); // color code warning
        check_server(
            &handler,
            ("[01:08:32] [Server thread/INFO]: Starting minecraft server version 1.12.2", "1.12.2"),
            "[01:08:34] [Server thread/INFO]: Starting Minecraft server on *:25565",
            &[r#"[01:08:59] [Server thread/INFO]: Done (17.241s)! For help, type "help" or "?""#],
            Some("[01:08:59] [RCON Listener #1/INFO]: RCON running on 0.0.0.0:25575"),
            "[01:09:38] [Server thread/INFO]: Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/cat_server.txt"), Some("]: "), &[]);
    }

    #[test]
    fn arclight() {
        let handler = MinecraftHandler::arclight();
        assert_eq!(handler.get_name(), "arclight_handler");
        let info = parse(
            &handler,
            "[13:35:13 INFO] [c.m.m.LaunchServiceHandler/MODLAUNCHER]: Launching target 'arclightserver' with arguments [nogui]",
        );
        assert_eq!((13, 35, 13, "INFO", "Launching target 'arclightserver' with arguments [nogui]"), fields(&info));
        assert_eq!(Some("Time elapsed: 6274 ms"), parse(&handler, "[13:35:44 INFO]: Time elapsed: 6274 ms").content.as_deref());

        check_player_message(&handler, "[13:36:33 INFO]: [Not Secure] <Fallen_Breath> 123", "Fallen_Breath", "123");
        check_joined(
            &handler,
            "[13:36:31 INFO]: Fallen_Breath[/127.0.0.1:1279] logged in with entity id 247 at (-2.5, 103.0, 4.5)",
            "Fallen_Breath",
        );
        check_left(&handler, "[13:37:04 INFO]: foobar left the game", Some("foobar"));
        check_server(
            &handler,
            ("[13:35:32 INFO]: Starting minecraft server version 1.20.1", "1.20.1"),
            "[13:35:32 INFO]: Starting Minecraft server on *:25565",
            &[r#"[13:35:44 INFO]: Done (8.761s)! For help, type "help""#],
            Some("[13:35:44 INFO]: RCON running on 0.0.0.0:25575"),
            "[13:38:44 INFO]: Stopping server",
        );
        check_lifecycle(&handler, include_str!("../../tests/fixtures/handler/arclight.txt"), Some("]: "), &[]);
    }

    #[test]
    fn mc_version_has_execute_command() {
        for version in [
            "blabla",
            "1.12",
            "1.12.3",
            "20",
            "1.17.x",
            "18w20a",
            "1.11 Pre-Release 12",
            "1.11.3 Release Candidate 1",
            "1.20.5 PreRelease 4",
            "Beta 1.8.1",
            "Beta 1.18.1",
        ] {
            assert!(!does_mc_version_has_execute_command(Some(version)), "{version}");
        }
        for version in [
            "1.13",
            "1.13.1",
            "1.17.1",
            "2.3",
            "2.3.4",
            "20.5",
            "123.456",
            "18w30a",
            "22w45a",
            "1.20",
            "1.20.5 Pre-Release 4",
            "1.19.4 pre-release 4",
            "1.21.1 Release Candidate 1",
            "1.21 release candidate 1",
        ] {
            assert!(does_mc_version_has_execute_command(Some(version)), "{version}");
        }
    }

    #[test]
    fn mc_version_ge() {
        let test_cases = [
            (None, false),
            (Some("Unknown"), false),
            (Some("1.21.5"), true),
            (Some("1.21.6"), true),
            (Some("1.22"), true),
            (Some("1.22.0"), true),
            (Some("1.21.4"), false),
            (Some("1.21"), false),
            (Some("1.20.6"), false),
            (Some("1.21.5 Unobfuscated"), true),
            (Some("1.21.5 Pre-Release 1"), true),
            (Some("1.21.5 Release Candidate 2"), true),
            (Some("1.21.4 Release Candidate 1"), false),
            (Some("1.22 Pre-Release 1"), true),
            (Some("25w03a"), true),
            (Some("25w04a"), true),
            (Some("26w01a"), true),
            (Some("25w02a"), false),
            (Some("24w50a"), false),
            (Some("25w03b Unobfuscated"), true),
            (Some("25.0 Snapshot 3"), true),
            (Some("25.1 Snapshot 4"), true),
            (Some("26.0 Snapshot 1"), true),
            (Some("25.9 Snapshot 2"), false),
        ];
        for (version_name, expected) in test_cases {
            assert_eq!(expected, check_mc_version_ge(version_name, (1, 21, 5), (25, 3)), "{version_name:?}");
        }
    }

    #[test]
    fn message_commands() {
        let handler = MinecraftHandler::vanilla();
        let version = |version: &str| ServerInformation { version: Some(version.to_string()), ..Default::default() };
        let text = MessageText::RText(RText::new("hi").c(crate::minecraft::rtext::RClickEvent::run_command("/a")));

        assert_eq!(
            Some(r#"tellraw Steve "say \"hi\"""#.to_string()),
            handler.get_send_message_command("Steve", &MessageText::from(r#"say "hi""#), &ServerInformation::default())
        );
        assert_eq!(
            Some(r#"execute at @p run tellraw @a {"text":"hi","clickEvent":{"action":"run_command","value":"/a"}}"#.to_string()),
            handler.get_broadcast_message_command(&text, &version("1.16.5"))
        );
        assert_eq!(
            Some(
                r#"execute at @p run tellraw @a {"text":"hi","click_event":{"action":"run_command","command":"/a"}}"#.to_string()
            ),
            handler.get_broadcast_message_command(&text, &version("1.21.5"))
        );
    }
}
