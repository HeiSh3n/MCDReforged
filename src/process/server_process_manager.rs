//! Port of `mcdreforged/process/server_process_manager.py`.
//!
//! Upstream runs the server process on an asyncio event loop of a dedicated thread.
//! Here the process has a thread for each of its output streams, and a thread that waits for it to exit

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_config::StrOrList;
use crate::translation::translator::Translator;

#[derive(Debug)]
pub enum ProcessError {
    /// Port of `ProcessNotRunning`
    NotRunning,
    /// Port of `ProcessAlreadyRunning`
    AlreadyRunning,
    /// Port of `ProcessStillAlive`
    StillAlive,
    Io(io::Error),
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => f.write_str("process not running"),
            Self::AlreadyRunning => f.write_str("server process already started"),
            Self::StillAlive => f.write_str("process is still alive"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ProcessError {}

impl From<io::Error> for ProcessError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerOutput {
    /// might have a `\n` suffix
    pub line: Vec<u8>,
    /// true: stdout, false: stderr
    pub is_stdout: bool,
}

#[derive(Debug, Clone)]
pub struct StartArguments {
    /// A string is a command for the shell, a list is the program with its arguments
    pub args: StrOrList,
    pub cwd: PathBuf,
    /// The whole environment of the process. `None` to inherit the one of MCDR
    pub env: Option<IndexMap<String, String>>,
}

pub const MAX_OUTPUT_QUEUE_SIZE: usize = 1024;
/// 10MiB
pub const SERVER_OUTPUT_LINE_LIMIT: usize = 10 * 1024 * 1024;

/// `None` means that the server stdout and stderr are EOF, and the server process has terminated
type OutputItem = Option<ServerOutput>;

struct RunningProcess {
    pid: u32,
    stdin: Mutex<Option<ChildStdin>>,
    output: Mutex<Receiver<OutputItem>>,
    eof_consumed: AtomicBool,
    return_code: Mutex<Option<i32>>,
    exited: Condvar,
    waiter_thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
pub struct ServerProcessManager {
    current_process: Mutex<Option<Arc<RunningProcess>>>,
}

fn build_command(start_args: &StartArguments) -> Result<Command, ProcessError> {
    let mut command = match &start_args.args {
        StrOrList::Str(shell_command) => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // the same as what python's subprocess does with shell=True
                let mut command = Command::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()));
                command.raw_arg(format!("/c \"{shell_command}\""));
                command
            }
            #[cfg(not(windows))]
            {
                let mut command = Command::new("/bin/sh");
                command.arg("-c").arg(shell_command);
                command
            }
        }
        StrOrList::List(args) => {
            let program =
                args.first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the start command is empty"))?;
            let mut command = Command::new(program);
            command.args(&args[1..]);
            command
        }
    };
    command.current_dir(&start_args.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(env) = &start_args.env {
        command.env_clear().envs(env);
    }
    Ok(command)
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    status.code().unwrap_or(-1)
}

fn put_queue(sender: &SyncSender<OutputItem>, item: OutputItem, queue_full_warn_time: &mut Option<Instant>) {
    let item = match sender.try_send(item) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => return,
        Err(TrySendError::Full(item)) => item,
    };
    if queue_full_warn_time.is_none_or(|time| time.elapsed() >= Duration::from_secs(10)) {
        *queue_full_warn_time = Some(Instant::now());
        MCDReforgedLogger::get().warning("output queue is full");
    }
    let _ = sender.send(item);
}

