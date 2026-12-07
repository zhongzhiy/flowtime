pub mod renderer;
pub mod theme;

/// Base logical card width in pixels at `scale = 1.0`.
pub const BASE_CARD_WIDTH: f32 = 268.0;
/// Base logical card height in pixels at `scale = 1.0`.
pub const BASE_CARD_HEIGHT: f32 = 96.0;
/// Base corner radius in logical pixels at `scale = 1.0`.
pub const BASE_CORNER_RADIUS: f32 = 18.0;

/// Duration (in seconds) of hover button fade and ghost opacity transitions.
const TRANSITION_DURATION_SECS: f32 = 0.18;
/// Duration (in seconds) of one breathing pulse cycle when a phase finishes.
const PULSE_CYCLE_SECS: f32 = 1.6;
/// Exponential smoothing speed for progress bar transitions (~0.25s settling).
const PROGRESS_SMOOTH_RATE: f32 = 16.0;

/// Interactive hover pill buttons in the card header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardButton {
    Primary,
    Stop,
    Next,
}

/// Pointer hit-test classification in card-local logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    Button(CardButton),
    DragArea,
    Outside,
}

/// Logical floating-point rectangle used for layout and hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center(self) -> (f32, f32) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }
}

/// Scaled logical geometry and interactive button bounds of the glass card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardMetrics {
    pub logical_width: f32,
    pub logical_height: f32,
    pub corner_radius: f32,
    pub scale: f32,
    pub button_rects: [(CardButton, RectF); 3],
}

impl CardMetrics {
    /// Computes card geometry for the given scale factor and unscaled corner radius.
    pub fn new(scale: f32, base_corner_radius: f32) -> Self {
        let s = scale.clamp(0.5, 3.0);
        let logical_width = BASE_CARD_WIDTH * s;
        let logical_height = BASE_CARD_HEIGHT * s;
        let corner_radius = (base_corner_radius.max(0.0) * s)
            .min(logical_width * 0.5)
            .min(logical_height * 0.5);

        let btn_size = 20.0 * s;
        let btn_gap = 10.0 * s;
        let btn_y = 70.0 * s;
        let total_w = btn_size * 3.0 + btn_gap * 2.0;
        let start_x = (logical_width - total_w) * 0.5;

        let button_rects = [
            (
                CardButton::Primary,
                RectF::new(start_x, btn_y, btn_size, btn_size),
            ),
            (
                CardButton::Stop,
                RectF::new(start_x + btn_size + btn_gap, btn_y, btn_size, btn_size),
            ),
            (
                CardButton::Next,
                RectF::new(
                    start_x + 2.0 * (btn_size + btn_gap),
                    btn_y,
                    btn_size,
                    btn_size,
                ),
            ),
        ];

        Self {
            logical_width,
            logical_height,
            corner_radius,
            scale: s,
            button_rects,
        }
    }

    /// Computes card geometry using the default `18.0` base corner radius.
    pub fn from_scale(scale: f32) -> Self {
        Self::new(scale, BASE_CORNER_RADIUS)
    }

    /// Returns the logical bounds of the requested button.
    pub fn button_rect(&self, button: CardButton) -> RectF {
        for (kind, rect) in self.button_rects {
            if kind == button {
                return rect;
            }
        }
        self.button_rects[0].1
    }

    /// Returns the leftmost x-coordinate occupied by the hover button cluster.
    pub fn buttons_left(&self) -> f32 {
        self.button_rects[0].1.x
    }
}

impl Default for CardMetrics {
    fn default() -> Self {
        Self::from_scale(1.0)
    }
}

/// Mutable animation and interaction state for the floating card.
#[derive(Debug, Clone, PartialEq)]
pub struct CardViewState {
    pub hovered: bool,
    pub hover_progress: f32,
    pub ghost: bool,
    pub ghost_progress: f32,
    pub pulsing: bool,
    pub pulse_phase: f32,
    pub progress_smooth: f32,
    pub shimmer_phase: f32,
    pub hovered_button: Option<CardButton>,
}

impl Default for CardViewState {
    fn default() -> Self {
        Self {
            hovered: false,
            hover_progress: 0.0,
            ghost: false,
            ghost_progress: 0.0,
            pulsing: false,
            pulse_phase: 0.0,
            progress_smooth: 0.0,
            shimmer_phase: 0.0,
            hovered_button: None,
        }
    }
}

