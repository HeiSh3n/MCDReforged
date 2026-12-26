//! The command builder for python. Port of the python side of `mcdreforged/command/builder`.
//!
//! A node object of python has the node of rust that it builds, so the tree that python builds is a tree of rust,
//! which is what executes the commands. What the tree asks python for - the callbacks, and the parsing of the argument
//! classes of plugins - is asked through what is here, with the command source, the context and the errors as python objects

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use pyo3::exceptions::{PyNotImplementedError, PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyCFunction, PyDict, PyFloat, PyInt, PyList, PySet, PyString, PyTuple, PyType};
use pyo3::IntoPyObjectExt;

use super::command_source::{source_from_py, source_to_py};
use super::convert::{represent, type_name};
use super::event_loop;
use super::rtext::{message_from_py, message_to_py, rtext_from_py, rtext_to_py, PyRTextBase};
use super::runtime::ContextGuard;
use super::{Modules, PythonError};
use crate::command::builder::command_builder_utils as utils;
use crate::command::builder::common::{
    ArgValue, CallbackError, CommandContext, CommandExecution, CommandSuggestion, ExecuteError, NumberValue, ParseResult,
};
use crate::command::builder::exception::{CommandError, CommandErrorKind, IllegalNodeOperation};
use crate::command::builder::nodes::{
    ArgumentType, BoxError, Callback, CountingLiteral, CustomArgument, CustomArgumentNode, ErrorHandlerCallback, Literal, Node,
};
use crate::minecraft::rtext::FmtArg;

const BASIC: &str = "mcdreforged.command.builder.nodes.basic";
const ARGUMENTS: &str = "mcdreforged.command.builder.nodes.arguments";
const SPECIAL: &str = "mcdreforged.command.builder.nodes.special";
const COMMON: &str = "mcdreforged.command.builder.common";
const CALLBACK: &str = "mcdreforged.command.builder.callback";
const EXCEPTION: &str = "mcdreforged.command.builder.exception";
const TOOLS: &str = "mcdreforged.command.builder.tools";
const UTILS: &str = "mcdreforged.command.builder.command_builder_utils";

// ------------------------------------------------
//                   Conversions
// ------------------------------------------------

/// Python counts the characters of a text, and rust its bytes
fn chars_to_bytes(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(index, _)| index)
}

fn bytes_to_chars(text: &str, bytes: usize) -> usize {
    text.get(..bytes).unwrap_or(text).chars().count()
}

/// The python object of the value of an argument
pub fn arg_to_py(py: Python<'_>, value: &ArgValue) -> PyResult<Py<PyAny>> {
    match value {
        ArgValue::None => Ok(py.None()),
        ArgValue::Bool(value) => value.into_py_any(py),
        ArgValue::Int(value) => value.into_py_any(py),
        ArgValue::Float(value) => value.into_py_any(py),
        ArgValue::Str(value) => value.into_py_any(py),
        ArgValue::List(values) => {
            let values: Vec<Py<PyAny>> = values.iter().map(|value| arg_to_py(py, value)).collect::<PyResult<_>>()?;
            Ok(PyList::new(py, values)?.into_any().unbind())
        }
        ArgValue::Object(_) => match value.downcast_ref::<Py<PyAny>>() {
            Some(object) => Ok(object.clone_ref(py)),
            None => Ok(py.None()),
        },
    }
}

/// The value of an argument that the python object is. What rust has no value for stays the python object
pub fn arg_from_py(object: &Bound<'_, PyAny>) -> ArgValue {
    if object.is_none() {
        return ArgValue::None;
    }
    if let Ok(value) = object.cast::<PyBool>() {
        return ArgValue::Bool(value.is_true());
    }
    if object.is_exact_instance_of::<PyInt>() {
        if let Ok(value) = object.extract::<i64>() {
            return ArgValue::Int(value);
        }
    } else if object.is_exact_instance_of::<PyFloat>() {
        if let Ok(value) = object.extract::<f64>() {
            return ArgValue::Float(value);
        }
    } else if object.is_exact_instance_of::<PyString>() {
        if let Ok(value) = object.extract::<String>() {
            return ArgValue::Str(value);
        }
    }
    ArgValue::object(object.clone().unbind())
}

fn fmt_arg_from_py(object: &Bound<'_, PyAny>) -> PyResult<FmtArg> {
    Ok(if let Ok(value) = object.cast::<PyBool>() {
        FmtArg::Bool(value.is_true())
    } else if object.is_instance_of::<PyRTextBase>() {
        FmtArg::RText(rtext_from_py(object)?)
    } else if let (true, Ok(value)) = (object.is_instance_of::<PyInt>(), object.extract::<i64>()) {
        FmtArg::Int(value)
    } else if let (true, Ok(value)) = (object.is_instance_of::<PyFloat>(), object.extract::<f64>()) {
        FmtArg::Float(value)
    } else {
        FmtArg::Str(object.str()?.to_string())
    })
}

fn fmt_arg_to_py(py: Python<'_>, arg: &FmtArg) -> PyResult<Py<PyAny>> {
    match arg {
        FmtArg::Str(value) => value.into_py_any(py),
        FmtArg::Int(value) => value.into_py_any(py),
        FmtArg::Float(value) => value.into_py_any(py),
        FmtArg::Bool(value) => value.into_py_any(py),
        FmtArg::RText(value) => rtext_to_py(py, value.clone()),
    }
}

fn number_from_py(value: &Bound<'_, PyAny>) -> PyResult<NumberValue> {
    if value.is_instance_of::<PyFloat>() {
        return Ok(NumberValue::Float(value.extract()?));
    }
    match value.extract::<i64>() {
        Ok(value) => Ok(NumberValue::Int(value)),
        Err(_) => Ok(NumberValue::Float(value.extract()?)),
    }
}

fn number_to_py(py: Python<'_>, value: Option<NumberValue>) -> PyResult<Bound<'_, PyAny>> {
    match value {
        None => Ok(py.None().into_bound(py)),
        Some(NumberValue::Int(value)) => value.into_bound_py_any(py),
        Some(NumberValue::Float(value)) => value.into_bound_py_any(py),
    }
}

/// The python object of the command context: a `CommandContext`, which is a dict
pub fn context_to_py<'py>(py: Python<'py>, context: &CommandContext) -> PyResult<Bound<'py, PyAny>> {
    let source = source_to_py(py, context.source_arc())?;
    let object = py.import(COMMON)?.getattr("CommandContext")?.call1((source, context.command()))?;
    for (key, value) in context.iter() {
        object.set_item(key, arg_to_py(py, value)?)?;
    }
    let node_path: Vec<Py<PyAny>> = context.node_path().iter().map(|node| wrap_node(py, node)).collect::<PyResult<_>>()?;
    object.setattr("_CommandContext__cursor", context.command_read().chars().count())?;
    object.setattr("_CommandContext__node_path", PyList::new(py, node_path)?)?;
    Ok(object)
}

// ------------------------------------------------
//                     Errors
// ------------------------------------------------

fn illegal_operation(py: Python<'_>, error: IllegalNodeOperation) -> PyErr {
    let exception = py.import(EXCEPTION).and_then(|module| module.getattr("IllegalNodeOperation")?.call1((error.0,)));
    exception.map_or_else(|error| error, PyErr::from_value)
}

/// The python exception that the command error carries, if it carries one
fn carried_exception<'py>(py: Python<'py>, error: &CommandError) -> Option<Bound<'py, PyAny>> {
    error.payload()?.downcast_ref::<Py<PyAny>>().map(|exception| exception.bind(py).clone())
}

