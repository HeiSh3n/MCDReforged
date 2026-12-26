//! The basic plain handler. Port of `mcdreforged/handler/impl/basic_handler.py`.

use super::abstract_server_handler;
use super::server_handler::ServerHandler;
use crate::info_reactor::info::{Info, InfoSource};
use crate::info_reactor::server_information::ServerInformation;
use crate::minecraft::rtext::MessageText;

/// The basic plain handler, providing the minimum parsed information.
///
/// During server output parsing, it's used as the fallback handler when every other dedicated handler failed
pub struct BasicHandler;

impl ServerHandler for BasicHandler {
    fn get_name(&self) -> String {
        "basic_handler".to_string()
    }

    fn get_stop_command(&self) -> String {
        String::new()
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
        abstract_server_handler::parse_console_command(text)
    }

    fn parse_server_stdout(&self, text: &str) -> Result<Info, String> {
        let mut info = Info::new(InfoSource::Server, text);
        info.content = Some(text.to_string());
        Ok(info)
    }

    fn parse_player_joined(&self, _info: &Info) -> Option<String> {
        None
    }

    fn parse_player_left(&self, _info: &Info) -> Option<String> {
        None
    }

    fn parse_server_version(&self, _info: &Info) -> Option<String> {
        None
    }

    fn parse_server_address(&self, _info: &Info) -> Option<(String, u32)> {
        None
    }

    fn test_server_startup_done(&self, _info: &Info) -> bool {
        false
    }

    fn test_rcon_started(&self, _info: &Info) -> bool {
        false
    }

    fn test_server_stopping(&self, _info: &Info) -> bool {
        false
    }

    fn validate_player_name(&self, name: &str) -> bool {
        crate::utils::string_utils::is_printable(name)
    }
}

/// Port of `tests/handler/test_basic_handler.py`
#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "A quick example text
Another line for basic handler testing
Basic handler should work like a simple wrapper, 
that only adds time stamp and source information of the given text";

    #[test]
    fn basic() {
        let handler = BasicHandler;
        assert_eq!(handler.get_name(), "basic_handler");
        for line in TEXT.lines() {
            let info = handler.parse_server_stdout(line).unwrap();
            assert_eq!(Some(line), info.content.as_deref());
            assert_eq!(line, info.raw_content);
            assert!(!info.is_from_console());
            assert!(info.is_from_server());
            assert!(!info.is_player());
            assert!(!info.is_user());
        }
        let info = handler.parse_console_command("!!MCDR");
        assert!(info.is_from_console() && info.hour.is_some());
        assert!(handler.validate_player_name("Some one") && !handler.validate_player_name("a\tb"));
    }
}
