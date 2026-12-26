//! MCDR update things. Port of `mcdreforged/executor/update_helper.py`.

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::background_thread_executor::{BackgroundThreadExecutor, ExecutorThread};
use crate::constants::core;
use crate::fmt_args;
use crate::logging::MCDReforgedLogger;
use crate::mcdr_server::ServerHandle;
use crate::minecraft::rtext::{MessageText, RClickEvent, RColor, RStyle, RText, RTextBuilder};
use crate::plugin::meta::version::Version;
use crate::translation::translator::Translator;
use crate::utils::pyformat::repr_str;
use crate::utils::request_utils;

const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60 * 24);
const UPDATE_LOG_LINE_LIMIT: usize = 8;

pub type ReplyFunc = Arc<dyn Fn(MessageText) + Send + Sync>;

pub struct UpdateHelper {
    this: Weak<Self>,
    thread: ExecutorThread,
    mcdr_server: ServerHandle,
    api_fetcher: GithubApiFetcher,
    update_lock: Mutex<()>,
    last_query_time: Mutex<Option<Instant>>,
    tr: Translator,
}

impl UpdateHelper {
    pub fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: this.clone(),
            thread: ExecutorThread::new("UpdateHelper"),
            mcdr_server,
            api_fetcher: GithubApiFetcher::new(core::GITHUB_API_LATEST_URLS.iter().map(|url| url.to_string()).collect()),
            update_lock: Mutex::new(()),
            last_query_time: Mutex::new(None),
            tr: Translator::internal("update_helper"),
        })
    }

    /// Check if there is a newer version of MCDR, on another thread
    ///
    /// * `condition_check`: tested on that thread, the check is skipped if it returns false
    /// * `reply_func`: receives what is found
    pub fn check_update(&self, condition_check: impl FnOnce() -> bool + Send + 'static, reply_func: ReplyFunc) {
        *self.last_query_time.lock().unwrap() = Some(Instant::now());
        let Some(this) = self.this.upgrade() else {
            return;
        };
        let spawned =
            crate::utils::thread_utils::start_thread("CheckUpdate", move || this.do_check_update(condition_check, &reply_func));
        if let Err(e) = spawned {
            MCDReforgedLogger::get().exception("Failed to start the thread to check update", e);
        }
    }

    fn do_check_update(&self, condition_check: impl FnOnce() -> bool, reply_func: &ReplyFunc) {
        if !condition_check() {
            return;
        }
        let Ok(_lock) = self.update_lock.try_lock() else {
            reply_func(self.tr.tr("check_update.already_checking", fmt_args![]));
            return;
        };
        let python_version =
            self.mcdr_server.upgrade().and_then(|server| server.plugin_runtime()).map(|runtime| runtime.python_version());
        report_update(&self.tr, self.api_fetcher.fetch(), python_version.as_deref(), reply_func);
    }
}

impl BackgroundThreadExecutor for UpdateHelper {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.thread
    }

    fn tick(&self) {
        // the first check is done as soon as MCDR starts
        let is_time_to_check = self.last_query_time.lock().unwrap().is_none_or(|time| time.elapsed() >= CHECK_INTERVAL);
        if is_time_to_check {
            let mcdr_server = self.mcdr_server.clone();
            let logger = MCDReforgedLogger::get();
            self.check_update(
                move || mcdr_server.upgrade().is_some_and(|server| server.config().check_update),
                Arc::new(move |message| logger.info(message)),
            );
        }
        self.thread.wait_for_stop(Duration::from_secs(1));
    }
}

