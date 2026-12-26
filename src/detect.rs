//! Read the asset marker shipped with Vintage Story; never execute the game.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub version: String,
    pub marker: PathBuf,
}

fn valid_game_version(version: &str) -> bool {
    let (core, suffix) = version
        .split_once('-')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    let parts: Vec<_> = core.split('.').collect();
    if parts.len() != 3
        || parts.iter().any(|s| {
            s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.parse::<u64>().is_err()
        })
    {
        return false;
    }
    match suffix {
        None => true,
        Some(s) => s
            .strip_prefix("pre.")
            .or_else(|| s.strip_prefix("rc."))
            .is_some_and(|n| {
                !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u64>().is_ok()
            }),
    }
}

pub fn detect(game_dir: &Path) -> Result<Detected> {
    let api = game_dir.join("VintagestoryAPI.dll");
    ensure!(
        api.is_file(),
        "no VintagestoryAPI.dll in {}; set game_dir to the game installation directory",
        game_dir.display()
    );
    let assets = game_dir.join("assets");
    let mut markers = Vec::new();
    for entry in fs::read_dir(&assets)
        .with_context(|| format!("cannot read game assets in {}", assets.display()))?
    {
        let entry = entry.context("cannot read game asset entry")?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("version-") && name.ends_with(".txt") {
            ensure!(
                entry.file_type()?.is_file(),
                "version marker is not a regular file: {}",
                entry.path().display()
            );
            let version = &name["version-".len()..name.len() - ".txt".len()];
            ensure!(
                valid_game_version(version),
                "invalid game version marker: {}",
                entry.path().display()
            );
            markers.push(Detected {
                version: version.to_owned(),
                marker: entry.path(),
            });
        }
    }
    match markers.as_slice() {
        [marker] => Ok(marker.clone()),
        [] => bail!(
            "no assets/version-<version>.txt marker in {}; set a fixed game_version if this installation lacks a marker",
            game_dir.display()
        ),
        _ => {
            let paths = markers
                .iter()
                .map(|m| m.marker.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "multiple game version markers found: {paths}; inspect the installation or configure a fixed version"
            )
        }
    }
}

pub fn likely_dirs() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(base) = directories::BaseDirs::new() {
        paths.push(base.home_dir().join(".local/share/vintagestory"));
        paths.push(base.home_dir().join(".local/share/flatpak/app/at.vintagestory.VintageStory/current/active/files/extra/vintagestory"));
    }
    paths.push(PathBuf::from("/opt/vintagestory"));
    paths.push(PathBuf::from("/opt/vintagestory-unstable"));
    paths.push(PathBuf::from(
        "/var/lib/flatpak/app/at.vintagestory.VintageStory/current/active/files/extra/vintagestory",
    ));
    if let Some(appdata) = std::env::var_os("APPDATA") {
        paths.push(PathBuf::from(appdata).join("Vintagestory"));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    fn installation() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("assets")).unwrap();
        fs::write(dir.path().join("VintagestoryAPI.dll"), b"fixture").unwrap();
        dir
    }
    #[test]
    fn stable_preview_and_candidate() {
        for version in ["1.22.8", "1.23.0-pre.5", "1.23.0-rc.2"] {
            let dir = installation();
            fs::write(
                dir.path()
                    .join("assets")
                    .join(format!("version-{version}.txt")),
                b"",
            )
            .unwrap();
            assert_eq!(detect(dir.path()).unwrap().version, version);
        }
    }
    #[test]
    fn rejects_missing_malformed_and_multiple() {
        let dir = installation();
        assert!(detect(dir.path()).is_err());
        fs::write(dir.path().join("assets/version-bad.txt"), b"").unwrap();
        assert!(detect(dir.path()).is_err());
        fs::remove_file(dir.path().join("assets/version-bad.txt")).unwrap();
        fs::write(dir.path().join("assets/version-1.22.7.txt"), b"").unwrap();
        fs::write(dir.path().join("assets/version-1.22.8.txt"), b"").unwrap();
        assert!(detect(dir.path()).is_err());
        assert!(detect(&dir.path().join("missing")).is_err());
    }
}
