//! Port of `mcdreforged/plugin/installer/meta_holder.py`.

use std::fmt;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, TryLockError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use flate2::read::GzDecoder;
use indexmap::IndexMap;
use lzma_rust2::{XzOptions, XzReader, XzWriter};
use regex::Regex;
use serde_json::{json, Value};

use super::types::{MetaRegistry, PluginData, ReleaseData};
use crate::constants::core;
use crate::executor::background_thread_executor::{start_executor, BackgroundThreadExecutor, ExecutorThread};
use crate::fmt_args;
use crate::logging::MCDReforgedLogger;
use crate::plugin::meta::version::Version;
use crate::translation::translator::Translator;
use crate::utils::pyformat::repr_str;
use crate::utils::{os_utils, request_utils};

/// Why the catalogue meta cannot be got. `kind` is the name of the python exception that upstream has for it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetaError {
    pub kind: &'static str,
    pub message: String,
}

impl MetaError {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

impl fmt::Display for MetaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MetaError {}

impl From<std::io::Error> for MetaError {
    fn from(error: std::io::Error) -> Self {
        Self::new("OSError", error.to_string())
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |duration| duration.as_secs_f64())
}

/// `value[name]`
fn item<'a>(value: &'a Value, name: &str) -> Result<&'a Value, MetaError> {
    match value {
        Value::Object(map) => map.get(name).ok_or_else(|| MetaError::new("KeyError", repr_str(name))),
        _ => Err(MetaError::new("TypeError", format!("cannot get {} from what is not an object", repr_str(name)))),
    }
}

/// `value.get(name)`, where a null is nothing as well
fn optional<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value.get(name).filter(|value| !value.is_null())
}

fn text(value: &Value, name: &str) -> Result<String, MetaError> {
    let found = item(value, name)?;
    found
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| MetaError::new("TypeError", format!("{} is not a string: {found}", repr_str(name))))
}

fn integer(value: &Value, name: &str) -> Result<i64, MetaError> {
    let found = item(value, name)?;
    found.as_i64().ok_or_else(|| MetaError::new("TypeError", format!("{} is not an integer: {found}", repr_str(name))))
}

fn text_map(value: Option<&Value>) -> IndexMap<String, String> {
    let entries = value.and_then(Value::as_object).into_iter().flatten();
    entries.filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string()))).collect()
}

/// What `datetime.fromisoformat` reads, without the time zone
fn parse_iso_datetime(text: &str) -> Option<NaiveDateTime> {
    (["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"].iter())
        .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
        .or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|time| time.naive_local()))
        .or_else(|| NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0))
}

/// Fetches the meta of the plugin catalogue
pub struct CatalogueMetaRegistryHolder {
    meta_json_url: Mutex<String>,
    meta_fetch_timeout: Mutex<f64>,
}

impl CatalogueMetaRegistryHolder {
    /// 20MiB limit. In 2024-03-14, the uncompressed size is only 545KiB
    const MAX_SIZE: usize = 20 * (1 << 20);

    pub fn new(meta_json_url: Option<&str>, meta_fetch_timeout: Option<f64>) -> Self {
        let holder = Self { meta_json_url: Mutex::new(String::new()), meta_fetch_timeout: Mutex::new(0.0) };
        holder.set_meta_json_url(meta_json_url);
        holder.set_meta_fetch_timeout(meta_fetch_timeout);
        holder
    }

    pub fn set_meta_json_url(&self, meta_json_url: Option<&str>) {
        *self.meta_json_url.lock().unwrap() = meta_json_url.unwrap_or(core::PLUGIN_CATALOGUE_META_URL).to_string();
    }

    pub fn set_meta_fetch_timeout(&self, meta_fetch_timeout: Option<f64>) {
        *self.meta_fetch_timeout.lock().unwrap() = meta_fetch_timeout.unwrap_or(10.0);
    }

    pub fn fetch_and_get_registry(&self) -> Result<MetaRegistry, MetaError> {
        Self::load_meta_json(&self.fetch_meta_json()?)
    }

