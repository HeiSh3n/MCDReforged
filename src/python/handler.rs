//! The server handlers for python. Port of the python side of `mcdreforged/handler/`.
//!
//! The handler classes are the base classes of the handlers of plugins, so their methods call each other
//! like the ones of upstream do: through the python object, where a class of a plugin can step in.
//! What does not go through the object is done by the handlers of rust

use std::sync::{Arc, LazyLock};

use pyo3::exceptions::{PyNotImplementedError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyList, PyString, PyTuple, PyType};

use super::info::{info_from_py, info_to_py, server_information_from_py, server_information_to_py};
use super::rtext::{json_format_to_py, message_from_py, message_to_py};
use super::{Modules, PythonError};
use crate::handler::abstract_server_handler as base;
use crate::handler::basic::BasicHandler;
use crate::handler::minecraft::{self, MinecraftHandler};
use crate::handler::proxy::{self, BungeecordHandler, VelocityHandler};
use crate::handler::server_handler::ServerHandler;
use crate::info_reactor::info::Info;
use crate::info_reactor::server_information::ServerInformation;
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::MessageText;
use crate::utils::string_utils;

const SERVER_HANDLER: &str = "mcdreforged.handler.server_handler";
const ABSTRACT_SERVER_HANDLER: &str = "mcdreforged.handler.abstract_server_handler";
const IMPL: &str = "mcdreforged.handler.impl";
const ABSTRACT_MINECRAFT_HANDLER: &str = "mcdreforged.handler.impl.abstract_minecraft_handler";

// The handlers of rust that find things in an info. The player names are validated by the python object instead
static STANDARD: LazyLock<MinecraftHandler> =
    LazyLock::new(|| MinecraftHandler::vanilla().with_name_validator(Arc::new(|_| true)));
static BETA18: LazyLock<MinecraftHandler> = LazyLock::new(|| MinecraftHandler::beta18().with_name_validator(Arc::new(|_| true)));
static BUNGEECORD: LazyLock<BungeecordHandler> = LazyLock::new(BungeecordHandler::bungeecord);
static WATERFALL: LazyLock<BungeecordHandler> = LazyLock::new(BungeecordHandler::waterfall);
static VELOCITY: LazyLock<VelocityHandler> = LazyLock::new(VelocityHandler::new);

fn not_implemented<T>() -> PyResult<T> {
    Err(PyNotImplementedError::new_err(""))
}

fn re_compile<'py>(py: Python<'py>, pattern: &str) -> PyResult<Bound<'py, PyAny>> {
    py.import("re")?.call_method1("compile", (pattern,))
}

/// The name if the python object says that it is a valid player name
fn validated(slf: &Bound<'_, PyAny>, name: Option<String>) -> PyResult<Option<String>> {
    match name {
        Some(name) if slf.call_method1("validate_player_name", (&name,))?.is_truthy()? => Ok(Some(name)),
        _ => Ok(None),
    }
}

/// The regex of a format of the `parse` library, which upstream accepts as a parsing formatter
// ponytail: fields with a name, and the types d / w / W / s / S / D. The rest of a format spec matches any text;
// a regex pattern object is what to give for more
fn parse_format_to_regex(format: &str) -> String {
    let mut regex = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' | '}' if chars.peek() == Some(&c) => {
                chars.next();
                regex.push('\\');
                regex.push(c);
            }
            '{' => {
                let field: String = chars.by_ref().take_while(|c| *c != '}').collect();
                let (name, spec) = field.split_once(':').unwrap_or((&field, ""));
                let pattern = match spec.chars().last() {
                    Some('d') => r"[-+]?\d+",
                    Some('w') => r"\w+",
                    Some('W') => r"\W+",
                    Some('s') => r"\s+",
                    Some('S') => r"\S+",
                    Some('D') => r"\D+",
                    _ => ".+?",
                };
                let is_name = !name.is_empty()
                    && !name.starts_with(|c: char| c.is_ascii_digit())
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_');
                regex.push_str(&if is_name { format!("(?P<{name}>{pattern})") } else { format!("({pattern})") });
            }
            c => regex.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    regex
}

