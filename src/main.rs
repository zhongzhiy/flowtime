use std::env;
use std::io;
use std::os::unix::net::UnixListener;
use std::process::{Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use clap::Parser;
use tracing_subscriber::EnvFilter;

use flowtime::alerts::AlertService;
use flowtime::cli::{BgArg, Cli, Command, ExportFormat, FontPreset, TextEffect, ThemeName, ToggleArg};
use flowtime::config::{spawn_config_watcher, AppPaths, Config, ConfigWatcherHandle};
use flowtime::ipc::{IpcClient, IpcError, IpcRequest, IpcResponse, IpcServer, StatusSnapshot};
use flowtime::state_file::UiState;
use flowtime::storage::{
    format_log_table, format_stats_table, stats_to_csv, stats_to_json, SessionStore,
};
use flowtime::timer::{
    format_human, parse_duration, TimerEngine, TimerEvent, TimerPhase, TimerRunState,
    TimerSnapshot,
};
use flowtime::tray::{TrayAction, TrayHandle, TraySnapshot};
use flowtime::ui::CardButton;
use flowtime::wayland::{diagnose_wayland, WaylandApp, WaylandEvent, WaylandInitConfig};

const ANIMATION_INTERVAL: Duration = Duration::from_millis(16);
const RUNNING_TICK_INTERVAL: Duration = Duration::from_millis(200);

fn main() -> Result<()> {
    init_tracing();

    let cli = Cli::parse();
    let paths = AppPaths::resolve().context("failed to resolve XDG directories")?;

    match cli.command {
        None | Some(Command::Daemon) => run_daemon(&paths),
        Some(Command::Doctor) => run_doctor(),
        Some(Command::Log { limit, tag, json }) => run_log(&paths, limit, tag.as_deref(), json),
        Some(Command::Stats {
            range,
            today,
            week,
            month,
            all,
            json,
            csv,
        }) => {
            let (effective_range, format) =
                Command::resolve_stats_args(range, today, week, month, all, json, csv);
            run_stats(&paths, effective_range, format)
        }
        Some(cmd) => run_client_command(&paths, cmd),
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}

fn run_log(paths: &AppPaths, limit: usize, tag: Option<&str>, json: bool) -> Result<()> {
    let store = SessionStore::new(paths.sessions_file.clone());
    let records = store.query_log(limit, tag)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&records)?);
    } else {
        println!("{}", format_log_table(&records));
    }
    Ok(())
}

fn run_stats(
    paths: &AppPaths,
    range: flowtime::cli::StatsRange,
    format: ExportFormat,
) -> Result<()> {
    let store = SessionStore::new(paths.sessions_file.clone());
    let summary = store.compute_stats(range, chrono::Utc::now())?;
    match format {
        ExportFormat::Table => println!("{}", format_stats_table(&summary)),
        ExportFormat::Json => println!("{}", stats_to_json(&summary)?),
        ExportFormat::Csv => print!("{}", stats_to_csv(&summary)),
    }
    Ok(())
}

fn run_doctor() -> Result<()> {
    let diag = diagnose_wayland()?;
    println!("Flowtime Wayland Diagnostics");
    println!("============================");
    println!(
        "WAYLAND_DISPLAY            : {}",
        diag.wayland_display.as_deref().unwrap_or("(unset)")
    );
    println!(
        "XDG_CURRENT_DESKTOP        : {}",
        diag.desktop_env.as_deref().unwrap_or("(unset)")
    );
    println!("Detected Compositor        : {}", diag.compositor_hint);
    println!("Overlay Backend            : {}", diag.backend_mode);
    println!("wlr-layer-shell            : {}", yes_no(diag.has_layer_shell));
    println!("xdg-shell                  : {}", yes_no(diag.has_xdg_shell));
    println!(
        "ext-background-effect-v1   : {} (blur cap: {})",
        yes_no(diag.has_ext_background_effect),
        yes_no(diag.ext_blur_capability)
    );
    println!(
        "org_kde_kwin_blur_manager  : {}",
        yes_no(diag.has_kde_kwin_blur)
    );
    println!("Selected Blur Strategy     : {}", diag.blur_capability);
    println!(
        "wp_fractional_scale_v1     : {}",
        yes_no(diag.has_fractional_scale)
    );
    println!("wp_viewporter              : {}", yes_no(diag.has_viewporter));

    println!("\nConnected Monitors:");
    if diag.monitors.is_empty() {
        println!("  (none reported)");
    } else {
        for mon in &diag.monitors {
            println!(
                "  - {} ({}x{}, scale {:.2}){}",
                mon.name,
                mon.width,
                mon.height,
                mon.scale,
                if mon.active { " [primary]" } else { "" }
            );
        }
    }

    println!("\nRecommended Configuration:");
    for hint in &diag.recommended_config_hints {
        println!("  * {hint}");
    }
    Ok(())
}

