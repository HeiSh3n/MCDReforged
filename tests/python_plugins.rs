//! Runs MCDR with the python runtime: plugins of every kind that are python code get loaded, get their events,
//! run their commands, get reloaded and unloaded, next to a custom server handler and a custom info reactor.
//!
//! The plugins check the api that they use by themselves, and write what happens to them into a file.
//! The server process is this test binary itself, started with [`FAKE_SERVER_ENV`] set

mod common;

use std::any::Any;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use common::{fake_server, FAKE_SERVER_ENV};
use mcdreforged::command::command_source::{CommandSource, ReplyOptions};
use mcdreforged::logging::MCDReforgedLogger;
use mcdreforged::mcdr_server::{MCDReforgedServer, MCDReforgedServerArgs};
use mcdreforged::mcdr_state::MCDReforgedState;
use mcdreforged::minecraft::rtext::MessageText;
use mcdreforged::plugin::plugin_runtime::PluginRuntime;
use mcdreforged::plugin::si::server_interface::ServerInterface;
use mcdreforged::plugin::types::common::PluginType;
use mcdreforged::python::runtime::PythonRuntime;
use pyo3::prelude::*;
use serde_json::json;

const SOLO_TEST: &str = include_str!("fixtures/python_plugins/solo_test.py");
const PACKED_INIT: &str = include_str!("fixtures/python_plugins/packed_init.py");
const PACKED_UTIL: &str = include_str!("fixtures/python_plugins/packed_util.py");
const SIMPLE_PLUGIN: &str = include_str!("fixtures/python_plugins/simple_plugin.py");
const MY_CUSTOM: &str = include_str!("fixtures/python_plugins/my_custom.py");

/// A command source of the given permission level, that keeps what it is replied with
struct Recorder {
    level: i32,
    replies: Mutex<Vec<String>>,
}

impl Recorder {
    fn new(level: i32) -> Arc<Self> {
        Arc::new(Self { level, replies: Mutex::default() })
    }

    /// Run the command, and wait for a reply with the text. Returns all the replies up to now
    #[track_caller]
    fn command(self: &Arc<Self>, si: &ServerInterface, command: &str, text: &str) -> Vec<String> {
        si.execute_command(command, Some(self.clone()));
        self.wait_for_reply(command, text)
    }

    /// Like [`Self::command`], with the command run by the task executor, like the ones of the players and the console
    #[track_caller]
    fn command_as_task(self: &Arc<Self>, si: &ServerInterface, command: &str, text: &str) -> Vec<String> {
        let (source, task_command) = (self.clone(), command.to_string());
        si.schedule_task(move || ServerInterface::si().execute_command(&task_command, Some(source)), false, None);
        self.wait_for_reply(command, text)
    }

    #[track_caller]
    fn wait_for_reply(&self, command: &str, text: &str) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.replies.lock().unwrap().iter().any(|reply| reply.contains(text)) {
            let replies = self.replies.lock().unwrap().clone();
            assert!(Instant::now() < deadline, "{command}: no reply with {text:?} in {replies:#?}\n{}", log());
            thread::sleep(Duration::from_millis(5));
        }
        std::mem::take(&mut self.replies.lock().unwrap())
    }
}

impl std::fmt::Display for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recorder(level={})", self.level)
    }
}

impl CommandSource for Recorder {
    fn get_permission_level(&self) -> i32 {
        self.level
    }

