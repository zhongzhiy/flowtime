use crate::cli::{BackgroundMode, ThemeName};
use crate::timer::{TimerPhase, TimerRunState, TimerSnapshot};
use crate::ui::theme::{palette_for, Rgba, ThemePalette};
use crate::ui::{ease_out_cubic, CardButton, CardMetrics, CardViewState};
use cosmic_text::{
    Attrs, Buffer, Ellipsize, EllipsizeHeightLimit, Family, FeatureTag, FontFeatures, FontSystem,
    Metrics, Shaping, SwashCache, SwashContent, Weight, Wrap,
};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap, Point,
    RadialGradient, Rect, Shader, SpreadMode, Transform,
};

/// Offscreen rendered glass card frame in Wayland little-endian premultiplied `ARGB8888`.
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

fn shader_paint(shader: Shader<'_>) -> Paint<'_> {
    Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    }
}

/// Borderless HiDPI glass card renderer backed by `tiny-skia` and `cosmic-text`.
pub struct GlassRenderer {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

impl Default for GlassRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl GlassRenderer {
    /// Initializes font discovery and glyph rasterization caches.
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
        }
    }

    /// Renders the floating glass card at physical resolution `logical * hi_dpi_scale`.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        snapshot: &TimerSnapshot,
        view: &CardViewState,
        metrics: &CardMetrics,
        theme: ThemeName,
        bg_mode: BackgroundMode,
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
        let s = metrics.scale;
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
        let base_op = base_opacity.clamp(0.15, 0.95);
        let ghost_op = ghost_opacity.clamp(0.05, 0.95);
        let blended_opacity = lerp(base_op, ghost_op, ghost_t);
        let fill_opacity = match bg_mode {
            BackgroundMode::Blur => (blended_opacity * 0.94).clamp(0.10, 0.95),
            BackgroundMode::Transparent => (blended_opacity + 0.12).clamp(0.20, 0.96),
        };
        let content_alpha = lerp(1.0, 0.78, ghost_t);

        self.draw_glass_background(
            &mut pixmap,
            &card_path,
            &card_mask,
            xform,
            w,
            h,
            &palette,
            fill_opacity,
            view,
        );

        let accent = select_accent(snapshot, view, &palette);
        self.draw_status_dot(
            &mut pixmap,
            &card_mask,
            xform,
            s,
            snapshot.state,
            accent.scale_alpha(content_alpha),
        );

        self.draw_header_text(
            &mut pixmap,
            &card_mask,
            metrics,
            snapshot,
            view,
            &palette,
            scale_x,
            content_alpha,
        );

        if view.hover_progress > 0.01 {
            let hover_alpha = ease_out_cubic(view.hover_progress) * content_alpha;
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

        self.draw_time_display(
            &mut pixmap,
            &card_mask,
            metrics,
            snapshot,
            &palette,
            scale_x,
            content_alpha,
        );

        draw_progress_bar(
            &mut pixmap,
            &card_mask,
            xform,
            metrics,
            snapshot,
            view,
            &palette,
            accent,
            content_alpha,
        );

        RenderedFrame {
            width,
            height,
            argb8888_premultiplied: rgba_pixmap_to_argb8888(&pixmap),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_glass_background(
        &self,
        pixmap: &mut Pixmap,
        card_path: &Path,
        card_mask: &Mask,
        xform: Transform,
        w: f32,
        h: f32,
        palette: &ThemePalette,
        fill_opacity: f32,
        view: &CardViewState,
    ) {
        let top_color = palette.bg_top.scale_alpha(fill_opacity);
        let bottom_color = palette.bg_bottom.scale_alpha(fill_opacity);

        let bg_paint = if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, h),
            vec![
                GradientStop::new(0.0, top_color.to_skia()),
                GradientStop::new(1.0, bottom_color.to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            shader_paint(shader)
        } else {
            solid_paint(bottom_color)
        };
        pixmap.fill_path(card_path, &bg_paint, FillRule::Winding, xform, Some(card_mask));

        // Subtle optical sheen across the upper glass surface (strictly borderless, no stroke).
        if let Some(sheen_shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, h * 0.42),
            vec![
                GradientStop::new(0.0, Rgba::new(255, 255, 255, 16).scale_alpha(fill_opacity).to_skia()),
                GradientStop::new(1.0, Rgba::new(255, 255, 255, 0).to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let sheen_paint = shader_paint(sheen_shader);
            pixmap.fill_path(card_path, &sheen_paint, FillRule::Winding, xform, Some(card_mask));
        }

        // Soft internal breathing glow when a phase finishes.
        if view.pulsing {
            let breath = 0.5 - 0.5 * (view.pulse_phase * std::f32::consts::TAU).cos();
            let glow_alpha = (0.28 * breath).clamp(0.0, 0.35);
            if glow_alpha > 0.005 {
                if let Some(radial) = RadialGradient::new(
                    Point::from_xy(w * 0.25, h * 0.45),
                    0.0,
                    Point::from_xy(w * 0.25, h * 0.45),
                    w * 0.72,
                    vec![
                        GradientStop::new(
                            0.0,
                            palette.accent_pulse.scale_alpha(glow_alpha).to_skia(),
                        ),
                        GradientStop::new(
                            0.65,
                            palette.accent_pulse.scale_alpha(glow_alpha * 0.28).to_skia(),
                        ),
                        GradientStop::new(1.0, palette.accent_pulse.with_alpha(0).to_skia()),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let glow_paint = shader_paint(radial);
                    pixmap.fill_path(
                        card_path,
                        &glow_paint,
                        FillRule::Winding,
                        xform,
                        Some(card_mask),
                    );
                }
            }
        }
    }

    fn draw_status_dot(
        &self,
        pixmap: &mut Pixmap,
        card_mask: &Mask,
        xform: Transform,
        s: f32,
        run_state: TimerRunState,
        accent: Rgba,
    ) {
        let cx = 17.5 * s;
        let cy = 20.0 * s;
        let state_dim = match run_state {
            TimerRunState::Idle => 0.55,
            TimerRunState::Paused => 0.72,
            TimerRunState::Running | TimerRunState::WaitingNext => 1.0,
        };
        let dot_color = accent.scale_alpha(state_dim);

        // Soft radial halo around the status dot.
        let halo_r = 7.2 * s;
        if let Some(halo_path) = PathBuilder::from_circle(cx, cy, halo_r) {
            if let Some(halo_shader) = RadialGradient::new(
                Point::from_xy(cx, cy),
                0.0,
                Point::from_xy(cx, cy),
                halo_r,
                vec![
                    GradientStop::new(0.0, dot_color.scale_alpha(0.36).to_skia()),
                    GradientStop::new(1.0, dot_color.with_alpha(0).to_skia()),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let halo_paint = shader_paint(halo_shader);
                pixmap.fill_path(
                    &halo_path,
                    &halo_paint,
                    FillRule::Winding,
                    xform,
                    Some(card_mask),
                );
            }
        }

        if let Some(core_path) = PathBuilder::from_circle(cx, cy, 3.2 * s) {
            let core_paint = solid_paint(dot_color);
            pixmap.fill_path(
                &core_path,
                &core_paint,
                FillRule::Winding,
                xform,
                Some(card_mask),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_header_text(
        &mut self,
        pixmap: &mut Pixmap,
        card_mask: &Mask,
        metrics: &CardMetrics,
        snapshot: &TimerSnapshot,
        view: &CardViewState,
        palette: &ThemePalette,
        hi_scale: f32,
        content_alpha: f32,
    ) {
        let s = metrics.scale;
        let header_x = 26.5 * s;
        let full_right = metrics.logical_width - 14.0 * s;
        let compact_right = metrics.buttons_left() - 6.0 * s;
        let hover_t = ease_out_cubic(view.hover_progress);
        let available_w = (lerp(full_right, compact_right, hover_t) - header_x).max(24.0 * s);

        let header = format_header_label(snapshot);
        let font_size = 11.5 * s * hi_scale;
        let line_height = 15.0 * s * hi_scale;

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_wrap(Wrap::None);
        buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        buffer.set_size(Some(available_w * hi_scale), Some(line_height * 1.2));

        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight::MEDIUM);
        buffer.set_text(&header, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let origin_x = header_x * hi_scale;
        let origin_y = 12.2 * s * hi_scale;
        let color = palette.text_secondary.scale_alpha(content_alpha);

        draw_buffer_into_pixmap(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pixmap,
            card_mask,
            origin_x,
            origin_y,
            color,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_time_display(
        &mut self,
        pixmap: &mut Pixmap,
        card_mask: &Mask,
        metrics: &CardMetrics,
        snapshot: &TimerSnapshot,
        palette: &ThemePalette,
        hi_scale: f32,
        content_alpha: f32,
    ) {
        let s = metrics.scale;
        let time_x = 15.0 * s;
        let available_w = (metrics.logical_width - 30.0 * s).max(40.0 * s);
        let font_size = 28.0 * s * hi_scale;
        let line_height = 32.0 * s * hi_scale;

        let mut features = FontFeatures::new();
        features.enable(FeatureTag::new(b"tnum"));

        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight::SEMIBOLD)
            .font_features(features);

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(Some(available_w * hi_scale), Some(line_height * 1.2));
        buffer.set_text(&snapshot.display_time, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let origin_x = time_x * hi_scale;
        let origin_y = 28.0 * s * hi_scale;

        let shadow_color = palette.shadow_text.scale_alpha(content_alpha);
        draw_buffer_into_pixmap(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pixmap,
            card_mask,
            origin_x,
            origin_y + 1.0 * s * hi_scale,
            shadow_color,
        );

        let text_color = palette.text_primary.scale_alpha(content_alpha);
        draw_buffer_into_pixmap(
            &mut self.font_system,
            &mut self.swash_cache,
            &buffer,
            pixmap,
            card_mask,
            origin_x,
            origin_y,
            text_color,
        );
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

#[allow(clippy::too_many_arguments)]
fn draw_progress_bar(
    pixmap: &mut Pixmap,
    card_mask: &Mask,
    xform: Transform,
    metrics: &CardMetrics,
    snapshot: &TimerSnapshot,
    view: &CardViewState,
    palette: &ThemePalette,
    accent: Rgba,
    content_alpha: f32,
) {
    let s = metrics.scale;
    let bar_x = 15.0 * s;
    let bar_y = metrics.logical_height - 13.0 * s;
    let bar_w = (metrics.logical_width - 30.0 * s).max(12.0 * s);
    let bar_h = 3.0 * s;
    let bar_r = bar_h * 0.5;

    if let Some(track_path) = rounded_rect_path(bar_x, bar_y, bar_w, bar_h, bar_r) {
        let track_paint = solid_paint(palette.track_bg.scale_alpha(content_alpha));
        pixmap.fill_path(
            &track_path,
            &track_paint,
            FillRule::Winding,
            xform,
            Some(card_mask),
        );
    }

    let progress = view.progress_smooth.clamp(0.0, 1.0);
    if progress <= 0.001 {
        return;
    }

    let fill_w = (bar_w * progress).max(bar_h).min(bar_w);
    if let Some(fill_path) = rounded_rect_path(bar_x, bar_y, fill_w, bar_h, bar_r) {
        let fill_color = if snapshot.state == TimerRunState::Paused {
            accent.scale_alpha(content_alpha * 0.65)
        } else {
            accent.scale_alpha(content_alpha)
        };
        let fill_paint = solid_paint(fill_color);
        pixmap.fill_path(
            &fill_path,
            &fill_paint,
            FillRule::Winding,
            xform,
            Some(card_mask),
        );
    }
}

fn select_accent(snapshot: &TimerSnapshot, view: &CardViewState, palette: &ThemePalette) -> Rgba {
    if view.pulsing || snapshot.state == TimerRunState::WaitingNext {
        palette.accent_pulse
    } else if snapshot.phase == TimerPhase::Break {
        palette.accent_break
    } else {
        palette.accent_focus
    }
}

fn format_header_label(snapshot: &TimerSnapshot) -> String {
    let mut head = match (&snapshot.cycle_label, snapshot.phase) {
        (Some(cycle), TimerPhase::Break) => format!("{} {cycle} · Break", snapshot.mode_name),
        (Some(cycle), TimerPhase::Focus) => format!("{} {cycle}", snapshot.mode_name),
        (None, TimerPhase::Break) => format!("{} · Break", snapshot.mode_name),
        (None, TimerPhase::Focus) => snapshot.mode_name.clone(),
    };

    if let Some(tag) = &snapshot.tag {
        let trimmed = tag.trim();
        if !trimmed.is_empty() {
            head.push_str(" · ");
            head.push_str(trimmed);
        }
    }
    head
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

    #[test]
    fn rgba_to_argb8888_swaps_to_bgra_premultiplied() {
        let mut pixmap = Pixmap::new(1, 1).unwrap();
        let bytes = pixmap.data_mut();
        // Premultiplied RGBA: R=0x40, G=0x20, B=0x10, A=0x80
        bytes.copy_from_slice(&[0x40, 0x20, 0x10, 0x80]);

        let argb = rgba_pixmap_to_argb8888(&pixmap);
        assert_eq!(argb, vec![0x10, 0x20, 0x40, 0x80]);
    }

    #[test]
    fn offscreen_render_smoke_1x_and_15x_all_themes_and_modes() {
        let mut renderer = GlassRenderer::new();
        let metrics = CardMetrics::from_scale(1.0);
        let snap = sample_snapshot(Some("写Rust 🦀"));

        for scale in [1.0_f32, 1.5_f32] {
            let expected_w = (metrics.logical_width * scale).round() as u32;
            let expected_h = (metrics.logical_height * scale).round() as u32;

            for theme in [
                ThemeName::Obsidian,
                ThemeName::Frost,
                ThemeName::Catppuccin,
                ThemeName::Nord,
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

                    // Center region must contain non-zero rendered pixels.
                    assert!(pixel_alpha(&frame, expected_w / 2, expected_h / 2) > 0);

                    // Verify premultiplied invariant (B, G, R <= A) across entire buffer.
                    for &px in frame.argb8888_premultiplied.as_chunks::<4>().0 {
                        assert!(px[0] <= px[3]);
                        assert!(px[1] <= px[3]);
                        assert!(px[2] <= px[3]);
                    }
                }
            }
        }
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
                ThemeName::Obsidian,
                BackgroundMode::Blur,
                0.72,
                0.30,
                1.0,
            );
            assert_eq!(pixel_alpha(&frame, 0, 0), 0);
            assert!(pixel_alpha(&frame, frame.width / 2, frame.height / 2) > 0);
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
            ThemeName::Obsidian,
            BackgroundMode::Blur,
            0.72,
            0.30,
            1.0,
        );
        let tagged = renderer.render(
            &sample_snapshot(Some("专注写代码 🦀")),
            &view,
            &metrics,
            ThemeName::Obsidian,
            BackgroundMode::Blur,
            0.72,
            0.30,
            1.0,
        );

        assert_ne!(plain.argb8888_premultiplied, tagged.argb8888_premultiplied);
    }
}