    pub(crate) fn fetch_meta_json(&self) -> Result<Value, MetaError> {
        let url = self.meta_json_url.lock().unwrap().clone();
        let timeout = *self.meta_fetch_timeout.lock().unwrap();
        let request_error = |error: request_utils::RequestError| MetaError::new("RequestException", error.0);
        let (response, buf) =
            request_utils::get_buf(&url, "MetaFetcher", Some(timeout), Some(Self::MAX_SIZE)).map_err(request_error)?;
        response.raise_for_status().map_err(|error| MetaError::new("HTTPError", error.0))?;

        let limit = Self::MAX_SIZE as u64 + 1;
        let mut content = Vec::new();
        if url.ends_with(".gz") {
            GzDecoder::new(buf.as_slice()).take(limit).read_to_end(&mut content)?;
        } else if url.ends_with(".xz") {
            let decoded = XzReader::new(buf.as_slice(), false).take(limit).read_to_end(&mut content);
            decoded.map_err(|error| MetaError::new("LZMAError", error.to_string()))?;
        } else {
            content = buf;
        }
        if content.len() > Self::MAX_SIZE {
            return Err(MetaError::new("ValueError", format!("content too large {} {}", content.len(), Self::MAX_SIZE)));
        }
        serde_json::from_slice(&content).map_err(|error| MetaError::new("ValueError", error.to_string()))
    }

    pub(crate) fn load_meta_json(meta_json: &Value) -> Result<MetaRegistry, MetaError> {
        static REPOSITORY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\Ahttps://github\.com/([^/]+)/([^/]+)/?\z").unwrap());

        let mut plugins: IndexMap<String, PluginData> = IndexMap::new();
        for (plugin_id, aop) in meta_json.get("plugins").and_then(Value::as_object).into_iter().flatten() {
            let Some(release_summary) = optional(aop, "release").filter(|_| optional(aop, "meta").is_some()) else {
                continue;
            };
            let releases = item(release_summary, "releases")?.as_array().map(Vec::as_slice).unwrap_or_default();
            let (meta, latest_version) = match optional(release_summary, "latest_version_index").and_then(Value::as_i64) {
                Some(index) => {
                    // python counts from the end with an index that is negative
                    let index = if index < 0 { index + releases.len() as i64 } else { index };
                    let latest = usize::try_from(index).ok().and_then(|index| releases.get(index));
                    let meta = item(latest.ok_or_else(|| MetaError::new("IndexError", "list index out of range"))?, "meta")?;
                    (meta, Some(text(meta, "version")?))
                }
                None => (item(aop, "meta")?, None),
            };

            let repos_url = item(aop, "plugin")?.get("repository").and_then(Value::as_str).unwrap_or_default();
            let Some(repos_match) = REPOSITORY.captures(repos_url) else {
                continue;
            };

            let mut plugin_data = PluginData {
                id: plugin_id.clone(),
                name: optional(meta, "name").and_then(Value::as_str).map(str::to_string),
                repos_url: repos_url.to_string(),
                repos_owner: repos_match[1].to_string(),
                repos_name: repos_match[2].to_string(),
                latest_version,
                description: text_map(meta.get("description")),
                releases: IndexMap::new(),
            };
            for release in releases {
                let meta = item(release, "meta")?;
                let asset = item(release, "asset")?;
                let created_at = text(release, "created_at")?;
                let created_at = created_at.trim_end_matches('Z');
                let requirements = meta.get("requirements").and_then(Value::as_array).into_iter().flatten();
                let release_data = ReleaseData {
                    version: text(meta, "version")?,
                    tag_name: text(release, "tag_name")?,
                    url: text(release, "url")?,
                    created_at: parse_iso_datetime(created_at).ok_or_else(|| {
                        MetaError::new("ValueError", format!("Invalid isoformat string: {}", repr_str(created_at)))
                    })?,
                    dependencies: text_map(meta.get("dependencies")),
                    requirements: requirements.filter_map(|requirement| requirement.as_str().map(str::to_string)).collect(),
                    asset_id: integer(asset, "id")?,
                    file_name: text(asset, "name")?,
                    file_size: u64::try_from(integer(asset, "size")?).unwrap_or(0),
                    file_url: text(asset, "browser_download_url")?,
                    file_sha256: text(asset, "hash_sha256")?,
                    is_local: false,
                };
                // verify it
                Version::new(&release_data.version).map_err(|error| MetaError::new("VersionParsingError", error.to_string()))?;

                plugin_data.releases.insert(release_data.version.clone(), release_data);
            }
            plugins.insert(plugin_id.clone(), plugin_data);
        }
        Ok(MetaRegistry::new(plugins))
    }
}