/// Read the lines of an output stream of the server into the output queue, until the stream ends
fn drain_reader(reader: impl Read, is_stdout: bool, sender: SyncSender<OutputItem>, line_limit: usize) {
    let logger = MCDReforgedLogger::get();
    logger.mdebug(format!("drain_reader() start is_stdout={is_stdout}"), Some(DebugOption::Process));
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    let mut queue_full_warn_time = None;
    let mut line: Vec<u8> = Vec::new();
    let mut line_limit_exceeded = false;
    loop {
        let (line_ends, consumed) = match reader.fill_buf() {
            Ok([]) => {
                logger.mdebug(
                    format!("drain_reader() got empty line (EOF reached), break loop is_stdout={is_stdout}"),
                    Some(DebugOption::Process),
                );
                break;
            }
            Ok(available) => match available.iter().position(|&byte| byte == b'\n') {
                Some(index) => {
                    line.extend_from_slice(&available[..=index]);
                    (true, index + 1)
                }
                None => {
                    line.extend_from_slice(available);
                    (false, available.len())
                }
            },
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                logger.critical(format!("readline() from server error, is_stdout={is_stdout}: {error}"));
                break;
            }
        };
        reader.consume(consumed);

        if line.len() > line_limit {
            if !line_limit_exceeded {
                logger.error(format!(
                    "readline() from server exceeded the line length limit of {line_limit}, is_stdout={is_stdout}"
                ));
                line_limit_exceeded = true;
            }
            line.clear(); // what remains of the line is to be discarded as well
        }
        if line_ends {
            if line_limit_exceeded {
                logger.warning(format!(
                    "previous readline() exceeded the line length limit, discarding the incomplete read line, read len={}, is_stdout={is_stdout}",
                    line.len()
                ));
                line_limit_exceeded = false;
                line.clear();
            } else {
                put_queue(&sender, Some(ServerOutput { line: std::mem::take(&mut line), is_stdout }), &mut queue_full_warn_time);
            }
        }
    }
    if !line.is_empty() && !line_limit_exceeded {
        // the last line that does not end with a line break
        put_queue(&sender, Some(ServerOutput { line, is_stdout }), &mut queue_full_warn_time);
    }
    logger.mdebug(format!("drain_reader() end is_stdout={is_stdout}"), Some(DebugOption::Process));
}

fn spawn_thread<T: Send + 'static>(name: &str, func: impl FnOnce() -> T + Send + 'static) -> io::Result<JoinHandle<T>> {
    crate::utils::thread_utils::start_thread(name, func)
}

impl ServerProcessManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn current(&self) -> Option<Arc<RunningProcess>> {
        self.current_process.lock().unwrap().clone()
    }

    pub fn start(&self, start_args: &StartArguments) -> Result<(), ProcessError> {
        let mut current_process = self.current_process.lock().unwrap();
        if current_process.is_some() {
            return Err(ProcessError::AlreadyRunning);
        }

        let logger = MCDReforgedLogger::get();
        let mut child: Child = build_command(start_args)?.spawn()?;
        let streams = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = streams else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("the standard streams of the process are not available").into());
        };
        logger.mdebug(format!("proc created, proc.pid={}", child.id()), Some(DebugOption::Process));

        let (sender, receiver) = mpsc::sync_channel::<OutputItem>(MAX_OUTPUT_QUEUE_SIZE);
        let process = Arc::new(RunningProcess {
            pid: child.id(),
            stdin: Mutex::new(Some(stdin)),
            output: Mutex::new(receiver),
            eof_consumed: AtomicBool::new(false),
            return_code: Mutex::new(None),
            exited: Condvar::new(),
            waiter_thread: Mutex::new(None),
        });

        let (stdout_sender, stderr_sender) = (sender.clone(), sender.clone());
        let spawned = (|| -> io::Result<JoinHandle<()>> {
            let stdout_thread = spawn_thread("ServerProcessManager-stdout", move || {
                drain_reader(stdout, true, stdout_sender, SERVER_OUTPUT_LINE_LIMIT)
            })?;
            let stderr_thread = spawn_thread("ServerProcessManager-stderr", move || {
                drain_reader(stderr, false, stderr_sender, SERVER_OUTPUT_LINE_LIMIT)
            })?;
            let process = process.clone();
            spawn_thread("ServerProcessManager", move || {
                let logger = MCDReforgedLogger::get();
                let return_code = match child.wait() {
                    Ok(status) => exit_code(status),
                    Err(error) => {
                        logger.critical(format!("Failed to wait for the server process: {error}"));
                        -1
                    }
                };
                logger.mdebug(
                    format!("proc.wait() finished, proc.pid={} proc.returncode={return_code}", process.pid),
                    Some(DebugOption::Process),
                );
                *process.return_code.lock().unwrap() = Some(return_code);
                process.exited.notify_all();
                process.stdin.lock().unwrap().take();

                // the process is dead, so the output streams should end too
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                logger.mdebug("proc.wait() and drain_readers finished", Some(DebugOption::Process));
                let _ = sender.send(None);
                logger.mdebug("put EOF ok", Some(DebugOption::Process));
            })
        })();
        match spawned {
            Ok(waiter_thread) => *process.waiter_thread.lock().unwrap() = Some(waiter_thread),
            Err(error) => {
                // the child is owned by a thread that failed to start, kill it by its pid
                kill_process_tree(process.pid, true);
                return Err(error.into());
            }
        }
        *current_process = Some(process);
        Ok(())
    }

    /// Read a line that the server outputs. It blocks until there is one.
    /// Returns `None` if the server process has terminated and all of its output has been read, or if there is no server process
    pub fn read_line(&self) -> Option<ServerOutput> {
        let process = self.current()?;
        if process.eof_consumed.load(Ordering::Acquire) {
            return None;
        }
        let output = process.output.lock().unwrap().recv().ok().flatten();
        if output.is_none() {
            process.eof_consumed.store(true, Ordering::Release);
        }
        output
    }

    /// Write to the stdin of the server process. It does nothing if the process is not alive
    pub fn write(&self, buf: &[u8]) -> Result<(), ProcessError> {
        let process = self.current().ok_or(ProcessError::NotRunning)?;
        if let Some(stdin) = process.stdin.lock().unwrap().as_mut() {
            stdin.write_all(buf)?;
            stdin.flush()?;
        }
        Ok(())
    }

    /// Wait for the server process to exit, and return its return code. Returns `None` if it is still alive after the timeout.
    /// It is what upstream's `get_wait_future()` is for
    pub fn wait(&self, timeout: Option<Duration>) -> Result<Option<i32>, ProcessError> {
        let process = self.current().ok_or(ProcessError::NotRunning)?;
        let return_code = process.return_code.lock().unwrap();
        let return_code = match timeout {
            None => process.exited.wait_while(return_code, |return_code| return_code.is_none()).unwrap(),
            Some(timeout) => {
                process.exited.wait_timeout_while(return_code, timeout, |return_code| return_code.is_none()).unwrap().0
            }
        };
        Ok(*return_code)
    }

    pub fn is_alive(&self) -> bool {
        self.current().is_some_and(|process| process.return_code.lock().unwrap().is_none())
    }

    pub fn get_pid(&self) -> Option<u32> {
        self.current().map(|process| process.pid)
    }

    /// The return code of the server process. It is the negative signal number if the process was terminated by a signal
    pub fn get_return_code(&self) -> Option<i32> {
        self.current().and_then(|process| *process.return_code.lock().unwrap())
    }

    /// Kill the server process and all of its descendants
    pub fn kill_process_tree(&self, quiet: bool) {
        if let Some(pid) = self.get_pid() {
            kill_process_tree(pid, quiet);
        }
    }

    pub fn reset(&self) -> Result<(), ProcessError> {
        let mut current_process = self.current_process.lock().unwrap();
        let process = current_process.as_ref().ok_or(ProcessError::NotRunning)?;
        if process.return_code.lock().unwrap().is_none() {
            return Err(ProcessError::StillAlive);
        }
        // ponytail: upstream warns after 10s of waiting and goes on waiting, here it just waits
        if let Some(waiter_thread) = process.waiter_thread.lock().unwrap().take() {
            let _ = waiter_thread.join();
        }
        *current_process = None;
        Ok(())
    }
}

