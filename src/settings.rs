//! What is remembered between starts. Nothing that was said or seen is kept.

use std::{fs, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// The person agreed that the front window's text goes to Claude.
    pub agreed: bool,
    pub model: String,
    pub language: String,
    pub fine_hearing: bool,
    /// Lets the desktop skip its question about keys and pointer.
    pub token: Option<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            agreed: false,
            model: "claude-sonnet-5-6".into(),
            language: "tr".into(),
            fine_hearing: false,
            token: None,
        }
    }
}

fn base(var: &str, home: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(home))
        .join("buyur")
}
pub fn config() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config")
}
pub fn data() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}
pub fn state() -> PathBuf {
    base("XDG_STATE_HOME", ".local/state")
}

impl Settings {
    pub fn load() -> Self {
        fs::read(config().join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        fs::create_dir_all(config())?;
        let (path, part) = (
            config().join("settings.json"),
            config().join("settings.part"),
        );
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&part)?
            .write_all(&serde_json::to_vec_pretty(self)?)?;
        fs::rename(part, path)?;
        Ok(())
    }
}
