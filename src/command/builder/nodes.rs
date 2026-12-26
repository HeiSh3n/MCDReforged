//! The command nodes. Port of `mcdreforged/command/builder/nodes/` (`basic.py`, `arguments.py` and `special.py`).
//!
//! A command tree is built from node handles. A handle is cheap to clone, and all of its clones are the same node:
//!
//! ```
//! use mcdreforged::command::builder::nodes::*;
//! let root = Literal::new("!!email")
//!     .then(Literal::new("list").runs(|source, _context| source.reply("no emails")))
//!     .then(Literal::new("remove").then(Integer::new("email_id").at_min(0).runs(|_source, context| {
//!         let _email_id = context["email_id"].as_int();
//!     })))
//!     .then(Literal::new("send").then(Text::new("player").then(GreedyText::new("message"))));
//! assert_eq!(root.get_children().len(), 3);
//! ```

use std::fmt;
use std::sync::{Arc, RwLock};

use indexmap::IndexMap;

use super::command_builder_utils::{self as utils, DIVIDER};
use super::common::{
    ArgValue, CallbackError, CommandContext, CommandExecution, CommandExecutions, CommandSuggestion, CommandSuggestions,
    ExecuteError, NumberValue, ParseResult,
};
use super::exception::{CommandError, CommandErrorKind, IllegalNodeOperation};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::MessageText;
use crate::utils::pyformat::repr_str;
use crate::utils::tree_printer;

// ------------------------------------------------
//                    Callbacks
// ------------------------------------------------

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub type CallbackResult<T> = Result<T, BoxError>;
/// A callback function of a command node. It gets the command source and the command context
pub type Callback<T> = Arc<dyn Fn(&dyn CommandSource, &CommandContext) -> CallbackResult<T> + Send + Sync>;
pub type RunsCallback = Callback<()>;
pub type RequiresCallback = Callback<bool>;
pub type PreconditionCallback = Callback<bool>;
pub type FailMsgCallback = Callback<MessageText>;
pub type SuggestsCallback = Callback<Vec<String>>;
pub type ErrorHandlerCallback =
    Arc<dyn Fn(&dyn CommandSource, &CommandError, &CommandContext) -> CallbackResult<()> + Send + Sync>;

/// What a callback function can return: the value itself, or a `Result` of it if the callback might fail
pub trait IntoCallbackResult<T> {
    fn into_callback_result(self) -> CallbackResult<T>;
}

impl<T> IntoCallbackResult<T> for T {
    fn into_callback_result(self) -> CallbackResult<T> {
        Ok(self)
    }
}

impl<T, E: Into<BoxError>> IntoCallbackResult<T> for Result<T, E> {
    fn into_callback_result(self) -> CallbackResult<T> {
        self.map_err(Into::into)
    }
}

/// Turn a function into a callback of a command node
pub fn callback<T, R: IntoCallbackResult<T>>(
    func: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
) -> Callback<T> {
    Arc::new(move |source, context| func(source, context).into_callback_result())
}

/// Turn a function into an error handler of a command node
pub fn error_handler<R: IntoCallbackResult<()>>(
    func: impl Fn(&dyn CommandSource, &CommandError, &CommandContext) -> R + Send + Sync + 'static,
) -> ErrorHandlerCallback {
    Arc::new(move |source, error, context| func(source, error, context).into_callback_result())
}

fn wrap<T>(result: CallbackResult<T>, context: &CommandContext, action: &'static str) -> Result<T, ExecuteError> {
    result.map_err(|e| ExecuteError::Callback(CallbackError::new(e, context, action)))
}

#[derive(Clone)]
struct ErrorHandler {
    callback: ErrorHandlerCallback,
    handled: bool,
}

#[derive(Clone)]
struct Requirement {
    requirement: RequiresCallback,
    failure_message_getter: Option<FailMsgCallback>,
}

type ErrorHandlers = Vec<(CommandErrorKind, ErrorHandler)>;

// ------------------------------------------------
//                      Node
// ------------------------------------------------

/// An argument type of your own. Port of a custom subclass of `ArgumentNode`
pub trait CustomArgument: Send + Sync {
    /// The name of the argument type, e.g. `Integer`
    fn type_name(&self) -> String;

    /// Try to parse the text and get an argument. The text does not start with the divider character.
    ///
    /// The error should be made with [`CommandError::syntax`] or [`CommandError::syntax_with_message`]
    fn parse(&self, text: &str) -> Result<ParseResult, CommandError>;
}

/// What kind of value an argument node reads
#[derive(Clone)]
pub enum ArgumentType {
    Number,
    Integer,
    Float,
    Text,
    QuotableText,
    GreedyText,
    Boolean,
    Enumeration { enum_name: String, variants: Vec<(String, ArgValue)> },
    Custom(Arc<dyn CustomArgument>),
}

impl ArgumentType {
    fn type_name(&self) -> String {
        match self {
            Self::Number => "Number".into(),
            Self::Integer => "Integer".into(),
            Self::Float => "Float".into(),
            Self::Text => "Text".into(),
            Self::QuotableText => "QuotableText".into(),
            Self::GreedyText => "GreedyText".into(),
            Self::Boolean => "Boolean".into(),
            Self::Enumeration { .. } => "Enumeration".into(),
            Self::Custom(custom) => custom.type_name(),
        }
    }
}

enum NodeKind {
    Literal { literals: Vec<String>, counter_key: Option<String> },
    Argument { name: String, arg_type: ArgumentType },
}

#[derive(Clone, Default)]
struct NodeState {
    /// mapping from literal text to related Literal nodes
    children_literal: IndexMap<String, Vec<Node>>,
    children: Vec<Node>,
    callback: Option<RunsCallback>,
    error_handlers: ErrorHandlers,
    child_error_handlers: ErrorHandlers,
    preconditions: Vec<PreconditionCallback>,
    requirements: Vec<Requirement>,
    redirect_node: Option<Node>,
    suggestion_getter: Option<SuggestsCallback>,

    // the settings of argument nodes
    accumulate: bool,
    metavar: Option<String>,
    min_value: Option<NumberValue>,
    max_value: Option<NumberValue>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    empty_allowed: bool,
}

