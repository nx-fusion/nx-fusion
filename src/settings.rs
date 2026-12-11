//! Tiny persistent settings store (~/.config/nx-fusion/settings.json,
//! %APPDATA%\nx-fusion\settings.json, ...).
//!
//! Only paths and toggles are stored; no keys, no game data.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Folder that will contain the auto-named merged folder.
    pub out_parent: String,
    /// Temporary work folder. Empty = the OS temp folder.
    pub work_dir: String,
    pub nstool: String,
    pub keys: String,
    pub atmosphere: bool,
    pub separate_addons: bool,
    pub zip: bool,
    #[serde(default = "yes")]
    pub verify: bool,
    pub keep_temp: bool,
    pub force: bool,
    #[serde(default = "yes")]
    pub auto_name: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            out_parent: String::new(),
            work_dir: String::new(),
            nstool: String::new(),
            keys: String::new(),
            atmosphere: false,
            separate_addons: false,
            zip: false,
            verify: true,
            keep_temp: false,
            force: false,
            auto_name: true,
        }
    }
}

pub fn config_dir() -> PathBuf {
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("nx-fusion");
        }
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("nx-fusion");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("nx-fusion");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".config").join("nx-fusion");
    }
    PathBuf::from(".nx-fusion")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load() -> Settings {
    let path = settings_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return Settings::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save(settings: &Settings) {
    let path = settings_path();
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_string_pretty(settings) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// Root of the tools this app downloads (nstool).
pub fn tools_dir() -> PathBuf {
    config_dir().join("tools")
}

pub fn default_work_dir() -> PathBuf {
    std::env::temp_dir()
}
