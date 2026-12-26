use crate::{
    api::{CatalogMod, Detail, Release},
    compat::{self, Policy},
    local::{LocalMod, Source},
    version,
};
use std::{cmp::Ordering, collections::HashMap};

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    UpdateAvailable,
    UpToDate,
    Pinned,
    LocalSkipped,
    PrereleaseSkipped,
    NoCompatibleRelease,
    NotFound,
    Ambiguous,
    UnknownOrdering,
    Error,
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Self::UpdateAvailable => "Update available",
            Self::UpToDate => "Up to date",
            Self::Pinned => "Pinned",
            Self::LocalSkipped => "Local mod (skipped)",
            Self::PrereleaseSkipped => "Prerelease skipped",
            Self::NoCompatibleRelease => "No exact compatibility match",
            Self::NotFound => "Not found on ModDB",
            Self::Ambiguous => "Ambiguous identification",
            Self::UnknownOrdering => "Unable to determine version ordering",
            Self::Error => "API or metadata error",
        }
    }

    pub fn label_for(&self, policy: Policy) -> &'static str {
        if *self == Self::NoCompatibleRelease {
            match policy {
                Policy::Strict => self.label(),
                Policy::Patch => "No matching compatibility tag",
                Policy::Any => "No eligible release",
            }
        } else {
            self.label()
        }
    }
}

#[derive(Debug)]
pub struct Plan {
    pub name: String,
    pub installed: Option<String>,
    pub selected: Option<Release>,
    pub compatibility: Option<compat::Match>,
    pub status: Status,
    pub diagnostics: Vec<String>,
}

fn empty_plan(local: &LocalMod, status: Status) -> Plan {
    Plan {
        name: local
            .metadata
            .name
            .clone()
            .or_else(|| local.metadata.modid.clone())
            .unwrap_or_else(|| local.path.display().to_string()),
        installed: local.metadata.version.clone(),
        selected: None,
        compatibility: None,
        status,
        diagnostics: Vec::new(),
    }
}

/// The caller supplies a single shared catalog and independently fetched details.
pub fn plan<F>(
    mods: &[LocalMod],
    catalog: &[CatalogMod],
    target: &str,
    pinned: &[String],
    allow_pre: bool,
    policy: Policy,
    mut detail: F,
) -> Vec<Plan>
where
    F: FnMut(u64) -> Result<Detail, String>,
{
    let mut details = HashMap::new();
    let mut plans = Vec::new();
    for local in mods {
        if local.source == Source::Directory {
            let mut p = empty_plan(local, Status::LocalSkipped);
            if let Some(id) = local
                .metadata
                .modid
                .as_deref()
                .filter(|id| !id.trim().is_empty())
            {
                if mods
                    .iter()
                    .filter(|m| {
                        m.metadata
                            .modid
                            .as_deref()
                            .is_some_and(|other| other.eq_ignore_ascii_case(id))
                    })
                    .count()
                    > 1
                {
                    p.diagnostics
                        .push("multiple installed mods have this ID".into());
                }
                if pinned.iter().any(|pin| pin.eq_ignore_ascii_case(id)) {
                    p.diagnostics.push("local mod is pinned".into());
                }
            } else {
                p.diagnostics
                    .push("installed metadata has no mod ID".into());
            }
            plans.push(p);
            continue;
        }
        let Some(id) = local
            .metadata
            .modid
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        else {
            let mut p = empty_plan(local, Status::Error);
            p.diagnostics
                .push("installed metadata has no mod ID".into());
            plans.push(p);
            continue;
        };
        if mods
            .iter()
            .filter(|m| {
                m.metadata
                    .modid
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(id))
            })
            .count()
            > 1
        {
            let mut p = empty_plan(local, Status::Ambiguous);
            p.diagnostics
                .push("multiple installed mods have this ID".into());
            plans.push(p);
            continue;
        }
        if pinned.iter().any(|p| p.eq_ignore_ascii_case(id)) {
            plans.push(empty_plan(local, Status::Pinned));
            continue;
        }
        let mut matches: Vec<_> = catalog
            .iter()
            .filter(|m| m.ids().iter().any(|s| s.eq_ignore_ascii_case(id)))
            .collect();
        let mut seen = std::collections::HashSet::new();
        matches.retain(|m| m.modid.is_none_or(|id| seen.insert(id)));
        let entry = match matches.as_slice() {
            [] => {
                plans.push(empty_plan(local, Status::NotFound));
                continue;
            }
            [entry] => *entry,
            _ => {
                plans.push(empty_plan(local, Status::Ambiguous));
                continue;
            }
        };
        let Some(dbid) = entry.modid else {
            let mut p = empty_plan(local, Status::Error);
            p.diagnostics
                .push("catalog entry has no numeric ModDB ID".into());
            plans.push(p);
            continue;
        };
        let result = details.entry(dbid).or_insert_with(|| detail(dbid));
        match result {
            Ok(data) => plans.push(select_install(
                id,
                Some(local),
                data,
                target,
                allow_pre,
                entry.ids().len() > 1,
                None,
                policy,
            )),
            Err(e) => {
                let mut p = empty_plan(local, Status::Error);
                p.diagnostics.push(e.clone());
                plans.push(p);
            }
        }
    }
    add_dependency_diagnostics(mods, target, &mut plans);
    plans
}

