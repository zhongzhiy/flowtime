pub mod blur;
pub mod drag;
pub mod surface;

use std::time::Instant;

use anyhow::Context;
use smithay_client_toolkit::{
    background_effect::{BackgroundEffectHandler, BackgroundEffectState},
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::calloop_wayland_source::WaylandSource,
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler, BTN_LEFT},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        xdg::{
            window::{Window, WindowConfigure, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
    subcompositor::SubcompositorState,
};
use wayland_client::{
    backend::ObjectId,
    globals::{registry_queue_init, GlobalList},
    protocol::{
        wl_output::{self, WlOutput},
        wl_pointer::WlPointer,
        wl_seat::WlSeat,
        wl_shm,
        wl_surface::WlSurface,
    },
    Connection, Proxy, QueueHandle,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    viewporter::client::wp_viewporter::WpViewporter,
};

use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::config::AppearanceConfig;
use crate::timer::{MonitorInfo, TimerRunState, TimerSnapshot};
use crate::ui::renderer::GlassRenderer;
use crate::ui::{hit_test, CardButton, CardMetrics, CardViewState, HitZone};

pub use blur::{rounded_rect_region_rects, BlurBinding, BlurCapability, BlurGlobals};
pub use drag::DragController;
pub use surface::{
    BackendKind, FractionalScaleData, FractionalScaleHandler, OverlaySurface, SurfaceCreateParams,
    ViewportData,
};

const DEFAULT_FALLBACK_MONITOR_W: i32 = 1920;
const DEFAULT_FALLBACK_MONITOR_H: i32 = 1080;
const INITIAL_POOL_BYTES: usize = 512 * 1024;
const PARENT_POOL_BYTES: usize = 4096;

/// Initial configuration passed when constructing [`WaylandApp`].
#[derive(Debug, Clone)]
pub struct WaylandInitConfig {
    pub appearance: AppearanceConfig,
    pub monitor_name: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub visible: bool,
    pub ghost: bool,
}

/// High-level UI and window events emitted by [`WaylandApp`] for the daemon loop.
#[derive(Debug, Clone, PartialEq)]
pub enum WaylandEvent {
    ButtonClicked(CardButton),
    PositionChanged {
        monitor: Option<String>,
        x: i32,
        y: i32,
    },
    ScaleChanged(f32),
    FallbackNotice(String),
    OutputsChanged,
    SurfaceClosed,
}

/// Diagnostic report produced by [`diagnose_wayland`] for `flowtime doctor`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolDiagnostics {
    pub wayland_display: Option<String>,
    pub desktop_env: Option<String>,
    pub compositor_hint: String,
    pub has_layer_shell: bool,
    pub has_xdg_shell: bool,
    pub has_ext_background_effect: bool,
    pub ext_blur_capability: bool,
    pub has_kde_kwin_blur: bool,
    pub has_fractional_scale: bool,
    pub has_viewporter: bool,
    pub blur_capability: BlurCapability,
    pub backend_mode: String,
    pub monitors: Vec<MonitorInfo>,
    pub recommended_config_hints: Vec<String>,
}

/// SCTK Wayland application driving the floating glass overlay surface,
/// blur protocol integration, HiDPI fractional scaling, ghost input region,
/// and frame-synchronized drag state machine.
pub struct WaylandApp {
    conn: Connection,
    qh: QueueHandle<Self>,
    registry_state: RegistryState,
    compositor_state: CompositorState,
    shm: Shm,
    seat_state: SeatState,
    output_state: OutputState,
    layer_shell: Option<LayerShell>,
    xdg_shell: Option<XdgShell>,
    subcompositor_state: Option<SubcompositorState>,
    viewporter: Option<WpViewporter>,
    fractional_scale_mgr: Option<WpFractionalScaleManagerV1>,
    blur_globals: BlurGlobals,
    backend: BackendKind,
    pointers: Vec<(WlSeat, WlPointer)>,
    surface: Option<OverlaySurface>,
    pool: Option<SlotPool>,
    parent_pool: Option<SlotPool>,
    parent_buffer_attached: bool,
    renderer: GlassRenderer,
    view: CardViewState,
    drag: DragController,
    appearance: AppearanceConfig,
    visible: bool,
    active_monitor_name: Option<String>,
    has_saved_pos: bool,
    integer_scale: i32,
    fractional_scale_120: Option<u32>,
    frame_pending: bool,
    last_frame_time: Option<Instant>,
    last_snapshot: Option<TimerSnapshot>,
    last_rendered_snapshot: Option<TimerSnapshot>,
    dirty: bool,
    events: Vec<WaylandEvent>,
    fallback_notified: bool,
}

impl WaylandApp {
    /// Connects to the Wayland display, binds globals, runs initial discovery
    /// roundtrips, creates the overlay surface (when `visible`), and returns
    /// both [`WaylandApp`] and a [`WaylandSource`] ready to insert into `calloop`.
    pub fn connect(init: WaylandInitConfig) -> anyhow::Result<(Self, WaylandSource<Self>)> {
        let conn = Connection::connect_to_env()
            .context("failed to connect to Wayland display (is WAYLAND_DISPLAY set?)")?;
        let (globals, mut event_queue) =
            registry_queue_init::<Self>(&conn).context("failed to initialize Wayland registry")?;
        let qh = event_queue.handle();

        let registry_state = RegistryState::new(&globals);
        let compositor_state =
            CompositorState::bind(&globals, &qh).context("wl_compositor global is unavailable")?;
        let shm = Shm::bind(&globals, &qh).context("wl_shm global is unavailable")?;
        let seat_state = SeatState::new(&globals, &qh);
        let output_state = OutputState::new(&globals, &qh);

        let layer_shell = LayerShell::bind(&globals, &qh).ok();
        let xdg_shell = if layer_shell.is_none() {
            Some(
                XdgShell::bind(&globals, &qh)
                    .context("neither zwlr_layer_shell_v1 nor xdg_wm_base is available")?,
            )
        } else {
            None
        };
        let backend = if layer_shell.is_some() {
            BackendKind::WlrLayerShell
        } else {
            BackendKind::XdgToplevelFallback
        };

        let subcompositor_state = SubcompositorState::bind(
            compositor_state.wl_compositor().clone(),
            &globals,
            &qh,
        )
        .ok();
        let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ViewportData).ok();
        let fractional_scale_mgr: Option<WpFractionalScaleManagerV1> =
            globals.bind(&qh, 1..=1, ViewportData).ok();
        let blur_globals = BlurGlobals::bind(&globals, &qh);

