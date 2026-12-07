use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use directories::ProjectDirs;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::timer::TimerConfig;

const CONFIG_DEBOUNCE_MS: u64 = 150;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unable to determine user home or XDG directories")]
    MissingHomeDir,
    #[error("I/O error accessing config path {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to parse config TOML at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to initialize config file watcher for {path}: {source}")]
    Watch {
        path: PathBuf,
        #[source]
        source: notify::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub state_file: PathBuf,
    pub sessions_file: PathBuf,
    pub socket_file: PathBuf,
}

impl AppPaths {
    /// Resolve XDG Base Directory paths for Flowtime.
    ///
    /// Honors `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_DATA_HOME`, and
    /// `XDG_RUNTIME_DIR` when set, falling back to `directories::ProjectDirs`,
    /// `HOME`, or `/tmp/flowtime-<uid>.sock` for the runtime socket.
    pub fn resolve() -> Result<Self, ConfigError> {
        let project_dirs = ProjectDirs::from("", "", "flowtime");
        let uid = current_uid();
        Self::resolve_with_env(|key| std::env::var_os(key), project_dirs.as_ref(), uid)
    }

    fn resolve_with_env<F>(
        env_lookup: F,
        project_dirs: Option<&ProjectDirs>,
        uid: u32,
    ) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let home_dir = non_empty_path(&env_lookup("HOME"));

        let config_dir = non_empty_path(&env_lookup("XDG_CONFIG_HOME"))
            .map(|p| p.join("flowtime"))
            .or_else(|| project_dirs.map(|d| d.config_dir().to_path_buf()))
            .or_else(|| home_dir.as_ref().map(|h| h.join(".config").join("flowtime")))
            .ok_or(ConfigError::MissingHomeDir)?;

        let state_dir = non_empty_path(&env_lookup("XDG_STATE_HOME"))
            .map(|p| p.join("flowtime"))
            .or_else(|| {
                project_dirs
                    .and_then(|d| d.state_dir())
                    .map(|p| p.to_path_buf())
            })
            .or_else(|| {
                home_dir
                    .as_ref()
                    .map(|h| h.join(".local").join("state").join("flowtime"))
            })
            .ok_or(ConfigError::MissingHomeDir)?;

        let data_dir = non_empty_path(&env_lookup("XDG_DATA_HOME"))
            .map(|p| p.join("flowtime"))
            .or_else(|| project_dirs.map(|d| d.data_local_dir().to_path_buf()))
            .or_else(|| {
                home_dir
                    .as_ref()
                    .map(|h| h.join(".local").join("share").join("flowtime"))
            })
            .ok_or(ConfigError::MissingHomeDir)?;

        let socket_file = non_empty_path(&env_lookup("XDG_RUNTIME_DIR"))
            .or_else(|| {
                project_dirs
                    .and_then(|d| d.runtime_dir())
                    .map(|p| p.to_path_buf())
            })
            .map(|dir| dir.join("flowtime.sock"))
            .unwrap_or_else(|| PathBuf::from(format!("/tmp/flowtime-{uid}.sock")));

        Ok(Self {
            config_file: config_dir.join("config.toml"),
            state_file: state_dir.join("state.json"),
            sessions_file: data_dir.join("sessions.jsonl"),
            socket_file,
        })
    }
}

