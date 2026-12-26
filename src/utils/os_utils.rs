//! Ports of `mcdreforged/utils/os_utils.py`, `time_utils.py` and `math_utils.py`.

use std::fmt::Write;

use chrono::{Local, TimeZone};

#[cfg(windows)]
const SIGNAL_NAMES: &[(i32, &str)] =
    &[(2, "SIGINT"), (4, "SIGILL"), (8, "SIGFPE"), (11, "SIGSEGV"), (15, "SIGTERM"), (21, "SIGBREAK"), (22, "SIGABRT")];

#[cfg(target_os = "macos")]
const SIGNAL_NAMES: &[(i32, &str)] = &[
    (1, "SIGHUP"),
    (2, "SIGINT"),
    (3, "SIGQUIT"),
    (4, "SIGILL"),
    (5, "SIGTRAP"),
    (6, "SIGABRT"),
    (7, "SIGEMT"),
    (8, "SIGFPE"),
    (9, "SIGKILL"),
    (10, "SIGBUS"),
    (11, "SIGSEGV"),
    (12, "SIGSYS"),
    (13, "SIGPIPE"),
    (14, "SIGALRM"),
    (15, "SIGTERM"),
    (16, "SIGURG"),
    (17, "SIGSTOP"),
    (18, "SIGTSTP"),
    (19, "SIGCONT"),
    (20, "SIGCHLD"),
    (21, "SIGTTIN"),
    (22, "SIGTTOU"),
    (23, "SIGIO"),
    (24, "SIGXCPU"),
    (25, "SIGXFSZ"),
    (26, "SIGVTALRM"),
    (27, "SIGPROF"),
    (28, "SIGWINCH"),
    (29, "SIGINFO"),
    (30, "SIGUSR1"),
    (31, "SIGUSR2"),
];

#[cfg(not(any(windows, target_os = "macos")))]
const SIGNAL_NAMES: &[(i32, &str)] = &[
    (1, "SIGHUP"),
    (2, "SIGINT"),
    (3, "SIGQUIT"),
    (4, "SIGILL"),
    (5, "SIGTRAP"),
    (6, "SIGABRT"),
    (7, "SIGBUS"),
    (8, "SIGFPE"),
    (9, "SIGKILL"),
    (10, "SIGUSR1"),
    (11, "SIGSEGV"),
    (12, "SIGUSR2"),
    (13, "SIGPIPE"),
    (14, "SIGALRM"),
    (15, "SIGTERM"),
    (16, "SIGSTKFLT"),
    (17, "SIGCHLD"),
    (18, "SIGCONT"),
    (19, "SIGSTOP"),
    (20, "SIGTSTP"),
    (21, "SIGTTIN"),
    (22, "SIGTTOU"),
    (23, "SIGURG"),
    (24, "SIGXCPU"),
    (25, "SIGXFSZ"),
    (26, "SIGVTALRM"),
    (27, "SIGPROF"),
    (28, "SIGWINCH"),
    (29, "SIGIO"),
    (30, "SIGPWR"),
    (31, "SIGSYS"),
];

/// The name of a signal of this platform, like `SIGTERM`
pub fn get_signal_name(sig: i32) -> String {
    match SIGNAL_NAMES.iter().find(|(number, _)| *number == sig) {
        Some((_, name)) => name.to_string(),
        None => format!("unknown_{sig}"),
    }
}

/// Format a unix timestamp in seconds as a local time with a `strftime` format.
/// Returns `None` if the format or the timestamp is not a valid one
pub fn format_time(fmt: &str, timestamp: f64) -> Option<String> {
    if !timestamp.is_finite() {
        return None;
    }
    let nanos = (timestamp.fract() * 1e9) as u32;
    let time = Local.timestamp_opt(timestamp.floor() as i64, nanos.min(999_999_999)).single()?;
    let mut text = String::new();
    write!(text, "{}", time.format(fmt)).ok()?;
    Some(text)
}

pub fn random_range(l: f64, r: f64) -> f64 {
    l + (r - l) * fastrand::f64()
}

pub fn lerp(l: f64, r: f64, k: f64) -> f64 {
    l + (r - l) * k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_name() {
        assert_eq!(get_signal_name(15), "SIGTERM");
        assert_eq!(get_signal_name(2), "SIGINT");
        assert_eq!(get_signal_name(12345), "unknown_12345");
    }

    #[test]
    fn time_and_math() {
        let text = format_time("%Y-%m-%d %H:%M:%S", 1700000000.5).unwrap();
        assert_eq!(text.len(), 19);
        assert!(text.starts_with("2023-11-1"));
        assert_eq!(format_time("%Q", 0.0), None);
        assert_eq!(format_time("%Y", f64::NAN), None);
        assert_eq!(lerp(60.0, 100.0, 0.5), 80.0);
        assert!((1.0..2.0).contains(&random_range(1.0, 2.0)));
    }
}
