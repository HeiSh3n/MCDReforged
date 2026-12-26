//! Port of `mcdreforged/command/builder/tools.py`.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;

use super::common::CommandContext;
use super::exception::{CommandError, CommandErrorKind};
use super::nodes::{callback, error_handler, FailMsgCallback, IntoCallbackResult, Literal, Node, RunsCallback};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::MessageText;

/// A common callback function factory for command node requirement testing
///
/// ```
/// use mcdreforged::command::builder::nodes::*;
/// use mcdreforged::command::builder::tools::Requirements;
/// let node = Literal::new("!!stop").requires(Requirements::has_permission(1));
/// ```
pub struct Requirements;

impl Requirements {
    /// Check if the command source has the given permission level
    pub fn has_permission(level: i32) -> impl Fn(&dyn CommandSource, &CommandContext) -> bool + Send + Sync + Clone + 'static {
        move |source, _context| source.has_permission(level)
    }

    /// Check if the command source indicates a player
    pub fn is_player() -> impl Fn(&dyn CommandSource, &CommandContext) -> bool + Send + Sync + Clone + 'static {
        |source, _context| source.is_player()
    }

    /// Check if the command source indicates the console
    pub fn is_console() -> impl Fn(&dyn CommandSource, &CommandContext) -> bool + Send + Sync + Clone + 'static {
        |source, _context| source.is_console()
    }

    /// Check if the given argument has been assigned in current command context
    pub fn argument_exists(
        arg_name: &str,
    ) -> impl Fn(&dyn CommandSource, &CommandContext) -> bool + Send + Sync + Clone + 'static {
        let arg_name = arg_name.to_string();
        move |_source, context| context.contains_key(&arg_name)
    }
}

type NodeFactory = Box<dyn Fn(&str) -> Node + Send + Sync>;
type NodeProcessor = Box<dyn Fn(&Node) + Send + Sync>;

struct NodeDefinitionInner {
    node_factory: NodeFactory,
    node_processors: Mutex<Vec<NodeProcessor>>,
}

/// A node definition holding extra customization information.
/// It is a handle of the definition inside the [`SimpleCommandBuilder`] that it comes from
#[derive(Clone)]
pub struct NodeDefinition(Arc<NodeDefinitionInner>);

impl NodeDefinition {
    fn new<N: Into<Node>>(node_factory: impl Fn(&str) -> N + Send + Sync + 'static) -> Self {
        let node_factory: NodeFactory = Box::new(move |node_name| node_factory(node_name).into());
        Self(Arc::new(NodeDefinitionInner { node_factory, node_processors: Mutex::default() }))
    }

    fn create_node(&self, node_name: &str) -> Node {
        let node = (self.0.node_factory)(node_name);
        for processor in self.0.node_processors.lock().unwrap().iter() {
            processor(&node);
        }
        node
    }

    /// Add a post-process function to the current node definition.
    ///
    /// During [`SimpleCommandBuilder::build`], after a node is constructed,
    /// all the post-process functions will be applied to the node
    pub fn post_process(&self, post_processor: impl Fn(&Node) + Send + Sync + 'static) -> &Self {
        self.0.node_processors.lock().unwrap().push(Box::new(post_processor));
        self
    }

