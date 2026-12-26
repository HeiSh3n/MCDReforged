//! Runs MCDR for real: a server process, plugins, commands and the plugin operations, from start to exit.
//!
//! The server process is this test binary itself, started with [`FAKE_SERVER_ENV`] set.
//! The plugins are made by a plugin runtime of the test, so the whole core is covered without a python interpreter.

mod common;

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, thread};

use common::{fake_server, FAKE_SERVER_ENV};
use mcdreforged::command::builder::nodes::{GreedyText, Literal, NodeBuilder};
use mcdreforged::command::command_source::{CommandSource, ReplyOptions};
use mcdreforged::handler::ServerHandler;
use mcdreforged::info_reactor::abstract_info_reactor::AbstractInfoReactor;
use mcdreforged::logging::MCDReforgedLogger;
use mcdreforged::mcdr_server::{MCDReforgedServer, MCDReforgedServerArgs, ServerHandle};
use mcdreforged::mcdr_state::MCDReforgedState;
use mcdreforged::minecraft::rtext::MessageText;
use mcdreforged::plugin::meta::metadata::{Metadata, MetadataOwner};
use mcdreforged::plugin::plugin_event::{EventArg, EventCallback, EventListener, MCDRPluginEvents, PluginEvent};
use mcdreforged::plugin::plugin_registry::{HelpMessage, DEFAULT_LISTENER_PRIORITY};
use mcdreforged::plugin::plugin_runtime::PluginRuntime;
use mcdreforged::plugin::si::server_interface::{PluginManipulation, ServerInterface};
use mcdreforged::plugin::types::common::{PluginState, PluginType};
use mcdreforged::plugin::types::plugin::{AbstractPlugin, ModuleInstance, PluginBase, PluginError, PluginResult, RegularPlugin};
use mcdreforged::utils::future::{task_error, TaskError};
use serde_json::json;

// -----------------------
//   A command source
// -----------------------

/// A command source of the given permission level, that keeps what it is replied with
struct Recorder {
    level: i32,
    is_player: bool,
    replies: Mutex<Vec<String>>,
}

impl Recorder {
    fn new(level: i32) -> Arc<Self> {
        Arc::new(Self { level, is_player: false, replies: Mutex::default() })
    }

    /// One that is a player
    fn player(level: i32) -> Arc<Self> {
        Arc::new(Self { level, is_player: true, replies: Mutex::default() })
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.replies.lock().unwrap())
    }

    /// Run the command, and wait for a reply with the text. Returns all the replies up to now
    #[track_caller]
    fn command(self: &Arc<Self>, si: &ServerInterface, command: &str, text: &str) -> Vec<String> {
        si.execute_command(command, Some(self.clone()));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.replies.lock().unwrap().iter().any(|reply| reply.contains(text)) {
            assert!(Instant::now() < deadline, "{command}: no reply with {text:?} in {:#?}", self.take());
            thread::sleep(Duration::from_millis(5));
        }
        self.take()
    }
}

impl std::fmt::Display for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recorder(level={})", self.level)
    }
}

impl CommandSource for Recorder {
    fn is_player(&self) -> bool {
        self.is_player
    }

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

// ---------------
//   The plugins
// ---------------

type Events = Arc<Mutex<Vec<String>>>;

/// A plugin whose file is its metadata. It records the events that it gets
struct TestPlugin {
    base: PluginBase,
    plugin_type: PluginType,
    file_path: PathBuf,
    file_modify_time: Mutex<Option<SystemTime>>,
    events: Events,
}

impl TestPlugin {
    fn modify_time(&self) -> Option<SystemTime> {
        fs::metadata(&self.file_path).and_then(|metadata| metadata.modified()).ok()
    }

    fn do_load(&self) -> PluginResult {
        self.set_state(PluginState::Loading);
        let error = |e: String| PluginError::Other(task_error(e));
        let text = fs::read_to_string(&self.file_path).map_err(|e| error(e.to_string()))?;
        let data = serde_json::from_str(&text).map_err(|e| error(e.to_string()))?;
        let owner = MetadataOwner { plugin_repr: self.repr(), fallback_id: self.get_fallback_metadata_id() };
        self.set_metadata(Metadata::from_json(&data, Some(&owner)).map_err(error)?);
        *self.file_modify_time.lock().unwrap() = self.modify_time();
        self.base.plugin_registry.clear();
        self.base.server_interface.reset_on_load();
        self.set_state(PluginState::Loaded);
        Ok(())
    }

    fn listen(&self, event: PluginEvent, is_async: bool) -> PluginResult {
        let (events, plugin_id, name) = (self.events.clone(), self.get_id(), event.default_method_name().unwrap());
        let callback: EventCallback = Arc::new(move |server, args| {
            // what the listener gets is the server interface of its own plugin
            assert_eq!(server.get_self_metadata().unwrap().id, plugin_id);
            assert_eq!(ServerInterface::psi().get_self_metadata().unwrap().id, plugin_id);
            assert_eq!(server.is_on_async_executor_thread(), is_async);
            let args: Vec<String> = args
                .iter()
                .map(|arg| match arg {
                    EventArg::Info(info) => info.content.clone().unwrap_or_default(),
                    arg => format!("{arg:?}"),
                })
                .collect();
            events.lock().unwrap().push(format!("{plugin_id}:{name}({})", args.join(", ")));
            Ok(())
        });
        let listener = EventListener::new(self.base.plugin(), callback, DEFAULT_LISTENER_PRIORITY).with_async(is_async);
        Ok(self.register_event_listener(&event, listener)?)
    }
}

impl AbstractPlugin for TestPlugin {
    fn base(&self) -> &PluginBase {
        &self.base
    }

    fn class_name(&self) -> &'static str {
        "TestPlugin"
    }

    fn get_type(&self) -> PluginType {
        self.plugin_type
    }