/// The python exception of the command error. It is the same exception object for an error from then on.
///
/// `text` is the text that was being parsed, if the error is the one of a parsing
pub fn command_error_to_py<'py>(py: Python<'py>, error: &CommandError, text: Option<&str>) -> PyResult<Bound<'py, PyAny>> {
    use CommandErrorKind::*;
    let module = py.import(EXCEPTION)?;
    if let Some(exception) = carried_exception(py, error) {
        // what happened to the error since then
        if exception.is_instance(&module.getattr("CommandError")?)? {
            exception.setattr("_parsed_command", error.get_parsed_command())?;
            exception.setattr("_failed_command", error.get_failed_command())?;
            if error.is_handled() {
                exception.call_method0("set_handled")?;
            }
        }
        return Ok(exception);
    }

    let kind = error.kind();
    let class = module.getattr(kind.name().as_str())?;
    let (parsed, failed) = (error.get_parsed_command(), error.get_failed_command());
    let message = message_to_py(py, error.get_message().clone())?;
    let char_read = match text {
        Some(text) => bytes_to_chars(text, error.char_read),
        None => error.get_error_segment().chars().count(),
    };
    let exception = match kind {
        CommandError => class.call1((message, parsed, failed))?,
        UnknownCommand | UnknownArgument | UnknownRootArgument => class.call1((parsed, failed))?,
        RequirementNotMet => {
            let reason = if error.has_custom_reason() { message } else { py.None() };
            class.call1((parsed, failed, reason))?
        }
        NumberOutOfRange | TextLengthOutOfRange => {
            // the boundaries are kept as their texts
            let boundary = |index: usize| -> PyResult<Py<PyAny>> {
                match error.get_error_data().get(index) {
                    Some(FmtArg::Str(text)) if text != "/" => match (utils::py_int(text), utils::py_float(text)) {
                        (Some(value), _) => value.into_py_any(py),
                        (None, Some(value)) => value.into_py_any(py),
                        (None, None) => text.into_py_any(py),
                    },
                    _ => Ok(py.None()),
                }
            };
            let value = error.get_error_data().first().map_or_else(|| Ok(py.None()), |value| fmt_arg_to_py(py, value))?;
            class.call1((char_read, value, boundary(1)?, boundary(2)?))?
        }
        AbstractOutOfRange => class.call1((message, char_read, py.None(), py.None(), py.None()))?,
        CommandSyntaxError | IllegalArgument | LiteralNotMatch => class.call1((message, char_read))?,
        InvalidNumber | InvalidInteger | InvalidFloat | IllegalEscapesUsage | UnclosedQuotedString | EmptyText
        | InvalidBoolean | InvalidEnumeration => class.call1((char_read,))?,
    };
    if kind.is_a(CommandSyntaxError) {
        exception.call_method1("set_parsed_command", (parsed,))?;
        exception.call_method1("set_failed_command", (failed,))?;
    }
    if error.is_handled() {
        exception.call_method0("set_handled")?;
    }
    error.set_payload(Arc::new(exception.clone().unbind()));
    Ok(exception)
}

/// The command error of the python exception, which it carries along.
///
/// `text` is the text that was being parsed, if the exception is the one of a parsing
pub fn command_error_from_py(exception: &Bound<'_, PyAny>, text: Option<&str>) -> CommandError {
    let py = exception.py();
    let convert = || -> PyResult<Option<CommandError>> {
        let module = py.import(EXCEPTION)?;
        if !exception.is_instance(&module.getattr("CommandError")?)? {
            return Ok(None);
        }
        // the type of the error is the nearest one of the classes that the exception is of
        let mut kind = CommandErrorKind::CommandError;
        'classes: for class in exception.get_type().getattr("__mro__")?.try_iter()? {
            let class = class?;
            for candidate in CommandErrorKind::ALL {
                if module.getattr(candidate.name().as_str()).is_ok_and(|known| known.is(&class)) {
                    kind = candidate;
                    break 'classes;
                }
            }
        }
        let message = message_from_py(&exception.call_method0("get_message")?)?;
        let parsed: String = exception.call_method0("get_parsed_command")?.extract()?;
        let failed: String = exception.call_method0("get_failed_command")?.extract()?;
        let mut error = CommandError::new(kind, message, parsed, failed);
        if let Ok(char_read) = exception.getattr("char_read").and_then(|char_read| char_read.extract::<usize>()) {
            error.char_read = text.map_or(char_read, |text| chars_to_bytes(text, char_read));
        }
        let mut error_data = Vec::new();
        for item in exception.call_method0("get_error_data")?.try_iter()? {
            error_data.push(fmt_arg_from_py(&item?)?);
        }
        let custom_reason =
            kind.is_a(CommandErrorKind::RequirementNotMet) && exception.call_method0("has_custom_reason")?.is_truthy()?;
        error.set_error_data(error_data, custom_reason);
        if exception.call_method0("is_handled")?.is_truthy()? {
            error.set_handled();
        }
        Ok(Some(error))
    };
    let error = match convert() {
        Ok(Some(error)) => error,
        // not a command error: it goes as one to where the command is executed from, which gets the exception from it
        Ok(None) | Err(_) => {
            let message =
                format!("{}: {}", type_name(exception), exception.str().map(|text| text.to_string()).unwrap_or_default());
            CommandError::syntax_with_message(CommandErrorKind::IllegalArgument, message, 0)
        }
    };
    error.set_payload(Arc::new(exception.clone().unbind()));
    error
}

fn callback_error_to_py(py: Python<'_>, error: CallbackError) -> PyErr {
    let build = || -> PyResult<Bound<'_, PyAny>> {
        let exception = match error.error.downcast_ref::<PythonError>() {
            Some(python_error) => python_error.0.value(py).clone().into_any(),
            None => PyRuntimeError::new_err(error.error.to_string()).into_value(py).into_bound(py).into_any(),
        };
        py.import(CALLBACK)?.getattr("CallbackError")?.call1((exception, context_to_py(py, &error.context)?, error.action))
    };
    build().map_or_else(|error| error, PyErr::from_value)
}

fn execute_error_to_py(py: Python<'_>, error: ExecuteError) -> PyErr {
    match error {
        ExecuteError::Command(error) => command_error_to_py(py, &error, None).map_or_else(|error| error, PyErr::from_value),
        ExecuteError::Callback(error) => callback_error_to_py(py, error),
    }
}

// ------------------------------------------------
//                    Callbacks
// ------------------------------------------------

/// As many of the arguments as the callback takes, and if the callback is a coroutine function
fn smart_args<'py>(callback: &Bound<'py, PyAny>, args: Vec<Bound<'py, PyAny>>) -> PyResult<(Bound<'py, PyTuple>, bool)> {
    let py = callback.py();
    let inspect = py.import("inspect")?;
    let mut spec_args_len = inspect.call_method1("getfullargspec", (callback,))?.getattr("args")?.len()?;
    // find the real function for the method check
    let partial = py.import("functools")?.getattr("partial")?;
    let mut real_func = callback.clone();
    for _ in 0..100 {
        if !real_func.is_instance(&partial)? {
            break;
        }
        real_func = real_func.getattr("func")?;
    }
    // a method has its 1st param already
    if real_func.is_instance(&py.import("types")?.getattr("MethodType")?)? {
        spec_args_len = spec_args_len.saturating_sub(1);
    }
    let call_args = PyTuple::new(py, args.into_iter().take(spec_args_len))?;
    Ok((call_args, inspect.call_method1("iscoroutinefunction", (callback,))?.is_truthy()?))
}

/// Call the callback with as many of the arguments as it takes. Port of `ScheduledCallback.invoke`,
/// with the invoker that calls directly
pub fn smart_call<'py>(callback: &Bound<'py, PyAny>, args: Vec<Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    let (call_args, is_coroutine) = smart_args(callback, args)?;
    if is_coroutine {
        return Err(PyRuntimeError::new_err(format!("Async callback is not supported, func: {}", callback.repr()?)));
    }
    let _context = ContextGuard::enter(callback.py())?;
    callback.call1(call_args)
}

/// Like [`smart_call`], with the invoker of the command executions: a coroutine function is fine.
/// Its coroutine runs in the event loop, and what it fails with is logged with `what`
fn smart_call_or_submit<'py>(
    callback: &Bound<'py, PyAny>,
    args: Vec<Bound<'py, PyAny>>,
    what: impl FnOnce() -> String,
) -> PyResult<()> {
    let py = callback.py();
    let (call_args, is_coroutine) = smart_args(callback, args)?;
    let _context = ContextGuard::enter(py)?;
    let result = callback.call1(call_args)?;
    if is_coroutine {
        event_loop::on_done(&event_loop::submit(py, &result)?, what(), || ())?;
    }
    Ok(())
}

fn boxed(error: PyErr) -> BoxError {
    Box::new(PythonError(error))
}

fn callable(object: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    if !object.is_callable() {
        let message = format!("Except type typing.Callable, but found type {}", object.get_type().repr()?);
        return Err(PyTypeError::new_err(message));
    }
    Ok(object.clone().unbind())
}

