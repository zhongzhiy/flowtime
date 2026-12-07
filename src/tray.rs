use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, Status, ToolTip, Tray};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::timer::{MonitorInfo, TimerPhase, TimerRunState};

const ICON_SIZE: u32 = 22;

/// Actions emitted by the system tray icon and context menu toward the daemon event loop.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayAction {
    TogglePauseResume,
    NextPhase,
    Stop,
    StartFlow,
    StartPomo,
    StartCountdownSecs(u64),
    StartStopwatch,
    SetBackground(BackgroundMode),
    SetTheme(ThemeName),
    SetEffect(TextEffect),
    SetFont(FontPreset),
    SetOpacity(f32),
    ToggleVisibility,
    ToggleGhost,
    SwitchMonitor(String),
    ToggleNotifications,
    ToggleSound,
    OpenConfig,
    Quit,
}

/// Snapshot of daemon, timer, and window state mirrored in the system tray.
#[derive(Debug, Clone, PartialEq)]
pub struct TraySnapshot {
    pub title: String,
    pub state: TimerRunState,
    pub phase: TimerPhase,
    pub visible: bool,
    pub ghost: bool,
    pub background: BackgroundMode,
    pub theme: ThemeName,
    pub effect: TextEffect,
    pub font: FontPreset,
    pub opacity: f32,
    pub notifications_enabled: bool,
    pub sound_enabled: bool,
    pub monitors: Vec<MonitorInfo>,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            title: "Idle · Ready".to_string(),
            state: TimerRunState::Idle,
            phase: TimerPhase::Focus,
            visible: true,
            ghost: false,
            background: BackgroundMode::Transparent,
            theme: ThemeName::Catime,
            effect: TextEffect::Clean,
            font: FontPreset::Wallpoet,
            opacity: 0.72,
            notifications_enabled: true,
            sound_enabled: true,
            monitors: Vec::new(),
        }
    }
}

/// Renders a 22x22 dynamic StatusNotifierItem tray icon in big-endian ARGB32 (`[A, R, G, B]`).
pub fn render_tray_icon(state: TimerRunState, phase: TimerPhase, ghost: bool) -> Vec<Icon> {
    let Some(mut pixmap) = Pixmap::new(ICON_SIZE, ICON_SIZE) else {
        return Vec::new();
    };

    let (r, g, b, base_alpha) = match (state, phase) {
        (TimerRunState::Idle, _) => (148, 163, 184, 210),
        (TimerRunState::Running, TimerPhase::Focus) => (94, 234, 212, 255),
        (TimerRunState::Running, TimerPhase::Break) => (125, 211, 252, 255),
        (TimerRunState::Paused, _) => (251, 191, 36, 245),
        (TimerRunState::WaitingNext, _) => (251, 113, 133, 255),
    };

    let alpha = if ghost {
        (f32::from(base_alpha) * 0.45).round().clamp(32.0, 255.0) as u8
    } else {
        base_alpha
    };

    let center = ICON_SIZE as f32 / 2.0;

    // Outer circular ring (radius 8.0, stroke 2.4 -> cleanly inside [1.8..20.2], leaving corner pixels alpha=0)
    if let Some(ring_path) = PathBuilder::from_circle(center, center, 8.0) {
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(Color::from_rgba8(r, g, b, alpha)),
            anti_alias: true,
            ..Paint::default()
        };
        let stroke = Stroke {
            width: 2.4,
            ..Stroke::default()
        };
        pixmap.stroke_path(&ring_path, &paint, &stroke, Transform::identity(), None);
    }

    // Center status dot (smaller/subtler when Idle, fuller when active)
    let dot_radius = match state {
        TimerRunState::Idle => 2.2,
        TimerRunState::Running | TimerRunState::WaitingNext => 3.5,
        TimerRunState::Paused => 2.9,
    };
    let dot_alpha = if state == TimerRunState::Idle {
        (f32::from(alpha) * 0.65).round() as u8
    } else {
        alpha
    };

    if let Some(dot_path) = PathBuilder::from_circle(center, center, dot_radius) {
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(Color::from_rgba8(r, g, b, dot_alpha)),
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(&dot_path, &paint, FillRule::Winding, Transform::identity(), None);
    }

    vec![Icon {
        width: ICON_SIZE as i32,
        height: ICON_SIZE as i32,
        data: premul_rgba_to_argb_be(pixmap.data()),
    }]
}