impl NodeState {
    fn has_children(&self) -> bool {
        self.children.len() + self.children_literal.len() > 0
    }
}

struct NodeInner {
    kind: NodeKind,
    state: RwLock<NodeState>,
}

/// A node of a command tree: a literal node, or an argument node.
///
/// It is a handle: cloning it gives another handle of the same node. Two handles are equal if they are the same node
#[derive(Clone)]
pub struct Node(Arc<NodeInner>);

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Node {}

fn python_set_repr(items: &[String]) -> String {
    let mut items: Vec<String> = items.iter().map(|item| repr_str(item)).collect();
    items.sort();
    if items.is_empty() {
        "set()".to_string()
    } else {
        format!("{{{}}}", items.join(", "))
    }
}

fn boundary_text<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "/".to_string(), |value| value.to_string())
}

fn json_quote(text: &str) -> String {
    serde_json::to_string(text).expect("a str is always serializable")
}

impl Node {
    fn new(kind: NodeKind) -> Self {
        Self(Arc::new(NodeInner { kind, state: RwLock::default() }))
    }

    fn new_literal<'a>(literals: impl IntoIterator<Item = &'a str>, counter_key: Option<&str>) -> Result<Self, String> {
        let mut unique: Vec<String> = Vec::new();
        for literal in literals {
            if literal.contains(DIVIDER) {
                return Err(format!("DIVIDER character {DIVIDER:?} cannot be inside a literal"));
            }
            if !unique.iter().any(|existing| existing == literal) {
                unique.push(literal.to_string());
            }
        }
        Ok(Self::new(NodeKind::Literal { literals: unique, counter_key: counter_key.map(str::to_string) }))
    }

    pub(crate) fn new_argument(name: &str, arg_type: ArgumentType) -> Self {
        Self::new(NodeKind::Argument { name: name.to_string(), arg_type })
    }

    // ponytail: the node gets copied out of its lock on every visit, so a callback can touch the tree it runs in.
    // The copy is a few reference counted pointers; share the state behind an Arc if huge trees ever make it matter
    fn snapshot(&self) -> NodeState {
        self.0.state.read().unwrap().clone()
    }

    fn update(&self, func: impl FnOnce(&mut NodeState)) {
        func(&mut self.0.state.write().unwrap());
    }

    // --------------
    //   Properties
    // --------------

    /// The usage of the node in a command, e.g. `<name>` for an argument node
    pub fn usage(&self) -> String {
        self.get_usage(&self.snapshot())
    }

    /// The key of the counter of a counting literal node
    pub fn counter_key(&self) -> Option<&str> {
        match &self.0.kind {
            NodeKind::Literal { counter_key, .. } => counter_key.as_deref(),
            NodeKind::Argument { .. } => None,
        }
    }

    /// The settings of an argument node, for what builds nodes without the node types: the python side
    pub(crate) fn set_accumulate(&self, accumulate: bool) {
        self.update(|state| state.accumulate = accumulate);
    }

    pub(crate) fn set_metavar(&self, metavar: Option<String>) {
        self.update(|state| state.metavar = metavar);
    }

    pub(crate) fn set_value_range(&self, min_value: Option<NumberValue>, max_value: Option<NumberValue>) {
        self.update(|state| {
            state.min_value = min_value.or(state.min_value);
            state.max_value = max_value.or(state.max_value);
        });
    }

    pub(crate) fn set_length_range(&self, min_length: Option<usize>, max_length: Option<usize>) {
        self.update(|state| {
            state.min_length = min_length.or(state.min_length);
            state.max_length = max_length.or(state.max_length);
        });
    }

    pub(crate) fn set_empty_allowed(&self) {
        self.update(|state| state.empty_allowed = true);
    }

    pub(crate) fn value_range(&self) -> (Option<NumberValue>, Option<NumberValue>) {
        let state = self.0.state.read().unwrap();
        (state.min_value, state.max_value)
    }

    pub(crate) fn length_range(&self) -> (Option<usize>, Option<usize>) {
        let state = self.0.state.read().unwrap();
        (state.min_length, state.max_length)
    }

    pub(crate) fn is_empty_allowed(&self) -> bool {
        self.0.state.read().unwrap().empty_allowed
    }

    pub(crate) fn is_accumulate(&self) -> bool {
        self.0.state.read().unwrap().accumulate
    }

    pub(crate) fn has_metavar(&self) -> bool {
        self.0.state.read().unwrap().metavar.as_deref().is_some_and(|metavar| !metavar.is_empty())
    }

    /// A number that only this node has
    pub(crate) fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// If it is a literal node. Otherwise, it is an argument node
    pub fn is_literal(&self) -> bool {
        matches!(self.0.kind, NodeKind::Literal { .. })
    }

    /// The literals of a literal node. Nothing for an argument node
    pub fn literals(&self) -> &[String] {
        match &self.0.kind {
            NodeKind::Literal { literals, .. } => literals,
            NodeKind::Argument { .. } => &[],
        }
    }

    /// The name of an argument node, which is the key used in storing parsed value in context
    pub fn get_name(&self) -> Option<&str> {
        match &self.0.kind {
            NodeKind::Literal { .. } => None,
            NodeKind::Argument { name, .. } => Some(name),
        }
    }

    /// The name of the node type, e.g. `Literal` or `Integer`
    pub fn type_name(&self) -> String {
        match &self.0.kind {
            NodeKind::Literal { counter_key: None, .. } => "Literal".to_string(),
            NodeKind::Literal { counter_key: Some(_), .. } => "CountingLiteral".to_string(),
            NodeKind::Argument { arg_type, .. } => arg_type.type_name(),
        }
    }

    pub fn has_children(&self) -> bool {
        self.0.state.read().unwrap().has_children()
    }

    /// The children of the node: the literal nodes go first, then the argument nodes
    pub fn get_children(&self) -> Vec<Node> {
        let state = self.0.state.read().unwrap();
        let mut children: Vec<Node> = Vec::new();
        for child in state.children_literal.values().flatten().chain(&state.children) {
            if !children.contains(child) {
                children.push(child.clone());
            }
        }
        children
    }

    fn get_usage(&self, state: &NodeState) -> String {
        match &self.0.kind {
            NodeKind::Literal { literals, .. } => {
                let mut literals = literals.clone();
                literals.sort();
                literals.join("|")
            }
            NodeKind::Argument { name, .. } => {
                format!("<{}>", state.metavar.as_deref().filter(|metavar| !metavar.is_empty()).unwrap_or(name))
            }
        }
    }

    /// Print the command tree in a read-able format. Mostly used in debugging
    pub fn print_tree(&self, mut line_writer: impl FnMut(&str)) {
        tree_printer::print_tree(self, &|node: &Node| node.get_children(), &|node: &Node| node.to_string(), &mut line_writer);
    }

    // --------------
    //    Building
    // --------------

    /// Attach a child node to the children list. See [`NodeBuilder::then`]
    pub fn add_child(&self, child: Node) -> Result<(), IllegalNodeOperation> {
        let mut state = self.0.state.write().unwrap();
        if state.redirect_node.is_some() {
            return Err(IllegalNodeOperation("Redirected node is not allowed to add child nodes".into()));
        }
        match &child.0.kind {
            NodeKind::Literal { literals, .. } => {
                for literal in literals {
                    state.children_literal.entry(literal.clone()).or_default().push(child.clone());
                }
            }
            NodeKind::Argument { .. } => state.children.push(child),
        }
        Ok(())
    }

    /// See [`NodeBuilder::runs`]
    pub fn set_callback(&self, callback: RunsCallback) {
        self.update(|state| state.callback = Some(callback));
    }

    /// See [`NodeBuilder::requires`]
    pub fn add_requirement(&self, requirement: RequiresCallback, failure_message_getter: Option<FailMsgCallback>) {
        self.update(|state| state.requirements.push(Requirement { requirement, failure_message_getter }));
    }

    /// See [`NodeBuilder::precondition`]
    pub fn add_precondition(&self, precondition: PreconditionCallback) {
        self.update(|state| state.preconditions.push(precondition));
    }

    /// See [`NodeBuilder::redirects`]
    pub fn set_redirect(&self, redirect_node: Node) -> Result<(), IllegalNodeOperation> {
        let mut state = self.0.state.write().unwrap();
        if state.has_children() {
            return Err(IllegalNodeOperation("Node with children nodes is not allowed to be redirected".into()));
        }
        // ponytail: a node that redirects to one of its ancestors makes a reference cycle, which never gets freed.
        // Command trees are small and built once per plugin load; hold the target weakly if that ever adds up
        state.redirect_node = Some(redirect_node);
        Ok(())
    }

    /// See [`ArgumentNode::suggests`]. A literal node does not support it
    pub fn set_suggestion_getter(&self, suggestion: SuggestsCallback) -> Result<(), IllegalNodeOperation> {
        if self.is_literal() {
            return Err(IllegalNodeOperation("Literal node does not support suggests".into()));
        }
        self.update(|state| state.suggestion_getter = Some(suggestion));
        Ok(())
    }

    /// See [`NodeBuilder::on_error`] and [`NodeBuilder::on_child_error`]
    pub fn add_error_handler(
        &self,
        error_type: CommandErrorKind,
        handler: ErrorHandlerCallback,
        handled: bool,
        for_child_error: bool,
    ) {
        self.update(|state| {
            let handlers = if for_child_error { &mut state.child_error_handlers } else { &mut state.error_handlers };
            let handler = ErrorHandler { callback: handler, handled };
            match handlers.iter_mut().find(|(kind, _)| *kind == error_type) {
                Some(existing) => existing.1 = handler,
                None => handlers.push((error_type, handler)),
            }
        });
    }

    // --------------
    //    Parsing
    // --------------

    /// Try to parse the text and get an argument. The text is supposed to not be started with the divider character
    pub fn parse(&self, text: &str) -> Result<ParseResult, CommandError> {
        self.parse_with(text, &self.snapshot())
    }

    fn parse_with(&self, text: &str, state: &NodeState) -> Result<ParseResult, CommandError> {
        let check_in_range = |value: NumberValue, char_read: usize| {
            let too_small = state.min_value.is_some_and(|min_value| value < min_value);
            let too_large = state.max_value.is_some_and(|max_value| value > max_value);
            if too_small || too_large {
                return Err(CommandError::number_out_of_range(char_read, value, state.min_value, state.max_value));
            }
            Ok(ParseResult::new(value, char_read))
        };
        let check_length_in_range = |value: &str, char_read: usize| {
            let length = value.chars().count();
            if state.min_length.is_some_and(|min_length| length < min_length)
                || state.max_length.is_some_and(|max_length| length > max_length)
            {
                return Err(CommandError::text_length_out_of_range(char_read, length, state.min_length, state.max_length));
            }
            Ok(ParseResult::new(value, char_read))
        };
        let parse_text = || {
            let arg = utils::get_element(text);
            check_length_in_range(arg, arg.len())
        };

        let arg_type = match &self.0.kind {
            NodeKind::Literal { literals, .. } => {
                let arg = utils::get_element(text);
                return match literals.iter().any(|literal| literal == arg) {
                    true => Ok(ParseResult::new(ArgValue::None, arg.len())),
                    false => Err(CommandError::syntax(CommandErrorKind::LiteralNotMatch, arg.len())),
                };
            }
            NodeKind::Argument { arg_type, .. } => arg_type,
        };
        match arg_type {
            ArgumentType::Number => {
                let (value, read) = utils::get_int(text);
                let value = value.map(NumberValue::Int).or_else(|| utils::get_float(text).0.map(NumberValue::Float));
                match value {
                    Some(value) => check_in_range(value, read),
                    None => Err(CommandError::syntax(CommandErrorKind::InvalidNumber, read)),
                }
            }
            ArgumentType::Integer => match utils::get_int(text) {
                (Some(value), read) => check_in_range(NumberValue::Int(value), read),
                (None, read) => Err(CommandError::syntax(CommandErrorKind::InvalidInteger, read)),
            },
            ArgumentType::Float => match utils::get_float(text) {
                (Some(value), read) => check_in_range(NumberValue::Float(value), read),
                (None, read) => Err(CommandError::syntax(CommandErrorKind::InvalidFloat, read)),
            },
            ArgumentType::Text => parse_text(),
            ArgumentType::QuotableText => {
                const QUOTE_CHAR: char = '"';
                const ESCAPE_CHAR: char = '\\';
                if !text.starts_with(QUOTE_CHAR) {
                    return parse_text(); // regular text
                }
                let mut collected = String::new();
                let mut escaped = false;
                for (index, ch) in text.char_indices().skip(1) {
                    let read = index + ch.len_utf8();
                    if escaped {
                        if ch == ESCAPE_CHAR || ch == QUOTE_CHAR {
                            collected.push(ch);
                            escaped = false;
                        } else {
                            return Err(CommandError::syntax(CommandErrorKind::IllegalEscapesUsage, read));
                        }
                    } else if ch == ESCAPE_CHAR {
                        escaped = true;
                    } else if ch == QUOTE_CHAR {
                        if !state.empty_allowed && collected.is_empty() {
                            return Err(CommandError::syntax(CommandErrorKind::EmptyText, read));
                        }
                        return check_length_in_range(&collected, read);
                    } else {
                        collected.push(ch);
                    }
                }
                Err(CommandError::syntax(CommandErrorKind::UnclosedQuotedString, text.len()))
            }
            ArgumentType::GreedyText => check_length_in_range(text, text.len()),
            ArgumentType::Boolean => {
                let arg = utils::get_element(text);
                match arg.to_lowercase().as_str() {
                    "true" => Ok(ParseResult::new(true, arg.len())),
                    "false" => Ok(ParseResult::new(false, arg.len())),
                    _ => Err(CommandError::syntax(CommandErrorKind::InvalidBoolean, arg.len())),
                }
            }
            ArgumentType::Enumeration { variants, .. } => {
                let arg = utils::get_element(text);
                match variants.iter().find(|(name, _)| name == arg) {
                    Some((_, value)) => Ok(ParseResult::new(value.clone(), arg.len())),
                    None => Err(CommandError::syntax(CommandErrorKind::InvalidEnumeration, arg.len())),
                }
            }
            ArgumentType::Custom(custom) => custom.parse(text),
        }
    }

    /// Invoked when this node is visited, right after the node successfully parses a command segment.
    /// A node stores its provided value to the context here
    fn on_visited(&self, context: &mut CommandContext, state: &NodeState, parsed_result: &ParseResult) {
        match &self.0.kind {
            NodeKind::Literal { counter_key: None, .. } => {}
            NodeKind::Literal { counter_key: Some(counter_key), .. } => {
                let count = context.get_int(counter_key).unwrap_or(0);
                context.insert(counter_key.clone(), count + 1);
            }
            NodeKind::Argument { name, .. } if state.accumulate => match context.values.get_mut(name) {
                Some(ArgValue::List(values)) => values.push(parsed_result.value.clone()),
                _ => drop(context.insert(name.clone(), vec![parsed_result.value.clone()])),
            },
            NodeKind::Argument { name, .. } => drop(context.insert(name.clone(), parsed_result.value.clone())),
        }
    }

    /// Move the cursor of the context and store the parsed value. Returns what [`Self::leave`] needs to undo that
    fn visit(
        &self,
        context: &mut CommandContext,
        state: &NodeState,
        result: &ParseResult,
        new_cursor: usize,
    ) -> (usize, IndexMap<String, ArgValue>) {
        let previous = (context.cursor, context.values.clone());
        context.cursor = new_cursor;
        self.on_visited(context, state, result);
        previous
    }

    fn leave(context: &mut CommandContext, previous: (usize, IndexMap<String, ArgValue>)) {
        (context.cursor, context.values) = previous;
    }

    fn handle_error(
        &self,
        error: &CommandError,
        context: &CommandContext,
        error_handlers: &ErrorHandlers,
    ) -> Result<(), ExecuteError> {
        for (error_type, handler) in error_handlers {
            if error.is_a(*error_type) {
                wrap((handler.callback)(context.source(), error, context), context, "error handling")?;
                if handler.handled {
                    error.set_handled();
                }
            }
        }
        Ok(())
    }

    /// Let the error handlers of the node handle the error, and give the error to raise
    fn raise_error(&self, error: CommandError, context: &CommandContext, state: &NodeState) -> ExecuteError {
        match self.handle_error(&error, context, &state.error_handlers) {
            Ok(()) => ExecuteError::Command(error),
            Err(callback_error) => callback_error,
        }
    }

    /// Returns `None` if the requirement check passed; otherwise, the unsatisfied requirement
    fn check_requirements(&self, context: &CommandContext, state: &NodeState) -> Result<Option<Requirement>, ExecuteError> {
        for req in &state.requirements {
            if !wrap((req.requirement)(context.source(), context), context, "requirements check")? {
                return Ok(Some(req.clone()));
            }
        }
        Ok(None)
    }

    fn check_preconditions(&self, context: &CommandContext) -> Result<bool, ExecuteError> {
        let preconditions = self.0.state.read().unwrap().preconditions.clone();
        for precondition in preconditions {
            if !wrap(precondition(context.source(), context), context, "preconditions check")? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn get_suggestions(&self, context: &CommandContext, state: &NodeState) -> Result<Vec<String>, ExecuteError> {
        let from_getter = || match &state.suggestion_getter {
            Some(getter) => wrap(getter(context.source(), context), context, "suggestions getting"),
            None => Ok(Vec::new()),
        };
        match &self.0.kind {
            NodeKind::Literal { literals, .. } => Ok(literals.clone()),
            NodeKind::Argument { arg_type: ArgumentType::Boolean, .. } => Ok(vec!["true".to_string(), "false".to_string()]),
            NodeKind::Argument { arg_type: ArgumentType::Enumeration { variants, .. }, .. } => {
                Ok(variants.iter().map(|(name, _)| name.clone()).collect())
            }
            NodeKind::Argument { arg_type: ArgumentType::QuotableText, name } => {
                const QUOTE_CHAR: char = '"';
                // XXX: Too tricky. Need design a better implementation
                let self_value = match context.get(name) {
                    Some(ArgValue::List(values)) => values.last().and_then(ArgValue::as_str).unwrap_or(""),
                    Some(ArgValue::Str(value)) => value,
                    _ => context.command_remaining(),
                };
                let quote_all = self_value.starts_with(QUOTE_CHAR);
                // use quote characters to quote suggestions with DIVIDER
                // TODO: support not-prefix suggesting, for those QUOTE_CHAR required suggestion
                Ok(from_getter()?
                    .into_iter()
                    .map(|suggestion| if suggestion.contains(DIVIDER) { json_quote(&suggestion) } else { suggestion })
                    .map(
                        |suggestion| {
                            if quote_all && !suggestion.starts_with(QUOTE_CHAR) {
                                json_quote(&suggestion)
                            } else {
                                suggestion
                            }
                        },
                    )
                    .collect())
            }
            NodeKind::Argument { .. } => from_getter(),
        }
    }

    fn enter_child<T>(&self, context: &mut CommandContext, func: impl FnOnce(&Node, &mut CommandContext) -> T) -> T {
        context.node_path.push(self.clone());
        let result = func(self, context);
        context.node_path.pop();
        result
    }

    fn execute_command(&self, context: &mut CommandContext) -> Result<CommandExecutions, ExecuteError> {
        let state = self.snapshot();
        let parse_result = match self.parse_with(context.command_remaining(), &state) {
            Ok(parse_result) => parse_result,
            Err(mut error) => {
                let remaining = context.command_remaining();
                let failed_command =
                    format!("{}{}", context.command_read(), remaining.get(..error.char_read).unwrap_or(remaining));
                error.set_parsed_command(context.command_read());
                error.set_failed_command(failed_command);
                return Err(self.raise_error(error, context, &state));
            }
        };
        let next_remaining =
            utils::remove_divider_prefix(context.command_remaining().get(parse_result.char_read..).unwrap_or("")).to_string();
        let total_read = context.command().len() - next_remaining.len();

        let mut executions = CommandExecutions::new();
        let previous = self.visit(context, &state, &parse_result, total_read);
        let result = self.execute_visited(context, &state, &next_remaining, &mut executions);
        Self::leave(context, previous);
        result.map(|()| executions)
    }

    fn execute_visited(
        &self,
        context: &mut CommandContext,
        state: &NodeState,
        next_remaining: &str,
        executions: &mut CommandExecutions,
    ) -> Result<(), ExecuteError> {
        if let Some(req) = self.check_requirements(context, state)? {
            // requirement check failed
            let failure_message = match &req.failure_message_getter {
                Some(getter) => Some(wrap(getter(context.source(), context), context, "failure message getting")?),
                None => None,
            };
            let error = CommandError::requirement_not_met(context.command_read(), context.command_read(), failure_message);
            return Err(self.raise_error(error, context, state));
        }

        // Parsing finished
        if next_remaining.is_empty() {
            let callback =
                state.callback.clone().or_else(|| state.redirect_node.as_ref()?.0.state.read().unwrap().callback.clone());
            return match callback {
                Some(callback) => {
                    executions.push(CommandExecution::new(context.clone(), callback));
                    Ok(())
                }
                None => Err(self.raise_error(
                    CommandError::unknown_command(context.command_read(), context.command_read()),
                    context,
                    state,
                )),
            };
        }

        // Un-parsed command string remains
        // Redirecting
        let redirected_state = state.redirect_node.as_ref().map(Node::snapshot);
        let node_state = redirected_state.as_ref().unwrap_or(state);

        // Pass the remaining command string to the children
        let argument_unknown = match Self::execute_children(node_state, context, next_remaining, executions) {
            Ok(argument_unknown) => argument_unknown,
            Err(error) => {
                if let ExecuteError::Command(command_error) = &error {
                    self.handle_error(command_error, context, &state.child_error_handlers)?;
                }
                return Err(error);
            }
        };
        if argument_unknown {
            let error = CommandError::unknown_argument(context.command_read(), context.command());
            return Err(self.raise_error(error, context, state));
        }
        Ok(())
    }

    /// Returns if no child accepts the remaining command
    fn execute_children(
        node_state: &NodeState,
        context: &mut CommandContext,
        next_remaining: &str,
        executions: &mut CommandExecutions,
    ) -> Result<bool, ExecuteError> {
        // No child at all
        if !node_state.has_children() {
            return Ok(true);
        }

        // Check literal children first
        let mut literal_error = None;
        for child_literal in node_state.children_literal.get(utils::get_element(next_remaining)).into_iter().flatten() {
            if !child_literal.check_preconditions(context)? {
                continue;
            }
            match child_literal.enter_child(context, Node::execute_command) {
                Ok(child_executions) => {
                    executions.extend(child_executions);
                    return Ok(false);
                }
                // it's ok for a direct literal node to fail
                // other literal might still have a chance to consume this command
                Err(ExecuteError::Command(error)) => literal_error = Some(error),
                Err(error) => return Err(error),
            }
        }

        // All literal children fails
        if let Some(literal_error) = literal_error {
            return Err(ExecuteError::Command(literal_error));
        }
        for child in &node_state.children {
            if !child.check_preconditions(context)? {
                continue;
            }
            match child.enter_child(context, Node::execute_command) {
                Ok(child_executions) => {
                    executions.extend(child_executions);
                    return Ok(false);
                }
                Err(ExecuteError::Command(error)) if error.is_a(CommandErrorKind::UnknownArgument) => continue,
                Err(error) => return Err(error),
            }
        }
        // No argument child
        Ok(true)
    }

    fn generate_suggestions(&self, context: &mut CommandContext) -> Result<CommandSuggestions, ExecuteError> {
        let state = self.snapshot();
        // [!!aa bb cc] dd
        // read         suggested
        let command_read_at_the_beginning = context.command_read().to_string();
        let self_suggestions = |context: &CommandContext| -> Result<CommandSuggestions, ExecuteError> {
            let suggestions = self.get_suggestions(context, &state)?;
            Ok(suggestions
                .into_iter()
                .map(|s| CommandSuggestion::new(command_read_at_the_beginning.as_str(), s))
                .collect::<Vec<_>>()
                .into())
        };

        if context.command_remaining().is_empty() {
            return self_suggestions(context);
        }
        let Ok(result) = self.parse_with(context.command_remaining(), &state) else {
            return self_suggestions(context);
        };
        let success_read = context.command().len() - context.command_remaining().len() + result.char_read;
        let next_remaining =
            utils::remove_divider_prefix(context.command_remaining().get(result.char_read..).unwrap_or("")).to_string();
        let total_read = context.command().len() - next_remaining.len();

        let previous = self.visit(context, &state, &result, total_read);
        let suggestions = (|| {
            if self.check_requirements(context, &state)?.is_some() {
                return Ok(CommandSuggestions::default());
            }
            // Parsing finished
            // total_read == success_read means DIVIDER does not exist at the end of the input string
            // in that case, ends at this current node
            if next_remaining.is_empty() && success_read == total_read {
                return self_suggestions(context);
            }
            let redirected_state = state.redirect_node.as_ref().map(Node::snapshot);
            Self::suggest_children(redirected_state.as_ref().unwrap_or(&state), context, &next_remaining)
        })();
        Self::leave(context, previous);
        suggestions
    }

    fn suggest_children(
        node_state: &NodeState,
        context: &mut CommandContext,
        next_remaining: &str,
    ) -> Result<CommandSuggestions, ExecuteError> {
        let mut suggestions = CommandSuggestions::default();
        let mut suggest = |child: &Node, context: &mut CommandContext| -> Result<bool, ExecuteError> {
            if !child.check_preconditions(context)? {
                return Ok(false);
            }
            suggestions.extend(child.enter_child(context, Node::generate_suggestions)?);
            Ok(true)
        };

        // Check literal children first
        let children_literal =
            node_state.children_literal.get(utils::get_element(next_remaining)).map(Vec::as_slice).unwrap_or_default();
        for child_literal in children_literal {
            suggest(child_literal, context)?;
        }
        if children_literal.is_empty() {
            for child_literal in node_state.children_literal.values().flatten() {
                suggest(child_literal, context)?;
            }
            let mut usages = Vec::new();
            for child in &node_state.children {
                if suggest(child, context)? && next_remaining.is_empty() {
                    usages.push(child.get_usage(&child.snapshot()));
                }
            }
            if next_remaining.is_empty() && !usages.is_empty() {
                suggestions.complete_hint = Some(usages.join("|"));
            }
        }
        Ok(suggestions)
    }

    // --------------
    //     Entry
    // --------------

    /// Parse the command, and get the command callbacks to run.
    /// Only a literal node can start a command execution
    pub fn entry_execute(&self, source: Arc<dyn CommandSource>, command: &str) -> Result<CommandExecutions, ExecuteError> {
        let mut context = CommandContext::new(source, command);
        match self.enter_child(&mut context, Node::execute_command) {
            // the root literal node fails to parse the first element
            Err(ExecuteError::Command(error)) if error.kind() == CommandErrorKind::LiteralNotMatch => Err(ExecuteError::Command(
                CommandError::unknown_root_argument(error.get_parsed_command(), error.get_failed_command()),
            )),
            result => result,
        }
    }

    /// Get the command suggestions of the given command. There is none if the command cannot be parsed
    pub fn entry_generate_suggestions(
        &self,
        source: Arc<dyn CommandSource>,
        command: &str,
    ) -> Result<CommandSuggestions, CallbackError> {
        let mut context = CommandContext::new(source, command);
        match self.enter_child(&mut context, Node::generate_suggestions) {
            Ok(suggestions) => Ok(suggestions),
            Err(ExecuteError::Callback(error)) => Err(error),
            Err(ExecuteError::Command(error)) => unreachable!("suggesting raises no command error: {error}"),
        }
    }
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.0.state.read().unwrap();
        match &self.0.kind {
            NodeKind::Literal { literals, counter_key } => {
                let literal = if literals.len() == 1 { repr_str(&literals[0]) } else { python_set_repr(literals) };
                match counter_key {
                    Some(counter_key) => write!(f, "CountingLiteral {literal} <{counter_key}>"),
                    None => write!(f, "Literal {literal}"),
                }
            }
            NodeKind::Argument { name, arg_type } => {
                write!(f, "{} <{name}>", arg_type.type_name())?;
                if state.min_value.is_some() || state.max_value.is_some() {
                    write!(f, " within [{}, {}]", boundary_text(state.min_value), boundary_text(state.max_value))?;
                }
                if state.min_length.is_some() || state.max_length.is_some() {
                    write!(f, " in length [{}, {}]", boundary_text(state.min_length), boundary_text(state.max_length))?;
                }
                if let ArgumentType::Enumeration { enum_name, .. } = arg_type {
                    write!(f, " ({enum_name})")?;
                }
                Ok(())
            }
        }
    }
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{self}>")
    }
}

