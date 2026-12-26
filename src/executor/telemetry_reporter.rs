//! Port of `mcdreforged/executor/telemetry_reporter.py`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use sysinfo::System;

use super::background_thread_executor::{start_executor, BackgroundThreadExecutor, ExecutorThread};
use crate::constants::core;
use crate::constants::env::ENV_DISABLE_TELEMETRY;
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_config::MCDReforgedConfig;
use crate::mcdr_server::ServerHandle;
use crate::plugin::types::common::PluginType;
use crate::translation::translator::Translator;
use crate::utils::pyformat::repr_str;
use crate::utils::request_utils;

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |duration| duration.as_secs_f64())
}

pub struct TelemetryReporterScheduler {
    thread: ExecutorThread,
    mcdr_server: ServerHandle,
    reporter: TelemetryReporter,
    report_hour_offset: f64,
    tr: Translator,
    was_enabled_on_start: AtomicBool,
}

impl TelemetryReporterScheduler {
    /// The server is to call [`on_mcdr_config_loaded`](Self::on_mcdr_config_loaded) when its config gets loaded
    pub fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        Arc::new(Self {
            thread: ExecutorThread::new("TelemetryReporterScheduler"),
            reporter: TelemetryReporter::new(Some(mcdr_server.clone())),
            mcdr_server,
            report_hour_offset: calc_report_hour_offset(now(), fastrand::f64()),
            tr: Translator::internal("telemetry_reporter"),
            was_enabled_on_start: AtomicBool::new(false),
        })
    }

    pub fn on_mcdr_config_loaded(&self, _config: &MCDReforgedConfig, _log: bool) {
        if self.was_enabled_on_start.load(Ordering::Relaxed) && !self.thread.is_stopped() && !self.telemetry_enabled() {
            // This should be a hot-reload on the config. Let's inform the user
            MCDReforgedLogger::get().info(self.tr.tr("disabled", fmt_args![]));
            self.stop();
        }
    }

    pub fn set_launched_from_source(&self, flag: bool) {
        self.reporter.set_launched_from_source(flag);
    }

    fn telemetry_enabled(&self) -> bool {
        TelemetryReporter::REPORT_URL.is_some()
            && !ENV_DISABLE_TELEMETRY.is_true()
            && self.mcdr_server.upgrade().is_some_and(|server| server.config().telemetry)
    }

    pub fn start(self: &Arc<Self>) -> std::io::Result<()> {
        let logger = MCDReforgedLogger::get();
        if self.telemetry_enabled() {
            let offset = self.report_hour_offset as u64;
            let message = format!("Telemetry enabled, report scheduled at *:{:02}:{:02}", offset / 60, offset % 60);
            logger.mdebug(message, Some(DebugOption::Telemetry));
            self.was_enabled_on_start.store(true, Ordering::Relaxed);
            start_executor(self)
        } else {
            logger.debug("Telemetry is disabled at startup");
            self.stop();
            Ok(())
        }
    }
}

impl BackgroundThreadExecutor for TelemetryReporterScheduler {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    fn should_keep_looping(&self) -> bool {
        !self.thread.is_stopped() && self.telemetry_enabled()
    }

    fn tick(&self) {
        // report once per hour, at fixed time
        self.thread.wait_for_stop(Duration::from_secs_f64(calc_wait_sec(now(), self.report_hour_offset)));

        if self.should_keep_looping() {
            self.reporter.report();
        }
    }
}

/// The offset in an hour to report at, in seconds. `random` is in `[0, 1)`
fn calc_report_hour_offset(now: f64, random: f64) -> f64 {
    // add a [2min, 10min] startup random offset
    let next_ts = now + 120.0 + (600.0 - 120.0) * random;
    // we don't want to report at the edge of each hour
    // this makes sure all reports happen within [1min, 59min] of each hour
    let k = next_ts % 3600.0 / 3600.0;
    60.0 + (3600.0 - 60.0 - 60.0) * k
}

/// The seconds to wait for the next time to report
fn calc_wait_sec(now: f64, report_hour_offset: f64) -> f64 {
    let this_hour_start = (now / 3600.0).floor() * 3600.0;
    let this_hour_report_ts = this_hour_start + report_hour_offset;
    (this_hour_report_ts - now + 3600.0) % 3600.0
}

