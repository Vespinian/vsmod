use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::Deserialize;
use std::{fs, path::PathBuf};

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mods_dir: Option<PathBuf>,
    pub game_version: Option<String>,
    pub pinned_mods: Vec<String>,
    pub allow_prerelease: bool,
}

impl Config {
    pub fn load() -> Result<Self> {
        let base = BaseDirs::new().context("cannot determine XDG configuration directory")?;
        let path = base.config_dir().join("vsmod/config.toml");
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
    }
}
