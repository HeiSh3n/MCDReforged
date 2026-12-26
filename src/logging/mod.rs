//! Custom logger for MCDR. Port of `mcdreforged/logging/`.
//!
//! A logger writes to the console with colors, and to the shared log file once it is set.
//! The log file is zipped and restarted when MCDR starts and every few days after that.

use std::cell::Cell;
use std::collections::HashMap;
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use chrono::{Local, NaiveDate};

use crate::constants::core;
use crate::minecraft::rtext::{RColor, RStyle};
use crate::utils::string_utils;

// ------------------------------------------------
//                  Debug options
// ------------------------------------------------

/// The debug switches. Remember to sync with the "debug" option in the default config file
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugOption {
    All,
    Mcdr,
    Process,
    Handler,
    Reactor,
    Plugin,
    Permission,
    Command,
    TaskExecutor,
    Telemetry,
}

impl DebugOption {
    pub const ALL_OPTIONS: [DebugOption; 10] = [
        Self::All,
        Self::Mcdr,
        Self::Process,
        Self::Handler,
        Self::Reactor,
        Self::Plugin,
        Self::Permission,
        Self::Command,
        Self::TaskExecutor,
        Self::Telemetry,
    ];

    /// The name of the option in the config file
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcdr => "mcdr",
            Self::Process => "process",
            Self::Handler => "handler",
            Self::Reactor => "reactor",
            Self::Plugin => "plugin",
            Self::Permission => "permission",
            Self::Command => "command",
            Self::TaskExecutor => "task_executor",
            Self::Telemetry => "telemetry",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL_OPTIONS.into_iter().find(|option| option.name().eq_ignore_ascii_case(name))
    }

    fn mask(self) -> u32 {
        1 << self as u32
    }
}

static DEBUG_OPTIONS: AtomicU32 = AtomicU32::new(0);

/// If a debug message of the given option should be logged, i.e. the option or the "all" option is switched on
pub fn should_log_debug(option: Option<DebugOption>) -> bool {
    let flags = DebugOption::All.mask() | option.map_or(0, DebugOption::mask);
    DEBUG_OPTIONS.load(Ordering::Relaxed) & flags != 0
}

// ------------------------------------------------
//                    Formatting
// ------------------------------------------------

static CONSOLE_COLOR_DISABLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static MC_CODE_TRANSFORM_DISABLED: Cell<bool> = const { Cell::new(false) };
}

/// Controls how the minecraft color codes and the console color codes in a message get printed.
/// Port of `MCColorFormatControl`
pub struct MCColorFormatControl;

impl MCColorFormatControl {
    /// When disabled, MCDR removes all console color codes before any message gets printed onto the console
    pub fn set_console_color_disabled(disabled: bool) {
        CONSOLE_COLOR_DISABLED.store(disabled, Ordering::Relaxed);
    }

    pub fn is_console_color_disabled() -> bool {
        CONSOLE_COLOR_DISABLED.load(Ordering::Relaxed)
    }

    /// Run the function with the minecraft color code transform disabled in this thread
    pub fn without_minecraft_color_code_transform<T>(func: impl FnOnce() -> T) -> T {
        MC_CODE_TRANSFORM_DISABLED.set(true);
        let result = func();
        MC_CODE_TRANSFORM_DISABLED.set(false);
        result
    }

    /// Turn the "§"-prefixed minecraft color codes into console color codes, and drop the console color codes if they are disabled
    pub fn modify_message_text(text: &str) -> String {
        let mut text = text.to_string();
        if !MC_CODE_TRANSFORM_DISABLED.get() && text.contains('§') {
            // minecraft code -> console code
            for color in RColor::classic_colors() {
                text = text.replace(color.mc_code(), color.console_code());
            }
            for style in RStyle::ALL {
                text = text.replace(style.mc_code(), style.console_code());
            }
            // clean the rest of minecraft codes
            text = string_utils::clean_minecraft_color_code(&text);
        }
        if Self::is_console_color_disabled() {
            text = string_utils::clean_console_color_code(&text);
        }
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Debug = 10,
    Info = 20,
    Warning = 30,
    Error = 40,
    Critical = 50,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
        }
    }

    /// The console color codes of the level name and of the message
    fn colors(self) -> (&'static str, &'static str) {
        match self {
            Self::Debug => ("\x1b[34m", ""),
            Self::Info => ("\x1b[32m", ""),
            Self::Warning => ("\x1b[33m", "\x1b[33m"),
            Self::Error => ("\x1b[31m", "\x1b[31m"),
            Self::Critical => ("\x1b[1;31m", "\x1b[31m"),
        }
    }

    fn from_u8(value: u8) -> Self {
        Self::from_number(value.into())
    }

    /// The level of a level number of python's `logging`
    pub fn from_number(value: i64) -> Self {
        match value {
            ..=10 => Self::Debug,
            11..=20 => Self::Info,
            21..=30 => Self::Warning,
            31..=40 => Self::Error,
            _ => Self::Critical,
        }
    }
}