/// Converts `tiny_skia::Pixmap` premultiplied `[R, G, B, A]` pixels to SNI big-endian `[A, R, G, B]`.
fn premul_rgba_to_argb_be(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for &[r, g, b, a] in rgba.as_chunks::<4>().0 {
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            out.extend_from_slice(&[255, r, g, b]);
        } else {
            let alpha_f = f32::from(a) / 255.0;
            let unpremul = |c: u8| -> u8 {
                (f32::from(c) / alpha_f).round().clamp(0.0, 255.0) as u8
            };
            out.extend_from_slice(&[a, unpremul(r), unpremul(g), unpremul(b)]);
        }
    }
    out
}

/// Escapes single underscores for DBusMenu mnemonic labels.
fn escape_mnemonic(label: &str) -> String {
    label.replace('_', "__")
}

/// `ksni::Tray` implementation for Flowtime.
pub struct FlowtimeTray {
    snapshot: TraySnapshot,
    tx: calloop::channel::Sender<TrayAction>,
}

impl FlowtimeTray {
    fn emit(&self, action: TrayAction) {
        if let Err(err) = self.tx.send(action) {
            tracing::warn!("failed to deliver tray action to event loop: {err}");
        }
    }

    fn action_item(&self, label: impl Into<String>, enabled: bool, action: TrayAction) -> MenuItem<Self> {
        StandardItem {
            label: label.into(),
            enabled,
            activate: Box::new(move |tray: &mut Self| {
                tray.emit(action.clone());
            }),
            ..Default::default()
        }
        .into()
    }

    fn quick_start_submenu(&self) -> MenuItem<Self> {
        SubMenu {
            label: "Quick Start".to_string(),
            submenu: vec![
                self.action_item("Flowtime Focus", true, TrayAction::StartFlow),
                self.action_item("Pomodoro 25/5", true, TrayAction::StartPomo),
                self.action_item("Countdown 15m", true, TrayAction::StartCountdownSecs(15 * 60)),
                self.action_item("Countdown 30m", true, TrayAction::StartCountdownSecs(30 * 60)),
                self.action_item("Countdown 45m", true, TrayAction::StartCountdownSecs(45 * 60)),
                self.action_item("Stopwatch", true, TrayAction::StartStopwatch),
            ],
            ..Default::default()
        }
        .into()
    }

