//! Staged installation and best-effort recovery. No extraction is performed.
use crate::{
    api::Release,
    local::{self, LocalMod, Metadata},
    version,
};
use anyhow::{Context, Result, bail, ensure};
use directories::BaseDirs;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use zip::ZipArchive;

const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_EXPANDED: u64 = 1024 * 1024 * 1024;

#[derive(Debug)]
pub struct Change {
    pub id: String,
    pub release: Release,
    pub previous: Option<PathBuf>,
}

fn safe_filename(name: &str) -> Result<&str> {
    ensure!(
        !name.is_empty()
            && !name
                .chars()
                .any(|c| c.is_control() || c == '\\' || c == '/'),
        "unsafe archive filename: {name:?}"
    );
    ensure!(
        matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        ),
        "unsafe archive filename: {name:?}"
    );
    ensure!(
        Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip")),
        "release is not a ZIP archive: {name}"
    );
    Ok(name)
}

fn regular(path: &Path) -> Result<()> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("cannot inspect {}", path.display()))?;
    ensure!(
        metadata.file_type().is_file(),
        "not a regular file (or is a symlink): {}",
        path.display()
    );
    Ok(())
}

pub fn validate_plan(dir: &Path, changes: &[Change]) -> Result<()> {
    ensure!(!changes.is_empty(), "no changes to apply");
    let mut destinations = HashSet::new();
    let mut old_paths = HashSet::new();
    for c in changes {
        ensure!(
            !["game", "survival", "creative"]
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&c.id)),
            "cannot install or replace a bundled core component: {}",
            c.id
        );
        let name = safe_filename(
            c.release
                .filename
                .as_deref()
                .context("release has no filename")?,
        )?;
        ensure!(c.release.mainfile.is_some(), "release has no download URL");
        ensure!(c.release.modversion.is_some(), "release has no mod version");
        let dest = dir.join(name);
        ensure!(
            destinations.insert(dest.clone()),
            "multiple releases target {}",
            dest.display()
        );
        if let Some(old) = &c.previous {
            ensure!(
                old.parent() == Some(dir),
                "existing mod is outside the mods directory"
            );
            regular(old)?;
            ensure!(
                old_paths.insert(old.clone()),
                "duplicate existing source {}",
                old.display()
            );
        }
        if fs::symlink_metadata(&dest).is_ok() && c.previous.as_ref() != Some(&dest) {
            bail!("destination already exists: {}", dest.display());
        }
    }
    for dest in &destinations {
        if old_paths.contains(dest)
            && !changes.iter().any(|c| {
                c.previous.as_ref() == Some(dest)
                    && c.release
                        .filename
                        .as_deref()
                        .is_some_and(|s| dir.join(s) == *dest)
            })
        {
            bail!(
                "destination overlaps another mod's source: {}",
                dest.display()
            );
        }
    }
    Ok(())
}

fn validate_archive(path: &Path, id: &str, expected: &str) -> Result<Metadata> {
    let mut zip = ZipArchive::new(File::open(path)?).context("invalid ZIP archive")?;
    let mut total = 0u64;
    let mut metadata = None;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).context("cannot read ZIP entry")?;
        let size = entry.size();
        let is_metadata = entry.name() == "modinfo.json";
        total = total
            .checked_add(entry.size())
            .context("ZIP size overflow")?;
        ensure!(total <= MAX_EXPANDED, "ZIP expanded size exceeds limit");
        let mut bounded = entry.take(size + 1);
        if is_metadata {
            ensure!(
                metadata.is_none(),
                "ZIP has multiple root modinfo.json entries"
            );
            metadata = Some(local::parse_metadata(&mut bounded)?);
        }
        // Reading every entry to EOF verifies decompression and CRC.
        io::copy(&mut bounded, &mut io::sink()).context("ZIP integrity check failed")?;
        ensure!(
            size + 1 - bounded.limit() == size,
            "ZIP entry size mismatch"
        );
    }
    let metadata = metadata.context("ZIP has no root modinfo.json")?;
    ensure!(
        metadata
            .modid
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(id)),
        "archive mod ID does not match {id}"
    );
    ensure!(
        metadata.version.as_deref() == Some(expected),
        "archive version does not match {expected}"
    );
    Ok(metadata)
}