/// The callback of a node that calls the python function, and takes what it returns with `convert`
fn node_callback<T: 'static>(
    func: &Bound<'_, PyAny>,
    convert: impl Fn(&Bound<'_, PyAny>) -> PyResult<T> + Send + Sync + 'static,
) -> PyResult<Callback<T>> {
    let func = callable(func)?;
    Ok(Arc::new(move |_source, context| {
        let call = |py: Python<'_>| -> PyResult<T> {
            let source = source_to_py(py, context.source_arc())?.into_bound(py);
            convert(&smart_call(func.bind(py), vec![source, context_to_py(py, context)?])?)
        };
        Python::attach(call).map_err(boxed)
    }))
}

/// The error handlers of a node that python gave: the class of the errors, the handler, and if it marks the error as handled
type ErrorHandlers = Arc<Mutex<Vec<(Py<PyAny>, Py<PyAny>, bool)>>>;

/// The error handler of a node that calls the python ones that are for the error. Port of `AbstractNode.__handle_error`
fn node_error_handler(handlers: ErrorHandlers) -> ErrorHandlerCallback {
    Arc::new(move |_source, error, context| {
        let handle = |py: Python<'_>| -> PyResult<()> {
            let handlers: Vec<(Py<PyAny>, Py<PyAny>, bool)> = (handlers.lock().unwrap().iter())
                .map(|(class, handler, handled)| (class.clone_ref(py), handler.clone_ref(py), *handled))
                .collect();
            let exception = command_error_to_py(py, error, None)?;
            for (class, handler, handled) in handlers {
                if !exception.is_instance(class.bind(py))? {
                    continue;
                }
                let source = source_to_py(py, context.source_arc())?.into_bound(py);
                smart_call(handler.bind(py), vec![source, exception.clone(), context_to_py(py, context)?])?;
                if handled {
                    exception.call_method0("set_handled")?;
                }
            }
            // the handler can mark the error as handled as well
            if exception.call_method0("is_handled").and_then(|handled| handled.is_truthy()).unwrap_or(false) {
                error.set_handled();
            }
            Ok(())
        };
        Python::attach(handle).map_err(boxed)
    })
}

/// An argument node class of a plugin: its python object parses
struct PythonArgument {
    /// A weak reference: the python object has the node, and what it is a child of has the python object
    object: Py<PyAny>,
    type_name: String,
}

impl CustomArgument for PythonArgument {
    fn type_name(&self) -> String {
        self.type_name.clone()
    }

    fn parse(&self, text: &str) -> Result<ParseResult, CommandError> {
        Python::attach(|py| {
            let parse = || -> PyResult<ParseResult> {
                let object = self.object.bind(py).call0()?;
                if object.is_none() {
                    return Err(PyRuntimeError::new_err(format!("The node object of the {} argument is gone", self.type_name)));
                }
                let (value, char_read): (Bound<'_, PyAny>, usize) = object.call_method1("parse", (text,))?.extract()?;
                Ok(ParseResult::new(arg_from_py(&value), chars_to_bytes(text, char_read)))
            };
            parse().map_err(|error| command_error_from_py(error.value(py).as_any(), Some(text)))
        })
    }
}

// ------------------------------------------------
//                      Nodes
// ------------------------------------------------

/// Abstract base class of all command nodes
#[pyclass(name = "AbstractNode", module = "mcdreforged.command.builder.nodes.basic", subclass, weakref, dict)]
#[derive(Default)]
pub struct PyAbstractNode {
    /// The node that it builds. There is none before `__init__`
    node: Option<Node>,
    /// The node of the argument class of MCDR that the class of the object inherits, if it is a class of a plugin.
    /// It is what `parse` of the class of MCDR parses with
    base: Option<Node>,
    /// If `parse` of the python object is what the node parses with
    custom: bool,
    /// The python objects of the children
    children: Vec<(Node, Py<PyAny>)>,
    redirect: Option<Py<PyAny>>,
    error_handlers: ErrorHandlers,
    child_error_handlers: ErrorHandlers,
    /// For an enumeration node
    enum_class: Option<Py<PyAny>>,
}

/// The node of the python node object
pub fn node_of(object: &Bound<'_, PyAny>) -> PyResult<Node> {
    let Ok(this) = object.cast::<PyAbstractNode>() else {
        let message = format!(
            "Except type {}, but found type {}",
            object.py().get_type::<PyAbstractNode>().repr()?,
            object.get_type().repr()?
        );
        return Err(PyTypeError::new_err(message));
    };
    let node = this.borrow().node.clone();
    node.ok_or_else(|| PyRuntimeError::new_err(format!("__init__ of {} did not get called", type_name(object))))
}

/// Do it with the node, and with the node that the class of MCDR parses with if there is one
fn each_node(object: &Bound<'_, PyAny>, func: impl Fn(&Node)) -> PyResult<()> {
    func(&node_of(object)?);
    if let Some(base) = &object.cast::<PyAbstractNode>()?.borrow().base {
        func(base);
    }
    Ok(())
}

/// A python node object for the node, for a node that python has no object of at hand
fn wrap_node(py: Python<'_>, node: &Node) -> PyResult<Py<PyAny>> {
    let init = PyClassInitializer::from(PyAbstractNode { node: Some(node.clone()), ..Default::default() });
    let argument = |init: PyClassInitializer<PyAbstractNode>| init.add_subclass(PyArgumentNode);
    Ok(match node.type_name().as_str() {
        "Literal" => Py::new(py, init.add_subclass(PyEntryNode).add_subclass(PyLiteral))?.into_any(),
        "CountingLiteral" => {
            Py::new(py, init.add_subclass(PyEntryNode).add_subclass(PyLiteral).add_subclass(PyCountingLiteral))?.into_any()
        }
        "Number" => Py::new(py, argument(init).add_subclass(PyNumberNode).add_subclass(PyNumber))?.into_any(),
        "Integer" => Py::new(py, argument(init).add_subclass(PyNumberNode).add_subclass(PyInteger))?.into_any(),
        "Float" => Py::new(py, argument(init).add_subclass(PyNumberNode).add_subclass(PyFloatNode))?.into_any(),
        "Text" => Py::new(py, argument(init).add_subclass(PyTextNode).add_subclass(PyText))?.into_any(),
        "QuotableText" => {
            Py::new(py, argument(init).add_subclass(PyTextNode).add_subclass(PyText).add_subclass(PyQuotableText))?.into_any()
        }
        "GreedyText" => Py::new(py, argument(init).add_subclass(PyTextNode).add_subclass(PyGreedyText))?.into_any(),
        "Boolean" => Py::new(py, argument(init).add_subclass(PyBoolean))?.into_any(),
        "Enumeration" => Py::new(py, argument(init).add_subclass(PyEnumeration))?.into_any(),
        _ => Py::new(py, argument(init))?.into_any(),
    })
}

fn literal_set<'py>(py: Python<'py>, node: &Node) -> PyResult<Bound<'py, PySet>> {
    PySet::new(py, node.literals())
}

