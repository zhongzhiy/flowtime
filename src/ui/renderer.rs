use crate::cli::{BackgroundMode, FontPreset, TextEffect, ThemeName};
use crate::timer::{TimerPhase, TimerRunState, TimerSnapshot};
use crate::ui::theme::{palette_for, sample_gradient, Rgba, ThemePalette};
use crate::ui::{ease_out_cubic, CardButton, CardMetrics, CardViewState};
use cosmic_text::{
    Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FeatureTag, FontFeatures, FontSystem,
    Metrics, Shaping, SwashCache, SwashContent, Weight, Wrap,
};
use tiny_skia::{FillRule, Mask, Paint, Path, PathBuilder, Pixmap, Rect, Shader, Transform};

const FONT_WALLPOET: &[u8] = include_bytes!("../../assets/fonts/Wallpoet-Regular.ttf");
const FONT_SILKSCREEN: &[u8] = include_bytes!("../../assets/fonts/Silkscreen-Regular.ttf");
const FONT_JACQUARD: &[u8] = include_bytes!("../../assets/fonts/Jacquard12-Regular.ttf");
const FONT_CHAKRA: &[u8] = include_bytes!("../../assets/fonts/ChakraPetch-SemiBold.ttf");
const FONT_SERIF: &[u8] = include_bytes!("../../assets/fonts/InstrumentSerif-Regular.ttf");

const PREFERRED_SYSTEM_FONTS: &[&str] = &[
    "Outfit",
    "SF Pro Display",
    "Inter",
    "JetBrainsMono Nerd Font",
    "JetBrains Mono",
    "Maple Mono NF CN",
    "Adwaita Sans",
    "Noto Sans",
];

/// Offscreen rendered frame in Wayland little-endian premultiplied `ARGB8888`.
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub argb8888_premultiplied: Vec<u8>,
}

/// Converts a premultiplied RGBA `tiny_skia::Pixmap` buffer to little-endian
/// premultiplied `ARGB8888` (`[B, G, R, A]` bytes per pixel) for `wl_shm`.
pub fn rgba_pixmap_to_argb8888(pixmap: &Pixmap) -> Vec<u8> {
    let rgba = pixmap.data();
    let mut out = Vec::with_capacity(rgba.len());
    for &[r, g, b, a] in rgba.as_chunks::<4>().0 {
        out.push(b);
        out.push(g);
        out.push(r);
        out.push(a);
    }
    out
}

fn solid_paint(color: Rgba) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(color.to_skia()),
        anti_alias: true,
        ..Paint::default()
    }
}

/// Borderless HiDPI Catime-style typography renderer backed by `tiny-skia` and `cosmic-text`.
pub struct GlassRenderer {
    font_system: FontSystem,
    swash_cache: SwashCache,
    default_system_font: Option<String>,
}