    fn appearance_submenu(&self) -> MenuItem<Self> {
        let bg_selected = match self.snapshot.background {
            BackgroundMode::Blur => 0,
            BackgroundMode::Transparent => 1,
        };
        let bg_radio = MenuItem::RadioGroup(RadioGroup {
            selected: bg_selected,
            select: Box::new(|tray: &mut Self, idx| {
                let mode = if idx == 0 {
                    BackgroundMode::Blur
                } else {
                    BackgroundMode::Transparent
                };
                tray.emit(TrayAction::SetBackground(mode));
            }),
            options: vec![
                RadioItem {
                    label: "Background: Blur".to_string(),
                    ..Default::default()
                },
                RadioItem {
                    label: "Background: Transparent".to_string(),
                    ..Default::default()
                },
            ],
        });

        let theme_items = [
            ("Catime (Blue→Mint)", ThemeName::Catime),
            ("Obsidian (White)", ThemeName::Obsidian),
            ("Frost (Ink)", ThemeName::Frost),
            ("Sakura", ThemeName::Sakura),
            ("Sunset", ThemeName::Sunset),
            ("Aurora (Prism)", ThemeName::Aurora),
            ("Catppuccin", ThemeName::Catppuccin),
            ("Nord", ThemeName::Nord),
        ]
        .into_iter()
        .map(|(label, theme)| {
            CheckmarkItem {
                label: label.to_string(),
                checked: self.snapshot.theme == theme,
                activate: Box::new(move |tray: &mut Self| {
                    tray.emit(TrayAction::SetTheme(theme));
                }),
                ..Default::default()
            }
            .into()
        })
        .collect();

        let effect_items = [
            ("Clean (Catime)", TextEffect::Clean),
            ("Liquid Glass", TextEffect::Glass),
            ("Glow", TextEffect::Glow),
            ("Neon", TextEffect::Neon),
        ]
        .into_iter()
        .map(|(label, effect)| {
            CheckmarkItem {
                label: label.to_string(),
                checked: self.snapshot.effect == effect,
                activate: Box::new(move |tray: &mut Self| {
                    tray.emit(TrayAction::SetEffect(effect));
                }),
                ..Default::default()
            }
            .into()
        })
        .collect();

        let font_items = [
            ("Wallpoet (Catime)", FontPreset::Wallpoet),
            ("Silkscreen (Pixel)", FontPreset::Silkscreen),
            ("Jacquard 12 (Gothic)", FontPreset::Jacquard),
            ("Chakra Petch", FontPreset::Chakra),
            ("Instrument Serif", FontPreset::Serif),
            ("System Font", FontPreset::System),
        ]
        .into_iter()
        .map(|(label, font)| {
            CheckmarkItem {
                label: label.to_string(),
                checked: self.snapshot.font == font,
                activate: Box::new(move |tray: &mut Self| {
                    tray.emit(TrayAction::SetFont(font));
                }),
                ..Default::default()
            }
            .into()
        })
        .collect();

        let opacity_items = [("50%", 0.50_f32), ("70%", 0.70_f32), ("85%", 0.85_f32)]
            .into_iter()
            .map(|(label, value)| {
                CheckmarkItem {
                    label: label.to_string(),
                    checked: (self.snapshot.opacity - value).abs() < 0.03,
                    activate: Box::new(move |tray: &mut Self| {
                        tray.emit(TrayAction::SetOpacity(value));
                    }),
                    ..Default::default()
                }
                .into()
            })
            .collect();

        SubMenu {
            label: "Appearance".to_string(),
            submenu: vec![
                bg_radio,
                MenuItem::Separator,
                SubMenu {
                    label: "Theme".to_string(),
                    submenu: theme_items,
                    ..Default::default()
                }
                .into(),
                SubMenu {
                    label: "Font".to_string(),
                    submenu: font_items,
                    ..Default::default()
                }
                .into(),
                SubMenu {
                    label: "Text Effect".to_string(),
                    submenu: effect_items,
                    ..Default::default()
                }
                .into(),
                SubMenu {
                    label: "Opacity".to_string(),
                    submenu: opacity_items,
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .into()
    }

    fn window_submenu(&self) -> MenuItem<Self> {
        let vis_label = if self.snapshot.visible { "Hide" } else { "Show" };
        let monitor_items: Vec<MenuItem<Self>> = if self.snapshot.monitors.is_empty() {
            vec![StandardItem {
                label: "No Monitors Detected".to_string(),
                enabled: false,
                ..Default::default()
            }
            .into()]
        } else {
            self.snapshot
                .monitors
                .iter()
                .map(|mon| {
                    let name = mon.name.clone();
                    CheckmarkItem {
                        label: format!(
                            "{} ({}×{})",
                            escape_mnemonic(&mon.name),
                            mon.width,
                            mon.height
                        ),
                        checked: mon.active,
                        activate: Box::new(move |tray: &mut Self| {
                            tray.emit(TrayAction::SwitchMonitor(name.clone()));
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect()
        };

        SubMenu {
            label: "Window".to_string(),
            submenu: vec![
                self.action_item(vis_label, true, TrayAction::ToggleVisibility),
                CheckmarkItem {
                    label: "Ghost Click-Through".to_string(),
                    checked: self.snapshot.ghost,
                    activate: Box::new(|tray: &mut Self| {
                        tray.emit(TrayAction::ToggleGhost);
                    }),
                    ..Default::default()
                }
                .into(),
                SubMenu {
                    label: "Monitor".to_string(),
                    submenu: monitor_items,
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .into()
    }

    fn alerts_submenu(&self) -> MenuItem<Self> {
        SubMenu {
            label: "Alerts".to_string(),
            submenu: vec![
                CheckmarkItem {
                    label: "Desktop Notifications".to_string(),
                    checked: self.snapshot.notifications_enabled,
                    activate: Box::new(|tray: &mut Self| {
                        tray.emit(TrayAction::ToggleNotifications);
                    }),
                    ..Default::default()
                }
                .into(),
                CheckmarkItem {
                    label: "Mute Sound".to_string(),
                    checked: !self.snapshot.sound_enabled,
                    activate: Box::new(|tray: &mut Self| {
                        tray.emit(TrayAction::ToggleSound);
                    }),
                    ..Default::default()
                }
                .into(),
            ],
            ..Default::default()
        }
        .into()
    }
}

impl Tray for FlowtimeTray {
    fn id(&self) -> String {
        "flowtime".to_string()
    }

    fn title(&self) -> String {
        self.snapshot.title.clone()
    }

    fn status(&self) -> Status {
        if self.snapshot.state == TimerRunState::WaitingNext {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        render_tray_icon(self.snapshot.state, self.snapshot.phase, self.snapshot.ghost)
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Flowtime".to_string(),
            description: self.snapshot.title.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.emit(TrayAction::ToggleVisibility);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.emit(TrayAction::TogglePauseResume);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let header = StandardItem {
            label: escape_mnemonic(&self.snapshot.title),
            enabled: false,
            ..Default::default()
        }
        .into();

        let primary_item = match self.snapshot.state {
            TimerRunState::Idle => self.action_item("Start Flowtime", true, TrayAction::StartFlow),
            TimerRunState::Running => {
                self.action_item("Pause", true, TrayAction::TogglePauseResume)
            }
            TimerRunState::Paused => {
                self.action_item("Resume", true, TrayAction::TogglePauseResume)
            }
            TimerRunState::WaitingNext => {
                self.action_item("Resume", false, TrayAction::TogglePauseResume)
            }
        };

        let next_label = match self.snapshot.phase {
            TimerPhase::Focus => "Enter Break",
            TimerPhase::Break => "Next Phase",
        };
        let next_enabled = self.snapshot.state != TimerRunState::Idle;
        let stop_enabled = self.snapshot.state != TimerRunState::Idle;

        vec![
            header,
            primary_item,
            self.action_item(next_label, next_enabled, TrayAction::NextPhase),
            self.action_item("Stop", stop_enabled, TrayAction::Stop),
            MenuItem::Separator,
            self.quick_start_submenu(),
            self.appearance_submenu(),
            self.window_submenu(),
            self.alerts_submenu(),
            MenuItem::Separator,
            self.action_item("Open Config (config.toml)", true, TrayAction::OpenConfig),
            self.action_item("Quit Flowtime", true, TrayAction::Quit),
        ]
    }
}

/// Handle owning a running `ksni` blocking tray service.
pub struct TrayHandle {
    handle: ksni::blocking::Handle<FlowtimeTray>,
}

impl TrayHandle {
    /// Spawns the `ksni` SNI tray service on a dedicated background thread.
    ///
    /// Returns `None` cleanly (with a warning log) if D-Bus or a StatusNotifierWatcher
    /// is unavailable (for example, in headless CI).
    pub fn spawn(
        initial: TraySnapshot,
        tx: calloop::channel::Sender<TrayAction>,
    ) -> Option<Self> {
        let tray = FlowtimeTray {
            snapshot: initial,
            tx,
        };
        match tray.spawn() {
            Ok(handle) => Some(Self { handle }),
            Err(err) => {
                tracing::warn!("system tray unavailable, continuing without tray: {err}");
                None
            }
        }
    }

    /// Pushes an updated snapshot to the tray and triggers D-Bus property refresh.
    pub fn update(&self, snapshot: TraySnapshot) {
        if self.handle.is_closed() {
            return;
        }
        let _ = self.handle.update(move |tray| {
            tray.snapshot = snapshot;
        });
    }

    /// Gracefully shuts down the tray service and waits for completion.
    pub fn shutdown(self) {
        self.handle.shutdown().wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_tray_icon_produces_22x22_big_endian_argb32() {
        let icons = render_tray_icon(TimerRunState::Running, TimerPhase::Focus, false);
        assert_eq!(icons.len(), 1);
        let icon = &icons[0];
        assert_eq!(icon.width, 22);
        assert_eq!(icon.height, 22);
        assert_eq!(icon.data.len(), 22 * 22 * 4);

        // Top-left corner pixel (0, 0) lies outside the ring and must have alpha == 0.
        assert_eq!(icon.data[0], 0);
        assert_eq!(&icon.data[0..4], &[0, 0, 0, 0]);

        // Pixel at (11, 3) lies directly on the ring (distance 8.0 from center (11, 11)).
        let ring_idx = (3 * 22 + 11) * 4;
        assert!(
            icon.data[ring_idx] > 0,
            "expected non-zero alpha on ring pixel, got {:?}",
            &icon.data[ring_idx..ring_idx + 4]
        );

        // Center pixel (11, 11) lies inside the center dot.
        let center_idx = (11 * 22 + 11) * 4;
        assert_eq!(icon.data[center_idx], 255);
    }

    #[test]
    fn render_tray_icon_reduces_alpha_in_ghost_mode() {
        let normal = render_tray_icon(TimerRunState::Running, TimerPhase::Break, false);
        let ghost = render_tray_icon(TimerRunState::Running, TimerPhase::Break, true);

        let center_idx = (11 * 22 + 11) * 4;
        assert!(ghost[0].data[center_idx] < normal[0].data[center_idx]);
        assert!(ghost[0].data[center_idx] > 0);
    }

    #[test]
    fn tray_menu_builds_all_sections_and_emits_actions() {
        let (tx, rx) = calloop::channel::channel();
        let tray = FlowtimeTray {
            snapshot: TraySnapshot {
                title: "Flowtime · 24:38".to_string(),
                state: TimerRunState::Running,
                phase: TimerPhase::Focus,
                monitors: vec![MonitorInfo {
                    name: "eDP-1".to_string(),
                    width: 1920,
                    height: 1080,
                    scale: 1.0,
                    active: true,
                }],
                ..Default::default()
            },
            tx,
        };

        let items = tray.menu();
        assert!(items.len() >= 10);

        tray.emit(TrayAction::ToggleGhost);
        assert_eq!(rx.try_recv().unwrap(), TrayAction::ToggleGhost);
    }
}
