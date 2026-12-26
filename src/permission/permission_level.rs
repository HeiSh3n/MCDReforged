//! Port of `mcdreforged/permission/permission_level.py`.

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PermissionLevelItem {
    pub name: &'static str,
    pub level: i32,
}

impl fmt::Display for PermissionLevelItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.level, self.name)
    }
}

impl PartialOrd for PermissionLevelItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.level.cmp(&other.level))
    }
}

/// A permission level given by its name or by its number
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionParam {
    Str(String),
    Int(i64),
}

impl From<&str> for PermissionParam {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<String> for PermissionParam {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<&String> for PermissionParam {
    fn from(value: &String) -> Self {
        Self::Str(value.clone())
    }
}

impl From<i32> for PermissionParam {
    fn from(value: i32) -> Self {
        Self::Int(value.into())
    }
}

impl From<i64> for PermissionParam {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl fmt::Display for PermissionParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Str(value) => f.write_str(value),
            Self::Int(value) => write!(f, "{value}"),
        }
    }
}

pub struct PermissionLevel;

impl PermissionLevel {
    pub const GUEST: i32 = 0;
    pub const USER: i32 = 1;
    pub const HELPER: i32 = 2;
    pub const ADMIN: i32 = 3;
    pub const OWNER: i32 = 4;

    pub const INSTANCES: [PermissionLevelItem; 5] = [
        PermissionLevelItem { name: "guest", level: Self::GUEST },
        PermissionLevelItem { name: "user", level: Self::USER },
        PermissionLevelItem { name: "helper", level: Self::HELPER },
        PermissionLevelItem { name: "admin", level: Self::ADMIN },
        PermissionLevelItem { name: "owner", level: Self::OWNER },
    ];
    pub const LEVELS: [i32; 5] = [Self::GUEST, Self::USER, Self::HELPER, Self::ADMIN, Self::OWNER];
    pub const NAMES: [&'static str; 5] = ["guest", "user", "helper", "admin", "owner"];

    pub const MAXIMUM_LEVEL: i32 = Self::OWNER;
    pub const MINIMUM_LEVEL: i32 = Self::GUEST;
    pub const MCDR_CONTROL_LEVEL: i32 = Self::ADMIN;
    pub const PHYSICAL_SERVER_CONTROL_LEVEL: i32 = Self::OWNER;
    pub const CONSOLE_LEVEL: i32 = Self::MAXIMUM_LEVEL;
    pub const PLUGIN_LEVEL: i32 = Self::MAXIMUM_LEVEL;

    /// Convert any type of permission level into a [`PermissionLevelItem`]
    ///
    /// ```
    /// use mcdreforged::permission::PermissionLevel;
    /// assert_eq!(PermissionLevel::from_value("guest").unwrap().level, 0);
    /// assert_eq!(PermissionLevel::from_value("admin").unwrap().level, 3);
    /// assert_eq!(PermissionLevel::from_value("1").unwrap().level, 1);
    /// assert_eq!(PermissionLevel::from_value(2).unwrap().level, 2);
    /// ```
    pub fn from_value(value: impl Into<PermissionParam>) -> Result<PermissionLevelItem, String> {
        let value = value.into();
        let by_level = |level: Option<i64>| {
            Self::INSTANCES
                .into_iter()
                .find(|item| Some(i64::from(item.level)) == level)
                .ok_or_else(|| format!("Value {value} out of range [{}, {}]", Self::MINIMUM_LEVEL, Self::MAXIMUM_LEVEL))
        };
        match &value {
            PermissionParam::Int(level) => by_level(Some(*level)),
            PermissionParam::Str(text) if !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit()) => {
                by_level(text.parse().ok())
            }
            PermissionParam::Str(name) => Self::INSTANCES
                .into_iter()
                .find(|item| item.name == name)
                .ok_or_else(|| format!("Unsupported value for PermissionLevel: {value}")),
        }
    }

    /// Fail-proof version of [`Self::from_value`]
    pub fn get_level(value: impl Into<PermissionParam>) -> Option<PermissionLevelItem> {
        Self::from_value(value).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_value() {
        assert_eq!(PermissionLevel::from_value("owner").unwrap(), PermissionLevel::INSTANCES[4]);
        assert_eq!(PermissionLevel::from_value(3).unwrap().to_string(), "3 (admin)");
        assert_eq!(PermissionLevel::from_value(5).unwrap_err(), "Value 5 out of range [0, 4]");
        assert_eq!(PermissionLevel::from_value("-1").unwrap_err(), "Unsupported value for PermissionLevel: -1");
        assert_eq!(
            PermissionLevel::from_value("99999999999999999999999").unwrap_err(),
            "Value 99999999999999999999999 out of range [0, 4]"
        );
        assert_eq!(PermissionLevel::get_level("Owner"), None);
        assert!(PermissionLevel::INSTANCES[1] < PermissionLevel::INSTANCES[2]);
    }
}
