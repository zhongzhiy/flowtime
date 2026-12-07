use smithay_client_toolkit::{
    background_effect::BackgroundEffectHandler,
    compositor::{CompositorState, Region, SurfaceData},
    dispatch2::Dispatch2,
    globals::GlobalData,
    reexports::protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceData},
        xdg::{
            window::{Window, WindowData, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    subcompositor::{SubcompositorState, SubsurfaceData},
};
use wayland_client::{
    backend::ObjectId,
    protocol::{
        wl_output::WlOutput,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::{
    ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    wp::{
        fractional_scale::v1::client::{
            wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
            wp_fractional_scale_v1::{self, WpFractionalScaleV1},
        },
        viewporter::client::{
            wp_viewport::{self, WpViewport},
            wp_viewporter::{self, WpViewporter},
        },
    },
    xdg::{
        decoration::zv1::client::zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        shell::client::{xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel},
    },
};
use wayland_protocols_plasma::blur::client::org_kde_kwin_blur::OrgKdeKwinBlur;

use crate::cli::BackgroundMode;
use crate::wayland::blur::{BlurBinding, BlurGlobals, KdeBlurData};

/// Active Wayland shell backend used for the floating card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    WlrLayerShell,
    XdgToplevelFallback,
}

impl BackendKind {
    /// Machine-readable backend identifier exposed in `StatusSnapshot` / IPC.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WlrLayerShell => "wlr-layer-shell",
            Self::XdgToplevelFallback => "xdg-toplevel",
        }
    }
}

/// Userdata marker for `wp_viewporter`, `wp_viewport`, and `wp_fractional_scale_manager_v1`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ViewportData;

impl<D> Dispatch2<WpViewporter, D> for ViewportData {
    fn event(
        &self,
        _state: &mut D,
        _proxy: &WpViewporter,
        _event: wp_viewporter::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
    }
}

impl<D> Dispatch2<WpViewport, D> for ViewportData {
    fn event(
        &self,
        _state: &mut D,
        _proxy: &WpViewport,
        _event: wp_viewport::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
    }
}

impl<D> Dispatch2<WpFractionalScaleManagerV1, D> for ViewportData {
    fn event(
        &self,
        _state: &mut D,
        _proxy: &WpFractionalScaleManagerV1,
        _event: wp_fractional_scale_manager_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
    }
}

/// Callback trait for `wp_fractional_scale_v1::preferred_scale` events.
pub trait FractionalScaleHandler {
    fn preferred_scale(&mut self, surface_id: ObjectId, scale_120: u32);
}

/// Userdata binding a `wp_fractional_scale_v1` proxy to its owning `wl_surface` ID.
#[derive(Debug, Clone)]
pub struct FractionalScaleData(pub ObjectId);

impl<D> Dispatch2<WpFractionalScaleV1, D> for FractionalScaleData
where
    D: FractionalScaleHandler,
{
    fn event(
        &self,
        state: &mut D,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.preferred_scale(self.0.clone(), scale);
        }
    }
}

/// Wayland shell role wrapping either `zwlr_layer_surface_v1`, a stationary
/// full-output `zwlr_layer_surface_v1` + movable `wl_subsurface`, or fallback `xdg_toplevel`.
#[derive(Debug)]
pub enum OverlayRole {
    Layer(LayerSurface),
    LayerSubsurface {
        parent_layer: LayerSurface,
        parent_viewport: WpViewport,
        parent_size: (i32, i32),
        subsurface: WlSubsurface,
        card_surface: WlSurface,
    },
    XdgToplevel(Window),
}

/// Encapsulates the active floating card surface, scaling extensions, and blur binding.
pub struct OverlaySurface {
    blur: BlurBinding,
    fractional_scale: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    role: Option<OverlayRole>,
    pub namespace: String,
    pub output_name: Option<String>,
    pub configured: bool,
    last_blur_state: Option<(i32, i32, i32, BackgroundMode)>,
    last_input_state: Option<(bool, bool, i32, i32, i32, i32)>,
}

/// Parameters for creating an [`OverlaySurface`].
pub struct SurfaceCreateParams<'a> {
    pub logical_w: i32,
    pub logical_h: i32,
    pub corner_radius: i32,
    pub x: i32,
    pub y: i32,
    pub background: BackgroundMode,
    pub ghost: bool,
    pub output: Option<&'a WlOutput>,
    pub output_name: Option<String>,
}

