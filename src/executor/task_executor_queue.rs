//! Port of `mcdreforged/executor/task_executor_queue.py`.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

use crate::constants::core;
use crate::plugin::types::plugin::PluginRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskPriority {
    /// for probe tasks
    High = 0,
    /// for regular tasks
    Regular = 1,
    /// for info tasks
    Info = 2,
    /// for shutdown sentinel
    Sentinel = 3,
}

impl TaskPriority {
    pub const ALL: [TaskPriority; 4] = [Self::High, Self::Regular, Self::Info, Self::Sentinel];

    fn max_size(self) -> usize {
        match self {
            Self::High | Self::Sentinel => usize::MAX,
            Self::Regular => core::MAX_TASK_QUEUE_SIZE_REGULAR,
            Self::Info => core::MAX_TASK_QUEUE_SIZE_INFO,
        }
    }
}

pub struct TaskQueueItem {
    pub func: Box<dyn FnOnce() + Send>,
    pub priority: TaskPriority,
    pub plugin: Option<PluginRef>,
}

/// The queue of the priority of the task is full
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueFull;

impl std::fmt::Display for QueueFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the task queue is full")
    }
}

impl std::error::Error for QueueFull {}

#[derive(Default)]
pub struct TaskQueue {
    queues: Mutex<[VecDeque<TaskQueueItem>; 4]>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl TaskQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.queues.lock().unwrap().iter().map(VecDeque::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn queue_sizes(&self) -> [(TaskPriority, usize); 4] {
        let queues = self.queues.lock().unwrap();
        TaskPriority::ALL.map(|priority| (priority, queues[priority as usize].len()))
    }

    /// `block`: wait until the queue of the priority of the task is not full. Otherwise, a full queue is an error
    pub fn put(&self, item: TaskQueueItem, block: bool) -> Result<(), QueueFull> {
        let index = item.priority as usize;
        let max_size = item.priority.max_size();
        let mut queues = self.queues.lock().unwrap();
        while queues[index].len() >= max_size {
            if !block {
                return Err(QueueFull);
            }
            queues = self.not_full.wait(queues).unwrap();
        }
        queues[index].push_back(item);
        self.not_empty.notify_one();
        Ok(())
    }

    /// Wait for a task, and take the one with the highest priority
    pub fn get(&self) -> TaskQueueItem {
        let mut queues = self.queues.lock().unwrap();
        loop {
            if let Some(item) = queues.iter_mut().find_map(VecDeque::pop_front) {
                self.not_full.notify_all();
                return item;
            }
            queues = self.not_empty.wait(queues).unwrap();
        }
    }

    /// Take all tasks out, but the shutdown sentinel
    pub fn drain_all_tasks(&self) -> Vec<TaskQueueItem> {
        let mut queues = self.queues.lock().unwrap();
        let tasks = queues[..TaskPriority::Sentinel as usize].iter_mut().flat_map(|queue| queue.drain(..)).collect();
        self.not_full.notify_all();
        tasks
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn priorities() {
        let queue = TaskQueue::new();
        let order = Arc::new(Mutex::new(Vec::new()));
        let item = |name: &'static str, priority| {
            let order = order.clone();
            TaskQueueItem { func: Box::new(move || order.lock().unwrap().push(name)), priority, plugin: None }
        };
        queue.put(item("info", TaskPriority::Info), true).unwrap();
        queue.put(item("sentinel", TaskPriority::Sentinel), true).unwrap();
        queue.put(item("regular 1", TaskPriority::Regular), true).unwrap();
        queue.put(item("high", TaskPriority::High), false).unwrap();
        queue.put(item("regular 2", TaskPriority::Regular), true).unwrap();
        assert_eq!(queue.len(), 5);
        assert_eq!(queue.queue_sizes()[TaskPriority::Regular as usize], (TaskPriority::Regular, 2));

        (queue.get().func)();
        (queue.get().func)();
        for task in queue.drain_all_tasks() {
            (task.func)();
        }
        assert_eq!(*order.lock().unwrap(), ["high", "regular 1", "regular 2", "info"]);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.get().priority, TaskPriority::Sentinel);
        assert!(queue.is_empty());

        for _ in 0..core::MAX_TASK_QUEUE_SIZE_INFO {
            queue.put(item("info", TaskPriority::Info), false).unwrap();
        }
        assert_eq!(queue.put(item("info", TaskPriority::Info), false).err(), Some(QueueFull));
        assert!(queue.put(item("regular", TaskPriority::Regular), false).is_ok());
    }
}