    /// See [`NodeBuilder::requires`](super::nodes::NodeBuilder::requires)
    pub fn requires<R: IntoCallbackResult<bool>>(
        &self,
        requirement: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> &Self {
        let requirement = callback(requirement);
        self.post_process(move |node| node.add_requirement(requirement.clone(), None))
    }

    /// See [`NodeBuilder::requires_with`](super::nodes::NodeBuilder::requires_with)
    pub fn requires_with<R, M, MR>(
        &self,
        requirement: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
        failure_message_getter: impl Fn(&dyn CommandSource, &CommandContext) -> MR + Send + Sync + 'static,
    ) -> &Self
    where
        R: IntoCallbackResult<bool>,
        M: Into<MessageText>,
        MR: IntoCallbackResult<M>,
    {
        let requirement = callback(requirement);
        let failure_message_getter: FailMsgCallback =
            Arc::new(move |source, context| failure_message_getter(source, context).into_callback_result().map(Into::into));
        self.post_process(move |node| node.add_requirement(requirement.clone(), Some(failure_message_getter.clone())))
    }

    /// See [`NodeBuilder::precondition`](super::nodes::NodeBuilder::precondition)
    pub fn precondition<R: IntoCallbackResult<bool>>(
        &self,
        precondition: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> &Self {
        // Upstream v2.16.3 adds the precondition as a requirement here (`node.requires(precondition)`), which is kept as it is
        self.requires(precondition)
    }

    /// See [`ArgumentNode::suggests`](super::nodes::ArgumentNode::suggests).
    /// Building panics if the definition is for a literal node, which does not support suggests
    pub fn suggests<R: IntoCallbackResult<Vec<String>>>(
        &self,
        suggestion: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> &Self {
        let suggestion = callback(suggestion);
        self.post_process(move |node| node.set_suggestion_getter(suggestion.clone()).unwrap_or_else(|error| panic!("{error}")))
    }

    /// See [`NodeBuilder::on_error`](super::nodes::NodeBuilder::on_error)
    pub fn on_error<R: IntoCallbackResult<()>>(
        &self,
        error_type: CommandErrorKind,
        handler: impl Fn(&dyn CommandSource, &CommandError, &CommandContext) -> R + Send + Sync + 'static,
        handled: bool,
    ) -> &Self {
        let handler = error_handler(handler);
        self.post_process(move |node| node.add_error_handler(error_type, handler.clone(), handled, false))
    }

    /// See [`NodeBuilder::on_child_error`](super::nodes::NodeBuilder::on_child_error)
    pub fn on_child_error<R: IntoCallbackResult<()>>(
        &self,
        error_type: CommandErrorKind,
        handler: impl Fn(&dyn CommandSource, &CommandError, &CommandContext) -> R + Send + Sync + 'static,
        handled: bool,
    ) -> &Self {
        let handler = error_handler(handler);
        self.post_process(move |node| node.add_error_handler(error_type, handler.clone(), handled, true))
    }
}

/// The error of a [`SimpleCommandBuilder`]. Port of `SimpleCommandBuilder.Error`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimpleCommandBuilderError(pub String);

impl fmt::Display for SimpleCommandBuilderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SimpleCommandBuilderError {}

fn is_arg(node_name: &str) -> bool {
    node_name.starts_with('<') && node_name.ends_with('>')
}

fn make_arg(arg_name: &str) -> String {
    format!("<{arg_name}>")
}

fn strip_arg(node_name: &str) -> &str {
    if is_arg(node_name) && node_name.len() >= 2 {
        &node_name[1..node_name.len() - 1]
    } else {
        node_name
    }
}

/// A tree-free command builder for easier command building. Declare & Define, that's all you need
///
/// ```
/// use mcdreforged::command::builder::nodes::*;
/// use mcdreforged::command::builder::tools::SimpleCommandBuilder;
/// let mut builder = SimpleCommandBuilder::new();
/// builder.command("!!email list", |_source, _context| {});
/// builder.command("!!email remove <email_id>", |_source, _context| {});
/// builder.arg("email_id", |name| Integer::new(name).at_min(0));
/// let nodes = builder.build().unwrap();
/// assert_eq!(nodes.len(), 1);
/// ```
#[derive(Default)]
pub struct SimpleCommandBuilder {
    commands: IndexMap<String, RunsCallback>,
    literals: HashMap<String, NodeDefinition>,
    arguments: HashMap<String, NodeDefinition>,
    build_cache: Option<Vec<Node>>,
}

impl SimpleCommandBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    fn locate_or_create_child(&self, parent: &Node, node_name: &str) -> Result<Node, SimpleCommandBuilderError> {
        let existing = parent.get_children().into_iter().find(|child| match child.get_name() {
            Some(name) => make_arg(name) == node_name,
            None => child.literals().iter().any(|literal| literal == node_name),
        });
        if let Some(child) = existing {
            return Ok(child);
        }

        let child = if is_arg(node_name) {
            let definition =
                self.arguments.get(node_name).ok_or_else(|| SimpleCommandBuilderError(format!("Undefined arg {node_name}")))?;
            definition.create_node(strip_arg(node_name))
        } else {
            match self.literals.get(node_name) {
                Some(definition) => definition.create_node(node_name),
                None => Literal::new(node_name).into(),
            }
        };
        parent.add_child(child.clone()).map_err(|error| SimpleCommandBuilderError(error.to_string()))?;
        Ok(child)
    }

    // --------------
    //   Interfaces
    // --------------

    /// Define a command and its callback
    ///
    /// A command path string is made up of several elements separated by spaces.
    /// These elements are the names of corresponding command node. They describe a path from the root node
    /// to the target node in the command tree
    ///
    /// If a node has a name surrounding with `"<"` and `">"`, it will be considered as an argument node, e.g. `"<my_arg>"`.
    /// Otherwise it will be considered as a literal node, e.g. `"my_literal"`
    ///
    /// You need to give definitions of argument nodes with the [`Self::arg`] method.
    /// You can also define your custom literal nodes with the [`Self::literal_with`] method
    pub fn command<R: IntoCallbackResult<()>>(
        &mut self,
        command: &str,
        func: impl Fn(&dyn CommandSource, &CommandContext) -> R + Send + Sync + 'static,
    ) -> &mut Self {
        self.commands.insert(command.to_string(), callback(func));
        self.clean_cache();
        self
    }

    /// Define an argument node for an argument name. All argument names appeared in [`Self::command`] must be defined
    ///
    /// ```
    /// # use mcdreforged::command::builder::nodes::*;
    /// # let mut builder = mcdreforged::command::builder::tools::SimpleCommandBuilder::new();
    /// builder.arg("my_arg", QuotableText::new);
    /// builder.arg("<my_int>", |name| Integer::new(name).at_min(0));
    /// ```
    ///
    /// The name of the argument node can be quoted with `"<>"` if you want.
    /// The node factory gets the argument name and returns an argument node.
    /// With the returned [`NodeDefinition`] you can further customize this node definition
    pub fn arg<N: Into<Node>>(
        &mut self,
        arg_name: &str,
        node_factory: impl Fn(&str) -> N + Send + Sync + 'static,
    ) -> NodeDefinition {
        let arg_name = if is_arg(arg_name) { arg_name.to_string() } else { make_arg(arg_name) };
        let definition = NodeDefinition::new(node_factory);
        self.arguments.insert(arg_name, definition.clone());
        self.clean_cache();
        definition
    }

    /// Define a literal node for a literal name, to customize it with the returned [`NodeDefinition`].
    /// If you just want a regular literal node, you don't need to invoke this method
    pub fn literal(&mut self, literal_name: &str) -> NodeDefinition {
        self.literal_with(literal_name, Literal::new)
    }

    /// Like [`Self::literal`], with your own constructor of the literal node, that gets the literal name
    pub fn literal_with<N: Into<Node>>(
        &mut self,
        literal_name: &str,
        node_factory: impl Fn(&str) -> N + Send + Sync + 'static,
    ) -> NodeDefinition {
        let definition = NodeDefinition::new(node_factory);
        self.literals.insert(literal_name.to_string(), definition.clone());
        self.clean_cache();
        definition
    }

    // --------------
    //    Outputs
    // --------------

    /// Build the command trees, and return the built command tree root nodes
    ///
    /// Nodes with same name will be reused. e.g. if you define 3 commands with path `"!!foo"`, `"!!foo bar"` and `"!!foo baz"`,
    /// the root `"!!foo"` node will be reused, and there will be only 1 `"!!foo"` node eventually
    ///
    /// The result is cached until you instruct the builder again. See also [`Self::build_with`] and [`Self::clean_cache`]
    ///
    /// It is an error if there are undefined argument nodes
    pub fn build(&mut self) -> Result<Vec<Node>, SimpleCommandBuilderError> {
        self.build_with(true)
    }

    /// Like [`Self::build`]. If `use_cache` is false, do not use cache and always build new command trees
    pub fn build_with(&mut self, use_cache: bool) -> Result<Vec<Node>, SimpleCommandBuilderError> {
        if let (true, Some(build_cache)) = (use_cache, &self.build_cache) {
            return Ok(build_cache.clone());
        }
        let root: Node = Literal::new("#TEMP").into();
        for (command, callback) in &self.commands {
            let mut node = root.clone();
            for segment in command.split(' ').filter(|segment| !segment.is_empty()) {
                node = self.locate_or_create_child(&node, segment)?;
            }
            node.set_callback(callback.clone());
        }
        let nodes = root.get_children();
        self.build_cache = Some(nodes.clone());
        Ok(nodes)
    }

    /// Clean the build cache. See [`Self::build`]
    pub fn clean_cache(&mut self) {
        self.build_cache = None;
    }

    /// Build the command trees, and attach all built tree nodes as the children of the given node
    pub fn add_children_for(&mut self, parent_node: &Node) -> Result<(), SimpleCommandBuilderError> {
        for node in self.build()? {
            parent_node.add_child(node).map_err(|error| SimpleCommandBuilderError(error.to_string()))?;
        }
        Ok(())
    }

    /// Build the command trees, and print them with the given printer function
    pub fn print_tree(&mut self, mut line_writer: impl FnMut(&str)) -> Result<(), SimpleCommandBuilderError> {
        for node in self.build()? {
            node.print_tree(&mut line_writer);
        }
        Ok(())
    }
}
