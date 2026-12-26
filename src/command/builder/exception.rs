//! The errors of the command system. Port of `mcdreforged/command/builder/exception.py`.

use std::any::Any;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::common::NumberValue;
use crate::minecraft::rtext::{FmtArg, MessageText, RColor, RText, RTextBase, RTextBuilder};

/// The operation is unsupported by this node
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllegalNodeOperation(pub String);

impl fmt::Display for IllegalNodeOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for IllegalNodeOperation {}

/// What a [`CommandError`] can carry along, see [`CommandError::payload`]
pub type ErrorPayload = Arc<dyn Any + Send + Sync>;

/// The type of a [`CommandError`]. The types make up a tree, like the exception classes of upstream do:
///
/// ```text
/// CommandError
/// ├── UnknownCommand
/// ├── UnknownArgument
/// │   └── UnknownRootArgument
/// ├── RequirementNotMet
/// └── CommandSyntaxError
///     ├── LiteralNotMatch
///     └── IllegalArgument
///         ├── AbstractOutOfRange
///         │   ├── NumberOutOfRange
///         │   └── TextLengthOutOfRange
///         ├── InvalidNumber
///         ├── InvalidInteger
///         ├── InvalidFloat
///         ├── IllegalEscapesUsage
///         ├── UnclosedQuotedString
///         ├── EmptyText
///         ├── InvalidBoolean
///         └── InvalidEnumeration
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandErrorKind {
    /// The basic type, for errors raised when parsing a command
    CommandError,
    /// When the command finishes parsing, but current node doesn't have a command callback function
    UnknownCommand,
    /// When there's remaining command string, but there's no matched children command nodes
    UnknownArgument,
    /// The same as `UnknownArgument`, but it fails to match at root node. Internal-use only
    UnknownRootArgument,
    /// The specified requirement for the command source to enter this node is not met
    RequirementNotMet,
    /// The basic type for command parsing error
    CommandSyntaxError,
    /// Used by Literal node parsing failure for fail-soft. Internal-use only
    LiteralNotMatch,
    /// The basic type for argument parsing error, usually caused by wrong argument syntax
    IllegalArgument,
    /// The basic type for out-of-range like argument parsing error
    AbstractOutOfRange,
    /// The parsed number value is out of the restriction range
    NumberOutOfRange,
    /// The parsed value is not a valid number
    InvalidNumber,
    /// The parsed value is not a valid integer
    InvalidInteger,
    /// The parsed value is not a valid float
    InvalidFloat,
    /// The length of the given text is out of the restriction range
    TextLengthOutOfRange,
    /// The text contains illegal `\` usage
    IllegalEscapesUsage,
    /// The quote is unclosed
    UnclosedQuotedString,
    /// The text is empty, which is not allowed
    EmptyText,
    /// The parsed value is not a valid boolean
    InvalidBoolean,
    /// The parsed value is not a valid Enum
    InvalidEnumeration,
}

impl CommandErrorKind {
    pub fn parent(self) -> Option<Self> {
        use CommandErrorKind::*;
        Some(match self {
            CommandError => return None,
            UnknownCommand | UnknownArgument | RequirementNotMet | CommandSyntaxError => CommandError,
            UnknownRootArgument => UnknownArgument,
            LiteralNotMatch | IllegalArgument => CommandSyntaxError,
            AbstractOutOfRange | InvalidNumber | InvalidInteger | InvalidFloat => IllegalArgument,
            IllegalEscapesUsage | UnclosedQuotedString | EmptyText | InvalidBoolean | InvalidEnumeration => IllegalArgument,
            NumberOutOfRange | TextLengthOutOfRange => AbstractOutOfRange,
        })
    }

    /// If this type is the given type, or a subtype of it
    pub fn is_a(self, kind: Self) -> bool {
        self == kind || self.parent().is_some_and(|parent| parent.is_a(kind))
    }

    /// All the types, the basic ones before the ones that are made of them
    pub const ALL: [Self; 19] = {
        use CommandErrorKind::*;
        [
            CommandError,
            UnknownCommand,
            UnknownArgument,
            UnknownRootArgument,
            RequirementNotMet,
            CommandSyntaxError,
            LiteralNotMatch,
            IllegalArgument,
            AbstractOutOfRange,
            NumberOutOfRange,
            InvalidNumber,
            InvalidInteger,
            InvalidFloat,
            TextLengthOutOfRange,
            IllegalEscapesUsage,
            UnclosedQuotedString,
            EmptyText,
            InvalidBoolean,
            InvalidEnumeration,
        ]
    };

    /// The name of the type, e.g. `UnknownCommand`
    pub fn name(self) -> String {
        format!("{self:?}")
    }

