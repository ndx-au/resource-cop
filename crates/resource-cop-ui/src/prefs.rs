use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const MIN_UI_SCALE: f32 = 0.85;
pub const MAX_UI_SCALE: f32 = 2.50;
pub const DEFAULT_UI_SCALE: f32 = 1.25;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    pub ui_scale: f32,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            ui_scale: DEFAULT_UI_SCALE,
        }
    }
}

impl UiPreferences {
    pub fn clamped_scale(&self) -> f32 {
        if self.ui_scale.is_finite() {
            self.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE)
        } else {
            DEFAULT_UI_SCALE
        }
    }
}

pub fn preferences_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("resource-cop/ui-prefs.json"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".config/resource-cop/ui-prefs.json"));
        }
    }
    None
}

pub fn load_preferences() -> UiPreferences {
    let Some(path) = preferences_path() else {
        return UiPreferences::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return UiPreferences::default();
    };
    let mut prefs: UiPreferences = serde_json::from_str(&raw).unwrap_or_default();
    prefs.ui_scale = prefs.clamped_scale();
    prefs
}

pub fn save_preferences(prefs: &UiPreferences) -> Result<PathBuf, String> {
    let path = preferences_path()
        .ok_or_else(|| "cannot resolve config directory ($XDG_CONFIG_HOME or $HOME)".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
    }
    let normalized = UiPreferences {
        ui_scale: prefs.clamped_scale(),
    };
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("serialize preferences failed: {e}"))?;
    fs::write(&path, format!("{json}\n")).map_err(|e| format!("write preferences failed: {e}"))?;
    Ok(path)
}