/// The parsers of what a `get_xxx_parsing_formatter` method gives: a text or a regex pattern, or some of them
fn compile_formatters<'py>(formatters: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let py = formatters.py();
    let compile = |formatter: Bound<'py, PyAny>| -> PyResult<Bound<'py, PyAny>> {
        match formatter.cast::<PyString>() {
            // like the parser of the `parse` library, it does not care about the case
            Ok(format) => py
                .import("re")?
                .call_method1("compile", (parse_format_to_regex(&format.to_string()), py.import("re")?.getattr("IGNORECASE")?)),
            Err(_) => Ok(formatter),
        }
    };
    if formatters.is_instance_of::<PyString>() || formatters.hasattr("fullmatch")? {
        return Ok(vec![compile(formatters.clone())?]);
    }
    formatters.try_iter()?.map(|formatter| compile(formatter?)).collect()
}

/// The parsers of a handler class. Like upstream, what the class gives is asked for once
fn parsers_of<'py>(cls: &Bound<'py, PyAny>, kind: &str, method: &str) -> PyResult<Vec<Bound<'py, PyAny>>> {
    static CACHE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let py = cls.py();
    let cache = CACHE.get_or_try_init(py, || -> PyResult<Py<PyAny>> {
        Ok(py.import("weakref")?.getattr("WeakKeyDictionary")?.call0()?.unbind())
    })?;
    let cache = cache.bind(py);
    let of_class = cache.call_method1("get", (cls,))?;
    let of_class = if of_class.is_none() {
        let of_class = PyDict::new(py);
        cache.set_item(cls, &of_class)?;
        of_class
    } else {
        of_class.cast_into::<PyDict>()?
    };
    if let Some(parsers) = of_class.get_item(kind)? {
        return parsers.extract();
    }
    let parsers = compile_formatters(&cls.call_method0(method)?)?;
    of_class.set_item(kind, PyList::new(py, &parsers)?)?;
    Ok(parsers)
}

// ------------------------------------------------
//                  ServerHandler
// ------------------------------------------------

/// The interface class for server handler: the base class of all the handler classes
#[pyclass(name = "ServerHandler", module = "mcdreforged.handler.server_handler", subclass, dict)]
pub struct PyServerHandler;

impl PyServerHandler {
    fn init() -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyServerHandler)
    }
}

#[pymethods]
impl PyServerHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    /// The name of the server handler. The name is used as the identifier of this server handler in MCDR configuration
    fn get_name(&self) -> PyResult<String> {
        not_implemented()
    }

    /// The command to stop the server
    fn get_stop_command(&self) -> PyResult<String> {
        not_implemented()
    }

    /// The command to send a message to a target
    fn get_send_message_command(
        &self,
        _target: &Bound<'_, PyAny>,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        not_implemented()
    }

    /// The command to broadcast a message in the server
    fn get_broadcast_message_command(
        &self,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        not_implemented()
    }

    /// A parsing preprocessor. Invoked before any parsing operation
    fn pre_parse_server_stdout(&self, _text: &Bound<'_, PyAny>) -> PyResult<String> {
        not_implemented()
    }

    /// Parse console input
    fn parse_console_command(&self, _text: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        not_implemented()
    }

    /// Main parsing operation. Parse a string from the stdout of the server and output a parsed info
    fn parse_server_stdout(&self, _text: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        not_implemented()
    }

    /// Check if the info indicating a player joined message. If it is, returns the name of the player, otherwise returns None
    fn parse_player_joined(&self, _info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        not_implemented()
    }

    /// Check if the info indicates a player left message. If it is, returns the name of the player, otherwise returns None
    fn parse_player_left(&self, _info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        not_implemented()
    }

    /// Check if the info contains a server version message. If it is, returns server version, otherwise returns None
    fn parse_server_version(&self, _info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        not_implemented()
    }

    /// Check if the info contains the address which the server is listening on.
    /// If it is, returns the ip and the port, otherwise returns None
    fn parse_server_address(&self, _info: &Bound<'_, PyAny>) -> PyResult<Option<(String, u32)>> {
        not_implemented()
    }

    /// Check if the info indicates a server startup message
    fn test_server_startup_done(&self, _info: &Bound<'_, PyAny>) -> PyResult<bool> {
        not_implemented()
    }

    /// Check if rcon has started
    fn test_rcon_started(&self, _info: &Bound<'_, PyAny>) -> PyResult<bool> {
        not_implemented()
    }

    /// Check if the server is stopping
    fn test_server_stopping(&self, _info: &Bound<'_, PyAny>) -> PyResult<bool> {
        not_implemented()
    }

    /// Check if the given player name is valid
    fn validate_player_name(&self, _name: &Bound<'_, PyAny>) -> PyResult<bool> {
        not_implemented()
    }
}

