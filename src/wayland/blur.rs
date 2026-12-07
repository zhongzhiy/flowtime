use std::fmt;

use smithay_client_toolkit::{
    background_effect::{BackgroundEffectHandler, BackgroundEffectState},
    compositor::{CompositorState, Region},
    dispatch2::Dispatch2,
};
use wayland_client::{
    globals::GlobalList,
    protocol::wl_surface::WlSurface,
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols_plasma::blur::client::{
    org_kde_kwin_blur::{self, OrgKdeKwinBlur},
    org_kde_kwin_blur_manager::{self, OrgKdeKwinBlurManager},
};

/// Userdata marker for KDE KWin blur protocol proxies.
#[derive(Debug, Clone, Copy, Default)]
pub struct KdeBlurData;

impl<D> Dispatch2<OrgKdeKwinBlurManager, D> for KdeBlurData {
    fn event(
        &self,
        _state: &mut D,
        _proxy: &OrgKdeKwinBlurManager,
        _event: org_kde_kwin_blur_manager::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
    }
}

impl<D> Dispatch2<OrgKdeKwinBlur, D> for KdeBlurData {
    fn event(
        &self,
        _state: &mut D,
        _proxy: &OrgKdeKwinBlur,
        _event: org_kde_kwin_blur::Event,
        _conn: &Connection,
        _qh: &QueueHandle<D>,
    ) {
    }
}

/// Compositor blur mechanism detected on the active Wayland connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlurCapability {
    ExtBackgroundEffect,
    KdeKwinBlur,
    NamespaceRuleOnly,
}

impl BlurCapability {
    /// Human-readable description of how blur is applied for diagnostics.
    pub fn description(self) -> &'static str {
        match self {
            Self::ExtBackgroundEffect => {
                "ext_background_effect_manager_v1 (standard Wayland blur region)"
            }
            Self::KdeKwinBlur => "org_kde_kwin_blur_manager (KDE Plasma blur region)",
            Self::NamespaceRuleOnly => {
                "layer namespace rule only (flowtime-blur / flowtime)"
            }
        }
    }
}

impl fmt::Display for BlurCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.description())
    }
}

/// Optional Wayland blur protocol globals bound from the compositor registry.
#[derive(Debug)]
pub struct BlurGlobals {
    ext_state: BackgroundEffectState,
    kde_manager: Option<OrgKdeKwinBlurManager>,
}

impl BlurGlobals {
    /// Binds `ext_background_effect_manager_v1` and `org_kde_kwin_blur_manager` when advertised.
    pub fn bind<D>(globals: &GlobalList, qh: &QueueHandle<D>) -> Self
    where
        D: Dispatch<
                ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
                smithay_client_toolkit::globals::GlobalData,
            > + Dispatch<OrgKdeKwinBlurManager, KdeBlurData>
            + 'static,
    {
        let ext_state = BackgroundEffectState::new(globals, qh);
        let kde_manager = globals.bind(qh, 1..=1, KdeBlurData).ok();
        Self {
            ext_state,
            kde_manager,
        }
    }

    /// Exposes the inner SCTK [`BackgroundEffectState`] for [`BackgroundEffectHandler`].
    pub fn background_effect_state(&mut self) -> &mut BackgroundEffectState {
        &mut self.ext_state
    }

    /// Returns `true` if `ext_background_effect_manager_v1` was advertised and bound.
    pub fn has_ext_background_effect(&self) -> bool {
        self.ext_state.ext_background_effect_manager_v1().is_ok()
    }

    /// Returns `true` if `ext_background_effect_manager_v1` advertises the blur capability.
    pub fn ext_supports_blur(&self) -> bool {
        self.has_ext_background_effect()
            && self
                .ext_state
                .capabilities()
                .is_none_or(|caps| caps.contains(ext_background_effect_manager_v1::Capability::Blur))
    }

    /// Returns `true` if `org_kde_kwin_blur_manager` was advertised and bound.
    pub fn has_kde_kwin_blur(&self) -> bool {
        self.kde_manager.is_some()
    }