    fn get_fallback_metadata_id(&self) -> String {
        self.file_path.file_stem().unwrap().to_string_lossy().into_owned()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_regular(self: Arc<Self>) -> Option<Arc<dyn RegularPlugin>> {
        Some(self)
    }

    fn load(&self) -> PluginResult {
        self.assert_state(&[PluginState::Uninitialized], None)?;
        self.do_load()
    }

    fn ready(&self) -> PluginResult {
        self.assert_state(&[PluginState::Loaded], None)?;
        for event in MCDRPluginEvents::get_event_list() {
            let is_async = event == MCDRPluginEvents::PLAYER_LEFT;
            self.listen(event, is_async)?;
        }

        let plugin_id = self.get_id();
        let prefix = format!("!!{plugin_id}");
        let node = Literal::new(&prefix).then(GreedyText::new("text").runs(move |source, context| {
            source.reply(format!("{plugin_id} got {}", context.get_str("text").unwrap()));
        }));
        self.register_command(node, false)?;
        self.register_help_message(HelpMessage::new(self.base.plugin(), prefix, "a test command", 0))?;
        let translation = json!({self.get_id(): {"hello": "Hello from {0}"}});
        self.register_translation("en_us", translation.as_object().unwrap())?;
        self.set_state(PluginState::Ready);
        Ok(())
    }

    fn reload(&self) -> PluginResult {
        self.assert_state(&[PluginState::Unloading], None)?;
        self.do_load()
    }

    fn unload(&self) -> PluginResult {
        self.assert_state(&[PluginState::Loading, PluginState::Loaded, PluginState::Ready], None)?;
        self.set_state(PluginState::Unloading);
        Ok(())
    }

    fn remove(&self) -> PluginResult {
        self.assert_state(&[PluginState::Unloading], None)?;
        self.base.plugin_registry.clear();
        self.set_state(PluginState::Unloaded);
        Ok(())
    }
}

impl RegularPlugin for TestPlugin {
    fn file_path(&self) -> PathBuf {
        self.file_path.clone()
    }

    fn file_exists(&self) -> bool {
        self.file_path.is_file()
    }

    fn file_changed(&self) -> bool {
        self.modify_time() != *self.file_modify_time.lock().unwrap()
    }

    fn entry_module_instance(&self) -> Option<ModuleInstance> {
        None
    }

    fn old_entry_module_instance(&self) -> Option<ModuleInstance> {
        None
    }
}

struct TestRuntime(Events);

impl PluginRuntime for TestRuntime {
    fn python_version(&self) -> String {
        "3.12.4".to_string()
    }

    fn load_server_handler(&self, _class_path: &str) -> Result<Arc<dyn ServerHandler>, TaskError> {
        Err(task_error("not for the test"))
    }

    fn load_info_reactor(
        &self,
        _class_path: &str,
        _mcdr_server: &Arc<MCDReforgedServer>,
    ) -> Result<Arc<dyn AbstractInfoReactor>, TaskError> {
        Err(task_error("not for the test"))
    }

