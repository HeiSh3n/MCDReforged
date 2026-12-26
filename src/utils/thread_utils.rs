//! Port of `mcdreforged/utils/thread_utils.py`.
//!
//! Rust cannot list the threads of the process, so the threads that MCDR starts are recorded here.

use std::io;
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

static THREADS: Mutex<Vec<ThreadInfo>> = Mutex::new(Vec::new());

/// A running thread that MCDR knows
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub name: String,
    pub id: u64,
}

impl ThreadInfo {
    pub fn head_line(&self) -> String {
        format!("Thread {} (id {})", self.name, self.id)
    }
}

/// Keeps the current thread in the list of the threads, until it is dropped
pub struct ThreadRegistration(u64);

impl Drop for ThreadRegistration {
    fn drop(&mut self) {
        THREADS.lock().unwrap_or_else(|e| e.into_inner()).retain(|thread| thread.id != self.0);
    }
}

/// Record the current thread with the name
pub fn register_current_thread(name: &str) -> ThreadRegistration {
    // `ThreadId::as_u64` is not stable, the number is taken from what the id prints as: `ThreadId(5)`
    let id: String = format!("{:?}", thread::current().id()).chars().filter(char::is_ascii_digit).collect();
    let id = id.parse().unwrap_or(0);
    THREADS.lock().unwrap_or_else(|e| e.into_inner()).push(ThreadInfo { name: name.to_string(), id });
    ThreadRegistration(id)
}

/// Start a thread with the name, which is listed by [`enumerate`] while it runs
pub fn start_thread<T: Send + 'static>(name: &str, func: impl FnOnce() -> T + Send + 'static) -> io::Result<JoinHandle<T>> {
    let thread_name = name.to_string();
    thread::Builder::new().name(name.to_string()).spawn(move || {
        let _registration = register_current_thread(&thread_name);
        func()
    })
}

/// The running threads that were started with [`start_thread`] or recorded with [`register_current_thread`]
pub fn enumerate() -> Vec<ThreadInfo> {
    THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn threads() {
        let name = "thread_utils_test";
        let (sender, receiver) = channel::<()>();
        let (started_sender, started) = channel();
        let handle = start_thread(name, move || {
            started_sender.send(thread::current().name().map(str::to_string)).unwrap();
            let _ = receiver.recv();
            3
        })
        .unwrap();
        assert_eq!(started.recv().unwrap().as_deref(), Some(name));
        let listed: Vec<ThreadInfo> = enumerate().into_iter().filter(|thread| thread.name == name).collect();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].head_line(), format!("Thread {name} (id {})", listed[0].id));
        assert_ne!(listed[0].id, 0);

        sender.send(()).unwrap();
        assert_eq!(handle.join().unwrap(), 3);
        assert!(!enumerate().iter().any(|thread| thread.name == name));
    }
}