    /// Returns the highest-priority blur backend available on this compositor.
    pub fn capability(&self) -> BlurCapability {
        if self.ext_supports_blur() {
            BlurCapability::ExtBackgroundEffect
        } else if self.kde_manager.is_some() {
            BlurCapability::KdeKwinBlur
        } else {
            BlurCapability::NamespaceRuleOnly
        }
    }

    /// Applies a rounded-rectangle blur `wl_region` to `surface` using the active protocol.
    ///
    /// Note that `ext_background_effect_surface_v1::set_blur_region` is double-buffered
    /// and takes effect on the next `wl_surface::commit`.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_blur<D>(
        &self,
        compositor: &CompositorState,
        qh: &QueueHandle<D>,
        surface: &WlSurface,
        binding: &mut BlurBinding,
        width: i32,
        height: i32,
        radius: i32,
    ) where
        D: Dispatch<ExtBackgroundEffectSurfaceV1, smithay_client_toolkit::globals::GlobalData>
            + Dispatch<OrgKdeKwinBlur, KdeBlurData>
            + BackgroundEffectHandler
            + 'static,
    {
        match self.capability() {
            BlurCapability::ExtBackgroundEffect => {
                if let Some(kde) = binding.kde_blur.take() {
                    kde.release();
                }
                let Ok(region) = build_rounded_region(compositor, width, height, radius) else {
                    return;
                };
                if binding.ext_surface.is_none() {
                    match self.ext_state.get_background_effect(surface, qh) {
                        Ok(ext) => binding.ext_surface = Some(ext),
                        Err(err) => {
                            tracing::debug!("unable to acquire ext_background_effect_surface_v1: {err}");
                            return;
                        }
                    }
                }
                if let Some(ext) = &binding.ext_surface {
                    ext.set_blur_region(Some(region.wl_region()));
                }
            }
            BlurCapability::KdeKwinBlur => {
                if let Some(ext) = binding.ext_surface.take() {
                    ext.destroy();
                }
                let Some(mgr) = &self.kde_manager else {
                    return;
                };
                let Ok(region) = build_rounded_region(compositor, width, height, radius) else {
                    return;
                };
                let kde = binding
                    .kde_blur
                    .get_or_insert_with(|| mgr.create(surface, qh, KdeBlurData));
                kde.set_region(Some(region.wl_region()));
                kde.commit();
            }
            BlurCapability::NamespaceRuleOnly => {}
        }
    }

    /// Removes any protocol-driven blur region from `surface`.
    pub fn clear_blur(&self, surface: &WlSurface, binding: &mut BlurBinding) {
        if let Some(ext) = &binding.ext_surface {
            ext.set_blur_region(None);
        }
        if let Some(kde) = binding.kde_blur.take() {
            kde.release();
        }
        if let Some(mgr) = &self.kde_manager {
            mgr.unset(surface);
        }
    }
}

/// Per-surface blur protocol object handle(s), destroyed cleanly before the `WlSurface`.
#[derive(Debug, Default)]
pub struct BlurBinding {
    ext_surface: Option<ExtBackgroundEffectSurfaceV1>,
    kde_blur: Option<OrgKdeKwinBlur>,
}

impl BlurBinding {
    /// Destroys any active blur protocol objects prior to destroying the owning surface.
    pub fn destroy(&mut self) {
        if let Some(ext) = self.ext_surface.take() {
            ext.destroy();
        }
        if let Some(kde) = self.kde_blur.take() {
            kde.release();
        }
    }
}

impl Drop for BlurBinding {
    fn drop(&mut self) {
        self.destroy();
    }
}

fn build_rounded_region(
    compositor: &CompositorState,
    width: i32,
    height: i32,
    radius: i32,
) -> Result<Region, smithay_client_toolkit::error::GlobalError> {
    let region = Region::new(compositor)?;
    for (x, y, w, h) in rounded_rect_region_rects(width, height, radius) {
        region.add(x, y, w, h);
    }
    Ok(region)
}