const RESET: &str = "\x1b[0m";

thread_local! {
    /// The name that python has for the current thread, while a record of python is being logged
    static PYTHON_THREAD_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The name of the current thread, in the way it shows up in the log
pub fn current_thread_name() -> String {
    match std::thread::current().name() {
        Some("main") => "MainThread".to_string(),
        Some(name) => name.to_string(),
        // a thread that python made has no name here, but python has one for it
        None => PYTHON_THREAD_NAME
            .with_borrow(Clone::clone)
            .unwrap_or_else(|| format!("{:?}", std::thread::current().id()).replace("ThreadId(", "Thread-").replace(')', "")),
    }
}

struct Record<'a> {
    level: Level,
    message: &'a str,
    plugin_id: Option<&'a str>,
    location: &'a Location<'a>,
}

impl Record<'_> {
    fn plugin_part(&self) -> String {
        self.plugin_id.map(|plugin_id| format!(" [{plugin_id}]")).unwrap_or_default()
    }

    /// `[MCDR] [12:34:56] [MainThread/INFO] [plugin_id]: message`
    fn format_console(&self) -> String {
        let (level_color, message_color) = self.level.colors();
        let text = format!(
            "[{}] [{}] [{}/{level_color}{}{RESET}]{}: {message_color}{}{RESET}",
            core::NAME_SHORT,
            Local::now().format("%H:%M:%S"),
            current_thread_name(),
            self.level.name(),
            self.plugin_part(),
            self.message,
        );
        MCColorFormatControl::modify_message_text(&text)
    }

    /// `[MCDR] [2026-01-02 12:34:56.789] [MainThread/INFO] [logger.rs:123] [plugin_id]: message`
    fn format_file(&self) -> String {
        let file_name = Path::new(self.location.file()).file_name().and_then(|name| name.to_str()).unwrap_or("?");
        let text = format!(
            "[{}] [{}] [{}/{}] [{file_name}:{}]{}: {}",
            core::NAME_SHORT,
            Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
            current_thread_name(),
            self.level.name(),
            self.location.line(),
            self.plugin_part(),
            self.message,
        );
        string_utils::clean_console_color_code(&text)
    }
}

// ------------------------------------------------
//                     Handlers
// ------------------------------------------------

static STDOUT: LazyLock<Mutex<Box<dyn Write + Send>>> = LazyLock::new(|| Mutex::new(Box::new(io::stdout())));

/// Where all console outputs of MCDR go. Port of `SyncStdoutStreamHandler`
pub struct SyncStdout;

impl SyncStdout {
    /// Redirect the console outputs, e.g. to print them above the input prompt of the console
    pub fn update_stdout(stream: Box<dyn Write + Send>) {
        *STDOUT.lock().unwrap() = stream;
    }

    pub fn write_direct(text: &str) {
        let mut stdout = STDOUT.lock().unwrap();
        // nothing can be done if the console is gone
        let _ = stdout.write_all(text.as_bytes()).and_then(|_| stdout.flush());
    }
}

/// A log file that gets zipped into `<date>-<n>.zip` next to it when MCDR starts, and every `rotate_day_count` days.
/// Port of `ZippingDayRotatingFileHandler`
pub struct ZippingDayRotatingFileHandler {
    file_path: PathBuf,
    rotate_day_count: i64,
    last_rover_date: Option<NaiveDate>,
    last_record_date: Option<NaiveDate>,
    stream: Option<File>,
}