fn node_repr(slf: &Bound<'_, PyAbstractNode>) -> PyResult<String> {
    let py = slf.py();
    let this = slf.borrow();
    let Some(node) = &this.node else {
        return Ok(format!("<{} without a node>", type_name(slf.as_any())));
    };
    let mut fields: Vec<(&str, Bound<'_, PyAny>)> = Vec::new();
    if node.is_literal() {
        fields.push(("literals", literal_set(py, node)?.into_any()));
        if let Some(counter_key) = node.counter_key() {
            fields.push(("counter_key", counter_key.into_bound_py_any(py)?));
        }
        return represent(slf.as_any(), &fields);
    }
    fields.push(("name", node.get_name().unwrap_or_default().into_bound_py_any(py)?));
    let settings = this.base.as_ref().unwrap_or(node);
    match settings.type_name().as_str() {
        "Number" | "Integer" | "Float" => {
            let (min_value, max_value) = settings.value_range();
            fields.push(("min", number_to_py(py, min_value)?));
            fields.push(("max", number_to_py(py, max_value)?));
        }
        "Text" | "QuotableText" | "GreedyText" => {
            let (min_length, max_length) = settings.length_range();
            fields.push(("min_len", min_length.into_bound_py_any(py)?));
            fields.push(("max_len", max_length.into_bound_py_any(py)?));
        }
        "Enumeration" => fields
            .push(("enum_class", this.enum_class.as_ref().map_or_else(|| py.None(), |class| class.clone_ref(py)).into_bound(py))),
        _ => {
            if node.is_accumulate() {
                fields.push(("accumulate", true.into_bound_py_any(py)?));
            }
            if node.has_metavar() {
                fields.push(("metavar", true.into_bound_py_any(py)?));
            }
        }
    }
    represent(slf.as_any(), &fields)
}

#[pymethods]
impl PyAbstractNode {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self::default()
    }

    /// Attach a child node to its children list, and then return itself
    fn then<'py>(slf: Bound<'py, Self>, node: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let py = slf.py();
        let child = node_of(node)?;
        node_of(slf.as_any())?.add_child(child.clone()).map_err(|error| illegal_operation(py, error))?;
        slf.borrow_mut().children.push((child, node.clone().unbind()));
        Ok(slf)
    }

    /// Set the callback function of this node. When the command parsing finished at this node, the callback function will be executed
    fn runs<'py>(slf: Bound<'py, Self>, func: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        // the callback of a command can be a coroutine function, unlike the other callbacks
        let func = callable(func)?;
        let callback: Callback<()> = Arc::new(move |_source, context| {
            let call = |py: Python<'_>| -> PyResult<()> {
                let source = source_to_py(py, context.source_arc())?.into_bound(py);
                let what = || {
                    let (command, source) = (context.command(), context.source().repr());
                    format!("Error when executing command {command:?}, source={source}, for='callback'")
                };
                smart_call_or_submit(func.bind(py), vec![source, context_to_py(py, context)?], what)
            };
            Python::attach(call).map_err(boxed)
        });
        node_of(slf.as_any())?.set_callback(callback);
        Ok(slf)
    }

    /// Set the requirement tester callback of the node. If it returns false, a RequirementNotMet exception will be risen
    #[pyo3(signature = (requirement, failure_message_getter=None))]
    fn requires<'py>(
        slf: Bound<'py, Self>,
        requirement: &Bound<'py, PyAny>,
        failure_message_getter: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, Self>> {
        let requirement = node_callback(requirement, |result| result.is_truthy())?;
        let failure_message_getter = failure_message_getter.map(|getter| node_callback(getter, message_from_py)).transpose()?;
        node_of(slf.as_any())?.add_requirement(requirement, failure_message_getter);
        Ok(slf)
    }

    /// Set the precondition callback for this node. If it returns false, the node is treated as if it does not exist
    fn precondition<'py>(slf: Bound<'py, Self>, precondition: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        node_of(slf.as_any())?.add_precondition(node_callback(precondition, |result| result.is_truthy())?);
        Ok(slf)
    }

    /// Redirect all further child nodes command parsing to another given node
    fn redirects<'py>(slf: Bound<'py, Self>, redirect_node: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let py = slf.py();
        let node = node_of(slf.as_any())?;
        if node.has_children() {
            return Err(illegal_operation(
                py,
                IllegalNodeOperation("Node with children nodes is not allowed to be redirected".into()),
            ));
        }
        node.set_redirect(node_of(redirect_node)?).map_err(|error| illegal_operation(py, error))?;
        slf.borrow_mut().redirect = Some(redirect_node.clone().unbind());
        Ok(slf)
    }

    /// Set the provider for command suggestions of this node
    fn suggests<'py>(slf: Bound<'py, Self>, suggestion: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let getter = node_callback(suggestion, |result| {
            let mut suggestions = Vec::new();
            for item in result.try_iter()? {
                suggestions.push(item?.str()?.to_string());
            }
            Ok(suggestions)
        })?;
        node_of(slf.as_any())?.set_suggestion_getter(getter).map_err(|error| illegal_operation(slf.py(), error))?;
        Ok(slf)
    }

    /// When a command error of the given class occurs, the node will invoke the given handler to handle with the error
    #[pyo3(signature = (error_type, handler, *, handled=false))]
    fn on_error<'py>(
        slf: Bound<'py, Self>,
        error_type: &Bound<'py, PyAny>,
        handler: &Bound<'py, PyAny>,
        handled: bool,
    ) -> PyResult<Bound<'py, Self>> {
        add_error_handler(&slf, error_type, handler, handled, false)?;
        Ok(slf)
    }

    /// Similar to `on_error`, but it gets triggered only when the node receives a command error from one of its direct or indirect child
    #[pyo3(signature = (error_type, handler, *, handled=false))]
    fn on_child_error<'py>(
        slf: Bound<'py, Self>,
        error_type: &Bound<'py, PyAny>,
        handler: &Bound<'py, PyAny>,
        handled: bool,
    ) -> PyResult<Bound<'py, Self>> {
        add_error_handler(&slf, error_type, handler, handled, true)?;
        Ok(slf)
    }

    /// Print the command tree in a read-able format. Mostly used in debugging
    #[pyo3(signature = (line_writer=None))]
    fn print_tree(slf: &Bound<'_, Self>, line_writer: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        let line_writer = match line_writer {
            Some(line_writer) => line_writer.clone(),
            None => slf.py().import("builtins")?.getattr("print")?,
        };
        let mut result = Ok(());
        node_of(slf.as_any())?.print_tree(|line| {
            if result.is_ok() {
                result = line_writer.call1((line,)).map(drop);
            }
        });
        result
    }

    fn has_children(slf: &Bound<'_, Self>) -> PyResult<bool> {
        Ok(node_of(slf.as_any())?.has_children())
    }

    /// The children of the node: the literal nodes go first, then the argument nodes
    fn get_children(slf: &Bound<'_, Self>) -> PyResult<Vec<Py<PyAny>>> {
        let py = slf.py();
        let node = node_of(slf.as_any())?;
        let this = slf.borrow();
        (node.get_children().iter())
            .map(|child| match this.children.iter().find(|(node, _)| node == child) {
                Some((_, object)) => Ok(object.clone_ref(py)),
                None => wrap_node(py, child),
            })
            .collect()
    }

    /// Try to parse the text and get an argument. The text is supposed to not be started with the divider character
    fn parse<'py>(slf: &Bound<'py, Self>, text: &str) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let node = {
            let this = slf.borrow();
            match (&this.base, &this.node) {
                (Some(base), _) => base.clone(),
                (None, Some(node)) if !this.custom => node.clone(),
                _ => return Err(PyNotImplementedError::new_err("")),
            }
        };
        match node.parse(text) {
            Ok(result) => {
                let args = (arg_to_py(py, &result.value)?, bytes_to_chars(text, result.char_read));
                py.import(COMMON)?.getattr("ParseResult")?.call1(args)
            }
            Err(error) => Err(command_error_to_py(py, &error, Some(text)).map_or_else(|error| error, PyErr::from_value)),
        }
    }

    fn _get_usage(slf: &Bound<'_, Self>) -> PyResult<String> {
        Ok(node_of(slf.as_any())?.usage())
    }

    fn __str__(slf: &Bound<'_, Self>) -> PyResult<String> {
        Ok(node_of(slf.as_any())?.to_string())
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        node_repr(slf)
    }

    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> bool {
        let Ok(other) = other.cast::<PyAbstractNode>() else {
            return false;
        };
        slf.is(other) || matches!((&slf.borrow().node, &other.borrow().node), (Some(a), Some(b)) if a == b)
    }

    fn __hash__(slf: &Bound<'_, Self>) -> usize {
        slf.borrow().node.as_ref().map_or(slf.as_ptr() as usize, Node::id)
    }
}

fn add_error_handler(
    slf: &Bound<'_, PyAbstractNode>,
    error_type: &Bound<'_, PyAny>,
    handler: &Bound<'_, PyAny>,
    handled: bool,
    for_child_error: bool,
) -> PyResult<()> {
    let py = slf.py();
    let command_error = py.import(EXCEPTION)?.getattr("CommandError")?;
    if !error_type.cast::<PyType>().is_ok_and(|class| class.is_subclass(&command_error).unwrap_or(false)) {
        let message =
            format!("error_type parameter should be a class inherited from CommandError, but class {} found", error_type.repr()?);
        return Err(PyTypeError::new_err(message));
    }
    let handler = callable(handler)?;
    let node = node_of(slf.as_any())?;
    let handlers = {
        let this = slf.borrow();
        if for_child_error {
            this.child_error_handlers.clone()
        } else {
            this.error_handlers.clone()
        }
    };
    let is_first = {
        let mut handlers = handlers.lock().unwrap();
        let is_first = handlers.is_empty();
        match handlers.iter_mut().find(|(class, _, _)| class.is(error_type)) {
            Some(existing) => (existing.1, existing.2) = (handler, handled),
            None => handlers.push((error_type.clone().unbind(), handler, handled)),
        }
        is_first
    };
    // the node has one handler for all the errors, which looks for the python ones
    if is_first {
        node.add_error_handler(CommandErrorKind::CommandError, node_error_handler(handlers), false, for_child_error);
    }
    Ok(())
}

