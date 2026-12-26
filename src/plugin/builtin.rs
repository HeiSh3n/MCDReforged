//! The plugins that are a part of MCDR. Port of `mcdreforged/plugin/type/builtin_plugin.py` and `mcdreforged/plugin/builtin/`.

pub mod mcdr;

use std::any::Any;
use std::sync::Arc;

use serde_json::json;

use super::meta::metadata::Metadata;
use super::types::common::PluginType;
use super::types::plugin::{AbstractPlugin, PluginBase, PluginRef, PluginResult};
use crate::constants::core;
use crate::fmt_args;
use crate::mcdr_server::ServerHandle;
use crate::translation::translation_text::translate;

/// What a builtin plugin is, besides how it loads
macro_rules! builtin_plugin_common {
    ($class_name:literal) => {
        fn base(&self) -> &PluginBase {
            &self.base
        }

        fn class_name(&self) -> &'static str {
            $class_name
        }

        fn get_type(&self) -> PluginType {
            PluginType::Builtin
        }

        fn get_fallback_metadata_id(&self) -> String {
            unreachable!("a builtin plugin has its metadata")
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn create_repr_fields(&self) -> Vec<(&'static str, String)> {
            vec![("version", self.get_version().to_string())]
        }

        fn ready(&self) -> PluginResult {
            Ok(())
        }

        fn reload(&self) -> PluginResult {
            Ok(())
        }

        fn unload(&self) -> PluginResult {
            Ok(())
        }

        fn remove(&self) -> PluginResult {
            Ok(())
        }
    };
}

fn create<P: AbstractPlugin>(
    metadata: serde_json::Value,
    build: impl FnOnce(PluginBase) -> P,
    mcdr_server: &ServerHandle,
) -> PluginRef {
    let plugin: PluginRef = Arc::new_cyclic(|this: &std::sync::Weak<P>| build(PluginBase::new(mcdr_server, this.clone())));
    plugin.set_metadata(Metadata::from_json(&metadata, None).expect("the metadata of a builtin plugin is valid"));
    plugin
}

/// The plugin that stands for MCDR itself. Port of `mcdreforged/plugin/builtin/mcdr/mcdreforged_plugin.py`
pub struct MCDReforgedPlugin {
    base: PluginBase,
}

impl MCDReforgedPlugin {
    pub const CONTROL_COMMAND_PREFIX: &'static str = "!!MCDR";
    pub const HELP_COMMAND_PREFIX: &'static str = "!!help";

    #[allow(clippy::new_ret_no_self)]
    pub fn new(mcdr_server: &ServerHandle) -> PluginRef {
        let metadata = json!({
            "id": core::PACKAGE_NAME,
            "version": core::VERSION,
            "name": core::NAME,
            "description": format!("The core of {}", core::NAME),
            "authors": [{"name": "Fallen_Breath"}],
            "maintainers": [{"name": "Fallen_Breath"}],
            "links": {
                "homepage": core::GITHUB_URL,
                "source": core::GITHUB_URL,
                "documentation": core::DOCUMENTATION_URL,
                "issues": format!("{}/issues", core::GITHUB_URL),
            },
            "license": "LGPL-3.0-only",
        });
        create(metadata, |base| Self { base }, mcdr_server)
    }
}

impl AbstractPlugin for MCDReforgedPlugin {
    builtin_plugin_common!("MCDReforgedPlugin");

    fn load(&self) -> PluginResult {
        self.base.plugin_registry.clear();
        mcdr::register(&self.base)
    }
}

/// The plugin that stands for the python interpreter. Port of `mcdreforged/plugin/builtin/python_plugin.py`
pub struct PythonPlugin {
    base: PluginBase,
}

impl PythonPlugin {
    /// `version`: the version of the python interpreter, like `3.12.4`
    #[allow(clippy::new_ret_no_self)]
    pub fn new(mcdr_server: &ServerHandle, version: &str) -> PluginRef {
        let metadata = json!({
            "id": "python",
            "version": version,
            "name": format!("Python {version}"),
            "description": format!("The Python interpreter that {} is running on", core::NAME),
            "authors": [{"name": "Python Software Foundation"}],
            "links": {
                "homepage": "https://www.python.org/",
                "source": "https://github.com/python/cpython",
                "documentation": "https://docs.python.org/",
                "issues": "https://github.com/python/cpython/issues",
            },
            "license": "PSF-2.0",
        });
        create(metadata, |base| Self { base }, mcdr_server)
    }
}

impl AbstractPlugin for PythonPlugin {
    builtin_plugin_common!("PythonPlugin");

    fn load(&self) -> PluginResult {
        let message = translate("mcdreforged.python_plugin.info", &fmt_args![core::NAME, self.get_meta_name()], &[]);
        self.base.mcdr_server.get().logger.info(message);
        Ok(())
    }
}
