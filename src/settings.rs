//! What the app remembers between launches.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

const CURRENT_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Lets a later release recognize and migrate an older file.
    #[serde(default)]
    pub version: u32,
    /// Volume per app, keyed by bundle id. Apps at the unchanged volume are absent.
    #[serde(default)]
    pub volumes: BTreeMap<String, f32>,
    /// Muted apps, by the same key. An app keeps its volume while muted.
    #[serde(default)]
    pub muted: BTreeSet<String>,
    /// Whether the app shows an icon in the menu bar. With it off, the app
    /// has no visible presence until the pointer reaches the notch.
    #[serde(default = "default_show_in_menu_bar")]
    pub show_in_menu_bar: bool,
    #[serde(default)]
    pub appearance: Appearance,
}

fn default_show_in_menu_bar() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            volumes: BTreeMap::new(),
            muted: BTreeSet::new(),
            show_in_menu_bar: default_show_in_menu_bar(),
            appearance: Appearance::default(),
        }
    }
}

impl Settings {
    pub fn default_path() -> Result<PathBuf> {
        let home = std::env::var_os("HOME").context("HOME is not set")?;
        Ok(PathBuf::from(home).join("Library/Application Support/Eave/settings.json"))
    }

    /// Returns default settings if the file does not exist yet. An unreadable
    /// file is moved aside rather than overwritten by the next save.
    pub fn load(path: &Path) -> Result<Self> {
        let json = match fs::read_to_string(path) {
            Ok(json) => json,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("reading {path:?}")),
        };
        match serde_json::from_str(&json) {
            Ok(settings) => Ok(settings),
            Err(error) => {
                let backup_path = path.with_extension("corrupt.json");
                fs::rename(path, &backup_path)
                    .with_context(|| format!("moving unreadable settings to {backup_path:?}"))?;
                Err(error).with_context(|| {
                    format!("settings were unreadable and were moved to {backup_path:?}")
                })
            }
        }
    }

    /// Writes to a temporary file first, so that a crash mid-write cannot
    /// leave a truncated settings file behind.
    pub fn save(&self, path: &Path) -> Result<()> {
        let directory = path.parent().context("settings path has no directory")?;
        fs::create_dir_all(directory).with_context(|| format!("creating {directory:?}"))?;
        let temporary_path = path.with_extension("json.tmp");
        fs::write(&temporary_path, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("writing {temporary_path:?}"))?;
        fs::rename(&temporary_path, path).with_context(|| format!("replacing {path:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_path(test_name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("eave-settings-{test_name}-{}", std::process::id()));
        if directory.exists() {
            fs::remove_dir_all(&directory).ok();
        }
        directory.join("settings.json")
    }

    #[test]
    fn missing_file_loads_as_defaults() -> Result<()> {
        assert_eq!(
            Settings::load(&scratch_path("missing"))?,
            Settings::default()
        );
        Ok(())
    }

    #[test]
    fn saved_settings_load_back_unchanged() -> Result<()> {
        let path = scratch_path("roundtrip");
        let mut settings = Settings::default();
        settings.volumes.insert("com.apple.Music".into(), 0.25);
        settings.appearance = Appearance::Light;
        settings.save(&path)?;
        assert_eq!(Settings::load(&path)?, settings);
        Ok(())
    }

    #[test]
    fn settings_from_before_the_menu_bar_option_show_the_icon() -> Result<()> {
        let settings: Settings = serde_json::from_str(r#"{ "version": 1, "volumes": {} }"#)?;
        assert!(settings.show_in_menu_bar);
        Ok(())
    }

    #[test]
    fn settings_from_before_the_appearance_option_follow_the_system() -> Result<()> {
        let settings: Settings = serde_json::from_str(r#"{ "version": 1, "volumes": {} }"#)?;
        assert_eq!(settings.appearance, Appearance::System);
        Ok(())
    }

    #[test]
    fn unreadable_file_is_moved_aside_not_lost() -> Result<()> {
        let path = scratch_path("corrupt");
        fs::create_dir_all(path.parent().context("no parent")?)?;
        fs::write(&path, "{ not json")?;
        assert!(Settings::load(&path).is_err());
        assert!(!path.exists());
        assert_eq!(
            fs::read_to_string(path.with_extension("corrupt.json"))?,
            "{ not json"
        );
        Ok(())
    }
}