    fn reply_with(&self, message: MessageText, _options: ReplyOptions) {
        let text = mcdreforged::utils::string_utils::clean_minecraft_color_code(&message.to_plain_text());
        self.replies.lock().unwrap().push(text);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What the plugins wrote about what happened to them
fn events() -> Vec<String> {
    fs::read_to_string("events.log").unwrap_or_default().lines().map(str::to_string).collect()
}

fn log() -> String {
    fs::read_to_string("logs/MCDR.log").unwrap_or_default()
}

/// Wait for an event that starts with the text, and return it
#[track_caller]
fn wait_for_event(prefix: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(event) = events().into_iter().find(|event| event.starts_with(prefix)) {
            return event;
        }
        assert!(Instant::now() < deadline, "event {prefix:?} does not come, got {:#?}\n{}", events(), log());
        thread::sleep(Duration::from_millis(10));
    }
}

/// Forget the events up to now
fn clear_events() {
    fs::write("events.log", "").unwrap();
}

fn write_file(path: impl AsRef<Path>, content: &str) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// A packed plugin with the files. A name that ends with `/` is a directory
fn make_packed_plugin(path: &str, files: &[(&str, &str)]) {
    let mut zip_file = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, content) in files {
        match name.strip_suffix('/') {
            Some(directory) => zip_file.add_directory(directory, options).unwrap(),
            None => {
                zip_file.start_file(*name, options).unwrap();
                zip_file.write_all(content.as_bytes()).unwrap();
            }
        }
    }
    zip_file.finish().unwrap();
}

/// If python has a module with the name
fn has_module(name: &str) -> bool {
    Python::attach(|py| py.import("sys").unwrap().getattr("modules").unwrap().contains(name).unwrap())
}

fn can_check_requirements() -> bool {
    Python::attach(|py| py.import("packaging").is_ok() || py.import("pip._vendor.packaging").is_ok())
}