/// A handler class, which is nothing but its place in the class tree
macro_rules! handler_class {
    ($(#[$doc:meta])* $class:ident, $name:literal, $module:literal, $base:ident) => {
        $(#[$doc])*
        #[pyclass(name = $name, module = $module, extends = $base, subclass)]
        pub struct $class;

        impl $class {
            fn init() -> PyClassInitializer<Self> {
                $base::init().add_subclass(Self)
            }
        }
    };
}

/// A handler class that differs from its base class in the format of what it parses
macro_rules! format_handler_class {
    ($(#[$doc:meta])* $class:ident, $name:literal, $module:literal, $base:ident, $content:expr $(, $player_message:expr)?) => {
        handler_class!($(#[$doc])* $class, $name, $module, $base);

        #[pymethods]
        impl $class {
            #[new]
            #[pyo3(signature = (*_args, **_kwargs))]
            fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
                Self::init()
            }

            #[classmethod]
            fn get_content_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
                re_compile(cls.py(), $content)
            }

            $(
                #[classmethod]
                fn get_player_message_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Vec<Bound<'py, PyAny>>> {
                    Ok(vec![re_compile(cls.py(), $player_message)?])
                }
            )?
        }
    };
}

// ------------------------------------------------
//               AbstractServerHandler
// ------------------------------------------------

handler_class!(
    /// The abstract base class for server handler, with some common implementations
    PyAbstractServerHandler,
    "AbstractServerHandler",
    "mcdreforged.handler.abstract_server_handler",
    PyServerHandler
);

#[pymethods]
impl PyAbstractServerHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    fn get_name(slf: &Bound<'_, Self>) -> PyResult<String> {
        Ok(string_utils::hump_to_underline(&slf.get_type().name()?.to_string()))
    }

    fn pre_parse_server_stdout(&self, text: String) -> String {
        text
    }

    fn parse_console_command(&self, py: Python<'_>, text: &Bound<'_, PyString>) -> PyResult<Py<PyAny>> {
        info_to_py(py, base::parse_console_command(&text.to_string()))
    }

    /// The raw parsed info object, which only has the source, the raw content and the content
    #[classmethod]
    #[pyo3(name = "_get_server_stdout_raw_result")]
    fn get_server_stdout_raw_result(cls: &Bound<'_, PyType>, text: &Bound<'_, PyString>) -> PyResult<Py<PyAny>> {
        info_to_py(cls.py(), base::get_server_stdout_raw_result(&text.to_string()))
    }

    /// Return a regex pattern or some of them, or :external:`parse` formatter strings, for the content parsing
    #[classmethod]
    fn get_content_parsing_formatter(_cls: &Bound<'_, PyType>) -> PyResult<Py<PyAny>> {
        not_implemented()
    }

    /// A commonly used method to parse several generic elements from an un-parsed info object:
    /// ``hour``, ``min``, ``sec``, ``logging_level`` and ``content``
    #[classmethod]
    #[pyo3(name = "_content_parse")]
    fn content_parse(cls: &Bound<'_, PyType>, info: &Bound<'_, PyAny>) -> PyResult<()> {
        let content = info.getattr("content")?;
        if content.is_none() {
            return Err(PyValueError::new_err("info.content cannot be None"));
        }
        let mut parsed = None;
        for parser in parsers_of(cls.as_any(), "content", "get_content_parsing_formatter")? {
            let result = parser.call_method1("fullmatch", (&content,))?;
            if !result.is_none() {
                parsed = Some(result);
                break;
            }
        }
        let Some(parsed) = parsed else {
            return Err(PyValueError::new_err(format!("Unrecognized input: {}", content.str()?)));
        };
        let int = cls.py().import("builtins")?.getattr("int")?;
        info.setattr("hour", int.call1((parsed.get_item("hour")?,))?)?;
        info.setattr("min", int.call1((parsed.get_item("min")?,))?)?;
        info.setattr("sec", int.call1((parsed.get_item("sec")?,))?)?;
        info.setattr("logging_level", parsed.get_item("logging")?)?;
        info.setattr("content", parsed.get_item("content")?)?;
        Ok(())
    }

    fn parse_server_stdout<'py>(slf: &Bound<'py, Self>, text: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let info = slf.call_method1("_get_server_stdout_raw_result", (text,))?;
        slf.call_method1("_content_parse", (&info,))?;
        Ok(info)
    }

    fn validate_player_name(&self, name: &str) -> bool {
        base::validate_player_name(name)
    }
}

// ------------------------------------------------
//                   BasicHandler
// ------------------------------------------------

handler_class!(
    /// The basic plain handler, providing the minimum parsed information
    PyBasicHandler,
    "BasicHandler",
    "mcdreforged.handler.impl.basic_handler",
    PyServerHandler
);

