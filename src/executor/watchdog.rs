//! Port of `mcdreforged/executor/watchdog.py`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::background_thread_executor::{start_executor, BackgroundThreadExecutor, ExecutorThread};
use super::task_executor_queue::TaskPriority;
use super::task_executor_sync::{SubmitOptions, SyncTaskExecutor};
use crate::fmt_args;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::plugin::types::plugin::PluginRef;
use crate::translation::translator::Translator;
use crate::utils::future::Future;

pub struct WatchDog {
    thread: ExecutorThread,
    mcdr_server: ServerHandle,
    tr: Translator,
    monitoring: AtomicBool,
}

/// See [`WatchDog::pausing`]
pub struct WatchDogPause<'a>(&'a WatchDog);

impl Drop for WatchDogPause<'_> {
    fn drop(&mut self) {
        self.0.resume();
    }
}

impl WatchDog {
    /// seconds
    pub const DEFAULT_NO_RESPOND_THRESHOLD: f64 = 10.0;

    pub fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        Arc::new(Self {
            thread: ExecutorThread::new("WatchDog"),
            mcdr_server,
            tr: Translator::internal("watchdog"),
            monitoring: AtomicBool::new(false),
        })
    }

    /// Start the thread of the watchdog, and start monitoring
    pub fn start(self: &Arc<Self>) -> std::io::Result<()> {
        start_executor(self)?;
        self.resume();
        Ok(())
    }

    pub fn is_monitoring(&self) -> bool {
        self.monitoring.load(Ordering::Acquire)
    }

    pub fn pause(&self) {
        self.monitoring.store(false, Ordering::Release);
    }

    pub fn resume(&self) {
        self.monitoring.store(true, Ordering::Release);
    }

    /// Pause the monitoring until the returned guard is dropped
    #[must_use = "the monitoring resumes as soon as the guard is dropped"]
    pub fn pausing(&self) -> WatchDogPause<'_> {
        self.pause();
        WatchDogPause(self)
    }

    fn wait_future<T>(&self, future: &Future<T>, timeout: f64) -> bool {
        let n = 5;
        for _ in 0..n {
            if !self.is_monitoring() || future.wait(Some(Duration::from_secs_f64(timeout / n as f64))) || !self.is_monitoring() {
                return true;
            }
        }
        false
    }

    fn show_executor(
        &self,
        server: &MCDReforgedServer,
        executor: &dyn BackgroundThreadExecutor,
        plugin: Option<PluginRef>,
        no_respond_threshold: f64,
        can_rebuild: bool,
    ) {
        let stack = server.executor_thread_stack(executor);
        self.show_thread(server, executor.get_name(), stack, plugin, no_respond_threshold, can_rebuild);
    }

    fn show_thread(
        &self,
        server: &MCDReforgedServer,
        thread_name: String,
        stack: Vec<String>,
        plugin: Option<PluginRef>,
        no_respond_threshold: f64,
        can_rebuild: bool,
    ) {
        let plugin = plugin.map_or_else(|| "None".to_string(), |plugin| plugin.get_name());
        server.logger.warning(self.tr.tr("task_executor_no_response.line1", fmt_args![&thread_name, no_respond_threshold]));
        server.logger.warning(self.tr.tr("task_executor_no_response.line2", fmt_args![&thread_name, plugin]));

        for line in stack {
            server.logger.warning(line);
        }

        if can_rebuild {
            server.logger.warning(self.tr.tr("task_executor_no_response.line3", fmt_args![&thread_name]));
        }
    }

    fn check_sync_task_executor(&self, server: &Arc<MCDReforgedServer>, no_respond_threshold: f64) {
        let executor = server.task_executor();
        let Ok(future) = executor.submit_with(|| {}, SubmitOptions::default().priority(TaskPriority::High)) else {
            return;
        };
        if self.wait_future(&future, no_respond_threshold) {
            return;
        }

        self.show_executor(server, &*executor, executor.get_running_plugin(), no_respond_threshold, true);

        executor.soft_stop(); // Soft-stop it, in case it turns alive somehow
        executor.executor_thread().set_name(executor.get_name() + " (no response)");

        let new_executor = SyncTaskExecutor::new(server.handle());
        new_executor.extract_tasks_from(&executor);
        if let Err(e) = start_executor(&new_executor) {
            server.logger.exception("Failed to start a new task executor", e);
            return;
        }
        server.set_task_executor(new_executor);
    }

    fn check_async_task_executor(&self, server: &Arc<MCDReforgedServer>, no_respond_threshold: f64) {
        let executor = &server.async_task_executor;
        let future: Future<()> = Future::new();
        let probe = future.clone();
        executor.call_soon_threadsafe(move || {
            probe.cancel();
        });

        if self.wait_future(&future, no_respond_threshold) {
            return;
        }

        self.show_executor(server, &**executor, executor.get_running_plugin(), no_respond_threshold, false);
    }

    /// The coroutines of the plugins run in the event loop of python: one that does not yield blocks all of them
    fn check_coroutine_executor(&self, server: &Arc<MCDReforgedServer>, no_respond_threshold: f64) {
        let Some(runtime) = server.plugin_runtime() else {
            return;
        };
        let future: Future<()> = Future::new();
        let probe = future.clone();
        let probing = runtime.probe_coroutine_executor(Box::new(move || {
            probe.cancel();
        }));
        if !probing || self.wait_future(&future, no_respond_threshold) {
            return;
        }

        // the thread that python made for the event loop has the name of the async task executor
        let thread_name = server.async_task_executor.get_name();
        let stacks = runtime.thread_stacks();
        let stack = stacks.into_iter().find(|stack| !stack.native && stack.name == thread_name).map(|stack| stack.lines);
        self.show_thread(server, thread_name, stack.unwrap_or_default(), None, no_respond_threshold, false);
    }

    fn check_stuffs(&self) {
        let Some(server) = self.mcdr_server.upgrade() else {
            return;
        };
        let no_respond_threshold = server.config().watchdog_threshold as f64; // in seconds

        if no_respond_threshold <= 0.0 || !self.is_monitoring() {
            return;
        }

        self.check_sync_task_executor(&server, no_respond_threshold);
        self.check_async_task_executor(&server, no_respond_threshold);
        self.check_coroutine_executor(&server, no_respond_threshold);
    }
}

impl BackgroundThreadExecutor for WatchDog {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    fn tick(&self) {
        thread::sleep(Duration::from_millis(100));
        self.check_stuffs();
    }
}
