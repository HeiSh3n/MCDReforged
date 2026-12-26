//! Port of `mcdreforged/constants/`.

pub mod core {
    pub const NAME_SHORT: &str = "MCDR";
    pub const NAME: &str = "MCDReforged";
    pub const PACKAGE_NAME: &str = "mcdreforged";
    pub const CLI_COMMAND: &str = PACKAGE_NAME;

    /// semver (1.2.3-alpha.4)
    pub const VERSION: &str = env!("CARGO_PKG_VERSION");
    /// pythonic (1.2.3a4). ponytail: the same as the semver one, which holds for the releases; convert it when a pre-release is to be versioned
    pub const VERSION_PYPI: &str = VERSION;

    pub const GITHUB_URL: &str = "https://github.com/MCDReforged/MCDReforged";
    pub const GITHUB_API_LATEST_URLS: [&str; 2] =
        ["https://api.mcdreforged.com/releases/latest", "https://api.github.com/repos/MCDReforged/MCDReforged/releases/latest"];
    pub const DOCUMENTATION_URL: &str = "https://docs.mcdreforged.com";
    pub const PLUGIN_CATALOGUE_META_URL: &str = "https://api.mcdreforged.com/catalogue/everything_slim.json.xz";

    pub const LOGGING_FILE: &str = "logs/MCDR.log";
    pub const LANGUAGE_FILE_SUFFIX: &str = ".yml";
    pub const DEFAULT_LANGUAGE: &str = "en_us";

    pub const CONFIG_FILE_PATH: &str = "config.yml";
    pub const PERMISSION_FILE_PATH: &str = "permission.yml";

    pub const PLUGIN_THREAD_POOL_SIZE: usize = 4;
    pub const MAX_TASK_QUEUE_SIZE_REGULAR: usize = 1048576;
    pub const MAX_TASK_QUEUE_SIZE_INFO: usize = 2048;
    pub const WAIT_TIME_AFTER_SERVER_STDOUT_END_SEC: u64 = 60;
    pub const REACTOR_QUEUE_FULL_WARN_INTERVAL_SEC: u64 = 5;
}

pub mod plugin {
    use super::core;

    pub const MCDR_PLUGIN_ID: &str = core::PACKAGE_NAME;
    pub const MCDR_PLUGIN_VERSION: &str = core::VERSION;

    /// The directory inside MCDR working directory that stores plugins' configuration files
    pub const PLUGIN_CONFIG_DIRECTORY: &str = "config";
    /// The file suffix for a solo plugin (a single .py file)
    pub const SOLO_PLUGIN_FILE_SUFFIX: &str = ".py";
    /// The file suffixes for a packed plugin (a zipped file)
    pub const PACKED_PLUGIN_FILE_SUFFIXES: [&str; 2] = [".mcdr", ".pyz"];
    /// The name of the meta file inside a packed plugin
    pub const PLUGIN_META_FILE: &str = "mcdreforged.plugin.json";
    pub const PLUGIN_METADATA_SCHEMA_VERSION: u32 = 1;
    /// The name of the link file for a LinkedDirectoryPlugin
    pub const LINK_DIRECTORY_PLUGIN_FILE_NAME: &str = "mcdreforged.linked_directory_plugin.json";
    /// The name of the python package requirement file
    pub const PLUGIN_REQUIREMENTS_FILE: &str = "requirements.txt";
    /// The default directory inside a plugin that stores its language files
    pub const PLUGIN_TRANSLATION_FILES_PATH: &str = "lang";
    /// Disabled plugin file name suffix
    pub const DISABLED_PLUGIN_FILE_SUFFIX: &str = ".disabled";
}

pub mod env {
    /// Port of `EnvironmentVariable` in `environment_variables.py`.
    pub struct EnvironmentVariable {
        pub name: &'static str,
    }

    impl EnvironmentVariable {
        pub fn get_value(&self) -> String {
            std::env::var(self.name).unwrap_or_default()
        }
        pub fn has_value(&self) -> bool {
            !self.get_value().is_empty()
        }
        pub fn is_true(&self) -> bool {
            matches!(self.get_value().to_lowercase().as_str(), "true" | "1")
        }
        pub fn is_false(&self) -> bool {
            matches!(self.get_value().to_lowercase().as_str(), "false" | "0")
        }
    }

    pub const ENV_DISABLE_TELEMETRY: EnvironmentVariable = EnvironmentVariable { name: "MCDREFORGED_TELEMETRY_DISABLED" };
}
