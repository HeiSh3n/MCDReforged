//! The common implementations for server handlers. Port of `mcdreforged/handler/abstract_server_handler.py`.

use chrono::Timelike;
use regex::{Captures, Regex};

use crate::info_reactor::info::{Info, InfoSource};
use crate::utils::string_utils;

/// Compile a regex that needs to match the whole text, like python's `re.Pattern.fullmatch`
pub fn full_match_regex(pattern: &str) -> Regex {
    Regex::new(&format!("^(?:{pattern})$")).unwrap_or_else(|e| panic!("invalid regex {pattern:?}: {e}"))
}

pub fn parse_console_command(text: &str) -> Info {
    let mut info = Info::new(InfoSource::Console, text);
    let now = chrono::Local::now();
    info.hour = Some(now.hour() as i64);
    info.min = Some(now.minute() as i64);
    info.sec = Some(now.second() as i64);
    info.content = Some(text.to_string());
    info
}

/// Does a raw parsing and returns an almost un-parsed [`Info`] object.
/// Use as the first step of the parsing process
pub fn get_server_stdout_raw_result(text: &str) -> Info {
    let mut info = Info::new(InfoSource::Server, text);
    info.content = Some(string_utils::clean_console_color_code(text));
    info
}

fn group<'a>(parsed: &Captures<'a>, name: &str) -> Result<&'a str, String> {
    parsed.name(name).map(|m| m.as_str()).ok_or_else(|| format!("no group {name:?} in the content parsing regex"))
}

/// A commonly used method to parse several generic elements from an un-parsed [`Info`] object:
/// `hour`, `min`, `sec`, `logging_level` and `content`.
///
/// The content parsers are supposed to contain at least the groups `hour`, `min`, `sec`, `logging` and `content`.
/// The first parser that matches the whole content is used
pub fn content_parse(info: &mut Info, content_parsers: &[Regex]) -> Result<(), String> {
    let content = info.content.take().ok_or("info.content cannot be None")?;
    let Some(parsed) = content_parsers.iter().find_map(|parser| parser.captures(&content)) else {
        let error = format!("Unrecognized input: {content}");
        info.content = Some(content);
        return Err(error);
    };
    let int = |name: &str| group(&parsed, name)?.parse::<i64>().map_err(|e| format!("invalid {name}: {e}"));
    info.hour = Some(int("hour")?);
    info.min = Some(int("min")?);
    info.sec = Some(int("sec")?);
    info.logging_level = Some(group(&parsed, "logging")?.to_string());
    info.content = Some(group(&parsed, "content")?.to_string());
    Ok(())
}

/// If the name is a valid player name in vanilla Minecraft
pub fn validate_player_name(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// Returns the group `name` if the regex matches the whole content of the info
pub(crate) fn match_name(regex: &Regex, info: &Info) -> Option<String> {
    Some(regex.captures(info.content.as_deref()?)?.name("name")?.as_str().to_string())
}

/// Returns the groups `ip` and `port` if the regex matches the whole content of the info
pub(crate) fn match_address(regex: &Regex, info: &Info) -> Option<(String, u32)> {
    let m = regex.captures(info.content.as_deref()?)?;
    Some((m.name("ip")?.as_str().to_string(), m.name("port")?.as_str().parse().ok()?))
}

pub(crate) fn matches(regex: &Regex, info: &Info) -> bool {
    info.content.as_deref().is_some_and(|content| regex.is_match(content))
}