fn yes_no(val: bool) -> &'static str {
    if val {
        "supported"
    } else {
        "unavailable"
    }
}

fn run_client_command(paths: &AppPaths, cmd: Command) -> Result<()> {
    let (req, autostart, json_output) = match cmd {
        Command::Flow { tag } => (IpcRequest::Flow { tag }, true, false),
        Command::Stopwatch { tag } => (IpcRequest::Stopwatch { tag }, true, false),
        Command::Countdown { duration, tag } => {
            let secs = parse_duration(&duration).with_context(|| {
                format!("invalid duration '{duration}' (examples: 25m, 1h30m, 90s, 45)")
            })?;
            (
                IpcRequest::Countdown {
                    target_secs: secs,
                    tag,
                },
                true,
                false,
            )
        }
        Command::Pomo { tag } => (IpcRequest::Pomo { tag }, true, false),
        Command::Pause => (IpcRequest::Pause, false, false),
        Command::Resume => (IpcRequest::Resume, false, false),
        Command::Toggle => (IpcRequest::Toggle, true, false),
        Command::Next => (IpcRequest::Next, false, false),
        Command::Stop => (IpcRequest::Stop, false, false),
        Command::Reset => (IpcRequest::Reset, false, false),
        Command::Tag { text } => (IpcRequest::SetTag { text }, false, false),
        Command::Show => (IpcRequest::Show, true, false),
        Command::Hide => (IpcRequest::Hide, false, false),
        Command::ToggleVisibility => (IpcRequest::ToggleVisibility, true, false),
        Command::Ghost { mode } => {
            let enabled = match mode {
                ToggleArg::On => Some(true),
                ToggleArg::Off => Some(false),
                ToggleArg::Toggle => None,
            };
            (IpcRequest::SetGhost { enabled }, true, false)
        }
        Command::Bg { mode } => {
            let bg = match mode {
                BgArg::Blur => Some(flowtime::cli::BackgroundMode::Blur),
                BgArg::Transparent => Some(flowtime::cli::BackgroundMode::Transparent),
                BgArg::Toggle => None,
            };
            (IpcRequest::SetBackground { mode: bg }, true, false)
        }
        Command::Theme { name } => (IpcRequest::SetTheme { theme: name }, true, false),
        Command::Effect { name } => (IpcRequest::SetEffect { effect: name }, true, false),
        Command::Font { name } => (IpcRequest::SetFont { font: name }, true, false),
        Command::Opacity { value } => (IpcRequest::SetOpacity { value }, true, false),
        Command::Monitor { target } => {
            if target.eq_ignore_ascii_case("list") {
                (IpcRequest::ListMonitors, true, false)
            } else {
                (IpcRequest::SwitchMonitor { target }, true, false)
            }
        }
        Command::Status { json } => (IpcRequest::Status, false, json),
        Command::Quit => (IpcRequest::Quit, false, false),
        Command::Daemon | Command::Doctor | Command::Log { .. } | Command::Stats { .. } => {
            unreachable!("handled before run_client_command")
        }
    };

    let response = if autostart {
        let exe = env::current_exe().context("failed to resolve current flowtime executable")?;
        IpcClient::send_or_autostart(&paths.socket_file, &exe, &req)?
    } else {
        match IpcClient::send(&paths.socket_file, &req) {
            Ok(resp) => resp,
            Err(IpcError::NotRunning) => {
                if json_output {
                    let idle = StatusSnapshot {
                        timer: TimerSnapshot {
                            state: TimerRunState::Idle,
                            mode_name: "Flowtime".to_string(),
                            phase: TimerPhase::Focus,
                            tag: None,
                            display_time: "00:00".to_string(),
                            elapsed_secs: 0,
                            remaining_secs: None,
                            progress: 0.0,
                            cycle_label: None,
                        },
                        visible: false,
                        ghost: false,
                        background: flowtime::cli::BackgroundMode::Transparent,
                        theme: ThemeName::Catime,
                        effect: TextEffect::Clean,
                        font: FontPreset::Wallpoet,
                        opacity: 0.72,
                        monitor: None,
                        compositor_backend: "not-running".to_string(),
                    };
                    println!("{}", serde_json::to_string(&idle)?);
                    return Ok(());
                }
                println!("Flowtime daemon is not running.");
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        }
    };

    print_ipc_response(response, json_output)
}

fn print_ipc_response(resp: IpcResponse, json_output: bool) -> Result<()> {
    match resp {
        IpcResponse::Ok => {}
        IpcResponse::Message(msg) => println!("{msg}"),
        IpcResponse::Error(err) => {
            anyhow::bail!("{err}");
        }
        IpcResponse::Monitors(monitors) => {
            if monitors.is_empty() {
                println!("No monitors detected.");
            } else {
                for mon in monitors {
                    println!(
                        "{} ({}x{}, scale {:.2}){}",
                        mon.name,
                        mon.width,
                        mon.height,
                        mon.scale,
                        if mon.active { " *" } else { "" }
                    );
                }
            }
        }
        IpcResponse::Status(status) => {
            if json_output {
                println!("{}", serde_json::to_string(&status)?);
            } else {
                let state_str = match status.timer.state {
                    TimerRunState::Idle => "idle",
                    TimerRunState::Running => "running",
                    TimerRunState::Paused => "paused",
                    TimerRunState::WaitingNext => "waiting_next",
                };
                let phase_str = match status.timer.phase {
                    TimerPhase::Focus => "focus",
                    TimerPhase::Break => "break",
                };
                let tag_str = status.timer.tag.as_deref().unwrap_or("-");
                println!(
                    "{} [{} / {}] {} | tag: {} | visible: {} | ghost: {} | bg: {:?} | theme: {:?} | effect: {:?} | font: {:?} | monitor: {} ({})",
                    status.timer.mode_name,
                    state_str,
                    phase_str,
                    status.timer.display_time,
                    tag_str,
                    status.visible,
                    status.ghost,
                    status.background,
                    status.theme,
                    status.effect,
                    status.font,
                    status.monitor.as_deref().unwrap_or("-"),
                    status.compositor_backend,
                );
            }
        }
    }
    Ok(())
}

struct DaemonState {
    paths: AppPaths,
    config: Config,
    ui_state: UiState,
    timer: TimerEngine,
    store: SessionStore,
    alerts: AlertService,
    tray: Option<TrayHandle>,
    last_tray_snapshot: Option<TraySnapshot>,
    wayland: WaylandApp,
    ipc: IpcServer,
    loop_signal: LoopSignal,
    timer_token: Option<RegistrationToken>,
    anim_active: bool,
}

impl DaemonState {
    fn sync_ui_appearance(&mut self) {
        let mut appearance = self.config.appearance.clone();
        appearance.background = self.ui_state.background;
        appearance.theme = self.ui_state.theme;
        appearance.effect = self.ui_state.effect;
        appearance.font = self.ui_state.font;
        appearance.opacity = self.ui_state.opacity;
        appearance.scale = self.ui_state.scale;
        self.wayland.set_appearance(appearance);
    }

    fn save_ui_state(&self) {
        if let Err(err) = self.ui_state.save_atomic_at(&self.paths.state_file) {
            tracing::warn!("failed to persist UI state: {err}");
        }
    }

    fn handle_timer_events(&mut self, events: Vec<TimerEvent>) {
        for ev in events {
            match ev {
                TimerEvent::SessionLogged(rec) => {
                    if let Err(err) = self.store.append(&rec) {
                        tracing::warn!("failed to append session log: {err}");
                    }
                }
                TimerEvent::PhaseFinished {
                    mode_name,
                    phase,
                    tag,
                    duration_secs,
                    next_hint,
                } => {
                    self.alerts.notify_phase_finished(
                        &self.config.alerts,
                        &mode_name,
                        phase,
                        tag.as_deref(),
                        duration_secs,
                        &next_hint,
                    );
                    if self.config.alerts.pulse_on_finish && !self.config.timer.auto_advance {
                        self.wayland.set_pulsing(true);
                    }
                }
                TimerEvent::NeedRedraw => {
                    self.wayland.mark_dirty();
                }
            }
        }

        if self.timer.state() != TimerRunState::WaitingNext && self.wayland.is_pulsing() {
            self.wayland.set_pulsing(false);
        }
    }

    fn status_snapshot(&self, now: Instant) -> StatusSnapshot {
        StatusSnapshot {
            timer: self.timer.snapshot(now),
            visible: self.wayland.is_visible(),
            ghost: self.wayland.is_ghost(),
            background: self.wayland.background(),
            theme: self.wayland.theme(),
            effect: self.wayland.effect(),
            font: self.wayland.font(),
            opacity: self.wayland.opacity(),
            monitor: self.wayland.active_monitor(),
            compositor_backend: self.wayland.compositor_backend().to_string(),
        }
    }

    fn sync_tray(&mut self, now: Instant) {
        let Some(tray) = &self.tray else {
            return;
        };
        let snap = self.timer.snapshot(now);
        let title = match snap.state {
            TimerRunState::Idle => "Idle · Ready".to_string(),
            TimerRunState::Paused => format!("{} (Paused) · {}", snap.mode_name, snap.display_time),
            TimerRunState::WaitingNext => {
                format!("{} (Done) · {}", snap.mode_name, snap.display_time)
            }
            TimerRunState::Running => {
                if let Some(tag) = &snap.tag {
                    format!("{} · {} · {}", snap.mode_name, tag, snap.display_time)
                } else {
                    format!("{} · {}", snap.mode_name, snap.display_time)
                }
            }
        };

        let tray_snap = TraySnapshot {
            title,
            state: snap.state,
            phase: snap.phase,
            visible: self.wayland.is_visible(),
            ghost: self.wayland.is_ghost(),
            background: self.wayland.background(),
            theme: self.wayland.theme(),
            effect: self.wayland.effect(),
            font: self.wayland.font(),
            opacity: self.wayland.opacity(),
            notifications_enabled: self.config.alerts.desktop_notification,
            sound_enabled: self.config.alerts.sound_enabled,
            monitors: self.wayland.monitors(),
        };

        if self.last_tray_snapshot.as_ref() != Some(&tray_snap) {
            tray.update(tray_snap.clone());
            self.last_tray_snapshot = Some(tray_snap);
        }
    }

    fn drain_wayland_events(&mut self, now: Instant) {
        for ev in self.wayland.drain_events() {
            match ev {
                WaylandEvent::ButtonClicked(btn) => {
                    let events = match btn {
                        CardButton::Primary => self.timer.toggle(now),
                        CardButton::Stop => self.timer.stop(now),
                        CardButton::Next => self.timer.next_phase(now),
                    };
                    self.handle_timer_events(events);
                }
                WaylandEvent::PositionChanged { monitor, x, y } => {
                    self.ui_state.monitor_name = monitor;
                    self.ui_state.x = Some(x);
                    self.ui_state.y = Some(y);
                    self.save_ui_state();
                }
                WaylandEvent::ScaleChanged(scale) => {
                    self.ui_state.scale = scale;
                    self.save_ui_state();
                }
                WaylandEvent::FallbackNotice(msg) => {
                    self.alerts.notify_info("Flowtime — Wayland Notice", &msg);
                }
                WaylandEvent::OutputsChanged => {
                    self.sync_tray(now);
                }
                WaylandEvent::SurfaceClosed => {
                    self.loop_signal.stop();
                }
            }
        }
    }

    fn handle_ipc_request(&mut self, req: IpcRequest, now: Instant) -> IpcResponse {
        match req {
            IpcRequest::Flow { tag } => {
                let events = self.timer.start_flow(tag, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
                IpcResponse::Message("Flowtime started".to_string())
            }
            IpcRequest::Stopwatch { tag } => {
                let events = self.timer.start_stopwatch(tag, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
                IpcResponse::Message("Stopwatch started".to_string())
            }
            IpcRequest::Countdown { target_secs, tag } => {
                let events = self.timer.start_countdown(target_secs, tag, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
                IpcResponse::Message(format!(
                    "Countdown started ({})",
                    format_human(target_secs.max(1))
                ))
            }
            IpcRequest::Pomo { tag } => {
                let events = self.timer.start_pomo(tag, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
                IpcResponse::Message("Pomodoro started".to_string())
            }
            IpcRequest::Pause => {
                let events = self.timer.pause(now);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Resume => {
                let events = self.timer.resume(now);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Toggle => {
                let events = self.timer.toggle(now);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Next => {
                let events = self.timer.next_phase(now);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Stop => {
                let events = self.timer.stop(now);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Reset => {
                let events = self.timer.reset();
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::SetTag { text } => {
                let events = self.timer.set_tag(text);
                self.handle_timer_events(events);
                IpcResponse::Ok
            }
            IpcRequest::Show => {
                self.wayland.set_visible(true);
                IpcResponse::Ok
            }
            IpcRequest::Hide => {
                self.wayland.set_visible(false);
                IpcResponse::Ok
            }
            IpcRequest::ToggleVisibility => {
                let next = !self.wayland.is_visible();
                self.wayland.set_visible(next);
                IpcResponse::Ok
            }
            IpcRequest::SetGhost { enabled } => {
                let next = enabled.unwrap_or(!self.wayland.is_ghost());
                self.wayland.set_ghost(next);
                IpcResponse::Message(format!(
                    "Ghost click-through {}",
                    if next { "enabled" } else { "disabled" }
                ))
            }
            IpcRequest::SetBackground { mode } => {
                let next = mode.unwrap_or(match self.wayland.background() {
                    flowtime::cli::BackgroundMode::Blur => {
                        flowtime::cli::BackgroundMode::Transparent
                    }
                    flowtime::cli::BackgroundMode::Transparent => {
                        flowtime::cli::BackgroundMode::Blur
                    }
                });
                self.wayland.set_background(next);
                self.ui_state.background = next;
                self.save_ui_state();
                IpcResponse::Message(format!("Background switched to {next:?}").to_lowercase())
            }
            IpcRequest::SetTheme { theme } => {
                self.wayland.set_theme(theme);
                self.ui_state.theme = theme;
                self.save_ui_state();
                IpcResponse::Ok
            }
            IpcRequest::SetEffect { effect } => {
                self.wayland.set_effect(effect);
                self.ui_state.effect = effect;
                self.save_ui_state();
                IpcResponse::Ok
            }
            IpcRequest::SetFont { font } => {
                self.wayland.set_font(font);
                self.ui_state.font = font;
                self.save_ui_state();
                IpcResponse::Ok
            }
            IpcRequest::SetOpacity { value } => {
                let clamped = if value.is_finite() {
                    value.clamp(0.15, 0.95)
                } else {
                    return IpcResponse::Error("opacity must be a finite number".to_string());
                };
                self.wayland.set_opacity(clamped);
                self.ui_state.opacity = clamped;
                self.save_ui_state();
                IpcResponse::Ok
            }
            IpcRequest::SwitchMonitor { target } => match self.wayland.switch_monitor(&target) {
                Ok(mon) => IpcResponse::Message(format!(
                    "Monitor switched to {}",
                    mon.as_deref().unwrap_or("(default)")
                )),
                Err(err) => IpcResponse::Error(err),
            },
            IpcRequest::ListMonitors => IpcResponse::Monitors(self.wayland.monitors()),
            IpcRequest::Status => IpcResponse::Status(self.status_snapshot(now)),
            IpcRequest::Quit => {
                self.loop_signal.stop();
                IpcResponse::Message("Flowtime daemon stopping".to_string())
            }
        }
    }

    fn handle_tray_action(&mut self, action: TrayAction, now: Instant) {
        match action {
            TrayAction::TogglePauseResume => {
                let events = self.timer.toggle(now);
                self.handle_timer_events(events);
            }
            TrayAction::NextPhase => {
                let events = self.timer.next_phase(now);
                self.handle_timer_events(events);
            }
            TrayAction::Stop => {
                let events = self.timer.stop(now);
                self.handle_timer_events(events);
            }
            TrayAction::StartFlow => {
                let events = self.timer.start_flow(None, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
            }
            TrayAction::StartPomo => {
                let events = self.timer.start_pomo(None, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
            }
            TrayAction::StartCountdownSecs(secs) => {
                let events = self.timer.start_countdown(secs, None, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
            }
            TrayAction::StartStopwatch => {
                let events = self.timer.start_stopwatch(None, now);
                self.handle_timer_events(events);
                self.wayland.set_visible(true);
            }
            TrayAction::SetBackground(mode) => {
                self.wayland.set_background(mode);
                self.ui_state.background = mode;
                self.save_ui_state();
            }
            TrayAction::SetTheme(theme) => {
                self.wayland.set_theme(theme);
                self.ui_state.theme = theme;
                self.save_ui_state();
            }
            TrayAction::SetEffect(effect) => {
                self.wayland.set_effect(effect);
                self.ui_state.effect = effect;
                self.save_ui_state();
            }
            TrayAction::SetFont(font) => {
                self.wayland.set_font(font);
                self.ui_state.font = font;
                self.save_ui_state();
            }
            TrayAction::SetOpacity(opacity) => {
                let clamped = opacity.clamp(0.15, 0.95);
                self.wayland.set_opacity(clamped);
                self.ui_state.opacity = clamped;
                self.save_ui_state();
            }
            TrayAction::ToggleVisibility => {
                let next = !self.wayland.is_visible();
                self.wayland.set_visible(next);
            }
            TrayAction::ToggleGhost => {
                let next = !self.wayland.is_ghost();
                self.wayland.set_ghost(next);
            }
            TrayAction::SwitchMonitor(name) => {
                if let Err(err) = self.wayland.switch_monitor(&name) {
                    tracing::warn!("failed to switch monitor via tray: {err}");
                }
            }
            TrayAction::ToggleNotifications => {
                self.config.alerts.desktop_notification = !self.config.alerts.desktop_notification;
            }
            TrayAction::ToggleSound => {
                self.config.alerts.sound_enabled = !self.config.alerts.sound_enabled;
            }
            TrayAction::OpenConfig => {
                let _ = ProcessCommand::new("xdg-open")
                    .arg(&self.paths.config_file)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
            TrayAction::Quit => {
                self.loop_signal.stop();
            }
        }
    }

    fn apply_reloaded_config(&mut self, mut new_cfg: Config) {
        new_cfg.validate_and_clamp();
        self.timer.update_config(new_cfg.to_timer_config());
        self.ui_state.background = new_cfg.appearance.background;
        self.ui_state.theme = new_cfg.appearance.theme;
        self.ui_state.effect = new_cfg.appearance.effect;
        self.ui_state.font = new_cfg.appearance.font;
        self.ui_state.opacity = new_cfg.appearance.opacity;
        self.ui_state.scale = new_cfg.appearance.scale;
        self.config = new_cfg;
        self.sync_ui_appearance();
        self.save_ui_state();
        self.wayland.mark_dirty();
    }

    fn sync_render_and_wakeup(&mut self, loop_handle: &LoopHandle<'static, DaemonState>) {
        let now = Instant::now();
        self.drain_wayland_events(now);
        let snap = self.timer.snapshot(now);
        self.anim_active = self.wayland.render_with(&snap, false);
        self.drain_wayland_events(now);
        self.sync_tray(now);

        let desired = if self.anim_active {
            Some(ANIMATION_INTERVAL)
        } else if self.timer.state() == TimerRunState::Running {
            Some(RUNNING_TICK_INTERVAL)
        } else {
            None
        };

        if let Some(token) = self.timer_token.take() {
            loop_handle.remove(token);
        }

        if let Some(delay) = desired {
            let handle_clone = loop_handle.clone();
            match loop_handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
                state.timer_token = None;
                let tick_now = Instant::now();
                let events = state.timer.tick(tick_now);
                state.handle_timer_events(events);
                state.sync_render_and_wakeup(&handle_clone);
                TimeoutAction::Drop
            }) {
                Ok(tok) => self.timer_token = Some(tok),
                Err(err) => tracing::warn!("failed to arm timer wakeup: {err}"),
            }
        }
    }
}

fn run_daemon(paths: &AppPaths) -> Result<()> {
    let ipc = match IpcServer::bind(&paths.socket_file) {
        Ok(server) => server,
        Err(IpcError::AlreadyRunning) => {
            let _ = IpcClient::send(&paths.socket_file, &IpcRequest::Show);
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let config = Config::load_or_create_at(&paths.config_file)?;
    let ui_state = UiState::load_or_default_at(&paths.state_file, &config);
    let store = SessionStore::new(paths.sessions_file.clone());
    let timer = TimerEngine::new(config.to_timer_config());
    let alerts = AlertService::new();

    let mut appearance = config.appearance.clone();
    appearance.background = ui_state.background;
    appearance.theme = ui_state.theme;
    appearance.effect = ui_state.effect;
    appearance.font = ui_state.font;
    appearance.opacity = ui_state.opacity;
    appearance.scale = ui_state.scale;

    let (wayland, wayland_source) = WaylandApp::connect(WaylandInitConfig {
        appearance,
        monitor_name: ui_state.monitor_name.clone(),
        x: ui_state.x,
        y: ui_state.y,
        visible: true,
        ghost: false,
    })?;

    let mut event_loop: EventLoop<'static, DaemonState> =
        EventLoop::try_new().context("failed to initialize calloop event loop")?;
    let loop_handle = event_loop.handle();
    let loop_signal = event_loop.get_signal();

    let (cfg_tx, cfg_rx) = calloop::channel::channel::<Config>();
    let _cfg_watcher: Option<ConfigWatcherHandle> =
        match spawn_config_watcher(paths.config_file.clone(), cfg_tx) {
            Ok(w) => Some(w),
            Err(err) => {
                tracing::warn!("config watcher unavailable: {err}");
                None
            }
        };

    let (tray_tx, tray_rx) = calloop::channel::channel::<TrayAction>();
    let initial_tray = TraySnapshot {
        title: "Idle · Ready".to_string(),
        state: timer.state(),
        phase: timer.phase(),
        visible: wayland.is_visible(),
        ghost: wayland.is_ghost(),
        background: wayland.background(),
        theme: wayland.theme(),
        effect: wayland.effect(),
        font: wayland.font(),
        opacity: wayland.opacity(),
        notifications_enabled: config.alerts.desktop_notification,
        sound_enabled: config.alerts.sound_enabled,
        monitors: wayland.monitors(),
    };
    let tray = TrayHandle::spawn(initial_tray, tray_tx);

    let ipc_listener_clone: UnixListener = ipc
        .listener()
        .try_clone()
        .context("failed to clone IPC listener fd")?;

    let mut state = DaemonState {
        paths: paths.clone(),
        config,
        ui_state,
        timer,
        store,
        alerts,
        tray,
        last_tray_snapshot: None,
        wayland,
        ipc,
        loop_signal,
        timer_token: None,
        anim_active: false,
    };

    // Wayland source
    let handle_for_wl = loop_handle.clone();
    loop_handle
        .insert_source(wayland_source, move |_, queue, state| {
            let res = queue.dispatch_pending(&mut state.wayland);
            state.sync_render_and_wakeup(&handle_for_wl);
            res
        })
        .map_err(|e| anyhow::anyhow!("failed to insert WaylandSource: {e}"))?;

    // IPC Unix socket source
    let handle_for_ipc = loop_handle.clone();
    loop_handle
        .insert_source(
            Generic::new(ipc_listener_clone, Interest::READ, Mode::Level),
            move |_, _, state| {
                loop {
                    match state.ipc.try_accept_request() {
                        Ok(Some((stream, req))) => {
                            let now = Instant::now();
                            let resp = state.handle_ipc_request(req, now);
                            if let Err(err) = IpcServer::send_response(stream, &resp) {
                                tracing::warn!("failed to send IPC response: {err}");
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            tracing::warn!("IPC accept error: {err}");
                            break;
                        }
                    }
                }
                state.sync_render_and_wakeup(&handle_for_ipc);
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| anyhow::anyhow!("failed to insert IPC source: {e}"))?;

    // Tray channel source
    let handle_for_tray = loop_handle.clone();
    loop_handle
        .insert_source(tray_rx, move |event, _, state| {
            if let calloop::channel::Event::Msg(action) = event {
                state.handle_tray_action(action, Instant::now());
                state.sync_render_and_wakeup(&handle_for_tray);
            }
        })
        .map_err(|e| anyhow::anyhow!("failed to insert tray channel source: {e}"))?;

    // Config hot-reload channel source
    let handle_for_cfg = loop_handle.clone();
    loop_handle
        .insert_source(cfg_rx, move |event, _, state| {
            if let calloop::channel::Event::Msg(new_cfg) = event {
                state.apply_reloaded_config(new_cfg);
                state.sync_render_and_wakeup(&handle_for_cfg);
            }
        })
        .map_err(|e| anyhow::anyhow!("failed to insert config channel source: {e}"))?;

    // Initial render & events
    state.sync_render_and_wakeup(&loop_handle);

    event_loop
        .run(None, &mut state, |_| {})
        .context("calloop event loop exited with error")?;

    // Graceful shutdown cleanup
    let pos = state.wayland.position();
    state.ui_state.monitor_name = state.wayland.active_monitor();
    state.ui_state.x = Some(pos.0);
    state.ui_state.y = Some(pos.1);
    state.save_ui_state();
    if let Some(tray) = state.tray.take() {
        tray.shutdown();
    }
    Ok(())
}
