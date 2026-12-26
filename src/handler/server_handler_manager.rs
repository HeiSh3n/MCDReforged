//! Port of `mcdreforged/handler/server_handler_manager.py` and `mcdreforged/handler/plugin_provided_server_handler_holder.py`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;

use super::{BasicHandler, BungeecordHandler, MinecraftHandler, ServerHandler, VelocityHandler};
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_config::MCDReforgedConfig;
use crate::mcdr_server::ServerHandle;
use crate::plugin::types::plugin::{same_plugin, PluginRef};
use crate::translation::translator::Translator;
use crate::utils::pyformat::repr_str;

/// The server handler that a plugin provides
#[derive(Clone)]
pub struct PluginProvidedServerHandlerHolder {
    pub server_handler: Arc<dyn ServerHandler>,
    pub plugin: PluginRef,
}

impl PartialEq for PluginProvidedServerHandlerHolder {
    fn eq(&self, other: &Self) -> bool {
        same_handler(&self.server_handler, &other.server_handler) && same_plugin(&self.plugin, &other.plugin)
    }
}

fn same_handler(a: &Arc<dyn ServerHandler>, b: &Arc<dyn ServerHandler>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

#[derive(Default)]
struct State {
    handlers: IndexMap<String, Arc<dyn ServerHandler>>,
    plugin_provided_server_handler_holder: Option<PluginProvidedServerHandlerHolder>,
    current_configured_handler_name: Option<String>,
    current_configured_handler_invalid_warned: bool,
}

pub struct ServerHandlerManager {
    mcdr_server: ServerHandle,
    logger: MCDReforgedLogger,
    tr: Translator,
    basic_handler: Arc<dyn ServerHandler>,
    state: Mutex<State>,
    /// Automation for lazy
    handler_detector: HandlerDetector,
}

impl ServerHandlerManager {
    pub fn new(mcdr_server: ServerHandle) -> Self {
        Self {
            handler_detector: HandlerDetector::new(mcdr_server.clone()),
            mcdr_server,
            logger: MCDReforgedLogger::get(),
            tr: Translator::internal("server_handler_manager"),
            basic_handler: Arc::new(BasicHandler),
            state: Mutex::default(),
        }
    }

    pub fn on_mcdr_config_loaded(&self, config: &MCDReforgedConfig, log: bool) {
        self.register_handlers(config.custom_handlers.as_deref());
        self.set_configured_handler(&config.handler);
        if log {
            match self.get_plugin_provided_server_handler_holder() {
                Some(psh) => self.logger.info(self.tr.tr(
                    "on_config_changed.handler_set_overridden",
                    fmt_args![&config.handler, psh.server_handler.get_name(), psh.plugin.get_name()],
                )),
                None => self.logger.info(self.tr.tr("on_config_changed.handler_set", fmt_args![&config.handler])),
            }
        }
    }

    pub fn register_handlers(&self, custom_handler_class_paths: Option<&[String]>) {
        let mut handlers: IndexMap<String, Arc<dyn ServerHandler>> = IndexMap::new();
        let builtin_handlers: [Arc<dyn ServerHandler>; 11] = [
            self.basic_handler.clone(),
            Arc::new(MinecraftHandler::vanilla()),
            Arc::new(MinecraftHandler::bukkit()),
            Arc::new(MinecraftHandler::bukkit14()),
            Arc::new(MinecraftHandler::forge()),
            Arc::new(MinecraftHandler::cat_server()),
            Arc::new(MinecraftHandler::arclight()),
            Arc::new(MinecraftHandler::beta18()),
            Arc::new(BungeecordHandler::bungeecord()),
            Arc::new(BungeecordHandler::waterfall()),
            Arc::new(VelocityHandler::new()),
        ];
        for handler in builtin_handlers {
            handlers.insert(handler.get_name(), handler);
        }
        for class_path in custom_handler_class_paths.unwrap_or_default() {
            let loaded = match self.mcdr_server.upgrade().and_then(|server| server.plugin_runtime()) {
                Some(runtime) => runtime.load_server_handler(class_path),
                None => Err(crate::utils::future::task_error("the python runtime is not available")),
            };
            match loaded {
                Err(e) => self.logger.exception(format!("Fail to load info handler from {}", repr_str(class_path)), e),
                Ok(handler) => {
                    let name = handler.get_name();
                    if handlers.contains_key(&name) {
                        self.logger
                            .error(format!("Handler with name {name} from path {class_path} is already registered, ignored"));
                    } else {
                        handlers.insert(name.clone(), handler);
                        self.logger.mdebug(format!("Loaded info handler {name} from {class_path}"), Some(DebugOption::Handler));
                    }
                }
            }
        }
        self.state.lock().unwrap().handlers = handlers;
    }

    /// The handlers that are registered, by name
    pub fn handlers(&self) -> IndexMap<String, Arc<dyn ServerHandler>> {
        self.state.lock().unwrap().handlers.clone()
    }

    fn current_configured_handler(&self, state: &mut State) -> Arc<dyn ServerHandler> {
        let handler_name = state.current_configured_handler_name.clone();
        match handler_name.as_ref().and_then(|name| state.handlers.get(name)) {
            Some(handler) => handler.clone(),
            None => {
                if !state.current_configured_handler_invalid_warned {
                    let name = handler_name.map_or_else(|| "None".to_string(), |name| repr_str(&name));
                    self.logger.error(format!("Fail to load configured handler with name {name}"));
                    self.logger.error("Fallback basic handler is used, MCDR might not works correctly");
                    state.current_configured_handler_invalid_warned = true;
                }
                self.basic_handler.clone()
            }
        }
    }

    pub fn set_configured_handler(&self, handler_name: &str) {
        let mut state = self.state.lock().unwrap();
        if state.current_configured_handler_name.as_deref() != Some(handler_name) {
            self.shutdown_handler_detection();
        }
        state.current_configured_handler_name = Some(handler_name.to_string());
        state.current_configured_handler_invalid_warned = false;
    }

    pub fn set_plugin_provided_server_handler_holder(&self, psh: Option<PluginProvidedServerHandlerHolder>) {
        let mut state = self.state.lock().unwrap();
        if psh != state.plugin_provided_server_handler_holder {
            match &psh {
                Some(psh) => self
                    .logger
                    .info(self.tr.tr("plugin_provided.set", fmt_args![psh.server_handler.get_name(), psh.plugin.get_name()])),
                None => {
                    let configured = self.current_configured_handler(&mut state);
                    self.logger.info(self.tr.tr("plugin_provided.unset", fmt_args![configured.get_name()]));
                }
            }
            self.shutdown_handler_detection();
        }
        state.plugin_provided_server_handler_holder = psh;
    }

    pub fn get_basic_handler(&self) -> Arc<dyn ServerHandler> {
        self.basic_handler.clone()
    }

    pub fn get_plugin_provided_server_handler_holder(&self) -> Option<PluginProvidedServerHandlerHolder> {
        self.state.lock().unwrap().plugin_provided_server_handler_holder.clone()
    }

    pub fn get_current_handler(&self) -> Arc<dyn ServerHandler> {
        let mut state = self.state.lock().unwrap();
        match &state.plugin_provided_server_handler_holder {
            Some(psh) => psh.server_handler.clone(),
            None => self.current_configured_handler(&mut state),
        }
    }

    pub fn get_current_handler_name(&self) -> Option<String> {
        let state = self.state.lock().unwrap();
        match &state.plugin_provided_server_handler_holder {
            Some(psh) => Some(psh.server_handler.get_name()),
            None => state.current_configured_handler_name.clone(),
        }
    }

    // Automation for lazy

    pub fn start_handler_detection(&self) {
        self.handler_detector.start_handler_detection();
    }

    fn shutdown_handler_detection(&self) {
        self.handler_detector.shutdown_handler_detection();
    }

    pub fn detect_text(&self, text: &str) {
        self.handler_detector.detect_text(text);
    }
}

/// Tells if the handler that is in use is the one that understands the output of the server best
struct HandlerDetector {
    mcdr_server: ServerHandle,
    running_flag: Arc<AtomicBool>,
    /// `None` is what shuts the detection down
    text_sender: Mutex<Option<Sender<Option<String>>>>,
}

impl HandlerDetector {
    /// At least 20 messages
    const HANDLER_DETECTION_MINIMUM_SAMPLE_COUNT: usize = 20;
    /// will do sample for 1 minute
    const HANDLER_DETECTION_MINIMUM_SAMPLING_TIME: Duration = Duration::from_secs(60);

    fn new(mcdr_server: ServerHandle) -> Self {
        Self { mcdr_server, running_flag: Arc::default(), text_sender: Mutex::new(None) }
    }

    fn is_detection_running(&self) -> bool {
        self.running_flag.load(Ordering::Acquire)
    }

    fn start_handler_detection(&self) {
        let mut text_sender = self.text_sender.lock().unwrap();
        if self.running_flag.swap(true, Ordering::AcqRel) {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        *text_sender = Some(sender);
        let (mcdr_server, running_flag) = (self.mcdr_server.clone(), self.running_flag.clone());
        let spawned = crate::utils::thread_utils::start_thread("HandlerDetector", move || {
            let success_count = sample(&mcdr_server, &receiver);
            running_flag.store(false, Ordering::Release);
            if let Some((success_count, text_count)) = success_count {
                report(&mcdr_server, &success_count, text_count);
            }
        });
        if let Err(e) = spawned {
            self.running_flag.store(false, Ordering::Release);
            MCDReforgedLogger::get().exception("Failed to start the handler detection", e);
        }
    }

    fn shutdown_handler_detection(&self) {
        // do nothing if it's called before the detection starts
        if self.is_detection_running() {
            self.send(None);
        }
    }

    fn detect_text(&self, text: &str) {
        if self.is_detection_running() {
            self.send(Some(text.to_string()));
        }
    }

    fn send(&self, item: Option<String>) {
        if let Some(sender) = &*self.text_sender.lock().unwrap() {
            let _ = sender.send(item);
        }
    }
}

/// Count how many texts each handler can parse. It is `None` if the detection gets shut down
fn sample(mcdr_server: &ServerHandle, receiver: &Receiver<Option<String>>) -> Option<(IndexMap<String, usize>, usize)> {
    let start_time = Instant::now();
    let mut text_count = 0;
    let mut success_count: IndexMap<String, usize> = IndexMap::new();
    loop {
        if start_time.elapsed() >= HandlerDetector::HANDLER_DETECTION_MINIMUM_SAMPLING_TIME
            && text_count >= HandlerDetector::HANDLER_DETECTION_MINIMUM_SAMPLE_COUNT
        {
            return Some((success_count, text_count));
        }
        let text = match receiver.recv_timeout(Duration::from_secs(1)) {
            Ok(Some(text)) => text,
            Err(RecvTimeoutError::Timeout) => continue,
            // shutdown
            Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                MCDReforgedLogger::get().debug("Handler detection has shutdown");
                return None;
            }
        };
        let server = mcdr_server.upgrade()?;
        let manager = &server.server_handler_manager;

        text_count += 1;
        let mut handlers: Vec<Arc<dyn ServerHandler>> = manager.handlers().into_values().collect();
        let current_handler = manager.get_current_handler();
        if !handlers.iter().any(|handler| same_handler(handler, &current_handler)) {
            handlers.push(current_handler);
        }
        for handler in handlers {
            if !same_handler(&handler, &manager.basic_handler)
                && handler.parse_server_stdout(&handler.pre_parse_server_stdout(&text)).is_ok()
            {
                *success_count.entry(handler.get_name()).or_default() += 1;
            }
        }
    }
}

/// Warn if the current handler is not one of those that parse the most texts
fn report(mcdr_server: &ServerHandle, success_count: &IndexMap<String, usize>, total: usize) {
    let Some(server) = mcdr_server.upgrade() else {
        return;
    };
    let manager = &server.server_handler_manager;
    let Some(best_count) = success_count.values().copied().max() else {
        return;
    };
    let best_handler_names: Vec<&String> =
        success_count.iter().filter(|(_, count)| **count == best_count).map(|(name, _)| name).collect();

    let current_handler = manager.get_current_handler();
    let mut current_handler_name = current_handler.get_name();
    let current_count = success_count.get(&current_handler_name).copied().unwrap_or(0);

    if !best_handler_names.contains(&&current_handler_name) {
        if let Some(psh) = manager.get_plugin_provided_server_handler_holder() {
            if same_handler(&current_handler, &psh.server_handler) {
                current_handler_name = format!("{current_handler_name} ({})", psh.plugin.get_name());
            }
        }
        let percent = |count: usize| (10000.0 * count as f64 / total as f64).round() / 100.0;
        let tr = Translator::internal("server_handler_manager");
        server.logger.warning(tr.tr("handler_detection.result1", fmt_args![]));
        server.logger.warning(
            tr.tr("handler_detection.result2", fmt_args![current_handler_name, percent(current_count), current_count, total]),
        );
        for best_handler_name in best_handler_names {
            server.logger.warning(
                tr.tr("handler_detection.result3", fmt_args![best_handler_name, percent(best_count), best_count, total]),
            );
        }
    }
}