fn validate_dependencies(
    installed: &[LocalMod],
    changes: &[Change],
    candidates: &[Metadata],
    target: &str,
) -> Result<()> {
    let replaced: HashSet<_> = changes.iter().filter_map(|c| c.previous.as_ref()).collect();
    let mut projected: HashMap<String, &Metadata> = HashMap::new();
    for m in installed.iter().filter(|m| !replaced.contains(&m.path)) {
        let id = m
            .metadata
            .modid
            .as_deref()
            .context("installed mod has no ID; cannot safely validate dependencies")?
            .to_lowercase();
        ensure!(
            !["game", "survival", "creative"].contains(&id.as_str()),
            "installed mod conflicts with core component ID: {id}"
        );
        ensure!(
            projected.insert(id.clone(), &m.metadata).is_none(),
            "duplicate installed mod ID: {id}"
        );
    }
    for m in candidates {
        let id = m
            .modid
            .as_deref()
            .context("candidate has no ID")?
            .to_lowercase();
        ensure!(
            projected.insert(id.clone(), m).is_none(),
            "duplicate projected mod ID: {id}"
        );
    }
    for (id, m) in &projected {
        for (dependency, requirement) in m.dependencies.as_ref().into_iter().flatten() {
            let dep = dependency.to_lowercase();
            let builtin = ["game", "survival", "creative"].contains(&dep.as_str());
            let dependency_mod = if builtin {
                None
            } else {
                Some(
                    projected
                        .get(&dep)
                        .with_context(|| format!("{id}: missing dependency {dependency}"))?,
                )
            };
            if requirement.trim().is_empty() {
                continue;
            }
            let actual = match dependency_mod {
                Some(m) => m
                    .version
                    .as_deref()
                    .with_context(|| format!("{id}: dependency {dependency} has no version"))?,
                None => target,
            };
            match version::compare(actual, requirement) {
                Some(Ordering::Less) => {
                    bail!("{id}: dependency {dependency} requires at least {requirement}")
                }
                Some(_) => {}
                None => bail!(
                    "{id}: cannot validate dependency {dependency} version requirement {requirement:?}"
                ),
            }
        }
    }
    Ok(())
}