#[pymethods]
impl PyBasicHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    fn get_name(&self) -> String {
        BasicHandler.get_name()
    }

    fn get_stop_command(&self) -> String {
        BasicHandler.get_stop_command()
    }

    fn get_send_message_command(
        &self,
        _target: &Bound<'_, PyAny>,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> Option<String> {
        None
    }

    fn get_broadcast_message_command(
        &self,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> Option<String> {
        None
    }

    fn pre_parse_server_stdout(&self, text: String) -> String {
        text
    }

    fn parse_console_command(&self, py: Python<'_>, text: &str) -> PyResult<Py<PyAny>> {
        info_to_py(py, BasicHandler.parse_console_command(text))
    }

    fn parse_server_stdout(&self, py: Python<'_>, text: &str) -> PyResult<Py<PyAny>> {
        info_to_py(py, BasicHandler.parse_server_stdout(text).map_err(PyValueError::new_err)?)
    }

    fn parse_player_joined(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_player_left(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_server_version(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_server_address(&self, _info: &Bound<'_, PyAny>) -> Option<(String, u32)> {
        None
    }

    fn test_server_startup_done(&self, _info: &Bound<'_, PyAny>) -> bool {
        false
    }

    fn test_rcon_started(&self, _info: &Bound<'_, PyAny>) -> bool {
        false
    }

    fn test_server_stopping(&self, _info: &Bound<'_, PyAny>) -> bool {
        false
    }

    fn validate_player_name(&self, name: &str) -> bool {
        BasicHandler.validate_player_name(name)
    }
}

// ------------------------------------------------
//             AbstractMinecraftHandler
// ------------------------------------------------

#[pyfunction]
#[pyo3(name = "_check_mc_version_ge")]
fn check_mc_version_ge(version_name: Option<&str>, min_release: (u64, u64, u64), min_snapshot: (u64, u64)) -> bool {
    minecraft::check_mc_version_ge(version_name, min_release, min_snapshot)
}

#[pyfunction]
#[pyo3(name = "_does_mc_version_has_execute_command")]
fn does_mc_version_has_execute_command(version_name: Option<&str>) -> bool {
    minecraft::does_mc_version_has_execute_command(version_name)
}

#[pyfunction]
#[pyo3(name = "_get_rtext_json_format")]
fn get_rtext_json_format<'py>(py: Python<'py>, version_name: Option<&str>) -> PyResult<Bound<'py, PyAny>> {
    json_format_to_py(py, minecraft::get_rtext_json_format(version_name))
}

fn optional_server_information(server_information: Option<&Bound<'_, PyAny>>) -> PyResult<Option<ServerInformation>> {
    server_information.filter(|information| !information.is_none()).map(server_information_from_py).transpose()
}

handler_class!(
    /// An abstract handler for Minecraft Java Edition servers
    PyAbstractMinecraftHandler,
    "AbstractMinecraftHandler",
    "mcdreforged.handler.impl.abstract_minecraft_handler",
    PyAbstractServerHandler
);

#[pymethods]
impl PyAbstractMinecraftHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    fn get_stop_command(&self) -> String {
        STANDARD.get_stop_command()
    }

    /// Return a list of regex patterns for parsing player message, e.g. ``<Steve> hello`` in vanilla
    #[classmethod]
    fn get_player_message_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Vec<Bound<'py, PyAny>>> {
        Ok(vec![re_compile(cls.py(), minecraft::VANILLA_PLAYER_MESSAGE)?])
    }

    /// A utility method to convert a message into a valid argument used in message sending command
    #[classmethod]
    #[pyo3(signature = (message, *, server_information=None))]
    fn format_message(
        _cls: &Bound<'_, PyType>,
        message: &Bound<'_, PyAny>,
        server_information: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<String> {
        let server_information = optional_server_information(server_information)?;
        Ok(minecraft::format_message(&message_from_py(message)?, server_information.as_ref()))
    }

    fn get_send_message_command(
        slf: &Bound<'_, Self>,
        target: &Bound<'_, PyAny>,
        message: &Bound<'_, PyAny>,
        server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        let version: Option<String> = server_information.getattr("version")?.extract()?;
        let kwargs = PyDict::new(slf.py());
        kwargs.set_item("server_information", server_information)?;
        let message = slf.call_method("format_message", (message,), Some(&kwargs))?;
        let command = format!("tellraw {} {}", target.str()?, message.str()?);
        if minecraft::does_mc_version_has_execute_command(version.as_deref()) {
            Ok(Some(format!("execute at @p run {command}")))
        } else {
            Ok(Some(command))
        }
    }

    fn get_broadcast_message_command<'py>(
        slf: &Bound<'py, Self>,
        message: &Bound<'py, PyAny>,
        server_information: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        slf.call_method1("get_send_message_command", ("@a", message, server_information))
    }

    #[classmethod]
    #[pyo3(name = "_get_server_stdout_raw_result")]
    fn get_server_stdout_raw_result(cls: &Bound<'_, PyType>, text: &Bound<'_, PyString>) -> PyResult<Py<PyAny>> {
        let mut info = base::get_server_stdout_raw_result(&text.to_string());
        // Minecraft <= 1.12.x might output minecraft color codes to the console. Just remove that
        info.content = info.content.as_deref().map(string_utils::clean_minecraft_color_code);
        info_to_py(cls.py(), info)
    }

    fn parse_server_stdout<'py>(slf: &Bound<'py, Self>, text: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let result = slf.call_method1("_get_server_stdout_raw_result", (text,))?;
        slf.call_method1("_content_parse", (&result,))?;
        for parser in parsers_of(slf.get_type().as_any(), "player_message", "get_player_message_parsing_formatter")? {
            let parsed = parser.call_method1("fullmatch", (result.getattr("content")?,))?;
            if parsed.is_none() {
                continue;
            }
            let name = parsed.get_item("name")?;
            if slf.call_method1("validate_player_name", (&name,))?.is_truthy()? {
                result.setattr("player", name)?;
                result.setattr("content", parsed.get_item("message")?)?;
                break;
            }
        }
        Ok(result)
    }

    fn parse_player_joined(slf: &Bound<'_, Self>, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        validated(slf.as_any(), STANDARD.parse_player_joined(&info_from_py(info)?))
    }

    fn parse_player_left(slf: &Bound<'_, Self>, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        validated(slf.as_any(), STANDARD.parse_player_left(&info_from_py(info)?))
    }

    fn parse_server_version(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(STANDARD.parse_server_version(&info_from_py(info)?))
    }

    fn parse_server_address(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<(String, u32)>> {
        Ok(STANDARD.parse_server_address(&info_from_py(info)?))
    }

    fn test_server_startup_done(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(STANDARD.test_server_startup_done(&info_from_py(info)?))
    }

    fn test_rcon_started(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(STANDARD.test_rcon_started(&info_from_py(info)?))
    }

    fn test_server_stopping(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(STANDARD.test_server_stopping(&info_from_py(info)?))
    }
}

