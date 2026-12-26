use crate::compat::Policy;
use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Serialize};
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
    pub pinned_mods: Vec<String>,
    pub allow_prerelease: bool,
    pub compatibility: Policy,
}

impl Config {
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
    prerelease: bool,
    expected_existing: bool,
) -> Result<()> {
    anyhow::ensure!(
        mods_dir.is_dir(),
        "mods directory does not exist or is not a directory: {}",
        mods_dir.display()
    );
    anyhow::ensure!(
        crate::version::is_prerelease(target).is_some(),
        "invalid game version: {target:?}"
    );
    let dir = mods_dir
        .to_str()
        .context("mods directory is not valid UTF-8")?
        .to_owned();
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
        table.insert("allow_prerelease".into(), toml::Value::Boolean(prerelease));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_defaults() {
        let config: Config = toml::from_str("mods_dir = '/old'\ngame_version = '1.0'").unwrap();
        assert!(!config.allow_prerelease);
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
        assert!(initialize_file(&path, temp.path(), "bad", Policy::Patch, false, false).is_err());
        assert!(!path.exists());
        initialize_file(&path, temp.path(), "1.22.8", Policy::Patch, false, false).unwrap();
        let first = fs::read_to_string(&path).unwrap();
        assert!(first.contains("compatibility = \"patch\""));
        assert!(
            initialize_file(&path, temp.path(), "1.22.8", Policy::Strict, false, false).is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        set_pins(&path, "local", true).unwrap();
        initialize_file(&path, temp.path(), "1.22.7", Policy::Strict, true, true).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("local"));
    }

    #[test]
    fn removing_absent_pin_does_not_create_configuration() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        assert!(!set_pins(&path, "missing", false).unwrap());
        assert!(!path.exists());
    }
}