fn same_contents(a: &Path, b: &Path) -> Result<bool> {
    regular(a)?;
    regular(b)?;
    let mut a = File::open(a)?;
    let mut b = File::open(b)?;
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut left = [0; 65536];
    let mut right = [0; 65536];
    loop {
        let n = a.read(&mut left)?;
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn resolve_future_path(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_absolute(), "XDG data path must be absolute");
    ensure!(
        !path.components().any(|c| matches!(c, Component::ParentDir)),
        "XDG data path must not contain parent traversal"
    );
    let mut existing = path.to_path_buf();
    let mut suffix = Vec::new();
    while !existing.exists() {
        suffix.push(
            existing
                .file_name()
                .context("cannot resolve XDG data path")?
                .to_owned(),
        );
        ensure!(existing.pop(), "cannot resolve XDG data path");
    }
    let mut resolved = existing.canonicalize()?;
    for part in suffix.iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// The download closure enables offline tests; it must create the supplied path.
pub fn execute<F>(
    dir: &Path,
    changes: &[Change],
    installed: &[LocalMod],
    target: &str,
    data_dir: &Path,
    download: F,
) -> Result<PathBuf>
where
    F: FnMut(&str, &Path) -> Result<()>,
{
    execute_with_hook(dir, changes, installed, target, data_dir, download, |_| {
        Ok(())
    })
}

fn execute_with_hook<F, H>(
    dir: &Path,
    changes: &[Change],
    installed: &[LocalMod],
    target: &str,
    data_dir: &Path,
    mut download: F,
    mut after_publish: H,
) -> Result<PathBuf>
where
    F: FnMut(&str, &Path) -> Result<()>,
    H: FnMut(usize) -> Result<()>,
{
    validate_plan(dir, changes)?;
    for change in changes {
        if let Some(old) = &change.previous {
            ensure!(
                installed.iter().any(|m| &m.path == old
                    && m.metadata
                        .modid
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&change.id))),
                "replacement source is not the discovered mod: {}",
                old.display()
            );
        }
    }
    let stage = tempfile::Builder::new()
        .prefix(".vsmod-stage-")
        .tempdir_in(dir)
        .context("cannot create staging directory in Mods")?;
    let mut candidates = Vec::new();
    for (i, c) in changes.iter().enumerate() {
        let staged = stage.path().join(format!("candidate-{i}.zip"));
        download(c.release.mainfile.as_deref().unwrap(), &staged)
            .with_context(|| format!("failed to download {}", c.id))?;
        regular(&staged)?;
        ensure!(
            fs::metadata(&staged)?.len() <= MAX_DOWNLOAD,
            "download exceeds size limit"
        );
        candidates.push(validate_archive(
            &staged,
            &c.id,
            c.release.modversion.as_deref().unwrap(),
        )?);
        fs::copy(&staged, stage.path().join(format!("verified-{i}.zip")))?;
    }
    validate_dependencies(installed, changes, &candidates, target)?;
    validate_plan(dir, changes)?;
    let root = data_dir.join("vsmod/backups");
    let canonical_mods = dir
        .canonicalize()
        .context("cannot resolve Mods directory")?;
    ensure!(
        !resolve_future_path(&root)?.starts_with(&canonical_mods),
        "backup directory must be outside Mods"
    );
    fs::create_dir_all(&root)
        .with_context(|| format!("cannot create backup directory {}", root.display()))?;
    ensure!(
        !root.canonicalize()?.starts_with(&canonical_mods),
        "backup directory must be outside Mods"
    );
    let backup = tempfile::Builder::new()
        .prefix("operation-")
        .tempdir_in(&root)?
        .keep();
    let backup_result = (|| -> Result<()> {
        let mut manifest = File::create(backup.join("manifest.json"))?;
        let mut records = Vec::new();
        for c in changes {
            if let Some(old) = &c.previous {
                regular(old)?;
                let name = old.file_name().context("invalid original filename")?;
                let saved = backup.join(name);
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&saved)?;
                io::copy(&mut File::open(old)?, &mut output)?;
                output.sync_all()?;
                ensure!(
                    same_contents(old, &saved)?,
                    "source changed during backup: {}",
                    old.display()
                );
                records.push(serde_json::json!({"original": old, "backup": saved, "installed": dir.join(c.release.filename.as_deref().unwrap())}));
            } else {
                records.push(serde_json::json!({"original": null, "backup": null, "installed": dir.join(c.release.filename.as_deref().unwrap())}));
            }
        }
        serde_json::to_writer_pretty(&mut manifest, &records)?;
        writeln!(manifest)?;
        manifest.sync_all()?;
        Ok(())
    })();
    backup_result.with_context(|| {
        format!(
            "backup preparation failed; partial backup: {}",
            backup.display()
        )
    })?;
    // Check the entire plan again before moving the first original.
    let preflight = (|| -> Result<()> {
        let current = local::discover(dir)?;
        ensure!(
            current.warnings.is_empty(),
            "installed mod discovery failed after staging"
        );
        ensure!(
            current.mods.len() == installed.len()
                && current
                    .mods
                    .iter()
                    .zip(installed)
                    .all(|(a, b)| a.path == b.path
                        && a.metadata == b.metadata
                        && a.source == b.source),
            "installed mod set changed during staging; retry the operation"
        );
        validate_plan(dir, changes)?;
        for c in changes {
            if let Some(old) = &c.previous {
                ensure!(
                    same_contents(old, &backup.join(old.file_name().unwrap()))?,
                    "source changed after backup: {}",
                    old.display()
                );
            }
        }
        Ok(())
    })();
    preflight
        .with_context(|| format!("pre-application check failed; backup: {}", backup.display()))?;
    let mut moved = vec![false; changes.len()];
    let mut published = vec![false; changes.len()];
    let apply = (|| -> Result<()> {
        for (i, c) in changes.iter().enumerate() {
            if let Some(old) = &c.previous {
                ensure!(
                    same_contents(old, &backup.join(old.file_name().unwrap()))?,
                    "source changed before replacement: {}",
                    old.display()
                );
                fs::rename(old, stage.path().join(format!("original-{i}.zip")))?;
                moved[i] = true;
                ensure!(
                    same_contents(
                        &stage.path().join(format!("original-{i}.zip")),
                        &backup.join(old.file_name().unwrap())
                    )?,
                    "source changed during replacement: {}",
                    old.display()
                );
            }
            let dest = dir.join(c.release.filename.as_deref().unwrap());
            // Hard-linking a staged file fails if any destination exists, unlike rename.
            fs::hard_link(stage.path().join(format!("candidate-{i}.zip")), &dest).with_context(
                || {
                    format!(
                        "cannot publish {}; destination must not exist",
                        dest.display()
                    )
                },
            )?;
            published[i] = true;
            after_publish(i)?;
        }
        for (i, c) in changes.iter().enumerate() {
            let dest = dir.join(c.release.filename.as_deref().unwrap());
            ensure!(
                same_contents(&dest, &stage.path().join(format!("verified-{i}.zip")))?,
                "installed archive changed during verification: {}",
                dest.display()
            );
            validate_archive(&dest, &c.id, c.release.modversion.as_deref().unwrap())?;
            if let Some(old) = &c.previous
                && old != &dest
            {
                ensure!(!old.exists(), "old mod still exists: {}", old.display());
            }
        }
        let final_scan = local::discover(dir)?;
        ensure!(
            final_scan.warnings.is_empty(),
            "cannot verify installed mod set"
        );
        let replaced = changes.iter().filter(|c| c.previous.is_some()).count();
        ensure!(
            final_scan.mods.len() == installed.len() - replaced + changes.len(),
            "installed mod set changed during application"
        );
        for c in changes {
            let destination = dir.join(c.release.filename.as_deref().unwrap());
            ensure!(
                final_scan.mods.iter().any(|m| m.path == destination
                    && m.metadata
                        .modid
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(&c.id))
                    && m.metadata.version == c.release.modversion),
                "installed mod not found at expected path: {}",
                destination.display()
            );
        }
        validate_dependencies(&final_scan.mods, &[], &[], target)?;
        Ok(())
    })();
    if let Err(error) = apply {
        let mut failures = Vec::new();
        for (i, c) in changes.iter().enumerate().rev() {
            if published[i] {
                let dest = dir.join(c.release.filename.as_deref().unwrap());
                match same_contents(&dest, &stage.path().join(format!("verified-{i}.zip"))) {
                    Ok(true) => {
                        if let Err(e) = fs::remove_file(&dest) {
                            failures.push(format!("remove {}: {e}", dest.display()));
                        }
                    }
                    _ => failures.push(format!("refused to remove changed {}", dest.display())),
                }
            }
            if moved[i] {
                let old = c.previous.as_ref().unwrap();
                let saved = stage.path().join(format!("original-{i}.zip"));
                match same_contents(&saved, &backup.join(old.file_name().unwrap())) {
                    Ok(true) => {
                        if let Err(e) = fs::hard_link(&saved, old) {
                            failures.push(format!("restore {}: {e}", old.display()));
                        }
                    }
                    _ => failures.push(format!("original changed during operation; retained in staging instead of restoring {}", old.display())),
                }
            }
        }
        if !failures.is_empty() {
            let stage_path = stage.keep();
            bail!(
                "operation failed: {error:#}; rollback incomplete: {}; backups: {}; staging: {}",
                failures.join("; "),
                backup.display(),
                stage_path.display()
            );
        }
        bail!(
            "operation failed: {error:#}; rollback completed; backups: {}",
            backup.display()
        );
    }
    Ok(backup)
}