format_handler_class!(
    /// A handler for vanilla Minecraft servers
    PyVanillaHandler,
    "VanillaHandler",
    "mcdreforged.handler.impl.vanilla_handler",
    PyAbstractMinecraftHandler,
    minecraft::VANILLA_CONTENT
);

format_handler_class!(
    /// A handler for `Forge <https://files.minecraftforge.net>`__ Minecraft servers
    PyForgeHandler,
    "ForgeHandler",
    "mcdreforged.handler.impl.forge_handler",
    PyAbstractMinecraftHandler,
    minecraft::FORGE_CONTENT
);

format_handler_class!(
    /// A handler for `Bukkit <https://www.spigotmc.org/wiki/buildtools>`__ and bukkit-like Minecraft servers
    PyBukkitHandler,
    "BukkitHandler",
    "mcdreforged.handler.impl.bukkit_handler",
    PyAbstractMinecraftHandler,
    minecraft::BUKKIT_CONTENT,
    minecraft::BUKKIT_PLAYER_MESSAGE
);

format_handler_class!(
    /// A handler for Bukkit and Spigot Minecraft servers in 1.14+, which have a vanilla like logging format
    PyBukkit14Handler,
    "Bukkit14Handler",
    "mcdreforged.handler.impl.bukkit14_handler",
    PyBukkitHandler,
    minecraft::VANILLA_CONTENT
);

format_handler_class!(
    /// A handler for `CatServer <https://github.com/Luohuayu/CatServer>`__ Minecraft servers
    PyCatServerHandler,
    "CatServerHandler",
    "mcdreforged.handler.impl.cat_server_handler",
    PyBukkitHandler,
    minecraft::VANILLA_CONTENT
);

format_handler_class!(
    /// A handler for `Arclight <https://github.com/IzzelAliz/Arclight>`__ servers
    PyArclightHandler,
    "ArclightHandler",
    "mcdreforged.handler.impl.arclight_handler",
    PyBukkitHandler,
    minecraft::PAPER_LIKE_CONTENT
);