impl ZippingDayRotatingFileHandler {
    pub fn new(file_path: impl Into<PathBuf>, rotate_day_count: i64) -> io::Result<Self> {
        let mut handler =
            Self { file_path: file_path.into(), rotate_day_count, last_rover_date: None, last_record_date: None, stream: None };
        handler.try_rotate()?;
        handler.open()?;
        Ok(handler)
    }

    fn open(&mut self) -> io::Result<()> {
        self.stream = Some(OpenOptions::new().create(true).append(true).open(&self.file_path)?);
        Ok(())
    }

    /// Write a line to the log file
    pub fn emit(&mut self, line: &str) -> io::Result<()> {
        self.try_rotate()?;
        self.write_direct(&format!("{line}\n"))
    }

    pub fn write_direct(&mut self, text: &str) -> io::Result<()> {
        match &mut self.stream {
            Some(stream) => stream.write_all(text.as_bytes()),
            None => Ok(()),
        }
    }

    fn try_rotate(&mut self) -> io::Result<()> {
        let current = Local::now().date_naive();
        let result = match self.last_rover_date {
            Some(last) if (current - last).num_days() < self.rotate_day_count => Ok(()),
            _ => {
                self.last_rover_date = Some(current);
                self.do_rotate(self.last_record_date.map(|date| date.format("%Y-%m-%d").to_string()))
            }
        };
        self.last_record_date = Some(current);
        result
    }

    fn do_rotate(&mut self, base_name: Option<String>) -> io::Result<()> {
        if !self.file_path.is_file() {
            return Ok(());
        }
        let inited = self.stream.take().is_some(); // also closes the stream
        let result = self.zip_log_file(base_name);
        if inited {
            self.open()?;
        }
        result
    }

    fn zip_log_file(&self, base_name: Option<String>) -> io::Result<()> {
        let base_name = base_name.unwrap_or_else(|| {
            let modified = fs::metadata(&self.file_path).and_then(|meta| meta.modified()).ok();
            let log_time = modified.map(chrono::DateTime::<Local>::from).unwrap_or_else(Local::now);
            log_time.format("%Y-%m-%d").to_string()
        });
        let dir_path = self.file_path.parent().unwrap_or(Path::new(""));
        let zip_path =
            (1..).map(|counter| dir_path.join(format!("{base_name}-{counter}.zip"))).find(|path| !path.is_file()).unwrap();

        let file_name = self.file_path.file_name().and_then(|name| name.to_str()).unwrap_or("log");
        let mut zip = zip::ZipWriter::new(File::create(&zip_path)?);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(file_name, options).map_err(io::Error::other)?;
        io::copy(&mut File::open(&self.file_path)?, &mut zip)?;
        zip.finish().map_err(io::Error::other)?;

        if let Err(e) = fs::remove_file(&self.file_path) {
            // failed to delete the old log file, might due to another MCDR instance being running
            // delete the rotated zip file to avoid duplication
            let _ = fs::remove_file(&zip_path);
            return Err(e);
        }
        Ok(())
    }
}

static FILE_HANDLER: Mutex<Option<ZippingDayRotatingFileHandler>> = Mutex::new(None);

// ------------------------------------------------
//                     Loggers
// ------------------------------------------------

struct LoggerInner {
    plugin_id: Option<String>,
    level: AtomicU8,
}

/// The logger of MCDR itself, or of a plugin. Cloning it gives another handle of the same logger
#[derive(Clone)]
pub struct MCDReforgedLogger {
    inner: Arc<LoggerInner>,
}

static LOGGERS: LazyLock<Mutex<HashMap<Option<String>, MCDReforgedLogger>>> = LazyLock::new(Default::default);

impl MCDReforgedLogger {
    pub const ROTATE_DAY_COUNT: i64 = 7;

    /// Get the logger of MCDR
    pub fn get() -> Self {
        Self::get_logger(None)
    }

    /// Get the logger of the plugin
    pub fn for_plugin(plugin_id: &str) -> Self {
        Self::get_logger(Some(plugin_id.to_string()))
    }