fn uuid4() -> String {
    let value = (fastrand::u128(..) & !(0xf << 76) & !(0x3 << 62)) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{value:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// The class to collect and report telemetry data
pub struct TelemetryReporter {
    mcdr_server: Option<ServerHandle>,
    logger: Option<MCDReforgedLogger>,
    verbose_log: bool,
    uuid: String,
    start_time: f64,
    launched_from_source: AtomicBool,
}

impl TelemetryReporter {
    /// Where the telemetry data goes. Upstream reports to `https://telemetry.mcdreforged.com/report`, which collects
    /// what upstream runs on, to improve upstream: the data of this port would be taken for the one of upstream there.
    /// So this port reports nowhere, until it has a server of its own to name here
    pub const REPORT_URL: Option<&'static str> = None;
    pub const REPORT_TIMEOUT_SEC: f64 = 15.0;
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn new(mcdr_server: Option<ServerHandle>) -> Self {
        Self {
            logger: mcdr_server.as_ref().map(|_| MCDReforgedLogger::get()),
            mcdr_server,
            verbose_log: false,
            uuid: uuid4(),
            start_time: now(),
            launched_from_source: AtomicBool::new(false),
        }
    }

    pub fn set_logging(&mut self, verbose_log: bool, logger: Option<MCDReforgedLogger>) {
        self.logger = logger;
        self.verbose_log = verbose_log;
    }

    pub fn set_launched_from_source(&self, flag: bool) {
        self.launched_from_source.store(flag, Ordering::Relaxed);
    }

    fn log_info(&self, message: String) {
        match &self.logger {
            Some(logger) if self.verbose_log => logger.info(message),
            Some(logger) => logger.mdebug(message, Some(DebugOption::Telemetry)),
            None => {}
        }
    }

    fn log_error(&self, message: String) {
        match &self.logger {
            Some(logger) if self.verbose_log => logger.error(message),
            Some(logger) => logger.mdebug(message, Some(DebugOption::Telemetry)),
            None => {}
        }
    }

    pub fn report(&self) {
        if let Some(url) = Self::REPORT_URL {
            self.report_to(url);
        }
    }

    fn report_to(&self, url: &str) {
        let telemetry_data = self.collect_telemetry_data();
        self.log_info(format!("Telemetry data to report: {telemetry_data}"));

        let mut result = None;
        for i in 0..3 {
            if i > 0 {
                thread::sleep(Duration::from_secs(1));
            }
            match request_utils::post_json(
                url,
                "TelemetryReporter",
                &telemetry_data,
                Some(Self::REPORT_TIMEOUT_SEC),
                Some(10 * 1024),
            ) {
                Ok(posted) => {
                    result = Some(posted);
                    break;
                }
                Err(e) => self.log_error(format!("Failed to report telemetry data, post failed (attempt {}): {e}", i + 1)),
            }
        }
        let Some((rsp, rsp_buf)) = result else {
            return;
        };

        let rsp_json = rsp
            .raise_for_status()
            .map_err(|e| e.to_string())
            .and_then(|()| serde_json::from_slice::<Value>(&rsp_buf).map_err(|e| e.to_string()));
        match rsp_json {
            Ok(rsp_json) => self.log_info(format!("Telemetry report successful, rsp {rsp_json}")),
            Err(e) => {
                let head = String::from_utf8_lossy(&rsp_buf[..rsp_buf.len().min(100)]).into_owned();
                self.log_error(format!(
                    "Failed to process telemetry result, bad response: {}, rsp_buf[:100] {}",
                    repr_str(&e),
                    repr_str(&head)
                ));
            }
        }
    }

    // -----------------------------------------------
    //                 Data Collectors
    // -----------------------------------------------

    fn collect_telemetry_data(&self) -> Value {
        let mcdr_server = self.mcdr_server.as_ref().and_then(ServerHandle::upgrade);
        // the python here is the embedded one that runs the plugins, if there is one
        let python_version =
            mcdr_server.as_ref().and_then(|server| server.plugin_runtime()).map(|runtime| runtime.python_version());
        let plugin_type_counts: Map<String, Value> = match &mcdr_server {
            None => Map::new(),
            Some(server) => {
                let plugins = server.plugin_manager.get_all_plugins();
                PluginType::ALL
                    .iter()
                    .map(|plugin_type| {
                        let count = plugins.iter().filter(|plugin| plugin.get_type() == *plugin_type).count();
                        (plugin_type.name().to_string(), json!(count))
                    })
                    .collect()
            }
        };
        let server_handler_name =
            mcdr_server.as_ref().and_then(|server| server.server_handler_manager.get_current_handler_name());
        json!({
            "schema_version": Self::SCHEMA_VERSION,
            "reporter": core::NAME,
            "uuid": self.uuid,
            "platform": {
                "mcdr_version": core::VERSION,
                "mcdr_version_pypi": core::VERSION_PYPI,
                "python_version": python_version.clone().unwrap_or_default(),
                "python_implementation": if python_version.is_some() { "CPython" } else { "" },
                "system_type": system_type(),
                "system_release": system_release(),
                "system_architecture": system_architecture(),
            },
            "data": {
                "uptime": now() - self.start_time,
                "container_environment": guess_container_environment(),
                // MCDR is a native executable, there is no python environment that it is installed in
                "python_package_isolation": "host",
                "launched_from_source": self.launched_from_source.load(Ordering::Relaxed),
                "plugin_type_counts": plugin_type_counts,
                "server_handler_name": server_handler_name.unwrap_or_default(),
            },
        })
    }
}

/// What `platform.system()` of python tells
fn system_type() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "Darwin",
        "freebsd" => "FreeBSD",
        other => other,
    }
}

