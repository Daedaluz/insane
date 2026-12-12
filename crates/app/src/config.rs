//! inSANE's own settings, kept between runs in ~/.config/insane/settings.json: the projects
//! folder and which SANE to scan with.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// Where new projects go (and where Open looks). None: ~/Pictures/Scans.
    #[serde(default)]
    pub projects: Option<PathBuf>,
    /// "auto", "system" or "builtin". None: automatic.
    #[serde(default)]
    pub sane: Option<String>,
}

fn path() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join("insane").join("settings.json")
}

impl Config {
    /// The saved settings, or the defaults when there are none (or they cannot be read).
    pub fn load() -> Config {
        std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&p, text + "\n").map_err(|e| format!("{}: {e}", p.display()))
    }

    pub fn projects_folder(&self) -> PathBuf {
        self.projects.clone().unwrap_or_else(insane_photocraft::default_work_folder)
    }

    pub fn sane_choice(&self) -> insane_sane::Choice {
        match self.sane.as_deref() {
            Some("system") => insane_sane::Choice::System,
            Some("builtin") => insane_sane::Choice::Builtin,
            _ => insane_sane::Choice::Auto,
        }
    }

    pub fn set_sane_choice(&mut self, c: insane_sane::Choice) {
        self.sane = Some(
            match c {
                insane_sane::Choice::Auto => "auto",
                insane_sane::Choice::System => "system",
                insane_sane::Choice::Builtin => "builtin",
            }
            .into(),
        );
    }
}

/// Why `folder` cannot hold projects, if it cannot: it must be inside the home folder (PhotoCraft
/// reads only there) and be a folder that can be made.
pub fn check_projects_folder(folder: &std::path::Path) -> Result<(), String> {
    if !folder.is_absolute() {
        return Err("give the whole path, starting with /".into());
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    // The nearest existing ancestor decides (the folder itself may not exist yet).
    let existing = folder.ancestors().find(|a| a.exists()).map(canon).unwrap_or_default();
    if !existing.starts_with(canon(&home)) {
        return Err(format!("it must be inside your home folder ({}): PhotoCraft opens files only there", home.display()));
    }
    if folder.exists() && !folder.is_dir() {
        return Err("that is a file, not a folder".into());
    }
    Ok(())
}
