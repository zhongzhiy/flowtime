use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::config::Config;

fn default_scale() -> f32 {
    1.0
}

#[derive(Debug, Error)]
pub enum StateError {
    #[error("I/O error accessing state file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to serialize UI state: {0}")]
    Serialize(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiState {
    pub monitor_name: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub background: BackgroundMode,
    pub theme: ThemeName,
    #[serde(default)]
    pub effect: TextEffect,
    #[serde(default)]
    pub font: FontPreset,
    pub opacity: f32,
    #[serde(default = "default_scale")]
    pub scale: f32,
}

impl UiState {
    pub fn from_config(cfg: &Config) -> Self {
        let mut clamped = cfg.clone();
        clamped.validate_and_clamp();
        Self {
            monitor_name: None,
            x: None,
            y: None,
            background: clamped.appearance.background,
            theme: clamped.appearance.theme,
            effect: clamped.appearance.effect,
            font: clamped.appearance.font,
            opacity: clamped.appearance.opacity,
            scale: clamped.appearance.scale,
        }
    }

    /// Load persisted UI state from `path`, falling back to `UiState::from_config(defaults)`
    /// when missing or malformed (logging a warning on corrupt JSON).
    pub fn load_or_default_at(path: &Path, defaults: &Config) -> Self {
        let fallback = Self::from_config(defaults);
        let contents = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return fallback,
            Err(err) => {
                tracing::warn!("failed to read state file {}: {err}", path.display());
                return fallback;
            }
        };

        match serde_json::from_str::<UiState>(&contents) {
            Ok(mut state) => {
                state.opacity = if state.opacity.is_finite() {
                    state.opacity.clamp(0.15, 0.95)
                } else {
                    fallback.opacity
                };
                state.scale = if state.scale.is_finite() {
                    state.scale.clamp(0.75, 1.6)
                } else {
                    fallback.scale
                };
                state
            }
            Err(err) => {
                tracing::warn!(
                    "corrupt state file {}, using defaults: {err}",
                    path.display()
                );
                fallback
            }
        }
    }

    /// Persist UI state atomically by writing a sibling `.tmp` file and renaming it over `path`.
    pub fn save_atomic_at(&self, path: &Path) -> Result<(), StateError> {
        let parent = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent).map_err(|source| StateError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.json");
        let tmp_path = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));

        let json = serde_json::to_string_pretty(self)? + "\n";

        let write_result = (|| -> io::Result<()> {
            let mut file = File::create(&tmp_path)?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(source) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(StateError::Io {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(StateError::Io {
                path: path.to_path_buf(),
                source,
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn missing_state_file_returns_config_defaults() {
        let dir = TempDir::new().unwrap();
        let state_path = dir.path().join("state.json");
        let cfg = Config::default();

        let loaded = UiState::load_or_default_at(&state_path, &cfg);
        assert_eq!(loaded, UiState::from_config(&cfg));
        assert_eq!(loaded.monitor_name, None);
        assert_eq!(loaded.theme, ThemeName::Catime);
        assert_eq!(loaded.background, BackgroundMode::Transparent);
        assert_eq!(loaded.effect, TextEffect::Clean);
        assert_eq!(loaded.font, FontPreset::Wallpoet);
    }

    #[test]
    fn corrupt_state_file_warns_and_returns_defaults() {
        let dir = TempDir::new().unwrap();
        let state_path = dir.path().join("state.json");
        fs::write(&state_path, "{corrupt json").unwrap();

        let cfg = Config::default();
        let loaded = UiState::load_or_default_at(&state_path, &cfg);
        assert_eq!(loaded, UiState::from_config(&cfg));
    }

    #[test]
    fn save_atomic_roundtrips_and_leaves_no_tmp_file() {
        let dir = TempDir::new().unwrap();
        let state_path = dir.path().join("nested").join("state.json");
        let cfg = Config::default();

        let state = UiState {
            monitor_name: Some("eDP-1".to_string()),
            x: Some(1346),
            y: Some(14),
            background: BackgroundMode::Transparent,
            theme: ThemeName::Nord,
            effect: TextEffect::Neon,
            font: FontPreset::Silkscreen,
            opacity: 0.85,
            scale: 1.15,
        };
        state.save_atomic_at(&state_path).unwrap();

        let loaded = UiState::load_or_default_at(&state_path, &cfg);
        assert_eq!(loaded, state);

        let entries: Vec<_> = fs::read_dir(state_path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("state.json")]);
    }
}