impl Drop for ServerProcessManager {
    fn drop(&mut self) {
        if self.is_alive() {
            self.kill_process_tree(true);
        }
    }
}

/// The process and all of its descendants: the root, its children, their children... It is empty if there is no such process
fn collect_process_tree(root_pid: u32) -> Option<(System, Vec<Pid>)> {
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());

    let root_pid = Pid::from_u32(root_pid);
    system.process(root_pid)?;
    // breadth first
    let mut pids = vec![root_pid];
    let mut index = 0;
    while index < pids.len() {
        let parent = pids[index];
        index += 1;
        for (pid, process) in system.processes() {
            if process.parent() == Some(parent) && !pids.contains(pid) {
                pids.push(*pid);
            }
        }
    }
    Some((system, pids))
}

/// The tree of the process and its descendants, a line of `name: pid` for each. `None` if there is no such process
pub fn get_process_tree_lines(root_pid: u32) -> Option<Vec<String>> {
    let (system, pids) = collect_process_tree(root_pid)?;
    let children_getter = |parent: &Pid| -> Vec<Pid> {
        let is_child = |pid: &Pid| pid != parent && system.process(*pid).and_then(|process| process.parent()) == Some(*parent);
        let mut children: Vec<Pid> = pids.iter().copied().filter(is_child).collect();
        children.sort();
        children
    };
    let name_getter = |pid: &Pid| {
        let name = system.process(*pid).map(|process| process.name().to_string_lossy().to_string()).unwrap_or_default();
        format!("{name}: {}", pid.as_u32())
    };
    let mut lines = Vec::new();
    crate::utils::tree_printer::print_tree(&Pid::from_u32(root_pid), &children_getter, &name_getter, &mut |line| {
        lines.push(line.to_string())
    });
    Some(lines)
}