/// A node that a command can start at
#[pyclass(name = "EntryNode", module = "mcdreforged.command.builder.nodes.basic", extends = PyAbstractNode, subclass)]
pub struct PyEntryNode;

#[pymethods]
impl PyEntryNode {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyAbstractNode::default()).add_subclass(Self)
    }

    /// Parse the command, and get the command callbacks to run
    fn _entry_execute(slf: &Bound<'_, Self>, source: &Bound<'_, PyAny>, command: &str) -> PyResult<Vec<PyCommandExecution>> {
        let node = node_of(slf.as_any())?;
        match node.entry_execute(source_from_py(source), command) {
            Ok(executions) => Ok(executions.into_iter().map(|execution| PyCommandExecution { execution }).collect()),
            Err(error) => Err(execute_error_to_py(slf.py(), error)),
        }
    }

    /// Get the command suggestions of the given command
    fn _entry_generate_suggestions<'py>(
        slf: &Bound<'py, Self>,
        source: &Bound<'py, PyAny>,
        command: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let node = node_of(slf.as_any())?;
        let suggestions =
            node.entry_generate_suggestions(source_from_py(source), command).map_err(|error| callback_error_to_py(py, error))?;
        let result = py.import(COMMON)?.getattr("CommandSuggestions")?.call0()?;
        for suggestion in suggestions.iter() {
            result.call_method1("append", (PyCommandSuggestion { inner: suggestion.clone() },))?;
        }
        result.setattr("complete_hint", suggestions.complete_hint)?;
        Ok(result)
    }
}

/// The literals of what `Literal` is created with: a text, or texts
fn literals_from_py(literal: &Bound<'_, PyAny>) -> PyResult<Vec<String>> {
    if let Ok(literal) = literal.cast::<PyString>() {
        return Ok(vec![literal.to_string()]);
    }
    let Ok(iterator) = literal.try_iter() else {
        return Err(PyTypeError::new_err("Only str or Iterable[str] is accepted"));
    };
    let mut literals = Vec::new();
    for literal in iterator {
        let literal = literal?;
        match literal.cast::<PyString>() {
            Ok(literal) => literals.push(literal.to_string()),
            Err(_) => {
                let message = format!("Literal node only accepts str but {} found", literal.get_type().repr()?);
                return Err(PyTypeError::new_err(message));
            }
        }
    }
    Ok(literals)
}

fn set_node(object: &Bound<'_, PyAny>, node: Node) -> PyResult<()> {
    object.cast::<PyAbstractNode>()?.borrow_mut().node = Some(node);
    Ok(())
}

/// A literal argument node. A special node. It doesn't output any value. It's more like a command branch carrier
#[pyclass(name = "Literal", module = "mcdreforged.command.builder.nodes.basic", extends = PyEntryNode, subclass)]
pub struct PyLiteral;

#[pymethods]
impl PyLiteral {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyAbstractNode::default()).add_subclass(PyEntryNode).add_subclass(Self)
    }

    /// Create a literal node from a str, or from an iterable of str
    fn __init__(slf: &Bound<'_, Self>, literal: &Bound<'_, PyAny>) -> PyResult<()> {
        let literals = literals_from_py(literal)?;
        let node = Literal::try_of(literals.iter().map(String::as_str)).map_err(PyTypeError::new_err)?;
        set_node(slf.as_any(), node.into())
    }

    /// The texts that the node accepts
    #[getter]
    fn literals<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PySet>> {
        literal_set(slf.py(), &node_of(slf.as_any())?)
    }
}

/// A literal node that counts how many times it is visited, and stores the count in the context under the counter key
#[pyclass(name = "CountingLiteral", module = "mcdreforged.command.builder.nodes.special", extends = PyLiteral, subclass)]
pub struct PyCountingLiteral;

#[pymethods]
impl PyCountingLiteral {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyAbstractNode::default()).add_subclass(PyEntryNode).add_subclass(PyLiteral).add_subclass(Self)
    }

    fn __init__(slf: &Bound<'_, Self>, literal: &Bound<'_, PyAny>, counter_key: &str) -> PyResult<()> {
        let literals = literals_from_py(literal)?;
        let node = CountingLiteral::try_of(literals.iter().map(String::as_str), counter_key).map_err(PyTypeError::new_err)?;
        set_node(slf.as_any(), node.into())
    }

    #[getter]
    fn counter_key(slf: &Bound<'_, Self>) -> PyResult<Option<String>> {
        Ok(node_of(slf.as_any())?.counter_key().map(str::to_string))
    }
}

/// Make the node of an argument node object.
///
/// An object of exactly a class of MCDR gets the node of the argument type. An object of a class of a plugin
/// gets a node that parses with `parse` of the object, beside the node of the argument type of the class of MCDR that it inherits
fn init_argument(
    slf: &Bound<'_, PyAny>,
    name: &str,
    arg_type: Option<ArgumentType>,
    exact: bool,
    accumulate: Option<&Bound<'_, PyAny>>,
    metavar: Option<String>,
) -> PyResult<()> {
    let py = slf.py();
    let builtin = arg_type.map(|arg_type| Node::new_argument(name, arg_type));
    let (node, base) = match (builtin, exact) {
        (Some(node), true) => (node, None),
        (builtin, _) => {
            let object = py.import("weakref")?.getattr("ref")?.call1((slf,))?.unbind();
            let argument = PythonArgument { object, type_name: type_name(slf) };
            (CustomArgumentNode::new(name, Arc::new(argument)).into(), builtin)
        }
    };
    if accumulate.is_some_and(|accumulate| accumulate.is_truthy().unwrap_or(false)) {
        node.set_accumulate(true);
    }
    node.set_metavar(metavar);
    let mut this = slf.cast::<PyAbstractNode>()?.borrow_mut();
    this.custom = base.is_some() || !exact;
    this.node = Some(node);
    this.base = base;
    Ok(())
}

/// An argument node class: what it is created with is the name of the argument, with `accumulate` and `metavar`
macro_rules! argument_class {
    (
        $(#[$doc:meta])*
        $class:ident, $name:tt, $parent:ty, $arg_type:expr, [$($chain:expr),*]
        $(, { $($methods:tt)* })?
    ) => {
        $(#[$doc])*
        #[pyclass(name = $name, module = "mcdreforged.command.builder.nodes.arguments", extends = $parent, subclass)]
        pub struct $class;

        #[pymethods]
        impl $class {
            #[new]
            #[pyo3(signature = (*_args, **_kwargs))]
            fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
                PyClassInitializer::from(PyAbstractNode::default())$(.add_subclass($chain))*.add_subclass(Self)
            }

            #[pyo3(signature = (name, *, accumulate=None, metavar=None))]
            fn __init__(
                slf: &Bound<'_, Self>,
                name: &str,
                accumulate: Option<&Bound<'_, PyAny>>,
                metavar: Option<String>,
            ) -> PyResult<()> {
                let exact = slf.get_type().is(slf.py().get_type::<Self>());
                init_argument(slf.as_any(), name, $arg_type, exact, accumulate, metavar)
            }

            $($($methods)*)?
        }
    };
}

/// Argument node is an abstract base class for all nodes which store parsed values
#[pyclass(name = "ArgumentNode", module = "mcdreforged.command.builder.nodes.basic", extends = PyAbstractNode, subclass)]
pub struct PyArgumentNode;

#[pymethods]
impl PyArgumentNode {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyAbstractNode::default()).add_subclass(Self)
    }

    #[pyo3(signature = (name, *, accumulate=None, metavar=None))]
    fn __init__(
        slf: &Bound<'_, Self>,
        name: &str,
        accumulate: Option<&Bound<'_, PyAny>>,
        metavar: Option<String>,
    ) -> PyResult<()> {
        init_argument(slf.as_any(), name, None, false, accumulate, metavar)
    }

    /// The name of the node, which is the key used in storing parsed value in context
    fn get_name(slf: &Bound<'_, Self>) -> PyResult<String> {
        Ok(node_of(slf.as_any())?.get_name().unwrap_or_default().to_string())
    }
}

