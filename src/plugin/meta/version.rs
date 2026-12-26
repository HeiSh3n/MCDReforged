//! Plugin version. Port of `mcdreforged/plugin/meta/version.py`.

use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionParsingError(pub String);

impl fmt::Display for VersionParsingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VersionParsingError {}

/// `beta.3` -> (`beta`, 3), `random` -> (`random`, None)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExtraElement {
    pub body: String,
    pub num: Option<i128>,
}

impl ExtraElement {
    fn new(segment: &str) -> Self {
        if let Some((body, num)) = segment.rsplit_once('.') {
            if let Ok(num) = num.parse::<i128>() {
                return Self { body: body.to_string(), num: Some(num) };
            }
        }
        Self { body: segment.to_string(), num: None }
    }

    pub(crate) fn lt(&self, other: &Self) -> bool {
        match (self.num, other.num) {
            (Some(a), Some(b)) => (&self.body, a) < (&other.body, b),
            _ => self.to_string() < other.to_string(),
        }
    }
}

impl fmt::Display for ExtraElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.num {
            Some(num) => write!(f, "{}.{}", self.body, num),
            None => f.write_str(&self.body),
        }
    }
}

/// A version container that stores semver like version string,
/// e.g. `"1.2.3"`, `"1.0.*"`, `"1.2.3-pre4+build.5"`
#[derive(Debug, Clone)]
pub struct Version {
    pub component: Vec<i64>,
    pub has_wildcard: bool,
    pub pre: Option<ExtraElement>,
    pub build: Option<ExtraElement>,
}

/// `|[-+0-9A-Za-z]+(\.[-+0-9A-Za-z]+)*`, full match
fn is_valid_extra_id(s: &str) -> bool {
    s.is_empty()
        || s.split('.').all(|seg| !seg.is_empty() && seg.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'+'))
}

