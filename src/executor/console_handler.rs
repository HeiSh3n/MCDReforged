//! Port of `mcdreforged/executor/console_handler.py`.
//!
//! The advanced console is made with reedline, where upstream uses prompt-toolkit: the command completion menu
//! opens with the tab key, and the hint for the next command argument shows while typing.

use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use reedline::{
    default_emacs_keybindings, Color, ColumnarMenu, Completer, CompletionResult, Emacs, ExternalOutput, Hinter, History, KeyCode,
    KeyModifiers, MenuBuilder, Prompt, PromptEditMode, PromptHistorySearch, PromptHistorySearchStatus, Reedline, ReedlineEvent,
    ReedlineMenu, Signal, Span, Suggestion,
};

use super::background_thread_executor::{BackgroundThreadExecutor, ExecutorThread};
use crate::command::builder::common::CommandSuggestions;
use crate::command::command_source::{CommandSource, ConsoleCommandSource, ReplyOptions};
use crate::fmt_args;
use crate::info_reactor::info::Info;
use crate::logging::{DebugOption, MCColorFormatControl, MCDReforgedLogger, SyncStdout};
use crate::mcdr_server::ServerHandle;
use crate::minecraft::rtext::MessageText;
use crate::plugin::si::server_interface::ServerInterface;
use crate::preference::PreferenceItem;
use crate::translation::translator::Translator;
use crate::utils::collection_utils::unique_list;

const COMPLETION_MENU: &str = "completion_menu";
const OUTPUT_QUEUE_SIZE: usize = 1000;
/// How often the lines to print are taken while the prompt is waiting for input
const OUTPUT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Why there is no input from the console
enum InputError {
    /// The user asks to stop: `KeyboardInterrupt` for ctrl + c, `EOFError` for ctrl + d
    Interrupted(&'static str),
    /// There will not be any more input
    Closed,
    Io(io::Error),
}

pub struct ConsoleHandler {
    thread: ExecutorThread,
    mcdr_server: ServerHandle,
    tr: Translator,
    console_kit: ConsoleKit,
}

impl ConsoleHandler {
    pub fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        let tr = Translator::internal("console_handler");
        Arc::new(Self {
            thread: ExecutorThread::new("ConsoleHandler"),
            console_kit: ConsoleKit::new(tr.clone()),
            mcdr_server,
            tr,
        })
    }
}

impl BackgroundThreadExecutor for ConsoleHandler {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    fn run_loop(&self) {
        if self.mcdr_server.upgrade().is_some_and(|server| server.config().advanced_console) {
            self.console_kit.start_kits(&self.mcdr_server);
        }
        while self.should_keep_looping() {
            self.tick();
        }
    }

    fn stop(&self) {
        self.thread.stop();
        self.console_kit.stop_kits(self.is_on_thread());
    }

    fn tick(&self) {
        let inputs = self.console_kit.get_input();
        let Some(server) = self.mcdr_server.upgrade() else {
            return self.thread.stop();
        };
        match inputs {
            Ok(inputs) => {
                for text in inputs {
                    let info = server.server_handler_manager.get_current_handler().parse_console_command(&text);
                    if server.logger.should_log_debug(Some(DebugOption::Handler)) {
                        server.logger.mdebug_no_check(format!("Parsed text from ConsoleHandler: {info:?}"));
                    }
                    server.reactor_manager.put_info(info);
                }
            }
            // ctrl + c, ctrl + d
            Err(InputError::Interrupted(error)) => {
                if !server.is_mcdr_about_to_exit() {
                    server.logger.error(format!("User interruption caught in ConsoleHandler: {error}"));
                    server.interrupt();
                }
            }
            Err(InputError::Closed) => {
                // upstream keeps reading empty lines from a console that has ended, there is no point in doing that
                server.logger.debug("The console input has ended, the console handler stops");
                self.thread.stop();
            }
            Err(InputError::Io(e)) => {
                server.logger.exception(self.tr.tr("error", fmt_args![]), e);
                if self.console_kit.is_enabled() {
                    server.logger.error("Advanced console failed, switch back to basic input");
                    self.console_kit.stop_kits(true);
                }
            }
        }
    }
}

// ---------------------------
//    Command suggestions
// ---------------------------

/// The console, when it asks for the suggestions of the command that is being input: nothing is sent back to it
struct ConsoleSuggestionCommandSource(ConsoleCommandSource);