        let mut appearance = init.appearance.clone();
        appearance.opacity = appearance.opacity.clamp(0.15, 0.95);
        appearance.ghost_opacity = appearance.ghost_opacity.clamp(0.05, 0.90);
        appearance.scale = appearance.scale.clamp(0.75, 1.6);
        appearance.corner_radius = appearance.corner_radius.clamp(0.0, 36.0);
        appearance.edge_padding = appearance.edge_padding.clamp(0, 100);

        let mut view = CardViewState::default();
        if init.ghost {
            view.ghost = true;
            view.ghost_progress = 1.0;
        }

        let has_saved_pos = init.x.is_some() && init.y.is_some();

        let mut app = Self {
            conn: conn.clone(),
            qh,
            registry_state,
            compositor_state,
            shm,
            seat_state,
            output_state,
            layer_shell,
            xdg_shell,
            subcompositor_state,
            viewporter,
            fractional_scale_mgr,
            blur_globals,
            backend,
            pointers: Vec::new(),
            surface: None,
            pool: None,
            parent_pool: None,
            parent_buffer_attached: false,
            renderer: GlassRenderer::new(),
            view,
            drag: DragController::new(init.x.unwrap_or(0), init.y.unwrap_or(0)),
            appearance,
            visible: init.visible,
            active_monitor_name: init.monitor_name,
            has_saved_pos,
            integer_scale: 1,
            fractional_scale_120: None,
            frame_pending: false,
            last_frame_time: None,
            last_snapshot: None,
            last_rendered_snapshot: None,
            dirty: true,
            events: Vec::new(),
            fallback_notified: false,
        };

        // Two roundtrips allow wl_output, xdg_output, wl_seat, and
        // ext_background_effect_manager_v1 capability events to settle.
        event_queue
            .roundtrip(&mut app)
            .context("initial Wayland roundtrip failed")?;
        event_queue
            .roundtrip(&mut app)
            .context("secondary Wayland output discovery roundtrip failed")?;

        app.resolve_initial_monitor_and_position();

        if app.visible {
            app.recreate_surface();
            event_queue
                .roundtrip(&mut app)
                .context("initial Wayland surface configure roundtrip failed")?;
        }

