/// Threshold in logical pixels within which releasing a drag snaps to monitor edges.
const SNAP_THRESHOLD_PX: i32 = 18;

/// Frame-synchronized drag state machine for `wlr-layer-shell` overlays.
///
/// Under `wlr-layer-shell`, surface-local pointer coordinates shift whenever
/// margins move the surface on the next compositor commit. Any `wl_pointer::Motion`
/// events arriving before the compositor acknowledges the margin commit are still
/// reported in the OLD surface-local coordinate frame; applying them causes
/// delayed-feedback overshoot and back-and-forth wobble.
///
/// This controller uses a strict in-flight commit barrier (`move_in_flight`):
/// once a motion commit is issued, subsequent `on_motion` calls are dropped
/// until `ack_frame_commit` is called on the compositor's `wl_callback::Done`.
#[derive(Debug, Clone, PartialEq)]
pub struct DragController {
    pos_x: i32,
    pos_y: i32,
    dragging: bool,
    grab_local: (f64, f64),
    move_in_flight: bool,
}

impl DragController {
    /// Creates a drag controller initialized at `(x, y)`.
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            pos_x: x,
            pos_y: y,
            dragging: false,
            grab_local: (0.0, 0.0),
            move_in_flight: false,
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

    /// Returns `true` while waiting for the compositor frame callback after a move commit.
    pub fn is_move_in_flight(&self) -> bool {
        self.move_in_flight
    }

    /// Starts a drag gesture anchored at card-local pointer coordinates `(local_x, local_y)`.
    pub fn begin_drag(&mut self, local_x: f64, local_y: f64) {
        self.dragging = true;
        self.grab_local = (local_x, local_y);
        self.move_in_flight = false;
    }

    /// Evaluates pointer motion in card-local coordinates and returns the next clamped
    /// `(x, y)` margin if a commit should be issued.
    ///
    /// Strictly drops motion while `move_in_flight` is true so pre-commit events
    /// measured in the stale coordinate frame are never double-counted.
    pub fn on_motion(
        &mut self,
        local_x: f64,
        local_y: f64,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> Option<(i32, i32)> {
        if !self.dragging || self.move_in_flight {
            return None;
        }
        let dx = (local_x - self.grab_local.0).round() as i32;
        let dy = (local_y - self.grab_local.1).round() as i32;
        if dx == 0 && dy == 0 {
            return None;
        }

        let (next_x, next_y) = clamp_position(
            self.pos_x.saturating_add(dx),
            self.pos_y.saturating_add(dy),
            monitor_w,
            monitor_h,
            card_w,
            card_h,
        );
        if next_x == self.pos_x && next_y == self.pos_y {
            return None;
        }

        self.pos_x = next_x;
        self.pos_y = next_y;
        self.move_in_flight = true;
        Some((next_x, next_y))
    }

    /// Releases the in-flight commit barrier once the compositor signals `wl_callback::Done`.
    pub fn ack_frame_commit(&mut self) {
        self.move_in_flight = false;
    }

    /// Ends the active drag, clamping to monitor bounds and optionally snapping
    /// near edges to `edge_padding`.
    pub fn end_drag(
        &mut self,
        snap_enabled: bool,
        edge_padding: i32,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> (i32, i32) {
        self.dragging = false;
        self.move_in_flight = false;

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
    fn stale_motions_while_in_flight_are_dropped_until_frame_ack() {
        let mut drag = DragController::new(100, 100);
        drag.begin_drag(50.0, 20.0);
        assert!(drag.is_dragging());
        assert!(!drag.is_move_in_flight());

        // First motion commits (+22, +15) -> (122, 115) and arms barrier.
        assert_eq!(
            drag.on_motion(72.0, 35.0, 1920, 1080, 240, 78),
            Some((122, 115))
        );
        assert!(drag.is_move_in_flight());

        // Subsequent stale motion events before compositor ack MUST be dropped (no overshoot/wobble).
        assert_eq!(drag.on_motion(75.0, 38.0, 1920, 1080, 240, 78), None);
        assert_eq!(drag.on_motion(80.0, 40.0, 1920, 1080, 240, 78), None);
        assert_eq!(drag.pos(), (122, 115));

        // After compositor acks the commit, surface coordinates have shifted by (+22, +15),
        // so moving the cursor another (+5, -3) reports (55, 17) relative to grab_local (50, 20).
        drag.ack_frame_commit();
        assert!(!drag.is_move_in_flight());
        assert_eq!(
            drag.on_motion(55.0, 17.0, 1920, 1080, 240, 78),
            Some((127, 112))
        );
        assert_eq!(drag.pos(), (127, 112));
    }

    #[test]
    fn clamped_noop_does_not_arm_in_flight_barrier() {
        let mut drag = DragController::new(0, 0);
        drag.begin_drag(40.0, 40.0);

        // Moving further past top-left bound clamps to (0, 0) (no change -> None, barrier stays clear).
        assert_eq!(drag.on_motion(10.0, 10.0, 1920, 1080, 240, 78), None);
        assert!(!drag.is_move_in_flight());

        // Moving back inside screen still responds immediately.
        assert_eq!(
            drag.on_motion(55.0, 60.0, 1920, 1080, 240, 78),
            Some((15, 20))
        );
        assert!(drag.is_move_in_flight());

        drag.ack_frame_commit();
        assert_eq!(
            drag.on_motion(5000.0, 5000.0, 1920, 1080, 240, 78),
            Some((1920 - 240, 1080 - 78))
        );
    }

    #[test]
    fn end_drag_snaps_near_edges_when_enabled() {
        let mut drag = DragController::new(12, 15);
        drag.begin_drag(10.0, 10.0);
        assert_eq!(drag.on_motion(10.0, 10.0, 1920, 1080, 240, 78), None);
        let pos = drag.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (14, 14));
        assert!(!drag.is_dragging());
        assert!(!drag.is_move_in_flight());

        // Near bottom-right edge (within 18px of max_x=1680, max_y=1002)
        let mut drag_br = DragController::new(1670, 990);
        drag_br.begin_drag(20.0, 20.0);
        let pos_br = drag_br.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos_br, (1680 - 14, 1002 - 14));
    }

    #[test]
    fn end_drag_does_not_flush_dropped_motion_and_respects_snap_disabled() {
        let mut drag = DragController::new(50, 50);
        drag.begin_drag(30.0, 30.0);
        assert_eq!(
            drag.on_motion(20.0, 20.0, 1920, 1080, 240, 78),
            Some((40, 40))
        );
        // Stale event while in flight is ignored and NOT flushed on release.
        assert_eq!(drag.on_motion(5.0, 5.0, 1920, 1080, 240, 78), None);
        let pos = drag.end_drag(false, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (40, 40));
        assert!(!drag.is_dragging());
        assert!(!drag.is_move_in_flight());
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
        assert_eq!(drag.on_motion(250.0, 350.0, 1920, 1080, 240, 78), None);
        assert_eq!(drag.pos(), (200, 300));
    }
}