pub type FetchDoneCallback<'a> = dyn Fn(Option<&MetaError>) + 'a;

/// What gets told about a fetch of [`PersistCatalogueMetaRegistryHolder::get_registry_blocked`]
#[derive(Default, Clone, Copy)]
pub struct FetchCallbacks<'a> {
    /// At the start. The argument is false if nothing is fetched, as what is there is new enough
    pub start: Option<&'a dyn Fn(bool)>,
    /// At the end, with the error if it failed
    pub done: Option<&'a FetchDoneCallback<'a>>,
    /// When it has to wait for another fetch that is going on
    pub blocked: Option<&'a dyn Fn()>,
}

/// Keeps the meta of the plugin catalogue: in memory, in a cache file, and up to date with a background thread
pub struct PersistCatalogueMetaRegistryHolder {
    holder: CatalogueMetaRegistryHolder,
    tr: Translator,
    cache_path: PathBuf,
    meta: Mutex<Arc<MetaRegistry>>,
    meta_cache_ttl: Mutex<f64>,
    last_meta_fetch_time: Mutex<f64>,
    background_fetch_flag: AtomicBool,
    fetch_lock: Mutex<()>,
    background_fetcher: ExecutorThread,
}

impl std::ops::Deref for PersistCatalogueMetaRegistryHolder {
    type Target = CatalogueMetaRegistryHolder;

    fn deref(&self) -> &CatalogueMetaRegistryHolder {
        &self.holder
    }
}

impl PersistCatalogueMetaRegistryHolder {
    pub fn new(
        cache_path: impl Into<PathBuf>,
        meta_json_url: Option<&str>,
        meta_fetch_timeout: f64,
        meta_cache_ttl: f64,
    ) -> Arc<Self> {
        Arc::new(Self {
            holder: CatalogueMetaRegistryHolder::new(meta_json_url, Some(meta_fetch_timeout)),
            tr: Translator::internal("plugin_catalogue_meta_registry"),
            cache_path: cache_path.into(),
            meta: Mutex::new(Arc::new(MetaRegistry::default())),
            meta_cache_ttl: Mutex::new(meta_cache_ttl),
            last_meta_fetch_time: Mutex::new(0.0),
            background_fetch_flag: AtomicBool::new(false),
            fetch_lock: Mutex::new(()),
            background_fetcher: ExecutorThread::new("CatalogueMetaFetcher"),
        })
    }

    fn logger(&self) -> MCDReforgedLogger {
        MCDReforgedLogger::get()
    }

    pub fn set_meta_cache_ttl(&self, meta_cache_ttl: f64) {
        *self.meta_cache_ttl.lock().unwrap() = meta_cache_ttl;
    }

    /// What is there right now. The background thread fetches a new one if it is too old
    pub fn get_registry_fast(&self) -> Arc<MetaRegistry> {
        self.background_fetch_flag.store(true, Ordering::Relaxed);
        self.meta.lock().unwrap().clone()
    }

