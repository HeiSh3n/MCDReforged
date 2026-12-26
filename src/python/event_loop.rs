//! The event loop of asyncio that the coroutines of the plugins run on.
//! It is what the async task executor is for the python side

use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyCFunction, PyModule};

use super::PythonError;
use crate::logging::MCDReforgedLogger;

const CODE: &std::ffi::CStr = cr#"
import asyncio
import threading


class EventLoop:
    def __init__(self):
        self.loop = asyncio.new_event_loop()
        self.stopped = False
        self.thread = threading.Thread(target=self.__run, name='AsyncTaskExecutor', daemon=True)
        self.thread.start()

    def __run(self):
        asyncio.set_event_loop(self.loop)
        self.loop.run_forever()

    def submit(self, coroutine):
        if self.stopped:
            coroutine.close()
            raise RuntimeError('Submitting async coroutine to a stopped AsyncTaskExecutor, dropped')
        return asyncio.run_coroutine_threadsafe(coroutine, self.loop)

    def probe(self, callback):
        if self.stopped or not self.thread.is_alive():
            return False
        self.loop.call_soon_threadsafe(callback)
        return True

    def stop(self, timeout):
        if self.stopped:
            return
        self.stopped = True
        if not self.thread.is_alive() or self.thread is threading.current_thread():
            return

        async def drain():
            current = asyncio.current_task()
            tasks = [task for task in asyncio.all_tasks() if task is not current]
            if len(tasks) > 0:
                _, pending = await asyncio.wait(tasks, timeout=timeout)
                for task in pending:
                    task.cancel()
                if len(pending) > 0:
                    await asyncio.wait(pending, timeout=1)

        try:
            asyncio.run_coroutine_threadsafe(drain(), self.loop).result(timeout + 5)
        except Exception:
            pass
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(5)
"#;

static EVENT_LOOP: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// The event loop, which starts to run in its own thread the first time it is asked for
fn event_loop(py: Python<'_>) -> PyResult<&Bound<'_, PyAny>> {
    let event_loop = EVENT_LOOP.get_or_try_init(py, || -> PyResult<Py<PyAny>> {
        let module = PyModule::from_code(py, CODE, c"mcdreforged_event_loop.py", c"mcdreforged_event_loop")?;
        Ok(module.getattr("EventLoop")?.call0()?.unbind())
    })?;
    Ok(event_loop.bind(py))
}

/// The `asyncio.AbstractEventLoop` that the coroutines run on
pub fn get(py: Python<'_>) -> PyResult<Bound<'_, PyAny>> {
    event_loop(py)?.getattr("loop")
}

/// If the current thread is the one that the event loop runs in
pub fn is_on_thread(py: Python<'_>) -> bool {
    let Some(event_loop) = EVENT_LOOP.get(py) else { return false };
    let is_on_thread = || -> PyResult<bool> {
        let current = py.import("threading")?.call_method0("current_thread")?;
        Ok(current.is(&event_loop.bind(py).getattr("thread")?))
    };
    is_on_thread().unwrap_or(false)
}

/// Run the coroutine in the event loop. It gives the `concurrent.futures.Future` of its result.
/// The coroutine has the context of who submits it: it works for the same plugin
pub fn submit<'py>(py: Python<'py>, coroutine: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    event_loop(py)?.call_method1("submit", (coroutine,))
}

/// When the coroutine is done: log what it failed with, and then call `done`
pub fn on_done(future: &Bound<'_, PyAny>, what: String, done: impl Fn() + Send + Sync + 'static) -> PyResult<()> {
    let callback = PyCFunction::new_closure(future.py(), None, None, move |args, _kwargs| -> PyResult<()> {
        let log = || -> PyResult<()> {
            let future = args.get_item(0)?;
            if !future.call_method0("cancelled")?.is_truthy()? {
                let exception = future.call_method0("exception")?;
                if !exception.is_none() {
                    MCDReforgedLogger::get().exception(&what, PythonError(PyErr::from_value(exception)));
                }
            }
            Ok(())
        };
        let result = log();
        done();
        result
    })?;
    future.call_method1("add_done_callback", (callback,))?;
    Ok(())
}

/// Have the event loop call `callback`: if it does, it is not stuck in a coroutine that does not yield.
/// `false` if the loop does not run, and then `callback` is not called
pub fn probe(py: Python<'_>, callback: Box<dyn FnOnce() + Send>) -> PyResult<bool> {
    let Some(event_loop) = EVENT_LOOP.get(py) else { return Ok(false) };
    let callback = std::sync::Mutex::new(Some(callback));
    let callback = PyCFunction::new_closure(py, None, None, move |_args, _kwargs| {
        if let Some(callback) = callback.lock().unwrap().take() {
            callback();
        }
    })?;
    event_loop.bind(py).call_method1("probe", (callback,))?.extract()
}

/// Wait for what runs in the event loop, cancel what is still not done after the timeout, and stop the loop.
/// Nothing can be submitted to it after that
pub fn stop(py: Python<'_>, timeout_sec: f64) -> PyResult<()> {
    if let Some(event_loop) = EVENT_LOOP.get(py) {
        event_loop.bind(py).call_method1("stop", (timeout_sec,))?;
    }
    Ok(())
}
