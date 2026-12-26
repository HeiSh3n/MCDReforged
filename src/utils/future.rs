//! A future for the result of a task that runs on another thread.
//! It is what `concurrent.futures.Future`, `TaskDoneFuture` and `mcdreforged/utils/future_utils.py` are in upstream.

use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

/// The error that a task ends with
pub type TaskError = Arc<dyn std::error::Error + Send + Sync>;

/// Make a [`TaskError`] from an error message
pub fn task_error(message: impl Into<String>) -> TaskError {
    let error: Box<dyn std::error::Error + Send + Sync> = message.into().into();
    Arc::from(error)
}

#[derive(Debug, Clone)]
pub enum FutureError {
    /// The future was cancelled
    Cancelled,
    /// The future is not done in the given time
    Timeout,
    /// Waiting on the thread that is supposed to run the task. Port of `SelfJoinError`
    SelfJoin(String),
    /// The task failed
    Failed(TaskError),
}

impl fmt::Display for FutureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the future is cancelled"),
            Self::Timeout => f.write_str("the future is not done in time"),
            Self::SelfJoin(message) => f.write_str(message),
            Self::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FutureError {}

type DoneCallback<T> = Box<dyn FnOnce(&Result<T, FutureError>) + Send>;

struct State<T> {
    outcome: Option<Result<T, FutureError>>,
    callbacks: Vec<DoneCallback<T>>,
}

struct Inner<T> {
    state: Mutex<State<T>>,
    done: Condvar,
    /// The thread that runs the task, with its name
    runner: Option<(ThreadId, String)>,
}

/// The result of a task, which gets set once, from any thread. Clones share the same result
pub struct Future<T>(Arc<Inner<T>>);

impl<T> Clone for Future<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Default for Future<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> fmt::Debug for Future<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Future(done={})", self.done())
    }
}

impl<T> Future<T> {
    pub fn new() -> Self {
        Self::create(None)
    }

    /// A future for a task that runs on the given thread: waiting for it on that thread is a [`FutureError::SelfJoin`].
    /// Port of `TaskDoneFuture`
    pub fn with_runner(runner_thread: &thread::Thread) -> Self {
        Self::create(Some((runner_thread.id(), runner_thread.name().unwrap_or("unnamed").to_string())))
    }

    fn create(runner: Option<(ThreadId, String)>) -> Self {
        Self(Arc::new(Inner { state: Mutex::new(State { outcome: None, callbacks: Vec::new() }), done: Condvar::new(), runner }))
    }

    /// A future that is already done with the value
    pub fn completed(value: T) -> Self {
        let future = Self::new();
        future.set_result(value);
        future
    }

    fn finish(&self, outcome: Result<T, FutureError>) -> bool {
        let mut state = self.0.state.lock().unwrap();
        if state.outcome.is_some() {
            return false;
        }
        // ponytail: the callbacks run with the state locked, so they must not touch this future. Move them out of the lock if one has to
        let callbacks = std::mem::take(&mut state.callbacks);
        let outcome = state.outcome.insert(outcome);
        for callback in callbacks {
            callback(outcome);
        }
        self.0.done.notify_all();
        true
    }

    /// Returns false if the future is done already, and the value is dropped
    pub fn set_result(&self, value: T) -> bool {
        self.finish(Ok(value))
    }

    pub fn set_error(&self, error: TaskError) -> bool {
        self.finish(Err(FutureError::Failed(error)))
    }

    /// Returns false if the future is done already
    pub fn cancel(&self) -> bool {
        self.finish(Err(FutureError::Cancelled))
    }

    pub fn done(&self) -> bool {
        self.0.state.lock().unwrap().outcome.is_some()
    }

    pub fn cancelled(&self) -> bool {
        matches!(self.0.state.lock().unwrap().outcome, Some(Err(FutureError::Cancelled)))
    }

    /// Invoke the callback with the outcome when the future is done, on the thread that finishes it.
    /// It is invoked right now if the future is done already
    pub fn add_done_callback(&self, callback: impl FnOnce(&Result<T, FutureError>) + Send + 'static) {
        let mut state = self.0.state.lock().unwrap();
        match &state.outcome {
            Some(outcome) => callback(outcome),
            None => state.callbacks.push(Box::new(callback)),
        }
    }

    fn wait_done(&self, timeout: Option<Duration>) -> Result<std::sync::MutexGuard<'_, State<T>>, FutureError> {
        let mut state = self.0.state.lock().unwrap();
        if state.outcome.is_none() {
            if let Some((runner, name)) = &self.0.runner {
                if *runner == thread::current().id() {
                    return Err(FutureError::SelfJoin(format!(
                        "Cannot wait for a future whose runner thread is current thread {name}"
                    )));
                }
            }
        }
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        while state.outcome.is_none() {
            state = match deadline {
                None => self.0.done.wait(state).unwrap(),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(FutureError::Timeout);
                    }
                    self.0.done.wait_timeout(state, deadline - now).unwrap().0
                }
            };
        }
        Ok(state)
    }

    /// Wait until the future is done (result set / failed / cancelled). No error of the task is returned.
    /// Returns if the future is done. Port of `future_utils.wait`
    pub fn wait(&self, timeout: Option<Duration>) -> bool {
        self.wait_done(timeout).is_ok()
    }
}

impl<T: Clone> Future<T> {
    /// Wait for the result of the task
    pub fn result(&self, timeout: Option<Duration>) -> Result<T, FutureError> {
        self.wait_done(timeout)?.outcome.clone().expect("the future is done")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future() {
        let future: Future<i32> = Future::new();
        assert!(!future.done() && !future.wait(Some(Duration::from_millis(1))));
        assert!(matches!(future.result(Some(Duration::ZERO)), Err(FutureError::Timeout)));

        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_1 = seen.clone();
        future.add_done_callback(move |outcome| seen_1.lock().unwrap().push(outcome.clone().ok()));
        let setter = future.clone();
        let thread = thread::spawn(move || setter.set_result(3));
        assert_eq!(future.result(None).unwrap(), 3);
        assert!(thread.join().unwrap());
        assert!(!future.set_result(4) && !future.cancel());
        assert_eq!(future.result(None).unwrap(), 3);
        let seen_2 = seen.clone();
        future.add_done_callback(move |outcome| seen_2.lock().unwrap().push(outcome.clone().ok()));
        assert_eq!(*seen.lock().unwrap(), [Some(3), Some(3)]);

        let failed: Future<()> = Future::new();
        failed.set_error(task_error("bang"));
        assert_eq!(failed.result(None).unwrap_err().to_string(), "bang");
        assert!(failed.wait(None) && !failed.cancelled());

        let cancelled: Future<()> = Future::new();
        assert!(cancelled.cancel() && cancelled.cancelled() && cancelled.done());
        assert!(Future::completed(1).done());
    }

    #[test]
    fn self_join() {
        let future: Future<()> = Future::with_runner(&thread::current());
        assert!(matches!(future.result(None), Err(FutureError::SelfJoin(_))));
        assert!(!future.wait(None));
        future.set_result(());
        assert!(future.result(None).is_ok());
    }
}
