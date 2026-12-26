//! The python side: the tests of upstream, which are python code, run on the python module of this port

use pyo3::prelude::*;
use pyo3::types::PyModule;

/// The tests of upstream that are run, as python modules under the root of the repository
const UPSTREAM_TESTS: &[&str] = &[
    "tests.rtext.test_rstyle",
    "tests.rtext.test_click_event",
    "tests.rtext.test_hover_event",
    "tests.rtext.test_rtext",
    "tests.test_command",
    "tests.test_serializer",
    "tests.test_plugin_version",
    "tests.api.test_new_thread",
    "tests.api.test_spam_proof",
    "tests.test_check_mc_version",
    "tests.handler.test_abstract_minecraft_handler",
    "tests.handler.test_arclight_handler",
    "tests.handler.test_basic_handler",
    "tests.handler.test_beta18_handler",
    "tests.handler.test_bukkit14_handler",
    "tests.handler.test_bukkit_handler",
    "tests.handler.test_bungeecord_handler",
    "tests.handler.test_cat_server_handler",
    "tests.handler.test_forge_handler",
    "tests.handler.test_vanilla_handler",
    "tests.handler.test_velocity_handler",
    "tests.handler.test_waterfall_handler",
    // the tests of this port
    "tests.python_api.test_rtext_extra",
    "tests.python_api.test_command_extra",
    "tests.python_api.test_info_handler_extra",
    "tests.python_api.test_types_extra",
];

const RUNNER: &std::ffi::CStr = cr#"
import sys
import types
import unittest


def install_colorama():
    """The tests compare with the codes of colorama, which MCDR does not need here"""
    def codes(**kwargs):
        return types.SimpleNamespace(**{name: '\033[{}m'.format(code) for name, code in kwargs.items()})

    colorama = types.ModuleType('colorama')
    colorama.Fore = codes(
        BLACK=30, RED=31, GREEN=32, YELLOW=33, BLUE=34, MAGENTA=35, CYAN=36, WHITE=37, RESET=39,
        LIGHTBLACK_EX=90, LIGHTRED_EX=91, LIGHTGREEN_EX=92, LIGHTYELLOW_EX=93,
        LIGHTBLUE_EX=94, LIGHTMAGENTA_EX=95, LIGHTCYAN_EX=96, LIGHTWHITE_EX=97,
    )
    colorama.Style = codes(BRIGHT=1, DIM=2, NORMAL=22, RESET_ALL=0)
    sys.modules.setdefault('colorama', colorama)


def run(root, names):
    install_colorama()
    sys.path.insert(0, root)
    suite = unittest.defaultTestLoader.loadTestsFromNames(names)
    result = unittest.TextTestRunner(stream=sys.stdout, verbosity=1).run(suite)
    sys.stdout.flush()
    # what is tested has to be the module of this port, not the python package of upstream that is in the repository
    from_files = [name for name, module in sys.modules.items()
                  if name.split('.')[0] == 'mcdreforged' and getattr(module, '__file__', None)]
    assert not from_files, 'modules of upstream got imported: {}'.format(from_files)
    return result.testsRun, result.wasSuccessful()
"#;

/// The handler of a plugin, as the core uses it
fn check_python_server_handler(py: Python<'_>) -> PyResult<()> {
    use mcdreforged::handler::server_handler::ServerHandler;
    use mcdreforged::info_reactor::server_information::ServerInformation;
    use mcdreforged::minecraft::rtext::MessageText;
    use mcdreforged::python::handler::PythonServerHandler;

    let code = cr#"
from mcdreforged.handler.impl import VanillaHandler

class MyHandler(VanillaHandler):
    def get_name(self):
        return 'my_handler'

    def validate_player_name(self, name):
        return name != 'Nobody'

    def parse_server_address(self, info):
        raise RuntimeError('an error that is expected in the test')

handler = MyHandler()
"#;
    let module = PyModule::from_code(py, code, c"my_handler.py", c"my_handler")?;
    let handler = PythonServerHandler::new(&module.getattr("handler")?);
    assert_eq!("my_handler", handler.get_name());
    assert_eq!("stop", handler.get_stop_command());
    let information = ServerInformation { version: Some("1.16.5".to_string()), ..Default::default() };
    assert_eq!(
        Some(r#"execute at @p run tellraw Steve "hi""#.to_string()),
        handler.get_send_message_command("Steve", &MessageText::Str("hi".to_string()), &information)
    );
    assert_eq!(
        Some(r#"execute at @p run tellraw @a "hi""#.to_string()),
        handler.get_broadcast_message_command(&"hi".into(), &information)
    );
    assert_eq!("text", handler.pre_parse_server_stdout("text"));
    assert!(handler.parse_console_command("!!MCDR").is_from_console());

    let info = handler.parse_server_stdout("[09:00:00] [Server thread/INFO]: <Steve> hello").unwrap();
    assert_eq!((Some("Steve"), Some("hello"), Some(9)), (info.player.as_deref(), info.content.as_deref(), info.hour));
    assert_eq!(None, handler.parse_server_stdout("[09:00:00] [Server thread/INFO]: <Nobody> hello").unwrap().player);
    let error = handler.parse_server_stdout("what").unwrap_err();
    assert!(error.contains("Unrecognized input: what"), "{error}");

    let parse = |line: &str| handler.parse_server_stdout(line).unwrap();
    let info = parse("[09:00:00] [Server thread/INFO]: Steve[/127.0.0.1:9864] logged in with entity id 131 at (1.0, 2.0, 3.0)");
    assert_eq!(Some("Steve".to_string()), handler.parse_player_joined(&info));
    assert_eq!(None, handler.parse_player_left(&info));
    assert_eq!(
        Some("Steve".to_string()),
        handler.parse_player_left(&parse("[09:00:00] [Server thread/INFO]: Steve left the game"))
    );
    let info = parse("[09:00:00] [Server thread/INFO]: Starting minecraft server version 1.21.4");
    assert_eq!(Some("1.21.4".to_string()), handler.parse_server_version(&info));
    // the error of the handler is logged, and there is no answer
    assert_eq!(
        None,
        handler.parse_server_address(&parse("[09:00:00] [Server thread/INFO]: Starting Minecraft server on *:25565"))
    );
    assert!(handler.test_server_startup_done(&parse(r#"[09:00:00] [Server thread/INFO]: Done (1.5s)! For help, type "help""#)));
    assert!(handler.test_rcon_started(&parse("[09:00:00] [Server thread/INFO]: RCON running on 0.0.0.0:25575")));
    assert!(handler.test_server_stopping(&parse("[09:00:00] [Server thread/INFO]: Stopping server")));
    assert!(handler.validate_player_name("Steve") && !handler.validate_player_name("Nobody"));
    Ok(())
}

fn main() {
    mcdreforged::python::initialize().unwrap();
    let result = Python::attach(|py| -> PyResult<(usize, bool)> {
        let runner = PyModule::from_code(py, RUNNER, c"upstream_test_runner.py", c"upstream_test_runner")?;
        check_python_server_handler(py)?;
        runner.getattr("run")?.call1((env!("CARGO_MANIFEST_DIR"), UPSTREAM_TESTS.to_vec()))?.extract()
    });
    match result {
        Ok((count, true)) => println!("test python_api ... ok ({count} python tests)"),
        Ok((count, false)) => panic!("some of the {count} python tests failed"),
        Err(error) => {
            Python::attach(|py| error.print(py));
            panic!("the tests of upstream cannot run");
        }
    }
}