argument_class!(
    /// The base class of the number related argument nodes: the range of the parsed number value can be restricted
    PyNumberNode,
    "NumberNode",
    PyArgumentNode,
    None,
    [PyArgumentNode],
    {
        /// Set the lower boundary of the value range restriction to `min_value`
        fn at_min<'py>(slf: Bound<'py, Self>, min_value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
            let min_value = number_from_py(min_value)?;
            each_node(slf.as_any(), |node| node.set_value_range(Some(min_value), None))?;
            Ok(slf)
        }

        /// Set the higher boundary of the value range restriction to `max_value`
        fn at_max<'py>(slf: Bound<'py, Self>, max_value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
            let max_value = number_from_py(max_value)?;
            each_node(slf.as_any(), |node| node.set_value_range(None, Some(max_value)))?;
            Ok(slf)
        }

        /// Set the lower and the higher boundary of the value range restriction at the same time
        fn in_range<'py>(
            slf: Bound<'py, Self>,
            min_value: &Bound<'py, PyAny>,
            max_value: &Bound<'py, PyAny>,
        ) -> PyResult<Bound<'py, Self>> {
            let (min_value, max_value) = (number_from_py(min_value)?, number_from_py(max_value)?);
            each_node(slf.as_any(), |node| node.set_value_range(Some(min_value), Some(max_value)))?;
            Ok(slf)
        }
    }
);
argument_class!(
    /// An Integer, or a float argument. It can be considered as the union of `Integer` and `Float`
    PyNumber,
    "Number",
    PyNumberNode,
    Some(ArgumentType::Number),
    [PyArgumentNode, PyNumberNode]
);
argument_class!(
    /// An integer argument
    PyInteger,
    "Integer",
    PyNumberNode,
    Some(ArgumentType::Integer),
    [PyArgumentNode, PyNumberNode]
);
argument_class!(
    /// A float argument
    PyFloatNode,
    "Float",
    PyNumberNode,
    Some(ArgumentType::Float),
    [PyArgumentNode, PyNumberNode]
);
argument_class!(
    /// The base class of the text related argument nodes: the length range of the parsed text can be restricted
    PyTextNode,
    "TextNode",
    PyArgumentNode,
    None,
    [PyArgumentNode],
    {
        /// Set the lower boundary of the length range restriction to `min_length`
        fn at_min_length<'py>(slf: Bound<'py, Self>, min_length: usize) -> PyResult<Bound<'py, Self>> {
            each_node(slf.as_any(), |node| node.set_length_range(Some(min_length), None))?;
            Ok(slf)
        }

        /// Set the higher boundary of the length range restriction to `max_length`
        fn at_max_length<'py>(slf: Bound<'py, Self>, max_length: usize) -> PyResult<Bound<'py, Self>> {
            each_node(slf.as_any(), |node| node.set_length_range(None, Some(max_length)))?;
            Ok(slf)
        }

        /// Set the lower and the higher boundary of the length range restriction at the same time
        fn in_length_range<'py>(slf: Bound<'py, Self>, min_length: usize, max_length: usize) -> PyResult<Bound<'py, Self>> {
            each_node(slf.as_any(), |node| node.set_length_range(Some(min_length), Some(max_length)))?;
            Ok(slf)
        }
    }
);
argument_class!(
    /// A text argument with no space character. Just like a single word
    PyText,
    "Text",
    PyTextNode,
    Some(ArgumentType::Text),
    [PyArgumentNode, PyTextNode]
);
argument_class!(
    /// A text argument with support for the quote characters: with them it can contain space characters
    PyQuotableText,
    "QuotableText",
    PyText,
    Some(ArgumentType::QuotableText),
    [PyArgumentNode, PyTextNode, PyText],
    {
        #[classattr]
        const QUOTE_CHAR: &'static str = "\"";

        #[classattr]
        const ESCAPE_CHAR: &'static str = "\\";

        /// Accept an empty quoted text, i.e. `""`
        fn allow_empty<'py>(slf: Bound<'py, Self>) -> PyResult<Bound<'py, Self>> {
            each_node(slf.as_any(), Node::set_empty_allowed)?;
            Ok(slf)
        }

        #[getter]
        fn empty_allowed(slf: &Bound<'_, Self>) -> PyResult<bool> {
            Ok(node_of(slf.as_any())?.is_empty_allowed())
        }
    }
);
argument_class!(
    /// A greedy text argument, which will consume all remaining input
    PyGreedyText,
    "GreedyText",
    PyTextNode,
    Some(ArgumentType::GreedyText),
    [PyArgumentNode, PyTextNode]
);
argument_class!(
    /// A simple boolean argument, only accepts `true` and `false`. Case is ignored
    PyBoolean,
    "Boolean",
    PyArgumentNode,
    Some(ArgumentType::Boolean),
    [PyArgumentNode]
);

/// A node associating with an Enum class for reading an enum value of the given class
#[pyclass(name = "Enumeration", module = "mcdreforged.command.builder.nodes.arguments", extends = PyArgumentNode, subclass)]
pub struct PyEnumeration;

#[pymethods]
impl PyEnumeration {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyAbstractNode::default()).add_subclass(PyArgumentNode).add_subclass(Self)
    }

    #[pyo3(signature = (name, enum_class, *, accumulate=None, metavar=None))]
    fn __init__(
        slf: &Bound<'_, Self>,
        name: &str,
        enum_class: &Bound<'_, PyAny>,
        accumulate: Option<&Bound<'_, PyAny>>,
        metavar: Option<String>,
    ) -> PyResult<()> {
        // the names of the enum, with its aliases
        let mut variants: Vec<(String, ArgValue)> = Vec::new();
        for item in enum_class.getattr("__members__")?.call_method0("items")?.try_iter()? {
            let (name, member): (String, Bound<'_, PyAny>) = item?.extract()?;
            variants.push((name, ArgValue::object(member.unbind())));
        }
        let enum_name: String = enum_class.getattr("__name__")?.extract()?;
        let exact = slf.get_type().is(slf.py().get_type::<Self>());
        init_argument(slf.as_any(), name, Some(ArgumentType::Enumeration { enum_name, variants }), exact, accumulate, metavar)?;
        slf.as_any().cast::<PyAbstractNode>()?.borrow_mut().enum_class = Some(enum_class.clone().unbind());
        Ok(())
    }
}

// ------------------------------------------------
//           Executions and suggestions
// ------------------------------------------------

/// The callback of a command, and the context to run it with
#[pyclass(name = "CommandExecution", module = "mcdreforged.command.builder.common", frozen)]
pub struct PyCommandExecution {
    execution: CommandExecution,
}

#[pymethods]
impl PyCommandExecution {
    #[getter]
    fn context<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        context_to_py(py, &self.execution.context)
    }

    #[getter]
    fn scheduled_callback(&self) -> PyScheduledCallback {
        PyScheduledCallback { execution: self.execution.clone() }
    }
}

/// The callback of a command that is to run
#[pyclass(name = "ScheduledCallback", module = "mcdreforged.command.builder.callback", frozen)]
pub struct PyScheduledCallback {
    execution: CommandExecution,
}

#[pymethods]
impl PyScheduledCallback {
    /// Run the command callback
    #[pyo3(signature = (invoker=None))]
    fn invoke(&self, py: Python<'_>, invoker: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        let _ = invoker;
        self.execution.invoke().map_err(|error| callback_error_to_py(py, error))
    }
}

/// A suggestion of what can be input next in a command
#[pyclass(name = "CommandSuggestion", module = "mcdreforged.command.builder.common", frozen, eq, hash)]
#[derive(PartialEq, Eq, Hash)]
pub struct PyCommandSuggestion {
    inner: CommandSuggestion,
}

#[pymethods]
impl PyCommandSuggestion {
    #[new]
    fn py_new(command_read: &str, suggest_segment: &str) -> Self {
        Self { inner: CommandSuggestion::new(command_read, suggest_segment) }
    }

    #[getter]
    fn command(&self) -> String {
        self.inner.command()
    }

    #[getter]
    fn existed_input(&self) -> &str {
        self.inner.existed_input()
    }

    #[getter]
    fn suggest_input(&self) -> &str {
        self.inner.suggest_input()
    }

    fn __str__(&self) -> String {
        self.inner.to_string()
    }
}