impl Version {
    pub const WILDCARDS: [&'static str; 3] = ["*", "x", "X"];
    pub const WILDCARD: i64 = -1;

    pub fn new(version_str: &str) -> Result<Self, VersionParsingError> {
        Self::parse(version_str, true)
    }

    pub fn parse(version_str: &str, allow_wildcard: bool) -> Result<Self, VersionParsingError> {
        fn separate_extra(text: &str, ch: char) -> Result<(&str, Option<ExtraElement>), VersionParsingError> {
            match text.split_once(ch) {
                Some((text, extra)) => {
                    if !is_valid_extra_id(extra) {
                        return Err(VersionParsingError(format!("Invalid build string: {extra}")));
                    }
                    Ok((text, Some(ExtraElement::new(extra))))
                }
                None => Ok((text, None)),
            }
        }

        let (version_str, build) = separate_extra(version_str, '+')?;
        let (version_str, pre) = separate_extra(version_str, '-')?;
        if version_str.is_empty() {
            return Err(VersionParsingError("Version string is empty".into()));
        }
        let mut component = Vec::new();
        let mut has_wildcard = false;
        for comp in version_str.split('.') {
            if Self::WILDCARDS.contains(&comp) {
                component.push(Self::WILDCARD);
                has_wildcard = true;
                if !allow_wildcard {
                    return Err(VersionParsingError(format!("Wildcard {comp} is not allowed")));
                }
            } else {
                let num: i64 =
                    comp.trim().parse().map_err(|_| VersionParsingError(format!("Invalid version number component: {comp}")))?;
                if num < 0 {
                    return Err(VersionParsingError(format!("Unsupported negatived number component: {num}")));
                }
                component.push(num);
            }
        }
        Ok(Self { component, has_wildcard, pre, build })
    }

    /// Port of `Version.__getitem__`: missing components are 0, or the wildcard if the last component is a wildcard
    pub fn get(&self, index: usize) -> i64 {
        match self.component.get(index) {
            Some(c) => *c,
            None if self.component.last() == Some(&Self::WILDCARD) => Self::WILDCARD,
            None => 0,
        }
    }

    pub fn lt(&self, other: &Self) -> bool {
        for i in 0..self.component.len().max(other.component.len()) {
            let (a, b) = (self.get(i), other.get(i));
            if a == Self::WILDCARD || b == Self::WILDCARD {
                continue;
            }
            if a != b {
                return a < b;
            }
        }
        match (&self.pre, &other.pre) {
            (Some(a), Some(b)) => a.lt(b),
            (Some(_), None) => !other.has_wildcard,
            _ => false,
        }
    }

    pub fn compare_to(&self, other: &Self) -> i32 {
        match self.partial_cmp(other) {
            Some(Ordering::Less) => -1,
            Some(Ordering::Greater) => 1,
            _ => 0,
        }
    }
}

/// Like upstream, two versions are equal if neither is less than the other (the build part is ignored)
impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        !self.lt(other) && !other.lt(self)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(if self.lt(other) {
            Ordering::Less
        } else if other.lt(self) {
            Ordering::Greater
        } else {
            Ordering::Equal
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let comps: Vec<String> = self
            .component
            .iter()
            .map(|c| if *c == Self::WILDCARD { Self::WILDCARDS[0].to_string() } else { c.to_string() })
            .collect();
        f.write_str(&comps.join("."))?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        if let Some(build) = &self.build {
            write!(f, "+{build}")?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Version {
    type Err = VersionParsingError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

pub const DEFAULT_CRITERION_OPERATOR: &str = "==";

/// In the same order as upstream `VersionRequirement.CRITERIONS`: the first matching prefix wins
const CRITERION_OPERATORS: [&str; 8] = ["<=", ">=", "<", ">", "==", "=", "^", "~"];

#[derive(Debug, Clone, PartialEq)]
pub struct Criterion {
    pub opt: &'static str,
    pub base_version: Version,
    pub is_default: bool,
}

impl Criterion {
    pub fn test(&self, ver: &Version) -> bool {
        let base = &self.base_version;
        match self.opt {
            "<=" => ver <= base,
            ">=" => ver >= base,
            "<" => ver < base,
            ">" => ver > base,
            "==" | "=" => ver == base,
            "^" => ver >= base && ver.get(0) == base.get(0),
            "~" => ver >= base && ver.get(0) == base.get(0) && ver.get(1) == base.get(1),
            _ => unreachable!(),
        }
    }
}

impl fmt::Display for Criterion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_default {
            write!(f, "{}", self.base_version)
        } else {
            write!(f, "{}{}", self.opt, self.base_version)
        }
    }
}

/// A version requirement tester, e.g. `">=1.0.x"`, `"^2.9"`, `">=1.2.0 <1.4.3"`, `""`
#[derive(Debug, Clone, PartialEq)]
pub struct VersionRequirement {
    pub criterions: Vec<Criterion>,
}

impl VersionRequirement {
    pub fn new(requirements: &str) -> Result<Self, VersionParsingError> {
        let mut criterions = Vec::new();
        for requirement in requirements.split(' ').filter(|r| !r.is_empty()) {
            let (opt, base, is_default) = match CRITERION_OPERATORS.iter().find(|p| requirement.starts_with(**p)) {
                Some(prefix) => (*prefix, &requirement[prefix.len()..], false),
                None => (DEFAULT_CRITERION_OPERATOR, requirement, true),
            };
            criterions.push(Criterion { opt, base_version: Version::new(base)?, is_default });
        }
        Ok(Self { criterions })
    }

    pub fn has_criterion(&self) -> bool {
        !self.criterions.is_empty()
    }

    pub fn accept(&self, version: &Version) -> bool {
        self.criterions.iter().all(|c| c.test(version))
    }

    pub fn accept_str(&self, version: &str) -> Result<bool, VersionParsingError> {
        Ok(self.accept(&Version::new(version)?))
    }
}

impl fmt::Display for VersionRequirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.criterions.iter().map(|c| c.to_string()).collect();
        f.write_str(&parts.join(" "))
    }
}

impl std::str::FromStr for VersionRequirement {
    type Err = VersionParsingError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

/// Port of `tests/test_plugin_version.py`
#[cfg(test)]
#[allow(clippy::neg_cmp_op_on_partial_ord)] // the comparisons are what is tested
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::new(s).unwrap()
    }

    fn req(s: &str) -> VersionRequirement {
        VersionRequirement::new(s).unwrap()
    }

    fn accepts(r: &VersionRequirement, yes: &[&str], no: &[&str]) {
        for s in yes {
            assert!(r.accept(&v(s)), "{r} should accept {s}");
        }
        for s in no {
            assert!(!r.accept(&v(s)), "{r} should not accept {s}");
        }
    }

    #[test]
    fn version_parsing() {
        for s in [
            "1.0.0",
            "1.0.0-pre4",
            "1.0.0-pre.4",
            "1.998.0-",
            "1.998.0-alpha.100",
            "1.5.2-alpha.7+build10",
            "1.5.2-beta.100+build.2",
            "1.5.2--------w++++++++x",
            "0.0.0",
            "0.0.x",
            "0.x.*",
            "X.x.*",
            "X.x.*-QwQ.10+owo",
            "*",
            "*-alpha.x",
            "*-alpha.100",
            "*+b20",
            "1.2.0+20130313144700",
            "1.0.x",
        ] {
            assert!(Version::new(s).is_ok(), "{s}");
        }
        for s in ["", "abc", "0.-1.2", "0..2", "0.5.qwq", ".2.3", "1.2."] {
            assert!(Version::new(s).is_err(), "{s}");
        }
        assert!(Version::parse("1.0.x", false).is_err());
    }