// ------------------------------------------------
//                    Builders
// ------------------------------------------------

fn unwrap_operation<T>(result: Result<T, IllegalNodeOperation>) -> T {
    result.unwrap_or_else(|error| panic!("{error}"))
}

/// The methods for building up the command tree. Every type of node has them
pub trait NodeBuilder: Sized + Clone + Into<Node> {
    /// The node that this builder builds
    fn node(&self) -> &Node;

    /// Attach a child node to its children list, and then return itself.
    /// It's used for building the command tree structure
    ///
    /// Panics if this node is redirected, see [`Self::try_then`]
    fn then(self, node: impl Into<Node>) -> Self {
        unwrap_operation(self.try_then(node))
    }

    /// Like [`Self::then`]. It is an error if this node is redirected, since a redirected node is not allowed to add child nodes
    fn try_then(self, node: impl Into<Node>) -> Result<Self, IllegalNodeOperation> {
        self.node().add_child(node.into())?;
        Ok(self)
    }

    /// Set the callback function of this node. When the command parsing finished at this node, the callback function will be executed.
    ///
    /// The callback function gets the command source and the command context.
    /// It returns nothing, or a `Result` if it might fail
    fn runs<R: IntoCallbackResult<()>>(
        self,
        func: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> Self {
        self.node().set_callback(callback(func));
        self
    }

    /// Set the requirement tester callback of the node. When entering this node, MCDR will invoke the requirement tester
    /// to see if the current command source and context meet the specified condition.
    ///
    /// If the tester callback return true, nothing will happen, MCDR will continue parsing the rest of the command.
    /// If the tester callback return false, a `RequirementNotMet` error will be risen
    ///
    /// Multiple calls result in an "and" combination of all given requirements
    fn requires<R: IntoCallbackResult<bool>>(
        self,
        requirement: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> Self {
        self.node().add_requirement(callback(requirement), None);
        self
    }

    /// Like [`Self::requires`], with a function that gives the message of the `RequirementNotMet` error
    fn requires_with<R, M, MR>(
        self,
        requirement: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
        failure_message_getter: impl Fn(&dyn CommandSource, &CommandContext) -> MR + Send + Sync + 'static,
    ) -> Self
    where
        R: IntoCallbackResult<bool>,
        M: Into<MessageText>,
        MR: IntoCallbackResult<M>,
    {
        let failure_message_getter: FailMsgCallback =
            Arc::new(move |source, context| failure_message_getter(source, context).into_callback_result().map(Into::into));
        self.node().add_requirement(callback(requirement), Some(failure_message_getter));
        self
    }

    /// Set the precondition callback for this node. Before attempting to enter this node, MCDR will invoke the precondition callback
    /// to see if the current command source and context meet the specified condition.
    ///
    /// If the precondition callback returns true, the node will remain accessible, and MCDR will continue entering the node.
    /// If the precondition callback returns false, the node will be filtered out and treated as if it does not exist
    fn precondition<R: IntoCallbackResult<bool>>(
        self,
        precondition: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> Self {
        self.node().add_precondition(callback(precondition));
        self
    }

    /// Redirect all further child nodes command parsing to another given node.
    ///
    /// Redirected stuffs: children node traversal, and the command callback if current node doesn't have a callback.
    /// Unredirected stuffs: command parsing, requirement testing, precondition testing and suggestion fetching
    ///
    /// Pay attention to the difference between [`Self::redirects`] and [`Self::then`]:
    /// `redirects` is to redirect the child nodes, and `then` is to add a child node
    ///
    /// Panics if this node has children, see [`Self::try_redirects`]
    fn redirects(self, redirect_node: impl Into<Node>) -> Self {
        unwrap_operation(self.try_redirects(redirect_node))
    }

    /// Like [`Self::redirects`]. It is an error if this node has children, since such a node is not allowed to be redirected
    fn try_redirects(self, redirect_node: impl Into<Node>) -> Result<Self, IllegalNodeOperation> {
        self.node().set_redirect(redirect_node.into())?;
        Ok(self)
    }

    /// When a command error of the given type occurs, the node will invoke the given handler to handle with the error.
    /// A type matches its subtypes too, e.g. `CommandErrorKind::CommandError` is for all command errors.
    ///
    /// If `handled` is true, [`CommandError::set_handled`] is called automatically when invoking the handler callback
    fn on_error<R: IntoCallbackResult<()>>(
        self,
        error_type: CommandErrorKind,
        handler: impl Fn(&dyn CommandSource, &CommandError, &CommandContext) -> R + Send + Sync + 'static,
        handled: bool,
    ) -> Self {
        self.node().add_error_handler(error_type, error_handler(handler), handled, false);
        self
    }

    /// Similar to [`Self::on_error`], but it gets triggered only when the node receives a command error
    /// from one of the node's direct or indirect child
    fn on_child_error<R: IntoCallbackResult<()>>(
        self,
        error_type: CommandErrorKind,
        handler: impl Fn(&dyn CommandSource, &CommandError, &CommandContext) -> R + Send + Sync + 'static,
        handled: bool,
    ) -> Self {
        self.node().add_error_handler(error_type, error_handler(handler), handled, true);
        self
    }
}

impl NodeBuilder for Node {
    fn node(&self) -> &Node {
        self
    }
}

/// The methods of the nodes which store parsed values.
/// The name of such a node is the key used in storing parsed value in context
pub trait ArgumentNode: NodeBuilder {
    /// Store the parsed values in a list in the command context. Re-visiting of this node appends new value to the end of the list
    fn accumulate(self) -> Self {
        self.node().update(|state| state.accumulate = true);
        self
    }

    /// Override the name displayed of the command suggestion usage placeholder, which is the name of the node by default
    fn metavar(self, metavar: &str) -> Self {
        self.node().update(|state| state.metavar = Some(metavar.to_string()));
        self
    }

    /// Set the provider for command suggestions of this node:
    /// a function that returns the current command suggestions
    fn suggests<R: IntoCallbackResult<Vec<String>>>(
        self,
        suggestion: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> Self {
        unwrap_operation(self.node().set_suggestion_getter(callback(suggestion)));
        self
    }
}

/// The methods of the number related argument nodes: [`Number`], [`Integer`] and [`Float`].
///
/// The range of the parsed number value can be restricted. If the parsed number is out of range,
/// a `NumberOutOfRange` error will be risen. By default, there's no range restriction
pub trait NumberNode: ArgumentNode {
    /// Set the lower boundary of the value range restriction. The boundary is inclusive
    fn at_min(self, min_value: impl Into<NumberValue>) -> Self {
        self.node().update(|state| state.min_value = Some(min_value.into()));
        self
    }

    /// Set the higher boundary of the value range restriction. The boundary is inclusive
    fn at_max(self, max_value: impl Into<NumberValue>) -> Self {
        self.node().update(|state| state.max_value = Some(max_value.into()));
        self
    }

    /// Set the lower and the higher boundary of the value range restriction at the same time
    fn in_range(self, min_value: impl Into<NumberValue>, max_value: impl Into<NumberValue>) -> Self {
        self.at_min(min_value).at_max(max_value)
    }
}

/// The methods of the text related argument nodes: [`Text`], [`QuotableText`] and [`GreedyText`].
///
/// The length range of the parsed text can be restricted. If the length of the parsed text is out of range,
/// a `TextLengthOutOfRange` error will be risen. By default, there's no length range restriction
pub trait TextNode: ArgumentNode {
    /// Set the lower boundary of the length range restriction. The boundary is inclusive
    fn at_min_length(self, min_length: usize) -> Self {
        self.node().update(|state| state.min_length = Some(min_length));
        self
    }

    /// Set the higher boundary of the length range restriction. The boundary is inclusive
    fn at_max_length(self, max_length: usize) -> Self {
        self.node().update(|state| state.max_length = Some(max_length));
        self
    }

    /// Set the lower and the higher boundary of the length range restriction at the same time
    fn in_length_range(self, min_length: usize, max_length: usize) -> Self {
        self.at_min_length(min_length).at_max_length(max_length)
    }
}

macro_rules! node_wrapper {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(Node);

        impl NodeBuilder for $name {
            fn node(&self) -> &Node {
                &self.0
            }
        }

        impl From<$name> for Node {
            fn from(node: $name) -> Node {
                node.0
            }
        }

        impl std::ops::Deref for $name {
            type Target = Node;

            fn deref(&self) -> &Node {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.0, f)
            }
        }
    };
}

macro_rules! argument_node {
    ($(#[$meta:meta])* $name:ident $(: $extra:ident)?) => {
        node_wrapper!($(#[$meta])* $name);

        impl ArgumentNode for $name {}
        $(impl $extra for $name {})?

        impl $name {
            /// Create the argument node. The name should be unique within the command tree path
            pub fn new(name: &str) -> Self {
                Self(Node::new_argument(name, ArgumentType::$name))
            }
        }
    };
}

node_wrapper!(
    /// Literal node is a special node. It doesn't output any value. It's more like a command branch carrier
    ///
    /// A literal node accepts the parsing command only when the next element of the parsing command
    /// exactly matches the literal of the node
    ///
    /// Literal node is the only node that can start a command execution
    Literal
);

impl Literal {
    /// The literal node that the node is. It is for the nodes that are built outside of the builders of rust
    pub(crate) fn from_node(node: Node) -> Self {
        Self(node)
    }

    /// Panics if the divider character is inside the literal, see [`Self::try_of`]
    pub fn new(literal: &str) -> Self {
        Self::of([literal])
    }

    /// A literal node that accepts any of the given literals
    pub fn of<'a>(literals: impl IntoIterator<Item = &'a str>) -> Self {
        Self::try_of(literals).unwrap_or_else(|error| panic!("{error}"))
    }

    /// It is an error if the divider character is inside a literal
    pub fn try_of<'a>(literals: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        Node::new_literal(literals, None).map(Self)
    }
}

node_wrapper!(
    /// A special literal node with an extra ability: store how many times it got visited
    /// during the command parsing in the command context
    CountingLiteral
);

impl CountingLiteral {
    pub fn new(literal: &str, counter_key: &str) -> Self {
        Self::of([literal], counter_key)
    }

    pub fn of<'a>(literals: impl IntoIterator<Item = &'a str>, counter_key: &str) -> Self {
        Self::try_of(literals, counter_key).unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn try_of<'a>(literals: impl IntoIterator<Item = &'a str>, counter_key: &str) -> Result<Self, String> {
        Node::new_literal(literals, Some(counter_key)).map(Self)
    }
}

argument_node!(
    /// An integer, or a float. If the next element is not a number, an `InvalidNumber` error will be risen
    Number: NumberNode
);
argument_node!(
    /// An integer. If the next element is not an integer, an `InvalidInteger` error will be risen
    Integer: NumberNode
);
argument_node!(
    /// A float. If the next element is not a float, an `InvalidFloat` error will be risen
    Float: NumberNode
);
argument_node!(
    /// A text argument with no space character.
    /// It will keep reading chars continuously until it meets a space character
    Text: TextNode
);
argument_node!(
    /// A text argument with support for inputting space characters
    ///
    /// It works just like a [`Text`] argument node, but it gives user a way
    /// to input text with space character: Use two double quotes to enclose the text content
    ///
    /// If you use two double quotes to enclose the text content, You can use escape character `\`
    /// to escape double quotes `"` and escape character `\` itself
    ///
    /// For example, here are some texts that are accepted by [`QuotableText`]:
    ///
    /// * `Something`
    /// * `"Something with space characters"`
    /// * `"or escapes \\ like \" this"`
    QuotableText: TextNode
);
argument_node!(
    /// A text argument that consumes all remaining input
    ///
    /// It's not a smart decision to append any child nodes to a [`GreedyText`],
    /// since the child nodes can never get any remaining command
    GreedyText: TextNode
);
argument_node!(
    /// A simple boolean argument, only accepts `true` and `false`, and store them as the corresponding bool value. Case is ignored
    ///
    /// Raises `InvalidBoolean` if the input is not accepted
    Boolean
);

impl QuotableText {
    /// Accept an empty quoted text, i.e. `""`
    pub fn allow_empty(self) -> Self {
        self.0.update(|state| state.empty_allowed = true);
        self
    }
}

node_wrapper!(
    /// A node for reading one of the named values of an enumeration
    ///
    /// Raises `InvalidEnumeration` if the input argument is not a valid name of the enumeration
    Enumeration
);

impl ArgumentNode for Enumeration {}

impl Enumeration {
    /// `enum_name` is the name of the enumeration, and `variants` are its values with their names
    pub fn new<S: Into<String>>(name: &str, enum_name: &str, variants: impl IntoIterator<Item = (S, ArgValue)>) -> Self {
        let variants = variants.into_iter().map(|(name, value)| (name.into(), value)).collect();
        Self(Node::new_argument(name, ArgumentType::Enumeration { enum_name: enum_name.to_string(), variants }))
    }
}

node_wrapper!(
    /// An argument node of an argument type of your own
    CustomArgumentNode
);

impl ArgumentNode for CustomArgumentNode {}

impl CustomArgumentNode {
    pub fn new(name: &str, argument: Arc<dyn CustomArgument>) -> Self {
        Self(Node::new_argument(name, ArgumentType::Custom(argument)))
    }
}