// ------------------------------------------------
//                   Beta18Handler
// ------------------------------------------------

handler_class!(
    /// Yes, a handler for Minecraft beta 1.8
    PyBeta18Handler,
    "Beta18Handler",
    "mcdreforged.handler.impl.beta18_handler",
    PyAbstractMinecraftHandler
);

#[pymethods]
impl PyBeta18Handler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    #[classmethod]
    #[pyo3(signature = (message, *, server_information=None))]
    fn format_message(
        _cls: &Bound<'_, PyType>,
        message: &Bound<'_, PyAny>,
        server_information: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<String> {
        let _ = server_information;
        Ok(string_utils::clean_minecraft_color_code(&message_from_py(message)?.to_plain_text()))
    }

    fn get_send_message_command(
        slf: &Bound<'_, Self>,
        target: &Bound<'_, PyAny>,
        message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        Ok(Some(format!("tell {} {}", target.str()?, slf.call_method1("format_message", (message,))?.str()?)))
    }

    fn get_broadcast_message_command(
        slf: &Bound<'_, Self>,
        message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        Ok(Some(format!("say {}", slf.call_method1("format_message", (message,))?.str()?)))
    }

    #[classmethod]
    fn get_content_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
        re_compile(cls.py(), minecraft::BETA18_CONTENT)
    }

    fn parse_player_joined(slf: &Bound<'_, Self>, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        validated(slf.as_any(), BETA18.parse_player_joined(&info_from_py(info)?))
    }

    fn parse_player_left(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(BETA18.parse_player_left(&info_from_py(info)?))
    }

    fn test_server_startup_done(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(BETA18.test_server_startup_done(&info_from_py(info)?))
    }

    fn test_rcon_started(&self, _info: &Bound<'_, PyAny>) -> bool {
        false
    }

    fn test_server_stopping(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(BETA18.test_server_stopping(&info_from_py(info)?))
    }
}

// ------------------------------------------------
//                 The proxy servers
// ------------------------------------------------

handler_class!(
    /// A handler for `Bungeecord <https://github.com/SpigotMC/BungeeCord>`__ servers
    PyBungeecordHandler,
    "BungeecordHandler",
    "mcdreforged.handler.impl.bungeecord_handler",
    PyAbstractServerHandler
);

#[pymethods]
impl PyBungeecordHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    fn get_stop_command(&self) -> String {
        BUNGEECORD.get_stop_command()
    }

    fn get_send_message_command(
        &self,
        _target: &Bound<'_, PyAny>,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> Option<String> {
        None
    }

    fn get_broadcast_message_command(
        &self,
        message: &Bound<'_, PyAny>,
        server_information: &Bound<'_, PyAny>,
    ) -> PyResult<Option<String>> {
        let server_information = optional_server_information(Some(server_information))?.unwrap_or_default();
        Ok(BUNGEECORD.get_broadcast_message_command(&message_from_py(message)?, &server_information))
    }

    #[classmethod]
    fn get_content_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
        re_compile(cls.py(), proxy::BUNGEECORD_CONTENT)
    }

    fn pre_parse_server_stdout(&self, text: &str) -> String {
        BUNGEECORD.pre_parse_server_stdout(text)
    }

    fn parse_player_joined(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(BUNGEECORD.parse_player_joined(&info_from_py(info)?))
    }

    fn parse_player_left(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(BUNGEECORD.parse_player_left(&info_from_py(info)?))
    }

    fn parse_server_version(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_server_address(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<(String, u32)>> {
        Ok(BUNGEECORD.parse_server_address(&info_from_py(info)?))
    }

    fn test_server_startup_done(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(BUNGEECORD.test_server_startup_done(&info_from_py(info)?))
    }

    fn test_rcon_started<'py>(slf: &Bound<'py, Self>, info: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        slf.call_method1("test_server_startup_done", (info,))
    }

    fn test_server_stopping(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(BUNGEECORD.test_server_stopping(&info_from_py(info)?))
    }
}

handler_class!(
    /// A handler for `Waterfall <https://github.com/PaperMC/Waterfall>`__ servers
    PyWaterfallHandler,
    "WaterfallHandler",
    "mcdreforged.handler.impl.waterfall_handler",
    PyBungeecordHandler
);

#[pymethods]
impl PyWaterfallHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    #[classmethod]
    fn get_content_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
        re_compile(cls.py(), proxy::PAPER_LIKE_CONTENT)
    }

    fn parse_player_joined(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_player_left(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(WATERFALL.parse_player_left(&info_from_py(info)?))
    }
}