impl CardViewState {
    /// Advances active UI animations by `dt_secs` toward `target_progress`.
    ///
    /// Returns `true` only while an animation is actively changing (hover fade,
    /// ghost opacity transition, finish breathing pulse, or progress bar catch-up)
    /// so steady-state timing remains at 1Hz and Idle/Paused stays at 0Hz.
    pub fn advance_animations(
        &mut self,
        dt_secs: f32,
        target_progress: f32,
        count_up_running: bool,
    ) -> bool {
        let dt = dt_secs.max(0.0);
        let mut active = false;

        let hover_target = if self.hovered { 1.0 } else { 0.0 };
        if step_linear(&mut self.hover_progress, hover_target, dt, TRANSITION_DURATION_SECS) {
            active = true;
        }

        let ghost_target = if self.ghost { 1.0 } else { 0.0 };
        if step_linear(&mut self.ghost_progress, ghost_target, dt, TRANSITION_DURATION_SECS) {
            active = true;
        }

        if self.pulsing {
            self.pulse_phase = (self.pulse_phase + dt / PULSE_CYCLE_SECS).rem_euclid(1.0);
            active = true;
        } else {
            self.pulse_phase = 0.0;
        }

        let target = target_progress.clamp(0.0, 1.0);
        if count_up_running && target < 0.05 && self.progress_smooth > 0.85 {
            // Count-up progress wraps once per 60s; snap cleanly instead of sweeping backwards.
            self.progress_smooth = target;
            self.shimmer_phase = 0.0;
        } else {
            let diff = target - self.progress_smooth;
            if diff.abs() <= 0.002 {
                self.progress_smooth = target;
            } else {
                let factor = 1.0 - (-dt * PROGRESS_SMOOTH_RATE).exp();
                self.progress_smooth = (self.progress_smooth + diff * factor).clamp(0.0, 1.0);
                if (target - self.progress_smooth).abs() <= 0.002 {
                    self.progress_smooth = target;
                } else {
                    active = true;
                }
            }

            if count_up_running && active {
                self.shimmer_phase = (self.shimmer_phase + dt * 1.5).rem_euclid(1.0);
            }
        }

        active
    }
}

/// Cubic ease-out curve for smooth hover and ghost fades.
pub fn ease_out_cubic(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Classifies a pointer position `(x, y)` in logical card coordinates.
pub fn hit_test(x: f64, y: f64, metrics: &CardMetrics, buttons_visible: bool) -> HitZone {
    let px = x as f32;
    let py = y as f32;

    if !point_in_rounded_rect(
        px,
        py,
        metrics.logical_width,
        metrics.logical_height,
        metrics.corner_radius,
    ) {
        return HitZone::Outside;
    }

    if buttons_visible {
        for (button, rect) in metrics.button_rects {
            if rect.contains(px, py) {
                return HitZone::Button(button);
            }
        }
    }

    HitZone::DragArea
}

fn step_linear(value: &mut f32, target: f32, dt: f32, duration: f32) -> bool {
    if (*value - target).abs() <= 1e-4 {
        *value = target;
        return false;
    }
    let step = if duration > 0.0 { dt / duration } else { 1.0 };
    if *value < target {
        *value = (*value + step).min(target);
    } else {
        *value = (*value - step).max(target);
    }
    if (*value - target).abs() <= 1e-4 {
        *value = target;
        false
    } else {
        true
    }
}

fn point_in_rounded_rect(x: f32, y: f32, width: f32, height: f32, radius: f32) -> bool {
    if !(0.0..=width).contains(&x) || !(0.0..=height).contains(&y) {
        return false;
    }
    let r = radius.min(width * 0.5).min(height * 0.5);
    if r <= 0.0 {
        return true;
    }

    let dx = if x < r {
        r - x
    } else if x > width - r {
        x - (width - r)
    } else {
        return true;
    };

    let dy = if y < r {
        r - y
    } else if y > height - r {
        y - (height - r)
    } else {
        return true;
    };

    dx * dx + dy * dy <= r * r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_and_progress_animations_converge_to_steady_state() {
        let mut view = CardViewState {
            hovered: true,
            ..Default::default()
        };

        let mut still_running = true;
        for _ in 0..120 {
            still_running = view.advance_animations(1.0 / 60.0, 0.5, false);
            if !still_running {
                break;
            }
        }

        assert!(!still_running, "animations should converge and return false");
        assert!((view.hover_progress - 1.0).abs() < 1e-4);
        assert!((view.progress_smooth - 0.5).abs() < 1e-3);

        // Steady-state call with unchanged targets must return false (0Hz idle).
        assert!(!view.advance_animations(1.0 / 60.0, 0.5, true));
    }

    #[test]
    fn pulse_keeps_animating_until_disabled() {
        let mut view = CardViewState {
            pulsing: true,
            ..Default::default()
        };

        assert!(view.advance_animations(0.016, 1.0, false));
        assert!(view.pulse_phase > 0.0);

        view.pulsing = false;
        // Converge progress_smooth first.
        for _ in 0..60 {
            if !view.advance_animations(0.016, 1.0, false) {
                break;
            }
        }
        assert!(!view.advance_animations(0.016, 1.0, false));
        assert_eq!(view.pulse_phase, 0.0);
    }

    #[test]
    fn hit_test_distinguishes_buttons_drag_area_and_outside() {
        let metrics = CardMetrics::from_scale(1.0);
        assert_eq!(metrics.logical_width, 268.0);
        assert_eq!(metrics.logical_height, 96.0);
        assert_eq!(metrics.corner_radius, 18.0);

        // Outside bounding box and outside rounded corner.
        assert_eq!(hit_test(-1.0, 20.0, &metrics, true), HitZone::Outside);
        assert_eq!(hit_test(1.0, 1.0, &metrics, true), HitZone::Outside);

        // Inside drag area.
        assert_eq!(hit_test(40.0, 50.0, &metrics, true), HitZone::DragArea);

        // Button hits only when visible.
        for button in [CardButton::Primary, CardButton::Stop, CardButton::Next] {
            let (cx, cy) = metrics.button_rect(button).center();
            assert_eq!(
                hit_test(f64::from(cx), f64::from(cy), &metrics, true),
                HitZone::Button(button)
            );
            assert_eq!(
                hit_test(f64::from(cx), f64::from(cy), &metrics, false),
                HitZone::DragArea
            );
        }
    }
}