    fn default_message(self) -> &'static str {
        match self {
            Self::UnknownCommand => "Unknown Command",
            Self::UnknownArgument | Self::UnknownRootArgument => "Unknown Argument",
            Self::RequirementNotMet => "Requirement not met",
            Self::LiteralNotMatch => "Invalid Argument",
            Self::InvalidNumber => "Invalid number",
            Self::InvalidInteger => "Invalid integer",
            Self::InvalidFloat => "Invalid float",
            Self::IllegalEscapesUsage => "Illegal usage of escapes",
            Self::UnclosedQuotedString => "Unclosed quoted string",
            Self::EmptyText => "Empty text is not allowed",
            Self::InvalidBoolean => "Invalid boolean",
            Self::InvalidEnumeration => "Invalid enumeration",
            _ => "Command error",
        }
    }
}

/// An error raised when parsing a command
///
/// ```text
/// !!something wroooong command
/// [--parsed--|-error-]
/// [------failed------]
/// ```
#[derive(Debug)]
pub struct CommandError {
    kind: CommandErrorKind,
    message: MessageText,
    parsed_command: String,
    failed_command: String,
    handled: AtomicBool,
    error_data: Vec<FmtArg>,
    custom_reason: bool,
    payload: OnceLock<ErrorPayload>,
    /// For a syntax error: how many bytes of the remaining command were read when the error happened
    pub char_read: usize,
}

impl Clone for CommandError {
    fn clone(&self) -> Self {
        Self {
            kind: self.kind,
            message: self.message.clone(),
            parsed_command: self.parsed_command.clone(),
            failed_command: self.failed_command.clone(),
            handled: AtomicBool::new(self.is_handled()),
            error_data: self.error_data.clone(),
            custom_reason: self.custom_reason,
            payload: self.payload.clone(),
            char_read: self.char_read,
        }
    }
}

fn boundary_text<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "/".to_string(), |value| value.to_string())
}

impl CommandError {
    pub fn new(
        kind: CommandErrorKind,
        message: impl Into<MessageText>,
        parsed_command: impl Into<String>,
        failed_command: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            parsed_command: parsed_command.into(),
            failed_command: failed_command.into(),
            handled: AtomicBool::new(false),
            error_data: Vec::new(),
            custom_reason: false,
            payload: OnceLock::new(),
            char_read: 0,
        }
    }

    pub fn unknown_command(parsed_command: impl Into<String>, failed_command: impl Into<String>) -> Self {
        let kind = CommandErrorKind::UnknownCommand;
        Self::new(kind, kind.default_message(), parsed_command, failed_command)
    }

    pub fn unknown_argument(parsed_command: impl Into<String>, failed_command: impl Into<String>) -> Self {
        let kind = CommandErrorKind::UnknownArgument;
        Self::new(kind, kind.default_message(), parsed_command, failed_command)
    }

    pub fn unknown_root_argument(parsed_command: impl Into<String>, failed_command: impl Into<String>) -> Self {
        let kind = CommandErrorKind::UnknownRootArgument;
        Self::new(kind, kind.default_message(), parsed_command, failed_command)
    }

    pub fn requirement_not_met(
        parsed_command: impl Into<String>,
        failed_command: impl Into<String>,
        reason: Option<MessageText>,
    ) -> Self {
        let kind = CommandErrorKind::RequirementNotMet;
        let custom_reason = reason.is_some();
        let reason = reason.unwrap_or_else(|| MessageText::RText(RText::new(kind.default_message()).into()));
        let mut error = Self::new(kind, reason.clone(), parsed_command, failed_command);
        error.error_data = vec![reason.into()];
        error.custom_reason = custom_reason;
        error
    }

    /// A syntax error with the default message of its type. `char_read` is in bytes.
    ///
    /// The parsed command and the failed command get set by the node that is parsing
    pub fn syntax(kind: CommandErrorKind, char_read: usize) -> Self {
        Self::syntax_with_message(kind, kind.default_message(), char_read)
    }

    pub fn syntax_with_message(kind: CommandErrorKind, message: impl Into<MessageText>, char_read: usize) -> Self {
        let mut error = Self::new(kind, message, "", "");
        error.char_read = char_read;
        error
    }

    pub fn number_out_of_range(
        char_read: usize,
        value: NumberValue,
        range_l: Option<NumberValue>,
        range_r: Option<NumberValue>,
    ) -> Self {
        let (range_l, range_r) = (boundary_text(range_l), boundary_text(range_r));
        let message = format!("Value out of range [{range_l}, {range_r}]");
        let mut error = Self::syntax_with_message(CommandErrorKind::NumberOutOfRange, message, char_read);
        error.error_data = vec![value.into(), range_l.into(), range_r.into()];
        error
    }

    pub fn text_length_out_of_range(char_read: usize, length: usize, range_l: Option<usize>, range_r: Option<usize>) -> Self {
        let (range_l, range_r) = (boundary_text(range_l), boundary_text(range_r));
        let message = format!("Text length {length} out of range [{range_l}, {range_r}]");
        let mut error = Self::syntax_with_message(CommandErrorKind::TextLengthOutOfRange, message, char_read);
        error.error_data = vec![length.into(), range_l.into(), range_r.into()];
        error
    }

    pub fn kind(&self) -> CommandErrorKind {
        self.kind
    }

    /// What the error carries along, if it carries something. The python side keeps the exception object of the error in it
    pub fn payload(&self) -> Option<&ErrorPayload> {
        self.payload.get()
    }

    /// Let the error carry the thing along. Nothing happens if it carries something already
    pub fn set_payload(&self, payload: ErrorPayload) {
        let _ = self.payload.set(payload);
    }

    pub(crate) fn set_error_data(&mut self, error_data: Vec<FmtArg>, custom_reason: bool) {
        self.error_data = error_data;
        self.custom_reason = custom_reason;
    }
    /// If the type of the error is the given type, or a subtype of it
    pub fn is_a(&self, kind: CommandErrorKind) -> bool {
        self.kind.is_a(kind)
    }

    pub fn to_rtext(&self) -> RTextBase {
        let args: [FmtArg; 4] = [
            self.message.clone().into_rtext().color(RColor::Red).into(),
            RText::new(self.get_parsed_command()).color(RColor::DarkRed).into(),
            RText::new(self.get_error_segment()).color(RColor::Red).into(),
            RText::new("<--").color(RColor::DarkRed).into(),
        ];
        RTextBase::format("{}: {}{}{}", &args, &[]).expect("a valid formatter")
    }

    /// Data that might be helpful for error report. It will be used in error message str formatting
    pub fn get_error_data(&self) -> &[FmtArg] {
        &self.error_data
    }

    pub fn get_message(&self) -> &MessageText {
        &self.message
    }

    pub fn set_message(&mut self, message: impl Into<MessageText>) {
        self.message = message.into();
    }

    /// A prefix of the input command that has been successfully parsed
    pub fn get_parsed_command(&self) -> &str {
        &self.parsed_command
    }

    /// A prefix of the input command that is parsing when the failure occurs
    pub fn get_failed_command(&self) -> &str {
        &self.failed_command
    }

    /// The command segment that causes the error
    pub fn get_error_segment(&self) -> &str {
        self.failed_command.get(self.parsed_command.len()..).unwrap_or("")
    }

    pub fn set_parsed_command(&mut self, parsed_command: impl Into<String>) {
        self.parsed_command = parsed_command.into();
    }

    pub fn set_failed_command(&mut self, failed_command: impl Into<String>) {
        self.failed_command = failed_command.into();
    }

    /// When handling the command error by error listener on the command tree node, you can use this method to tell MCDR
    /// the command error has been handled, so MCDR will not display the default command failure message to the command source
    /// like `Unknown argument: !!MCDR reload this<--`
    ///
    /// It won't make any difference to the command node tree execution, but it might be useful for outer error handlers
    pub fn set_handled(&self) {
        self.handled.store(true, Ordering::Relaxed);
    }

    pub fn is_handled(&self) -> bool {
        self.handled.load(Ordering::Relaxed)
    }

    /// For a `RequirementNotMet` error: if the reason is given by the failure message getter of the requirement
    pub fn has_custom_reason(&self) -> bool {
        self.custom_reason
    }

    /// For a `RequirementNotMet` error: why the requirement is not met
    pub fn get_reason(&self) -> &MessageText {
        &self.message
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}<--", self.message, self.failed_command)
    }
}