handler_class!(
    /// A handler for `Velocity <https://github.com/PaperMC/Velocity>`__ servers
    PyVelocityHandler,
    "VelocityHandler",
    "mcdreforged.handler.impl.velocity_handler",
    PyAbstractServerHandler
);

#[pymethods]
impl PyVelocityHandler {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        Self::init()
    }

    fn get_stop_command(&self) -> String {
        VELOCITY.get_stop_command()
    }

    fn get_send_message_command(
        &self,
        _target: &Bound<'_, PyAny>,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> Option<String> {
        None
    }

    fn get_broadcast_message_command(
        &self,
        _message: &Bound<'_, PyAny>,
        _server_information: &Bound<'_, PyAny>,
    ) -> Option<String> {
        None
    }

    #[classmethod]
    fn get_content_parsing_formatter<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
        re_compile(cls.py(), proxy::PAPER_LIKE_CONTENT)
    }

    fn parse_player_joined(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(VELOCITY.parse_player_joined(&info_from_py(info)?))
    }

    fn parse_player_left(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
        Ok(VELOCITY.parse_player_left(&info_from_py(info)?))
    }

    fn parse_server_version(&self, _info: &Bound<'_, PyAny>) -> Option<String> {
        None
    }

    fn parse_server_address(&self, info: &Bound<'_, PyAny>) -> PyResult<Option<(String, u32)>> {
        Ok(VELOCITY.parse_server_address(&info_from_py(info)?))
    }

    fn test_server_startup_done(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(VELOCITY.test_server_startup_done(&info_from_py(info)?))
    }

    fn test_rcon_started(&self, _info: &Bound<'_, PyAny>) -> bool {
        false
    }

    fn test_server_stopping(&self, info: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(VELOCITY.test_server_stopping(&info_from_py(info)?))
    }
}

// ------------------------------------------------
//      The handler of a plugin, for the core
// ------------------------------------------------

/// A server handler that is a python object: the one that a plugin provides
pub struct PythonServerHandler {
    object: Py<PyAny>,
}

impl PythonServerHandler {
    pub fn new(object: &Bound<'_, PyAny>) -> Self {
        Self { object: object.clone().unbind() }
    }

    /// Do something with the python object. If it raises, the error is logged and the default is the answer
    fn call<T>(&self, method: &str, default: impl FnOnce() -> T, f: impl FnOnce(&Bound<'_, PyAny>) -> PyResult<T>) -> T {
        Python::attach(|py| {
            f(self.object.bind(py)).unwrap_or_else(|error| {
                let message = format!("Error when calling {method}() of the server handler of a plugin");
                MCDReforgedLogger::get().exception(&message, PythonError(error));
                default()
            })
        })
    }

    fn call_with_info<T: for<'a, 'py> FromPyObject<'a, 'py>>(&self, method: &str, info: &Info, default: T) -> T {
        self.call(
            method,
            || default,
            |object| {
                let result = object.call_method1(method, (info_to_py(object.py(), info.detached_copy())?,))?;
                result.extract::<T>().map_err(Into::into)
            },
        )
    }
}

impl ServerHandler for PythonServerHandler {
    fn get_name(&self) -> String {
        self.call("get_name", || "?".to_string(), |object| object.call_method0("get_name")?.extract())
    }

    fn get_stop_command(&self) -> String {
        self.call("get_stop_command", String::new, |object| object.call_method0("get_stop_command")?.extract())
    }

    fn get_send_message_command(
        &self,
        target: &str,
        message: &MessageText,
        server_information: &ServerInformation,
    ) -> Option<String> {
        self.call(
            "get_send_message_command",
            || None,
            |object| {
                let py = object.py();
                let args = (target, message_to_py(py, message.clone())?, server_information_to_py(py, server_information)?);
                object.call_method1("get_send_message_command", args)?.extract()
            },
        )
    }

    fn get_broadcast_message_command(&self, message: &MessageText, server_information: &ServerInformation) -> Option<String> {
        self.call(
            "get_broadcast_message_command",
            || None,
            |object| {
                let py = object.py();
                let args = (message_to_py(py, message.clone())?, server_information_to_py(py, server_information)?);
                object.call_method1("get_broadcast_message_command", args)?.extract()
            },
        )
    }

    fn pre_parse_server_stdout(&self, text: &str) -> String {
        self.call(
            "pre_parse_server_stdout",
            || text.to_string(),
            |object| object.call_method1("pre_parse_server_stdout", (text,))?.extract(),
        )
    }

