//! Port of `mcdreforged/executor/task_executor_async.py`.
//!
//! Upstream runs an asyncio event loop on this executor, for the coroutines of the plugins.
//! Here it is a thread that runs what is submitted to it one by one

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::background_thread_executor::{BackgroundThreadExecutor, ExecutorThread};
use super::task_executor_sync::run_task;
use crate::logging::MCDReforgedLogger;
use crate::plugin::types::plugin::PluginRef;
use crate::utils::future::{Future, TaskError};

enum Job {
    Run(Box<dyn FnOnce() + Send>, Option<PluginRef>),
    Stop,
}

pub struct AsyncTaskExecutor {
    thread: ExecutorThread,
    sender: Mutex<Sender<Job>>,
    receiver: Mutex<Receiver<Job>>,
    stop_flag: AtomicBool,
    running_plugin: Mutex<Option<PluginRef>>,
}

impl AsyncTaskExecutor {
    pub fn new() -> Arc<Self> {
        let (sender, receiver) = mpsc::channel();
        Arc::new(Self {
            thread: ExecutorThread::new("AsyncTaskExecutor"),
            sender: Mutex::new(sender),
            receiver: Mutex::new(receiver),
            stop_flag: AtomicBool::new(false),
            running_plugin: Mutex::new(None),
        })
    }

    /// The plugin that the running task is for
    pub fn get_running_plugin(&self) -> Option<PluginRef> {
        self.running_plugin.lock().unwrap().clone()
    }

    fn send(&self, job: Job) {
        let _ = self.sender.lock().unwrap().send(job);
    }

    /// Submit a task. The error of the task is logged, and it is what the future ends with.
    /// The future is cancelled if the executor has been stopped
    pub fn submit<T: Send + 'static>(
        &self,
        func: impl FnOnce() -> Result<T, TaskError> + Send + 'static,
        plugin: Option<PluginRef>,
    ) -> Future<T> {
        let future = match self.thread.thread() {
            Some(thread) => Future::with_runner(&thread),
            None => Future::new(),
        };
        if self.stop_flag.load(Ordering::Acquire) {
            MCDReforgedLogger::get().warning("Submitting async coroutine to a stopped AsyncTaskExecutor, dropped");
            future.cancel();
        } else {
            let task_future = future.clone();
            let task = move || match run_task(func) {
                Ok(value) => drop(task_future.set_result(value)),
                Err(e) => drop(task_future.set_error(e)),
            };
            self.send(Job::Run(Box::new(task), plugin));
        }
        future
    }

    /// Run the function on the thread of the executor, as soon as it can
    pub fn call_soon_threadsafe(&self, func: impl FnOnce() + Send + 'static) {
        self.send(Job::Run(Box::new(func), None));
    }
}

impl BackgroundThreadExecutor for AsyncTaskExecutor {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    /// Stop after all tasks that have been submitted are done. It panics if it gets stopped twice
    fn stop(&self) {
        assert!(!self.stop_flag.swap(true, Ordering::AcqRel), "double stop");
        self.send(Job::Stop);
    }

    fn should_keep_looping(&self) -> bool {
        self.is_thread_alive()
    }

    fn run_loop(&self) {
        let receiver = self.receiver.lock().unwrap();
        while let Ok(Job::Run(func, plugin)) = receiver.recv() {
            *self.running_plugin.lock().unwrap() = plugin;
            func();
            *self.running_plugin.lock().unwrap() = None;
        }
        self.thread.stop();
    }

    fn tick(&self) {
        unreachable!("not implemented")
    }
}
