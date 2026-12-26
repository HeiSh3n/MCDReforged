//! Misc tool collection. Port of `mcdreforged/utils/misc_utils.py`.

use indexmap::IndexMap;

use crate::logging::MCDReforgedLogger;
use crate::mcdr_config::Environment;
use crate::minecraft::rtext::RTextBase;

#[track_caller]
pub fn print_text_to_console(logger: &MCDReforgedLogger, text: &RTextBase) {
    let text_str = text.to_colored_text();
    if text_str.is_empty() {
        logger.info(text_str);
    } else {
        for line in text_str.lines() {
            logger.info(line);
        }
    }
}

/// The environment variables for a subprocess. `None` means to inherit everything from this process as it is
pub fn prepare_subprocess_environment(envs: Option<&Environment>, inherit: bool) -> Option<IndexMap<String, String>> {
    prepare_subprocess_environment_with(envs, inherit, std::env::vars())
}

fn prepare_subprocess_environment_with(
    envs: Option<&Environment>,
    inherit: bool,
    current_envs: impl IntoIterator<Item = (String, String)>,
) -> Option<IndexMap<String, String>> {
    if envs.is_none() && inherit {
        return None;
    }
    let mut result: IndexMap<String, String> = IndexMap::new();
    if inherit {
        result.extend(current_envs);
    }
    match envs {
        None => {}
        Some(Environment::Dict(envs)) => result.extend(envs.clone()),
        Some(Environment::List(envs)) => {
            result.extend(
                envs.iter()
                    .filter_map(|kv_pair| kv_pair.split_once('='))
                    .map(|(key, value)| (key.to_string(), value.to_string())),
            );
        }
    }
    Some(result)
}

/// The message of a panic that was caught
pub fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => message.to_string(),
            Err(_) => "unknown panic".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(items: &[(&str, &str)]) -> IndexMap<String, String> {
        items.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
    }

    fn check(envs: Option<Environment>, inherit: bool, expected: Option<&[(&str, &str)]>) {
        let mock_environ = map(&[("PATH", "/usr/bin"), ("HOME", "/home/user")]);
        assert_eq!(prepare_subprocess_environment_with(envs.as_ref(), inherit, mock_environ), expected.map(map));
    }

    fn dict(items: &[(&str, &str)]) -> Option<Environment> {
        Some(Environment::Dict(map(items)))
    }

    fn list(items: &[&str]) -> Option<Environment> {
        Some(Environment::List(items.iter().map(|item| item.to_string()).collect()))
    }

    /// Port of `tests/test_misc_utils.py`
    #[test]
    fn prepare_subprocess_environment() {
        const ENVIRON: [(&str, &str); 2] = [("PATH", "/usr/bin"), ("HOME", "/home/user")];
        const INHERITED: [(&str, &str); 4] =
            [("PATH", "/usr/bin"), ("HOME", "/home/user"), ("KEY1", "value1"), ("KEY2", "value2")];
        const PLAIN: [(&str, &str); 2] = [("KEY1", "value1"), ("KEY2", "value2")];
        const OVERRIDE_INHERITED: [(&str, &str); 3] = [("PATH", "/new/path"), ("HOME", "/home/user"), ("NEW_KEY", "new_value")];
        const OVERRIDE_PLAIN: [(&str, &str); 2] = [("PATH", "/new/path"), ("NEW_KEY", "new_value")];

        // none
        check(None, true, None);
        check(None, false, Some(&[]));

        // dict envs
        check(dict(&PLAIN), true, Some(&INHERITED));
        check(dict(&PLAIN), false, Some(&PLAIN));
        check(dict(&OVERRIDE_PLAIN), true, Some(&OVERRIDE_INHERITED));
        check(dict(&OVERRIDE_PLAIN), false, Some(&OVERRIDE_PLAIN));

        // list envs
        check(list(&["KEY1=value1", "KEY2=value2"]), true, Some(&INHERITED));
        check(list(&["KEY1=value1", "KEY2=value2"]), false, Some(&PLAIN));
        check(list(&["PATH=/new/path", "NEW_KEY=new_value"]), true, Some(&OVERRIDE_INHERITED));
        check(list(&["PATH=/new/path", "NEW_KEY=new_value"]), false, Some(&OVERRIDE_PLAIN));

        // invalid list envs
        check(list(&["KEY1=value1", "INVALID", "KEY2=value2"]), false, Some(&PLAIN));
        check(list(&["KEY1=value1", "INVALID", "KEY2=value2"]), true, Some(&INHERITED));
        check(list(&["PATH=/new/path", "INVALID", "NEW_KEY=new_value"]), true, Some(&OVERRIDE_INHERITED));
        check(list(&["PATH=/new/path", "INVALID", "NEW_KEY=new_value"]), false, Some(&OVERRIDE_PLAIN));

        // empty envs
        check(dict(&[]), true, Some(&ENVIRON));
        check(dict(&[]), false, Some(&[]));
        check(list(&[]), true, Some(&ENVIRON));
        check(list(&[]), false, Some(&[]));
    }
}