impl OverlaySurface {
    /// Returns the layer namespace corresponding to `background`.
    pub fn namespace_for_background(background: BackgroundMode) -> &'static str {
        match background {
            BackgroundMode::Blur => "flowtime-blur",
            BackgroundMode::Transparent => "flowtime",
        }
    }

    /// Creates a stationary full-output `wlr-layer-shell` `Layer::Overlay` parent
    /// hosting a movable `wl_subsurface` for the floating glass card.
    #[allow(clippy::too_many_arguments)]
    pub fn create_layer_subsurface<D>(
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        subcompositor: &SubcompositorState,
        viewporter: &WpViewporter,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        blur_globals: &BlurGlobals,
        qh: &QueueHandle<D>,
        params: SurfaceCreateParams<'_>,
    ) -> Self
    where
        D: Dispatch<WlSurface, SurfaceData<()>>
            + Dispatch<ZwlrLayerSurfaceV1, LayerSurfaceData>
            + Dispatch<WlSubsurface, SubsurfaceData>
            + Dispatch<WpViewport, ViewportData>
            + Dispatch<WpFractionalScaleV1, FractionalScaleData>
            + Dispatch<ExtBackgroundEffectSurfaceV1, GlobalData>
            + Dispatch<OrgKdeKwinBlur, KdeBlurData>
            + BackgroundEffectHandler
            + 'static,
    {
        let parent_wl_surface = compositor.create_surface(qh);
        let parent_viewport = viewporter.get_viewport(&parent_wl_surface, qh, ViewportData);

        let namespace = Self::namespace_for_background(params.background).to_string();
        let parent_layer = layer_shell.create_layer_surface(
            qh,
            parent_wl_surface,
            Layer::Overlay,
            Some(namespace.clone()),
            params.output,
        );

        parent_layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        parent_layer.set_exclusive_zone(-1);
        parent_layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        parent_layer.set_size(0, 0);
        parent_layer.set_margin(0, 0, 0, 0);

        let (subsurface, card_surface) =
            subcompositor.create_subsurface(parent_layer.wl_surface().clone(), qh);
        subsurface.set_sync();
        subsurface.set_position(params.x, params.y);

        // Pointer input always lands on the stationary parent surface.
        if let Ok(empty_region) = Region::new(compositor) {
            card_surface.set_input_region(Some(empty_region.wl_region()));
        }

        let card_viewport = Some(viewporter.get_viewport(&card_surface, qh, ViewportData));
        let fractional_scale = fractional_scale_mgr.map(|fs| {
            let sid = card_surface.id();
            fs.get_fractional_scale(&card_surface, qh, FractionalScaleData(sid))
        });

        let mut surface = Self {
            blur: BlurBinding::default(),
            fractional_scale,
            viewport: card_viewport,
            role: Some(OverlayRole::LayerSubsurface {
                parent_layer,
                parent_viewport,
                parent_size: (0, 0),
                subsurface,
                card_surface,
            }),
            namespace,
            output_name: params.output_name,
            configured: false,
            last_blur_state: None,
            last_input_state: None,
        };

        surface.sync_input_region(
            compositor,
            params.ghost,
            false,
            params.x,
            params.y,
            params.logical_w,
            params.logical_h,
        );
        surface.sync_blur(
            compositor,
            blur_globals,
            qh,
            params.logical_w,
            params.logical_h,
            params.corner_radius,
            params.background,
        );
        surface.commit_all();
        surface
    }

    /// Creates a single-surface `wlr-layer-shell` `Layer::Overlay` surface
    /// (fallback when `wl_subcompositor` or `wp_viewporter` is unavailable).
    #[allow(clippy::too_many_arguments)]
    pub fn create_layer<D>(
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        blur_globals: &BlurGlobals,
        qh: &QueueHandle<D>,
        params: SurfaceCreateParams<'_>,
    ) -> Self
    where
        D: Dispatch<WlSurface, SurfaceData<()>>
            + Dispatch<ZwlrLayerSurfaceV1, LayerSurfaceData>
            + Dispatch<WpViewport, ViewportData>
            + Dispatch<WpFractionalScaleV1, FractionalScaleData>
            + Dispatch<ExtBackgroundEffectSurfaceV1, GlobalData>
            + Dispatch<OrgKdeKwinBlur, KdeBlurData>
            + BackgroundEffectHandler
            + 'static,
    {
        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ViewportData));
        let fractional_scale = fractional_scale_mgr.map(|fs| {
            let sid = wl_surface.id();
            fs.get_fractional_scale(&wl_surface, qh, FractionalScaleData(sid))
        });

        let namespace = Self::namespace_for_background(params.background).to_string();
        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Overlay,
            Some(namespace.clone()),
            params.output,
        );

        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(params.logical_w.max(1) as u32, params.logical_h.max(1) as u32);
        layer.set_margin(params.y, 0, 0, params.x);

        let mut surface = Self {
            blur: BlurBinding::default(),
            fractional_scale,
            viewport,
            role: Some(OverlayRole::Layer(layer)),
            namespace,
            output_name: params.output_name,
            configured: false,
            last_blur_state: None,
            last_input_state: None,
        };

        if params.ghost {
            surface.set_ghost(compositor, true);
        }
        surface.sync_blur(
            compositor,
            blur_globals,
            qh,
            params.logical_w,
            params.logical_h,
            params.corner_radius,
            params.background,
        );
        surface.wl_surface().commit();
        surface
    }

    /// Creates a frameless `xdg_toplevel` fallback surface (for compositors like GNOME Mutter).
    #[allow(clippy::too_many_arguments)]
    pub fn create_xdg_toplevel<D>(
        compositor: &CompositorState,
        xdg_shell: &XdgShell,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        blur_globals: &BlurGlobals,
        qh: &QueueHandle<D>,
        params: SurfaceCreateParams<'_>,
    ) -> Self
    where
        D: Dispatch<WlSurface, SurfaceData<()>>
            + Dispatch<XdgSurface, WindowData>
            + Dispatch<XdgToplevel, WindowData>
            + Dispatch<ZxdgToplevelDecorationV1, WindowData>
            + Dispatch<WpViewport, ViewportData>
            + Dispatch<WpFractionalScaleV1, FractionalScaleData>
            + Dispatch<ExtBackgroundEffectSurfaceV1, GlobalData>
            + Dispatch<OrgKdeKwinBlur, KdeBlurData>
            + WindowHandler
            + BackgroundEffectHandler
            + 'static,
    {
        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ViewportData));
        let fractional_scale = fractional_scale_mgr.map(|fs| {
            let sid = wl_surface.id();
            fs.get_fractional_scale(&wl_surface, qh, FractionalScaleData(sid))
        });

        let window = xdg_shell.create_window(wl_surface, WindowDecorations::RequestClient, qh);
        window.set_app_id("flowtime");
        window.set_title("Flowtime");
        let w = params.logical_w.max(1) as u32;
        let h = params.logical_h.max(1) as u32;
        window.set_min_size(Some((w, h)));
        window.set_max_size(Some((w, h)));

        let mut surface = Self {
            blur: BlurBinding::default(),
            fractional_scale,
            viewport,
            role: Some(OverlayRole::XdgToplevel(window)),
            namespace: Self::namespace_for_background(params.background).to_string(),
            output_name: params.output_name,
            configured: false,
            last_blur_state: None,
            last_input_state: None,
        };

        if params.ghost {
            surface.set_ghost(compositor, true);
        }
        surface.sync_blur(
            compositor,
            blur_globals,
            qh,
            params.logical_w,
            params.logical_h,
            params.corner_radius,
            params.background,
        );
        surface.wl_surface().commit();
        surface
    }

    /// Returns the shell/input [`WlSurface`] (the stationary parent in subsurface mode).
    pub fn wl_surface(&self) -> &WlSurface {
        match self.role.as_ref().expect("OverlayRole alive while OverlaySurface alive") {
            OverlayRole::Layer(layer) => layer.wl_surface(),
            OverlayRole::LayerSubsurface { parent_layer, .. } => parent_layer.wl_surface(),
            OverlayRole::XdgToplevel(window) => window.wl_surface(),
        }
    }

    /// Returns the card content [`WlSurface`] where card buffers, viewport,
    /// fractional scale, and blur attach.
    pub fn content_wl_surface(&self) -> &WlSurface {
        match self.role.as_ref().expect("OverlayRole alive while OverlaySurface alive") {
            OverlayRole::Layer(layer) => layer.wl_surface(),
            OverlayRole::LayerSubsurface { card_surface, .. } => card_surface,
            OverlayRole::XdgToplevel(window) => window.wl_surface(),
        }
    }

    /// Returns `true` when running as a stationary full-output layer + child subsurface.
    pub fn is_subsurface_mode(&self) -> bool {
        matches!(self.role, Some(OverlayRole::LayerSubsurface { .. }))
    }

    /// Returns the `LayerSurface` if running under `wlr-layer-shell`.
    pub fn layer_surface(&self) -> Option<&LayerSurface> {
        match self.role.as_ref()? {
            OverlayRole::Layer(layer) => Some(layer),
            OverlayRole::LayerSubsurface { parent_layer, .. } => Some(parent_layer),
            OverlayRole::XdgToplevel(_) => None,
        }
    }

    /// Returns the `Window` if running under the `xdg_toplevel` fallback.
    pub fn xdg_window(&self) -> Option<&Window> {
        match self.role.as_ref()? {
            OverlayRole::XdgToplevel(window) => Some(window),
            OverlayRole::Layer(_) | OverlayRole::LayerSubsurface { .. } => None,
        }
    }

    /// Returns `true` if `wp_viewport` is attached to the content surface.
    pub fn has_viewport(&self) -> bool {
        self.viewport.is_some()
    }

    /// Records the configured logical `(w, h)` of the stationary parent layer surface.
    pub fn set_parent_size(&mut self, w: i32, h: i32) {
        if let Some(OverlayRole::LayerSubsurface { parent_size, .. }) = &mut self.role {
            *parent_size = (w, h);
        }
    }

    /// Returns the configured logical `(w, h)` of the stationary parent layer surface, if any.
    pub fn parent_size(&self) -> Option<(i32, i32)> {
        match &self.role {
            Some(OverlayRole::LayerSubsurface { parent_size, .. })
                if parent_size.0 > 0 && parent_size.1 > 0 =>
            {
                Some(*parent_size)
            }
            _ => None,
        }
    }

    /// Updates the stationary parent `wp_viewport` destination to `(w, h)` in subsurface mode.
    pub fn sync_parent_viewport(&self, w: i32, h: i32) {
        if let Some(OverlayRole::LayerSubsurface {
            parent_layer,
            parent_viewport,
            ..
        }) = &self.role
        {
            parent_layer.wl_surface().set_buffer_scale(1);
            parent_viewport.set_destination(w.max(1), h.max(1));
        }
    }

    /// Updates the floating card's logical `(x, y)` position.
    pub fn set_card_position(&self, x: i32, y: i32) {
        match self.role.as_ref() {
            Some(OverlayRole::LayerSubsurface { subsurface, .. }) => {
                subsurface.set_position(x, y);
            }
            Some(OverlayRole::Layer(layer)) => {
                layer.set_margin(y, 0, 0, x);
            }
            Some(OverlayRole::XdgToplevel(_)) | None => {}
        }
    }

    /// Updates `wl_surface::set_input_region` for Ghost mode, active dragging, or normal hover/click.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_input_region(
        &mut self,
        compositor: &CompositorState,
        ghost: bool,
        dragging: bool,
        card_x: i32,
        card_y: i32,
        card_w: i32,
        card_h: i32,
    ) {
        let key = if self.is_subsurface_mode() {
            (ghost, dragging, card_x, card_y, card_w, card_h)
        } else {
            (ghost, false, 0, 0, 0, 0)
        };
        if self.last_input_state == Some(key) {
            return;
        }
        self.last_input_state = Some(key);

        let wl_surface = self.wl_surface();
        if ghost {
            if let Ok(empty_region) = Region::new(compositor) {
                wl_surface.set_input_region(Some(empty_region.wl_region()));
            }
            return;
        }

        match self.role.as_ref() {
            Some(OverlayRole::LayerSubsurface { .. }) => {
                if dragging {
                    wl_surface.set_input_region(None);
                } else if let Ok(region) = Region::new(compositor) {
                    region.add(card_x, card_y, card_w.max(1), card_h.max(1));
                    wl_surface.set_input_region(Some(region.wl_region()));
                }
            }
            Some(OverlayRole::Layer(_)) | Some(OverlayRole::XdgToplevel(_)) | None => {
                wl_surface.set_input_region(None);
            }
        }
    }

    /// Updates `wl_surface::set_input_region` for Ghost click-through mode.
    pub fn set_ghost(&mut self, compositor: &CompositorState, enabled: bool) {
        if self.is_subsurface_mode() {
            self.last_input_state = None;
            let wl_surface = self.wl_surface();
            if enabled {
                if let Ok(empty_region) = Region::new(compositor) {
                    wl_surface.set_input_region(Some(empty_region.wl_region()));
                }
            }
        } else {
            let wl_surface = self.wl_surface();
            if enabled {
                if let Ok(empty_region) = Region::new(compositor) {
                    wl_surface.set_input_region(Some(empty_region.wl_region()));
                }
            } else {
                wl_surface.set_input_region(None);
            }
        }
    }

    /// Commits the card content surface (if distinct) followed by the parent surface.
    pub fn commit_all(&self) {
        if let Some(OverlayRole::LayerSubsurface {
            parent_layer,
            card_surface,
            ..
        }) = &self.role
        {
            card_surface.commit();
            parent_layer.wl_surface().commit();
        } else {
            self.wl_surface().commit();
        }
    }

    /// Updates logical shell size constraints (no-op for full-output subsurface parent).
    pub fn set_logical_size(&self, logical_w: i32, logical_h: i32) {
        let w = logical_w.max(1) as u32;
        let h = logical_h.max(1) as u32;
        match self.role.as_ref() {
            Some(OverlayRole::Layer(layer)) => layer.set_size(w, h),
            Some(OverlayRole::XdgToplevel(window)) => {
                window.set_min_size(Some((w, h)));
                window.set_max_size(Some((w, h)));
            }
            Some(OverlayRole::LayerSubsurface { .. }) | None => {}
        }
    }

    /// Synchronizes `wp_viewport` destination size and `wl_surface` buffer scale
    /// on the card content surface.
    pub fn sync_viewport_and_scale(&self, logical_w: i32, logical_h: i32, integer_scale: i32) {
        let content = self.content_wl_surface();
        if let Some(vp) = &self.viewport {
            content.set_buffer_scale(1);
            vp.set_destination(logical_w.max(1), logical_h.max(1));
        } else {
            content.set_buffer_scale(integer_scale.max(1));
        }
    }

    /// Updates protocol-level blur regions on the card content surface if size,
    /// corner radius, or background mode changed.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_blur<D>(
        &mut self,
        compositor: &CompositorState,
        blur_globals: &BlurGlobals,
        qh: &QueueHandle<D>,
        logical_w: i32,
        logical_h: i32,
        corner_radius: i32,
        background: BackgroundMode,
    ) where
        D: Dispatch<ExtBackgroundEffectSurfaceV1, GlobalData>
            + Dispatch<OrgKdeKwinBlur, KdeBlurData>
            + BackgroundEffectHandler
            + 'static,
    {
        let key = (logical_w, logical_h, corner_radius, background);
        if self.last_blur_state == Some(key) {
            return;
        }
        let content_surface = self.content_wl_surface().clone();
        match background {
            BackgroundMode::Blur => {
                blur_globals.apply_blur(
                    compositor,
                    qh,
                    &content_surface,
                    &mut self.blur,
                    logical_w,
                    logical_h,
                    corner_radius,
                );
            }
            BackgroundMode::Transparent => {
                blur_globals.clear_blur(&content_surface, &mut self.blur);
            }
        }
        self.last_blur_state = Some(key);
    }
}

impl Drop for OverlaySurface {
    fn drop(&mut self) {
        // Destroy child & extension objects strictly before dropping parent shell role.
        self.blur.destroy();
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        if let Some(role) = self.role.take() {
            match role {
                OverlayRole::LayerSubsurface {
                    parent_layer,
                    parent_viewport,
                    subsurface,
                    card_surface,
                    ..
                } => {
                    subsurface.destroy();
                    card_surface.destroy();
                    parent_viewport.destroy();
                    drop(parent_layer);
                }
                OverlayRole::Layer(layer) => drop(layer),
                OverlayRole::XdgToplevel(window) => drop(window),
            }
        }
    }
}