// ------------------------------------------------
//                      Tools
// ------------------------------------------------

/// What a node definition does to the nodes that it makes
enum NodeProcessor {
    /// Call the function with the node
    Function(Py<PyAny>),
    /// Call the method of the node, with the arguments and with `handled`
    Method(&'static str, Vec<Py<PyAny>>, Option<bool>),
}

/// The definition of the nodes of a name of a `SimpleCommandBuilder`: how to make them, and what to do with them then
#[pyclass(name = "NodeDefinition", module = "mcdreforged.command.builder.tools", frozen)]
pub struct PyNodeDefinition {
    node_factory: Py<PyAny>,
    node_processors: Mutex<Vec<Arc<NodeProcessor>>>,
}

impl PyNodeDefinition {
    fn new(node_factory: Py<PyAny>) -> Self {
        Self { node_factory, node_processors: Mutex::default() }
    }

    fn add<'py>(slf: Bound<'py, Self>, processor: NodeProcessor) -> Bound<'py, Self> {
        slf.get().node_processors.lock().unwrap().push(Arc::new(processor));
        slf
    }

    fn create_node<'py>(&self, py: Python<'py>, node_name: &str) -> PyResult<Bound<'py, PyAny>> {
        let node = self.node_factory.bind(py).call1((node_name,))?;
        let processors: Vec<Arc<NodeProcessor>> = self.node_processors.lock().unwrap().clone();
        for processor in processors {
            match &*processor {
                NodeProcessor::Function(function) => drop(function.bind(py).call1((&node,))?),
                NodeProcessor::Method(name, args, handled) => {
                    let kwargs = PyDict::new(py);
                    if let Some(handled) = handled {
                        kwargs.set_item("handled", handled)?;
                    }
                    node.call_method(*name, PyTuple::new(py, args.iter().map(|arg| arg.clone_ref(py)))?, Some(&kwargs))?;
                }
            }
        }
        Ok(node)
    }
}