    fn get_logger(plugin_id: Option<String>) -> Self {
        let mut loggers = LOGGERS.lock().unwrap();
        let create =
            || Self { inner: Arc::new(LoggerInner { plugin_id: plugin_id.clone(), level: AtomicU8::new(Level::Info as u8) }) };
        loggers.entry(plugin_id.clone()).or_insert_with(create).clone()
    }

    /// Start writing the logs of all loggers to the log file
    pub fn set_file(file_path: impl AsRef<Path>) -> io::Result<()> {
        let mut file_handler = FILE_HANDLER.lock().unwrap();
        assert!(file_handler.is_none(), "already set");
        if let Some(dir) = file_path.as_ref().parent() {
            fs::create_dir_all(dir)?;
        }
        *file_handler = Some(ZippingDayRotatingFileHandler::new(file_path.as_ref(), Self::ROTATE_DAY_COUNT)?);
        Ok(())
    }

    /// Stop writing to the log file. The log file can be set again after that
    pub fn unset_file() {
        *FILE_HANDLER.lock().unwrap() = None;
    }

    /// Write a text to the log file directly, if the log file is set
    pub fn write_to_file_direct(text: &str) -> io::Result<()> {
        match FILE_HANDLER.lock().unwrap().as_mut() {
            Some(file_handler) => file_handler.write_direct(text),
            None => Ok(()),
        }
    }

    pub fn plugin_id(&self) -> Option<&str> {
        self.inner.plugin_id.as_deref()
    }

    pub fn level(&self) -> Level {
        Level::from_u8(self.inner.level.load(Ordering::Relaxed))
    }

    pub fn set_level(&self, level: Level) {
        self.inner.level.store(level as u8, Ordering::Relaxed);
    }

    pub fn is_enabled_for(&self, level: Level) -> bool {
        level >= self.level()
    }

    /// Apply the "debug" option of the config. The unknown options are ignored
    #[track_caller]
    pub fn set_debug_options<'a>(&self, debug_options: impl IntoIterator<Item = (&'a str, bool)>) {
        DEBUG_OPTIONS.store(0, Ordering::Relaxed);
        for (key, value) in debug_options {
            if let (Some(option), true) = (DebugOption::from_name(key), value) {
                DEBUG_OPTIONS.fetch_or(option.mask(), Ordering::Relaxed);
                self.mdebug(format!("Debug option {option:?} is set to {value}"), Some(option));
            }
        }
    }

    pub fn should_log_debug(&self, option: Option<DebugOption>) -> bool {
        should_log_debug(option)
    }

    #[track_caller]
    fn log(&self, level: Level, message: &dyn Display) {
        let message = message.to_string();
        let record = Record { level, message: &message, plugin_id: self.plugin_id(), location: Location::caller() };
        SyncStdout::write_direct(&format!("{}\n", record.format_console()));
        if let Some(file_handler) = FILE_HANDLER.lock().unwrap().as_mut() {
            if let Err(e) = file_handler.emit(&record.format_file()) {
                SyncStdout::write_direct(&format!("--- Logging error ---\nFailed to write the log file: {e}\n"));
            }
        }
    }

    /// Log a record of a logger of python, which has decided that it is to be logged.
    /// The name of the thread is the one that python has for the current thread, used if the thread has no name here
    #[track_caller]
    pub fn log_as_thread(&self, level: Level, message: &str, thread_name: &str) {
        PYTHON_THREAD_NAME.set(Some(thread_name.to_string()));
        match level {
            Level::Debug => MCColorFormatControl::without_minecraft_color_code_transform(|| self.log(level, &message)),
            _ => self.log(level, &message),
        }
        PYTHON_THREAD_NAME.set(None);
    }

    /// MCDR debug logging: the message is logged if the debug option is switched on.
    /// The minecraft color codes in the message are kept as they are
    #[track_caller]
    pub fn mdebug(&self, message: impl Display, option: Option<DebugOption>) {
        if self.is_enabled_for(Level::Debug) || should_log_debug(option) {
            MCColorFormatControl::without_minecraft_color_code_transform(|| self.log(Level::Debug, &message));
        }
    }

    /// Like [`Self::mdebug`], but without checking if it is switched on
    #[track_caller]
    pub fn mdebug_no_check(&self, message: impl Display) {
        MCColorFormatControl::without_minecraft_color_code_transform(|| self.log(Level::Debug, &message));
    }

    #[track_caller]
    pub fn debug(&self, message: impl Display) {
        self.mdebug(message, Some(DebugOption::All));
    }

    #[track_caller]
    pub fn info(&self, message: impl Display) {
        if self.is_enabled_for(Level::Info) {
            self.log(Level::Info, &message);
        }
    }

    #[track_caller]
    pub fn warning(&self, message: impl Display) {
        if self.is_enabled_for(Level::Warning) {
            self.log(Level::Warning, &message);
        }
    }

    #[track_caller]
    pub fn error(&self, message: impl Display) {
        if self.is_enabled_for(Level::Error) {
            self.log(Level::Error, &message);
        }
    }

    #[track_caller]
    pub fn critical(&self, message: impl Display) {
        if self.is_enabled_for(Level::Critical) {
            self.log(Level::Critical, &message);
        }
    }

    /// Log an error message together with the error that caused it, like python's `Logger.exception`
    #[track_caller]
    pub fn exception(&self, message: impl Display, error: impl Display) {
        self.error(format!("{message}\n{error}"));
    }
}