fn select(
    local: &LocalMod,
    detail: &Detail,
    target: &str,
    allow_pre: bool,
    multiple_ids: bool,
    requested: Option<&str>,
    policy: Policy,
) -> Plan {
    let mut p = empty_plan(local, Status::NoCompatibleRelease);
    let installed = p.installed.as_deref();
    if installed.is_some_and(|v| version::compare(v, v).is_none()) {
        p.status = Status::UnknownOrdering;
        p.diagnostics.push("unsupported installed version".into());
        return p;
    }
    let Some(releases) = &detail.releases else {
        p.status = Status::Error;
        p.diagnostics.push("release metadata is missing".into());
        return p;
    };
    let mut stable: Option<(&Release, compat::Match)> = None;
    let mut skipped: Option<(&Release, compat::Match)> = None;
    let mut compatible = false;
    let mut uncertain = false;
    for release in releases {
        if requested.is_some_and(|v| release.modversion.as_deref() != Some(v)) {
            continue;
        }
        let Some(matched) = compat::match_tags(release.tags.as_deref(), target, policy) else {
            if release.tags.as_ref().is_none_or(|tags| {
                tags.is_empty() || tags.iter().any(|tag| version::is_prerelease(tag).is_none())
            }) {
                uncertain = true;
            }
            continue;
        };
        if multiple_ids && release.modidstr.as_deref().is_none_or(str::is_empty) {
            uncertain = true;
            continue;
        }
        // A ModDB page can contain releases for multiple internal mod IDs.
        if let (Some(release_id), Some(local_id)) = (&release.modidstr, &local.metadata.modid)
            && !release_id.eq_ignore_ascii_case(local_id)
        {
            continue;
        }
        compatible = true;
        let Some(v) = release.modversion.as_deref() else {
            uncertain = true;
            continue;
        };
        let Some(pre) = version::is_prerelease(v) else {
            uncertain = true;
            continue;
        };
        if let Some(installed) = installed {
            let Some(order) = version::compare(v, installed) else {
                uncertain = true;
                continue;
            };
            if order != Ordering::Greater {
                continue;
            }
        }
        let slot = if pre && !allow_pre {
            &mut skipped
        } else {
            &mut stable
        };
        if slot.as_ref().is_none_or(|(old, _)| {
            version::compare(v, old.modversion.as_deref().unwrap_or(""))
                .is_some_and(|o| o == Ordering::Greater)
        }) {
            *slot = Some((release, matched));
        }
    }
    if uncertain {
        p.status = Status::UnknownOrdering;
        p.diagnostics.push(
            "some release metadata is missing or cannot be ordered; no update selected".into(),
        );
    } else if let Some((release, matched)) = stable {
        p.status = Status::UpdateAvailable;
        p.selected = Some(release.clone());
        p.compatibility = Some(matched);
        p.diagnostics.push(
            "candidate dependencies cannot be verified without inspecting its archive".into(),
        );
    } else if let Some((release, matched)) = skipped {
        p.status = Status::PrereleaseSkipped;
        p.selected = Some(release.clone());
        p.compatibility = Some(matched);
    } else if compatible {
        p.status = Status::UpToDate;
    }
    p
}

