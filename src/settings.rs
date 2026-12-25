//! User settings, stored as JSON in %LOCALAPPDATA%\BackgroundRemover.

use crate::models::Id;
use crate::winutil::known_folder;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::UI::Shell::*;

pub const APP: &str = "Background Remover";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cutter {
    Ben3,
    Lucida,
}

impl Cutter {
    pub fn id(self) -> Id {
        match self {
            Cutter::Ben3 => Id::Ben3,
            Cutter::Lucida => Id::Lucida,
        }
    }
}

/// How long a model may keep its graphics memory after the last use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Keep {
    Never,
    Minute,
    TenMinutes,
}

impl Keep {
    pub fn time(self) -> Duration {
        Duration::from_secs(match self {
            Keep::Never => 0,
            Keep::Minute => 60,
            Keep::TenMinutes => 600,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folder: PathBuf,
    pub cutter: Cutter,
    /// Takes the old background's colour out of soft edges.
    pub clean_edges: bool,
    /// Cuts away the empty space around the result.
    pub trim: bool,
    /// Automatic splitting also returns the parts of parts.
    pub fine_parts: bool,
    pub keep: Keep,
    /// Run on the processor: slow, but needs no graphics memory.
    pub processor: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: known_folder(&FOLDERID_Pictures).unwrap_or_else(|| PathBuf::from("C:\\")).join(APP),
            cutter: Cutter::Ben3,
            clean_edges: true,
            trim: true,
            fine_parts: false,
            keep: Keep::Minute,
            processor: false,
        }
    }
}

pub fn data_dir() -> PathBuf {
    // Lets automated tests run next to the real installation without touching its settings.
    if let Some(p) = std::env::var_os("BACKGROUND_REMOVER_DATA") {
        return p.into();
    }
    known_folder(&FOLDERID_LocalAppData).unwrap_or_else(std::env::temp_dir).join("BackgroundRemover")
}

impl Settings {
    fn file() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        Self::load_from(&Self::file())
    }

    fn load_from(p: &Path) -> Settings {
        std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::file())
    }

    fn save_to(&self, p: &Path) -> Result<()> {
        std::fs::create_dir_all(p.parent().context("no folder")?)?;
        // Write next to the old file and swap, so a crash never leaves half a file.
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, p)?;
        Ok(())
    }
}

/// A name Windows accepts as a file name.
pub fn clean_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = t.trim_matches(['.', ' ']).chars().take(80).collect();
    let t = t.trim_end_matches(['.', ' ']).to_string();
    let device = t.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str())
        || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
    if reserved { format!("{t}_") } else { t }
}

/// A name that is not in use yet.
pub fn free_name(dir: &Path, base: &str) -> PathBuf {
    let mut p = dir.join(format!("{base}.png"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} {n}.png"));
        n += 1;
    }
    p
}

/// Files that were dragged or copied out. Other programs may read them later, so they stay for two days.
pub fn temp_dir() -> PathBuf {
    match std::env::var_os("BACKGROUND_REMOVER_DATA") {
        Some(p) => PathBuf::from(p).join("temp"),
        None => std::env::temp_dir().join("BackgroundRemover"),
    }
}

/// Deletes our own temporary files once they are older than two days.
pub fn clean_temp() {
    for e in std::fs::read_dir(temp_dir()).into_iter().flatten().flatten() {
        let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if e.file_name().to_string_lossy().starts_with("out-") && age.is_some_and(|a| a > Duration::from_secs(2 * 86_400)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_loads_and_survives_damage() {
        let dir = std::env::temp_dir().join(format!("br_settings_{}", std::process::id()));
        let p = dir.join("settings.json");
        let s = Settings { cutter: Cutter::Lucida, trim: false, keep: Keep::Never, ..Default::default() };
        s.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p), s);
        std::fs::write(&p, b"{ broken").unwrap();
        assert_eq!(Settings::load_from(&p), Settings::default());
        // Settings of an older version keep what they know.
        std::fs::write(&p, br#"{"trim": false}"#).unwrap();
        assert_eq!(Settings::load_from(&p), Settings { trim: false, ..Default::default() });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(clean_name("  a/b\\c:  d?.  "), "a b c d");
        assert_eq!(clean_name("../../x"), "x");
        assert_eq!(clean_name("con"), "con_");
        assert_eq!(clean_name("COM1.txt"), "COM1.txt_");
        assert_eq!(clean_name("???"), "");
        assert_eq!(clean_name(&"é".repeat(200)).chars().count(), 80);
    }

    #[test]
    fn free_name_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("br_names_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(free_name(&dir, "x"), b"").unwrap();
        assert_eq!(free_name(&dir, "x"), dir.join("x 2.png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