    fn create_regular_plugin(
        &self,
        mcdr_server: &ServerHandle,
        file_path: &Path,
        plugin_type: PluginType,
    ) -> PluginResult<Arc<dyn RegularPlugin>> {
        assert!(matches!(plugin_type, PluginType::Solo | PluginType::Packed), "{plugin_type}");
        Ok(Arc::new_cyclic(|this: &Weak<TestPlugin>| TestPlugin {
            base: PluginBase::new(mcdr_server, this.clone()),
            plugin_type,
            file_path: file_path.to_path_buf(),
            file_modify_time: Mutex::new(None),
            events: self.0.clone(),
        }))
    }
}

// ------------
//   The test
// ------------

struct Test {
    events: Events,
    /// How many events have been checked
    checked: usize,
}

impl Test {
    /// Wait for the event to come, and return the events that came before it since the last check
    #[track_caller]
    fn wait_for_event(&mut self, event: &str) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let events = self.events.lock().unwrap().clone();
            if let Some(index) = events[self.checked..].iter().position(|e| e == event) {
                let before = events[self.checked..self.checked + index].to_vec();
                self.checked += index + 1;
                return before;
            }
            assert!(Instant::now() < deadline, "event {event:?} does not come, got {:#?}", &events[self.checked..]);
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The events that came since the last check
    fn take_events(&mut self) -> Vec<String> {
        let events = self.events.lock().unwrap().clone();
        let new_events = events[self.checked..].to_vec();
        self.checked = events.len();
        new_events
    }
}

fn run_test(directory: &Path) {
    let events: Events = Arc::default();
    let mut test = Test { events: events.clone(), checked: 0 };
    let args = || MCDReforgedServerArgs { plugin_runtime: Some(Arc::new(TestRuntime(events.clone()))), ..Default::default() };

    // --- not initialized: there is no config file ---
    let server = MCDReforgedServer::new(args());
    assert!(!server.is_initialized() && server.run_mcdr().is_err());
    assert!(!directory.join("config.yml").exists());
    drop(server);
    assert!(ServerInterface::get_instance().is_none());

    // --- auto init ---
    let server = MCDReforgedServer::new(MCDReforgedServerArgs { auto_init: true, ..args() });
    assert!(server.is_initialized());
    for path in ["config.yml", "permission.yml", "server", "plugins", "config", "logs/MCDR.log"] {
        assert!(directory.join(path).exists(), "{path}");
    }
    let si = ServerInterface::si();
    assert!(Arc::ptr_eq(&si, &server.basic_server_interface));

    // the server to run is this test binary
    let exe = env::current_exe().unwrap().display().to_string();
    si.modify_mcdr_config(&[
        ("start_command", json!([exe])),
        ("environment", json!({FAKE_SERVER_ENV: "1"})),
        ("encoding", json!("utf8")),
        ("decoding", json!("utf8")),
        ("handler_detection", json!(false)),
        // the test does not reach the network, nor read the console of who runs it
        ("check_update", json!(false)),
        ("telemetry", json!(false)),
        ("disable_console_thread", json!(true)),
    ])
    .unwrap();
    assert_eq!(si.get_mcdr_config()["handler"], "vanilla_handler");
    assert!(fs::read_to_string("config.yml").unwrap().contains(FAKE_SERVER_ENV));
    assert!(si.modify_mcdr_config(&[("no_such_option", json!(1))]).is_err());

    let plugin = |name: &str, metadata: serde_json::Value| fs::write(format!("plugins/{name}.py"), metadata.to_string()).unwrap();
    plugin("alpha", json!({"id": "alpha", "version": "1.0.0", "dependencies": {"mcdreforged": ">=2.0.0", "python": ">=3.8"}}));
    plugin("beta", json!({"id": "beta", "version": "1.2.3", "dependencies": {"alpha": "*"}}));
    plugin("broken", json!({"id": "broken", "version": "1.0.0", "dependencies": {"nothing": "*"}}));
    plugin("bad", json!({"id": "Bad Id", "version": "1.0.0"}));

    // --- run ---
    let runner = {
        let server = server.clone();
        thread::Builder::new().name("MainThread".into()).spawn(move || server.run_mcdr()).unwrap()
    };

    // the plugins get loaded in the order of the dependencies, then the server starts
    assert_eq!(
        test.wait_for_event("alpha:on_server_startup()"),
        [
            "alpha:on_load(None)",
            "beta:on_load(None)",
            "alpha:on_mcdr_start()",
            "beta:on_mcdr_start()",
            "alpha:on_server_start_pre()",
            "beta:on_server_start_pre()",
            "alpha:on_server_start()",
            "beta:on_server_start()",
            "alpha:on_info(Starting minecraft server version 1.20.4)",
            "beta:on_info(Starting minecraft server version 1.20.4)",
            "alpha:on_info(Starting Minecraft server on *:25565)",
            "beta:on_info(Starting Minecraft server on *:25565)",
            "alpha:on_info(Done (1.234s)! For help, type \"help\")",
            "beta:on_info(Done (1.234s)! For help, type \"help\")",
        ]
    );
    test.wait_for_event(
        "beta:on_player_joined('Steve', Steve[/127.0.0.1:9864] logged in with entity id 131 at (187.2, 146.7, 404.8))",
    );
    // the player runs the command of the plugin, and the reply goes back to the server
    test.wait_for_event("alpha:on_user_info(!!alpha hello)");
    test.wait_for_event(r#"alpha:on_info([echo] execute at @p run tellraw Steve "alpha got hello")"#);

    assert!(si.is_server_running() && si.is_server_startup() && !si.is_rcon_running());
    assert_eq!(server.mcdr_state(), MCDReforgedState::Running);
    let server_information = si.get_server_information();
    assert_eq!((server_information.version.as_deref(), server_information.port), (Some("1.20.4"), Some(25565)));
    assert_eq!(si.get_server_pid_all().first().copied(), si.get_server_pid());
    assert!(!si.start(), "the server is running");

    // --- plugin queries ---
    assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);
    assert_eq!(si.get_all_metadata().keys().collect::<Vec<_>>(), ["alpha", "beta", "mcdreforged", "python"]);
    assert_eq!(si.get_plugin_metadata("beta").unwrap().version.to_string(), "1.2.3");
    assert_eq!(si.get_plugin_metadata("python").unwrap().name, "Python 3.12.4");
    assert_eq!(si.get_plugin_type("mcdreforged"), Some(PluginType::Builtin));
    assert_eq!(si.get_plugin_type("alpha"), Some(PluginType::Solo));
    assert_eq!(si.get_plugin_file_path("alpha").map(PathBuf::from), Some(PathBuf::from("plugins").join("alpha.py")));
    assert_eq!(si.get_plugin_file_path("mcdreforged"), None);
    assert_eq!(si.is_plugin_file_changed("alpha"), Some(false));
    let unloaded: Vec<PathBuf> = si.get_unloaded_plugin_list().into_iter().map(PathBuf::from).collect();
    assert_eq!(unloaded, [PathBuf::from("plugins").join("bad.py"), PathBuf::from("plugins").join("broken.py")]);
    assert!(si.get_disabled_plugin_list().is_empty());

    // --- translation, permission, preference ---
    assert_eq!(si.tr("alpha.hello", vec!["MCDR".into()]).to_plain_text(), "Hello from MCDR");
    assert!(si.has_translation("beta.hello", None, false) && !si.has_translation("beta.hello", Some("zh_cn"), true));
    assert_eq!(si.tr("no.such.key", vec![]).to_plain_text(), "no.such.key");
    assert_eq!(si.get_permission_level("Steve"), Ok(1));
    si.set_permission_level("Steve", "admin").unwrap();
    assert_eq!(si.get_permission_level("Steve"), Ok(3));
    assert!(si.set_permission_level("Steve", "king").is_err());
    let player_source = si.get_player_command_source("Steve");
    assert_eq!(si.get_permission_level(&*player_source as &dyn CommandSource), Ok(3));
    assert_eq!(si.get_permission_level(&*player_source.get_info().unwrap()), Ok(3));
    assert_eq!(si.get_preference("Steve").unwrap().language, "en_us");
    assert!(fs::read_to_string("permission.yml").unwrap().contains("Steve"));

    // --- commands ---
    {
        test.take_events();
        si.execute_command("!!beta from the plugin", None);
        si.execute_command("!!alpha from the console", Some(si.get_console_command_source()));
        si.execute_command("!!beta from a player", Some(player_source.clone()));
        test.wait_for_event(r#"alpha:on_info([echo] execute at @p run tellraw Steve "beta got from a player")"#);
        assert!(player_source.is_player() && si.get_console_command_source().is_console());
        assert_eq!(player_source.get_info().unwrap().get_command_source().unwrap().to_string(), "Player Steve");
        let suggestions = server.command_manager.suggest_command("!!", si.get_plugin_command_source());
        let inputs = |suggestions: &mcdreforged::command::builder::common::CommandSuggestions| {
            // without the flags, which are suggested everywhere
            let mut inputs: Vec<String> =
                suggestions.iter().map(|s| s.suggest_input().to_string()).filter(|input| !input.starts_with('-')).collect();
            inputs.sort();
            inputs.dedup();
            inputs
        };
        // the commands of MCDR itself, and the ones of the plugins
        assert_eq!(inputs(&suggestions), ["!!MCDR", "!!alpha", "!!beta", "!!help"]);
        let suggestions = server.command_manager.suggest_command("!!MCDR p", si.get_plugin_command_source());
        // all the literals are suggested, also the ones that the input does not begin: the console is what filters them
        let sub_commands = [
            "abort",
            "checkupdate",
            "confirm",
            "cu",
            "debug",
            "perm",
            "permission",
            "plg",
            "plugin",
            "pref",
            "preference",
            "r",
            "reload",
            "server",
            "status",
        ];
        assert_eq!(inputs(&suggestions), sub_commands);
        let suggestions = server.command_manager.suggest_command("!!MCDR plg reload ", si.get_plugin_command_source());
        assert_eq!(inputs(&suggestions), ["alpha", "beta"]);
        // a player below the level that controls MCDR does not get what it cannot use
        let suggestions = server.command_manager.suggest_command("!!MCDR p", si.get_player_command_source("Alex"));
        assert_eq!(inputs(&suggestions), ["pref", "preference", "status"]);
    }
    si.say("hi all", None);
    test.wait_for_event(r#"alpha:on_info([echo] execute at @p run tellraw @a "hi all")"#);
    assert!(si.schedule_task(|| ServerInterface::si().is_on_executor_thread(), true, None).result(None).unwrap());
    assert!(!si.is_on_executor_thread());

    // --- plugin operations ---
    test.take_events();
    assert_eq!(si.reload_plugin("alpha"), Ok(Some(true)));
    assert_eq!(si.reload_plugin("nothing"), Ok(None));
    // the dependent is reloaded as well: child first when unloading, parent first when loading
    assert_eq!(test.take_events(), ["beta:on_unload()", "alpha:on_unload()", "alpha:on_load(None)", "beta:on_load(None)"]);

    assert_eq!(si.disable_plugin("beta"), Ok(Some(true)));
    assert_eq!(si.get_plugin_list(), ["alpha"]);
    let disabled_path = PathBuf::from("plugins").join("beta.py.disabled");
    assert_eq!(
        si.get_disabled_plugin_list().into_iter().map(PathBuf::from).collect::<Vec<_>>(),
        std::slice::from_ref(&disabled_path)
    );
    assert_eq!(si.enable_plugin(&disabled_path), Ok(true));
    assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);
    assert_eq!(test.take_events(), ["beta:on_unload()", "beta:on_load(None)"]);

    // unloading alpha takes beta away, since beta cannot be loaded without it
    assert_eq!(si.unload_plugin("alpha"), Ok(Some(true)));
    assert!(si.get_plugin_list().is_empty());
    // unlike a reload, an unload goes parent first, as upstream does
    assert_eq!(test.take_events(), ["alpha:on_unload()", "beta:on_unload()"]);
    assert!(si.tr("alpha.hello", vec![]).to_plain_text() == "alpha.hello", "the translation is gone with the plugin");
    assert!(si.load_plugin("somewhere/else.py").is_ok_and(|loaded| !loaded));
    assert_eq!(si.load_plugin(PathBuf::from("plugins").join("alpha.py")), Ok(true));
    assert_eq!(si.get_plugin_list(), ["alpha"]);
    assert_eq!(si.refresh_changed_plugins(), Ok(()));
    assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);
    assert_eq!(test.take_events(), ["alpha:on_load(None)", "beta:on_load(None)"]);

    // --- the same operations with the commands of MCDR ---
    {
        test.take_events();
        let owner = Recorder::new(4);
        let replies = owner.command(&si, "!!MCDR plg list", "Not-loaded Plugins");
        assert!(replies.contains(&"- alpha (alpha@1.0.0)".to_string()), "{replies:#?}");
        assert!(replies.contains(&"0x Disabled Plugins".to_string()), "{replies:#?}");
        assert!(!replies.concat().contains("[↻]"), "the buttons are for the players: {replies:#?}");
        owner.command(&si, "!!MCDR plg info beta", "ID: beta");

        owner.command(&si, "!!MCDR plg reload alpha", "Reload \"alpha@1.0.0\" successfully");
        assert_eq!(test.take_events(), ["beta:on_unload()", "alpha:on_unload()", "alpha:on_load(None)", "beta:on_load(None)"]);
        owner.command(&si, "!!MCDR plg disable beta", "Disable \"beta@1.2.3\" successfully");
        assert_eq!(si.get_plugin_list(), ["alpha"]);
        let replies = owner.command(&si, "!!MCDR plg list", "Not-loaded Plugins");
        assert!(replies.contains(&"1x Disabled Plugins".to_string()) && replies.contains(&"- beta.py.disabled".to_string()));
        owner.command(&si, "!!MCDR plg enable nothing.py", "Invalid plugin file name \"nothing.py\"");
        owner.command(&si, "!!MCDR plg enable beta.py.disabled", "Enabled \"beta.py.disabled\" successfully");
        owner.command(&si, "!!MCDR plg unload beta", "Unload \"beta@1.2.3\" successfully");
        assert_eq!(si.get_plugin_list(), ["alpha"]);
        let replies = owner.command(&si, "!!MCDR plg load beta.py", "Loaded \"beta.py\" successfully");
        assert!(replies.iter().any(|reply| reply.starts_with("Loaded: 1 plugins; ")), "{replies:#?}");
        assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);
        owner.command(
            &si,
            "!!MCDR reload plugin",
            "Load failed: 1 plugins; Dependency check failed: 1 plugins; Active plugin count: 4",
        );
        owner.command(
            &si,
            "!!MCDR pref list",
            "Unsupported Command Source <class 'mcdreforged.command.command_source.Recorder'>",
        );
        assert_eq!(
            test.take_events(),
            ["beta:on_unload()", "beta:on_load(None)", "beta:on_unload()", "beta:on_load(None)"],
            "disable and enable, then unload and load"
        );

        // what the others get
        let user = Recorder::new(1);
        let replies = user.command(&si, "!!MCDR", "MCDReforged version: ");
        assert_eq!(replies.len(), 1, "the status without what is for the admins: {replies:#?}");
        assert_eq!(user.command(&si, "!!MCDR plg list", "Unknown argument"), ["Unknown argument: !!MCDR plg list<--"]);
        assert_eq!(Recorder::new(0).command(&si, "!!MCDR status", "Permission denied"), ["Permission denied"]);
        let admin = Recorder::new(3);
        assert!(admin.command(&si, "!!MCDR status", "Plugin count: ").iter().all(|reply| !reply.starts_with("Server PID")));
        // the commands of the owner are not there for an admin. As upstream, the hint comes with the error of the command
        assert_eq!(
            admin.command(&si, "!!MCDR server stop", "Unknown argument"),
            ["Command not found, type \"!!MCDR\" to see help", "Unknown argument: !!MCDR server stop<--"]
        );
    }

