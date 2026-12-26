//! Port of `mcdreforged/command/builder/common.py` and `callback.py`.

use std::any::Any;
use std::cmp::Ordering;
use std::fmt;
use std::ops::Index;
use std::sync::Arc;

use indexmap::IndexMap;

use super::exception::CommandError;
use super::nodes::{BoxError, Node, RunsCallback};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::FmtArg;
use crate::utils::pyformat;

/// An int or a float, as number argument nodes read them
#[derive(Debug, Clone, Copy)]
pub enum NumberValue {
    Int(i64),
    Float(f64),
}

impl NumberValue {
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Int(value) => value as f64,
            Self::Float(value) => value,
        }
    }
}

impl PartialEq for NumberValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a == b,
            _ => self.as_f64() == other.as_f64(),
        }
    }
}

impl PartialOrd for NumberValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a.partial_cmp(b),
            _ => self.as_f64().partial_cmp(&other.as_f64()),
        }
    }
}

impl fmt::Display for NumberValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => f.write_str(&pyformat::str_float(*value)),
        }
    }
}

impl From<i64> for NumberValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for NumberValue {
    fn from(value: i32) -> Self {
        Self::Int(value.into())
    }
}

impl From<f64> for NumberValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<NumberValue> for FmtArg {
    fn from(value: NumberValue) -> Self {
        match value {
            NumberValue::Int(value) => Self::Int(value),
            NumberValue::Float(value) => Self::Float(value),
        }
    }
}

/// A value in a [`CommandContext`], parsed by an argument node
#[derive(Clone)]
pub enum ArgValue {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// The values of an accumulating argument node
    List(Vec<ArgValue>),
    /// Anything else, e.g. the value of an enumeration
    Object(Arc<dyn Any + Send + Sync>),
}

impl ArgValue {
    pub fn object<T: Any + Send + Sync>(value: T) -> Self {
        Self::Object(Arc::new(value))
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    /// The value of a float, or of an int
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Self::Float(value) => Some(*value),
            Self::Int(value) => Some(*value as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[ArgValue]> {
        match self {
            Self::List(values) => Some(values),
            _ => None,
        }
    }

    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        match self {
            Self::Object(value) => value.downcast_ref(),
            _ => None,
        }
    }
}

impl fmt::Debug for ArgValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Bool(value) => write!(f, "{value:?}"),
            Self::Int(value) => write!(f, "{value:?}"),
            Self::Float(value) => write!(f, "{value:?}"),
            Self::Str(value) => write!(f, "{value:?}"),
            Self::List(values) => f.debug_list().entries(values).finish(),
            Self::Object(_) => f.write_str("<object>"),
        }
    }
}

