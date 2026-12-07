use smithay_client_toolkit::{
    background_effect::BackgroundEffectHandler,
    compositor::{CompositorState, Region, SurfaceData},
    dispatch2::Dispatch2,
    globals::GlobalData,
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface, LayerSurfaceData},
        xdg::{
            window::{Window, WindowData, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
};
use wayland_client::{
    backend::ObjectId,
    protocol::{
        wl_output::WlOutput,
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
use smithay_client_toolkit::reexports::protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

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

/// Wayland shell role wrapping either `zwlr_layer_surface_v1` or fallback `xdg_toplevel`.
#[derive(Debug)]
pub enum OverlayRole {
    Layer(LayerSurface),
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

    /// Creates a primary `wlr-layer-shell` `Layer::Overlay` surface.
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

    /// Returns the underlying [`WlSurface`].
    pub fn wl_surface(&self) -> &WlSurface {
        match self.role.as_ref().expect("OverlayRole alive while OverlaySurface alive") {
            OverlayRole::Layer(layer) => layer.wl_surface(),
            OverlayRole::XdgToplevel(window) => window.wl_surface(),
        }
    }

    /// Returns the `LayerSurface` if running under `wlr-layer-shell`.
    pub fn layer_surface(&self) -> Option<&LayerSurface> {
        match self.role.as_ref()? {
            OverlayRole::Layer(layer) => Some(layer),
            OverlayRole::XdgToplevel(_) => None,
        }
    }

    /// Returns the `Window` if running under the `xdg_toplevel` fallback.
    pub fn xdg_window(&self) -> Option<&Window> {
        match self.role.as_ref()? {
            OverlayRole::Layer(_) => None,
            OverlayRole::XdgToplevel(window) => Some(window),
        }
    }

    /// Returns `true` if `wp_viewport` is attached to this surface.
    pub fn has_viewport(&self) -> bool {
        self.viewport.is_some()
    }

    /// Updates `wl_surface::set_input_region` for Ghost click-through mode.
    pub fn set_ghost(&self, compositor: &CompositorState, enabled: bool) {
        let wl_surface = self.wl_surface();
        if enabled {
            if let Ok(empty_region) = Region::new(compositor) {
                wl_surface.set_input_region(Some(empty_region.wl_region()));
            }
        } else {
            wl_surface.set_input_region(None);
        }
    }

    /// Updates `layer_surface::set_margin` (no-op for `xdg_toplevel`).
    pub fn set_margin(&self, x: i32, y: i32) {
        if let Some(layer) = self.layer_surface() {
            layer.set_margin(y, 0, 0, x);
        }
    }

    /// Updates logical shell size constraints.
    pub fn set_logical_size(&self, logical_w: i32, logical_h: i32) {
        let w = logical_w.max(1) as u32;
        let h = logical_h.max(1) as u32;
        match self.role.as_ref() {
            Some(OverlayRole::Layer(layer)) => layer.set_size(w, h),
            Some(OverlayRole::XdgToplevel(window)) => {
                window.set_min_size(Some((w, h)));
                window.set_max_size(Some((w, h)));
            }
            None => {}
        }
    }

    /// Synchronizes `wp_viewport` destination size and `wl_surface` buffer scale.
    pub fn sync_viewport_and_scale(&self, logical_w: i32, logical_h: i32, integer_scale: i32) {
        let wl_surface = self.wl_surface();
        if let Some(vp) = &self.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(logical_w.max(1), logical_h.max(1));
        } else {
            wl_surface.set_buffer_scale(integer_scale.max(1));
        }
    }

    /// Updates protocol-level blur regions if size, corner radius, or background mode changed.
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
        let wl_surface = match self.role.as_ref() {
            Some(OverlayRole::Layer(layer)) => layer.wl_surface(),
            Some(OverlayRole::XdgToplevel(window)) => window.wl_surface(),
            None => return,
        };
        match background {
            BackgroundMode::Blur => {
                blur_globals.apply_blur(
                    compositor,
                    qh,
                    wl_surface,
                    &mut self.blur,
                    logical_w,
                    logical_h,
                    corner_radius,
                );
            }
            BackgroundMode::Transparent => {
                blur_globals.clear_blur(wl_surface, &mut self.blur);
            }
        }
        self.last_blur_state = Some(key);
    }
}

impl Drop for OverlaySurface {
    fn drop(&mut self) {
        // Destroy extension objects before dropping the shell role / wl_surface.
        self.blur.destroy();
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.role.take();
    }
}