impl fmt::Display for ConsoleSuggestionCommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl CommandSource for ConsoleSuggestionCommandSource {
    fn is_console(&self) -> bool {
        true
    }

    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        self.0.get_server()
    }

    fn get_permission_level(&self) -> i32 {
        self.0.get_permission_level()
    }

    fn get_preference(&self) -> PreferenceItem {
        self.0.get_preference()
    }

    fn reply_with(&self, _message: MessageText, _options: ReplyOptions) {}

    fn as_any(&self) -> &dyn Any {
        self.0.as_any()
    }

    fn get_info(&self) -> Option<Arc<Info>> {
        self.0.get_info()
    }

    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        self.0.source_eq(other)
    }

    fn repr(&self) -> String {
        self.0.repr()
    }
}

/// Gets the suggestions for what is input in the console, remembering the latest ones
pub struct CachedSuggestionProvider {
    mcdr_server: ServerHandle,
    cache: Mutex<Option<(String, Arc<CommandSuggestions>)>>,
    calc_lock: Mutex<()>,
}

impl CachedSuggestionProvider {
    pub fn new(mcdr_server: ServerHandle) -> Self {
        Self { mcdr_server, cache: Mutex::new(None), calc_lock: Mutex::new(()) }
    }

    pub fn suggest(&self, input: &str) -> Arc<CommandSuggestions> {
        if let Some((cache_input, cache_suggestion)) = &*self.cache.lock().unwrap() {
            if cache_input == input {
                return cache_suggestion.clone();
            }
        }
        let Ok(_calc_lock) = self.calc_lock.try_lock() else {
            return Arc::default(); // empty suggestion
        };
        let Some(server) = self.mcdr_server.upgrade() else {
            return Arc::default();
        };
        let info = Arc::new(server.server_handler_manager.get_current_handler().parse_console_command(input));
        let Ok(console_source) = ConsoleCommandSource::new(&server, &info) else {
            return Arc::default();
        };
        let command_source: Arc<dyn CommandSource> = Arc::new(ConsoleSuggestionCommandSource(console_source));
        info.attach_and_finalize(&server, Some(command_source.clone()));

        let suggestion = Arc::new(server.command_manager.suggest_command(input, command_source));
        *self.cache.lock().unwrap() = Some((input.to_string(), suggestion.clone()));
        suggestion
    }
}

/// What can complete the input, as `(the whole command, what to show for it)`, sorted by the command
fn get_completions(suggestions: &CommandSuggestions, input: &str) -> Vec<(String, String)> {
    let mut words = unique_list(suggestions.iter().map(|suggestion| suggestion.command()));
    words.sort();
    words
        .into_iter()
        .filter(|word| word.starts_with(input))
        .map(|word| {
            // the last suggestion of the command is the one to show, like the dict of upstream does
            let display = suggestions.iter().rev().find(|suggestion| suggestion.command() == word);
            let display = display.map_or_else(|| word.clone(), |suggestion| suggestion.suggest_input().to_string());
            (word, display)
        })
        .collect()
}

struct CommandCompleter {
    suggester: Arc<CachedSuggestionProvider>,
}

impl Completer for CommandCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> CompletionResult {
        let input = line.get(..pos).unwrap_or(line);
        let suggestions: Vec<Suggestion> = get_completions(&self.suggester.suggest(input), input)
            .into_iter()
            .map(|(command, display)| Suggestion {
                value: command,
                display_override: Some(display),
                span: Span::new(0, input.len()),
                append_whitespace: false,
                ..Suggestion::default()
            })
            .collect();
        CompletionResult::fresh(suggestions)
    }
}

/// Shows what the next argument of the command is, after the input
struct CommandArgumentSuggester {
    suggester: Arc<CachedSuggestionProvider>,
}

impl Hinter for CommandArgumentSuggester {
    fn handle(&mut self, line: &str, pos: usize, _history: &dyn History, use_ansi_coloring: bool, _cwd: &str) -> String {
        // cursor at end
        if pos != line.len() {
            return String::new();
        }
        match &self.suggester.suggest(line).complete_hint {
            Some(complete_hint) if use_ansi_coloring => format!("\x1b[90m{complete_hint}\x1b[0m"),
            Some(complete_hint) => complete_hint.clone(),
            None => String::new(),
        }
    }

    // the hint tells what is expected, it is not something to input

    fn complete_hint(&self) -> String {
        String::new()
    }

    fn next_hint_token(&self) -> String {
        String::new()
    }
}

// -----------------------
//    The advanced console
// -----------------------

struct ConsolePrompt;