/// The pid of the process and of all of its descendants. It is empty if there is no such process
pub fn get_process_tree_pids(root_pid: u32) -> Vec<u32> {
    collect_process_tree(root_pid).map(|(_, pids)| pids.into_iter().map(Pid::as_u32).collect()).unwrap_or_default()
}

fn kill_process_tree(root_pid: u32, quiet: bool) {
    let Some((system, pids)) = collect_process_tree(root_pid) else {
        return;
    };

    let tr = Translator::internal("process");
    // child first, parent last
    for pid in pids.into_iter().rev() {
        if let Some(process) = system.process(pid) {
            let name = process.name().to_string_lossy().to_string();
            if process.kill() && !quiet {
                MCDReforgedLogger::get().info(tr.tr("process_killed", fmt_args![name, pid.as_u32() as i64]));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(command: &str) -> StartArguments {
        StartArguments { args: StrOrList::Str(command.to_string()), cwd: std::env::current_dir().unwrap(), env: None }
    }

    fn read_all(manager: &ServerProcessManager) -> Vec<(String, bool)> {
        let mut lines = Vec::new();
        while let Some(output) = manager.read_line() {
            lines.push((String::from_utf8_lossy(&output.line).trim_end().to_string(), output.is_stdout));
        }
        lines
    }

    #[test]
    fn run_and_read() {
        let manager = ServerProcessManager::new();
        assert!(matches!(manager.write(b"x"), Err(ProcessError::NotRunning)));
        assert!(manager.read_line().is_none() && !manager.is_alive() && manager.get_pid().is_none());

        manager.start(&shell("echo hello&& echo oops 1>&2&& exit 3")).unwrap();
        assert!(matches!(manager.start(&shell("echo x")), Err(ProcessError::AlreadyRunning)));
        assert!(manager.get_pid().is_some());
        let mut lines = read_all(&manager);
        lines.sort();
        assert_eq!(lines, [("hello".to_string(), true), ("oops".to_string(), false)]);
        assert!(manager.read_line().is_none());
        assert_eq!(manager.wait(None).unwrap(), Some(3));
        assert_eq!(manager.get_return_code(), Some(3));
        assert!(!manager.is_alive());
        manager.reset().unwrap();
        assert!(matches!(manager.reset(), Err(ProcessError::NotRunning)));
        assert!(manager.get_return_code().is_none());
    }

    #[test]
    fn stdin_env_and_kill() {
        let manager = ServerProcessManager::new();
        let (program, args): (&str, &[&str]) = if cfg!(windows) {
            ("cmd.exe", &["/q", "/k", "echo %MCDR_TEST_VALUE%"])
        } else {
            ("/bin/sh", &["-c", "echo $MCDR_TEST_VALUE; cat"])
        };
        let mut env: IndexMap<String, String> = std::env::vars().collect();
        env.insert("MCDR_TEST_VALUE".to_string(), "from env".to_string());
        let start_args = StartArguments {
            args: StrOrList::List(std::iter::once(program).chain(args.iter().copied()).map(str::to_string).collect()),
            cwd: std::env::current_dir().unwrap(),
            env: Some(env),
        };
        manager.start(&start_args).unwrap();
        assert_eq!(String::from_utf8_lossy(&manager.read_line().unwrap().line).trim_end(), "from env");
        assert!(manager.is_alive());
        assert_eq!(manager.wait(Some(Duration::from_millis(10))).unwrap(), None);
        assert!(matches!(manager.reset(), Err(ProcessError::StillAlive)));

        manager.write(b"echo typed\n").unwrap();
        let mut seen = false;
        for _ in 0..3 {
            let line = manager.read_line().unwrap().line;
            if String::from_utf8_lossy(&line).trim_end().ends_with("typed") {
                seen = true;
                break;
            }
        }
        assert!(seen);

        manager.kill_process_tree(true);
        assert!(manager.wait(Some(Duration::from_secs(30))).unwrap().is_some());
        read_all(&manager);
        manager.reset().unwrap();
    }

    #[test]
    fn line_limit() {
        let (sender, receiver) = mpsc::sync_channel(16);
        let data = b"short\nthis line is way too long\nok\ntail".to_vec();
        drain_reader(&data[..], true, sender, 10);
        let lines: Vec<Vec<u8>> = receiver.iter().map(|item: OutputItem| item.unwrap().line).collect();
        assert_eq!(lines, [b"short\n".to_vec(), b"ok\n".to_vec(), b"tail".to_vec()]);
    }
}