        let source = WaylandSource::new(conn, event_queue);
        Ok((app, source))
    }

    /// Drains pending [`WaylandEvent`]s emitted since the last call.
    pub fn drain_events(&mut self) -> Vec<WaylandEvent> {
        std::mem::take(&mut self.events)
    }

    /// Returns a reference to the underlying Wayland [`Connection`].
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Returns `"wlr-layer-shell"` or `"xdg-toplevel"`.
    pub fn compositor_backend(&self) -> &'static str {
        self.backend.as_str()
    }

    /// Returns the detected blur capability.
    pub fn blur_capability(&self) -> BlurCapability {
        self.blur_globals.capability()
    }

    /// Returns current card logical `(x, y)` position.
    pub fn position(&self) -> (i32, i32) {
        self.drag.pos()
    }

    /// Returns the active monitor name, if known.
    pub fn active_monitor(&self) -> Option<String> {
        self.active_monitor_name.clone()
    }

    /// Returns connected monitors along with logical dimensions and active status.
    pub fn monitors(&self) -> Vec<MonitorInfo> {
        self.output_state
            .outputs()
            .filter_map(|wl_out| {
                let info = self.output_state.info(&wl_out)?;
                let name = output_name_from_info(&info);
                let (width, height) = output_logical_size(&info);
                let active = self.active_monitor_name.as_deref() == Some(name.as_str());
                let scale = if active {
                    self.effective_scale()
                } else {
                    f64::from(info.scale_factor.max(1))
                };
                Some(MonitorInfo {
                    name,
                    width,
                    height,
                    scale,
                    active,
                })
            })
            .collect()
    }

    /// Switches the overlay surface to `"next"` or an exact monitor name.
    pub fn switch_monitor(&mut self, target: &str) -> Result<Option<String>, String> {
        let outputs: Vec<(WlOutput, MonitorInfo)> = self
            .output_state
            .outputs()
            .filter_map(|wl_out| {
                let info = self.output_state.info(&wl_out)?;
                let name = output_name_from_info(&info);
                let (width, height) = output_logical_size(&info);
                let active = self.active_monitor_name.as_deref() == Some(name.as_str());
                let scale = f64::from(info.scale_factor.max(1));
                Some((
                    wl_out,
                    MonitorInfo {
                        name,
                        width,
                        height,
                        scale,
                        active,
                    },
                ))
            })
            .collect();

        if outputs.is_empty() {
            return Err("no monitors available".to_string());
        }

        let chosen_idx = if target.eq_ignore_ascii_case("next") {
            match self
                .active_monitor_name
                .as_deref()
                .and_then(|cur| outputs.iter().position(|(_, m)| m.name == cur))
            {
                Some(idx) => (idx + 1) % outputs.len(),
                None => 0,
            }
        } else {
            outputs
                .iter()
                .position(|(_, m)| m.name == target)
                .ok_or_else(|| format!("unknown monitor '{target}'"))?
        };

        let (_, chosen_info) = &outputs[chosen_idx];
        let new_name = chosen_info.name.clone();
        let (card_w, card_h) = self.logical_card_dims();
        let (cx, cy) = self.drag.clamp_to_bounds(
            chosen_info.width,
            chosen_info.height,
            card_w,
            card_h,
        );
        self.active_monitor_name = Some(new_name.clone());
        self.integer_scale = (chosen_info.scale.round() as i32).max(1);
        self.has_saved_pos = true;

        if self.visible && self.backend == BackendKind::WlrLayerShell {
            self.recreate_surface();
        } else if let Some(surface) = &mut self.surface {
            surface.set_card_position(cx, cy);
            surface.sync_input_region(
                &self.compositor_state,
                self.view.ghost,
                self.drag.is_dragging(),
                cx,
                cy,
                card_w,
                card_h,
            );
            surface.commit_all();
        }

        self.events.push(WaylandEvent::PositionChanged {
            monitor: Some(new_name.clone()),
            x: cx,
            y: cy,
        });
        self.dirty = true;
        Ok(Some(new_name))
    }

    pub fn background(&self) -> BackgroundMode {
        self.appearance.background
    }

    pub fn theme(&self) -> ThemeName {
        self.appearance.theme
    }

    pub fn effect(&self) -> TextEffect {
        self.appearance.effect
    }

    pub fn font(&self) -> FontPreset {
        self.appearance.font
    }

    pub fn opacity(&self) -> f32 {
        self.appearance.opacity
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn is_ghost(&self) -> bool {
        self.view.ghost
    }

    pub fn is_pulsing(&self) -> bool {
        self.view.pulsing
    }

    /// Updates theme and marks the card dirty.
    pub fn set_theme(&mut self, theme: ThemeName) {
        if self.appearance.theme != theme {
            self.appearance.theme = theme;
            self.dirty = true;
        }
    }

    /// Updates text rendering effect and marks the card dirty.
    pub fn set_effect(&mut self, effect: TextEffect) {
        if self.appearance.effect != effect {
            self.appearance.effect = effect;
            self.dirty = true;
        }
    }

    /// Updates display font preset and marks the card dirty.
    pub fn set_font(&mut self, font: FontPreset) {
        if self.appearance.font != font {
            self.appearance.font = font;
            self.dirty = true;
        }
    }

    /// Updates card opacity (`0.15..=0.95`) and marks the card dirty.
    pub fn set_opacity(&mut self, opacity: f32) {
        let clamped = if opacity.is_finite() {
            opacity.clamp(0.15, 0.95)
        } else {
            self.appearance.opacity
        };
        if (self.appearance.opacity - clamped).abs() > f32::EPSILON {
            self.appearance.opacity = clamped;
            self.dirty = true;
        }
    }

    /// Switches between [`BackgroundMode::Blur`] and [`BackgroundMode::Transparent`].
    ///
    /// When running on `wlr-layer-shell` with [`BlurCapability::NamespaceRuleOnly`]
    /// (such as Hyprland or SwayFX), cleanly recreates the `LayerSurface` while
    /// preserving `(monitor, x, y)` so compositor `layerrule` toggles live.
    pub fn set_background(&mut self, mode: BackgroundMode) {
        if self.appearance.background == mode {
            return;
        }
        self.appearance.background = mode;
        self.dirty = true;

        if !self.visible {
            return;
        }

        if self.backend == BackendKind::WlrLayerShell
            && self.blur_globals.capability() == BlurCapability::NamespaceRuleOnly
        {
            self.recreate_surface();
            return;
        }

        let (logical_w, logical_h) = self.logical_card_dims();
        let corner_r = self.metrics().corner_radius.round().max(0.0) as i32;
        if let Some(surface) = &mut self.surface {
            surface.sync_blur(
                &self.compositor_state,
                &self.blur_globals,
                &self.qh,
                logical_w,
                logical_h,
                corner_r,
                mode,
            );
            surface.commit_all();
        }
    }

    /// Applies updated appearance settings (e.g. from `config.toml` hot-reload).
    pub fn set_appearance(&mut self, mut appearance: AppearanceConfig) {
        appearance.opacity = appearance.opacity.clamp(0.15, 0.95);
        appearance.ghost_opacity = appearance.ghost_opacity.clamp(0.05, 0.90);
        appearance.scale = appearance.scale.clamp(0.75, 1.6);
        appearance.corner_radius = appearance.corner_radius.clamp(0.0, 36.0);
        appearance.edge_padding = appearance.edge_padding.clamp(0, 100);

        let new_bg = appearance.background;
        let bg_changed = self.appearance.background != new_bg;
        let prev_bg = self.appearance.background;
        self.appearance = appearance;
        self.appearance.background = prev_bg;

        let (mon_w, mon_h) = self.active_monitor_size();
        let (card_w, card_h) = self.logical_card_dims();
        let (cx, cy) = self.drag.clamp_to_bounds(mon_w, mon_h, card_w, card_h);
        if let Some(surface) = &mut self.surface {
            surface.set_card_position(cx, cy);
            surface.sync_input_region(
                &self.compositor_state,
                self.view.ghost,
                self.drag.is_dragging(),
                cx,
                cy,
                card_w,
                card_h,
            );
        }

        if bg_changed {
            self.set_background(new_bg);
        } else {
            self.dirty = true;
        }
    }

    /// Enables or disables Ghost click-through mode (`wl_surface::set_input_region`).
    pub fn set_ghost(&mut self, enabled: bool) {
        if self.view.ghost == enabled {
            return;
        }
        self.view.ghost = enabled;
        if enabled {
            self.view.hovered = false;
            self.view.hovered_button = None;
            if self.drag.is_dragging() {
                let (mon_w, mon_h) = self.active_monitor_size();
                let (card_w, card_h) = self.logical_card_dims();
                let (x, y) = self.drag.end_drag(
                    self.appearance.snap_to_edge,
                    self.appearance.edge_padding,
                    mon_w,
                    mon_h,
                    card_w,
                    card_h,
                );
                if let Some(surface) = &self.surface {
                    surface.set_card_position(x, y);
                }
                self.events.push(WaylandEvent::PositionChanged {
                    monitor: self.active_monitor_name.clone(),
                    x,
                    y,
                });
            }
        }
        let (card_x, card_y) = self.drag.pos();
        let (card_w, card_h) = self.logical_card_dims();
        if let Some(surface) = &mut self.surface {
            if surface.is_subsurface_mode() {
                surface.sync_input_region(
                    &self.compositor_state,
                    enabled,
                    false,
                    card_x,
                    card_y,
                    card_w,
                    card_h,
                );
            } else {
                surface.set_ghost(&self.compositor_state, enabled);
            }
            surface.wl_surface().commit();
        }
        self.dirty = true;
    }

    /// Shows or hides the floating card cleanly without destroying position memory.
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.recreate_surface();
            self.dirty = true;
        } else {
            if self.drag.is_dragging() {
                let (mon_w, mon_h) = self.active_monitor_size();
                let (card_w, card_h) = self.logical_card_dims();
                let _ = self.drag.end_drag(
                    self.appearance.snap_to_edge,
                    self.appearance.edge_padding,
                    mon_w,
                    mon_h,
                    card_w,
                    card_h,
                );
            }
            self.frame_pending = false;
            self.parent_buffer_attached = false;
            self.surface = None;
            self.view.hovered = false;
            self.view.hovered_button = None;
        }
    }

    /// Starts or stops the finish breathing pulse animation.
    pub fn set_pulsing(&mut self, pulsing: bool) {
        if self.view.pulsing != pulsing {
            self.view.pulsing = pulsing;
            self.dirty = true;
        }
    }

    /// Forces a redraw on the next [`Self::render_with`] call.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Returns `true` if animations or dragging require compositor frame callbacks.
    pub fn needs_animation_frame(&self) -> bool {
        if !self.visible {
            return false;
        }
        let target_hover = if self.view.hovered { 1.0 } else { 0.0 };
        let target_ghost = if self.view.ghost { 1.0 } else { 0.0 };
        let target_progress = self
            .last_snapshot
            .as_ref()
            .map_or(0.0, |s| s.progress.clamp(0.0, 1.0));
        self.view.pulsing
            || (self.view.hover_progress - target_hover).abs() > 1e-4
            || (self.view.ghost_progress - target_ghost).abs() > 1e-4
            || (self.view.progress_smooth - target_progress).abs() > 2e-3
    }

    /// Renders and commits the floating card when dirty, forced, snapshot-updated,
    /// or actively animating. Returns `true` while high-FPS animations continue.
    pub fn render_with(&mut self, snapshot: &TimerSnapshot, force: bool) -> bool {
        self.last_snapshot = Some(snapshot.clone());

        if !self.visible {
            return false;
        }
        let Some(surface) = self.surface.as_ref() else {
            return false;
        };
        if !surface.configured {
            return false;
        }

        let snapshot_changed = self.last_rendered_snapshot.as_ref() != Some(snapshot);
        let animating_now = self.needs_animation_frame();

        if !force && !self.dirty && !snapshot_changed && !animating_now {
            return false;
        }

        let now = Instant::now();
        let dt = self
            .last_frame_time
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().clamp(0.001, 0.1))
            .unwrap_or(1.0 / 60.0);
        self.last_frame_time = Some(now);

        let count_up_running =
            snapshot.state == TimerRunState::Running && snapshot.remaining_secs.is_none();
        let anim_active = self
            .view
            .advance_animations(dt, snapshot.progress, count_up_running);
        let still_animating = anim_active;

        let metrics = self.metrics();
        let effective_scale = self.effective_scale();
        let frame = self.renderer.render(
            snapshot,
            &self.view,
            &metrics,
            self.appearance.theme,
            self.appearance.background,
            self.appearance.effect,
            self.appearance.font,
            &self.appearance.font_family,
            self.appearance.opacity,
            self.appearance.ghost_opacity,
            effective_scale as f32,
        );

        let stride = (frame.width as i32).saturating_mul(4);
        let needed_bytes = (frame.height as usize).saturating_mul(stride as usize);

        if self.pool.is_none() {
            match SlotPool::new(INITIAL_POOL_BYTES.max(needed_bytes * 2), &self.shm) {
                Ok(pool) => self.pool = Some(pool),
                Err(err) => {
                    tracing::error!("failed to allocate Wayland SHM SlotPool: {err}");
                    return false;
                }
            }
        }

        let Some(pool) = self.pool.as_mut() else {
            return false;
        };

        let (buffer, canvas) = match pool.create_buffer(
            frame.width as i32,
            frame.height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) {
            Ok(res) => res,
            Err(err) => {
                tracing::error!("failed to allocate Wayland SHM buffer: {err}");
                return false;
            }
        };

        let copy_len = frame.argb8888_premultiplied.len().min(canvas.len());
        canvas[..copy_len].copy_from_slice(&frame.argb8888_premultiplied[..copy_len]);

        let logical_w = metrics.logical_width.round().max(1.0) as i32;
        let logical_h = metrics.logical_height.round().max(1.0) as i32;
        let corner_r = metrics.corner_radius.round().max(0.0) as i32;
        let (card_x, card_y) = self.drag.pos();
        let dragging = self.drag.is_dragging();
        let ghost = self.view.ghost;

        if let Some(surface) = self.surface.as_mut() {
            surface.set_logical_size(logical_w, logical_h);
            surface.set_card_position(card_x, card_y);
            surface.sync_viewport_and_scale(logical_w, logical_h, self.integer_scale);
            surface.sync_blur(
                &self.compositor_state,
                &self.blur_globals,
                &self.qh,
                logical_w,
                logical_h,
                corner_r,
                self.appearance.background,
            );
            surface.sync_input_region(
                &self.compositor_state,
                ghost,
                dragging,
                card_x,
                card_y,
                logical_w,
                logical_h,
            );

            let content_wl = surface.content_wl_surface();
            if let Err(err) = buffer.attach_to(content_wl) {
                tracing::warn!("failed to attach SHM buffer: {err}");
                return false;
            }
            content_wl.damage_buffer(0, 0, frame.width as i32, frame.height as i32);

            if still_animating && !self.frame_pending {
                let parent_wl = surface.wl_surface();
                parent_wl.frame(&self.qh, FrameCallbackData(parent_wl.clone()));
                self.frame_pending = true;
            }

            surface.commit_all();
        }

        self.last_rendered_snapshot = Some(snapshot.clone());
        self.dirty = false;
        still_animating
    }

    fn metrics(&self) -> CardMetrics {
        CardMetrics::new(self.appearance.scale, self.appearance.corner_radius)
    }

    fn logical_card_dims(&self) -> (i32, i32) {
        let m = self.metrics();
        (
            m.logical_width.round().max(1.0) as i32,
            m.logical_height.round().max(1.0) as i32,
        )
    }

    fn effective_scale(&self) -> f64 {
        let has_viewport = self
            .surface
            .as_ref()
            .is_some_and(OverlaySurface::has_viewport)
            || self.viewporter.is_some();
        if has_viewport {
            if let Some(s120) = self.fractional_scale_120 {
                return (f64::from(s120) / 120.0).clamp(0.5, 4.0);
            }
        }
        f64::from(self.integer_scale.max(1))
    }

    fn active_output(&self) -> Option<WlOutput> {
        let target = self.active_monitor_name.as_deref();
        let mut first = None;
        for wl_out in self.output_state.outputs() {
            if first.is_none() {
                first = Some(wl_out.clone());
            }
            if let Some(name) = target {
                if let Some(info) = self.output_state.info(&wl_out) {
                    if output_name_from_info(&info) == name {
                        return Some(wl_out);
                    }
                }
            }
        }
        first
    }

    fn active_monitor_size(&self) -> (i32, i32) {
        if let Some(surface) = &self.surface {
            if let Some(sz) = surface.parent_size() {
                return sz;
            }
        }
        if let Some(wl_out) = self.active_output() {
            if let Some(info) = self.output_state.info(&wl_out) {
                return output_logical_size(&info);
            }
        }
        (DEFAULT_FALLBACK_MONITOR_W, DEFAULT_FALLBACK_MONITOR_H)
    }

    fn resolve_initial_monitor_and_position(&mut self) {
        let monitors = self.monitors();
        if let Some(selected) = monitors
            .iter()
            .find(|m| self.active_monitor_name.as_deref() == Some(m.name.as_str()))
            .or_else(|| monitors.first())
        {
            self.active_monitor_name = Some(selected.name.clone());
            self.integer_scale = (selected.scale.round() as i32).max(1);
        }

        let (mon_w, mon_h) = self.active_monitor_size();
        let (card_w, card_h) = self.logical_card_dims();
        let pad = self.appearance.edge_padding.max(0);

        if self.has_saved_pos {
            self.drag.clamp_to_bounds(mon_w, mon_h, card_w, card_h);
        } else {
            let default_x = (mon_w - card_w - pad).max(0);
            let default_y = pad.min((mon_h - card_h).max(0));
            self.drag.set_pos(default_x, default_y);
        }
    }

    fn recreate_surface(&mut self) {
        // Drop the previous OverlaySurface first so extension objects & role are destroyed cleanly.
        self.surface = None;
        self.frame_pending = false;
        self.parent_buffer_attached = false;
        self.fractional_scale_120 = None;
        self.last_rendered_snapshot = None;
        self.dirty = true;

        let (logical_w, logical_h) = self.logical_card_dims();
        let corner_r = self.metrics().corner_radius.round().max(0.0) as i32;
        let (x, y) = self.drag.pos();
        let output = self.active_output();
        let output_name = self.active_monitor_name.clone();

        if let Some(wl_out) = &output {
            if let Some(info) = self.output_state.info(wl_out) {
                self.integer_scale = info.scale_factor.max(1);
            }
        }

        let params = SurfaceCreateParams {
            logical_w,
            logical_h,
            corner_radius: corner_r,
            x,
            y,
            background: self.appearance.background,
            ghost: self.view.ghost,
            output: output.as_ref(),
            output_name,
        };

        let created = if let Some(layer_shell) = &self.layer_shell {
            if let (Some(subcompositor), Some(viewporter)) =
                (&self.subcompositor_state, &self.viewporter)
            {
                OverlaySurface::create_layer_subsurface(
                    &self.compositor_state,
                    layer_shell,
                    subcompositor,
                    viewporter,
                    self.fractional_scale_mgr.as_ref(),
                    &self.blur_globals,
                    &self.qh,
                    params,
                )
            } else {
                OverlaySurface::create_layer(
                    &self.compositor_state,
                    layer_shell,
                    self.viewporter.as_ref(),
                    self.fractional_scale_mgr.as_ref(),
                    &self.blur_globals,
                    &self.qh,
                    params,
                )
            }
        } else if let Some(xdg_shell) = &self.xdg_shell {
            if !self.fallback_notified {
                self.fallback_notified = true;
                self.events.push(WaylandEvent::FallbackNotice(
                    "Compositor does not expose wlr-layer-shell (e.g. GNOME Mutter); using frameless xdg_toplevel fallback. Enable 'Always on Top' / 'Always on Visible Workspace' from the window menu if needed."
                        .to_string(),
                ));
            }
            OverlaySurface::create_xdg_toplevel(
                &self.compositor_state,
                xdg_shell,
                self.viewporter.as_ref(),
                self.fractional_scale_mgr.as_ref(),
                &self.blur_globals,
                &self.qh,
                params,
            )
        } else {
            return;
        };

        self.surface = Some(created);
    }

    fn is_active_wl_surface(&self, wl_surface: &WlSurface) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|s| s.wl_surface() == wl_surface)
    }

    fn is_content_wl_surface(&self, wl_surface: &WlSurface) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|s| s.content_wl_surface() == wl_surface)
    }

    fn ensure_parent_transparent_buffer(&mut self, parent_w: i32, parent_h: i32) {
        let is_sub = self
            .surface
            .as_ref()
            .is_some_and(OverlaySurface::is_subsurface_mode);
        if !is_sub {
            return;
        }
        if !self.parent_buffer_attached {
            if self.parent_pool.is_none() {
                match SlotPool::new(PARENT_POOL_BYTES, &self.shm) {
                    Ok(pool) => self.parent_pool = Some(pool),
                    Err(err) => {
                        tracing::error!("failed to allocate parent SHM SlotPool: {err}");
                        return;
                    }
                }
            }
            if let Some(pool) = self.parent_pool.as_mut() {
                if let Ok((buffer, canvas)) =
                    pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
                {
                    if canvas.len() >= 4 {
                        canvas[..4].copy_from_slice(&[0, 0, 0, 0]);
                    }
                    if let Some(surface) = &self.surface {
                        let parent_wl = surface.wl_surface();
                        if buffer.attach_to(parent_wl).is_ok() {
                            parent_wl.damage_buffer(0, 0, 1, 1);
                            self.parent_buffer_attached = true;
                        }
                    }
                }
            }
        }
        if let Some(surface) = &self.surface {
            surface.sync_parent_viewport(parent_w, parent_h);
        }
    }
}

