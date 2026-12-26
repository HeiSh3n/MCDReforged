//! Port of `mcdreforged/plugin/installer/downloader.py`.

use std::fmt;
use std::fs::{self, File};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use unicode_width::UnicodeWidthStr;

use super::types::ReleaseData;
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::{MessageText, RColor, RText, RTextBase, RTextBuilder};
use crate::rtext_list;
use crate::utils::pyformat::{self, repr_str};
use crate::utils::replier::Replier;
use crate::utils::request_utils;

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The text, cut with a gray `...` if it is wider than `n` columns
pub fn width_limited(s: &str, n: usize) -> MessageText {
    let mut result = String::new();
    for ch in s.chars() {
        result.push(ch);
        if result.width() > n {
            result.pop();
            return MessageText::RText(RTextBase::from(RText::new(result)) + RText::new("...").color(RColor::Gray));
        }
    }
    MessageText::Str(result)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowProgressPolicy {
    Never,
    /// If it takes longer than a moment
    IfCostly,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    Aborted,
    Failed(String),
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aborted => Ok(()),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for DownloadError {}

/// The values that the url for the download can be made of, next to the ones of the release
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlOverrideArgs {
    pub repos_owner: Option<String>,
    pub repos_name: Option<String>,
}

/// Aborts the download of a [`ReleaseDownloader`], from any thread
#[derive(Debug, Clone)]
pub struct DownloadAbortHandle(Arc<AtomicBool>);

impl DownloadAbortHandle {
    pub fn abort(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Why an attempt failed. `kind` is the name of the python exception that upstream has for it
struct AttemptError {
    kind: &'static str,
    message: String,
}

enum AttemptFailure {
    Aborted,
    Error(AttemptError),
}

fn value_error(message: impl Into<String>) -> AttemptFailure {
    AttemptFailure::Error(AttemptError { kind: "ValueError", message: message.into() })
}

impl From<std::io::Error> for AttemptFailure {
    fn from(error: std::io::Error) -> Self {
        Self::Error(AttemptError { kind: "OSError", message: error.to_string() })
    }
}

/// Downloads the file of a release of a plugin, and verifies it
pub struct ReleaseDownloader<'a> {
    pub release: &'a ReleaseData,
    pub target_path: PathBuf,
    pub replier: &'a dyn Replier,
    /// Create the directory of the target path
    pub mkdir: bool,
    /// The format of the url to download from, instead of the url of the release.
    /// It can have `{url}`, `{tag}`, `{asset_name}`, `{asset_id}`, `{repos_owner}` and `{repos_name}`
    pub download_url_override: Option<String>,
    pub download_url_override_kwargs: UrlOverrideArgs,
    /// In seconds
    pub download_timeout: f64,
    pub logger: Option<MCDReforgedLogger>,
    download_abort_event: Arc<AtomicBool>,
}

impl<'a> ReleaseDownloader<'a> {
    const REPORT_INTERVAL: Duration = Duration::from_secs(5);
    pub const DEFAULT_RETRY_COUNT: usize = 2;

    pub fn new(release: &'a ReleaseData, target_path: impl Into<PathBuf>, replier: &'a dyn Replier) -> Self {
        Self {
            release,
            target_path: target_path.into(),
            replier,
            mkdir: true,
            download_url_override: None,
            download_url_override_kwargs: UrlOverrideArgs::default(),
            download_timeout: 15.0,
            logger: None,
            download_abort_event: Arc::new(AtomicBool::new(false)),
        }
    }

    fn log_debug(&self, message: impl FnOnce() -> String) {
        if let Some(logger) = &self.logger {
            logger.debug(message());
        }
    }

    fn check_abort(&self) -> Result<(), AttemptFailure> {
        if self.download_abort_event.load(Ordering::Relaxed) {
            Err(AttemptFailure::Aborted)
        } else {
            Ok(())
        }
    }

    fn download_url(&self, url: &str) -> Result<String, AttemptFailure> {
        let Some(download_url_override) = &self.download_url_override else {
            return Ok(url.to_string());
        };
        let mut kwargs: Vec<(String, String)> = vec![
            ("url".to_string(), url.to_string()),
            ("tag".to_string(), self.release.tag_name.clone()),
            ("asset_name".to_string(), self.release.file_name.clone()),
            ("asset_id".to_string(), self.release.asset_id.to_string()),
        ];
        // for repos_owner, repos_name
        let UrlOverrideArgs { repos_owner, repos_name } = &self.download_url_override_kwargs;
        kwargs.extend(repos_owner.iter().map(|value| ("repos_owner".to_string(), value.clone())));
        kwargs.extend(repos_name.iter().map(|value| ("repos_name".to_string(), value.clone())));

        let download_url = pyformat::format::<String>(download_url_override, &[], &kwargs)
            .map_err(|message| AttemptFailure::Error(AttemptError { kind: "KeyError", message }))?;
        self.log_debug(|| {
            let is_number = |key: &str| key == "asset_id";
            let items: Vec<String> = (kwargs.iter())
                .map(|(key, value)| {
                    format!("{}: {}", repr_str(key), if is_number(key) { value.clone() } else { repr_str(value) })
                })
                .collect();
            format!(
                "Applied download overwrite with kwargs {{{}}}: {} -> {}",
                items.join(", "),
                repr_str(url),
                repr_str(&download_url)
            )
        });
        Ok(download_url)
    }

    fn report(&self, downloaded: u64, length: u64) -> Result<(), AttemptFailure> {
        if length == 0 {
            // what upstream ends up with for a file that is empty
            return Err(AttemptFailure::Error(AttemptError {
                kind: "ZeroDivisionError",
                message: "float division by zero".to_string(),
            }));
        }
        let file_name = width_limited(&self.release.file_name, 50).into_rtext();
        let percent_str = format!("{:.1}%", 100.0 * downloaded as f64 / length as f64);
        let simple_msg_width = file_name.to_plain_text().width() + 1 + "100.0%".len();

        let terminal_width = if !self.replier.is_console() {
            40
        } else if std::io::stdout().is_terminal() {
            crossterm::terminal::size().map_or(0, |(columns, _)| columns as usize)
        } else {
            0
        };
        let bar_max_len =
            terminal_width as i64 - self.replier.padding_width() as i64 - "[] ".len() as i64 - simple_msg_width as i64;
        if bar_max_len >= 10 {
            let bar_len = (bar_max_len - bar_max_len % 10).min(100) as u64;
            let filled = (bar_len * downloaded / length) as usize;
            let bar = format!("{}{}", "=".repeat(filled), " ".repeat(bar_len as usize - filled));
            self.replier.reply(MessageText::RText(rtext_list![file_name, format!(" [{bar}] {percent_str}")]));
        } else {
            self.replier.reply(MessageText::RText(rtext_list![file_name, " ", percent_str]));
        }
        Ok(())
    }

    fn download_once(&self, url: &str, show_progress: ShowProgressPolicy) -> Result<(), AttemptFailure> {
        self.download_abort_event.store(false, Ordering::Relaxed);

        let download_url = self.download_url(url)?;
        let request_error = |kind: &'static str| {
            move |error: request_utils::RequestError| AttemptFailure::Error(AttemptError { kind, message: error.0 })
        };
        let (response, mut body) =
            request_utils::get_direct(&download_url, "ReleaseDownloader", Some(self.download_timeout), true)
                .map_err(request_error("RequestException"))?;
        response.raise_for_status().map_err(request_error("HTTPError"))?;

        let content_length = response.header("content-length").ok_or_else(|| value_error("content-length header is missing"))?;
        let length: u64 = (content_length.trim().parse())
            .map_err(|_| value_error(format!("content-length header {} is invalid", repr_str(content_length))))?;
        if length != self.release.file_size {
            return Err(value_error(format!("content-length mismatched, expected {length}, found {}", self.release.file_size)));
        }
        if length >= 100 * 1024 * 1024 {
            // 100MiB
            return Err(value_error(format!(
                "File too large ({:.1}MiB), please download manually",
                length as f64 / 1024.0 / 1024.0
            )));
        }
        self.log_debug(|| format!("Response content length: {length}"));

        self.check_abort()?;
        let mut has_any_report = false;
        let mut downloaded: u64 = 0;

        if show_progress == ShowProgressPolicy::Full {
            has_any_report = true;
            self.report(downloaded, length)?;
        }

        let mut transfer = || -> Result<(), AttemptFailure> {
            let mut file = File::create(&self.target_path)?;
            let mut hasher = Sha256::new();
            let mut last_report_time = Instant::now();
            let mut buf = [0u8; 4096];
            loop {
                let size = body.read(&mut buf).map_err(|error| {
                    AttemptFailure::Error(AttemptError { kind: "RequestException", message: error.to_string() })
                })?;
                if size == 0 {
                    break;
                }
                self.check_abort()?;

                downloaded += size as u64;
                if downloaded > length {
                    return Err(value_error(format!("read too much data, read {downloaded}, length {length}")));
                }
                hasher.update(&buf[..size]);
                file.write_all(&buf[..size])?;

                if last_report_time.elapsed() > Self::REPORT_INTERVAL || downloaded == length {
                    let is_costly = show_progress == ShowProgressPolicy::IfCostly && (has_any_report || downloaded < length);
                    if show_progress == ShowProgressPolicy::Full || is_costly {
                        has_any_report = true;
                        self.report(downloaded, length)?;
                    }
                    last_report_time = Instant::now();
                }
            }
            let hash = hex(&hasher.finalize());
            if hash != self.release.file_sha256 {
                let expected = &self.release.file_sha256;
                return Err(value_error(format!("SHA256 mismatched, expected {expected}, actual {hash}, length {length}")));
            }
            Ok(())
        };
        match transfer() {
            // like upstream: a download that is aborted while the file is written ends without an error, and without the file
            Err(AttemptFailure::Aborted) => {
                let _ = fs::remove_file(&self.target_path);
                Ok(())
            }
            result => result,
        }
    }

    /// Download the file to the target path. `retry_cnt` is the count of attempts
    pub fn download(&self, show_progress: ShowProgressPolicy, retry_cnt: usize) -> Result<(), DownloadError> {
        if let Some(parent) = self.target_path.parent().filter(|_| self.mkdir) {
            fs::create_dir_all(parent).map_err(|error| DownloadError::Failed(error.to_string()))?;
        }

        let mut errors: Vec<String> = Vec::new();
        let url = &self.release.file_url;
        for i in 0..retry_cnt {
            if self.check_abort().is_err() {
                return Err(DownloadError::Aborted);
            }
            self.log_debug(|| format!("Download attempt {} start", i + 1));
            match self.download_once(url, show_progress) {
                Ok(()) => return Ok(()),
                Err(AttemptFailure::Aborted) => return Err(DownloadError::Aborted),
                Err(AttemptFailure::Error(error)) => {
                    let what = format!("ownload attempt {} failed, url {}, error: {}", i + 1, repr_str(url), error.message);
                    self.replier.reply(MessageText::Str(format!("D{what}")));
                    if let Some(logger) = self.logger.as_ref().filter(|_| !self.replier.is_console()) {
                        logger.warning(format!("PIM d{what}"));
                    }
                    errors.push(format!("{}({})", error.kind, repr_str(&error.message)));
                }
            }
        }
        Err(DownloadError::Failed(format!("All download attempts failed: [{}]", errors.join(", "))))
    }

    pub fn abort(&self) {
        self.abort_handle().abort();
    }

    pub fn abort_handle(&self) -> DownloadAbortHandle {
        DownloadAbortHandle(self.download_abort_event.clone())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::plugin::installer::types::tests::plugin;
    use crate::utils::request_utils::tests::serve;

    /// Keeps what it is told, as plain texts
    #[derive(Default)]
    pub(crate) struct Recorder {
        pub lines: Mutex<Vec<String>>,
        pub is_console: bool,
        pub on_reply: Option<Box<dyn Fn()>>,
    }

    impl Recorder {
        pub(crate) fn take(&self) -> Vec<String> {
            std::mem::take(&mut self.lines.lock().unwrap())
        }
    }

    impl Replier for Recorder {
        fn is_console(&self) -> bool {
            self.is_console
        }

        fn reply(&self, message: MessageText) {
            self.lines.lock().unwrap().push(message.to_plain_text());
            if let Some(on_reply) = &self.on_reply {
                on_reply();
            }
        }
    }

    /// The release of a plugin with the file content, to download from the url
    pub(crate) fn release(url: &str, content: &[u8]) -> ReleaseData {
        let mut release = plugin("thing", &[("1.0.0", &[])]).releases.swap_remove("1.0.0").unwrap();
        release.file_url = url.to_string();
        release.file_size = content.len() as u64;
        release.file_sha256 = sha256_hex(content);
        release
    }

    #[test]
    fn texts() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(width_limited("short", 10), MessageText::Str("short".to_string()));
        assert_eq!(width_limited("a long name", 6).to_plain_text(), "a long...");
        // a wide char takes two columns
        assert_eq!(width_limited("中文名字", 5).to_plain_text(), "中文...");
        assert_eq!(width_limited("中文", 4), MessageText::Str("中文".to_string()));
    }

    #[test]
    fn downloading() {
        let content: Vec<u8> = (0..20000u32).map(|i| (i % 251) as u8).collect();
        let served = content.clone();
        let url = serve(move |request| match request.request_line.split(' ').nth(1).unwrap() {
            "/file.mcdr" | "/mirror/owner/repo/v1.0.0/thing-v1.0.0.mcdr/1" => ("200 OK", served.clone()),
            "/short.mcdr" => ("200 OK", served[..100].to_vec()),
            _ => ("404 Not Found", b"nothing".to_vec()),
        });
        let dir = std::env::temp_dir().join(format!("mcdr_downloader_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("sub").join("thing.tmp");
        let replier = Recorder::default();

        let good = release(&format!("{url}/file.mcdr"), &content);
        let downloader = ReleaseDownloader::new(&good, &target, &replier);
        downloader.download(ShowProgressPolicy::Never, 2).unwrap();
        assert_eq!(fs::read(&target).unwrap(), content);
        assert!(replier.take().is_empty());

        // the progress, for something that is not a console: 40 columns
        downloader.download(ShowProgressPolicy::Full, 2).unwrap();
        let lines = replier.take();
        assert_eq!(lines.first().unwrap(), "thing-v1.0.0.mcdr [          ] 0.0%");
        assert_eq!(lines.last().unwrap(), "thing-v1.0.0.mcdr [==========] 100.0%");
        // it is fast, so there is nothing to show
        downloader.download(ShowProgressPolicy::IfCostly, 2).unwrap();
        assert!(replier.take().is_empty());

        // what does not match the release
        let failing = |release: &ReleaseData| {
            let error = ReleaseDownloader::new(release, &target, &replier).download(ShowProgressPolicy::Never, 2).unwrap_err();
            let lines = replier.take();
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert!(
                lines[1].starts_with(&format!("Download attempt 2 failed, url '{}', error: ", release.file_url)),
                "{lines:?}"
            );
            error.to_string()
        };
        let mut bad = good.clone();
        bad.file_sha256 = "0".repeat(64);
        let error = failing(&bad);
        let mismatch =
            format!("ValueError('SHA256 mismatched, expected {}, actual {}, length 20000')", bad.file_sha256, good.file_sha256);
        assert_eq!(error, format!("All download attempts failed: [{mismatch}, {mismatch}]"));
        bad = good.clone();
        bad.file_size = 100;
        assert!(failing(&bad).contains("ValueError('content-length mismatched, expected 20000, found 100')"));
        bad = release(&format!("{url}/nothing.mcdr"), &content);
        assert!(failing(&bad).contains(&format!("HTTPError('404 Client Error: Not Found for url: {url}/nothing.mcdr')")));

        // another url to download from
        let _ = fs::remove_file(&target);
        let mut downloader = ReleaseDownloader::new(&bad, &target, &replier);
        downloader.download_url_override =
            Some(format!("{url}/mirror/{{repos_owner}}/{{repos_name}}/{{tag}}/{{asset_name}}/{{asset_id}}"));
        downloader.download_url_override_kwargs =
            UrlOverrideArgs { repos_owner: Some("owner".to_string()), repos_name: Some("repo".to_string()) };
        downloader.download(ShowProgressPolicy::Never, 1).unwrap();
        assert_eq!(fs::read(&target).unwrap(), content);
        downloader.download_url_override = Some("{url}/{what}".to_string());
        assert!(downloader.download(ShowProgressPolicy::Never, 1).unwrap_err().to_string().contains("KeyError("));
        replier.take();

        // aborted before it starts, and while it is going on: the file is not kept
        let downloader = ReleaseDownloader::new(&good, &target, &replier);
        downloader.abort();
        assert_eq!(downloader.download(ShowProgressPolicy::Never, 2), Err(DownloadError::Aborted));
        let aborting = Recorder::default();
        let mut downloader = ReleaseDownloader::new(&good, &target, &aborting);
        let handle = downloader.abort_handle();
        downloader.replier = &replier;
        let aborting = Recorder { on_reply: Some(Box::new(move || handle.abort())), ..Default::default() };
        downloader.replier = &aborting;
        assert_eq!(downloader.download(ShowProgressPolicy::Full, 2), Ok(()));
        assert!(!target.exists());
        assert_eq!(aborting.take().len(), 1);

        // without the directory
        let mut downloader = ReleaseDownloader::new(&good, dir.join("missing").join("thing.tmp"), &replier);
        downloader.mkdir = false;
        assert!(downloader
            .download(ShowProgressPolicy::Never, 1)
            .unwrap_err()
            .to_string()
            .starts_with("All download attempts failed: [OSError("));
        let _ = fs::remove_dir_all(&dir);
    }
}
