//! What the integration tests share: a server process to run, and a plugin catalogue to install from
#![allow(dead_code)]

use std::io::{BufRead, Write};

/// A test binary runs as the server, instead of running its test, when this environment variable is set
pub const FAKE_SERVER_ENV: &str = "MCDR_TEST_FAKE_SERVER";

/// Something that talks like a vanilla minecraft server
pub fn fake_server() {
    let say = |text: &str| {
        println!("[12:00:00] [Server thread/INFO]: {text}");
        std::io::stdout().flush().unwrap();
    };
    say("Starting minecraft server version 1.20.4");
    say("Starting Minecraft server on *:25565");
    say("Done (1.234s)! For help, type \"help\"");
    say("Steve[/127.0.0.1:9864] logged in with entity id 131 at (187.2, 146.7, 404.8)");
    say("<Steve> !!alpha hello");
    for line in std::io::stdin().lock().lines() {
        match line.unwrap().as_str() {
            "stop" => {
                say("Steve left the game");
                say("Stopping server");
                return;
            }
            line => say(&format!("[echo] {line}")),
        }
    }
}

/// Serve http GET requests with what the handler gives for the path, a 404 if it gives nothing. Returns the url of the server
pub fn serve(handler: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> String {
    use std::io::BufReader;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 && !line.trim().is_empty() {
                if request_line.is_empty() {
                    request_line = line.trim().to_string();
                }
                line.clear();
            }
            let path = request_line.split(' ').nth(1).unwrap_or_default();
            let (status, body) = match handler(path) {
                Some(body) => ("200 OK", body),
                None => ("404 Not Found", Vec::new()),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
        }
    });
    url
}

/// The file of a release of a plugin of the test catalogue: the metadata of the plugin
pub fn release_file(plugin_id: &str, version: &str, dependencies: serde_json::Value) -> Vec<u8> {
    serde_json::json!({"id": plugin_id, "version": version, "dependencies": dependencies}).to_string().into_bytes()
}

/// The version, the dependencies and the python requirements of a release
pub type TestRelease<'a> = (&'a str, serde_json::Value, &'a [&'a str]);

/// The meta of a plugin catalogue with the plugins `(id, [(version, dependencies, python requirements)])`, the newest release first.
/// The files of the releases are at `<base_url>/download/<id>-v<version>.mcdr`, with the content of [`release_file`]
pub fn catalogue_json(base_url: &str, plugins: &[(&str, &[TestRelease])]) -> serde_json::Value {
    use serde_json::json;

    let mut entries = serde_json::Map::new();
    for (plugin_id, releases) in plugins {
        let repository = format!("https://github.com/owner/{plugin_id}");
        let releases: Vec<serde_json::Value> = (releases.iter())
            .map(|(version, dependencies, requirements)| {
                let file_name = format!("{plugin_id}-v{version}.mcdr");
                let content = release_file(plugin_id, version, dependencies.clone());
                json!({
                    "url": format!("{repository}/releases/tag/v{version}"),
                    "tag_name": format!("v{version}"),
                    "created_at": "2024-03-14T15:09:26Z",
                    "asset": {
                        "id": 1234,
                        "name": file_name,
                        "size": content.len(),
                        "browser_download_url": format!("{base_url}/download/{file_name}"),
                        "hash_sha256": mcdreforged::plugin::installer::downloader::sha256_hex(&content),
                    },
                    "meta": {
                        "id": plugin_id,
                        "name": plugin_id.to_uppercase(),
                        "version": version,
                        "description": {"en_us": format!("The {plugin_id} plugin")},
                        "dependencies": dependencies,
                        "requirements": requirements,
                    },
                })
            })
            .collect();
        let entry = json!({
            "meta": releases[0]["meta"],
            "plugin": {"id": plugin_id, "repository": repository},
            "release": {"id": plugin_id, "latest_version_index": 0, "releases": releases},
        });
        entries.insert(plugin_id.to_string(), entry);
    }
    json!({"plugins": entries})
}
