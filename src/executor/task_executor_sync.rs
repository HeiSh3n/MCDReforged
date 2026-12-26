//! Port of `mcdreforged/executor/task_executor_sync.py` and `mcdreforged/executor/task_executor_common.py`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use super::background_thread_executor::{BackgroundThreadExecutor, ExecutorThread};
use super::task_executor_queue::{QueueFull, TaskPriority, TaskQueue, TaskQueueItem};
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_server::ServerHandle;
use crate::plugin::types::plugin::PluginRef;
use crate::translation::translation_text::translate;
use crate::utils::future::{task_error, Future, TaskError};
use crate::utils::misc_utils::panic_message;

/// The optional arguments of [`SyncTaskExecutor::submit_with`]
#[derive(Clone)]
pub struct SubmitOptions {
    pub priority: TaskPriority,
    /// If the queue of the priority is full, it is an error instead of waiting
    pub raise_if_full: bool,
    /// The plugin that the task is for
    pub plugin: Option<PluginRef>,
}

impl Default for SubmitOptions {
    fn default() -> Self {
        Self { priority: TaskPriority::Regular, raise_if_full: false, plugin: None }
    }
}

impl SubmitOptions {
    pub fn priority(mut self, priority: TaskPriority) -> Self {
        self.priority = priority;
        self
    }

    pub fn raise_if_full(mut self, raise_if_full: bool) -> Self {
        self.raise_if_full = raise_if_full;
        self
    }

    pub fn plugin(mut self, plugin: Option<PluginRef>) -> Self {
        self.plugin = plugin;
        self
    }
}

/// Run the task, and turn a panic of it into an error. The error is logged like a failed task of upstream is
pub(crate) fn run_task<T>(func: impl FnOnce() -> Result<T, TaskError>) -> Result<T, TaskError> {
    let result = match catch_unwind(AssertUnwindSafe(func)) {
        Ok(result) => result,
        Err(payload) => Err(task_error(panic_message(payload))),
    };
    if let Err(e) = &result {
        MCDReforgedLogger::get().exception(translate("mcdreforged.task_executor.error", &[], &[]), e);
    }
    result
}

/// The executor that runs the tasks of MCDR and of the plugins, one by one on its thread
pub struct SyncTaskExecutor {
    thread: ExecutorThread,
    mcdr_server: ServerHandle,
    task_queue: TaskQueue,
    running_plugins: Mutex<Vec<PluginRef>>,
}

impl SyncTaskExecutor {
    pub fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        Arc::new(Self {
            thread: ExecutorThread::new("TaskExecutor"),
            mcdr_server,
            task_queue: TaskQueue::new(),
            running_plugins: Mutex::new(Vec::new()),
        })
    }

    pub fn extract_tasks_from(&self, other: &SyncTaskExecutor) {
        let tasks = other.task_queue.drain_all_tasks();
        let count = tasks.len();
        for task in tasks {
            let _ = self.task_queue.put(task, true);
        }
        MCDReforgedLogger::get()
            .mdebug(format!("Extracted {count} tasks from the previous executor"), Some(DebugOption::TaskExecutor));
    }

    pub fn get_queue_sizes(&self) -> [(TaskPriority, usize); 4] {
        self.task_queue.queue_sizes()
    }

    fn put(&self, func: Box<dyn FnOnce() + Send>, options: SubmitOptions) -> Result<(), QueueFull> {
        if self.thread.thread().is_some() && !self.thread.is_thread_alive() {
            MCDReforgedLogger::get().error(format!("Submitting task to a dead task executor {}", self.thread.get_name()));
        }
        let item = TaskQueueItem { func, priority: options.priority, plugin: options.plugin };
        self.task_queue.put(item, !options.raise_if_full)
    }

    fn new_future<T>(&self) -> Future<T> {
        match self.thread.thread() {
            Some(thread) => Future::with_runner(&thread),
            None => Future::new(),
        }
    }

    /// Submit a regular task, and get the future of its result
    pub fn submit<T: Send + 'static>(&self, func: impl FnOnce() -> T + Send + 'static) -> Future<T> {
        self.submit_with(func, SubmitOptions::default()).expect("a blocking submit never fails")
    }

    pub fn submit_with<T: Send + 'static>(
        &self,
        func: impl FnOnce() -> T + Send + 'static,
        options: SubmitOptions,
    ) -> Result<Future<T>, QueueFull> {
        self.submit_fallible(move || Ok(func()), options)
    }

    /// Submit a task that might fail. The error of the task is logged, and it is what the future ends with
    pub fn submit_fallible<T: Send + 'static>(
        &self,
        func: impl FnOnce() -> Result<T, TaskError> + Send + 'static,
        options: SubmitOptions,
    ) -> Result<Future<T>, QueueFull> {
        let future = self.new_future();
        let task_future = future.clone();
        let task = move || match run_task(func) {
            Ok(value) => drop(task_future.set_result(value)),
            Err(e) => drop(task_future.set_error(e)),
        };
        self.put(Box::new(task), options)?;
        Ok(future)
    }

    /// Submit a task that nobody waits for
    pub fn submit_no_future(&self, func: impl FnOnce() + Send + 'static, options: SubmitOptions) -> Result<(), QueueFull> {
        self.put(
            Box::new(move || {
                let _ = run_task(move || {
                    func();
                    Ok(())
                });
            }),
            options,
        )
    }

    /// The plugin that the running task is for
    pub fn get_running_plugin(&self) -> Option<PluginRef> {
        self.running_plugins.lock().unwrap().last().cloned()
    }

    /// Stop after all tasks that are in the queue now are done
    pub fn soft_stop(&self) {
        let sentinel = TaskQueueItem { func: Box::new(|| {}), priority: TaskPriority::Sentinel, plugin: None };
        let _ = self.task_queue.put(sentinel, true);
    }

    fn with_plugin<T>(&self, plugin: Option<&PluginRef>, func: impl FnOnce() -> T) -> T {
        assert!(self.thread.is_on_thread());
        let Some(plugin) = plugin else {
            return func();
        };
        struct PopGuard<'a>(&'a Mutex<Vec<PluginRef>>);
        impl Drop for PopGuard<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().pop();
            }
        }
        self.running_plugins.lock().unwrap().push(plugin.clone());
        let _guard = PopGuard(&self.running_plugins);
        func()
    }

    /// Run the function. If it is on the thread of the executor, the plugin is what [`Self::get_running_plugin`] gives meanwhile
    pub fn with_plugin_if_on_thread<T>(&self, plugin: &PluginRef, func: impl FnOnce() -> T) -> T {
        if self.thread.is_on_thread() {
            self.with_plugin(Some(plugin), func)
        } else {
            func()
        }
    }
}

impl BackgroundThreadExecutor for SyncTaskExecutor {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    fn should_keep_looping(&self) -> bool {
        !self.thread.is_stopped() && !self.mcdr_server.upgrade().is_none_or(|server| server.is_mcdr_exit())
    }

    fn tick(&self) {
        let task = self.task_queue.get();
        if task.priority == TaskPriority::Sentinel {
            self.stop();
            return;
        }
        self.with_plugin(task.plugin.as_ref(), task.func);
    }
}