impl std::error::Error for CommandError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        use CommandErrorKind::*;
        assert!(
            NumberOutOfRange.is_a(AbstractOutOfRange)
                && NumberOutOfRange.is_a(IllegalArgument)
                && NumberOutOfRange.is_a(CommandError)
        );
        assert!(UnknownRootArgument.is_a(UnknownArgument) && !UnknownArgument.is_a(UnknownRootArgument));
        assert!(!LiteralNotMatch.is_a(IllegalArgument) && !UnknownCommand.is_a(CommandSyntaxError));
        assert_eq!(TextLengthOutOfRange.name(), "TextLengthOutOfRange");
    }

    #[test]
    fn error_text() {
        let mut error = CommandError::syntax(CommandErrorKind::InvalidInteger, 3);
        error.set_parsed_command("!!calc ");
        error.set_failed_command("!!calc 1x2");
        assert_eq!(error.to_string(), "Invalid integer: !!calc 1x2<--");
        assert_eq!(error.get_error_segment(), "1x2");
        assert_eq!(error.to_rtext().to_plain_text(), "Invalid integer: !!calc 1x2<--");
        assert_eq!(error.to_rtext().to_legacy_text(), "§cInvalid integer§r: §4!!calc §r§c1x2§r§4<--§r");

        let error = CommandError::number_out_of_range(2, NumberValue::Int(21), Some(NumberValue::Int(10)), None);
        assert_eq!(error.get_message().to_plain_text(), "Value out of range [10, /]");
        assert_eq!(error.get_error_data(), [FmtArg::Int(21), "10".into(), "/".into()]);
        assert!(!error.is_handled());
        error.set_handled();
        assert!(error.clone().is_handled());
    }
}