#[pymethods]
impl PyNodeDefinition {
    /// Add a post-process function for node creation
    fn post_process(slf: Bound<'_, Self>, post_processor: Py<PyAny>) -> Bound<'_, Self> {
        Self::add(slf, NodeProcessor::Function(post_processor))
    }

    /// See `AbstractNode.requires`
    #[pyo3(signature = (requirement, failure_message_getter=None))]
    fn requires(slf: Bound<'_, Self>, requirement: Py<PyAny>, failure_message_getter: Option<Py<PyAny>>) -> Bound<'_, Self> {
        let failure_message_getter = failure_message_getter.unwrap_or_else(|| slf.py().None());
        Self::add(slf, NodeProcessor::Method("requires", vec![requirement, failure_message_getter], None))
    }

    /// See `AbstractNode.precondition`
    fn precondition(slf: Bound<'_, Self>, precondition: Py<PyAny>) -> Bound<'_, Self> {
        // like upstream, the node gets it as a requirement
        Self::add(slf, NodeProcessor::Method("requires", vec![precondition], None))
    }

    /// See `AbstractNode.suggests`
    fn suggests(slf: Bound<'_, Self>, suggestion: Py<PyAny>) -> Bound<'_, Self> {
        Self::add(slf, NodeProcessor::Method("suggests", vec![suggestion], None))
    }

    /// See `AbstractNode.on_error`
    #[pyo3(signature = (error_type, handler, *, handled=false))]
    fn on_error(slf: Bound<'_, Self>, error_type: Py<PyAny>, handler: Py<PyAny>, handled: bool) -> Bound<'_, Self> {
        Self::add(slf, NodeProcessor::Method("on_error", vec![error_type, handler], Some(handled)))
    }

    /// See `AbstractNode.on_child_error`
    #[pyo3(signature = (error_type, handler, *, handled=false))]
    fn on_child_error(slf: Bound<'_, Self>, error_type: Py<PyAny>, handler: Py<PyAny>, handled: bool) -> Bound<'_, Self> {
        Self::add(slf, NodeProcessor::Method("on_child_error", vec![error_type, handler], Some(handled)))
    }
}

/// `SimpleCommandBuilder.Error`
static BUILDER_ERROR: PyOnceLock<Py<PyType>> = PyOnceLock::new();

fn builder_error(py: Python<'_>, message: String) -> PyErr {
    match BUILDER_ERROR.get(py) {
        Some(class) => PyErr::from_type(class.bind(py).clone(), message),
        None => PyRuntimeError::new_err(message),
    }
}

/// A tool class for creating simple commands
#[pyclass(name = "SimpleCommandBuilder", module = "mcdreforged.command.builder.tools", subclass, dict)]
#[derive(Default)]
pub struct PySimpleCommandBuilder {
    commands: IndexMap<String, Py<PyAny>>,
    literals: HashMap<String, Py<PyNodeDefinition>>,
    arguments: HashMap<String, Py<PyNodeDefinition>>,
    build_cache: Option<Vec<Py<PyAny>>>,
}

fn is_arg(node_name: &str) -> bool {
    node_name.starts_with('<') && node_name.ends_with('>')
}

impl PySimpleCommandBuilder {
    fn locate_or_create_child<'py>(
        parent: &Bound<'py, PyAny>,
        node_name: &str,
        literals: &HashMap<String, Py<PyNodeDefinition>>,
        arguments: &HashMap<String, Py<PyNodeDefinition>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = parent.py();
        for child in parent.call_method0("get_children")?.try_iter()? {
            let child = child?;
            let found = if child.is_instance_of::<PyLiteral>() {
                node_of(&child)?.literals().iter().any(|literal| literal == node_name)
            } else if child.is_instance_of::<PyArgumentNode>() {
                format!("<{}>", child.call_method0("get_name")?.extract::<String>()?) == node_name
            } else {
                return Err(PyTypeError::new_err(format!("Unexpected node type {}", child.get_type().repr()?)));
            };
            if found {
                return Ok(child);
            }
        }
        let child = if is_arg(node_name) {
            let Some(definition) = arguments.get(node_name) else {
                return Err(builder_error(py, format!("Undefined arg {node_name}")));
            };
            definition.get().create_node(py, &node_name[1..node_name.len() - 1])?
        } else {
            match literals.get(node_name) {
                Some(definition) => definition.get().create_node(py, node_name)?,
                None => py.get_type::<PyLiteral>().call1((node_name,))?,
            }
        };
        parent.call_method1("then", (&child,))?;
        Ok(child)
    }

    fn build_nodes(slf: &Bound<'_, Self>, use_cache: bool) -> PyResult<Vec<Py<PyAny>>> {
        let py = slf.py();
        let (commands, literals, arguments) = {
            let this = slf.borrow();
            if let (true, Some(cache)) = (use_cache, &this.build_cache) {
                return Ok(cache.iter().map(|node| node.clone_ref(py)).collect());
            }
            let commands: Vec<(String, Py<PyAny>)> =
                this.commands.iter().map(|(command, callback)| (command.clone(), callback.clone_ref(py))).collect();
            let clone = |definitions: &HashMap<String, Py<PyNodeDefinition>>| -> HashMap<String, Py<PyNodeDefinition>> {
                definitions.iter().map(|(name, definition)| (name.clone(), definition.clone_ref(py))).collect()
            };
            (commands, clone(&this.literals), clone(&this.arguments))
        };
        let root = py.get_type::<PyLiteral>().call1(("#TEMP",))?;
        for (command, callback) in commands {
            let mut node = root.clone();
            for segment in command.split(' ').filter(|segment| !segment.is_empty()) {
                node = Self::locate_or_create_child(&node, segment, &literals, &arguments)?;
            }
            node.call_method1("runs", (callback,))?;
        }
        let nodes: Vec<Py<PyAny>> = root.call_method0("get_children")?.extract()?;
        slf.borrow_mut().build_cache = Some(nodes.iter().map(|node| node.clone_ref(py)).collect());
        Ok(nodes)
    }
}

#[pymethods]
impl PySimpleCommandBuilder {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self::default()
    }

    /// Define a command and its callback. Without the callback, it gives a decorator that takes the callback
    #[pyo3(signature = (command, callback=None))]
    fn command(slf: &Bound<'_, Self>, command: String, callback: Option<Py<PyAny>>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        if let Some(callback) = callback {
            let mut this = slf.borrow_mut();
            this.commands.insert(command, callback);
            this.build_cache = None;
            return Ok(py.None());
        }
        // decorator mode
        let builder = slf.clone().unbind();
        let decorator = move |args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>| -> PyResult<Py<PyAny>> {
            let func = args.get_item(0)?;
            builder.bind(args.py()).call_method1("command", (command.as_str(), &func))?;
            Ok(func.unbind())
        };
        Ok(PyCFunction::new_closure(py, None, None, decorator)?.into_any().unbind())
    }

    /// Define an argument node for an argument name. `node_factory` makes the node from the name, e.g. the class `Integer`
    fn arg(slf: &Bound<'_, Self>, arg_name: String, node_factory: Py<PyAny>) -> PyResult<Py<PyNodeDefinition>> {
        let arg_name = if is_arg(&arg_name) { arg_name } else { format!("<{arg_name}>") };
        let definition = Py::new(slf.py(), PyNodeDefinition::new(node_factory))?;
        let mut this = slf.borrow_mut();
        this.arguments.insert(arg_name, definition.clone_ref(slf.py()));
        this.build_cache = None;
        Ok(definition)
    }

    /// Define a literal node for a literal name. `node_factory` makes the node from the name, which is `Literal` by default
    #[pyo3(signature = (literal_name, node_factory=None))]
    fn literal(slf: &Bound<'_, Self>, literal_name: String, node_factory: Option<Py<PyAny>>) -> PyResult<Py<PyNodeDefinition>> {
        let py = slf.py();
        let node_factory = node_factory.unwrap_or_else(|| py.get_type::<PyLiteral>().into_any().unbind());
        let definition = Py::new(py, PyNodeDefinition::new(node_factory))?;
        let mut this = slf.borrow_mut();
        this.literals.insert(literal_name, definition.clone_ref(py));
        this.build_cache = None;
        Ok(definition)
    }

    /// Build the command trees: the root nodes of them
    #[pyo3(signature = (*, use_cache=true))]
    fn build(slf: &Bound<'_, Self>, use_cache: bool) -> PyResult<Vec<Py<PyAny>>> {
        Self::build_nodes(slf, use_cache)
    }

    /// Clean the build cache
    fn clean_cache(&mut self) {
        self.build_cache = None;
    }

    /// A helper method for the lazyman, to build with the method `build` and register built commands to MCDR
    fn register(slf: &Bound<'_, Self>, server: &Bound<'_, PyAny>) -> PyResult<()> {
        for node in Self::build_nodes(slf, true)? {
            let node = node.bind(slf.py());
            if !node.is_instance_of::<PyLiteral>() {
                return Err(builder_error(
                    slf.py(),
                    format!("Not-literal root node {} is not supported", node.get_type().repr()?),
                ));
            }
            server.call_method1("register_command", (node,))?;
        }
        Ok(())
    }

    /// Add all built nodes to the given node
    fn add_children_for(slf: &Bound<'_, Self>, parent_node: &Bound<'_, PyAny>) -> PyResult<()> {
        for node in Self::build_nodes(slf, true)? {
            parent_node.call_method1("then", (node,))?;
        }
        Ok(())
    }

    /// A helper method for the lazyman, to build with the method `build` and print the built command trees
    fn print_tree(slf: &Bound<'_, Self>, line_writer: &Bound<'_, PyAny>) -> PyResult<()> {
        for node in Self::build_nodes(slf, true)? {
            node.bind(slf.py()).call_method1("print_tree", (line_writer,))?;
        }
        Ok(())
    }
}

// ------------------------------------------------
//                 The utilities
// ------------------------------------------------

#[pyfunction]
fn remove_divider_prefix(text: &str) -> String {
    utils::remove_divider_prefix(text).to_string()
}

#[pyfunction]
fn get_element(text: &str) -> String {
    utils::get_element(text).to_string()
}

#[pyfunction]
fn get_int(text: &str) -> (Option<i64>, usize) {
    (utils::get_int(text).0, utils::get_element(text).chars().count())
}

#[pyfunction]
fn get_float(text: &str) -> (Option<f64>, usize) {
    (utils::get_float(text).0, utils::get_element(text).chars().count())
}

// ------------------------------------------------
//                    The modules
// ------------------------------------------------

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let py = modules.py();
    modules.run(EXCEPTION, include_str!("prelude/command_exception.py"))?;
    modules.run(COMMON, include_str!("prelude/command_common.py"))?;
    modules.run(CALLBACK, include_str!("prelude/command_callback.py"))?;
    modules.run(TOOLS, include_str!("prelude/command_tools.py"))?;
    modules.run("mcdreforged.utils.types.message", include_str!("prelude/utils_types_message.py"))?;

    modules.add_class::<PyCommandExecution>(COMMON)?;
    modules.add_class::<PyCommandSuggestion>(COMMON)?;
    modules.add_class::<PyScheduledCallback>(CALLBACK)?;

    modules.add_class::<PyAbstractNode>(BASIC)?;
    modules.add_class::<PyEntryNode>(BASIC)?;
    modules.add_class::<PyLiteral>(BASIC)?;
    modules.add_class::<PyArgumentNode>(BASIC)?;
    modules.add_class::<PyCountingLiteral>(SPECIAL)?;
    modules.add_class::<PyNumberNode>(ARGUMENTS)?;
    modules.add_class::<PyNumber>(ARGUMENTS)?;
    modules.add_class::<PyInteger>(ARGUMENTS)?;
    modules.add_class::<PyFloatNode>(ARGUMENTS)?;
    modules.add_class::<PyTextNode>(ARGUMENTS)?;
    modules.add_class::<PyText>(ARGUMENTS)?;
    modules.add_class::<PyQuotableText>(ARGUMENTS)?;
    modules.add_class::<PyGreedyText>(ARGUMENTS)?;
    modules.add_class::<PyBoolean>(ARGUMENTS)?;
    modules.add_class::<PyEnumeration>(ARGUMENTS)?;

    modules.add_class::<PyNodeDefinition>(TOOLS)?;
    modules.add_class::<PySimpleCommandBuilder>(TOOLS)?;
    let error = PyErr::new_type(py, c"mcdreforged.command.builder.tools.Error", None, None, None)?;
    py.get_type::<PySimpleCommandBuilder>().setattr("Error", &error)?;
    let _ = BUILDER_ERROR.set(py, error);

    let utils_module = modules.module(UTILS)?;
    utils_module.add("DIVIDER", utils::DIVIDER)?;
    utils_module.add_function(wrap_pyfunction!(remove_divider_prefix, &utils_module)?)?;
    utils_module.add_function(wrap_pyfunction!(get_element, &utils_module)?)?;
    utils_module.add_function(wrap_pyfunction!(get_int, &utils_module)?)?;
    utils_module.add_function(wrap_pyfunction!(get_float, &utils_module)?)?;

    let api = "mcdreforged.api.command";
    modules.export(BASIC, api, &["AbstractNode", "ArgumentNode", "Literal"], true)?;
    modules.export(
        ARGUMENTS,
        api,
        &["Number", "Integer", "Float", "Text", "QuotableText", "GreedyText", "Boolean", "Enumeration"],
        true,
    )?;
    modules.export(SPECIAL, api, &["CountingLiteral"], true)?;
    let errors = [
        "CommandErrorBase",
        "IllegalNodeOperation",
        "CommandError",
        "UnknownCommand",
        "UnknownArgument",
        "UnknownRootArgument",
        "RequirementNotMet",
        "CommandSyntaxError",
        "IllegalArgument",
        "LiteralNotMatch",
        "AbstractOutOfRange",
        "NumberOutOfRange",
        "InvalidNumber",
        "InvalidInteger",
        "InvalidFloat",
        "TextLengthOutOfRange",
        "IllegalEscapesUsage",
        "UnclosedQuotedString",
        "EmptyText",
        "InvalidBoolean",
        "InvalidEnumeration",
    ];
    modules.export(EXCEPTION, api, &errors, true)?;
    modules.export(COMMON, api, &["CommandContext"], true)?;
    modules.add(api, "command_builder_util", &utils_module)?;
    modules.add(api, "command_builder_utils", &utils_module)?;
    modules.get(api, "__all__")?.call_method1("extend", (["command_builder_util", "command_builder_utils"],))?;
    modules.export(COMMON, api, &["ParseResult"], true)?;
    modules.export(TOOLS, api, &["SimpleCommandBuilder", "NodeDefinition", "Requirements"], true)?;
    Ok(())
}
