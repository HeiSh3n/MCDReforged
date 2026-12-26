//! Runs the `mcdreforged` executable as a user does: its commands, and a whole session driven from the console.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use common::{fake_server, FAKE_SERVER_ENV};
use mcdreforged::constants::core;
use mcdreforged::utils::yaml_data_storage::{dump_yaml, parse_yaml_map};
use serde_json::json;

fn mcdr(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mcdreforged"));
    // the test does not reach the network
    command.current_dir(directory).env("MCDREFORGED_TELEMETRY_DISABLED", "true").stdin(Stdio::null());
    command
}

#[track_caller]
fn run(directory: &Path, args: &[&str]) -> (Output, String) {
    let output = mcdr(directory).args(args).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    (output, stdout)
}

/// Wait for a line of the output that contains the text, and return what came before it
#[track_caller]
fn wait_for_line(lines: &Receiver<String>, text: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut seen = Vec::new();
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if line.contains(text) => return seen,
            Ok(line) => seen.push(line),
            Err(_) => panic!("no line with {text:?} in the output, got {seen:#?}"),
        }
    }
}

/// On windows `mcdreforged.exe` is a launcher: MCDR starts with a `PATH` that does not have the folder of python,
/// which is how python gets installed now
#[cfg(windows)]
fn launcher_finds_python(directory: &Path) {
    let path = env::var_os("PATH").unwrap();
    let has_python = |folder: &std::path::PathBuf| folder.join("python3.dll").is_file();
    let python_home = env::split_paths(&path).find(has_python).expect("the test itself needs python in the PATH");
    let path_without_python = env::join_paths(env::split_paths(&path).filter(|folder| !has_python(folder))).unwrap();

    let core = Path::new(env!("CARGO_BIN_EXE_mcdreforged-core"));
    let output = Command::new(core).arg("-V").env("PATH", &path_without_python).output().unwrap();
    assert!(!output.status.success(), "the core is expected to need the library of python to start");

    let launch = |python: &Path| {
        let mut command = mcdr(directory);
        command.arg("-V").env("PATH", &path_without_python).env("MCDR_PYTHON", python);
        command.output().unwrap()
    };
    let output = launch(&python_home.join("python.exe"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), format!("MCDReforged {}", core::VERSION));
    // a python that is not there: it says what to do
    let output = launch(Path::new("no_such_python.exe"));
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("set MCDR_PYTHON"), "{output:?}");
}