/// Select for installation using the same policy as update planning.
#[allow(clippy::too_many_arguments)]
pub fn select_install(
    id: &str,
    installed: Option<&LocalMod>,
    detail: &Detail,
    target: &str,
    allow_pre: bool,
    multiple_ids: bool,
    requested: Option<&str>,
    policy: Policy,
) -> Plan {
    let fresh = LocalMod {
        metadata: crate::local::Metadata {
            modid: Some(id.to_owned()),
            name: None,
            version: None,
            dependencies: None,
        },
        path: std::path::PathBuf::new(),
        source: Source::Archive,
    };
    if let Some(local) = installed
        && local.metadata.version.is_none()
    {
        let mut p = empty_plan(local, Status::UnknownOrdering);
        p.diagnostics.push("installed version is missing".into());
        return p;
    }
    select(
        installed.unwrap_or(&fresh),
        detail,
        target,
        allow_pre,
        multiple_ids,
        requested,
        policy,
    )
}

fn add_dependency_diagnostics(mods: &[LocalMod], target: &str, plans: &mut [Plan]) {
    for (local, plan) in mods.iter().zip(plans) {
        let Some(deps) = &local.metadata.dependencies else {
            continue;
        };
        for (id, required) in deps {
            let actual = if ["game", "survival", "creative"]
                .iter()
                .any(|builtin| id.eq_ignore_ascii_case(builtin))
            {
                Some(target)
            } else {
                let found: Vec<_> = mods
                    .iter()
                    .filter(|m| {
                        m.metadata
                            .modid
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(id))
                    })
                    .collect();
                match found.as_slice() {
                    [] => {
                        plan.diagnostics
                            .push(format!("missing dependency: {id} {required}"));
                        continue;
                    }
                    [m] => m.metadata.version.as_deref(),
                    _ => {
                        plan.diagnostics
                            .push(format!("dependency {id}: multiple installed copies"));
                        continue;
                    }
                }
            };
            if required.is_empty() {
                continue;
            }
            match actual.and_then(|a| version::compare(a, required)) {
                Some(Ordering::Less) => plan.diagnostics.push(format!(
                    "potentially incompatible dependency: {id} requires at least {required}"
                )),
                Some(_) => {}
                None => plan.diagnostics.push(format!(
                    "dependency {id}: cannot compare version with {required}"
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::Metadata;
    use std::path::PathBuf;

    fn local(id: &str, v: &str) -> LocalMod {
        LocalMod {
            metadata: Metadata {
                modid: Some(id.into()),
                name: Some(id.into()),
                version: Some(v.into()),
                dependencies: None,
            },
            path: PathBuf::from(id),
            source: Source::Archive,
        }
    }

    fn detail(json: &str) -> Detail {
        serde_json::from_str(json).unwrap()
    }

    fn catalog(json: &str) -> Vec<CatalogMod> {
        serde_json::from_str(json).unwrap()
    }

    fn selected(p: &Plan) -> Option<&str> {
        p.selected.as_ref().and_then(|r| r.modversion.as_deref())
    }

    #[test]
    fn river_atlas_exact_tag_and_multiple_tags() {
        let local = local("riveratlas", "1.22.702");
        let d = detail(
            r#"{"releases":[
            {"modversion":"1.22.802","modidstr":"riveratlas","tags":["1.22.7","1.22.8"]},
            {"modversion":"1.23.0-pre.502","modidstr":"riveratlas","tags":["1.23.0-pre.5"]},
            {"modversion":"1.22.702","modidstr":"riveratlas","tags":["1.22.7"]}]}"#,
        );
        let p = select(&local, &d, "1.22.8", false, false, None, Policy::Strict);
        assert_eq!(p.status, Status::UpdateAvailable);
        assert_eq!(selected(&p), Some("1.22.802"));
        assert_eq!(
            select(&local, &d, "1.21.0", false, false, None, Policy::Strict).status,
            Status::NoCompatibleRelease
        );
    }

    #[test]
    fn no_exact_match_label_does_not_claim_incompatibility() {
        assert_eq!(
            Status::NoCompatibleRelease.label(),
            "No exact compatibility match"
        );
    }

    #[test]
    fn hudclock_and_independent_mod_prerelease_policy() {
        let d = detail(
            r#"{"releases":[
            {"modversion":"4.5.3","modidstr":"hudclockpatch","tags":["1.22.7","1.23.0-pre.5"]},
            {"modversion":"4.6.0-pre.1","modidstr":"hudclockpatch","tags":["1.22.6"]},
            {"modversion":"4.4.0","modidstr":"hudclockpatch","tags":["1.22.8"]}
        ]}"#,
        );
        let strict = select_install(
            "hudclockpatch",
            None,
            &d,
            "1.22.8",
            false,
            false,
            None,
            Policy::Strict,
        );
        assert_eq!(selected(&strict), Some("4.4.0"));
        let patch = select_install(
            "hudclockpatch",
            None,
            &d,
            "1.22.8",
            false,
            false,
            None,
            Policy::Patch,
        );
        assert_eq!(selected(&patch), Some("4.5.3"));
        assert_eq!(
            patch.compatibility,
            Some(compat::Match::Inferred("1.22.7".into()))
        );
        let pre = select_install(
            "hudclockpatch",
            None,
            &d,
            "1.22.8",
            true,
            false,
            None,
            Policy::Patch,
        );
        assert_eq!(selected(&pre), Some("4.6.0-pre.1"));
    }

    #[test]
    fn auto_prerelease_still_requires_game_compatibility() {
        let d = detail(
            r#"{"releases":[
          {"modversion":"2.0.0-rc.1","modidstr":"x","tags":["1.23.0-rc.1"]},
          {"modversion":"3.0.0-rc.1","modidstr":"x","tags":["1.23.0-rc.2"]}
        ]}"#,
        );
        let target = "1.23.0-rc.1";
        let allow = crate::config::Prerelease::Auto.allows(target).unwrap();
        let plan = select_install("x", None, &d, target, allow, false, None, Policy::Strict);
        assert_eq!(selected(&plan), Some("2.0.0-rc.1"));
        let disabled = select_install("x", None, &d, target, false, false, None, Policy::Strict);
        assert_eq!(disabled.status, Status::PrereleaseSkipped);
    }

    #[test]
    fn fresh_install_and_explicit_version_use_update_policy() {
        let d = detail(
            r#"{"releases":[
            {"modversion":"1.0","modidstr":"x","tags":["1.22.8"]},
            {"modversion":"2.0","modidstr":"x","tags":["1.22.8"]},
            {"modversion":"3.0","modidstr":"x","tags":["1.22.7"]}
        ]}"#,
        );
        let fresh = select_install(
            "x",
            None,
            &d,
            "1.22.8",
            false,
            false,
            Some("1.0"),
            Policy::Strict,
        );
        assert_eq!(fresh.status, Status::UpdateAvailable);
        assert_eq!(selected(&fresh), Some("1.0"));
        let installed = local("x", "2.0");
        let downgrade = select_install(
            "x",
            Some(&installed),
            &d,
            "1.22.8",
            false,
            false,
            Some("1.0"),
            Policy::Strict,
        );
        assert_ne!(downgrade.status, Status::UpdateAvailable);
        let equal = select_install(
            "x",
            Some(&installed),
            &d,
            "1.22.8",
            false,
            false,
            Some("2.0"),
            Policy::Strict,
        );
        assert_eq!(equal.status, Status::UpToDate);
        let incompatible = select_install(
            "x",
            None,
            &d,
            "1.22.8",
            false,
            false,
            Some("3.0"),
            Policy::Strict,
        );
        assert_eq!(incompatible.status, Status::NoCompatibleRelease);
    }

    #[test]
    fn prereleases_downgrades_and_malformed() {
        let m = local("x", "1.14.3");
        let d = detail(
            r#"{"releases":[{"modversion":"2.0.0-rc.2","tags":["1.22.8"]},{"modversion":"1.10.0","tags":["1.22.8"]}]}"#,
        );
        let p = select(&m, &d, "1.22.8", false, false, None, Policy::Strict);
        assert_eq!(p.status, Status::PrereleaseSkipped);
        assert_eq!(selected(&p), Some("2.0.0-rc.2"));
        assert_eq!(
            select(&m, &d, "1.22.8", true, false, None, Policy::Strict).status,
            Status::UpdateAvailable
        );
        let old = detail(r#"{"releases":[{"modversion":"1.0.0","tags":["1.22.8"]}]}"#);
        let p = select(&m, &old, "1.22.8", false, false, None, Policy::Strict);
        assert_eq!(p.status, Status::UpToDate);
        assert!(p.selected.is_none());
        let invalid = detail(r#"{"releases":[{"modversion":"latest","tags":["1.22.8"]}]}"#);
        assert_eq!(
            select(&m, &invalid, "1.22.8", false, false, None, Policy::Strict).status,
            Status::UnknownOrdering
        );
        let missing = detail(r#"{"releases":[{"modversion":"2.0","tags":null}]}"#);
        assert_eq!(
            select(&m, &missing, "1.22.8", false, false, None, Policy::Strict).status,
            Status::UnknownOrdering
        );
    }

    #[test]
    fn plan_pins_unpublished_ambiguous_and_partial_errors() {
        let mods = vec![
            local("pinned", "1.0"),
            local("unpublished", "1.0"),
            local("ambiguous", "1.0"),
            local("failure", "1.0"),
            local("ok", "1.0"),
        ];
        let catalog = catalog(
            r#"[
            {"modid":1,"modidstrs":["ambiguous"]},{"modid":2,"modidstrs":["ambiguous"]},
            {"modid":3,"modidstrs":["failure"]},{"modid":4,"modidstrs":["ok"]}
        ]"#,
        );
        let plans = plan(
            &mods,
            &catalog,
            "1.22.8",
            &["PINNED".into()],
            false,
            Policy::Strict,
            |id| {
                if id == 3 {
                    Err("network failure".into())
                } else {
                    Ok(detail(
                        r#"{"releases":[{"modversion":"2.0","tags":["1.22.8"]}]}"#,
                    ))
                }
            },
        );
        assert_eq!(
            plans.iter().map(|p| &p.status).collect::<Vec<_>>(),
            vec![
                &Status::Pinned,
                &Status::NotFound,
                &Status::Ambiguous,
                &Status::Error,
                &Status::UpdateAvailable
            ]
        );
    }

    #[test]
    fn dependencies_and_unknown_identity() {
        let mut m = local("x", "1.0");
        m.metadata.dependencies = Some(
            [
                ("missing".into(), "1.0".into()),
                ("game".into(), "1.23.0".into()),
                ("other".into(), "2.0".into()),
            ]
            .into(),
        );
        let mods = vec![m, local("other", "1.0")];
        let plans = plan(
            &mods,
            &[],
            "1.22.8",
            &[],
            false,
            Policy::Strict,
            |_| unreachable!(),
        );
        assert!(
            plans[0]
                .diagnostics
                .iter()
                .any(|s| s.contains("missing dependency"))
        );
        assert!(
            plans[0]
                .diagnostics
                .iter()
                .any(|s| s.contains("game requires"))
        );
        assert!(
            plans[0]
                .diagnostics
                .iter()
                .any(|s| s.contains("other requires"))
        );
        let d = detail(r#"{"releases":[{"modversion":"2.0","tags":["1.22.8"]}]}"#);
        assert_eq!(
            select(&mods[0], &d, "1.22.8", false, true, None, Policy::Strict).status,
            Status::UnknownOrdering
        );
    }

    #[test]
    fn unpacked_mods_are_skipped_without_details_and_still_satisfy_dependencies() {
        let mut dev = local("devlib", "1.2");
        dev.source = Source::Directory;
        let mut published = local("published", "1.0");
        published.metadata.dependencies = Some([("devlib".into(), "1.0".into())].into());
        let unpublished_zip = local("unpublished", "1.0");
        let catalog = catalog(
            r#"[
          {"modid":1,"modidstrs":["devlib"]},
          {"modid":2,"modidstrs":["published"]}
        ]"#,
        );
        let mut calls = Vec::new();
        let plans = plan(
            &[dev, published, unpublished_zip],
            &catalog,
            "1.22.8",
            &["devlib".into()],
            false,
            Policy::Strict,
            |id| {
                calls.push(id);
                Ok(detail(
                    r#"{"releases":[{"modversion":"2.0","tags":["1.22.8"]}]}"#,
                ))
            },
        );
        assert_eq!(calls, vec![2]);
        assert_eq!(plans[0].status, Status::LocalSkipped);
        assert_eq!(plans[0].status.label(), "Local mod (skipped)");
        assert_eq!(plans[1].status, Status::UpdateAvailable);
        assert!(
            !plans[1]
                .diagnostics
                .iter()
                .any(|d| d.contains("dependency devlib"))
        );
        assert_eq!(plans[2].status, Status::NotFound);
    }

    #[test]
    fn unpacked_mod_still_participates_in_duplicate_detection() {
        let mut dev = local("same", "1.0");
        dev.source = Source::Directory;
        let archive = local("same", "2.0");
        let plans = plan(
            &[dev, archive],
            &[],
            "1.22.8",
            &[],
            false,
            Policy::Strict,
            |_| panic!("no remote lookup expected"),
        );
        assert_eq!(plans[0].status, Status::LocalSkipped);
        assert!(
            plans[0]
                .diagnostics
                .iter()
                .any(|d| d.contains("multiple installed"))
        );
        assert_eq!(plans[1].status, Status::Ambiguous);
    }
}
