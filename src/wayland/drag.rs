/// Threshold in logical pixels within which releasing a drag snaps to monitor edges.
const SNAP_THRESHOLD_PX: i32 = 18;

/// Open-loop absolute-coordinate drag state machine for Wayland overlays.
///
/// When hosted on a stationary full-output parent `LayerSurface` + movable
/// `wl_subsurface` card, pointer events arrive in fixed monitor-logical
/// coordinates `(cursor_x, cursor_y)` that do not shift when the card moves.
/// Recording `grab_offset = cursor - card_pos` on press lets every `drag_to`
/// compute the exact 1:1 target `(cursor - grab_offset)` with zero feedback
/// loop, zero drift, and zero overshoot.
#[derive(Debug, Clone, PartialEq)]
pub struct DragController {
    pos_x: i32,
    pos_y: i32,
    dragging: bool,
    grab_offset: (f64, f64),
}

impl DragController {
    /// Creates a drag controller initialized at `(x, y)`.
    pub fn new(x: i32, y: i32) -> Self {
        Self {
            pos_x: x,
            pos_y: y,
            dragging: false,
            grab_offset: (0.0, 0.0),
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

    /// Starts a drag gesture anchored at stationary pointer coordinates `(cursor_x, cursor_y)`.
    pub fn begin_drag(&mut self, cursor_x: f64, cursor_y: f64) {
        self.dragging = true;
        self.grab_offset = (
            cursor_x - f64::from(self.pos_x),
            cursor_y - f64::from(self.pos_y),
        );
    }

    /// Updates card position to `cursor - grab_offset`, clamped to monitor bounds.
    ///
    /// Returns `Some((x, y))` if the clamped position changed.
    pub fn drag_to(
        &mut self,
        cursor_x: f64,
        cursor_y: f64,
        monitor_w: i32,
        monitor_h: i32,
        card_w: i32,
        card_h: i32,
    ) -> Option<(i32, i32)> {
        if !self.dragging {
            return None;
        }
        let raw_x = (cursor_x - self.grab_offset.0).round() as i32;
        let raw_y = (cursor_y - self.grab_offset.1).round() as i32;

        let (next_x, next_y) = clamp_position(raw_x, raw_y, monitor_w, monitor_h, card_w, card_h);
        if next_x != self.pos_x || next_y != self.pos_y {
            self.pos_x = next_x;
            self.pos_y = next_y;
            Some((next_x, next_y))
        } else {
            None
        }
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
    fn open_loop_drag_tracks_cursor_without_drift_or_overshoot() {
        let mut drag = DragController::new(100, 100);
        // Grab at local (50, 20) -> monitor cursor (150, 120)
        drag.begin_drag(150.0, 120.0);
        assert!(drag.is_dragging());

        // Rapid cursor trajectory across screen
        assert_eq!(
            drag.drag_to(450.0, 320.0, 1920, 1080, 240, 78),
            Some((400, 300))
        );
        assert_eq!(
            drag.drag_to(900.0, 600.0, 1920, 1080, 240, 78),
            Some((850, 580))
        );
        assert_eq!(
            drag.drag_to(200.0, 150.0, 1920, 1080, 240, 78),
            Some((150, 130))
        );

        // Returning cursor to exact start returns card to exact (100, 100) with zero drift.
        assert_eq!(
            drag.drag_to(150.0, 120.0, 1920, 1080, 240, 78),
            Some((100, 100))
        );
        assert_eq!(drag.pos(), (100, 100));
    }

    #[test]
    fn drag_to_clamps_to_monitor_bounds_and_recovers_cleanly() {
        let mut drag = DragController::new(50, 50);
        drag.begin_drag(90.0, 90.0); // grab_offset = (40, 40)

        // Past top-left -> clamps to (0, 0)
        assert_eq!(
            drag.drag_to(10.0, 10.0, 1920, 1080, 240, 78),
            Some((0, 0))
        );
        // Still past top-left -> no change (None)
        assert_eq!(drag.drag_to(-50.0, -50.0, 1920, 1080, 240, 78), None);

        // Past bottom-right -> clamps to (1680, 1002)
        assert_eq!(
            drag.drag_to(5000.0, 5000.0, 1920, 1080, 240, 78),
            Some((1920 - 240, 1080 - 78))
        );

        // Moving back inside recovers exact cursor - grab_offset
        assert_eq!(
            drag.drag_to(540.0, 440.0, 1920, 1080, 240, 78),
            Some((500, 400))
        );
    }

    #[test]
    fn end_drag_snaps_near_edges_when_enabled() {
        let mut drag = DragController::new(12, 15);
        drag.begin_drag(22.0, 25.0);
        let pos = drag.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (14, 14));
        assert!(!drag.is_dragging());

        // Near bottom-right edge (within 18px of max_x=1680, max_y=1002)
        let mut drag_br = DragController::new(1670, 990);
        drag_br.begin_drag(1690.0, 1010.0);
        let pos_br = drag_br.end_drag(true, 14, 1920, 1080, 240, 78);
        assert_eq!(pos_br, (1680 - 14, 1002 - 14));
    }

    #[test]
    fn end_drag_respects_snap_disabled() {
        let mut drag = DragController::new(50, 50);
        drag.begin_drag(80.0, 80.0);
        assert_eq!(drag.drag_to(35.0, 35.0, 1920, 1080, 240, 78), Some((5, 5)));
        let pos = drag.end_drag(false, 14, 1920, 1080, 240, 78);
        assert_eq!(pos, (5, 5));
        assert!(!drag.is_dragging());
    }

    #[test]
    fn end_drag_skips_snap_on_tiny_screens() {
        let mut drag = DragController::new(5, 5);
        drag.begin_drag(5.0, 5.0);
        // max_x = 250 - 240 = 10 < 2 * 14 = 28 -> cannot snap cleanly to 14
        let pos = drag.end_drag(true, 14, 250, 100, 240, 78);
        assert_eq!(pos, (5, 5));
    }

    #[test]
    fn motion_ignored_when_not_dragging() {
        let mut drag = DragController::new(200, 300);
        assert_eq!(drag.drag_to(250.0, 350.0, 1920, 1080, 240, 78), None);
        assert_eq!(drag.pos(), (200, 300));
    }
}