pub fn download(url: &str, path: &Path) -> Result<()> {
    let url = url::Url::parse(url).context("invalid download URL")?;
    ensure!(url.scheme() == "https", "download URL must use HTTPS");
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("vsmod/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || attempt.url().scheme() != "https" {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    let mut response = client.get(url).send()?.error_for_status()?;
    ensure!(
        response.status().is_success(),
        "download returned HTTP {}",
        response.status()
    );
    ensure!(
        response.content_length().is_none_or(|n| n <= MAX_DOWNLOAD),
        "download too large"
    );
    let expected = response.content_length();
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = io::copy(&mut response.by_ref().take(MAX_DOWNLOAD + 1), &mut file)?;
    ensure!(written <= MAX_DOWNLOAD, "download too large");
    ensure!(expected.is_none_or(|n| n == written), "incomplete download");
    file.sync_all()?;
    Ok(())
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(BaseDirs::new()
        .context("cannot determine XDG data directory")?
        .data_dir()
        .to_path_buf())
}

pub fn validate_removal<'a>(
    mods: &'a [LocalMod],
    reference: &str,
    pins: &[String],
) -> Result<&'a LocalMod> {
    let mut ids = HashSet::new();
    for entry in mods {
        let id = entry
            .metadata
            .modid
            .as_deref()
            .filter(|id| !id.is_empty())
            .context("cannot check dependencies: an installed mod has no ID")?;
        ensure!(
            ids.insert(id.to_lowercase()),
            "duplicate installed mod ID: {id}"
        );
    }
    let matches: Vec<_> = mods
        .iter()
        .filter(|m| {
            m.metadata
                .modid
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(reference))
                || m.metadata
                    .name
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(reference))
        })
        .collect();
    let m = match matches.as_slice() {
        [m] => *m,
        [] => bail!("installed mod not found: {reference}"),
        _ => bail!("ambiguous installed mod: {reference}"),
    };
    let id = m
        .metadata
        .modid
        .as_deref()
        .filter(|s| !s.is_empty())
        .context("installed mod has no ID")?;
    ensure!(
        !pins.iter().any(|p| p.eq_ignore_ascii_case(id)),
        "{id} is pinned"
    );
    ensure!(
        mods.iter()
            .filter(|other| other
                .metadata
                .modid
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(id)))
            .count()
            == 1,
        "duplicate installed mod ID: {id}"
    );
    regular(&m.path).context("unpacked mods and symlinks cannot be removed")?;
    ensure!(
        m.path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip")),
        "only ZIP archives can be removed"
    );
    for other in mods.iter().filter(|other| other.path != m.path) {
        ensure!(
            other
                .metadata
                .modid
                .as_deref()
                .is_some_and(|id| !id.is_empty()),
            "cannot check dependencies: an installed mod has no ID"
        );
        if other
            .metadata
            .dependencies
            .as_ref()
            .is_some_and(|deps| deps.keys().any(|dep| dep.eq_ignore_ascii_case(id)))
        {
            bail!(
                "{} depends on {id}; remove or change it first",
                other
                    .metadata
                    .name
                    .as_deref()
                    .or(other.metadata.modid.as_deref())
                    .unwrap_or("another mod")
            );
        }
    }
    Ok(m)
}

