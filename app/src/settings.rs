//! What the user chose, kept in `settings.json`.

use ct_core::library::write_whole;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Language to transcribe in. Empty finds it.
    pub lang: String,
    /// Names and words to expect, with commas between.
    pub names: String,
    /// What to record.
    pub from: crate::recording::From,
    /// The folder with models that other apps downloaded. Nothing: LM Studio's.
    pub models: Option<PathBuf>,
    /// The ffmpeg program. Nothing: the one that is found.
    pub ffmpeg: Option<PathBuf>,
}

impl Settings {
    /// Settings that cannot be read are the defaults.
    pub fn load(data: &Path) -> Settings {
        std::fs::read(data.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, data: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(data)?;
        write_whole(&data.join("settings.json"), &serde_json::to_vec_pretty(self)?)
    }
}

/// The folder for everything the app keeps. The old apps used the same one.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("cyber").join("cyber_transcript").join("data"));
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(data.join("cyber_transcript"))
}