fn write_plugins(directory: &Path) {
    write_file("plugins/solo_test.py", SOLO_TEST);
    // a plugin that cannot be imported
    write_file("plugins/broken.py", "PLUGIN_METADATA = {'id': 'broken'}\nraise RuntimeError('broken on purpose')\n");

    let meta = json!({
        "id": "packed_test", "version": "0.1.0", "name": "Packed Test", "description": "A packed plugin",
        "author": ["a", "b"], "dependencies": {"solo_test": ">=1.0.0"}, "resources": ["data.txt"],
    });
    make_packed_plugin(
        "plugins/packed_test.mcdr",
        &[
            ("mcdreforged.plugin.json", &meta.to_string()),
            ("packed_test/", ""),
            ("packed_test/__init__.py", PACKED_INIT),
            ("packed_test/util.py", PACKED_UTIL),
            ("lang/", ""),
            ("lang/en_us.json", r#"{"packed_test": {"greeting": "Greetings, {0}"}}"#),
            ("lang/zh_cn.yml", "packed_test:\n  greeting: 你好，{0}\n"),
            ("lang/notes.txt", "not a translation file"),
            ("data.txt", "bundled data\n"),
            // plugins name MCDR itself in their requirements, which is not a package of the interpreter here
            ("requirements.txt", "mcdreforged>=2.0.0b3  # the api\n"),
        ],
    );
    // a python package that the plugin needs is not installed
    let meta = json!({"id": "needs_pkg", "version": "1.0.0"});
    make_packed_plugin(
        "plugins/needs_pkg.mcdr",
        &[
            ("mcdreforged.plugin.json", &meta.to_string()),
            ("needs_pkg/", ""),
            ("needs_pkg/__init__.py", ""),
            ("requirements.txt", "# what it needs\nsurely-not-installed-package-xyz>=1.0\n"),
        ],
    );

    let directory_plugin = |root: &Path, plugin_id: &str| {
        write_file(root.join("mcdreforged.plugin.json"), &json!({"id": plugin_id, "version": "1.0.0"}).to_string());
        write_file(root.join(plugin_id).join("__init__.py"), SIMPLE_PLUGIN);
    };
    directory_plugin(Path::new("plugins/dir_test"), "dir_test");
    // a linked directory plugin: what is in the plugin directory tells where the plugin is
    let linked_source = directory.join("linked_source");
    directory_plugin(&linked_source, "linked_test");
    write_file(
        "plugins/linked/mcdreforged.linked_directory_plugin.json",
        &json!({"target": linked_source.display().to_string()}).to_string(),
    );
    // a directory plugin that has another package in it
    directory_plugin(Path::new("plugins/bad_dir"), "bad_dir");
    write_file("plugins/bad_dir/other_package/__init__.py", "");

    write_file("my_custom.py", MY_CUSTOM);
}

fn run_test(directory: &Path) {
    let runtime = PythonRuntime::new().unwrap();
    let python_version = runtime.python_version();
    assert!(python_version.starts_with("3.") && python_version.matches('.').count() >= 2, "{python_version}");
    let python_executable = runtime.python_executable().expect("the python program of the interpreter");
    assert!(python_executable.is_file(), "{}", python_executable.display());

    let server =
        MCDReforgedServer::new(MCDReforgedServerArgs { auto_init: true, plugin_runtime: Some(runtime), ..Default::default() });
    assert!(server.is_initialized());
    let si = ServerInterface::si();
    write_plugins(directory);

    // the server to run is this test binary
    let exe = env::current_exe().unwrap().display().to_string();
    si.modify_mcdr_config(&[
        ("start_command", json!([exe])),
        ("environment", json!({FAKE_SERVER_ENV: "1"})),
        ("encoding", json!("utf8")),
        ("decoding", json!("utf8")),
        ("handler_detection", json!(false)),
        ("check_update", json!(false)),
        ("telemetry", json!(false)),
        ("disable_console_thread", json!(true)),
        // what the working directory has can be imported
        ("custom_handlers", json!(["my_custom.MyHandler"])),
        ("custom_info_reactors", json!(["my_custom.MyReactor"])),
        ("handler", json!("my_handler")),
    ])
    .unwrap();
    assert_eq!(server.server_handler_manager.get_current_handler_name().as_deref(), Some("my_handler"));

    // --- run ---
    let runner = {
        let server = server.clone();
        thread::Builder::new().name("MainThread".into()).spawn(move || server.run_mcdr()).unwrap()
    };

    // the plugin checks the api by itself when it gets loaded
    assert_eq!(wait_for_event("solo:selftest:"), "solo:selftest:ok");
    assert_eq!(wait_for_event("packed:on_load:"), "packed:on_load:ok:util");
    assert_eq!(wait_for_event("dir_test:on_load"), "dir_test:on_load:directory");
    assert_eq!(wait_for_event("linked_test:on_load"), "linked_test:on_load:linked_directory");
    let all_events = events();
    let position = |event: &str| all_events.iter().position(|e| e == event).unwrap_or_else(|| panic!("{event}: {all_events:#?}"));
    // the module of a solo plugin is imported for its metadata, as the plugin; the old module is not there the first time
    assert!(position("solo:import:PluginServerInterface") < position("solo:on_load:first:None"));
    // the plugin that it depends on is loaded first
    assert!(position("solo:selftest:ok") < position("packed:on_load:ok:util"));

    // what the plugin did in its check
    wait_for_event("solo:scheduled:TaskExecutor");
    // the thread of the plugin does not work for the plugin
    wait_for_event("solo:thread:SoloThread:None");

    // --- the server: the events, a coroutine function as a listener, the custom reactor ---
    wait_for_event("solo:on_mcdr_start");
    // the event that the plugin dispatches: the listener of the decorator, and then the one with the lower priority
    wait_for_event("solo:custom:PluginServerInterface:A:2");
    wait_for_event("solo:custom_later:A");
    assert!(!events().iter().any(|event| event.contains("too early")), "{:#?}", events());
    wait_for_event("solo:on_server_startup:AsyncTaskExecutor:solo_test");
    wait_for_event("dir_test:decorated_startup");
    wait_for_event("linked_test:decorated_startup");
    wait_for_event("solo:on_player_joined:Steve");
    wait_for_event("solo:on_user_info:Steve:!!alpha hello:TaskExecutor");
    wait_for_event("reactor:Steve:!!alpha hello");
    // the reply of the plugin goes to the server with the command of the custom handler, which is the vanilla one
    wait_for_event(r#"solo:on_info:[echo] execute at @p run tellraw Steve "got it""#);
    assert!(si.is_server_running() && si.is_server_startup());

    // --- the plugins ---
    let mut plugin_list = si.get_plugin_list();
    plugin_list.sort();
    assert_eq!(plugin_list, ["dir_test", "linked_test", "packed_test", "solo_test"]);
    assert_eq!(si.get_plugin_type("packed_test"), Some(PluginType::Packed));
    assert_eq!(si.get_plugin_type("linked_test"), Some(PluginType::LinkedDirectory));
    assert_eq!(si.get_plugin_metadata("solo_test").unwrap().version.to_string(), "1.2.3");
    assert_eq!(si.get_plugin_metadata("python").unwrap().version.to_string(), python_version);
    let unloaded = si.get_unloaded_plugin_list().join(" ").replace('\\', "/");
    assert!(unloaded.contains("plugins/bad_dir") && unloaded.contains("plugins/broken.py"), "{unloaded}");
    assert_eq!(unloaded.contains("plugins/needs_pkg.mcdr"), can_check_requirements(), "{unloaded}");
    let log_text = log();
    assert!(log_text.contains("RuntimeError: broken on purpose"), "{log_text}");
    assert!(log_text.contains("Directory plugin cannot contain other package: found package other_package"), "{log_text}");
    if can_check_requirements() {
        assert!(log_text.contains("surely-not-installed-package-xyz"), "{log_text}");
    }
    // the logger of the plugin is the one of MCDR
    assert!(log_text.contains("solo selftest begins") && !log_text.contains("a debug message that is not shown"), "{log_text}");
    assert!(log_text.contains("a reply to the plugin command source"), "{log_text}");
    assert!(has_module("packed_test") && has_module("packed_test.util") && has_module("dir_test") && has_module("linked_test"));
    assert!(!has_module("needs_pkg") && !has_module("bad_dir"));

    // --- commands: the callbacks of python, a coroutine function among them ---
    let owner = Recorder::new(4);
    assert_eq!(owner.command(&si, "!!solo", "solo ok"), ["solo ok first"]);
    assert_eq!(owner.command(&si, "!!solo abc", "x="), ["x=abc"]);
    assert_eq!(
        owner.command(&si, "!!solo async", "async ok"),
        ["async ok AsyncTaskExecutor solo_test coro:AsyncTaskExecutor:solo_test"]
    );
    assert_eq!(owner.command(&si, "!!packed", "Greetings"), ["Greetings, cmd"]);
    let replies = owner.command(&si, "!!help", "solo help");
    assert!(replies.iter().any(|reply| reply.contains("!!solo")), "{replies:#?}");

    // --- reload: the changed plugin, and the plugin that depends on it ---
    clear_events();
    thread::sleep(Duration::from_millis(50));
    write_file("plugins/solo_test.py", &SOLO_TEST.replace("MARKER = 'first'", "MARKER = 'second'").replace("1.2.3", "1.2.4"));
    assert_eq!(si.is_plugin_file_changed("solo_test"), Some(true));
    assert_eq!(si.refresh_changed_plugins(), Ok(()));
    assert_eq!(si.get_plugin_metadata("solo_test").unwrap().version.to_string(), "1.2.4");
    assert_eq!(wait_for_event("solo:selftest:"), "solo:selftest:ok");
    let all_events = events();
    let position = |event: &str| all_events.iter().position(|e| e == event).unwrap_or_else(|| panic!("{event}: {all_events:#?}"));
    assert!(position("packed:on_unload") < position("solo:on_unload:first"), "{all_events:#?}");
    // the new module gets the old one
    assert!(position("solo:on_unload:first") < position("solo:on_load:second:first"), "{all_events:#?}");
    assert!(position("solo:on_load:second:first") < position("packed:on_load:ok:util"), "{all_events:#?}");
    assert_eq!(owner.command(&si, "!!solo", "solo ok"), ["solo ok second"]);

    // --- unload: python lets go of the modules of the plugin, and of its file ---
    clear_events();
    assert_eq!(si.unload_plugin("packed_test"), Ok(Some(true)));
    wait_for_event("packed:on_unload");
    assert!(!has_module("packed_test") && !has_module("packed_test.util"));
    fs::rename("plugins/packed_test.mcdr", "plugins/packed_test.mcdr.unloaded").unwrap();
    assert_eq!(si.get_plugin_metadata("packed_test"), None);
    si.execute_command("!!packed", Some(owner.clone()));

    // --- the thread dump: the threads of the plugins, and what the threads are doing in python ---
    owner.command_as_task(&si, "!!MCDR debug thread_dump -o dump.txt", "Written thread dump to file 'dump.txt'");
    // the threads are listed in the order that they started in, which is not always the same
    let dump = format!("\n{}", fs::read_to_string("dump.txt").unwrap());
    let sleeper = dump.split("\nThread ").find(|thread| thread.starts_with("SoloSleeper (id ")).expect(&dump);
    assert!(sleeper.contains("in sleeper") && sleeper.contains("sleeper_done.wait(120)"), "{dump}");
    // the thread that makes the dump is in python for it
    let executor = dump.split("\nThread ").find(|thread| thread.starts_with("TaskExecutor (id ")).expect(&dump);
    assert!(executor.contains("in thread_stacks"), "{dump}");
    assert!(dump.contains("Thread WatchDog (id ") && dump.contains("not running python code"), "{dump}");
    owner.command(&si, "!!MCDR debug thread_dump SoloSleeper --name-only -o dump.txt", "Written thread dump");
    let dump = fs::read_to_string("dump.txt").unwrap();
    assert!(dump.trim().starts_with("Thread SoloSleeper (id ") && dump.trim().lines().count() == 1, "{dump}");

    // --- the watchdog: a plugin that blocks the task executor, and one that blocks the event loop ---
    si.modify_mcdr_config(&[("watchdog_threshold", json!(1))]).unwrap();
    let no_response = |thread: &str| format!("{thread} thread has no respond for 1.0 seconds");
    assert_eq!(owner.command_as_task(&si, "!!solo block", "block done"), ["block done TaskExecutor"]);
    let log_text = log();
    let warning = log_text.split(&no_response("TaskExecutor")).nth(1).expect(&log_text);
    // it tells the plugin, and the line of the plugin that does not return
    assert!(warning.contains("in blocking_command") && warning.contains("time.sleep(2.6)"), "{log_text}");
    assert!(warning.contains("Recreating the TaskExecutor"), "{log_text}");
    // there is a new task executor
    assert_eq!(owner.command_as_task(&si, "!!solo", "solo ok"), ["solo ok second"]);
    owner.command(&si, "!!solo block_async", "block async done");
    let log_text = log();
    let warning = log_text.split(&no_response("AsyncTaskExecutor")).nth(1).expect(&log_text);
    assert!(warning.contains("in blocking_coroutine_command"), "{log_text}");
    si.modify_mcdr_config(&[("watchdog_threshold", json!(10))]).unwrap();

    // --- interrupt: the server stops, then MCDR exits ---
    clear_events();
    assert!(server.interrupt());
    runner.join().unwrap().unwrap();
    assert_eq!(server.mcdr_state(), MCDReforgedState::Stopped);
    let all_events = events();
    for event in [
        "solo:on_player_left:Steve",
        "solo:decorated_player_left:Steve",
        "solo:on_server_stop:0",
        // the listener is a coroutine function: MCDR waits for it before it exits
        "solo:on_mcdr_stop",
        "solo:on_unload:second",
        "dir_test:on_unload",
        "linked_test:on_unload",
    ] {
        assert!(all_events.iter().any(|e| e == event), "{event}: {all_events:#?}\n{}", log());
    }
    assert!(owner.replies.lock().unwrap().is_empty(), "the command of the unloaded plugin is gone");

    let log_text = log();
    // the only errors of python are the ones of the plugin that cannot be imported
    let tracebacks = log_text.matches("Traceback (most recent call last)").count();
    assert_eq!(tracebacks, log_text.matches("RuntimeError: broken on purpose").count(), "{log_text}");
    assert!(!log_text.contains("panicked") && !log_text.contains("selftest:FAIL"), "{log_text}");
}

fn main() {
    if env::var_os(FAKE_SERVER_ENV).is_some() {
        return fake_server();
    }

    let directory = env::temp_dir().join(format!("mcdr_python_plugins_{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    env::set_current_dir(&directory).unwrap();
    let result = std::panic::catch_unwind(|| run_test(&directory));

    MCDReforgedLogger::unset_file();
    env::set_current_dir(env::temp_dir()).unwrap();
    let _ = fs::remove_dir_all(&directory);
    match result {
        Ok(()) => println!("test python_plugins ... ok"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}
