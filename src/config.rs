use crate::compat::Policy;
use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub mods_dir: Option<PathBuf>,
    pub game_version: Option<String>,
    pub game_dir: Option<PathBuf>,
    pub pinned_mods: Vec<String>,
    pub allow_prerelease: Prerelease,
    pub compatibility: Policy,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Prerelease {
    Auto,
    Always,
    #[default]
    Never,
}

impl<'de> Deserialize<'de> for Prerelease {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Bool(bool),
            Text(String),
        }
        match Input::deserialize(d)? {
            Input::Bool(true) => Ok(Self::Always),
            Input::Bool(false) => Ok(Self::Never),
            Input::Text(s) => match s.as_str() {
                "auto" => Ok(Self::Auto),
                "always" => Ok(Self::Always),
                "never" => Ok(Self::Never),
                _ => Err(serde::de::Error::custom(
                    "expected auto, always, never, true, or false",
                )),
            },
        }
    }
}

impl std::fmt::Display for Prerelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        })
    }
}

impl Prerelease {
    pub fn allows(self, target: &str) -> Result<bool> {
        let pre = crate::version::is_prerelease(target)
            .with_context(|| format!("unsupported target game version {target:?}"))?;
        Ok(match self {
            Self::Auto => pre,
            Self::Always => true,
            Self::Never => false,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Target {
    pub version: String,
    pub source: String,
}

impl Config {
    pub fn resolve_target(&self, cli_version: Option<&str>) -> Result<Target> {
        let (version, source) = if let Some(version) = cli_version {
            (version.to_owned(), "CLI override".to_owned())
        } else if let Some(version) = self.game_version.as_deref() {
            if version == "auto" {
                let dir = self.game_dir.as_deref().context("game_version is auto but game_dir is not configured; run vsmod init or set game_dir")?;
                let detected = crate::detect::detect(dir)
                    .context("automatic game version detection failed")?;
                (
                    detected.version,
                    format!("automatic: asset marker {}", detected.marker.display()),
                )
            } else {
                (version.to_owned(), "configuration".to_owned())
            }
        } else {
            anyhow::bail!(
                "target game version is not configured; set game_version or pass --game-version"
            );
        };
        anyhow::ensure!(
            crate::version::is_prerelease(&version).is_some(),
            "unsupported target game version {version:?}"
        );
        Ok(Target { version, source })
    }
    pub fn path() -> Result<PathBuf> {
        let base = BaseDirs::new().context("cannot determine XDG configuration directory")?;
        Ok(base.config_dir().join("vsmod/config.toml"))
    }
    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text)
                .with_context(|| format!("invalid configuration in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn with_overrides(
        mut self,
        mods_dir: Option<PathBuf>,
        game_version: Option<String>,
    ) -> Self {
        if mods_dir.is_some() {
            self.mods_dir = mods_dir;
        }
        if game_version.is_some() {
            self.game_version = game_version;
        }
        self
    }
}

/// Preserve unrelated keys and reject concurrent changes or symlink replacement.
pub fn modify(
    path: &Path,
    change: impl FnOnce(&mut toml::map::Map<String, toml::Value>) -> Result<()>,
) -> Result<()> {
    modify_expected(path, None, change)
}

pub fn modify_expected(
    path: &Path,
    expected_existing: Option<bool>,
    change: impl FnOnce(&mut toml::map::Map<String, toml::Value>) -> Result<()>,
) -> Result<()> {
    let prior = match fs::symlink_metadata(path) {
        Ok(meta) => {
            anyhow::ensure!(
                meta.file_type().is_file(),
                "configuration must be a regular file"
            );
            Some(fs::read_to_string(path)?)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(
        expected_existing.is_none_or(|expected| expected == prior.is_some()),
        "configuration existence changed; retry without overwriting"
    );
    let mut value: toml::Value = match &prior {
        Some(text) => {
            toml::from_str(text).context("invalid configuration; refusing to overwrite it")?
        }
        None => toml::Value::Table(Default::default()),
    };
    let original_value = value.clone();
    let table = value
        .as_table_mut()
        .context("configuration must be a TOML table")?;
    change(table)?;
    if value == original_value {
        return Ok(());
    }
    let contents = toml::to_string_pretty(&value)?;
    let parent = path.parent().context("invalid configuration path")?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    match prior {
        None => {
            temp.persist_noclobber(path)
                .context("configuration appeared while saving; refusing overwrite")?;
        }
        Some(original) => {
            anyhow::ensure!(
                fs::symlink_metadata(path)?.file_type().is_file()
                    && fs::read_to_string(path)? == original,
                "configuration changed while saving; retry"
            );
            temp.persist(path).context("cannot replace configuration")?;
        }
    }
    Ok(())
}

pub fn set_pins(path: &Path, id: &str, pin: bool) -> Result<bool> {
    let mut changed = false;
    modify(path, |table| {
        let mut pins: Vec<String> = table
            .get("pinned_mods")
            .cloned()
            .map(toml::Value::try_into)
            .transpose()?
            .unwrap_or_default();
        let exists = pins.iter().any(|p| p.eq_ignore_ascii_case(id));
        if pin && !exists {
            pins.push(id.to_owned());
            changed = true;
        }
        if !pin && exists {
            pins.retain(|p| !p.eq_ignore_ascii_case(id));
            changed = true;
        }
        if changed {
            table.insert(
                "pinned_mods".into(),
                toml::Value::Array(pins.into_iter().map(toml::Value::String).collect()),
            );
        }
        Ok(())
    })?;
    Ok(changed)
}

pub fn initialize_file(
    path: &Path,
    mods_dir: &Path,
    target: &str,
    policy: Policy,
    prerelease: Prerelease,
    game_dir: Option<&Path>,
    expected_existing: bool,
) -> Result<()> {
    anyhow::ensure!(
        mods_dir.is_dir(),
        "mods directory does not exist or is not a directory: {}",
        mods_dir.display()
    );
    anyhow::ensure!(
        target == "auto" || crate::version::is_prerelease(target).is_some(),
        "invalid game version: {target:?}"
    );
    let dir = mods_dir
        .to_str()
        .context("mods directory is not valid UTF-8")?
        .to_owned();
    if target == "auto" {
        crate::detect::detect(game_dir.context("automatic mode requires a game directory")?)?;
    }
    modify_expected(path, Some(expected_existing), |table| {
        table.insert("mods_dir".into(), toml::Value::String(dir));
        table.insert(
            "game_version".into(),
            toml::Value::String(target.to_owned()),
        );
        table.insert(
            "compatibility".into(),
            toml::Value::String(policy.to_string()),
        );
        table.insert(
            "allow_prerelease".into(),
            toml::Value::String(prerelease.to_string()),
        );
        if let Some(game_dir) = game_dir {
            table.insert(
                "game_dir".into(),
                toml::Value::String(
                    game_dir
                        .to_str()
                        .context("game directory is not valid UTF-8")?
                        .to_owned(),
                ),
            );
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_defaults() {
        let config: Config = toml::from_str("mods_dir = '/old'\ngame_version = '1.0'").unwrap();
        assert_eq!(config.allow_prerelease, Prerelease::Never);
        let config = config.with_overrides(Some("/new".into()), None);
        assert_eq!(config.mods_dir.unwrap(), PathBuf::from("/new"));
        assert_eq!(config.game_version.as_deref(), Some("1.0"));
        assert_eq!(config.compatibility, Policy::Strict);
    }

    #[test]
    fn saves_pins_and_preserves_unrelated_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        fs::write(
            &path,
            "game_version = '1.22.8'\npinned_mods = ['old']\nextra = 'keep'\n",
        )
        .unwrap();
        assert!(set_pins(&path, "new", true).unwrap());
        assert!(!set_pins(&path, "NEW", true).unwrap());
        assert!(set_pins(&path, "old", false).unwrap());
        let text = fs::read_to_string(&path).unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(value["extra"].as_str(), Some("keep"));
        assert_eq!(value["pinned_mods"].as_array().unwrap().len(), 1);
        assert!(modify_expected(&path, Some(false), |_| Ok(())).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn initialization_validates_and_never_silently_overwrites() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        assert!(
            initialize_file(
                &path,
                temp.path(),
                "bad",
                Policy::Patch,
                Prerelease::Auto,
                None,
                false
            )
            .is_err()
        );
        assert!(!path.exists());
        initialize_file(
            &path,
            temp.path(),
            "1.22.8",
            Policy::Patch,
            Prerelease::Auto,
            None,
            false,
        )
        .unwrap();
        let first = fs::read_to_string(&path).unwrap();
        assert!(first.contains("compatibility = \"patch\""));
        assert!(first.contains("allow_prerelease = \"auto\""));
        assert!(
            initialize_file(
                &path,
                temp.path(),
                "1.22.8",
                Policy::Strict,
                Prerelease::Never,
                None,
                false
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        set_pins(&path, "local", true).unwrap();
        initialize_file(
            &path,
            temp.path(),
            "1.22.7",
            Policy::Strict,
            Prerelease::Always,
            None,
            true,
        )
        .unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("local"));
    }

    #[test]
    fn prerelease_modes_and_legacy_booleans() {
        for (value, mode) in [
            ("true", Prerelease::Always),
            ("false", Prerelease::Never),
            ("\"auto\"", Prerelease::Auto),
            ("\"always\"", Prerelease::Always),
            ("\"never\"", Prerelease::Never),
        ] {
            let c: Config = toml::from_str(&format!("allow_prerelease = {value}")).unwrap();
            assert_eq!(c.allow_prerelease, mode);
        }
        assert!(!Prerelease::Auto.allows("1.22.8").unwrap());
        assert!(Prerelease::Auto.allows("1.23.0-pre.5").unwrap());
        assert!(Prerelease::Auto.allows("1.23.0-rc.1").unwrap());
        assert!(Prerelease::Always.allows("1.22.8").unwrap());
        assert!(!Prerelease::Never.allows("1.23.0-rc.1").unwrap());
    }

    #[test]
    fn target_precedence_and_detection_failure() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config {
            game_version: Some("auto".into()),
            game_dir: Some(dir.path().into()),
            allow_prerelease: Prerelease::Auto,
            ..Default::default()
        };
        assert!(c.resolve_target(None).is_err());
        assert_eq!(
            c.resolve_target(Some("1.23.0-rc.1")).unwrap().version,
            "1.23.0-rc.1"
        );
        let override_target = c.resolve_target(Some("1.23.0-rc.1")).unwrap();
        assert!(c.allow_prerelease.allows(&override_target.version).unwrap());
        std::fs::create_dir(dir.path().join("assets")).unwrap();
        std::fs::write(dir.path().join("VintagestoryAPI.dll"), b"fixture").unwrap();
        std::fs::write(dir.path().join("assets/version-1.22.8.txt"), b"").unwrap();
        let detected = c.resolve_target(None).unwrap();
        assert_eq!(detected.version, "1.22.8");
        assert!(!c.allow_prerelease.allows(&detected.version).unwrap());
        let fixed = Config {
            game_version: Some("1.20.0".into()),
            game_dir: Some(dir.path().into()),
            ..Default::default()
        };
        assert_eq!(fixed.resolve_target(None).unwrap().version, "1.20.0");
    }

    #[test]
    fn removing_absent_pin_does_not_create_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        assert!(!set_pins(&path, "missing", false).unwrap());
        assert!(!path.exists());
    }
}