impl Prompt for ConsolePrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_indicator(&self, _prompt_mode: PromptEditMode) -> Cow<'_, str> {
        Cow::Borrowed("> ")
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_history_search_indicator(&self, history_search: PromptHistorySearch) -> Cow<'_, str> {
        let prefix = match history_search.status {
            PromptHistorySearchStatus::Passing => "",
            PromptHistorySearchStatus::Failing => "failing ",
        };
        Cow::Owned(format!("({prefix}reverse-search: {}) ", history_search.term))
    }

    fn get_prompt_color(&self) -> Color {
        Color::Default
    }

    fn get_indicator_color(&self) -> Color {
        Color::Default
    }
}

/// The lines to print above the prompt. What prints them is the line editor, while it is waiting for input
struct OutputQueue {
    sender: SyncSender<String>,
    receiver: Mutex<Receiver<String>>,
    closed: AtomicBool,
}

impl OutputQueue {
    fn new() -> Self {
        let (sender, receiver) = sync_channel(OUTPUT_QUEUE_SIZE);
        Self { sender, receiver: Mutex::new(receiver), closed: AtomicBool::new(false) }
    }

    fn print_direct(line: &str) {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
    }

    /// Queue the line. When the queue is full, it waits for the queue to be printed,
    /// to not let the lines pile up in case the output spams. Without `wait`, the line gets printed right away instead
    fn push(&self, mut line: String, wait: bool) {
        loop {
            if self.closed.load(Ordering::Relaxed) {
                return Self::print_direct(&line);
            }
            match self.sender.try_send(line) {
                Ok(()) => return,
                Err(TrySendError::Full(unsent)) if wait => line = unsent,
                Err(TrySendError::Full(unsent) | TrySendError::Disconnected(unsent)) => return Self::print_direct(&unsent),
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn drain(&self) -> Vec<String> {
        self.receiver.lock().unwrap().try_iter().collect()
    }

    /// No more queueing: what is left in the queue, and what comes later, goes to the console directly
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        for line in self.drain() {
            Self::print_direct(&line);
        }
    }
}

struct QueueOutput(Arc<OutputQueue>);

impl ExternalOutput for QueueOutput {
    fn drain(&mut self) -> io::Result<Vec<String>> {
        Ok(self.0.drain())
    }
}

/// What the console outputs of MCDR are written to, while the advanced console is on
struct QueueWriter {
    queue: Arc<OutputQueue>,
    /// what is written of the line that has not ended yet
    pending: Vec<u8>,
    /// The thread of the prompt: it cannot wait for the queue to be printed, since it is the one that prints
    console_thread: ThreadId,
}

impl Write for QueueWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line[..end]).trim_end_matches('\r').to_string();
            self.queue.push(line, thread::current().id() != self.console_thread);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The line editor of the advanced console, and the switch between it and the basic input
struct ConsoleKit {
    tr: Translator,
    enabled: AtomicBool,
    /// It is locked while prompting
    editor: Mutex<Option<Reedline>>,
    output: Mutex<Option<Arc<OutputQueue>>>,
    break_signal: Arc<AtomicBool>,
}

impl ConsoleKit {
    fn new(tr: Translator) -> Self {
        Self {
            tr,
            enabled: AtomicBool::new(false),
            editor: Mutex::new(None),
            output: Mutex::new(None),
            break_signal: Arc::new(AtomicBool::new(false)),
        }
    }

    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// To be called on the console thread
    fn start_kits(&self, mcdr_server: &ServerHandle) {
        let logger = MCDReforgedLogger::get();
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            logger.debug("The console is not a terminal, using basic input instead of advanced console");
            return;
        }

        let suggester = Arc::new(CachedSuggestionProvider::new(mcdr_server.clone()));
        let mut keybindings = default_emacs_keybindings();
        let open_menu =
            ReedlineEvent::UntilFound(vec![ReedlineEvent::Menu(COMPLETION_MENU.to_string()), ReedlineEvent::MenuNext]);
        keybindings.add_binding(KeyModifiers::NONE, KeyCode::Tab, open_menu);
        keybindings.add_binding(KeyModifiers::SHIFT, KeyCode::BackTab, ReedlineEvent::MenuPrevious);

        let queue = Arc::new(OutputQueue::new());
        let editor = Reedline::create()
            .with_completer(Box::new(CommandCompleter { suggester: suggester.clone() }))
            .with_menu(ReedlineMenu::EngineCompleter(Box::new(ColumnarMenu::default().with_name(COMPLETION_MENU))))
            .with_edit_mode(Box::new(Emacs::new(keybindings)))
            .with_hinter(Box::new(CommandArgumentSuggester { suggester }))
            .with_ansi_colors(!MCColorFormatControl::is_console_color_disabled())
            .with_external_printer(QueueOutput(queue.clone()))
            .with_poll_interval(OUTPUT_POLL_INTERVAL)
            .with_break_signal(self.break_signal.clone());

