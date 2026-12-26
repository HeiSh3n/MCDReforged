//! Port of `mcdreforged/utils/replier.py`.

use std::sync::Arc;

use crate::command::command_source::CommandSource;
use crate::constants::core;
use crate::minecraft::rtext::MessageText;

/// Something that messages can be sent to
pub trait Replier {
    fn language(&self) -> String {
        core::DEFAULT_LANGUAGE.to_string()
    }

    fn is_console(&self) -> bool;

    fn reply(&self, message: MessageText);

    fn padding_width(&self) -> usize {
        0
    }
}

pub struct NoopReplier;

impl Replier for NoopReplier {
    fn is_console(&self) -> bool {
        false
    }

    fn reply(&self, _message: MessageText) {}
}

pub struct StdoutReplier;

impl Replier for StdoutReplier {
    fn is_console(&self) -> bool {
        true
    }

    fn reply(&self, message: MessageText) {
        match message {
            MessageText::Str(message) => println!("{message}"),
            MessageText::RText(message) => println!("{}", message.to_colored_text()),
        }
    }
}

pub struct CommandSourceReplier {
    pub command_source: Arc<dyn CommandSource>,
}

impl CommandSourceReplier {
    pub fn new(command_source: Arc<dyn CommandSource>) -> Self {
        Self { command_source }
    }
}

impl Replier for CommandSourceReplier {
    fn language(&self) -> String {
        self.command_source.get_preference().language
    }

    fn is_console(&self) -> bool {
        self.command_source.is_console()
    }

    fn reply(&self, message: MessageText) {
        self.command_source.reply(message);
    }

    fn padding_width(&self) -> usize {
        if self.command_source.is_console() {
            "[MCDR] [00:00:00] [PIM/INFO]: ".len()
        } else {
            0
        }
    }
}