    fn parse_console_command(&self, text: &str) -> Info {
        self.call(
            "parse_console_command",
            || base::parse_console_command(text),
            |object| info_from_py(&object.call_method1("parse_console_command", (text,))?),
        )
    }

    fn parse_server_stdout(&self, text: &str) -> Result<Info, String> {
        Python::attach(|py| {
            let info = self.object.bind(py).call_method1("parse_server_stdout", (text,));
            info.and_then(|info| info_from_py(&info)).map_err(|error| error.to_string())
        })
    }

    fn parse_player_joined(&self, info: &Info) -> Option<String> {
        self.call_with_info("parse_player_joined", info, None)
    }

    fn parse_player_left(&self, info: &Info) -> Option<String> {
        self.call_with_info("parse_player_left", info, None)
    }

    fn parse_server_version(&self, info: &Info) -> Option<String> {
        self.call_with_info("parse_server_version", info, None)
    }

    fn parse_server_address(&self, info: &Info) -> Option<(String, u32)> {
        self.call_with_info("parse_server_address", info, None)
    }

    fn test_server_startup_done(&self, info: &Info) -> bool {
        self.call_with_info("test_server_startup_done", info, false)
    }

    fn test_rcon_started(&self, info: &Info) -> bool {
        self.call_with_info("test_rcon_started", info, false)
    }

    fn test_server_stopping(&self, info: &Info) -> bool {
        self.call_with_info("test_server_stopping", info, false)
    }

    fn validate_player_name(&self, name: &str) -> bool {
        self.call("validate_player_name", || false, |object| object.call_method1("validate_player_name", (name,))?.is_truthy())
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    modules.add_class::<PyServerHandler>(SERVER_HANDLER)?;
    modules.add_class::<PyAbstractServerHandler>(ABSTRACT_SERVER_HANDLER)?;
    modules.add_class::<PyAbstractMinecraftHandler>(ABSTRACT_MINECRAFT_HANDLER)?;
    let module = modules.module(ABSTRACT_MINECRAFT_HANDLER)?;
    module.add_function(wrap_pyfunction!(check_mc_version_ge, &module)?)?;
    module.add_function(wrap_pyfunction!(does_mc_version_has_execute_command, &module)?)?;
    module.add_function(wrap_pyfunction!(get_rtext_json_format, &module)?)?;

    modules.add_class::<PyBasicHandler>("mcdreforged.handler.impl.basic_handler")?;
    modules.add_class::<PyVanillaHandler>("mcdreforged.handler.impl.vanilla_handler")?;
    modules.add_class::<PyBeta18Handler>("mcdreforged.handler.impl.beta18_handler")?;
    modules.add_class::<PyForgeHandler>("mcdreforged.handler.impl.forge_handler")?;
    modules.add_class::<PyBukkitHandler>("mcdreforged.handler.impl.bukkit_handler")?;
    modules.add_class::<PyBukkit14Handler>("mcdreforged.handler.impl.bukkit14_handler")?;
    modules.add_class::<PyCatServerHandler>("mcdreforged.handler.impl.cat_server_handler")?;
    modules.add_class::<PyArclightHandler>("mcdreforged.handler.impl.arclight_handler")?;
    modules.add_class::<PyBungeecordHandler>("mcdreforged.handler.impl.bungeecord_handler")?;
    modules.add_class::<PyWaterfallHandler>("mcdreforged.handler.impl.waterfall_handler")?;
    modules.add_class::<PyVelocityHandler>("mcdreforged.handler.impl.velocity_handler")?;
    // the module of all the handler classes
    for (module, class) in [
        ("basic_handler", "BasicHandler"),
        ("abstract_minecraft_handler", "AbstractMinecraftHandler"),
        ("vanilla_handler", "VanillaHandler"),
        ("beta18_handler", "Beta18Handler"),
        ("forge_handler", "ForgeHandler"),
        ("bukkit_handler", "BukkitHandler"),
        ("bukkit14_handler", "Bukkit14Handler"),
        ("cat_server_handler", "CatServerHandler"),
        ("arclight_handler", "ArclightHandler"),
        ("bungeecord_handler", "BungeecordHandler"),
        ("waterfall_handler", "WaterfallHandler"),
        ("velocity_handler", "VelocityHandler"),
    ] {
        modules.export(&format!("{IMPL}.{module}"), IMPL, &[class], true)?;
    }
    modules.export(SERVER_HANDLER, "mcdreforged.api.types", &["ServerHandler"], true)?;
    Ok(())
}