    // --- the plugin installer: browse, check update, install and freeze, with a plugin catalogue of the test ---
    {
        test.take_events();
        type Releases = &'static [(&'static str, serde_json::Value, &'static [&'static str])];
        let has_new_gamma = Arc::new(Mutex::new(false));
        let url = {
            let has_new_gamma = has_new_gamma.clone();
            let url_holder: Arc<Mutex<String>> = Arc::default();
            let base_url = url_holder.clone();
            let url = common::serve(move |path| {
                let gamma: Releases = if *has_new_gamma.lock().unwrap() {
                    Box::leak(Box::new([
                        ("1.2.0", json!({}), &[][..]),
                        ("1.1.0", json!({"delta": ">=1.0.0"}), &["mcdreforged>=2.0.0"][..]),
                        ("1.0.0", json!({}), &[][..]),
                    ]))
                } else {
                    Box::leak(Box::new([
                        ("1.1.0", json!({"delta": ">=1.0.0"}), &["mcdreforged>=2.0.0"][..]),
                        ("1.0.0", json!({}), &[][..]),
                    ]))
                };
                let epsilon_requirements: &[&str] =
                    &["requests>=2.0", "mcdreforged>=2", "local_pkg @ https://example.com/pkg.whl"];
                let catalogue: Vec<(&str, Releases)> = vec![
                    ("alpha", Box::leak(Box::new([("2.0.0", json!({}), &[][..])]))),
                    ("gamma", gamma),
                    ("delta", Box::leak(Box::new([("1.0.0", json!({}), &[][..])]))),
                    ("epsilon", Box::leak(Box::new([("1.0.0", json!({}), epsilon_requirements)]))),
                ];
                if path == "/meta.json" {
                    return Some(common::catalogue_json(&base_url.lock().unwrap(), &catalogue).to_string().into_bytes());
                }
                // the file of gamma 1.2.0 is not there
                let file_name = path.strip_prefix("/download/")?.strip_suffix(".mcdr")?;
                let (plugin_id, version) = file_name.split_once("-v")?;
                let (_, releases) = catalogue.iter().find(|(id, _)| *id == plugin_id)?;
                let (_, dependencies, _) = releases.iter().find(|release| release.0 == version && version != "1.2.0")?;
                Some(common::release_file(plugin_id, version, dependencies.clone()))
            });
            *url_holder.lock().unwrap() = url.clone();
            url
        };
        let sha256 = |plugin_id: &str, version: &str, dependencies: serde_json::Value| {
            mcdreforged::plugin::installer::downloader::sha256_hex(&common::release_file(plugin_id, version, dependencies))
        };
        // the plugin installer gets the new url when the config changes
        si.modify_mcdr_config(&[("catalogue_meta_url", json!(format!("{url}/meta.json")))]).unwrap();

        let owner = Recorder::new(4);
        let has = |replies: &[String], text: &str| replies.iter().any(|reply| reply == text);
        // an operation of the plugin installer runs on its thread, which ends a moment after its last reply
        let settle = || thread::sleep(Duration::from_millis(300));
        let plugin_path = |name: &str| PathBuf::from("plugins").join(name);

        // browse
        let replies = owner.command(&si, "!!MCDR plg browse", "The epsilon plugin");
        assert_eq!(replies[..2], ["Fetching plugin catalogue meta registry", "Plugin catalogue meta registry fetch done"]);
        assert_eq!(
            replies[2..],
            [
                "ID        Name      Version   Description",
                "alpha     ALPHA     2.0.0     The alpha plugin",
                "gamma     GAMMA     1.1.0     The gamma plugin",
                "delta     DELTA     1.0.0     The delta plugin",
                "epsilon   EPSILON   1.0.0     The epsilon plugin",
            ]
        );
        settle();
        // the catalogue is new enough now, so it is not fetched again
        let replies = owner.command(&si, "!!MCDR plg browse gam", "The gamma plugin");
        assert_eq!(
            replies,
            ["Keyword: gam", "ID      Name    Version   Description", "gamma   GAMMA   1.1.0     The gamma plugin"]
        );
        settle();
        let replies = owner.command(&si, "!!MCDR plg browse -i gamma", "1.1.0*, 1.0.0*");
        assert_eq!(
            replies,
            [
                "ID: gamma",
                "Name: GAMMA",
                "Description: The gamma plugin",
                "Repository: owner/gamma",
                "Latest version: 1.1.0",
                "Release list (2x):",
                "1.1.0*, 1.0.0*",
            ]
        );
        settle();
        owner.command(&si, "!!MCDR plg browse --id nothing", "Plugin with id nothing does not exist in the catalogue");
        settle();
        // a player gets a list instead of the table
        let replies = Recorder::player(3).command(&si, "!!MCDR plg browse delta", "delta: The delta plugin");
        assert_eq!(replies, ["Keyword: delta", "delta: The delta plugin"]);
        settle();
        owner.command(&si, "!!MCDR plg browse nothing_like_it", "No plugin was found");
        settle();
        let replies = owner.command(&si, "!!MCDR plg refreshmeta", "Plugin catalogue meta registry fetch done");
        assert_eq!(replies, ["Fetching plugin catalogue meta registry", "Plugin catalogue meta registry fetch done"]);
        settle();
        assert!(Path::new("config/mcdreforged/catalogue_meta_cache.json.xz").is_file());

        // the suggestions come from the catalogue that is in memory
        let suggest = |command: &str| {
            let suggestions = server.command_manager.suggest_command(command, si.get_plugin_command_source());
            // without the flags, which are suggested everywhere
            let mut inputs: Vec<String> =
                suggestions.iter().map(|s| s.suggest_input().to_string()).filter(|input| !input.starts_with('-')).collect();
            inputs.sort();
            inputs.dedup();
            inputs
        };
        assert_eq!(suggest("!!MCDR plg browse --id "), ["alpha", "delta", "epsilon", "gamma"]);
        assert_eq!(suggest("!!MCDR plg install ga"), ["*", "gamma"]);
        assert_eq!(suggest("!!MCDR plg install gamma"), ["*", "gamma", "gamma==1.0.0", "gamma==1.1.0"]);
        assert_eq!(suggest("!!MCDR plg install gamma>"), ["*"]);
        assert_eq!(suggest("!!MCDR plg install -t "), ["plugins"]);
        assert_eq!(suggest("!!MCDR plg cu "), ["alpha", "beta"]);
        assert_eq!(suggest("!!MCDR plg freeze -o "), ["mcdr_plugin_requirements.txt"]);

        // check update: alpha has a new version, but it is not a packed plugin
        let replies = owner.command(&si, "!!MCDR plg cu", "alpha 1.0.0 (latest version 2.0.0) -- Not a packed plugin");
        assert!(has(&replies, "Found 1 not-updatable plugins, 1 up-to-date plugins"), "{replies:#?}");
        assert!(has(&replies, "Not-updatable plugins with newer version:"), "{replies:#?}");
        settle();
        // like upstream, a plugin that is not asked for is told as well, if it has a newer version
        owner.command(&si, "!!MCDR plg cu beta", "alpha 1.0.0 (latest version 2.0.0) -- Not a packed plugin");
        settle();
        owner.command(&si, "!!MCDR plg checkupdate nothing", "Invalid plugin id \"nothing\"");
        settle();
        owner.command(&si, "!!MCDR plg cu python", "Cannot check update for builtin plugin python");
        settle();

        // install: what cannot be installed
        for (command, reply) in [
            ("!!MCDR plg install", "No plugin specifier is given".to_string()),
            ("!!MCDR plg install nothing", "Plugin with ID nothing not found".to_string()),
            ("!!MCDR plg install mcdreforged", "Cannot install builtin plugin mcdreforged".to_string()),
            ("!!MCDR plg install -r nothing.txt", "Failed to read file 'nothing.txt': ".to_string()),
            ("!!MCDR plg install gamma -t elsewhere", "Target elsewhere is invalid because it's not contained in the configured plugin_directories".to_string()),
            ("!!MCDR plg install \"has space\"", "Space characters are not allowed in the plugin specifier. Current specifier: 'has space'".to_string()),
            ("!!MCDR plg install Gamma", "Parsing plugin specifier 'Gamma' failed: req_str 'Gamma' does not start with a valid plugin id".to_string()),
            ("!!MCDR plg install gamma==1.0.0@md5:abcdef0123", "Unsupported hash method 'md5'. Currently only sha256 is supported".to_string()),
            ("!!MCDR plg install gamma==1.0.0@abc", "Invalid hash validator, it should be a hex string with its length within [10, 64]. Current specifier: 'gamma==1.0.0@abc'".to_string()),
            ("!!MCDR plg install gamma>=1.0.0@abcdef0123", "Only specifier using \"==\" can include a hash validator. Current specifier: 'gamma>=1.0.0@abcdef0123'".to_string()),
            (
                "!!MCDR plg install gamma==1.0.0@sha256:0000000000",
                format!("Plugin gamma@1.0.0 in the catalogue has mismatched sha256 hash, expected 0000000000, actual {}", sha256("gamma", "1.0.0", json!({}))),
            ),
            (
                "!!MCDR plg install alpha==2.0.0",
                "Existing plugin alpha is solo plugin and cannot be reinstalled. Only packed plugin is supported".to_string(),
            ),
            ("!!MCDR plg install alpha", "Nothing needs to be installed".to_string()),
        ] {
            owner.command(&si, command, &reply);
            settle();
        }
        let replies = owner.command(&si, "!!MCDR plg install gamma>=5", "User specified gamma>=5");
        assert!(has(&replies, "Resolution impossible. Unsatisfied requirements:"), "{replies:#?}");
        settle();

        // a dry run tells what it would do, with the python packages to install
        let replies = owner.command(&si, "!!MCDR plg install epsilon --dry-run -y", "Installation done");
        let epsilon_sha256 = sha256("epsilon", "1.0.0", json!({}));
        let epsilon_path = plugin_path("epsilon-v1.0.0.mcdr");
        let expected = [
            "Plugins to install (new 1, change 0, total 1):".to_string(),
            "    epsilon: N/A -> 1.0.0".to_string(),
            "Python packages to install (2x):".to_string(),
            "    local_pkg @ https://example.com/pkg.whl (requested by epsilon@1.0.0)".to_string(),
            "    requests>=2.0 (requested by epsilon@1.0.0)".to_string(),
            "Installing 2 required python packages".to_string(),
            "Installed requests>=2.0, local_pkg @ https://example.com/pkg.whl (dry-run)".to_string(),
            "Downloading and installing 1 plugins".to_string(),
            format!("Downloading epsilon@1.0.0: epsilon-v1.0.0.mcdr ({epsilon_sha256}) (dry-run)"),
            format!("Installing epsilon@1.0.0 to {} (dry-run)", epsilon_path.display()),
            "Installed 1 plugins, reloading MCDR (dry-run)".to_string(),
            "Installation done".to_string(),
        ];
        let told: Vec<&String> = replies.iter().filter(|reply| !reply.is_empty() && !reply.starts_with("Resolving")).collect();
        assert_eq!(told, expected.iter().collect::<Vec<_>>());
        assert!(!epsilon_path.exists() && si.get_plugin_list() == ["alpha", "beta"]);
        settle();

        // it waits for the confirmation: one at a time, and only who may can abort it
        let confirm_hint = "Enter !!MCDR confirm to confirm installation, or !!MCDR abort to abort";
        let replies = owner.command(&si, "!!MCDR plg install gamma", confirm_hint);
        assert!(has(&replies, "Plugins to install (new 2, change 0, total 2):"), "{replies:#?}");
        assert!(has(&replies, "    gamma: N/A -> 1.1.0") && has(&replies, "    delta: N/A -> 1.0.0"), "{replies:#?}");
        let admin = Recorder::new(3);
        assert_eq!(admin.command(&si, "!!MCDR abort", "Nothing to abort"), ["Nothing to abort"]);
        assert_eq!(admin.command(&si, "!!MCDR confirm", "Nothing to confirm"), ["Nothing to confirm"]);
        owner.command(&si, "!!MCDR plg browse", "There's ongoing operations: Install plugins, please wait for it to completes");
        admin.command(
            &si,
            "!!MCDR plg install delta",
            "There's ongoing operations: Install plugins, please wait for it to completes",
        );
        owner.command(&si, "!!MCDR abort", "Plugin installation abort");
        settle();
        assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);

        // another install command of who waits for the confirmation takes the place of the first one
        owner.command(&si, "!!MCDR plg install gamma", confirm_hint);
        let replies = owner.command(&si, "!!MCDR plg install delta --no-dependencies", confirm_hint);
        assert!(has(&replies, "Plugins to install (new 1, change 0, total 1):"), "{replies:#?}");
        let replies = owner.command(&si, "!!MCDR confirm", "Installation done");
        let delta_path = plugin_path("delta-v1.0.0.mcdr");
        assert_eq!(
            replies,
            [
                "Downloading and installing 1 plugins".to_string(),
                format!("Downloading delta@1.0.0: delta-v1.0.0.mcdr ({})", sha256("delta", "1.0.0", json!({}))),
                format!("Installing delta@1.0.0 to {}", delta_path.display()),
                "Installed 1 plugins, reloading MCDR".to_string(),
                "Installation done".to_string(),
            ]
        );
        settle();
        assert_eq!(si.get_plugin_list(), ["alpha", "beta", "delta"]);
        assert_eq!(si.get_plugin_type("delta"), Some(PluginType::Packed));
        assert_eq!(fs::read(&delta_path).unwrap(), common::release_file("delta", "1.0.0", json!({})));
        assert_eq!(test.take_events(), ["delta:on_load(None)"]);
        assert_eq!(owner.command(&si, "!!MCDR confirm", "Nothing to confirm"), ["Nothing to confirm"]);

        // a version that is asked for, with the hash that it has
        let gamma_sha256 = sha256("gamma", "1.0.0", json!({}));
        owner.command(&si, &format!("!!MCDR plg install -y gamma==1.0.0@sha256:{}", &gamma_sha256[..16]), "Installation done");
        settle();
        assert_eq!(si.get_plugin_metadata("gamma").unwrap().version.to_string(), "1.0.0");
        owner.command(
            &si,
            "!!MCDR plg install -y gamma==1.0.0@1111111111",
            &format!("Installed plugin gamma@1.0.0 has mismatched sha256 hash, expected 1111111111, actual {gamma_sha256}"),
        );
        settle();

        // the update of it: only with the upgrade flag a plugin that fits is changed
        let replies = owner.command(&si, "!!MCDR plg cu", "or update all with command \"!!MCDR plugin install -U *\"");
        assert!(has(&replies, "Found 1 updatable plugins, 1 not-updatable plugins, 2 up-to-date plugins"), "{replies:#?}");
        assert!(has(&replies, "    gamma 1.0.0 -> 1.1.0"), "{replies:#?}");
        assert!(has(&replies, "Update some of them with command like \"!!MCDR plugin install -U gamma\","), "{replies:#?}");
        settle();
        owner.command(&si, "!!MCDR plg install -y *", "Nothing needs to be installed");
        settle();
        let replies = owner.command(&si, "!!MCDR plg install -y -U *", "Installation done");
        assert!(
            has(&replies, "Plugins to install (new 0, change 1, total 1):") && has(&replies, "    gamma: 1.0.0 -> 1.1.0"),
            "{replies:#?}"
        );
        settle();
        assert_eq!(si.get_plugin_metadata("gamma").unwrap().version.to_string(), "1.1.0");
        assert!(plugin_path("gamma-v1.1.0.mcdr").is_file() && !plugin_path("gamma-v1.0.0.mcdr").exists());
        assert_eq!(test.take_events(), ["gamma:on_load(None)", "gamma:on_unload()", "gamma:on_load(None)"]);
        let temp_dirs = || {
            fs::read_dir("config/mcdreforged")
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("pim_"))
                .count()
        };
        assert_eq!(temp_dirs(), 0, "the directory for the downloads is gone");

        // freeze, and install from what it gives
        let replies = owner.command(&si, "!!MCDR plg freeze", "gamma==1.1.0@sha256:");
        let mut frozen = vec![
            "Freezing 2 packed plugins".to_string(),
            format!("delta==1.0.0@sha256:{}", sha256("delta", "1.0.0", json!({}))),
            format!("gamma==1.1.0@sha256:{}", sha256("gamma", "1.1.0", json!({"delta": ">=1.0.0"}))),
        ];
        assert_eq!(replies, frozen);
        owner.command(&si, "!!MCDR plg freeze -a --no-hash -o frozen.txt", "Plugin freeze result has be written to frozen.txt");
        let mut lines: Vec<String> = fs::read_to_string("frozen.txt").unwrap().lines().map(str::to_string).collect();
        lines.sort();
        assert_eq!(lines, ["alpha==1.0.0", "beta==1.2.3", "delta==1.0.0", "gamma==1.1.0"]);
        fs::write("frozen.txt", format!("# the packed plugins\n{}\n", frozen.split_off(1).join("\n"))).unwrap();
        owner.command(&si, "!!MCDR plg install -y -r frozen.txt", "Nothing needs to be installed");
        settle();
        owner.command(&si, "!!MCDR plg freeze --all", "Freezing 4 plugins");

        // a download that fails: the plugin that is there stays
        *has_new_gamma.lock().unwrap() = true;
        owner.command(&si, "!!MCDR plg refreshmeta", "Plugin catalogue meta registry fetch done");
        settle();
        let replies = owner.command(&si, "!!MCDR plg install -y gamma==1.2.0", "Download attempt 2 failed");
        assert!(has(&replies, "    gamma: 1.1.0 -> 1.2.0"), "{replies:#?}");
        settle();
        assert_eq!(si.get_plugin_metadata("gamma").unwrap().version.to_string(), "1.1.0");
        assert!(plugin_path("gamma-v1.1.0.mcdr").is_file() && temp_dirs() == 0);
        let log = fs::read_to_string("logs/MCDR.log").unwrap();
        assert!(log.contains("Installation error, performing rollback: All download attempts failed: [HTTPError("), "{log}");

        // back to the plugins of the test
        let manipulation = PluginManipulation { unload: vec!["gamma".into(), "delta".into()], ..Default::default() };
        assert_eq!(si.manipulate_plugins(manipulation), Ok(true));
        fs::remove_file(plugin_path("gamma-v1.1.0.mcdr")).unwrap();
        fs::remove_file(delta_path).unwrap();
        assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);
        test.take_events();
    }
    // a changed plugin file gets reloaded
    thread::sleep(Duration::from_millis(50));
    plugin("beta", json!({"id": "beta", "version": "2.0.0", "dependencies": {"alpha": "*"}}));
    assert_eq!(si.is_plugin_file_changed("beta"), Some(true));
    assert_eq!(si.refresh_changed_plugins(), Ok(()));
    assert_eq!(si.get_plugin_metadata("beta").unwrap().version.to_string(), "2.0.0");
    assert_eq!(test.take_events(), ["beta:on_unload()", "beta:on_load(None)"]);
    let manipulation = PluginManipulation { unload: vec!["beta".into()], reload: vec!["alpha".into()], ..Default::default() };
    assert_eq!(si.manipulate_plugins(manipulation), Ok(true));
    assert_eq!(si.get_plugin_list(), ["alpha"]);
    assert_eq!(si.refresh_all_plugins(), Ok(()));
    assert_eq!(si.get_plugin_list(), ["alpha", "beta"]);

    // --- stop the server, and start it again ---
    test.take_events();
    assert!(si.stop());
    si.wait_until_stop();
    test.wait_for_event("alpha:on_server_stop(0)");
    assert!(!si.is_server_running() && !si.is_server_startup() && si.get_server_pid().is_none());
    assert!(!si.stop(), "the server is stopped");
    assert_eq!(server.mcdr_state(), MCDReforgedState::Running, "MCDR keeps running after the server is stopped by a plugin");
    assert!(si.start());
    test.wait_for_event("alpha:on_server_startup()");

    // --- interrupt: the server stops, then MCDR exits ---
    test.take_events();
    assert!(server.interrupt());
    runner.join().unwrap().unwrap();
    assert_eq!(server.mcdr_state(), MCDReforgedState::Stopped);
    assert!(server.is_interrupt() && !si.is_server_running());
    let events = test.take_events();
    assert!(events.contains(&"alpha:on_player_left('Steve')".to_string()), "{events:#?}");
    // beta goes first: as upstream, listeners with the same priority are in the order that the plugins had in the last
    // plugin operation, and the refresh above reloaded alpha, which puts it after the newly loaded beta
    assert_eq!(
        events[events.len() - 5..],
        ["alpha:on_server_stop(0)", "beta:on_mcdr_stop()", "alpha:on_mcdr_stop()", "beta:on_unload()", "alpha:on_unload()"]
    );
    assert!(server.run_mcdr().is_err(), "MCDR can only start once");
    assert!(!si.start(), "MCDR is interrupted");

    let log = fs::read_to_string("logs/MCDR.log").unwrap();
    assert!(log.contains("Plugin broken@1.0.0 dependency check failed") || log.contains("broken@1.0.0"), "{log}");
    assert!(!log.contains("panicked") && !log.contains("ERROR] [TaskExecutor"), "{log}");
}

fn main() {
    if env::var_os(FAKE_SERVER_ENV).is_some() {
        return fake_server();
    }

    let directory = env::temp_dir().join(format!("mcdr_server_lifecycle_{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    env::set_current_dir(&directory).unwrap();
    let result = std::panic::catch_unwind(|| run_test(&directory));

    MCDReforgedLogger::unset_file();
    env::set_current_dir(env::temp_dir()).unwrap();
    let _ = fs::remove_dir_all(&directory);
    match result {
        Ok(()) => println!("test server_lifecycle ... ok"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}