impl PartialEq for ArgValue {
    /// The type matters: `Int(1)` is not `Float(1.0)`. Objects are equal if they are the same object
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Object(a), Self::Object(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

macro_rules! impl_arg_value_from {
    ($($ty:ty => $variant:ident $(as $cast:ty)?),* $(,)?) => {$(
        impl From<$ty> for ArgValue {
            fn from(value: $ty) -> Self {
                Self::$variant(value $(as $cast)?)
            }
        }
    )*};
}

impl_arg_value_from!(bool => Bool, i64 => Int, i32 => Int as i64, f64 => Float, String => Str, Vec<ArgValue> => List);

impl From<&str> for ArgValue {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<NumberValue> for ArgValue {
    fn from(value: NumberValue) -> Self {
        match value {
            NumberValue::Int(value) => Self::Int(value),
            NumberValue::Float(value) => Self::Float(value),
        }
    }
}

/// What a node reads from the command
#[derive(Debug, Clone, PartialEq)]
pub struct ParseResult {
    /// The value to store in the command context
    pub value: ArgValue,
    /// How many bytes of the given text are read
    pub char_read: usize,
}

impl ParseResult {
    pub fn new(value: impl Into<ArgValue>, char_read: usize) -> Self {
        Self { value: value.into(), char_read }
    }
}

/// The callback of a command, and the context to run it with
#[derive(Clone)]
pub struct CommandExecution {
    pub context: CommandContext,
    callback: RunsCallback,
}

impl CommandExecution {
    pub(super) fn new(context: CommandContext, callback: RunsCallback) -> Self {
        Self { context, callback }
    }

    /// Run the command callback
    pub fn invoke(&self) -> Result<(), CallbackError> {
        (self.callback)(self.context.source(), &self.context)
            .map_err(|e| CallbackError::new(e, &self.context, "command callback"))
    }
}

pub type CommandExecutions = Vec<CommandExecution>;

/// An error raised by a callback function of a command node
#[derive(Debug)]
pub struct CallbackError {
    pub error: BoxError,
    pub context: CommandContext,
    /// What the callback was called for, e.g. `command callback`
    pub action: &'static str,
}

impl CallbackError {
    pub fn new(error: BoxError, context: &CommandContext, action: &'static str) -> Self {
        Self { error, context: context.clone(), action }
    }
}

impl fmt::Display for CallbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for CallbackError {}

/// Why a command cannot be executed
#[derive(Debug)]
pub enum ExecuteError {
    /// The command is wrong
    Command(CommandError),
    /// A callback function of a command node failed
    Callback(CallbackError),
}

impl ExecuteError {
    pub fn command_error(&self) -> Option<&CommandError> {
        match self {
            Self::Command(error) => Some(error),
            Self::Callback(_) => None,
        }
    }
}

impl fmt::Display for ExecuteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(error) => write!(f, "{error}"),
            Self::Callback(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ExecuteError {}

impl From<CommandError> for ExecuteError {
    fn from(error: CommandError) -> Self {
        Self::Command(error)
    }
}

impl From<CallbackError> for ExecuteError {
    fn from(error: CallbackError) -> Self {
        Self::Callback(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommandSuggestion {
    command_read: String,
    suggest_segment: String,
}

impl CommandSuggestion {
    pub fn new(command_read: impl Into<String>, suggest_segment: impl Into<String>) -> Self {
        Self { command_read: command_read.into(), suggest_segment: suggest_segment.into() }
    }

    /// The complete command, with the suggestion applied
    pub fn command(&self) -> String {
        format!("{}{}", self.command_read, self.suggest_segment)
    }

    pub fn existed_input(&self) -> &str {
        &self.command_read
    }

    pub fn suggest_input(&self) -> &str {
        &self.suggest_segment
    }
}

impl fmt::Display for CommandSuggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.command_read, self.suggest_segment)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandSuggestions {
    pub suggestions: Vec<CommandSuggestion>,
    /// What can be input at the cursor, for the argument nodes:
    ///
    /// ```text
    /// !!MCDR plg load <file_name>
    ///                 ^
    ///               cursor
    /// ```
    ///
    /// `<file_name>` is the complete hint
    pub complete_hint: Option<String>,
}

impl CommandSuggestions {
    pub fn extend(&mut self, other: CommandSuggestions) {
        self.suggestions.extend(other.suggestions);
        if self.complete_hint.is_none() {
            self.complete_hint = other.complete_hint;
        }
    }

    pub fn len(&self) -> usize {
        self.suggestions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.suggestions.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, CommandSuggestion> {
        self.suggestions.iter()
    }
}

impl From<Vec<CommandSuggestion>> for CommandSuggestions {
    fn from(suggestions: Vec<CommandSuggestion>) -> Self {
        Self { suggestions, complete_hint: None }
    }
}

/// A [`CommandContext`] stores the information of the command parsing process.
///
/// The most common use case is storing the parsed result from argument nodes:
/// the name of the argument node and the parsed result are stored as a key-value pair,
/// so `context["arg_name"]` or [`CommandContext::get`] gives these argument values
#[derive(Clone)]
pub struct CommandContext {
    source: Arc<dyn CommandSource>,
    command: Arc<str>,
    pub(super) cursor: usize,
    pub(super) node_path: Vec<Node>,
    pub(super) values: IndexMap<String, ArgValue>,
}

impl CommandContext {
    pub fn new(source: Arc<dyn CommandSource>, command: &str) -> Self {
        Self { source, command: command.into(), cursor: 0, node_path: Vec::new(), values: IndexMap::new() }
    }

    /// The command source that triggered the current command parsing
    pub fn source(&self) -> &dyn CommandSource {
        &*self.source
    }

    /// Another handle of the command source, to keep
    pub fn source_arc(&self) -> Arc<dyn CommandSource> {
        self.source.clone()
    }

    /// The complete command string being parsing
    pub fn command(&self) -> &str {
        &self.command
    }

    /// The already-parsed command
    pub fn command_read(&self) -> &str {
        &self.command[..self.cursor]
    }

    /// The to-be-parsed command, i.e. the remaining command
    pub fn command_remaining(&self) -> &str {
        &self.command[self.cursor..]
    }

    /// The index of the complete command str in chars, the cursor of the command parsing process
    pub fn cursor(&self) -> usize {
        self.command_read().chars().count()
    }

    /// The path from the root node of the command tree to the current command node
    pub fn node_path(&self) -> &[Node] {
        &self.node_path
    }

    pub fn get(&self, key: &str) -> Option<&ArgValue> {
        self.values.get(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<ArgValue>) -> Option<ArgValue> {
        self.values.insert(key.into(), value.into())
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &ArgValue)> {
        self.values.iter().map(|(key, value)| (key.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }

    pub fn get_int(&self, key: &str) -> Option<i64> {
        self.get(key)?.as_int()
    }

    pub fn get_float(&self, key: &str) -> Option<f64> {
        self.get(key)?.as_float()
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key)?.as_bool()
    }
}

impl Index<&str> for CommandContext {
    type Output = ArgValue;

    /// Panics if there is no such value in the context, like the `KeyError` of upstream
    fn index(&self, key: &str) -> &ArgValue {
        self.get(key).unwrap_or_else(|| panic!("KeyError: {key:?} is not in the command context"))
    }
}

impl fmt::Debug for CommandContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.values.iter()).finish()
    }
}