impl Default for GlassRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassRenderer {
    /// Initializes bundled display fonts, system font fallback discovery, and glyph caches.
    pub fn new() -> Self {
        let mut font_system = FontSystem::new();
        {
            let db = font_system.db_mut();
            db.load_font_data(FONT_WALLPOET.to_vec());
            db.load_font_data(FONT_SILKSCREEN.to_vec());
            db.load_font_data(FONT_JACQUARD.to_vec());
            db.load_font_data(FONT_CHAKRA.to_vec());
            db.load_font_data(FONT_SERIF.to_vec());
        }
        let default_system_font = detect_preferred_system_font(&font_system);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            default_system_font,
        }
    }

    /// Returns the auto-detected system display font family name, if any.
    pub fn detected_font(&self) -> Option<&str> {
        self.default_system_font.as_deref()
    }

    /// Renders the borderless floating timer at physical resolution `logical * hi_dpi_scale`.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        snapshot: &TimerSnapshot,
        view: &CardViewState,
        metrics: &CardMetrics,
        theme: ThemeName,
        bg_mode: BackgroundMode,
        effect: TextEffect,
        font_preset: FontPreset,
        font_family: &str,
        base_opacity: f32,
        ghost_opacity: f32,
        hi_dpi_scale: f32,
    ) -> RenderedFrame {
        let hi_scale = hi_dpi_scale.max(0.5);
        let width = (metrics.logical_width * hi_scale).round().max(1.0) as u32;
        let height = (metrics.logical_height * hi_scale).round().max(1.0) as u32;

        let Some(mut pixmap) = Pixmap::new(width, height) else {
            return RenderedFrame {
                width: 1,
                height: 1,
                argb8888_premultiplied: vec![0, 0, 0, 0],
            };
        };

        let w = metrics.logical_width;
        let h = metrics.logical_height;
        let scale_x = width as f32 / w;
        let scale_y = height as f32 / h;
        let xform = Transform::from_scale(scale_x, scale_y);

        let Some(card_path) = rounded_rect_path(0.0, 0.0, w, h, metrics.corner_radius) else {
            return RenderedFrame {
                width,
                height,
                argb8888_premultiplied: rgba_pixmap_to_argb8888(&pixmap),
            };
        };

        let Some(mut card_mask) = Mask::new(width, height) else {
            return RenderedFrame {
                width,
                height,
                argb8888_premultiplied: rgba_pixmap_to_argb8888(&pixmap),
            };
        };
        card_mask.fill_path(&card_path, FillRule::Winding, true, xform);

        let palette = palette_for(theme);
        let ghost_t = ease_out_cubic(view.ghost_progress);
        let hover_t = ease_out_cubic(view.hover_progress);
        let base_op = base_opacity.clamp(0.15, 0.95);
        let ghost_op = ghost_opacity.clamp(0.05, 0.95);
        let blended_opacity = lerp(base_op, ghost_op, ghost_t);
        let content_alpha = lerp(1.0, 0.70, ghost_t);

        let fill_opacity = match bg_mode {
            BackgroundMode::Blur => (blended_opacity * 0.45).clamp(0.10, 0.65),
            BackgroundMode::Transparent => {
                // Strictly transparent at rest (pure floating typography); quiet matte pill only on hover.
                (0.44 * hover_t * content_alpha).clamp(0.0, 0.48)
            }
        };

        if fill_opacity > 0.002 {
            let paint = solid_paint(palette.bg_surface.scale_alpha(fill_opacity));
            pixmap.fill_path(&card_path, &paint, FillRule::Winding, xform, Some(&card_mask));
        }

        let chosen_system_family =
            resolve_system_font_family(font_family, self.default_system_font.as_deref());

        self.draw_hero_time_display(
            &mut pixmap,
            &card_mask,
            metrics,
            snapshot,
            view,
            &palette,
            effect,
            font_preset,
            chosen_system_family.as_deref(),
            scale_x,
            content_alpha,
        );

        let tag_alpha = (1.0 - hover_t) * content_alpha;
        if tag_alpha > 0.02 {
            if let Some(tag_text) = snapshot
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                self.draw_optional_tag(
                    &mut pixmap,
                    &card_mask,
                    metrics,
                    tag_text,
                    &palette,
                    scale_x,
                    tag_alpha,
                );
            }
        }

        if view.hover_progress > 0.01 {
            let hover_alpha = hover_t * content_alpha;
            draw_hover_buttons(
                &mut pixmap,
                &card_mask,
                xform,
                metrics,
                snapshot,
                view,
                &palette,
                hover_alpha,
            );
        }

        RenderedFrame {
            width,
            height,
            argb8888_premultiplied: rgba_pixmap_to_argb8888(&pixmap),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_hero_time_display(
        &mut self,
        pixmap: &mut Pixmap,
        card_mask: &Mask,
        metrics: &CardMetrics,
        snapshot: &TimerSnapshot,
        view: &CardViewState,
        palette: &ThemePalette,
        effect: TextEffect,
        font_preset: FontPreset,
        system_family: Option<&str>,
        hi_scale: f32,
        content_alpha: f32,
    ) {
        let s = metrics.scale;
        let is_long = snapshot.display_time.len() > 5;
        let (family_opt, weight, short_pt, long_pt) = font_spec(font_preset, system_family);
        let base_pt = if is_long { long_pt } else { short_pt };
        let font_size = base_pt * s * hi_scale;
        let line_height = (base_pt + 8.0) * s * hi_scale;

        let mut features = FontFeatures::new();
        features.enable(FeatureTag::new(b"tnum"));

        let family = family_opt.map_or(Family::SansSerif, Family::Name);
        let attrs = Attrs::new()
            .family(family)
            .weight(weight)
            .font_features(features);

        let pw = pixmap.width() as usize;
        let ph = pixmap.height() as usize;
        let max_w = (metrics.logical_width - 12.0 * s).max(40.0 * s) * hi_scale;

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(Some(max_w), Some(line_height * 1.4));
        buffer.set_text(&snapshot.display_time, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let text_w = measure_buffer_width(&buffer);
        let scratch_x = ((pw as f32 - text_w) * 0.5).max(4.0 * s * hi_scale);
        let scratch_y = 6.0 * s * hi_scale;

        let raw_mask = rasterize_buffer_alpha_mask(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pw,
            ph,
            scratch_x,
            scratch_y,
        );

        let center_y = 38.0 * s * hi_scale;
        let (mask, ink_x0, ink_x1) = recenter_mask_optically(&raw_mask, pw, ph, center_y);

        let state_dim = if view.pulsing || snapshot.state == TimerRunState::WaitingNext {
            let breath = 0.5 + 0.5 * (view.pulse_phase * std::f32::consts::TAU).cos();
            0.55 + 0.45 * breath
        } else {
            match snapshot.state {
                TimerRunState::Idle => 0.80,
                TimerRunState::Paused => 0.55,
                TimerRunState::Running | TimerRunState::WaitingNext => 1.0,
            }
        };
        let eff_alpha = content_alpha * state_dim;
        let stops = if snapshot.phase == TimerPhase::Break {
            palette.break_stops
        } else {
            palette.focus_stops
        };

        match effect {
            TextEffect::Clean => {
                let shadow_r = (1.6 * hi_scale * s).round().max(1.0) as usize;
                let shadow_mask = blur_alpha_mask(&mask, pw, ph, shadow_r);
                let shadow_dy = (1.4 * hi_scale * s).round() as i32;
                composite_alpha_mask(
                    pixmap,
                    card_mask,
                    &shadow_mask,
                    0,
                    shadow_dy,
                    palette.shadow_text.scale_alpha(0.62 * eff_alpha),
                );
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    eff_alpha,
                    false,
                    0.0,
                );
            }
            TextEffect::Glass => {
                let shadow_r = (1.8 * hi_scale * s).round().max(1.0) as usize;
                let shadow_mask = blur_alpha_mask(&mask, pw, ph, shadow_r);
                let shadow_dy = (1.5 * hi_scale * s).round() as i32;
                composite_alpha_mask(
                    pixmap,
                    card_mask,
                    &shadow_mask,
                    0,
                    shadow_dy,
                    palette.shadow_text.scale_alpha(0.65 * eff_alpha),
                );
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    eff_alpha,
                    true,
                    0.0,
                );
                let spec_col = Rgba::rgb(255, 255, 255).scale_alpha(0.36 * eff_alpha);
                composite_top_bevel(pixmap, card_mask, &mask, pw, ph, spec_col);
            }
            TextEffect::Glow => {
                let shadow_r = (1.8 * hi_scale * s).round().max(1.0) as usize;
                let shadow_mask = blur_alpha_mask(&mask, pw, ph, shadow_r);
                let shadow_dy = (1.4 * hi_scale * s).round() as i32;
                composite_alpha_mask(
                    pixmap,
                    card_mask,
                    &shadow_mask,
                    0,
                    shadow_dy,
                    palette.shadow_text.scale_alpha(0.65 * eff_alpha),
                );

                let glow_r = (5.0 * hi_scale * s).round().max(1.0) as usize;
                let glow_mask = blur_alpha_mask(&mask, pw, ph, glow_r);
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &glow_mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    0.45 * eff_alpha,
                    false,
                    0.0,
                );
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    eff_alpha,
                    false,
                    0.0,
                );
            }
            TextEffect::Neon => {
                let wide_r = (8.5 * hi_scale * s).round().max(2.0) as usize;
                let wide_mask = blur_alpha_mask(&mask, pw, ph, wide_r);
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &wide_mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    0.36 * eff_alpha,
                    false,
                    0.0,
                );

                let tight_r = (2.8 * hi_scale * s).round().max(1.0) as usize;
                let tight_mask = blur_alpha_mask(&mask, pw, ph, tight_r);
                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &tight_mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    0.80 * eff_alpha,
                    false,
                    0.0,
                );

                composite_horizontal_gradient_mask(
                    pixmap,
                    card_mask,
                    &mask,
                    pw,
                    ph,
                    ink_x0,
                    ink_x1,
                    stops,
                    eff_alpha,
                    false,
                    0.70,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_optional_tag(
        &mut self,
        pixmap: &mut Pixmap,
        card_mask: &Mask,
        metrics: &CardMetrics,
        tag_text: &str,
        palette: &ThemePalette,
        hi_scale: f32,
        tag_alpha: f32,
    ) {
        let s = metrics.scale;
        let font_size = 11.0 * s * hi_scale;
        let line_height = 15.0 * s * hi_scale;

        let attrs = Attrs::new().family(Family::SansSerif).weight(Weight::MEDIUM);
        let max_text_w = (metrics.logical_width - 36.0 * s).max(40.0 * s) * hi_scale;

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_wrap(Wrap::None);
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        buffer.set_size(Some(max_text_w), Some(line_height * 1.25));
        buffer.set_text(tag_text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let text_w = measure_buffer_width(&buffer).min(max_text_w);
        let text_x = ((pixmap.width() as f32 - text_w) * 0.5).max(12.0 * s * hi_scale);
        let text_y = 68.0 * s * hi_scale;

        let shadow_color = palette.shadow_text.scale_alpha(0.75 * tag_alpha);
        draw_buffer_into_pixmap(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pixmap,
            card_mask,
            text_x,
            text_y + 1.0 * s * hi_scale,
            shadow_color,
        );

        let text_color = palette.text_tag.scale_alpha(tag_alpha);
        draw_buffer_into_pixmap(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pixmap,
            card_mask,
            text_x,
            text_y,
            text_color,
        );
    }
}

fn font_spec(
    preset: FontPreset,
    system_family: Option<&str>,
) -> (Option<&str>, Weight, f32, f32) {
    match preset {
        FontPreset::Wallpoet => (Some("Wallpoet"), Weight::NORMAL, 52.0, 36.0),
        FontPreset::Silkscreen => (Some("Silkscreen"), Weight::NORMAL, 38.0, 26.0),
        FontPreset::Jacquard => (Some("Jacquard 12"), Weight::NORMAL, 58.0, 42.0),
        FontPreset::Chakra => (Some("Chakra Petch"), Weight::SEMIBOLD, 48.0, 34.0),
        FontPreset::Serif => (Some("Instrument Serif"), Weight::NORMAL, 58.0, 42.0),
        FontPreset::System => (system_family, Weight::SEMIBOLD, 46.0, 33.0),
    }
}

fn detect_preferred_system_font(font_system: &FontSystem) -> Option<String> {
    let mut installed: Vec<String> = Vec::new();
    for face in font_system.db().faces() {
        for (name, _) in &face.families {
            installed.push(name.clone());
        }
    }
    for &preferred in PREFERRED_SYSTEM_FONTS {
        if let Some(found) = installed
            .iter()
            .find(|fam| fam.eq_ignore_ascii_case(preferred))
        {
            return Some(found.clone());
        }
    }
    None
}

fn resolve_system_font_family(override_family: &str, detected: Option<&str>) -> Option<String> {
    let trimmed = override_family.trim();
    if !trimmed.is_empty() {
        Some(trimmed.to_string())
    } else {
        detected.map(ToString::to_string)
    }
}

fn measure_buffer_width(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .map(|run| run.line_w)
        .fold(0.0_f32, f32::max)
}

fn mask_ink_bounds(mask: &[u8], width: usize, height: usize) -> Option<(usize, usize, usize, usize)> {
    let mut min_x = width;
    let mut max_x = 0usize;
    let mut min_y = height;
    let mut max_y = 0usize;
    let mut any = false;

    for y in 0..height {
        let row = &mask[y * width..(y + 1) * width];
        for (x, &cov) in row.iter().enumerate() {
            if cov > 0 {
                any = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }

    any.then_some((min_x, max_x, min_y, max_y))
}

/// Centers rasterized ink bounds horizontally inside `0..width` and vertically
/// around `target_center_y`, returning the shifted mask and `(ink_x0, ink_x1)`.
fn recenter_mask_optically(
    raw: &[u8],
    width: usize,
    height: usize,
    target_center_y: f32,
) -> (Vec<u8>, usize, usize) {
    let Some((min_x, max_x, min_y, max_y)) = mask_ink_bounds(raw, width, height) else {
        return (raw.to_vec(), 0, width.saturating_sub(1));
    };

    let ink_cx = (min_x + max_x) as f32 * 0.5;
    let ink_cy = (min_y + max_y) as f32 * 0.5;
    let dx = ((width as f32 * 0.5) - ink_cx).round() as isize;
    let dy = (target_center_y - ink_cy).round() as isize;

    let mut out = vec![0u8; width * height];
    let mut new_x0 = width;
    let mut new_x1 = 0usize;

    for sy in min_y..=max_y {
        let dst_y = sy as isize + dy;
        if dst_y < 0 || dst_y >= height as isize {
            continue;
        }
        let src_row = sy * width;
        let dst_row = dst_y as usize * width;
        for sx in min_x..=max_x {
            let cov = raw[src_row + sx];
            if cov == 0 {
                continue;
            }
            let dst_x = sx as isize + dx;
            if dst_x < 0 || dst_x >= width as isize {
                continue;
            }
            let ux = dst_x as usize;
            out[dst_row + ux] = cov;
            new_x0 = new_x0.min(ux);
            new_x1 = new_x1.max(ux);
        }
    }

    if new_x0 > new_x1 {
        (raw.to_vec(), min_x, max_x)
    } else {
        (out, new_x0, new_x1)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hover_buttons(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    metrics: &CardMetrics,
    snapshot: &TimerSnapshot,
    view: &CardViewState,
    palette: &ThemePalette,
    hover_alpha: f32,
) {
    for (button, rect) in metrics.button_rects {
        let (cx, cy) = rect.center();
        let radius = rect.width * 0.5;
        let is_hovered = view.hovered_button == Some(button);

        let bg_color = if is_hovered {
            palette.button_hover_bg
        } else {
            palette.button_bg
        }
        .scale_alpha(hover_alpha);

        if let Some(pill_path) = PathBuilder::from_circle(cx, cy, radius) {
            let pill_paint = solid_paint(bg_color);
            pixmap.fill_path(
                &pill_path,
                &pill_paint,
                FillRule::Winding,
                xform,
                Some(card_mask),
            );
        }

        let icon_dim = match button {
            CardButton::Primary => 1.0,
            CardButton::Stop => {
                if snapshot.state == TimerRunState::Idle {
                    0.45
                } else {
                    1.0
                }
            }
            CardButton::Next => {
                if snapshot.mode_name.eq_ignore_ascii_case("stopwatch")
                    || snapshot.state == TimerRunState::Idle
                {
                    0.45
                } else {
                    1.0
                }
            }
        };

        let icon_color = palette.icon_color.scale_alpha(hover_alpha * icon_dim);
        let icon_paint = solid_paint(icon_color);

        let r = rect.width * 0.25;
        match button {
            CardButton::Primary => match snapshot.state {
                TimerRunState::Running => draw_pause_icon(pixmap, card_mask, xform, &icon_paint, cx, cy, r),
                TimerRunState::WaitingNext => {
                    draw_next_icon(pixmap, card_mask, xform, &icon_paint, cx, cy, r)
                }
                TimerRunState::Idle | TimerRunState::Paused => {
                    draw_play_icon(pixmap, card_mask, xform, &icon_paint, cx, cy, r)
                }
            },
            CardButton::Stop => draw_stop_icon(pixmap, card_mask, xform, &icon_paint, cx, cy, r),
            CardButton::Next => draw_next_icon(pixmap, card_mask, xform, &icon_paint, cx, cy, r),
        }
    }
}

fn draw_play_icon(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    paint: &Paint,
    cx: f32,
    cy: f32,
    r: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.55, cy - r * 0.85);
    pb.line_to(cx + r * 0.90, cy);
    pb.line_to(cx - r * 0.55, cy + r * 0.85);
    pb.close();
    if let Some(path) = pb.finish() {
        pixmap.fill_path(&path, paint, FillRule::Winding, xform, Some(card_mask));
    }
}

fn draw_pause_icon(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    paint: &Paint,
    cx: f32,
    cy: f32,
    r: f32,
) {
    let bar_w = r * 0.48;
    let bar_h = r * 1.55;
    let gap = r * 0.36;
    let left_x = cx - gap * 0.5 - bar_w;
    let right_x = cx + gap * 0.5;
    let top_y = cy - bar_h * 0.5;
    let bar_r = bar_w * 0.35;

    if let Some(left) = rounded_rect_path(left_x, top_y, bar_w, bar_h, bar_r) {
        pixmap.fill_path(&left, paint, FillRule::Winding, xform, Some(card_mask));
    }
    if let Some(right) = rounded_rect_path(right_x, top_y, bar_w, bar_h, bar_r) {
        pixmap.fill_path(&right, paint, FillRule::Winding, xform, Some(card_mask));
    }
}

fn draw_stop_icon(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    paint: &Paint,
    cx: f32,
    cy: f32,
    r: f32,
) {
    let side = r * 1.38;
    if let Some(path) = rounded_rect_path(cx - side * 0.5, cy - side * 0.5, side, side, side * 0.2) {
        pixmap.fill_path(&path, paint, FillRule::Winding, xform, Some(card_mask));
    }
}

fn draw_next_icon(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    paint: &Paint,
    cx: f32,
    cy: f32,
    r: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - r * 0.85, cy - r * 0.78);
    pb.line_to(cx + r * 0.35, cy);
    pb.line_to(cx - r * 0.85, cy + r * 0.78);
    pb.close();
    if let Some(tri) = pb.finish() {
        pixmap.fill_path(&tri, paint, FillRule::Winding, xform, Some(card_mask));
    }

    let bar_w = r * 0.38;
    let bar_h = r * 1.50;
    if let Some(bar) =
        rounded_rect_path(cx + r * 0.45, cy - bar_h * 0.5, bar_w, bar_h, bar_w * 0.4)
    {
        pixmap.fill_path(&bar, paint, FillRule::Winding, xform, Some(card_mask));
    }
}

fn rasterize_buffer_alpha_mask(
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    buffer: &Buffer,
    width: usize,
    height: usize,
    origin_x: f32,
    origin_y: f32,
) -> Vec<u8> {
    let mut mask = vec![0u8; width * height];
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((origin_x, origin_y + run.line_y), 1.0);
            let Some(image) = swash_cache.get_image(font_system, physical.cache_key) else {
                continue;
            };
            let gx = physical.x + image.placement.left;
            let gy = physical.y - image.placement.top;
            let gw = image.placement.width as i32;
            let gh = image.placement.height as i32;

            if matches!(image.content, SwashContent::Mask) {
                for row in 0..gh {
                    let py = gy + row;
                    if py < 0 || py >= height as i32 {
                        continue;
                    }
                    for col in 0..gw {
                        let px = gx + col;
                        if px < 0 || px >= width as i32 {
                            continue;
                        }
                        let cov = image.data[(row * gw + col) as usize];
                        if cov > 0 {
                            let idx = py as usize * width + px as usize;
                            mask[idx] = mask[idx].max(cov);
                        }
                    }
                }
            }
        }
    }
    mask
}

/// Fast separable 2-pass box blur (2 iterations -> smooth Gaussian-like halo).
fn blur_alpha_mask(src: &[u8], width: usize, height: usize, radius: usize) -> Vec<u8> {
    if radius == 0 || width == 0 || height == 0 || src.len() != width * height {
        return src.to_vec();
    }
    let mut cur = src.to_vec();
    let mut tmp = vec![0u8; width * height];
    for _ in 0..2 {
        box_blur_horizontal(&cur, &mut tmp, width, height, radius);
        box_blur_vertical(&tmp, &mut cur, width, height, radius);
    }
    cur
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], width: usize, height: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let r = radius as isize;
    let w = width as isize;

    for y in 0..height {
        let row = y * width;
        let mut sum: u32 = 0;
        for dx in -r..=r {
            let sx = dx.clamp(0, w - 1) as usize;
            sum += u32::from(src[row + sx]);
        }
        for x in 0..width {
            dst[row + x] = (sum / win).min(255) as u8;
            let out_x = (x as isize - r).clamp(0, w - 1) as usize;
            let in_x = (x as isize + r + 1).clamp(0, w - 1) as usize;
            sum = sum + u32::from(src[row + in_x]) - u32::from(src[row + out_x]);
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], width: usize, height: usize, radius: usize) {
    let win = (radius * 2 + 1) as u32;
    let r = radius as isize;
    let h = height as isize;

    for x in 0..width {
        let mut sum: u32 = 0;
        for dy in -r..=r {
            let sy = dy.clamp(0, h - 1) as usize;
            sum += u32::from(src[sy * width + x]);
        }
        for y in 0..height {
            dst[y * width + x] = (sum / win).min(255) as u8;
            let out_y = (y as isize - r).clamp(0, h - 1) as usize;
            let in_y = (y as isize + r + 1).clamp(0, h - 1) as usize;
            sum = sum + u32::from(src[in_y * width + x]) - u32::from(src[out_y * width + x]);
        }
    }
}

fn composite_alpha_mask(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    alpha_mask: &[u8],
    offset_x: i32,
    offset_y: i32,
    color: Rgba,
) {
    if color.a == 0 {
        return;
    }
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let mask_data = card_mask.data();
    let pixels = pixmap.data_mut();

    for y in 0..height {
        let sy = y - offset_y;
        if sy < 0 || sy >= height {
            continue;
        }
        for x in 0..width {
            let sx = x - offset_x;
            if sx < 0 || sx >= width {
                continue;
            }
            let pidx = (y * width + x) as usize;
            let card_cov = mask_data[pidx];
            if card_cov == 0 {
                continue;
            }
            let glyph_cov = alpha_mask[(sy * width + sx) as usize];
            if glyph_cov == 0 {
                continue;
            }
            let cov = div_255(u32::from(glyph_cov) * u32::from(card_cov));
            let sa = div_255(u32::from(color.a) * cov);
            if sa > 0 {
                blend_pixel_premul(pixels, pidx, color.r, color.g, color.b, sa);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_horizontal_gradient_mask(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    alpha_mask: &[u8],
    width: usize,
    height: usize,
    ink_x0: usize,
    ink_x1: usize,
    stops: &[Rgba],
    alpha_scale: f32,
    vertical_glass: bool,
    lighten_amount: f32,
) {
    if alpha_scale <= 0.002 {
        return;
    }

    let mut min_y = height;
    let mut max_y = 0usize;
    if vertical_glass {
        for y in 0..height {
            let row = &alpha_mask[y * width..(y + 1) * width];
            if row.iter().any(|&a| a > 0) {
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
        if min_y > max_y {
            return;
        }
    }

    let x_span = ink_x1.saturating_sub(ink_x0).max(1) as f32;
    let mut col_lut: Vec<Rgba> = Vec::with_capacity(width);
    for x in 0..width {
        let t = if x <= ink_x0 {
            0.0
        } else if x >= ink_x1 {
            1.0
        } else {
            (x - ink_x0) as f32 / x_span
        };
        let mut c = sample_gradient(stops, t);
        if vertical_glass {
            c = c.lighten(0.16);
        } else if lighten_amount > 0.0 {
            c = c.lighten(lighten_amount);
        }
        col_lut.push(c);
    }

    let y_span = max_y.saturating_sub(min_y).max(1) as f32;
    let mask_data = card_mask.data();
    let pixels = pixmap.data_mut();

    for y in 0..height {
        let vert_alpha = if vertical_glass {
            let yt = ((y.saturating_sub(min_y)) as f32 / y_span).clamp(0.0, 1.0);
            lerp(0.96, 0.68, yt)
        } else {
            1.0
        };
        let row_alpha = (alpha_scale * vert_alpha).clamp(0.0, 1.0);
        if row_alpha <= 0.002 {
            continue;
        }

        let row_off = y * width;
        for (x, &base_col) in col_lut.iter().enumerate() {
            let pidx = row_off + x;
            let glyph_cov = alpha_mask[pidx];
            if glyph_cov == 0 {
                continue;
            }
            let card_cov = mask_data[pidx];
            if card_cov == 0 {
                continue;
            }
            let cov = div_255(u32::from(glyph_cov) * u32::from(card_cov));
            let col_a = (f32::from(base_col.a) * row_alpha).round().clamp(0.0, 255.0) as u32;
            let sa = div_255(col_a * cov);
            if sa > 0 {
                blend_pixel_premul(pixels, pidx, base_col.r, base_col.g, base_col.b, sa);
            }
        }
    }
}

fn composite_top_bevel(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    alpha_mask: &[u8],
    width: usize,
    height: usize,
    color: Rgba,
) {
    if color.a == 0 || height < 2 {
        return;
    }
    let mask_data = card_mask.data();
    let pixels = pixmap.data_mut();

    for y in 1..height {
        let row_off = y * width;
        let prev_off = (y - 1) * width;
        for x in 0..width {
            let pidx = row_off + x;
            let cur = alpha_mask[pidx];
            if cur == 0 {
                continue;
            }
            let above = alpha_mask[prev_off + x];
            let bevel = cur.saturating_sub(above);
            if bevel == 0 {
                continue;
            }
            let card_cov = mask_data[pidx];
            if card_cov == 0 {
                continue;
            }
            let cov = div_255(u32::from(bevel) * u32::from(card_cov));
            let sa = div_255(u32::from(color.a) * cov);
            if sa > 0 {
                blend_pixel_premul(pixels, pidx, color.r, color.g, color.b, sa);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_buffer_into_pixmap(
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    buffer: &Buffer,
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    origin_x: f32,
    origin_y: f32,
    color: Rgba,
) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let mask_data = card_mask.data();
    let pixels = pixmap.data_mut();

    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((origin_x, origin_y + run.line_y), 1.0);
            let glyph_color = glyph.color_opt.map_or(color, |c| {
                Rgba::new(c.r(), c.g(), c.b(), c.a()).scale_alpha(f32::from(color.a) / 255.0)
            });

            let Some(image) = swash_cache.get_image(font_system, physical.cache_key) else {
                continue;
            };

            let gx = physical.x + image.placement.left;
            let gy = physical.y - image.placement.top;
            let gw = image.placement.width as i32;
            let gh = image.placement.height as i32;

            match image.content {
                SwashContent::Mask => {
                    for row in 0..gh {
                        let py = gy + row;
                        if py < 0 || py >= height {
                            continue;
                        }
                        for col in 0..gw {
                            let px = gx + col;
                            if px < 0 || px >= width {
                                continue;
                            }
                            let mask_cov = mask_data[(py * width + px) as usize];
                            if mask_cov == 0 {
                                continue;
                            }
                            let glyph_cov = image.data[(row * gw + col) as usize];
                            if glyph_cov == 0 {
                                continue;
                            }
                            let cov = div_255(u32::from(glyph_cov) * u32::from(mask_cov));
                            let sa = div_255(u32::from(glyph_color.a) * cov);
                            if sa == 0 {
                                continue;
                            }
                            blend_pixel_premul(
                                pixels,
                                (py * width + px) as usize,
                                glyph_color.r,
                                glyph_color.g,
                                glyph_color.b,
                                sa,
                            );
                        }
                    }
                }
                SwashContent::Color => {
                    for row in 0..gh {
                        let py = gy + row;
                        if py < 0 || py >= height {
                            continue;
                        }
                        for col in 0..gw {
                            let px = gx + col;
                            if px < 0 || px >= width {
                                continue;
                            }
                            let mask_cov = mask_data[(py * width + px) as usize];
                            if mask_cov == 0 {
                                continue;
                            }
                            let idx = ((row * gw + col) * 4) as usize;
                            let ea = image.data[idx + 3];
                            if ea == 0 {
                                continue;
                            }
                            let cov = div_255(u32::from(glyph_color.a) * u32::from(mask_cov));
                            let sa = div_255(u32::from(ea) * cov);
                            if sa == 0 {
                                continue;
                            }
                            blend_pixel_premul(
                                pixels,
                                (py * width + px) as usize,
                                image.data[idx],
                                image.data[idx + 1],
                                image.data[idx + 2],
                                sa,
                            );
                        }
                    }
                }
                SwashContent::SubpixelMask => {}
            }
        }
    }
}

#[inline]
fn div_255(x: u32) -> u32 {
    (x + 128 + ((x + 128) >> 8)) >> 8
}

#[inline]
fn blend_pixel_premul(pixels: &mut [u8], pixel_idx: usize, r: u8, g: u8, b: u8, sa: u32) {
    let base = pixel_idx * 4;
    let sr = div_255(u32::from(r) * sa);
    let sg = div_255(u32::from(g) * sa);
    let sb = div_255(u32::from(b) * sa);
    let inv_sa = 255 - sa;

    let dr = u32::from(pixels[base]);
    let dg = u32::from(pixels[base + 1]);
    let db = u32::from(pixels[base + 2]);
    let da = u32::from(pixels[base + 3]);

    let out_a = (sa + div_255(da * inv_sa)).min(255);
    let out_r = (sr + div_255(dr * inv_sa)).min(out_a);
    let out_g = (sg + div_255(dg * inv_sa)).min(out_a);
    let out_b = (sb + div_255(db * inv_sa)).min(out_a);

    pixels[base] = out_r as u8;
    pixels[base + 1] = out_g as u8;
    pixels[base + 2] = out_b as u8;
    pixels[base + 3] = out_a as u8;
}

fn rounded_rect_path(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (width * 0.5).min(height * 0.5));
    if r <= 0.001 {
        return Rect::from_xywh(x, y, width, height).map(PathBuilder::from_rect);
    }

    const KAPPA: f32 = 0.552_284_8;
    let k = r * KAPPA;
    let right = x + width;
    let bottom = y + height;

    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(right - r, y);
    pb.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    pb.line_to(right, bottom - r);
    pb.cubic_to(right, bottom - r + k, right - r + k, bottom, right - r, bottom);
    pb.line_to(x + r, bottom);
    pb.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot(tag: Option<&str>) -> TimerSnapshot {
        TimerSnapshot {
            state: TimerRunState::Running,
            mode_name: "Flowtime".to_string(),
            phase: TimerPhase::Focus,
            tag: tag.map(ToString::to_string),
            display_time: "24:38".to_string(),
            elapsed_secs: 1478,
            remaining_secs: Some(22),
            progress: 0.65,
            cycle_label: None,
        }
    }

    fn pixel_alpha(frame: &RenderedFrame, x: u32, y: u32) -> u8 {
        let idx = ((y * frame.width + x) * 4 + 3) as usize;
        frame.argb8888_premultiplied[idx]
    }

    fn pixel_bgra(frame: &RenderedFrame, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * frame.width + x) * 4) as usize;
        [
            frame.argb8888_premultiplied[idx],
            frame.argb8888_premultiplied[idx + 1],
            frame.argb8888_premultiplied[idx + 2],
            frame.argb8888_premultiplied[idx + 3],
        ]
    }

    #[test]
    fn rgba_to_argb8888_swaps_to_bgra_premultiplied() {
        let mut pixmap = Pixmap::new(1, 1).unwrap();
        let bytes = pixmap.data_mut();
        bytes.copy_from_slice(&[0x40, 0x20, 0x10, 0x80]);

        let argb = rgba_pixmap_to_argb8888(&pixmap);
        assert_eq!(argb, vec![0x10, 0x20, 0x40, 0x80]);
    }

    #[test]
    fn bundled_fonts_render_distinct_glyphs() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let snap = sample_snapshot(None);
        let view = CardViewState::default();

        let presets = [
            FontPreset::Wallpoet,
            FontPreset::Silkscreen,
            FontPreset::Jacquard,
            FontPreset::Chakra,
            FontPreset::Serif,
        ];

        let frames: Vec<(FontPreset, Vec<u8>)> = presets
            .iter()
            .map(|&preset| {
                let frame = renderer.render(
                    &snap,
                    &view,
                    &metrics,
                    ThemeName::Catime,
                    BackgroundMode::Transparent,
                    TextEffect::Clean,
                    preset,
                    "",
                    0.72,
                    0.30,
                    1.0,
                );
                (preset, frame.argb8888_premultiplied)
            })
            .collect();

        for i in 0..frames.len() {
            for j in (i + 1)..frames.len() {
                assert_ne!(
                    frames[i].1, frames[j].1,
                    "bundled font presets {:?} and {:?} rendered identically (possible fallback failure)",
                    frames[i].0, frames[j].0
                );
            }
        }
    }

    #[test]
    fn long_hhmmss_fits_within_card_width_for_all_bundled_fonts() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let mut snap = sample_snapshot(None);
        snap.display_time = "01:23:45".to_string();
        let view = CardViewState::default();

        for preset in [
            FontPreset::Wallpoet,
            FontPreset::Silkscreen,
            FontPreset::Jacquard,
            FontPreset::Chakra,
            FontPreset::Serif,
        ] {
            let frame = renderer.render(
                &snap,
                &view,
                &metrics,
                ThemeName::Catime,
                BackgroundMode::Transparent,
                TextEffect::Clean,
                preset,
                "",
                0.72,
                0.30,
                1.0,
            );

            // Outer left/right edges should remain clear (no horizontal overflow/clipping).
            let left_clear = (0..frame.height).all(|y| pixel_alpha(&frame, 0, y) == 0);
            let right_clear =
                (0..frame.height).all(|y| pixel_alpha(&frame, frame.width - 1, y) == 0);
            assert!(
                left_clear && right_clear,
                "HH:MM:SS overflowed horizontal bounds for {preset:?}"
            );
        }
    }

    #[test]
    fn catime_horizontal_gradient_varies_across_digits() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let snap = sample_snapshot(None);
        let view = CardViewState::default();

        let frame = renderer.render(
            &snap,
            &view,
            &metrics,
            ThemeName::Catime,
            BackgroundMode::Transparent,
            TextEffect::Clean,
            FontPreset::Wallpoet,
            "",
            0.72,
            0.30,
            1.0,
        );

        let left_sample = (20..frame.width / 2)
            .find_map(|x| {
                (10..65)
                    .map(|y| pixel_bgra(&frame, x, y))
                    .find(|px| px[3] >= 220)
            })
            .expect("expected opaque ink pixel on left side");

        let right_sample = ((frame.width / 2 + 20)..frame.width)
            .rev()
            .find_map(|x| {
                (10..65)
                    .map(|y| pixel_bgra(&frame, x, y))
                    .find(|px| px[3] >= 220)
            })
            .expect("expected opaque ink pixel on right side");

        // Catime focus stops: left #648CFF (B=255 > G=140) -> right #64DC78 (G=220 > B=120).
        assert!(
            left_sample[0] > left_sample[1],
            "expected left side ink to be bluer (BGRA={left_sample:?})"
        );
        assert!(
            right_sample[1] > right_sample[0],
            "expected right side ink to be greener (BGRA={right_sample:?})"
        );
    }

    #[test]
    fn offscreen_render_smoke_1x_and_15x_all_themes_effects_and_modes() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let snap = sample_snapshot(Some("写Rust 🦀"));

        for scale in [1.0_f32, 1.5_f32] {
            let expected_w = (metrics.logical_width * scale).round() as u32;
            let expected_h = (metrics.logical_height * scale).round() as u32;

            for theme in [
                ThemeName::Catime,
                ThemeName::Obsidian,
                ThemeName::Frost,
                ThemeName::Catppuccin,
                ThemeName::Nord,
                ThemeName::Sakura,
                ThemeName::Sunset,
                ThemeName::Aurora,
            ] {
                for effect in [
                    TextEffect::Clean,
                    TextEffect::Glass,
                    TextEffect::Glow,
                    TextEffect::Neon,
                ] {
                    for bg_mode in [BackgroundMode::Blur, BackgroundMode::Transparent] {
                        let view = CardViewState {
                            hovered: true,
                            hover_progress: 1.0,
                            ghost: theme == ThemeName::Nord,
                            ghost_progress: if theme == ThemeName::Nord { 1.0 } else { 0.0 },
                            pulsing: theme == ThemeName::Catppuccin,
                            pulse_phase: 0.5,
                            progress_smooth: 0.65,
                            shimmer_phase: 0.0,
                            hovered_button: Some(CardButton::Primary),
                        };

                        let frame = renderer.render(
                            &snap,
                            &view,
                            &metrics,
                            theme,
                            bg_mode,
                            effect,
                            FontPreset::Wallpoet,
                            "",
                            0.72,
                            0.30,
                            scale,
                        );

                        assert_eq!(frame.width, expected_w);
                        assert_eq!(frame.height, expected_h);
                        assert_eq!(
                            frame.argb8888_premultiplied.len(),
                            (expected_w * expected_h * 4) as usize
                        );

                        // Outside rounded corners MUST have strict alpha == 0.
                        assert_eq!(pixel_alpha(&frame, 0, 0), 0);
                        assert_eq!(pixel_alpha(&frame, expected_w - 1, 0), 0);
                        assert_eq!(pixel_alpha(&frame, 0, expected_h - 1), 0);
                        assert_eq!(pixel_alpha(&frame, expected_w - 1, expected_h - 1), 0);

                        // Premultiplied invariant (B, G, R <= A) across entire buffer.
                        for &px in frame.argb8888_premultiplied.as_chunks::<4>().0 {
                            assert!(px[0] <= px[3]);
                            assert!(px[1] <= px[3]);
                            assert!(px[2] <= px[3]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn transparent_at_rest_has_zero_background_alpha_and_visible_hero_text() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let snap = sample_snapshot(None);
        let view = CardViewState {
            hovered: false,
            hover_progress: 0.0,
            progress_smooth: 0.5,
            ..Default::default()
        };

        let frame = renderer.render(
            &snap,
            &view,
            &metrics,
            ThemeName::Catime,
            BackgroundMode::Transparent,
            TextEffect::Clean,
            FontPreset::Wallpoet,
            "",
            0.72,
            0.30,
            1.0,
        );

        // Side margins and bottom row (no subtitle/dot/progress bar) must be strict alpha == 0 at rest.
        assert_eq!(pixel_alpha(&frame, 10, 45), 0);
        assert_eq!(pixel_alpha(&frame, frame.width - 10, 45), 0);
        assert_eq!(pixel_alpha(&frame, frame.width / 2, 78), 0);
        assert_eq!(pixel_alpha(&frame, frame.width / 2, 86), 0);

        // Hero digit band around vertical center must contain crisp opaque pixels.
        let has_hero_pixels = (60..210).any(|x| (20..56).any(|y| pixel_alpha(&frame, x, y) > 0));
        assert!(has_hero_pixels, "expected non-zero hero typography pixels");
    }

    #[test]
    fn break_paused_and_waiting_next_states_render_cleanly() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let view = CardViewState {
            hovered: true,
            hover_progress: 1.0,
            progress_smooth: 0.4,
            ..Default::default()
        };

        for (state, phase) in [
            (TimerRunState::Idle, TimerPhase::Focus),
            (TimerRunState::Paused, TimerPhase::Break),
            (TimerRunState::WaitingNext, TimerPhase::Focus),
        ] {
            let snap = TimerSnapshot {
                state,
                mode_name: "Pomodoro".to_string(),
                phase,
                tag: None,
                display_time: "05:00".to_string(),
                elapsed_secs: 0,
                remaining_secs: Some(300),
                progress: 0.4,
                cycle_label: Some("2/4".to_string()),
            };
            let frame = renderer.render(
                &snap,
                &view,
                &metrics,
                ThemeName::Aurora,
                BackgroundMode::Blur,
                TextEffect::Neon,
                FontPreset::Chakra,
                "",
                0.72,
                0.30,
                1.0,
            );
            assert_eq!(pixel_alpha(&frame, 0, 0), 0);
            assert!(pixel_alpha(&frame, frame.width / 2, 38) > 0);
        }
    }

    #[test]
    fn cjk_and_emoji_tag_renders_distinct_output() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let view = CardViewState::default();

        let plain = renderer.render(
            &sample_snapshot(None),
            &view,
            &metrics,
            ThemeName::Catime,
            BackgroundMode::Transparent,
            TextEffect::Clean,
            FontPreset::Wallpoet,
            "",
            0.72,
            0.30,
            1.0,
        );
        let tagged = renderer.render(
            &sample_snapshot(Some("专注写代码 🦀")),
            &view,
            &metrics,
            ThemeName::Catime,
            BackgroundMode::Transparent,
            TextEffect::Clean,
            FontPreset::Wallpoet,
            "",
            0.72,
            0.30,
            1.0,
        );

        assert_ne!(plain.argb8888_premultiplied, tagged.argb8888_premultiplied);
    }
}