/// What `platform.release()` of python tells
fn system_release() -> String {
    if cfg!(windows) {
        // "10 (19045)" -> "10"
        System::os_version().ok().and_then(|version| version.split_whitespace().next().map(str::to_string)).unwrap_or_default()
    } else {
        System::kernel_version().unwrap_or_default()
    }
}

/// What `platform.machine()` of python tells
fn system_architecture() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "windows") => "AMD64",
        ("aarch64", "windows") => "ARM64",
        ("aarch64", "macos") => "arm64",
        (arch, _) => arch,
    }
}

fn guess_container_environment() -> &'static str {
    let has_env = |name: &str| std::env::var(name).is_ok_and(|value| !value.is_empty());
    if Path::new("/.dockerenv").is_file() {
        "docker"
    } else if Path::new("/run/.containerenv").is_file() {
        "podman"
    } else if has_env("KUBERNETES_SERVICE_HOST") && has_env("KUBERNETES_SERVICE_PORT") {
        "kubernetes"
    } else {
        "none"
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::utils::request_utils::tests::serve;

    #[test]
    fn schedule() {
        // within [1min, 59min] of each hour
        for (now, random) in [(0.0, 0.0), (3599.0, 0.999), (1234567.8, 0.5), (1700000000.0, 0.123)] {
            let offset = calc_report_hour_offset(now, random);
            assert!((60.0..=3540.0).contains(&offset), "{offset}");
        }
        assert_eq!(calc_report_hour_offset(0.0, 0.0), 60.0 + 3480.0 * 120.0 / 3600.0);

        assert_eq!(calc_wait_sec(7200.0, 600.0), 600.0);
        assert_eq!(calc_wait_sec(7200.0 + 700.0, 600.0), 3500.0);
        assert_eq!(calc_wait_sec(7200.0 + 600.0, 600.0), 0.0);
    }

    #[test]
    fn uuid() {
        let uuid = uuid4();
        let parts: Vec<&str> = uuid.split('-').collect();
        assert_eq!(parts.iter().map(|part| part.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(parts[2].starts_with('4') && ['8', '9', 'a', 'b'].contains(&parts[3].chars().next().unwrap()), "{uuid}");
        assert_ne!(uuid, uuid4());
    }

    #[test]
    fn report() {
        let received = Arc::new(Mutex::new(Vec::new()));
        let collector = received.clone();
        let url = serve(move |request| {
            collector.lock().unwrap().push((request.request_line.clone(), request.body.clone()));
            ("200 OK", r#"{"ok": true}"#.to_string())
        });

        let reporter = TelemetryReporter::new(None);
        reporter.set_launched_from_source(true);
        reporter.report_to(&format!("{url}/report"));

        let received = received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].0, "POST /report HTTP/1.1");
        let data: Value = serde_json::from_str(&received[0].1).unwrap();
        let keys = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&data), ["schema_version", "reporter", "uuid", "platform", "data"]);
        assert_eq!(
            keys(&data["platform"]),
            [
                "mcdr_version",
                "mcdr_version_pypi",
                "python_version",
                "python_implementation",
                "system_type",
                "system_release",
                "system_architecture"
            ]
        );
        assert_eq!(
            keys(&data["data"]),
            [
                "uptime",
                "container_environment",
                "python_package_isolation",
                "launched_from_source",
                "plugin_type_counts",
                "server_handler_name"
            ]
        );
        assert_eq!((&data["schema_version"], &data["reporter"]), (&json!(1), &json!("MCDReforged")));
        assert_eq!(data["platform"]["mcdr_version"], core::VERSION);
        assert_eq!(data["data"]["launched_from_source"], true);
        assert_eq!(data["data"]["plugin_type_counts"], json!({}));
        assert!(data["data"]["uptime"].as_f64().unwrap() >= 0.0);
        assert!(!data["platform"]["system_type"].as_str().unwrap().is_empty());
    }
}
