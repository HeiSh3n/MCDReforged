//! Port of `mcdreforged/executor/background_thread_executor.py`.

use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, Thread};
use std::time::Duration;

/// A flag that can be waited for
#[derive(Default)]
struct Event {
    flag: Mutex<bool>,
    changed: Condvar,
}

impl Event {
    fn set(&self) {
        *self.flag.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn is_set(&self) -> bool {
        *self.flag.lock().unwrap()
    }

    /// Returns if the flag is set
    fn wait(&self, timeout: Option<Duration>) -> bool {
        let flag = self.flag.lock().unwrap();
        match timeout {
            None => *self.changed.wait_while(flag, |flag| !*flag).unwrap(),
            Some(timeout) => *self.changed.wait_timeout_while(flag, timeout, |flag| !*flag).unwrap().0,
        }
    }
}

/// The thread of a [`BackgroundThreadExecutor`], with the state of it
pub struct ExecutorThread {
    name: Mutex<String>,
    thread: Mutex<Option<Thread>>,
    stopped_looping: Event,
    finished: Event,
}

impl ExecutorThread {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Mutex::new(name.into()),
            thread: Mutex::new(None),
            stopped_looping: Event::default(),
            finished: Event::default(),
        }
    }

    /// The thread, if the executor has been started
    pub fn thread(&self) -> Option<Thread> {
        self.thread.lock().unwrap().clone()
    }

    pub fn is_thread_alive(&self) -> bool {
        self.thread().is_some() && !self.finished.is_set()
    }

    pub fn is_on_thread(&self) -> bool {
        self.thread().is_some_and(|thread| thread.id() == thread::current().id())
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped_looping.is_set()
    }

    pub fn stop(&self) {
        self.stopped_looping.set();
    }

    /// Wait until the executor is told to stop, or until the timeout is reached
    pub fn wait_for_stop(&self, timeout: Duration) {
        self.stopped_looping.wait(Some(timeout));
    }

    pub fn get_name(&self) -> String {
        self.name.lock().unwrap().clone()
    }

    /// Set the name of the executor. The name of a thread that has been started stays as it is
    pub fn set_name(&self, name: impl Into<String>) {
        *self.name.lock().unwrap() = name.into();
    }

    /// Wait for the thread to end. Returns if it has ended. It panics if the executor has not been started
    pub fn join(&self, timeout: Option<Duration>) -> bool {
        assert!(self.thread().is_some(), "the executor has not been started");
        self.finished.wait(timeout)
    }
}

pub trait BackgroundThreadExecutor: Send + Sync + 'static {
    fn executor_thread(&self) -> &ExecutorThread;

    fn tick(&self);

    fn should_keep_looping(&self) -> bool {
        !self.executor_thread().is_stopped()
    }

    fn run_loop(&self) {
        while self.should_keep_looping() {
            self.tick();
        }
    }

    fn stop(&self) {
        self.executor_thread().stop();
    }

    fn get_name(&self) -> String {
        self.executor_thread().get_name()
    }

    fn is_thread_alive(&self) -> bool {
        self.executor_thread().is_thread_alive()
    }

    fn is_on_thread(&self) -> bool {
        self.executor_thread().is_on_thread()
    }

    fn join(&self, timeout: Option<Duration>) -> bool {
        self.executor_thread().join(timeout)
    }

    /// The lines of the stack of the thread. A rust thread cannot tell what another one is doing, so there is none by default
    fn get_thread_stack(&self) -> Option<Vec<String>> {
        None
    }
}

struct FinishGuard<E: BackgroundThreadExecutor>(Arc<E>);

impl<E: BackgroundThreadExecutor> Drop for FinishGuard<E> {
    fn drop(&mut self) {
        self.0.executor_thread().finished.set();
    }
}

/// Start the thread of the executor. It panics if it has been started already
pub fn start_executor<E: BackgroundThreadExecutor>(executor: &Arc<E>) -> io::Result<()> {
    let executor_thread = executor.executor_thread();
    let mut thread = executor_thread.thread.lock().unwrap();
    assert!(thread.is_none(), "Already started");
    crate::logging::MCDReforgedLogger::get()
        .debug(format!("BackgroundThreadExecutor {} is starting", executor_thread.get_name()));
    let runner = executor.clone();
    let handle = crate::utils::thread_utils::start_thread(&executor_thread.get_name(), move || {
        let guard = FinishGuard(runner);
        guard.0.run_loop();
    })?;
    *thread = Some(handle.thread().clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Counter {
        thread: ExecutorThread,
        count: AtomicUsize,
    }

    impl BackgroundThreadExecutor for Counter {
        fn executor_thread(&self) -> &ExecutorThread {
            &self.thread
        }

        fn tick(&self) {
            if self.count.fetch_add(1, Ordering::Relaxed) == 2 {
                assert!(self.is_on_thread());
                self.stop();
            }
        }
    }

    #[test]
    fn executor() {
        let executor = Arc::new(Counter { thread: ExecutorThread::new("Counter"), count: AtomicUsize::new(0) });
        assert!(!executor.is_thread_alive() && !executor.is_on_thread());
        start_executor(&executor).unwrap();
        assert!(executor.join(Some(Duration::from_secs(10))));
        assert!(!executor.is_thread_alive() && !executor.should_keep_looping());
        assert_eq!(executor.count.load(Ordering::Relaxed), 3);
        assert_eq!(executor.get_name(), "Counter");
    }
}