fn run_test(directory: &Path) {
    // --- version ---
    let (output, stdout) = run(directory, &["-V"]);
    assert!(output.status.success());
    assert_eq!(stdout, format!("MCDReforged {}\n", core::VERSION));
    assert_eq!(run(directory, &["-q", "--version"]).1, "");
    let (output, stdout) = run(directory, &["--help"]);
    assert!(output.status.success());
    for command in ["gen-default", "init", "pack", "pim", "reformat-config", "start"] {
        assert!(stdout.contains(command), "{command} is not in the help: {stdout}");
    }
    assert_eq!(run(directory, &["no-such-command"]).0.status.code(), Some(2));
    #[cfg(windows)]
    launcher_finds_python(directory);

    // --- pim, the parts of it that do not reach the network ---
    let (output, stdout) = run(directory, &["pim"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout.contains("Usage: mcdreforged pim [COMMAND]") && stdout.contains("browse") && stdout.contains("pipi"),
        "{stdout}"
    );
    let (output, stdout) = run(directory, &["pim", "pipi", "nothing.mcdr"]);
    assert!(output.status.success());
    assert!(stdout.starts_with("Failed to read plugin from 'nothing.mcdr': "), "{stdout}");
    assert_eq!(run(directory, &["-q", "pim", "pipi", "nothing.mcdr"]).1, "");

    // --- nothing happens where MCDR is not initialized ---
    for args in [&[][..], &["start"][..]] {
        let (output, stdout) = run(directory, args);
        assert!(output.status.success());
        assert!(stdout.contains(&format!("MCDReforged {} is starting up", core::VERSION)), "{stdout}");
        assert!(stdout.contains("Configuration file 'config.yml' is missing"), "{stdout}");
        assert!(stdout.contains("Use command \"mcdreforged init\" to initialize MCDR first"), "{stdout}");
        assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
    }

    // --- init, gen-default ---
    let (output, stdout) = run(directory, &["init"]);
    assert!(output.status.success());
    assert!(stdout.contains("Initialized environment for MCDReforged in "), "{stdout}");
    for path in ["config.yml", "permission.yml", "server", "plugins", "config"] {
        assert!(directory.join(path).exists(), "{path}");
    }
    let (output, stdout) = run(directory, &["-q", "gendefault", "--config", "other.yml", "--permission", "other_permission.yml"]);
    assert!(output.status.success());
    assert!(!stdout.contains("Generated default"), "{stdout}");
    assert_eq!(fs::read(directory.join("other.yml")).unwrap(), fs::read(directory.join("config.yml")).unwrap());
    assert!(directory.join("other_permission.yml").is_file());

    // --- a session: the server is this test binary, and the console is the standard input ---
    let mut config = parse_yaml_map(&fs::read_to_string(directory.join("config.yml")).unwrap()).unwrap();
    config.insert("start_command".into(), json!([env::current_exe().unwrap().display().to_string()]));
    config.insert("environment".into(), json!({FAKE_SERVER_ENV: "1"}));
    config.insert("encoding".into(), json!("utf8"));
    config.insert("decoding".into(), json!("utf8"));
    config.insert("check_update".into(), json!(false));
    config.insert("handler_detection".into(), json!(false));
    fs::write(directory.join("session.yml"), dump_yaml(&config)).unwrap();
    // a plugin, which is python code: the interpreter is embedded
    let plugin = r#"
from mcdreforged.api.all import *

PLUGIN_METADATA = {'id': 'hello', 'version': '1.0.0', 'name': 'Hello Plugin'}


def on_load(server: PluginServerInterface, old):
    server.register_command(Literal('!!hello').runs(lambda src: src.reply('hello from python')))
    server.logger.info('logged by the plugin')
    print('printed by the plugin')
"#;
    fs::write(directory.join("plugins").join("hello.py"), plugin).unwrap();

    let mut child = mcdr(directory)
        .args(["start", "--config", "session.yml"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut console = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, lines) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // without the colors of the console
            let mut plain = String::new();
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    chars.by_ref().find(|c| *c == 'm');
                } else {
                    plain.push(c);
                }
            }
            if sender.send(plain).is_err() {
                break;
            }
        }
    });
    let session = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let before = wait_for_line(&lines, "Done (1.234s)! For help, type \"help\"");
        assert!(before.iter().any(|line| line.contains("Server is running at PID")), "{before:#?}");
        // the plugin got loaded: its logger is the one of MCDR, and what it prints is in the console as well
        assert!(before.iter().any(|line| line.contains("[hello]: logged by the plugin")), "{before:#?}");
        assert!(before.iter().any(|line| line == "printed by the plugin"), "{before:#?}");
        assert!(!before.iter().any(|line| line.contains("ERROR") || line.contains("panicked")), "{before:#?}");

        // what is input in the console goes to the server
        writeln!(console, "say hello from the console").unwrap();
        wait_for_line(&lines, "[Server] [12:00:00] [Server thread/INFO]: [echo] say hello from the console");

        // --- the commands of MCDR, as the console: each one answers with the lines that are expected, in order ---
        let mut command = |command: &str, expected: &[&str]| {
            writeln!(console, "{command}").unwrap();
            let mut seen: Vec<String> = Vec::new();
            for text in expected {
                seen.extend(wait_for_line(&lines, text));
                seen.push(text.to_string());
            }
            assert!(!seen.iter().any(|line| line.contains("ERROR") || line.contains("panicked")), "{command}: {seen:#?}");
        };
        command("!!hello", &["hello from python"]);
        command("!!MCDR", &["!!MCDR: Show this message", "!!MCDR status: Show MCDR status"]);
        command(
            "!!help",
            &["MCDR command help message list", "!!help: Display command help messages", "!!MCDR: MCDR control command"],
        );
        command("!!help 1", &["!!MCDR: MCDR control command", "<- Page 1 ->"]);
        command("!!help 0", &["Number 0 out of range [1, /]: !!help 0<--"]);
        command("!!MCDR nothing", &["Command not found, type \"!!MCDR\" to see help"]);
        command("!!MCDR confirm", &["Nothing to confirm"]);
        command("!!MCDR abort", &["Nothing to abort"]);
        command(
            "!!MCDR status",
            &[
                &format!("MCDReforged version: {}", core::VERSION),
                "MCDR state: Running",
                "Server state: Running",
                "Server startup: True",
                "Exit after server stops: True",
                "Rcon: Offline",
                "Plugin count: 3",
                "Server PID: ",
                "cli-",
                "Info queue load: ",
                "Task queue load: 0/1048576",
                "Thread count: ",
            ],
        );
        command("!!MCDR server", &["!!MCDR server start: Start the server", "!!MCDR server kill"]);
        command("!!MCDR server start", &["Failed to start the server"]);

        command("!!MCDR perm", &["!!MCDR permission list [<level>]"]);
        command("!!MCDR perm list", &["Default permission level: user", "[guest]", "[user]", "[helper]", "[admin]", "[owner]"]);
        command("!!MCDR perm set Steve admin", &["Steve"]);
        command("!!MCDR perm q Steve", &["The permission level of player Steve is 3 (admin)"]);
        command("!!MCDR perm list admin", &["[admin]", "- Steve"]);
        command("!!MCDR perm set Steve king", &["Invalid permission level"]);
        command("!!MCDR perm rm Steve", &["Player Steve has been removed"]);
        command("!!MCDR perm q Steve", &["The permission level of player Steve is unknown"]);
        command("!!MCDR perm q", &["Your permission level is 4 (owner)"]);
        command("!!MCDR perm setd guest", &["guest"]);
        command("!!MCDR perm list nothing", &["Default permission level: guest"]);

        command("!!MCDR pref", &["!!MCDR preference list: Display the preference list"]);
        command("!!MCDR pref list", &["- language: en_us"]);
        command(
            "!!MCDR pref language",
            &["Preference language details", "Current value: en_us", "Suggestions: en_us, zh_cn, zh_tw"],
        );
        command("!!MCDR pref language set xx_yy", &["xx_yy"]);
        command("!!MCDR pref language set zh_cn", &["zh_cn"]);
        command("!!MCDR pref language reset", &["en_us"]);

        command("!!MCDR plg", &["!!MCDR plugin list: List all plugins"]);
        command(
            "!!MCDR plg list",
            &[
                "3x Loaded Plugins",
                "- Hello Plugin (hello@1.0.0)",
                "- MCDReforged (mcdreforged@",
                "- Python 3.",
                "0x Disabled Plugins",
                "0x Not-loaded Plugins",
            ],
        );
        command(
            "!!MCDR plg info mcdreforged",
            &["ID: mcdreforged", "Author: Fallen_Breath", "License: LGPL-3.0-only", "The core of MCDReforged"],
        );
        command("!!MCDR plg info nothing", &["Invalid plugin id \"nothing\""]);
        command("!!MCDR plg reload mcdreforged", &["Invalid plugin id \"mcdreforged\""]);
        command("!!MCDR plg load nothing.py", &["Invalid plugin file name \"nothing.py\""]);
        command("!!MCDR plg reload hello", &["printed by the plugin", "Active plugin count: 3"]);
        command("!!MCDR plg ra", &["Active plugin count: 3"]);

        command("!!MCDR r", &["!!MCDR reload plugin"]);
        command(
            "!!MCDR r all",
            &["Config file reloaded successfully", "Permission file reloaded successfully", "Active plugin count: 3"],
        );

        command("!!MCDR debug", &["!!MCDR debug thread_dump", "!!MCDR debug command_dump node"]);
        command("!!MCDR debug thread_dump --name-only", &["Thread MainThread (id ", "Thread TaskExecutor (id "]);
        // the thread that makes the dump is in python for it; the others have nothing that can be shown
        command("!!MCDR debug thread_dump TaskExecutor", &["Thread TaskExecutor (id ", "in thread_stacks"]);
        command("!!MCDR debug thread_dump WatchDog", &["Thread WatchDog (id ", "there is no stack trace of a native thread"]);
        command(
            "!!MCDR debug translation get mcdreforged.mcdr_command.permission_denied",
            &["\"en_us\": \"Permission denied\","],
        );
        command(
            "!!MCDR debug translation dump mcdreforged.mcdr_state -o translations.json",
            &["Written translation dump to file 'translations.json'"],
        );
        command("!!MCDR debug command_dump node !!help", &["Literal '!!help'", "Integer <page>"]);
        command("!!MCDR debug command_dump plugin nothing -o commands.txt", &["Written command dump to file 'commands.txt'"]);
        command("!!MCDR debug command_dump all", &["Literal '!!MCDR'", "Literal 'status'", "Literal '!!help'"]);

        // the server goes down and comes back, with what it says when it has started
        command("!!MCDR server restart", &["Server process stopped with code 0", "Server is running at PID"]);
        // the reply comes from the thread that restarts, at about the time the new server says that it is done
        let before_done = wait_for_line(&lines, "Done (1.234s)! For help, type \"help\"");
        if !before_done.iter().any(|line| line.contains("Restarting the server, do not spam")) {
            wait_for_line(&lines, "Restarting the server, do not spam");
        }

        writeln!(console, "stop").unwrap();
        wait_for_line(&lines, "Server process stopped with code 0");
        // MCDR exits when the server stops
        wait_for_line(&lines, "bye");
    }));
    if session.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    if let Err(payload) = session {
        std::panic::resume_unwind(payload);
    }
    assert!(status.success(), "{status}");
    assert!(directory.join("logs").join("MCDR.log").is_file());
    let dumped = fs::read_to_string(directory.join("translations.json")).unwrap();
    let dumped: serde_json::Value = serde_json::from_str(&dumped).unwrap();
    assert_eq!(dumped["mcdreforged.mcdr_state.running"]["en_us"], "§aRunning§r");
    assert!(dumped.as_object().unwrap().keys().all(|key| key.starts_with("mcdreforged.mcdr_state.")), "{dumped}");
    assert_eq!(fs::read_to_string(directory.join("commands.txt")).unwrap(), "");

    // --- reformat-config ---
    let (output, stdout) = run(directory, &["reformat-config", "-i", "session.yml", "-o", "reformatted.yml"]);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.ends_with("Reformatting completed\n"), "{stdout}");
    let reformatted = fs::read_to_string(directory.join("reformatted.yml")).unwrap();
    assert!(reformatted.contains('#') && !fs::read_to_string(directory.join("session.yml")).unwrap().contains('#'));
    assert_eq!(parse_yaml_map(&reformatted).unwrap()["check_update"], false);
    let (output, stdout) = run(directory, &["reformat-config", "-i", "nothing.yml"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("Input file 'nothing.yml' does not exist"), "{stdout}");

    // --- pack ---
    fs::create_dir_all(directory.join("my_plugin").join("my_plugin")).unwrap();
    fs::write(directory.join("my_plugin").join("mcdreforged.plugin.json"), r#"{"id": "my_plugin", "version": "1.0.0"}"#).unwrap();
    fs::write(directory.join("my_plugin").join("my_plugin").join("__init__.py"), "").unwrap();
    let (output, stdout) = run(directory, &["pack", "-i", "my_plugin", "-o", "packed"]);
    assert!(output.status.success());
    assert!(stdout.ends_with("Packed 3 files/folders into 'my_plugin-v1.0.0.mcdr'\nDone\n"), "{stdout}");
    assert!(directory.join("packed").join("my_plugin-v1.0.0.mcdr").is_file());
}

fn main() {
    if env::var_os(FAKE_SERVER_ENV).is_some() {
        return fake_server();
    }

    let directory = env::temp_dir().join(format!("mcdr_cli_{}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let result = std::panic::catch_unwind(|| run_test(&directory));
    let _ = fs::remove_dir_all(&directory);
    match result {
        Ok(()) => println!("test cli ... ok"),
        Err(payload) => std::panic::resume_unwind(payload),
    }
}