    #[test]
    fn compare() {
        assert!(v("1.2.3") == v("1.2.3"));
        assert!(!(v("1.2.3") < v("1.2.3")));
        assert!(!(v("1.2.3") > v("1.2.3")));
        assert!(v("1.2.3") >= v("1.2.3"));
        assert!(v("1.2.3") <= v("1.2.3"));
        assert!(v("1.2.3") <= v("1.2.4"));
        assert!(v("1.2.3") <= v("1.3.3"));
        assert!(v("1.2.3") < v("1.3.3"));
        assert!(v("1.2.3") != v("1.3.3"));

        assert!(v("1.2.3-alpha") < v("1.2.3-beta"));
        assert!(v("1.2.3-beta") < v("1.2.3-beta.1"));
        assert!(v("1.2.3-beta") < v("1.2.3-beta.w"));
        assert!(v("1.2.3-beta.1") < v("1.2.3-beta.2"));
        assert!(v("1.2.3-beta.9") < v("1.2.3-beta.10"));
        assert!(v("1.2.3-beta.100+build.1") == v("1.2.3-beta.100+build.2"));
    }

    #[test]
    fn compare_wildcard() {
        assert!(v("1.2.3") >= v("1.2.x"));
        assert!(!(v("1.2.3") >= v("1.3.x")));
        assert!(v("1.2.3") >= v("1.x"));
        assert!(v("1.3.0") >= v("1.3.x"));
        assert!(v("1.3.0-pre1") >= v("1.3.x"));
        assert!(v("1.3.0-pre1") == v("1.3.x+build2"));
    }

    #[test]
    fn version_requirement_parsing() {
        for s in [">=1.0", ">=1.0 <2.0", "10", "1 2 3 4", "~1.2.3-pre.4+build.5.6", "<=2 >1 ~0"] {
            assert!(VersionRequirement::new(s).is_ok(), "{s}");
        }
        for s in [">", "<>1", "<=2 >1 ~0 ^", "abc"] {
            assert!(VersionRequirement::new(s).is_err(), "{s}");
        }
    }

    #[test]
    fn requirement_equal() {
        for r in [req("1.4.0"), req("=1.4.0")] {
            accepts(&r, &["1.4.0", "1.4.0+build2"], &["1.4.1", "1.4.0-pre.1", "1.4.0-beta+build2"]);
        }
        accepts(
            &req("1.4.x"),
            &["1.4.0", "1.4.100", "1.4.3-beta.10", "1.4.3-beta.10+build.1.2.3.4", "1.4.233-23333+abcd"],
            &["1.3.0"],
        );
        accepts(&req("1.X"), &["1.4.0", "1.4.100", "1.4.3-beta.10", "1.4.233-23333+abcd", "1.3.0"], &["2.0"]);
    }

    #[test]
    fn requirement_less() {
        accepts(&req("<1.2.3"), &["1.2.3-", "1.2.3-pre1", "1.2.3-pre1+build1", "1.2.2", "1.1.4", "0.0.0"], &["1.2.3", "1.2.4"]);
        accepts(&req("<1.x"), &["0.9", "0.8.7.6"], &["1.0.0", "1.0-pre1"]);
    }

    #[test]
    fn requirement_greater() {
        accepts(&req(">2.1.x"), &["2.2", "2.2.2"], &["2.1", "2.1-pre1"]);
        accepts(&req(">2.1.x-pre.2"), &["2.2", "2.2.2", "2.1", "2.1-pre.3"], &["2.1-pre.1"]);
        accepts(&req(">=2.1.4-"), &["2.1.4", "2.1.4-", "2.1.4-alpha.3", "2.1.4-rc1"], &["2.1.3"]);
    }

    #[test]
    fn requirement_range() {
        accepts(&req(">=1.2.0 <1.4.3"), &["1.2.1"], &[]);
    }

    #[test]
    fn requirement_other() {
        accepts(
            &req("^1.2.3-pre.5"),
            &["1.2.3-pre.5", "1.2.3-pre.5-build.x", "1.2.3-pre.6", "1.2.3", "1.100.0", "1.3.0"],
            &["1.2.2", "1.2.3-pre.4", "2.0.0"],
        );
        accepts(&req("~1.2.3-pre.5"), &["1.2.3-pre.5"], &["1.100.0", "1.2.2", "1.2.3-pre.4", "1.3.0", "2.0.0"]);
        accepts(&req("*"), &["0.0.0", "0-beta", "1.0+build3", "1.2.3"], &[]);
    }

    #[test]
    fn to_string() {
        for (input, expected) in [
            ("1.0.0", "1.0.0"),
            ("1.2.3-pre.5", "1.2.3-pre.5"),
            ("1.2.3-pre.qwq", "1.2.3-pre.qwq"),
            ("1.2.3-pre.5+build.x", "1.2.3-pre.5+build.x"),
            ("0", "0"),
            ("1.1", "1.1"),
            ("*", "*"),
            ("x", "*"),
            ("1.2.X", "1.2.*"),
            ("43215.*-alpha.100", "43215.*-alpha.100"),
        ] {
            assert_eq!(expected, v(input).to_string());
            assert_eq!(expected, req(input).to_string());
        }
        for r in [">=1.0.0", "<=1.2.3-pre.5", "~1.2.3-pre.5-build.x", ">0", "^1.1.*"] {
            assert_eq!(r, req(r).to_string());
        }
    }
}