/// The logger for the output of the server
pub struct ServerOutputLogger {
    pub name: String,
}

impl ServerOutputLogger {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    pub fn info(&self, message: &str, write_to_mcdr_log_file: bool) {
        let message = MCColorFormatControl::modify_message_text(message);
        let line = format!("[{}] {message}\n", self.name);
        SyncStdout::write_direct(&line);
        if write_to_mcdr_log_file {
            if let Err(e) = MCDReforgedLogger::write_to_file_direct(&line) {
                MCDReforgedLogger::get().warning(format!("write server output to mcdr log file failed: {e}"));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn message_text() {
        assert_eq!(MCColorFormatControl::modify_message_text("§cred§r §zz §"), "\x1b[91mred\x1b[0m z §");
        let kept =
            MCColorFormatControl::without_minecraft_color_code_transform(|| MCColorFormatControl::modify_message_text("§cred"));
        assert_eq!(kept, "§cred");
    }

    #[test]
    fn levels_and_debug_options() {
        let logger = MCDReforgedLogger::for_plugin("logging_test_plugin");
        assert_eq!(logger.plugin_id(), Some("logging_test_plugin"));
        assert!(logger.is_enabled_for(Level::Info) && !logger.is_enabled_for(Level::Debug));
        logger.set_level(Level::Error);
        assert!(!MCDReforgedLogger::for_plugin("logging_test_plugin").is_enabled_for(Level::Warning));
        assert_eq!(DebugOption::from_name("TASK_EXECUTOR"), Some(DebugOption::TaskExecutor));
        assert_eq!(DebugOption::from_name("nope"), None);
    }

    #[test]
    fn record_format() {
        let location = Location::caller();
        let record = Record { level: Level::Warning, message: "§ahello", plugin_id: Some("my_plugin"), location };
        let console = string_utils::clean_console_color_code(&record.format_console());
        assert!(console.starts_with("[MCDR] ["), "{console}");
        assert!(console.ends_with("/WARNING] [my_plugin]: hello"), "{console}");
        let file = record.format_file();
        assert!(file.contains("/WARNING] [mod.rs:") && file.ends_with("] [my_plugin]: §ahello"), "{file}");
    }

    #[test]
    fn rotating_file() {
        let dir = std::env::temp_dir().join(format!("mcdr_log_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("MCDR.log");
        fs::write(&log_path, "old log\n").unwrap();

        let mut handler = ZippingDayRotatingFileHandler::new(&log_path, 7).unwrap();
        handler.emit("new log").unwrap();
        drop(handler);
        assert_eq!(fs::read_to_string(&log_path).unwrap(), "new log\n");
        let zips: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "zip"))
            .collect();
        assert_eq!(zips.len(), 1);
        let mut archive = zip::ZipArchive::new(File::open(&zips[0]).unwrap()).unwrap();
        let mut content = String::new();
        io::Read::read_to_string(&mut archive.by_name("MCDR.log").unwrap(), &mut content).unwrap();
        assert_eq!(content, "old log\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
