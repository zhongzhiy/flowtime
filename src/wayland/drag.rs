/// Threshold in logical pixels within which releasing a drag snaps to monitor edges.
const SNAP_THRESHOLD_PX: i32 = 18;

/// Frame-synchronized drag state machine for `wlr-layer-shell` overlays.
///
/// Under `wlr-layer-shell`, surface-local pointer coordinates shift whenever
/// margins move the surface on the next compositor commit. Accumulating raw
/// `wl_pointer::Motion` deltas before a frame callback causes bounce-back
/// jitter; instead, `update_motion` overwrites `pending_delta` relative to
/// `grab_local` and applies it once per frame commit.
#[derive(Debug, Clone, PartialEq)]
pub struct DragController {
    pos_x: i32,
    pos_y: i32,
    dragging: bool,
    grab_local: (f64, f64),
    pending_delta: Option<(i32, i32)>,
}

impl DragController {
    /// Creates a drag controller initialized at `(x, y)`.
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            pos_x: x,
            pos_y: y,
            dragging: false,
            grab_local: (0.0, 0.0),
            pending_delta: None,
        }
    }

    /// Sets the stored logical position directly.
    pub fn set_pos(&mut self, x: i32, y: i32) {
        self.pos_x = x;
        self.pos_y = y;
    }

    /// Returns the current logical `(x, y)` position.
    pub fn pos(&self) -> (i32, i32) {
        (self.pos_x, self.pos_y)
    }

    /// Returns `true` while a drag gesture is active.
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Starts a drag gesture anchored at card-local pointer coordinates `(local_x, local_y)`.
    pub fn begin_drag(&mut self, local_x: f64, local_y: f64) {
        self.dragging = true;
        self.grab_local = (local_x, local_y);
        self.pending_delta = None;
    }

    /// Records the latest pointer position in card-local coordinates.
    ///
    /// Strictly overwrites `pending_delta` relative to `grab_local` and never
    /// accumulates across multiple motion events prior to frame commit.
    pub fn update_motion(&mut self, local_x: f64, local_y: f64) {
        if !self.dragging {
            return;
        }
        let dx = (local_x - self.grab_local.0).round() as i32;
        let dy = (local_y - self.grab_local.1).round() as i32;
        self.pending_delta = Some((dx, dy));
    }

    /// Consumes `pending_delta`, applies it once, and clamps to monitor bounds.
    ///
    /// Returns `Some((x, y))` if the clamped position changed.
    pub fn take_frame_commit(
        &mut self,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> Option<(i32, i32)> {
        let (dx, dy) = self.pending_delta.take()?;
        let (next_x, next_y) = clamp_position(
            self.pos_x.saturating_add(dx),
            self.pos_y.saturating_add(dy),
            monitor_w,
            monitor_h,
            card_w,
            card_h,
        );
        if next_x != self.pos_x || next_y != self.pos_y {
            self.pos_x = next_x;
            self.pos_y = next_y;
            Some((next_x, next_y))
        } else {
            None
        }
    }

    /// Ends the active drag, flushing any pending delta, clamping to monitor
    /// bounds, and optionally snapping near edges to `edge_padding`.
    pub fn end_drag(
        &mut self,
        snap_enabled: bool,
        edge_padding: i32,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> (i32, i32) {
        if let Some((dx, dy)) = self.pending_delta.take() {
            self.pos_x = self.pos_x.saturating_add(dx);
            self.pos_y = self.pos_y.saturating_add(dy);
        }
        self.dragging = false;

        let max_x = (monitor_w - card_w).max(0);
        let max_y = (monitor_h - card_h).max(0);
        let mut x = self.pos_x.clamp(0, max_x);
        let mut y = self.pos_y.clamp(0, max_y);

        if snap_enabled {
            let pad = edge_padding.max(0);
            x = snap_axis(x, max_x, pad);
            y = snap_axis(y, max_y, pad);
        }

        self.pos_x = x;
        self.pos_y = y;
        (x, y)
    }

    /// Clamps the stored position inside the given monitor bounds and returns it.
    pub fn clamp_to_bounds(
        &mut self,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> (i32, i32) {
        let (x, y) = clamp_position(self.pos_x, self.pos_y, monitor_w, monitor_h, card_w, card_h);
        self.pos_x = x;
        self.pos_y = y;
        (x, y)
    }
}

/// Clamps `(x, y)` to `[0, (monitor_w - card_w).max(0)] x [0, (monitor_h - card_h).max(0)]`.
pub fn clamp_position(
    x: i32,
    y: i32,
    monitor_w: i32,
    monitor_h: i32,
    card_w: i32,
    card_h: i32,
) -> (i32, i32) {
    let max_x = (monitor_w - card_w).max(0);
    let max_y = (monitor_h - card_h).max(0);
    (x.clamp(0, max_x), y.clamp(0, max_y))
}

fn snap_axis(pos: i32, max_pos: i32, pad: i32) -> i32 {
    if max_pos < pad.saturating_mul(2) {
        return pos;
    }
    if pos <= SNAP_THRESHOLD_PX {
        pad
    } else if max_pos - pos <= SNAP_THRESHOLD_PX {
        max_pos - pad
    } else {
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiple_motions_before_frame_commit_do_not_double_accumulate() {
        let mut drag = DragController::new(100, 100);
        drag.begin_drag(50.0, 20.0);
        assert!(drag.is_dragging());

        // Simulate three high-frequency motion events before the compositor frame callback fires.
        drag.update_motion(60.0, 25.0);
        drag.update_motion(65.0, 30.0);
        drag.update_motion(72.0, 35.0);

        // Only the final offset (+22, +15) relative to grab_local (50, 20) should be applied.
        let committed = drag.take_frame_commit(1920, 1080, 240, 78);
        assert_eq!(committed, Some((122, 115)));
        assert_eq!(drag.pos(), (122, 115));

        // Subsequent commit with no new motion must be a no-op.
        assert_eq!(drag.take_frame_commit(1920, 1080, 240, 78), None);
    }

    #[test]
    fn frame_commit_clamps_to_monitor_bounds() {
        let mut drag = DragController::new(10, 10);
        drag.begin_drag(40.0, 40.0);

        drag.update_motion(-100.0, -50.0);
        assert_eq!(drag.take_frame_commit(1920, 1080, 240, 78), Some((0, 0)));

        drag.update_motion(5000.0, 5000.0);
        assert_eq!(
            drag.take_frame_commit(1920, 1080, 240, 78),
            Some((1920 - 240, 1080 - 78))
        );
    }

    #[test]
    fn end_drag_snaps_near_edges_when_enabled() {
        let mut drag = DragController::new(12, 15);
        drag.begin_drag(10.0, 10.0);
        drag.update_motion(10.0, 10.0);
        let pos = drag.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (14, 14));
        assert!(!drag.is_dragging());

        // Near bottom-right edge (within 18px of max_x=1680, max_y=1002)
        let mut drag_br = DragController::new(1670, 990);
        drag_br.begin_drag(20.0, 20.0);
        let pos_br = drag_br.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos_br, (1680 - 14, 1002 - 14));
    }

    #[test]
    fn end_drag_respects_snap_disabled_and_flushes_pending_delta() {
        let mut drag = DragController::new(50, 50);
        drag.begin_drag(30.0, 30.0);
        drag.update_motion(-15.0, -15.0); // delta (-45, -45) -> (5, 5)
        let pos = drag.end_drag(false, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (5, 5));
        assert!(!drag.is_dragging());
    }

    #[test]
    fn end_drag_skips_snap_on_tiny_screens() {
        let mut drag = DragController::new(5, 5);
        drag.begin_drag(0.0, 0.0);
        // max_x = 250 - 240 = 10 < 2 * 14 = 28 -> cannot snap cleanly to 14
        let pos = drag.end_drag(true, 14, 250, 100, 240, 78);
        assert_eq!(pos, (5, 5));
    }

    #[test]
    fn motion_ignored_when_not_dragging() {
        let mut drag = DragController::new(200, 300);
        drag.update_motion(250.0, 350.0);
        assert_eq!(drag.take_frame_commit(1920, 1080, 240, 78), None);
        assert_eq!(drag.pos(), (200, 300));
    }
}