/// Tell what the latest release is to the user, compared with the running MCDR
fn report_update(tr: &Translator, fetched: Result<Value, String>, python_version: Option<&str>, reply_func: &ReplyFunc) {
    let check_fail = |error: &str| reply_func(tr.tr("check_update.check_fail", fmt_args![error]));
    let response = match fetched {
        Ok(response) => response,
        Err(e) => return check_fail(&e),
    };
    let string_of = |key: &str| response.get(key).and_then(Value::as_str);
    let (latest_version, update_log) = match (string_of("tag_name"), string_of("body")) {
        (Some(latest_version), Some(update_log)) => (latest_version, update_log),
        (latest_version, _) => {
            check_fail(&format!("KeyError({})", repr_str(if latest_version.is_none() { "tag_name" } else { "body" })));
            // the api might tell why there is no release in its answer, e.g. when the rate limit is exceeded
            if let Some(err_message) = string_of("message") {
                reply_func(err_message.into());
                if let Some(err_doc_url) = string_of("documentation_url") {
                    let link = RText::new(err_doc_url).color(RColor::Blue).style(RStyle::Underlined);
                    reply_func(link.h(err_doc_url).c(RClickEvent::open_url(err_doc_url)).into());
                }
            }
            return;
        }
    };

    let versions = Version::parse(core::VERSION, false)
        .and_then(|current| Ok((current, Version::parse(latest_version.trim_start_matches(['v', 'V']), false)?)));
    let (version_current, version_fetched) = match versions {
        Ok(versions) => versions,
        Err(e) => {
            let message =
                format!("Fail to compare between versions {} and {}", repr_str(core::VERSION), repr_str(latest_version));
            return MCDReforgedLogger::get().exception(message, e);
        }
    };
    if version_current == version_fetched {
        reply_func(tr.tr("check_update.is_already_latest", fmt_args![]));
    } else if version_current > version_fetched {
        reply_func(tr.tr("check_update.newer_than_latest", fmt_args![core::VERSION, latest_version]));
    } else {
        reply_func(tr.tr("check_update.new_version_detected", fmt_args![latest_version]));
        let lines: Vec<&str> = update_log.lines().collect();
        for line in lines.iter().take(UPDATE_LOG_LINE_LIMIT) {
            reply_func(format!("    {line}").into());
        }
        if lines.len() > UPDATE_LOG_LINE_LIMIT {
            reply_func(tr.tr("check_update.n_more_lines", fmt_args![(lines.len() - UPDATE_LOG_LINE_LIMIT) as i64]));
        }

        if let Some(python_version) = python_version.filter(|version| version.starts_with("3.9.")) {
            reply_func(tr.tr("check_update.python_version_notes", fmt_args![core::NAME, "3.9", "2025-10-31", python_version]));
        }
    }
}

pub struct GithubApiFetcher {
    urls: Vec<String>,
}

impl GithubApiFetcher {
    pub fn new(urls: Vec<String>) -> Self {
        Self { urls }
    }

    /// The latest release, as the api describes it
    pub fn fetch(&self) -> Result<Value, String> {
        let urls = self.urls.iter().map(String::as_str);
        let (response, buf) =
            request_utils::get_buf_multi(urls, "UpdateHelper", Some(10.0), Some(32 * 1024)).map_err(|e| e.to_string())?;
        response.raise_for_status().map_err(|e| e.to_string())?;
        serde_json::from_slice(&buf).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::utils::request_utils::tests::serve;

    fn replies(fetched: Result<Value, String>, python_version: Option<&str>) -> Vec<String> {
        let replies = Arc::new(Mutex::new(Vec::new()));
        let collector = replies.clone();
        let reply_func: ReplyFunc = Arc::new(move |message| collector.lock().unwrap().push(message.to_plain_text()));
        report_update(&Translator::internal("update_helper"), fetched, python_version, &reply_func);
        let replies = replies.lock().unwrap().clone();
        replies
    }

    #[test]
    fn report() {
        let release = |tag: &str, body: &str| Ok(json!({"tag_name": tag, "body": body}));
        let key = |name: &str| format!("mcdreforged.update_helper.check_update.{name}");

        assert_eq!(replies(release(&format!("v{}", core::VERSION), "log"), None), [key("is_already_latest")]);
        assert_eq!(replies(release("v0.0.1", "log"), None), [key("newer_than_latest")]);

        let update_log = (1..=10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\r\n");
        let got = replies(release("V999.0.0", &update_log), Some("3.12.4"));
        assert_eq!(got.len(), 10);
        assert_eq!(
            (got[0].as_str(), got[1].as_str(), got[8].as_str(), got[9].as_str()),
            (key("new_version_detected").as_str(), "    line 1", "    line 8", key("n_more_lines").as_str())
        );
        let got = replies(release("999.0.0", "one line"), Some("3.9.18"));
        assert_eq!(got, [key("new_version_detected"), "    one line".to_string(), key("python_version_notes")]);

        assert_eq!(replies(Err("no network".to_string()), None), [key("check_fail")]);
        let api_error = json!({"message": "API rate limit exceeded", "documentation_url": "https://docs.github.com/rate-limit"});
        assert_eq!(
            replies(Ok(api_error), None),
            [key("check_fail").as_str(), "API rate limit exceeded", "https://docs.github.com/rate-limit"]
        );
        assert!(replies(release("not a version", "log"), None).is_empty());
    }

    #[test]
    fn fetch() {
        let url = serve(|request| match request.request_line.as_str() {
            "GET /latest HTTP/1.1" => ("200 OK", r#"{"tag_name": "v1.2.3", "body": "hi"}"#.to_string()),
            "GET /bad HTTP/1.1" => ("200 OK", "not a json".to_string()),
            _ => ("403 Forbidden", "{}".to_string()),
        });
        let fetch =
            |path: &str| GithubApiFetcher::new(vec!["http://127.0.0.1:1/closed".to_string(), format!("{url}{path}")]).fetch();
        assert_eq!(fetch("/latest"), Ok(json!({"tag_name": "v1.2.3", "body": "hi"})));
        assert_eq!(fetch("/limited"), Err(format!("403 Client Error: Forbidden for url: {url}/limited")));
        assert!(fetch("/bad").is_err());
    }
}
