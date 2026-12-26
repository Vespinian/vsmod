use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    #[default]
    Strict,
    Patch,
    Any,
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Strict => "strict",
                Self::Patch => "patch",
                Self::Any => "any",
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    Exact,
    Inferred(String),
    Overridden,
}

impl fmt::Display for Match {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact => write!(f, "exact"),
            Self::Inferred(tag) => write!(f, "inferred from {tag}"),
            Self::Overridden => write!(f, "overridden (unverified)"),
        }
    }
}

fn stable_triple(s: &str) -> Option<(u64, u64, u64)> {
    if !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let mut parts = s.split('.');
    let numbers = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    if parts.next().is_some() {
        None
    } else {
        Some(numbers)
    }
}

pub fn match_tags(tags: Option<&[String]>, target: &str, policy: Policy) -> Option<Match> {
    if policy == Policy::Any {
        return Some(Match::Overridden);
    }
    let tags = tags?;
    if tags.iter().any(|tag| tag == target) {
        return Some(Match::Exact);
    }
    if policy == Policy::Strict {
        return None;
    }
    let (major, minor, patch) = stable_triple(target)?;
    tags.iter()
        .filter_map(|tag| {
            let (a, b, c) = stable_triple(tag)?;
            (a == major && b == minor && c <= patch).then_some((c, tag))
        })
        .max_by_key(|(patch, _)| *patch)
        .map(|(_, tag)| Match::Inferred(tag.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_and_prerelease_tags() {
        let tags = vec!["1.22.7".into(), "1.23.0-pre.5".into()];
        assert_eq!(
            match_tags(Some(&tags), "1.22.8", Policy::Patch),
            Some(Match::Inferred("1.22.7".into()))
        );
        assert_eq!(match_tags(Some(&tags), "1.22.6", Policy::Patch), None);
        assert_eq!(match_tags(Some(&tags), "1.21.8", Policy::Patch), None);
        assert_eq!(
            match_tags(Some(&tags), "1.23.0-pre.5", Policy::Patch),
            Some(Match::Exact)
        );
        assert_eq!(match_tags(Some(&tags), "1.23.0", Policy::Patch), None);
        assert_eq!(
            match_tags(None, "1.22.8", Policy::Any),
            Some(Match::Overridden)
        );
    }
}