impl ProvidesRegistryState for WaylandApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers!(OutputState, SeatState);
}

impl CompositorHandler for WaylandApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        new_factor: i32,
    ) {
        if !self.is_content_wl_surface(surface) {
            return;
        }
        let next = new_factor.max(1);
        if self.integer_scale != next {
            self.integer_scale = next;
            if self.fractional_scale_120.is_none() {
                self.dirty = true;
                if let Some(snap) = self.last_snapshot.clone() {
                    self.render_with(&snap, false);
                }
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        _time: u32,
    ) {
        if !self.is_active_wl_surface(surface) {
            return;
        }
        self.frame_pending = false;

        if let Some(snap) = self.last_snapshot.clone() {
            self.render_with(&snap, self.dirty);
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &WlSurface,
        output: &WlOutput,
    ) {
        if !self.is_active_wl_surface(surface) {
            return;
        }
        if let Some(info) = self.output_state.info(output) {
            let name = output_name_from_info(&info);
            if self.active_monitor_name.as_deref() != Some(name.as_str()) {
                self.active_monitor_name = Some(name);
            }
            self.integer_scale = info.scale_factor.max(1);
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &WlSurface,
        _output: &WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: WlOutput,
    ) {
        if self.active_monitor_name.is_none() {
            if let Some(info) = self.output_state.info(&output) {
                self.active_monitor_name = Some(output_name_from_info(&info));
                self.integer_scale = info.scale_factor.max(1);
                self.resolve_initial_monitor_and_position();
            }
        }
        self.events.push(WaylandEvent::OutputsChanged);
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: WlOutput,
    ) {
        if let Some(info) = self.output_state.info(&output) {
            let name = output_name_from_info(&info);
            if self.active_monitor_name.as_deref() == Some(name.as_str()) {
                self.integer_scale = info.scale_factor.max(1);
                let (mon_w, mon_h) = output_logical_size(&info);
                let (card_w, card_h) = self.logical_card_dims();
                let (cx, cy) = self.drag.clamp_to_bounds(mon_w, mon_h, card_w, card_h);
                if let Some(surface) = &mut self.surface {
                    surface.set_card_position(cx, cy);
                    surface.sync_input_region(
                        &self.compositor_state,
                        self.view.ghost,
                        self.drag.is_dragging(),
                        cx,
                        cy,
                        card_w,
                        card_h,
                    );
                }
                self.dirty = true;
            }
        }
        self.events.push(WaylandEvent::OutputsChanged);
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: WlOutput,
    ) {
        let removed_name = self.output_state.info(&output).map(|i| output_name_from_info(&i));
        if removed_name.is_some() && removed_name == self.active_monitor_name {
            let fallback = self
                .monitors()
                .into_iter()
                .find(|m| Some(&m.name) != removed_name.as_ref());
            self.active_monitor_name = fallback.map(|m| m.name);
            let (mon_w, mon_h) = self.active_monitor_size();
            let (card_w, card_h) = self.logical_card_dims();
            let (cx, cy) = self.drag.clamp_to_bounds(mon_w, mon_h, card_w, card_h);
            if self.visible && self.backend == BackendKind::WlrLayerShell {
                self.recreate_surface();
            } else if let Some(surface) = &self.surface {
                surface.set_card_position(cx, cy);
            }
        }
        self.events.push(WaylandEvent::OutputsChanged);
    }
}

impl ShmHandler for WaylandApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl SeatHandler for WaylandApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && !self.pointers.iter().any(|(s, _)| s == &seat)
        {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                self.pointers.push((seat, ptr));
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer {
            self.pointers.retain(|(s, ptr)| {
                if s == &seat {
                    ptr.release();
                    false
                } else {
                    true
                }
            });
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, seat: WlSeat) {
        self.pointers.retain(|(s, ptr)| {
            if s == &seat {
                ptr.release();
                false
            } else {
                true
            }
        });
    }
}

impl PointerHandler for WaylandApp {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        pointer: &WlPointer,
        events: &[PointerEvent],
    ) {
        let metrics = self.metrics();
        let (card_w, card_h) = self.logical_card_dims();
        let is_subsurface = self
            .surface
            .as_ref()
            .is_some_and(OverlaySurface::is_subsurface_mode);
        let mut need_immediate_render = false;
        let mut latest_drag_pos: Option<(f64, f64)> = None;

        for event in events {
            if !self.is_active_wl_surface(&event.surface) {
                continue;
            }
            let (px, py) = event.position;
            let (card_x, card_y) = self.drag.pos();
            let (lx, ly) = if is_subsurface {
                (px - f64::from(card_x), py - f64::from(card_y))
            } else {
                (px, py)
            };

            match event.kind {
                PointerEventKind::Enter { .. } => {
                    if !self.view.ghost {
                        self.view.hovered = true;
                        let zone = hit_test(lx, ly, &metrics, true);
                        self.view.hovered_button = match zone {
                            HitZone::Button(b) => Some(b),
                            _ => None,
                        };
                        self.dirty = true;
                        need_immediate_render = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if !self.drag.is_dragging() {
                        self.view.hovered = false;
                        self.view.hovered_button = None;
                        self.dirty = true;
                        need_immediate_render = true;
                    }
                }
                PointerEventKind::Motion { .. } => {
                    if self.drag.is_dragging() {
                        let cur = if is_subsurface {
                            (px, py)
                        } else {
                            (f64::from(card_x) + px, f64::from(card_y) + py)
                        };
                        latest_drag_pos = Some(cur);
                    } else if !self.view.ghost {
                        let buttons_visible =
                            self.view.hovered || self.view.hover_progress > 0.05;
                        let next_btn = match hit_test(lx, ly, &metrics, buttons_visible) {
                            HitZone::Button(b) => Some(b),
                            _ => None,
                        };
                        if next_btn != self.view.hovered_button {
                            self.view.hovered_button = next_btn;
                            self.dirty = true;
                            need_immediate_render = true;
                        }
                    }
                }
                PointerEventKind::Press {
                    button: BTN_LEFT,
                    serial,
                    ..
                } => {
                    if self.view.ghost {
                        continue;
                    }
                    let buttons_visible =
                        self.view.hovered || self.view.hover_progress > 0.05;
                    match hit_test(lx, ly, &metrics, buttons_visible) {
                        HitZone::Button(btn) => {
                            self.events.push(WaylandEvent::ButtonClicked(btn));
                        }
                        HitZone::DragArea => {
                            let has_layer = self
                                .surface
                                .as_ref()
                                .is_some_and(|s| s.layer_surface().is_some());
                            if has_layer {
                                let (cur_x, cur_y) = if is_subsurface {
                                    (px, py)
                                } else {
                                    (f64::from(card_x) + px, f64::from(card_y) + py)
                                };
                                self.drag.begin_drag(cur_x, cur_y);
                                latest_drag_pos = None;
                                if is_subsurface {
                                    if let Some(surface) = &mut self.surface {
                                        surface.sync_input_region(
                                            &self.compositor_state,
                                            false,
                                            true,
                                            card_x,
                                            card_y,
                                            card_w,
                                            card_h,
                                        );
                                        surface.wl_surface().commit();
                                    }
                                }
                            } else if let Some(window) =
                                self.surface.as_ref().and_then(OverlaySurface::xdg_window)
                            {
                                if let Some(seat) = self
                                    .pointers
                                    .iter()
                                    .find(|(_, p)| p == pointer)
                                    .map(|(s, _)| s)
                                {
                                    window.move_(seat, serial);
                                }
                            }
                        }
                        HitZone::Outside => {}
                    }
                }
                PointerEventKind::Release {
                    button: BTN_LEFT, ..
                } if self.drag.is_dragging() => {
                    latest_drag_pos = None;
                    let (mon_w, mon_h) = self.active_monitor_size();
                    let (x, y) = self.drag.end_drag(
                        self.appearance.snap_to_edge,
                        self.appearance.edge_padding,
                        mon_w,
                        mon_h,
                        card_w,
                        card_h,
                    );
                    self.has_saved_pos = true;
                    let ghost = self.view.ghost;
                    if let Some(surface) = &mut self.surface {
                        surface.set_card_position(x, y);
                        surface.sync_input_region(
                            &self.compositor_state,
                            ghost,
                            false,
                            x,
                            y,
                            card_w,
                            card_h,
                        );
                        surface.wl_surface().commit();
                    }
                    self.events.push(WaylandEvent::PositionChanged {
                        monitor: self.active_monitor_name.clone(),
                        x,
                        y,
                    });
                    need_immediate_render = true;
                }
                PointerEventKind::Axis { vertical, .. }
                    if !self.drag.is_dragging() && !self.view.ghost =>
                {
                    let dir = if vertical.value120 != 0 {
                        -f32::from(vertical.value120 as i16) / 120.0
                    } else if vertical.discrete != 0 {
                        -(vertical.discrete as f32)
                    } else if vertical.absolute.abs() > 0.1 {
                        -(vertical.absolute as f32 / 15.0)
                    } else {
                        0.0
                    };
                    if dir.abs() > 0.01 {
                        let next_scale =
                            (self.appearance.scale + dir * 0.06).clamp(0.75, 1.6);
                        if (next_scale - self.appearance.scale).abs() > 0.005 {
                            self.appearance.scale = next_scale;
                            let (mon_w, mon_h) = self.active_monitor_size();
                            let new_metrics = self.metrics();
                            let new_w = new_metrics.logical_width.round().max(1.0) as i32;
                            let new_h = new_metrics.logical_height.round().max(1.0) as i32;
                            let (cx, cy) =
                                self.drag.clamp_to_bounds(mon_w, mon_h, new_w, new_h);
                            if let Some(surface) = &self.surface {
                                surface.set_card_position(cx, cy);
                            }
                            self.dirty = true;
                            need_immediate_render = true;
                            self.events.push(WaylandEvent::ScaleChanged(next_scale));
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some((cx, cy)) = latest_drag_pos {
            let (mon_w, mon_h) = self.active_monitor_size();
            if let Some((nx, ny)) = self.drag.drag_to(cx, cy, mon_w, mon_h, card_w, card_h) {
                if let Some(surface) = &self.surface {
                    surface.set_card_position(nx, ny);
                    surface.wl_surface().commit();
                }
            }
        }

        if need_immediate_render {
            if let Some(snap) = self.last_snapshot.clone() {
                self.render_with(&snap, false);
            }
        }
    }
}

impl LayerShellHandler for WaylandApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.is_active_wl_surface(layer.wl_surface()) {
            self.surface = None;
            self.frame_pending = false;
            self.parent_buffer_attached = false;
            self.events.push(WaylandEvent::SurfaceClosed);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if !self.is_active_wl_surface(layer.wl_surface()) {
            return;
        }
        let is_subsurface = self
            .surface
            .as_ref()
            .is_some_and(OverlaySurface::is_subsurface_mode);

        if is_subsurface {
            let fallback_size = self.active_monitor_size();
            let parent_w = if configure.new_size.0 > 0 {
                configure.new_size.0 as i32
            } else {
                fallback_size.0
            };
            let parent_h = if configure.new_size.1 > 0 {
                configure.new_size.1 as i32
            } else {
                fallback_size.1
            };
            let (card_w, card_h) = self.logical_card_dims();
            let (cx, cy) = self.drag.clamp_to_bounds(parent_w, parent_h, card_w, card_h);
            let ghost = self.view.ghost;
            let dragging = self.drag.is_dragging();

            let mut was_configured = false;
            if let Some(surface) = self.surface.as_mut() {
                was_configured = surface.configured;
                surface.configured = true;
                surface.set_parent_size(parent_w, parent_h);
                surface.set_card_position(cx, cy);
                surface.sync_input_region(
                    &self.compositor_state,
                    ghost,
                    dragging,
                    cx,
                    cy,
                    card_w,
                    card_h,
                );
            }
            self.ensure_parent_transparent_buffer(parent_w, parent_h);

            if !was_configured {
                self.dirty = true;
                if let Some(snap) = self.last_snapshot.clone() {
                    self.render_with(&snap, true);
                } else if let Some(surface) = &self.surface {
                    surface.commit_all();
                }
            } else if let Some(surface) = &self.surface {
                surface.commit_all();
            }
        } else {
            let mut should_render = false;
            let (card_w, card_h) = self.logical_card_dims();
            if let Some(surface) = self.surface.as_mut() {
                let was_configured = surface.configured;
                surface.configured = true;
                let size_changed = configure.new_size.0 != card_w.max(1) as u32
                    || configure.new_size.1 != card_h.max(1) as u32;
                if !was_configured || size_changed {
                    self.dirty = true;
                    should_render = true;
                }
            }
            if should_render {
                if let Some(snap) = self.last_snapshot.clone() {
                    self.render_with(&snap, true);
                }
            }
        }
    }
}

impl WindowHandler for WaylandApp {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, window: &Window) {
        if self.is_active_wl_surface(window.wl_surface()) {
            self.surface = None;
            self.frame_pending = false;
            self.events.push(WaylandEvent::SurfaceClosed);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        window: &Window,
        _configure: WindowConfigure,
        _serial: u32,
    ) {
        if let Some(surface) = self.surface.as_mut() {
            if surface.wl_surface() == window.wl_surface() {
                surface.configured = true;
                self.dirty = true;
            }
        }
        if let Some(snap) = self.last_snapshot.clone() {
            self.render_with(&snap, true);
        }
    }
}

impl BackgroundEffectHandler for WaylandApp {
    fn background_effect_state(&mut self) -> &mut BackgroundEffectState {
        self.blur_globals.background_effect_state()
    }

    fn update_capabilities(&mut self) {
        self.dirty = true;
    }
}

impl FractionalScaleHandler for WaylandApp {
    fn preferred_scale(&mut self, surface_id: ObjectId, scale_120: u32) {
        let matches_active = self
            .surface
            .as_ref()
            .is_some_and(|s| s.content_wl_surface().id() == surface_id);
        if !matches_active {
            return;
        }
        let clamped = scale_120.max(60);
        if self.fractional_scale_120 != Some(clamped) {
            self.fractional_scale_120 = Some(clamped);
            self.dirty = true;
            if let Some(snap) = self.last_snapshot.clone() {
                self.render_with(&snap, false);
            }
        }
    }
}

delegate_registry!(WaylandApp);
delegate_dispatch2!(WaylandApp);

fn output_name_from_info(info: &smithay_client_toolkit::output::OutputInfo) -> String {
    info.name
        .clone()
        .unwrap_or_else(|| format!("output-{}", info.id))
}

fn output_logical_size(info: &smithay_client_toolkit::output::OutputInfo) -> (i32, i32) {
    if let Some((w, h)) = info.logical_size {
        if w > 0 && h > 0 {
            return (w, h);
        }
    }
    let mode = info
        .modes
        .iter()
        .find(|m| m.current)
        .or_else(|| info.modes.iter().find(|m| m.preferred))
        .or_else(|| info.modes.first());
    let Some(mode) = mode else {
        return (DEFAULT_FALLBACK_MONITOR_W, DEFAULT_FALLBACK_MONITOR_H);
    };
    let (mw, mh) = match info.transform {
        wl_output::Transform::_90
        | wl_output::Transform::_270
        | wl_output::Transform::Flipped90
        | wl_output::Transform::Flipped270 => (mode.dimensions.1, mode.dimensions.0),
        _ => mode.dimensions,
    };
    let scale = info.scale_factor.max(1);
    ((mw / scale).max(1), (mh / scale).max(1))
}

struct DoctorApp {
    registry_state: RegistryState,
    output_state: OutputState,
    blur_globals: BlurGlobals,
}

impl ProvidesRegistryState for DoctorApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers!(OutputState);
}

impl OutputHandler for DoctorApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {}
    fn update_output(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {}
    fn output_destroyed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _output: WlOutput) {}
}

impl BackgroundEffectHandler for DoctorApp {
    fn background_effect_state(&mut self) -> &mut BackgroundEffectState {
        self.blur_globals.background_effect_state()
    }

    fn update_capabilities(&mut self) {}
}

delegate_registry!(DoctorApp);
delegate_dispatch2!(DoctorApp);

/// Inspects Wayland compositor protocols without opening a window (`flowtime doctor`).
pub fn diagnose_wayland() -> anyhow::Result<ProtocolDiagnostics> {
    let conn = Connection::connect_to_env()
        .context("failed to connect to Wayland display (is WAYLAND_DISPLAY set?)")?;
    let (globals, mut event_queue) =
        registry_queue_init::<DoctorApp>(&conn).context("failed to query Wayland registry")?;
    let qh = event_queue.handle();

    let has_layer_shell = has_global(&globals, "zwlr_layer_shell_v1");
    let has_xdg_shell = has_global(&globals, "xdg_wm_base");
    let has_fractional_scale = has_global(&globals, "wp_fractional_scale_manager_v1");
    let has_viewporter = has_global(&globals, "wp_viewporter");

    let registry_state = RegistryState::new(&globals);
    let output_state = OutputState::new(&globals, &qh);
    let blur_globals = BlurGlobals::bind(&globals, &qh);

    let mut state = DoctorApp {
        registry_state,
        output_state,
        blur_globals,
    };

    event_queue.roundtrip(&mut state)?;
    event_queue.roundtrip(&mut state)?;

    let has_ext_background_effect = state.blur_globals.has_ext_background_effect();
    let ext_blur_capability = state.blur_globals.ext_supports_blur();
    let has_kde_kwin_blur = state.blur_globals.has_kde_kwin_blur();
    let blur_capability = state.blur_globals.capability();

    let monitors: Vec<MonitorInfo> = state
        .output_state
        .outputs()
        .enumerate()
        .filter_map(|(idx, wl_out)| {
            let info = state.output_state.info(&wl_out)?;
            let name = output_name_from_info(&info);
            let (width, height) = output_logical_size(&info);
            Some(MonitorInfo {
                name,
                width,
                height,
                scale: f64::from(info.scale_factor.max(1)),
                active: idx == 0,
            })
        })
        .collect();

    let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
    let desktop_env = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let compositor_hint = detect_compositor_hint(desktop_env.as_deref(), has_layer_shell);
    let backend_mode = if has_layer_shell {
        BackendKind::WlrLayerShell.as_str().to_string()
    } else if has_xdg_shell {
        BackendKind::XdgToplevelFallback.as_str().to_string()
    } else {
        "unsupported".to_string()
    };

    let recommended_config_hints = build_config_hints(&compositor_hint, has_layer_shell, blur_capability);

    Ok(ProtocolDiagnostics {
        wayland_display,
        desktop_env,
        compositor_hint,
        has_layer_shell,
        has_xdg_shell,
        has_ext_background_effect,
        ext_blur_capability,
        has_kde_kwin_blur,
        has_fractional_scale,
        has_viewporter,
        blur_capability,
        backend_mode,
        monitors,
        recommended_config_hints,
    })
}

fn has_global(globals: &GlobalList, iface: &str) -> bool {
    globals
        .contents()
        .with_list(|list| list.iter().any(|g| g.interface == iface))
}

fn detect_compositor_hint(desktop_env: Option<&str>, has_layer_shell: bool) -> String {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return "Hyprland".to_string();
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        return "Sway / SwayFX".to_string();
    }
    if std::env::var_os("NIRI_SOCKET").is_some() {
        return "Niri".to_string();
    }
    if let Some(de) = desktop_env {
        let lower = de.to_ascii_lowercase();
        if lower.contains("hyprland") {
            return "Hyprland".to_string();
        }
        if lower.contains("kde") || lower.contains("plasma") {
            return "KDE Plasma".to_string();
        }
        if lower.contains("gnome") {
            return "GNOME (Mutter)".to_string();
        }
        if lower.contains("sway") {
            return "Sway / SwayFX".to_string();
        }
        if !de.trim().is_empty() {
            return de.to_string();
        }
    }
    if !has_layer_shell {
        "GNOME / non-layer-shell compositor".to_string()
    } else {
        "wlroots / Wayland compositor".to_string()
    }
}

fn build_config_hints(
    compositor_hint: &str,
    has_layer_shell: bool,
    blur_cap: BlurCapability,
) -> Vec<String> {
    if !has_layer_shell {
        return vec![
            "wlr-layer-shell is absent; Flowtime uses frameless xdg_toplevel fallback.".to_string(),
            "Right-click the window or use GNOME shortcuts to enable 'Always on Top' and 'Always on Visible Workspace'.".to_string(),
        ];
    }

    match blur_cap {
        BlurCapability::ExtBackgroundEffect => vec![
            "Compositor supports ext_background_effect_manager_v1 blur out of the box (no extra rules required).".to_string(),
        ],
        BlurCapability::KdeKwinBlur => vec![
            "Compositor supports org_kde_kwin_blur_manager blur out of the box (no extra rules required).".to_string(),
        ],
        BlurCapability::NamespaceRuleOnly => {
            if compositor_hint.contains("Hyprland") {
                vec![
                    "Hyprland >= 0.53: layerrule = blur on, ignore_alpha 0.2, match:namespace flowtime-blur".to_string(),
                    "Hyprland < 0.53:  layerrule = blur, flowtime-blur  &&  layerrule = ignorealpha 0.2, flowtime-blur".to_string(),
                ]
            } else if compositor_hint.contains("Sway") {
                vec![
                    "SwayFX: layer_effects \"flowtime-blur\" blur enable; blur_xray disable; shadows disable".to_string(),
                ]
            } else {
                vec![
                    "If your compositor supports layer blur rules, match layer namespace \"flowtime-blur\" (transparent mode uses \"flowtime\").".to_string(),
                ]
            }
        }
    }
}