    /// Fetch a new one if what is there is too old, or if `ignore_ttl` is set, and return what is there then
    pub fn get_registry_blocked(&self, ignore_ttl: bool, callbacks: FetchCallbacks) -> Arc<MetaRegistry> {
        let guard = match self.fetch_lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                if let Some(blocked) = callbacks.blocked {
                    blocked();
                }
                self.fetch_lock.lock().unwrap_or_else(PoisonError::into_inner)
            }
        };
        self.do_fetch(ignore_ttl, callbacks, true);
        drop(guard);
        self.meta.lock().unwrap().clone()
    }

    fn load_cached_file(&self) {
        if !self.cache_path.is_file() {
            return;
        }
        let load = || -> Result<(MetaRegistry, f64), MetaError> {
            let mut content = String::new();
            XzReader::new(BufReader::new(File::open(&self.cache_path)?), true).read_to_string(&mut content)?;
            let data: Value = serde_json::from_str(&content).map_err(|error| MetaError::new("ValueError", error.to_string()))?;
            let meta = CatalogueMetaRegistryHolder::load_meta_json(item(&data, "meta")?)?;
            Ok((meta, data.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0)))
        };
        let (meta, timestamp) = match load() {
            Ok(loaded) => loaded,
            Err(error) => {
                let message =
                    self.tr.tr("load_cached_failed", fmt_args![self.cache_path.display().to_string(), error.to_string()]);
                self.logger().exception(message, &error);
                return;
            }
        };
        *self.meta.lock().unwrap() = Arc::new(meta);
        *self.last_meta_fetch_time.lock().unwrap() = timestamp;

        let time = os_utils::format_time("%Y-%m-%d %H:%M:%S", timestamp).unwrap_or_else(|| "N/A".to_string());
        self.logger().info(self.tr.tr("load_cached_success", fmt_args![time]));
    }

    fn save(&self, meta_json: &Value, timestamp: f64) -> Result<(), MetaError> {
        if let Some(parent) = self.cache_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut writer = XzWriter::new(BufWriter::new(File::create(&self.cache_path)?), XzOptions::with_preset(6))?;
        let data = json!({"timestamp": timestamp, "meta": meta_json});
        serde_json::to_writer(&mut writer, &data).map_err(|error| MetaError::new("OSError", error.to_string()))?;
        writer.finish()?.flush()?;
        Ok(())
    }

    /// Load the cache file, and start the background thread
    pub fn init(self: &Arc<Self>) {
        self.load_cached_file();
        if let Err(error) = start_executor(self) {
            self.logger().exception("Failed to start the catalogue meta fetcher", error);
        }
    }

    pub fn terminate(&self) {
        self.stop();
    }

    fn background_fetch(&self) {
        let _guard = self.fetch_lock.lock().unwrap_or_else(PoisonError::into_inner);
        // if the ttl is set to a very small number, don't keep fetching without stopping
        let adjusted_ttl = self.meta_cache_ttl.lock().unwrap().max(10.0);
        // flag set, and existing meta cache is expired
        let is_expired = now() - *self.last_meta_fetch_time.lock().unwrap() > adjusted_ttl;
        if self.background_fetch_flag.load(Ordering::Relaxed) && is_expired {
            self.background_fetch_flag.store(false, Ordering::Relaxed);
            self.do_fetch(false, FetchCallbacks::default(), false);
        }
    }

    /// The fetch lock should be acquired before calling this
    fn do_fetch(&self, ignore_ttl: bool, callbacks: FetchCallbacks, show_error_stacktrace: bool) {
        let start_callback = |is_fetching: bool| {
            if let Some(start) = callbacks.start {
                start(is_fetching);
            }
        };
        let done_callback = |error: Option<&MetaError>| {
            if let Some(done) = callbacks.done {
                done(error);
            }
        };

        let start_time = now();
        if !ignore_ttl && start_time - *self.last_meta_fetch_time.lock().unwrap() <= *self.meta_cache_ttl.lock().unwrap() {
            start_callback(false);
            done_callback(None);
            return;
        }
        start_callback(true);

        let fetched =
            self.holder.fetch_meta_json().and_then(|json| Ok((CatalogueMetaRegistryHolder::load_meta_json(&json)?, json)));
        match fetched {
            Err(error) => {
                if show_error_stacktrace {
                    self.logger().exception(format!("Catalogue meta registry fetch failed: {error}"), &error);
                } else {
                    self.logger().error(format!("Catalogue meta registry fetch failed: (<class '{}'>) {error}", error.kind));
                }
                done_callback(Some(&error));
            }
            Ok((meta, meta_json)) => {
                *self.last_meta_fetch_time.lock().unwrap() = start_time;
                *self.meta.lock().unwrap() = Arc::new(meta);
                match self.save(&meta_json, start_time) {
                    Err(error) => {
                        self.logger().exception(format!("Catalogue meta registry save failed: {error}"), &error);
                        done_callback(Some(&error));
                    }
                    Ok(()) => self.logger().debug(format!("Catalogue meta registry updated, cost {:.2}s", now() - start_time)),
                }
                // upstream tells that it is done as well after it told that the save failed
                done_callback(None);
            }
        }
    }
}