fn non_empty_path(val: &Option<OsString>) -> Option<PathBuf> {
    val.as_ref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn current_uid() -> u32 {
    fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(1000)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub appearance: AppearanceConfig,
    pub timer: TimerSettings,
    pub alerts: AlertsConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub theme: ThemeName,
    pub background: BackgroundMode,
    pub effect: TextEffect,
    pub font: FontPreset,
    pub font_family: String,
    pub opacity: f32,
    pub ghost_opacity: f32,
    pub scale: f32,
    pub corner_radius: f32,
    pub snap_to_edge: bool,
    pub edge_padding: i32,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme: ThemeName::Catime,
            background: BackgroundMode::Transparent,
            effect: TextEffect::Clean,
            font: FontPreset::Wallpoet,
            font_family: String::new(),
            opacity: 0.72,
            ghost_opacity: 0.30,
            scale: 1.0,
            corner_radius: 18.0,
            snap_to_edge: true,
            edge_padding: 14,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimerSettings {
    pub flowtime_break_ratio: f32,
    pub pomodoro_focus_mins: u64,
    pub pomodoro_short_break_mins: u64,
    pub pomodoro_long_break_mins: u64,
    pub pomodoro_cycles: u32,
    pub auto_advance: bool,
    pub min_log_secs: u64,
}

impl Default for TimerSettings {
    fn default() -> Self {
        Self {
            flowtime_break_ratio: 0.2,
            pomodoro_focus_mins: 25,
            pomodoro_short_break_mins: 5,
            pomodoro_long_break_mins: 15,
            pomodoro_cycles: 4,
            auto_advance: false,
            min_log_secs: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertsConfig {
    pub desktop_notification: bool,
    pub sound_enabled: bool,
    pub sound_volume: f32,
    pub custom_sound_path: String,
    pub pulse_on_finish: bool,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            desktop_notification: true,
            sound_enabled: true,
            sound_volume: 0.55,
            custom_sound_path: String::new(),
            pulse_on_finish: true,
        }
    }
}

impl Config {
    /// Clamp all numeric settings into their supported ranges.
    /// Non-finite floats (NaN / Inf) are reset to their defaults first.
    pub fn validate_and_clamp(&mut self) {
        let def_app = AppearanceConfig::default();
        let def_timer = TimerSettings::default();
        let def_alerts = AlertsConfig::default();

        self.appearance.opacity = clamp_finite(self.appearance.opacity, 0.15, 0.95, def_app.opacity);
        self.appearance.ghost_opacity = clamp_finite(
            self.appearance.ghost_opacity,
            0.05,
            0.90,
            def_app.ghost_opacity,
        );
        self.appearance.scale = clamp_finite(self.appearance.scale, 0.75, 1.6, def_app.scale);
        self.appearance.corner_radius = clamp_finite(
            self.appearance.corner_radius,
            0.0,
            36.0,
            def_app.corner_radius,
        );
        self.appearance.edge_padding = self.appearance.edge_padding.clamp(0, 100);

        self.timer.flowtime_break_ratio = clamp_finite(
            self.timer.flowtime_break_ratio,
            0.05,
            1.0,
            def_timer.flowtime_break_ratio,
        );
        self.timer.pomodoro_focus_mins = self.timer.pomodoro_focus_mins.max(1);
        self.timer.pomodoro_short_break_mins = self.timer.pomodoro_short_break_mins.max(1);
        self.timer.pomodoro_long_break_mins = self.timer.pomodoro_long_break_mins.max(1);
        self.timer.pomodoro_cycles = self.timer.pomodoro_cycles.max(1);

        self.alerts.sound_volume =
            clamp_finite(self.alerts.sound_volume, 0.0, 1.0, def_alerts.sound_volume);
    }

    pub fn default_toml_with_comments() -> String {
        r#"[appearance]
theme = "catime"               # catime | obsidian | frost | catppuccin | nord | sakura | sunset | aurora
background = "transparent"     # transparent | blur
effect = "clean"               # clean | glass | glow | neon
font = "wallpoet"              # wallpoet | silkscreen | jacquard | chakra | serif | system
font_family = ""               # Custom system family when font = "system"
opacity = 0.72                 # 0.15..=0.95
ghost_opacity = 0.30           # Ghost click-through opacity (0.05..=0.90)
scale = 1.0                    # Card scale factor (0.75..=1.6, also adjustable via scroll wheel)
corner_radius = 18.0           # Corner radius in logical px (0.0..=36.0)
snap_to_edge = true
edge_padding = 14              # Edge margin in logical px (0..=100)

[timer]
flowtime_break_ratio = 0.2     # Flowtime break ratio (0.05..=1.0)
pomodoro_focus_mins = 25
pomodoro_short_break_mins = 5
pomodoro_long_break_mins = 15
pomodoro_cycles = 4
auto_advance = false           # Wait for manual confirmation after a phase finishes
min_log_secs = 60              # Ignore manual stops shorter than this

[alerts]
desktop_notification = true
sound_enabled = true
sound_volume = 0.55            # 0.0..=1.0
custom_sound_path = ""         # Leave empty for built-in soft two-tone chime
pulse_on_finish = true
"#
        .to_string()
    }

    /// Load and validate configuration from `path` without creating or overwriting it.
    pub fn load_at(path: &Path) -> Result<Config, ConfigError> {
        let contents = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cfg: Config = toml::from_str(&contents).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        cfg.validate_and_clamp();
        Ok(cfg)
    }

    /// Load configuration from `path`, or create parent directories and write
    /// the default commented `config.toml` if the file does not exist yet.
    pub fn load_or_create_at(path: &Path) -> Result<Config, ConfigError> {
        match Self::load_at(path) {
            Ok(cfg) => Ok(cfg),
            Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent).map_err(|e| ConfigError::Io {
                            path: parent.to_path_buf(),
                            source: e,
                        })?;
                    }
                }
                fs::write(path, Self::default_toml_with_comments()).map_err(|e| {
                    ConfigError::Io {
                        path: path.to_path_buf(),
                        source: e,
                    }
                })?;
                Ok(Config::default())
            }
            Err(err) => Err(err),
        }
    }

    pub fn to_timer_config(&self) -> TimerConfig {
        let mut clamped = self.clone();
        clamped.validate_and_clamp();
        TimerConfig {
            flowtime_break_ratio: clamped.timer.flowtime_break_ratio,
            pomodoro_focus_mins: clamped.timer.pomodoro_focus_mins,
            pomodoro_short_break_mins: clamped.timer.pomodoro_short_break_mins,
            pomodoro_long_break_mins: clamped.timer.pomodoro_long_break_mins,
            pomodoro_cycles: clamped.timer.pomodoro_cycles,
            auto_advance: clamped.timer.auto_advance,
            min_log_secs: clamped.timer.min_log_secs,
        }
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

enum WatcherMsg {
    FsEvent(notify::Result<Event>),
    Stop,
}

/// Handle keeping the background config directory watcher alive.
/// Dropping the handle signals the debounce worker to exit cleanly.
pub struct ConfigWatcherHandle {
    _watcher: RecommendedWatcher,
    control_tx: mpsc::Sender<WatcherMsg>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for ConfigWatcherHandle {
    fn drop(&mut self) {
        let _ = self.control_tx.send(WatcherMsg::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Watch `config_path`'s parent directory (supporting editor atomic saves)
/// and push validated reloads to `tx` with a ~150ms debounce window.
pub fn spawn_config_watcher(
    config_path: PathBuf,
    tx: calloop::channel::Sender<Config>,
) -> Result<ConfigWatcherHandle, ConfigError> {
    let watch_dir = match config_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };

    fs::create_dir_all(&watch_dir).map_err(|source| ConfigError::Io {
        path: watch_dir.clone(),
        source,
    })?;

    let (raw_tx, raw_rx) = mpsc::channel::<WatcherMsg>();
    let event_tx = raw_tx.clone();

    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = event_tx.send(WatcherMsg::FsEvent(res));
    })
    .map_err(|source| ConfigError::Watch {
        path: watch_dir.clone(),
        source,
    })?;

    watcher
        .watch(&watch_dir, RecursiveMode::NonRecursive)
        .map_err(|source| ConfigError::Watch {
            path: watch_dir,
            source,
        })?;

    let worker = thread::Builder::new()
        .name("flowtime-config-watcher".to_string())
        .spawn(move || {
            run_config_debounce_loop(&config_path, &raw_rx, &tx);
        })
        .map_err(|source| ConfigError::Io {
            path: PathBuf::from("flowtime-config-watcher"),
            source,
        })?;

    Ok(ConfigWatcherHandle {
        _watcher: watcher,
        control_tx: raw_tx,
        worker: Some(worker),
    })
}

fn run_config_debounce_loop(
    config_path: &Path,
    rx: &mpsc::Receiver<WatcherMsg>,
    tx: &calloop::channel::Sender<Config>,
) {
    let debounce = Duration::from_millis(CONFIG_DEBOUNCE_MS);
    let target_name = config_path.file_name().map(|s| s.to_os_string());

    loop {
        match rx.recv() {
            Ok(WatcherMsg::Stop) | Err(_) => break,
            Ok(WatcherMsg::FsEvent(Err(err))) => {
                tracing::warn!("config watcher error for {}: {err}", config_path.display());
            }
            Ok(WatcherMsg::FsEvent(Ok(event))) => {
                if !event_targets_file(&event, target_name.as_deref()) {
                    continue;
                }

                let mut deadline = Instant::now() + debounce;
                loop {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                        Ok(WatcherMsg::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Ok(WatcherMsg::FsEvent(Ok(next_ev))) => {
                            if event_targets_file(&next_ev, target_name.as_deref()) {
                                deadline = Instant::now() + debounce;
                            }
                        }
                        Ok(WatcherMsg::FsEvent(Err(err))) => {
                            tracing::warn!(
                                "config watcher error for {}: {err}",
                                config_path.display()
                            );
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                    }
                }

                match Config::load_at(config_path) {
                    Ok(cfg) => {
                        if tx.send(cfg).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            "failed to reload config {}: {err}",
                            config_path.display()
                        );
                    }
                }
            }
        }
    }
}

fn event_targets_file(event: &Event, target_name: Option<&std::ffi::OsStr>) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    match target_name {
        Some(name) => event
            .paths
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == name)),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;

    #[test]
    fn app_paths_honors_xdg_env_vars_and_fallbacks() {
        let mut vars = HashMap::new();
        vars.insert("XDG_CONFIG_HOME", OsString::from("/tmp/custom-cfg"));
        vars.insert("XDG_STATE_HOME", OsString::from("/tmp/custom-state"));
        vars.insert("XDG_DATA_HOME", OsString::from("/tmp/custom-data"));
        vars.insert("XDG_RUNTIME_DIR", OsString::from("/tmp/custom-rt"));

        let paths = AppPaths::resolve_with_env(|k| vars.get(k).cloned(), None, 1000).unwrap();
        assert_eq!(paths.config_file, PathBuf::from("/tmp/custom-cfg/flowtime/config.toml"));
        assert_eq!(paths.state_file, PathBuf::from("/tmp/custom-state/flowtime/state.json"));
        assert_eq!(paths.sessions_file, PathBuf::from("/tmp/custom-data/flowtime/sessions.jsonl"));
        assert_eq!(paths.socket_file, PathBuf::from("/tmp/custom-rt/flowtime.sock"));

        // Fallback to HOME and /tmp/flowtime-<uid>.sock when XDG vars are unset
        let mut home_only = HashMap::new();
        home_only.insert("HOME", OsString::from("/home/tester"));
        let fallback_paths =
            AppPaths::resolve_with_env(|k| home_only.get(k).cloned(), None, 1042).unwrap();
        assert_eq!(
            fallback_paths.config_file,
            PathBuf::from("/home/tester/.config/flowtime/config.toml")
        );
        assert_eq!(
            fallback_paths.state_file,
            PathBuf::from("/home/tester/.local/state/flowtime/state.json")
        );
        assert_eq!(
            fallback_paths.sessions_file,
            PathBuf::from("/home/tester/.local/share/flowtime/sessions.jsonl")
        );
        assert_eq!(
            fallback_paths.socket_file,
            PathBuf::from("/tmp/flowtime-1042.sock")
        );
    }

    #[test]
    fn default_toml_roundtrips_to_default_config() {
        let parsed: Config = toml::from_str(&Config::default_toml_with_comments()).unwrap();
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn load_or_create_at_writes_default_and_preserves_existing() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("nested").join("config.toml");

        let first = Config::load_or_create_at(&cfg_path).unwrap();
        assert_eq!(first, Config::default());
        assert!(cfg_path.exists());

        // Partial TOML overrides only specified fields
        fs::write(
            &cfg_path,
            r#"
[appearance]
theme = "nord"
opacity = 0.88
"#,
        )
        .unwrap();

        let second = Config::load_or_create_at(&cfg_path).unwrap();
        assert_eq!(second.appearance.theme, ThemeName::Nord);
        assert!((second.appearance.opacity - 0.88).abs() < f32::EPSILON);
        assert_eq!(second.timer, TimerSettings::default());
    }

    #[test]
    fn malformed_toml_returns_err_and_does_not_overwrite() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let broken = "not = [valid toml";
        fs::write(&cfg_path, broken).unwrap();

        assert!(matches!(
            Config::load_at(&cfg_path),
            Err(ConfigError::Parse { .. })
        ));
        assert!(matches!(
            Config::load_or_create_at(&cfg_path),
            Err(ConfigError::Parse { .. })
        ));
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), broken);
    }

    #[test]
    fn validate_and_clamp_enforces_bounds_and_handles_nan() {
        let mut cfg = Config {
            appearance: AppearanceConfig {
                theme: ThemeName::Frost,
                background: BackgroundMode::Transparent,
                effect: TextEffect::Neon,
                font: FontPreset::Wallpoet,
                font_family: String::new(),
                opacity: 2.0,
                ghost_opacity: 0.01,
                scale: 0.2,
                corner_radius: 99.0,
                snap_to_edge: false,
                edge_padding: -10,
            },
            timer: TimerSettings {
                flowtime_break_ratio: f32::NAN,
                pomodoro_focus_mins: 0,
                pomodoro_short_break_mins: 0,
                pomodoro_long_break_mins: 0,
                pomodoro_cycles: 0,
                auto_advance: true,
                min_log_secs: 15,
            },
            alerts: AlertsConfig {
                desktop_notification: false,
                sound_enabled: true,
                sound_volume: 1.5,
                custom_sound_path: "/tmp/bell.wav".to_string(),
                pulse_on_finish: false,
            },
        };

        cfg.validate_and_clamp();
        assert!((cfg.appearance.opacity - 0.95).abs() < f32::EPSILON);
        assert!((cfg.appearance.ghost_opacity - 0.05).abs() < f32::EPSILON);
        assert!((cfg.appearance.scale - 0.75).abs() < f32::EPSILON);
        assert!((cfg.appearance.corner_radius - 36.0).abs() < f32::EPSILON);
        assert_eq!(cfg.appearance.edge_padding, 0);
        assert!((cfg.timer.flowtime_break_ratio - 0.2).abs() < f32::EPSILON);
        assert_eq!(cfg.timer.pomodoro_focus_mins, 1);
        assert_eq!(cfg.timer.pomodoro_short_break_mins, 1);
        assert_eq!(cfg.timer.pomodoro_long_break_mins, 1);
        assert_eq!(cfg.timer.pomodoro_cycles, 1);
        assert!((cfg.alerts.sound_volume - 1.0).abs() < f32::EPSILON);

        let timer_cfg = cfg.to_timer_config();
        assert_eq!(timer_cfg.pomodoro_focus_mins, 1);
        assert!(timer_cfg.auto_advance);
        assert_eq!(timer_cfg.min_log_secs, 15);
    }

    #[test]
    fn config_watcher_reloads_on_atomic_rename_and_survives_invalid_toml() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("config.toml");
        Config::load_or_create_at(&cfg_path).unwrap();

        let (tx, rx) = calloop::channel::channel::<Config>();
        let _handle = spawn_config_watcher(cfg_path.clone(), tx).unwrap();

        // Give inotify watch a brief moment to register
        thread::sleep(Duration::from_millis(50));

        // Invalid write should be ignored without stopping the watcher
        fs::write(&cfg_path, "invalid = [").unwrap();
        thread::sleep(Duration::from_millis(260));

        // Simulate Vim/Neovim atomic write via sibling temp file + rename
        let tmp_path = dir.path().join(".config.toml.swp");
        fs::write(
            &tmp_path,
            r#"
[appearance]
theme = "catppuccin"
opacity = 0.65
"#,
        )
        .unwrap();
        fs::rename(&tmp_path, &cfg_path).unwrap();

        let mut loop_handle = calloop::EventLoop::<Option<Config>>::try_new().unwrap();
        loop_handle
            .handle()
            .insert_source(rx, |ev, _, state| {
                if let calloop::channel::Event::Msg(cfg) = ev {
                    *state = Some(cfg);
                }
            })
            .unwrap();

        let mut received: Option<Config> = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && received.is_none() {
            loop_handle
                .dispatch(Some(Duration::from_millis(50)), &mut received)
                .unwrap();
        }

        let reloaded = received.expect("expected reloaded config after atomic rename");
        assert_eq!(reloaded.appearance.theme, ThemeName::Catppuccin);
        assert!((reloaded.appearance.opacity - 0.65).abs() < f32::EPSILON);
    }
}