/// Approximates a rounded rectangle of `width x height` and corner `radius`
/// using coalesced horizontal scanline `(x, y, w, h)` strips.
///
/// Using horizontal strips keeps compositor blur strictly inside the rounded
/// card silhouette so corners do not bleed dark/squared halos.
pub fn rounded_rect_region_rects(width: i32, height: i32, radius: i32) -> Vec<(i32, i32, i32, i32)> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }

    let r = radius.max(0).min(width / 2).min(height / 2);
    if r == 0 {
        return vec![(0, 0, width, height)];
    }

    let r_f = f64::from(r);
    let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut current: Option<(i32, i32, i32, i32)> = None;

    for y in 0..height {
        let dist_from_edge = y.min(height - 1 - y);
        let inset = if dist_from_edge < r {
            let dy = r_f - (f64::from(dist_from_edge) + 0.5);
            let dx = (r_f * r_f - dy * dy).max(0.0).sqrt();
            (r_f - dx).ceil() as i32
        } else {
            0
        };

        let x = inset.clamp(0, width / 2);
        let w = width - 2 * x;
        if w <= 0 {
            if let Some(prev) = current.take() {
                rects.push(prev);
            }
            continue;
        }

        match current {
            Some((cx, cy, cw, ch)) if cx == x && cw == w && cy + ch == y => {
                current = Some((cx, cy, cw, ch + 1));
            }
            Some(prev) => {
                rects.push(prev);
                current = Some((x, y, w, 1));
            }
            None => {
                current = Some((x, y, w, 1));
            }
        }
    }

    if let Some(last) = current {
        rects.push(last);
    }

    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_zero_radius_cases() {
        assert!(rounded_rect_region_rects(0, 78, 18).is_empty());
        assert!(rounded_rect_region_rects(240, 0, 18).is_empty());
        assert_eq!(rounded_rect_region_rects(240, 78, 0), vec![(0, 0, 240, 78)]);
        assert_eq!(
            rounded_rect_region_rects(240, 78, -5),
            vec![(0, 0, 240, 78)]
        );
    }

    #[test]
    fn rounded_rect_strips_are_symmetric_bounded_and_coalesced() {
        let width = 240;
        let height = 78;
        let radius = 18;
        let rects = rounded_rect_region_rects(width, height, radius);

        assert!(!rects.is_empty());

        // Bounds and horizontal symmetry check
        for &(x, y, w, h) in &rects {
            assert!(x >= 0 && y >= 0, "negative coords: ({x}, {y})");
            assert!(w > 0 && h > 0, "non-positive size: ({w}, {h})");
            assert!(x + w <= width, "x+w out of bounds: {x}+{w} > {width}");
            assert!(y + h <= height, "y+h out of bounds: {y}+{h} > {height}");
            assert_eq!(2 * x + w, width, "strip not horizontally centered");
        }

        // Top/bottom vertical symmetry check
        for &(x, y, w, h) in &rects {
            let mirror_y = height - y - h;
            assert!(
                rects.contains(&(x, mirror_y, w, h)),
                "missing vertical mirror for ({x}, {y}, {w}, {h}) -> ({x}, {mirror_y}, {w}, {h})"
            );
        }

        // Corner inset on top row
        let first = rects.first().unwrap();
        assert_eq!(first.1, 0);
        assert!(first.0 > 0, "top corner strip must be inset");
        assert!(first.2 < width, "top corner strip must be narrower than full width");

        // Full-width center strip coalesced into one rect spanning [radius, height - radius)
        assert!(
            rects.contains(&(0, radius, width, height - 2 * radius)),
            "expected full coalesced center strip in {rects:?}"
        );

        // Coalesced check: adjacent strips cannot have identical (x, w)
        for pair in rects.windows(2) {
            let a = pair[0];
            let b = pair[1];
            assert!(
                !(a.0 == b.0 && a.2 == b.2 && a.1 + a.3 == b.1),
                "uncoalesced adjacent strips: {a:?} and {b:?}"
            );
        }
    }
}