impl BackgroundThreadExecutor for PersistCatalogueMetaRegistryHolder {
    fn executor_thread(&self) -> &ExecutorThread {
        &self.background_fetcher
    }

    fn tick(&self) {
        self.background_fetch();
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::sync::atomic::AtomicUsize;

    use flate2::write::GzEncoder;
    use flate2::Compression;

    use super::*;
    use crate::utils::request_utils::tests::serve;

    /// The version, the dependencies and the file content of a release
    pub(crate) type TestRelease<'a> = (&'a str, Value, &'a [u8]);

    /// The meta of a catalogue with the plugins `(id, repository, [(version, dependencies, file content)])`.
    /// The first release is the latest one
    pub(crate) fn catalogue_json(base_url: &str, plugins: &[(&str, &str, &[TestRelease])]) -> Value {
        let mut entries = serde_json::Map::new();
        for (plugin_id, repository, releases) in plugins {
            let releases: Vec<Value> = (releases.iter())
                .map(|(version, dependencies, content)| {
                    let file_name = format!("{plugin_id}-v{version}.mcdr");
                    json!({
                        "url": format!("{repository}/releases/tag/v{version}"),
                        "name": format!("v{version}"),
                        "tag_name": format!("v{version}"),
                        "created_at": "2024-03-14T15:09:26Z",
                        "asset": {
                            "id": 1234,
                            "name": file_name,
                            "size": content.len(),
                            "download_count": 5,
                            "created_at": "2024-03-14T15:09:26Z",
                            "browser_download_url": format!("{base_url}/download/{file_name}"),
                            "hash_md5": "",
                            "hash_sha256": crate::plugin::installer::downloader::sha256_hex(content),
                        },
                        "meta": {
                            "schema_version": 4,
                            "id": plugin_id,
                            "name": plugin_id.to_uppercase(),
                            "version": version,
                            "description": {"en_us": format!("The {plugin_id} plugin"), "zh_cn": format!("{plugin_id} 插件")},
                            "dependencies": dependencies,
                            "requirements": ["mcdreforged>=2.0.0", "some_package>=1.0"],
                        },
                    })
                })
                .collect();
            // a plugin without a release has the meta of its repository
            let repository_meta = json!({"id": plugin_id, "name": plugin_id.to_uppercase(), "version": "0.1.0", "description": {"en_us": "Nothing yet"}});
            let meta = releases.first().map_or(repository_meta, |release| release["meta"].clone());
            let latest_version_index = if releases.is_empty() { Value::Null } else { json!(0) };
            entries.insert(
                plugin_id.to_string(),
                json!({
                    "meta": meta,
                    "plugin": {"id": plugin_id, "authors": ["someone"], "repository": repository, "branch": "master"},
                    "release": {"schema_version": 8, "id": plugin_id, "latest_version_index": latest_version_index, "releases": releases},
                    "repository": {"stargazers_count": 3},
                }),
            );
        }
        json!({"timestamp": 1710428966, "authors": {"amount": 1, "authors": {}}, "plugins": entries})
    }

    fn sample(base_url: &str) -> Value {
        let mut meta_json = catalogue_json(
            base_url,
            &[
                (
                    "alpha",
                    "https://github.com/owner/alpha",
                    &[("1.1.0", json!({"beta": ">=1.0.0"}), b"new"), ("1.0.0", json!({}), b"old")],
                ),
                ("beta", "https://github.com/owner/BetaRepo/", &[("2.0.0-beta.1", json!({}), b"beta")]),
                ("gamma", "https://gitlab.com/owner/gamma", &[("1.0.0", json!({}), b"")]),
                ("delta", "https://github.com/owner/delta", &[]),
            ],
        );
        // a plugin without the information of its releases
        meta_json["plugins"]["epsilon"] =
            json!({"meta": null, "plugin": {"repository": "https://github.com/owner/epsilon"}, "release": null});
        meta_json
    }

    #[test]
    fn loading() {
        let registry = CatalogueMetaRegistryHolder::load_meta_json(&sample("http://localhost")).unwrap();
        // gamma is not on github, and epsilon has no meta
        assert_eq!(registry.plugins.keys().collect::<Vec<_>>(), ["alpha", "beta", "delta"]);

        let alpha = registry.get("alpha").unwrap();
        assert_eq!((alpha.name.as_deref(), alpha.latest_version.as_deref()), (Some("ALPHA"), Some("1.1.0")));
        assert_eq!((alpha.repos_url.as_str(), alpha.repos_pair().as_str()), ("https://github.com/owner/alpha", "owner/alpha"));
        assert_eq!(
            (alpha.description_for("zh_cn"), alpha.description_for("fr_fr")),
            (Some("alpha 插件"), Some("The alpha plugin"))
        );
        assert_eq!(alpha.releases.keys().collect::<Vec<_>>(), ["1.1.0", "1.0.0"]);
        let release = &alpha.releases["1.1.0"];
        assert_eq!((release.tag_name.as_str(), release.asset_id, release.file_size), ("v1.1.0", 1234, 3));
        assert_eq!(release.url, "https://github.com/owner/alpha/releases/tag/v1.1.0");
        assert_eq!(release.file_name, "alpha-v1.1.0.mcdr");
        assert_eq!(release.file_url, "http://localhost/download/alpha-v1.1.0.mcdr");
        assert_eq!(release.file_sha256, "11507a0e2f5e69d5dfa40a62a1bd7b6ee57e6bcd85c67c9b8431b36fff21c437");
        assert_eq!(release.created_at.to_string(), "2024-03-14 15:09:26");
        assert_eq!(release.dependencies, IndexMap::from([("beta".to_string(), ">=1.0.0".to_string())]));
        assert_eq!(release.requirements, ["mcdreforged>=2.0.0", "some_package>=1.0"]);
        assert!(!release.is_local);

        assert_eq!(registry.get("beta").unwrap().repos_pair(), "owner/BetaRepo");
        let delta = registry.get("delta").unwrap();
        assert_eq!((delta.latest_version.as_deref(), delta.name.as_deref(), delta.releases.len()), (None, Some("DELTA"), 0));
        assert_eq!(delta.description_for("zh_cn"), Some("Nothing yet"));

        assert!(CatalogueMetaRegistryHolder::load_meta_json(&json!({})).unwrap().is_empty());
        // what is wrong in the meta
        let broken = |edit: &dyn Fn(&mut Value)| {
            let mut meta_json = sample("http://localhost");
            edit(&mut meta_json["plugins"]["alpha"]["release"]);
            let error = CatalogueMetaRegistryHolder::load_meta_json(&meta_json).unwrap_err();
            format!("{}: {error}", error.kind)
        };
        assert_eq!(broken(&|release| release["latest_version_index"] = json!(5)), "IndexError: list index out of range");
        assert_eq!(
            broken(&|release| {
                release["releases"][1].as_object_mut().unwrap().remove("asset");
            }),
            "KeyError: 'asset'"
        );
        assert_eq!(
            broken(&|release| release["releases"][1]["created_at"] = json!("yesterday")),
            "ValueError: Invalid isoformat string: 'yesterday'"
        );
        assert!(broken(&|release| release["releases"][1]["meta"]["version"] = json!("what")).starts_with("VersionParsingError: "));

        let time = |text: &str| parse_iso_datetime(text).map(|time| time.to_string());
        assert_eq!(time("2024-03-14T15:09:26.5").as_deref(), Some("2024-03-14 15:09:26.500"));
        assert_eq!(time("2024-03-14 15:09").as_deref(), Some("2024-03-14 15:09:00"));
        assert_eq!(time("2024-03-14T15:09:26+08:00").as_deref(), Some("2024-03-14 15:09:26"));
        assert_eq!(time("2024-03-14").as_deref(), Some("2024-03-14 00:00:00"));
    }

    fn xz(content: &[u8]) -> Vec<u8> {
        let mut writer = XzWriter::new(Vec::new(), XzOptions::with_preset(6)).unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap()
    }

    fn gz(content: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn fetching() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let counter = request_count.clone();
        let url = serve(move |request| {
            counter.fetch_add(1, Ordering::Relaxed);
            let content = sample("http://localhost").to_string().into_bytes();
            match request.request_line.split(' ').nth(1).unwrap() {
                "/meta.json" => ("200 OK", content),
                "/meta.json.gz" => ("200 OK", gz(&content)),
                "/meta.json.xz" => ("200 OK", xz(&content)),
                "/bad.json.xz" => ("200 OK", content),
                "/bad.json" => ("200 OK", b"{".to_vec()),
                _ => ("404 Not Found", Vec::new()),
            }
        });

        for name in ["meta.json", "meta.json.gz", "meta.json.xz"] {
            let holder = CatalogueMetaRegistryHolder::new(Some(&format!("{url}/{name}")), None);
            assert_eq!(holder.fetch_and_get_registry().unwrap().len(), 3, "{name}");
        }
        let holder = CatalogueMetaRegistryHolder::new(Some(&format!("{url}/nothing.json")), Some(5.0));
        let error = holder.fetch_and_get_registry().unwrap_err();
        assert_eq!(
            (error.kind, error.message),
            ("HTTPError", format!("404 Client Error: Not Found for url: {url}/nothing.json"))
        );
        holder.set_meta_json_url(Some(&format!("{url}/bad.json.xz")));
        assert_eq!(holder.fetch_and_get_registry().unwrap_err().kind, "LZMAError");
        holder.set_meta_json_url(Some(&format!("{url}/bad.json")));
        assert_eq!(holder.fetch_and_get_registry().unwrap_err().kind, "ValueError");
        holder.set_meta_json_url(Some("http://127.0.0.1:1/closed.json"));
        assert_eq!(holder.fetch_and_get_registry().unwrap_err().kind, "RequestException");
        holder.set_meta_json_url(None);
        assert_eq!(*holder.meta_json_url.lock().unwrap(), core::PLUGIN_CATALOGUE_META_URL);

        // the one that keeps it
        let dir = std::env::temp_dir().join(format!("mcdr_meta_holder_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache_path = dir.join("sub").join("catalogue_meta_cache.json.xz");
        let holder = PersistCatalogueMetaRegistryHolder::new(&cache_path, Some(&format!("{url}/meta.json.xz")), 10.0, 3600.0);
        assert!(holder.get_registry_fast().is_empty());

        let events: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let start = |is_fetching: bool| events.borrow_mut().push(format!("start {is_fetching}"));
        let done = |error: Option<&MetaError>| events.borrow_mut().push(format!("done {:?}", error.map(|error| error.kind)));
        let blocked = || events.borrow_mut().push("blocked".to_string());
        let callbacks = FetchCallbacks { start: Some(&start), done: Some(&done), blocked: Some(&blocked) };

        request_count.store(0, Ordering::Relaxed);
        assert_eq!(holder.get_registry_blocked(false, callbacks).len(), 3);
        // it is new enough then, until the ttl is ignored
        assert_eq!(holder.get_registry_blocked(false, callbacks).len(), 3);
        assert_eq!(request_count.load(Ordering::Relaxed), 1);
        assert_eq!(holder.get_registry_blocked(true, FetchCallbacks::default()).len(), 3);
        assert_eq!(request_count.load(Ordering::Relaxed), 2);
        assert_eq!(*events.borrow(), ["start true", "done None", "start false", "done None"]);
        events.borrow_mut().clear();

        // what is there stays if the fetch fails
        holder.set_meta_json_url(Some(&format!("{url}/nothing.json")));
        assert_eq!(holder.get_registry_blocked(true, callbacks).len(), 3);
        assert_eq!(*events.borrow(), ["start true", "done Some(\"HTTPError\")"]);

        // the cache file gets loaded by the next one, which does not fetch as it is new enough
        assert!(cache_path.is_file());
        let other = PersistCatalogueMetaRegistryHolder::new(&cache_path, Some(&format!("{url}/nothing.json")), 10.0, 3600.0);
        other.init();
        assert!(other.is_thread_alive());
        assert_eq!(*other.get_registry_fast(), *holder.get_registry_fast());
        assert!(now() - *other.last_meta_fetch_time.lock().unwrap() < 60.0);
        assert_eq!(other.get_registry_blocked(false, FetchCallbacks::default()).len(), 3);
        other.terminate();
        assert!(other.join(Some(Duration::from_secs(10))));

        // a broken cache file is not loaded
        fs::write(&cache_path, b"what").unwrap();
        let other = PersistCatalogueMetaRegistryHolder::new(&cache_path, None, 10.0, 3600.0);
        other.load_cached_file();
        assert!(other.get_registry_fast().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