pub fn remove(
    dir: &Path,
    mods: &[LocalMod],
    reference: &str,
    pins: &[String],
    data_dir: &Path,
) -> Result<PathBuf> {
    remove_with_hook(dir, mods, reference, pins, data_dir, || Ok(()))
}

fn remove_with_hook<H: FnOnce() -> Result<()>>(
    dir: &Path,
    mods: &[LocalMod],
    reference: &str,
    pins: &[String],
    data_dir: &Path,
    hook: H,
) -> Result<PathBuf> {
    let selected = validate_removal(mods, reference, pins)?;
    ensure!(
        selected.path.parent() == Some(dir),
        "mod is outside Mods directory"
    );
    let root = data_dir.join("vsmod/backups");
    let canonical = dir.canonicalize()?;
    ensure!(
        !resolve_future_path(&root)?.starts_with(&canonical),
        "backup directory must be outside Mods"
    );
    fs::create_dir_all(&root)?;
    ensure!(
        !root.canonicalize()?.starts_with(&canonical),
        "backup directory must be outside Mods"
    );
    let backup = tempfile::Builder::new()
        .prefix("remove-")
        .tempdir_in(&root)?
        .keep();
    let saved = backup.join(selected.path.file_name().context("invalid mod filename")?);
    (|| -> Result<()> {
        let mut dest = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&saved)?;
        io::copy(&mut File::open(&selected.path)?, &mut dest)?;
        dest.sync_all()?;
        ensure!(
            same_contents(&selected.path, &saved)?,
            "mod changed during backup"
        );
        let mut manifest = File::create(backup.join("manifest.json"))?;
        serde_json::to_writer_pretty(
            &mut manifest,
            &serde_json::json!({"operation":"remove","original":selected.path,"backup":saved}),
        )?;
        manifest.sync_all()?;
        Ok(())
    })()
    .with_context(|| format!("backup failed; partial backup: {}", backup.display()))?;
    let stage = tempfile::Builder::new()
        .prefix(".vsmod-remove-")
        .tempdir_in(dir)?;
    let current = local::discover(dir)?;
    ensure!(
        current.warnings.is_empty()
            && current.mods.len() == mods.len()
            && current
                .mods
                .iter()
                .zip(mods)
                .all(|(a, b)| a.path == b.path && a.metadata == b.metadata && a.source == b.source),
        "installed mods changed; backup: {}",
        backup.display()
    );
    validate_removal(&current.mods, reference, pins)?;
    ensure!(
        same_contents(&selected.path, &saved)?,
        "mod changed after backup; backup: {}",
        backup.display()
    );
    let moved = stage.path().join("original.zip");
    fs::rename(&selected.path, &moved)
        .with_context(|| format!("cannot move mod; backup: {}", backup.display()))?;
    let result = (|| -> Result<()> {
        ensure!(same_contents(&moved, &saved)?, "mod changed during removal");
        hook()?;
        ensure!(
            fs::symlink_metadata(&selected.path).is_err(),
            "original path unexpectedly exists"
        );
        Ok(())
    })();
    if let Err(error) = result {
        let restore = same_contents(&moved, &saved).and_then(|same| {
            ensure!(same, "original changed; refusing automatic restore");
            fs::hard_link(&moved, &selected.path).context("cannot restore original")
        });
        if let Err(restore) = restore {
            let stage = stage.keep();
            bail!(
                "removal failed: {error:#}; rollback failed: {restore:#}; backup: {}; staging: {}",
                backup.display(),
                stage.display()
            );
        }
        bail!(
            "removal failed: {error:#}; rollback completed; backup: {}",
            backup.display()
        );
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(path: &Path, id: &str, version: &str, deps: serde_json::Value) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("modinfo.json", options).unwrap();
        write!(
            zip,
            "{}",
            serde_json::json!({"modid":id,"version":version,"dependencies":deps})
        )
        .unwrap();
        zip.start_file("assets/a.txt", options).unwrap();
        zip.write_all(b"fixture").unwrap();
        zip.finish().unwrap();
    }

    fn change(id: &str, version: &str, filename: &str, previous: Option<PathBuf>) -> Change {
        Change {
            id: id.into(),
            release: serde_json::from_value(serde_json::json!({
                "modversion":version, "filename":filename, "mainfile":"https://example.invalid/file.zip",
                "tags":["1.22.8"], "modidstr":id
            })).unwrap(),
            previous,
        }
    }

    fn scan(dir: &Path) -> Vec<LocalMod> {
        local::discover(dir).unwrap().mods
    }
    fn copy_fixture(source: &Path, dest: &Path) -> Result<()> {
        fs::copy(source, dest)?;
        Ok(())
    }

    #[test]
    fn fresh_install_and_replace_with_backup() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let fixture = t.path().join("fixture.zip");
        archive(
            &fixture,
            "moda",
            "1.0",
            serde_json::json!({"game":"1.22.0"}),
        );
        let first = change("moda", "1.0", "moda-1.zip", None);
        execute(&mods, &[first], &[], "1.22.8", t.path(), |_, p| {
            copy_fixture(&fixture, p)
        })
        .unwrap();
        let old = mods.join("moda-1.zip");
        assert!(old.exists());
        archive(
            &fixture,
            "moda",
            "2.0",
            serde_json::json!({"survival":"1.22.0"}),
        );
        let mods_found = scan(&mods);
        let next = change("moda", "2.0", "moda-2.zip", Some(old.clone()));
        let backup = execute(&mods, &[next], &mods_found, "1.22.8", t.path(), |_, p| {
            copy_fixture(&fixture, p)
        })
        .unwrap();
        assert!(!old.exists());
        assert!(mods.join("moda-2.zip").exists());
        assert!(backup.join("moda-1.zip").exists());
        assert!(backup.join("manifest.json").exists());
    }

    #[test]
    fn bad_archives_and_failures_preserve_original() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let old = mods.join("old.zip");
        archive(&old, "moda", "1.0", serde_json::json!({}));
        let before = fs::read(&old).unwrap();
        let fixture = t.path().join("new.zip");
        let changes = [change("moda", "2.0", "new.zip", Some(old.clone()))];
        let installed = scan(&mods);
        fs::write(&fixture, b"invalid").unwrap();
        assert!(
            execute(&mods, &changes, &installed, "1.22.8", t.path(), |_, p| {
                copy_fixture(&fixture, p)
            })
            .is_err()
        );
        archive(&fixture, "moda", "2.0", serde_json::json!({}));
        let mut corrupted = fs::read(&fixture).unwrap();
        let position = corrupted.windows(7).position(|w| w == b"fixture").unwrap();
        corrupted[position] ^= 1;
        fs::write(&fixture, corrupted).unwrap();
        assert!(
            execute(&mods, &changes, &installed, "1.22.8", t.path(), |_, p| {
                copy_fixture(&fixture, p)
            })
            .is_err()
        );
        archive(&fixture, "wrong", "2.0", serde_json::json!({}));
        assert!(
            execute(&mods, &changes, &installed, "1.22.8", t.path(), |_, p| {
                copy_fixture(&fixture, p)
            })
            .is_err()
        );
        archive(&fixture, "moda", "3.0", serde_json::json!({}));
        assert!(
            execute(&mods, &changes, &installed, "1.22.8", t.path(), |_, p| {
                copy_fixture(&fixture, p)
            })
            .is_err()
        );
        assert!(
            execute(
                &mods,
                &changes,
                &installed,
                "1.22.8",
                t.path(),
                |_, _| bail!("simulated download failure")
            )
            .is_err()
        );
        archive(&fixture, "moda", "2.0", serde_json::json!({}));
        let bad_data = t.path().join("not-a-directory");
        fs::write(&bad_data, b"file").unwrap();
        assert!(
            execute(&mods, &changes, &installed, "1.22.8", &bad_data, |_, p| {
                copy_fixture(&fixture, p)
            })
            .is_err()
        );
        assert_eq!(fs::read(&old).unwrap(), before);
        assert!(!mods.join("new.zip").exists());
    }

    #[test]
    fn projected_dependencies_and_builtins() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let a = t.path().join("a.zip");
        let b = t.path().join("b.zip");
        archive(
            &a,
            "a",
            "1.0",
            serde_json::json!({"b":"2.0", "creative":"1.22.0"}),
        );
        archive(&b, "b", "2.0", serde_json::json!({"game":"1.22.8"}));
        let changes = [
            change("a", "1.0", "a.zip", None),
            change("b", "2.0", "b.zip", None),
        ];
        assert!(
            execute(&mods, &changes[..1], &[], "1.22.8", t.path(), |_, p| {
                copy_fixture(&a, p)
            })
            .is_err()
        );
        assert!(
            execute(&mods, &changes, &[], "1.22.8", t.path(), |_, p| {
                if p.file_name().unwrap() == "candidate-0.zip" {
                    copy_fixture(&a, p)
                } else {
                    copy_fixture(&b, p)
                }
            })
            .is_ok()
        );
        assert!(mods.join("a.zip").exists() && mods.join("b.zip").exists());
    }

    #[test]
    fn unpacked_mod_satisfies_candidate_dependency() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let dev = mods.join("dev");
        fs::create_dir(&dev).unwrap();
        let info = dev.join("modinfo.json");
        fs::write(&info, r#"{"modid":"devlib","version":"1.2"}"#).unwrap();
        let before = fs::read(&info).unwrap();
        let fixture = t.path().join("candidate.zip");
        archive(&fixture, "a", "1.0", serde_json::json!({"devlib":"1.0"}));
        let changes = [change("a", "1.0", "a.zip", None)];
        execute(&mods, &changes, &scan(&mods), "1.22.8", t.path(), |_, p| {
            copy_fixture(&fixture, p)
        })
        .unwrap();
        assert_eq!(fs::read(info).unwrap(), before);
        assert!(dev.is_dir());
        assert!(mods.join("a.zip").exists());
    }

    #[test]
    fn protects_paths_and_unpacked_mods() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path();
        assert!(validate_plan(mods, &[change("a", "1", "../a.zip", None)]).is_err());
        fs::write(mods.join("collision.zip"), b"unrelated").unwrap();
        assert!(validate_plan(mods, &[change("a", "1", "collision.zip", None)]).is_err());
        let dev = mods.join("dev");
        fs::create_dir(&dev).unwrap();
        assert!(validate_plan(mods, &[change("a", "1", "new.zip", Some(dev.clone()))]).is_err());
        assert!(dev.is_dir());
    }

    #[test]
    fn backups_cannot_be_inside_mods() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let fixture = t.path().join("fixture.zip");
        archive(&fixture, "a", "1.0", serde_json::json!({}));
        let changes = [change("a", "1.0", "a.zip", None)];
        let err = execute(&mods, &changes, &[], "1.22.8", &mods, |_, p| {
            copy_fixture(&fixture, p)
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("outside Mods"));
        assert!(!mods.join("a.zip").exists());
        assert!(!mods.join("vsmod").exists());
    }

    #[test]
    fn rollback_after_partial_application() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let old = mods.join("old.zip");
        archive(&old, "a", "1.0", serde_json::json!({}));
        let bytes = fs::read(&old).unwrap();
        let fixture = t.path().join("new.zip");
        archive(&fixture, "a", "2.0", serde_json::json!({}));
        let changes = [change("a", "2.0", "new.zip", Some(old.clone()))];
        let err = execute_with_hook(
            &mods,
            &changes,
            &scan(&mods),
            "1.22.8",
            t.path(),
            |_, p| copy_fixture(&fixture, p),
            |_| bail!("simulated failure"),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("rollback completed"));
        assert_eq!(fs::read(old).unwrap(), bytes);
        assert!(!mods.join("new.zip").exists());
    }

    #[test]
    fn multi_mod_failure_restores_first_and_leaves_second_untouched() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let old_a = mods.join("old-a.zip");
        let old_b = mods.join("old-b.zip");
        archive(&old_a, "a", "1.0", serde_json::json!({}));
        archive(&old_b, "b", "1.0", serde_json::json!({}));
        let a_bytes = fs::read(&old_a).unwrap();
        let b_bytes = fs::read(&old_b).unwrap();
        let a = t.path().join("a.zip");
        let b = t.path().join("b.zip");
        archive(&a, "a", "2.0", serde_json::json!({}));
        archive(&b, "b", "2.0", serde_json::json!({}));
        let changes = [
            change("a", "2.0", "new-a.zip", Some(old_a.clone())),
            change("b", "2.0", "new-b.zip", Some(old_b.clone())),
        ];
        let result = execute_with_hook(
            &mods,
            &changes,
            &scan(&mods),
            "1.22.8",
            t.path(),
            |_, path| {
                if path.file_name().unwrap() == "candidate-0.zip" {
                    copy_fixture(&a, path)
                } else {
                    copy_fixture(&b, path)
                }
            },
            |index| {
                if index == 0 {
                    bail!("simulated second-operation failure")
                } else {
                    Ok(())
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(fs::read(old_a).unwrap(), a_bytes);
        assert_eq!(fs::read(old_b).unwrap(), b_bytes);
        assert!(!mods.join("new-a.zip").exists());
        assert!(!mods.join("new-b.zip").exists());
    }

    #[test]
    fn rollback_failure_preserves_backup_and_staging() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let old = mods.join("old.zip");
        archive(&old, "a", "1.0", serde_json::json!({}));
        let fixture = t.path().join("fixture.zip");
        archive(&fixture, "a", "2.0", serde_json::json!({}));
        let changes = [change("a", "2.0", "new.zip", Some(old.clone()))];
        let err = execute_with_hook(
            &mods,
            &changes,
            &scan(&mods),
            "1.22.8",
            t.path(),
            |_, path| copy_fixture(&fixture, path),
            |_| {
                fs::write(mods.join("new.zip"), b"changed externally")?;
                bail!("simulated failure")
            },
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("rollback incomplete"));
        assert!(old.exists());
        assert_eq!(
            fs::read(mods.join("new.zip")).unwrap(),
            b"changed externally"
        );
        assert!(fs::read_dir(&mods).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".vsmod-stage-")
        }));
        assert!(
            fs::read_dir(t.path().join("vsmod/backups"))
                .unwrap()
                .next()
                .is_some()
        );
    }

    #[test]
    fn removal_checks_dependents_pins_and_backs_up() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let a = mods.join("a.zip");
        let b = mods.join("b.zip");
        archive(&a, "a", "1.0", serde_json::json!({}));
        archive(&b, "b", "1.0", serde_json::json!({"a":"1.0"}));
        let entries = scan(&mods);
        assert!(validate_removal(&entries, "a", &[]).is_err());
        assert!(validate_removal(&entries, "b", &["b".into()]).is_err());
        let backup = remove(&mods, &entries, "b", &[], t.path()).unwrap();
        assert!(!b.exists());
        assert!(backup.join("b.zip").exists());
        assert!(backup.join("manifest.json").exists());
        assert!(a.exists());
    }

    #[test]
    fn removal_refuses_dev_mod_and_restores_after_failure() {
        let t = tempfile::tempdir().unwrap();
        let mods = t.path().join("Mods");
        fs::create_dir(&mods).unwrap();
        let dev = mods.join("dev");
        fs::create_dir(&dev).unwrap();
        fs::write(dev.join("modinfo.json"), r#"{"modid":"dev","version":"1"}"#).unwrap();
        let path = mods.join("a.zip");
        archive(&path, "a", "1.0", serde_json::json!({}));
        let original = fs::read(&path).unwrap();
        let entries = scan(&mods);
        assert!(validate_removal(&entries, "dev", &[]).is_err());
        let error = remove_with_hook(&mods, &entries, "a", &[], t.path(), || {
            bail!("simulated failure")
        })
        .unwrap_err();
        assert!(error.to_string().contains("rollback completed"));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(dev.is_dir());
    }
}
