//! Deliberately partial version ordering; unknown syntax must not become an update.
use std::cmp::Ordering;

#[derive(Debug, Eq, PartialEq)]
struct Version {
    numbers: Vec<u64>,
    pre: Option<(u8, Vec<u64>)>,
}

fn parse(input: &str) -> Option<Version> {
    let input = input.trim();
    let (core, suffix) = match input.split_once('-') {
        Some((core, suffix)) => (core, Some(suffix)),
        None => (input, None),
    };
    let mut numbers = core
        .split('.')
        .map(|n| {
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                None
            } else {
                n.parse().ok()
            }
        })
        .collect::<Option<Vec<u64>>>()?;
    if numbers.is_empty() {
        return None;
    }
    while numbers.len() > 1 && numbers.last() == Some(&0) {
        numbers.pop();
    }
    let pre = if let Some(suffix) = suffix {
        let lower = suffix.to_ascii_lowercase();
        let (rank, rest) = if let Some(s) = lower.strip_prefix("alpha") {
            (0, s)
        } else if let Some(s) = lower.strip_prefix("beta") {
            (1, s)
        } else if let Some(s) = lower.strip_prefix("pre") {
            (2, s)
        } else if let Some(s) = lower.strip_prefix("rc") {
            (3, s)
        } else {
            return None;
        };
        let rest = rest.strip_prefix('.').unwrap_or(rest);
        let parts = if rest.is_empty() {
            Vec::new()
        } else {
            rest.split('.')
                .map(|n| {
                    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                        None
                    } else {
                        n.parse().ok()
                    }
                })
                .collect::<Option<Vec<u64>>>()?
        };
        Some((rank, parts))
    } else {
        None
    };
    Some(Version { numbers, pre })
}

pub fn is_prerelease(input: &str) -> Option<bool> {
    parse(input).map(|v| v.pre.is_some())
}

pub fn compare(left: &str, right: &str) -> Option<Ordering> {
    let left = parse(left)?;
    let right = parse(right)?;
    let len = left.numbers.len().max(right.numbers.len());
    for i in 0..len {
        let order = left
            .numbers
            .get(i)
            .unwrap_or(&0)
            .cmp(right.numbers.get(i).unwrap_or(&0));
        if order != Ordering::Equal {
            return Some(order);
        }
    }
    Some(match (left.pre, right.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => a.cmp(&b),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_and_prerelease_order() {
        assert_eq!(compare("1.22.802", "1.22.702"), Some(Ordering::Greater));
        assert_eq!(compare("2.0.0-rc.2", "1.14.3"), Some(Ordering::Greater));
        assert_eq!(compare("7.11.2-pre.1", "7.11.2"), Some(Ordering::Less));
        assert_eq!(compare("1.0", "1.0.0"), Some(Ordering::Equal));
        assert_eq!(compare("1.0-custom", "1.0"), None);
        assert_eq!(compare("1..0", "1.0"), None);
    }
}
