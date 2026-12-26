//! Port of `mcdreforged/info_reactor/info_reactor_manager.py`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use super::abstract_info_reactor::AbstractInfoReactor;
use super::info::{Info, InfoActionFlag};
use super::info_filter::InfoFilterHolder;
use super::reactors::{GeneralReactor, PlayerReactor, ServerReactor};
use crate::constants::core;
use crate::executor::task_executor_queue::TaskPriority;
use crate::executor::task_executor_sync::SubmitOptions;
use crate::fmt_args;
use crate::logging::{DebugOption, ServerOutputLogger};
use crate::mcdr_config::MCDReforgedConfig;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::translation::translator::Translator;
use crate::utils::future::task_error;
use crate::utils::misc_utils::panic_message;
use crate::utils::pyformat::repr_str;

pub struct InfoReactorManager {
    mcdr_server: ServerHandle,
    last_queue_full_warn_time: Mutex<Option<Instant>>,
    server_output_logger: ServerOutputLogger,
    reactors: RwLock<Vec<Arc<dyn AbstractInfoReactor>>>,
    tr: Translator,
    info_filter_holders: RwLock<Vec<InfoFilterHolder>>,
}

impl InfoReactorManager {
    pub fn new(mcdr_server: ServerHandle) -> Self {
        Self {
            mcdr_server,
            last_queue_full_warn_time: Mutex::new(None),
            server_output_logger: ServerOutputLogger::new("Server"),
            reactors: RwLock::default(),
            tr: Translator::internal("info_reactor_manager"),
            info_filter_holders: RwLock::default(),
        }
    }

    pub fn on_mcdr_config_loaded(&self, config: &MCDReforgedConfig, _log: bool) {
        self.register_reactors(config.custom_info_reactors.as_deref());
    }

    pub fn set_info_filters(&self, info_filter_holders: Vec<InfoFilterHolder>) {
        *self.info_filter_holders.write().unwrap() = info_filter_holders;
    }

    pub fn register_reactors(&self, custom_reactor_class_paths: Option<&[String]>) {
        let server = self.mcdr_server.get();
        let mut reactors: Vec<Arc<dyn AbstractInfoReactor>> = vec![
            Arc::new(GeneralReactor(self.mcdr_server.clone())),
            Arc::new(ServerReactor(self.mcdr_server.clone())),
            Arc::new(PlayerReactor(self.mcdr_server.clone())),
        ];
        for class_path in custom_reactor_class_paths.unwrap_or_default() {
            let loaded = match server.plugin_runtime() {
                Some(runtime) => runtime.load_info_reactor(class_path, &server),
                None => Err(task_error("the python runtime is not available")),
            };
            match loaded {
                Err(e) => server.logger.exception(format!("Fail to load info reactor from {}", repr_str(class_path)), e),
                Ok(reactor) => {
                    server
                        .logger
                        .mdebug(format!("Loaded info reactor {} from {class_path}", reactor.name()), Some(DebugOption::Reactor));
                    reactors.push(reactor);
                }
            }
        }
        *self.reactors.write().unwrap() = reactors;
    }

    fn reactors(&self) -> Vec<Arc<dyn AbstractInfoReactor>> {
        self.reactors.read().unwrap().clone()
    }

    pub fn process_info(&self, info: &Arc<Info>) {
        for reactor in self.reactors() {
            let result = catch_unwind(AssertUnwindSafe(|| reactor.react(info)))
                .unwrap_or_else(|payload| Err(task_error(panic_message(payload))));
            if let Err(e) = result {
                self.mcdr_server.get().logger.exception(self.tr.tr("react.error", fmt_args![reactor.name()]), e);
            }
        }
    }

    fn send_to_server(server: &MCDReforgedServer, info: &Info) {
        if let Some(content) = &info.content {
            if info.is_from_console() && info.action_flag.contains(InfoActionFlag::SEND_TO_SERVER) {
                server.send(content);
            }
        }
    }

    fn do_info_process_then_send_to_server(&self, server: &Arc<MCDReforgedServer>, info: &Arc<Info>) {
        let (task_server, task_info) = (server.clone(), info.clone());
        let process_info_wrapper = move || {
            task_server.reactor_manager.process_info(&task_info);
            Self::send_to_server(&task_server, &task_info);
        };
        let options = SubmitOptions::default().priority(TaskPriority::Info).raise_if_full(!info.is_user());
        if server.task_executor().submit_no_future(process_info_wrapper, options).is_err() {
            let mut last_queue_full_warn_time = self.last_queue_full_warn_time.lock().unwrap();
            let warn_interval = Duration::from_secs(core::REACTOR_QUEUE_FULL_WARN_INTERVAL_SEC);
            if last_queue_full_warn_time.is_none_or(|time| time.elapsed() >= warn_interval) {
                *last_queue_full_warn_time = Some(Instant::now());
                server.logger.warning(self.tr.tr("info_queue.full", fmt_args![]));
            } else {
                server.logger.mdebug(self.tr.tr("info_queue.full", fmt_args![]), Some(DebugOption::Reactor));
            }
            Self::send_to_server(server, info);
        }
    }

    /// MCDR starts to process the info
    pub fn put_info(&self, info: Info) -> Arc<Info> {
        let server = self.mcdr_server.get();
        let info = Arc::new(info);
        info.attach_and_finalize(&server, None);

        for ifh in self.info_filter_holders.read().unwrap().clone() {
            if ifh.filter.filter_server_info(&info) == Some(false) {
                info.action_flag.set(InfoActionFlag::discarded());
                if server.logger.should_log_debug(Some(DebugOption::Handler)) {
                    server.logger.debug(format!(
                        "Server info is discarded by filter {} from {}",
                        ifh.filter.repr(),
                        ifh.plugin.get_name()
                    ));
                }
            }
        }

        if info.action_flag.get() == InfoActionFlag::discarded() {
            if server.logger.should_log_debug(Some(DebugOption::Handler)) {
                server.logger.debug(format!("Server info {info:?} is discarded, fast return"));
            }
            return info;
        }

        // echo to console
        if info.is_from_server() && info.action_flag.contains(InfoActionFlag::ECHO_TO_CONSOLE) {
            self.server_output_logger.info(&info.raw_content, server.config().write_server_output_to_log_file);
        }

        if info.action_flag.contains(InfoActionFlag::PROCESS) {
            self.do_info_process_then_send_to_server(&server, &info);
        } else {
            // send to server now
            Self::send_to_server(&server, &info);
        }
        info
    }

    pub fn on_server_start(&self) {
        for reactor in self.reactors() {
            reactor.on_server_start();
        }
    }

    pub fn on_server_stop(&self) {
        for reactor in self.reactors() {
            reactor.on_server_stop();
        }
    }
}