        *self.editor.lock().unwrap() = Some(editor);
        *self.output.lock().unwrap() = Some(queue.clone());
        SyncStdout::update_stdout(Box::new(QueueWriter { queue, pending: Vec::new(), console_thread: thread::current().id() }));
        self.enabled.store(true, Ordering::Relaxed);
        logger.debug("Advanced console enabled");
    }

    /// `on_console_thread`: the prompt is not running, since it is its thread that calls
    fn stop_kits(&self, on_console_thread: bool) {
        if self.enabled.swap(false, Ordering::Relaxed) {
            MCDReforgedLogger::get().info(self.tr.tr("stopping_kits", fmt_args![]));

            if !on_console_thread {
                // make sure in the console thread, the prompt ends
                self.break_signal.store(true, Ordering::Relaxed);
                drop(self.editor.lock().unwrap());
            }
            if let Some(queue) = self.output.lock().unwrap().take() {
                queue.close();
            }
            SyncStdout::update_stdout(Box::new(io::stdout()));
        }
    }

    fn get_input(&self) -> Result<Vec<String>, InputError> {
        if self.is_enabled() {
            let mut editor = self.editor.lock().unwrap();
            let Some(editor) = editor.as_mut().filter(|_| self.is_enabled()) else {
                return Ok(Vec::new());
            };
            match editor.read_line(&ConsolePrompt) {
                // It's possible to get a string wth multiple lines when pasting (#146)
                Ok(Signal::Success(input)) => Ok(input.lines().map(str::to_string).collect()),
                Ok(Signal::CtrlC(_)) => Err(InputError::Interrupted("KeyboardInterrupt")),
                Ok(Signal::CtrlD) => Err(InputError::Interrupted("EOFError")),
                Ok(_) => Ok(Vec::new()),
                Err(e) => Err(InputError::Io(e)),
            }
        } else {
            let stdin = io::stdin();
            let mut line = String::new();
            match stdin.read_line(&mut line) {
                // a terminal tells an end for ctrl + d, and has more to read after that
                Ok(0) if !stdin.is_terminal() => Err(InputError::Closed),
                Ok(_) => Ok(vec![line.trim_end_matches(['\r', '\n']).to_string()]),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => Ok(Vec::new()),
                Err(e) => Err(InputError::Io(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::builder::common::CommandSuggestion;

    #[test]
    fn completions() {
        let suggestions = CommandSuggestions::from(vec![
            CommandSuggestion::new("!!MCDR ", "status"),
            CommandSuggestion::new("!!MCDR ", "plugin"),
            CommandSuggestion::new("!!MCDR ", "plg"),
            CommandSuggestion::new("!!MCDR ", "plugin"),
        ]);
        let pairs = |input: &str| get_completions(&suggestions, input);
        let pair = |command: &str, display: &str| (command.to_string(), display.to_string());
        assert_eq!(
            pairs("!!MCDR "),
            [pair("!!MCDR plg", "plg"), pair("!!MCDR plugin", "plugin"), pair("!!MCDR status", "status")]
        );
        assert_eq!(pairs("!!MCDR pl"), [pair("!!MCDR plg", "plg"), pair("!!MCDR plugin", "plugin")]);
        assert!(pairs("!!MCDR x").is_empty() && pairs("other").is_empty());
    }

    #[test]
    fn output_queue() {
        let queue = Arc::new(OutputQueue::new());
        let mut writer = QueueWriter { queue: queue.clone(), pending: Vec::new(), console_thread: thread::current().id() };
        writer.write_all(b"first line\r\nsecond ").unwrap();
        writer.write_all("line 中文\n\nthird".as_bytes()).unwrap();
        assert_eq!(QueueOutput(queue.clone()).drain().unwrap(), ["first line", "second line 中文", ""]);
        writer.write_all(b"\n").unwrap();
        assert_eq!(queue.drain(), ["third"]);

        // a full queue does not block the thread that prints it
        for i in 0..OUTPUT_QUEUE_SIZE + 5 {
            writer.write_all(format!("line {i}\n").as_bytes()).unwrap();
        }
        assert_eq!(queue.drain().len(), OUTPUT_QUEUE_SIZE);
        queue.close();
        writer.write_all(b"after close\n").unwrap();
        assert!(queue.drain().is_empty());
    }
}
