//! Pure single-click semantics for actual Super Panel rows.
//!
//! The window host supplies a confirmed hit (including the row rectangle, not
//! just the nearest ListBox index), screen coordinates, and native thresholds.
//! It must revalidate the returned key after native dispatch before executing.
type Point = (i32, i32);
type Offsets = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowKey {
    /// Changes whenever the Pick session itself is replaced or dismissed.
    pub session: u64,
    /// Changes whenever this panel's rendered row identities are replaced.
    pub generation: u64,
    pub index: usize,
}

#[derive(Clone, Copy, Debug)]
struct ButtonDown {
    row: RowKey,
    point: Point,
    tick: u32,
}

#[derive(Debug, Default)]
pub struct Gesture {
    down: Option<ButtonDown>,
    accepted: Option<ButtonDown>,
}

impl Gesture {
    pub fn down(&mut self, hit: Option<RowKey>, point: Point, tick_ms: u32) {
        self.down = hit.map(|row| ButtonDown {
            row,
            point,
            tick: tick_ms,
        });
    }

    pub fn is_pressed(&self) -> bool {
        self.down.is_some()
    }

    /// Cancel the outstanding click, preserving the recent double-click latch
    /// even if activating the first click caused a panel refresh or dismissal.
    pub fn cancel(&mut self) {
        self.down = None;
    }

    /// Windows can send a DBLCLK instead of the second LBUTTONDOWN.
    pub fn double_down(&mut self) {
        self.down = None;
        self.accepted = None; // That native event already consumed the pair.
    }

    pub fn moved(&mut self, point: Point, drag_max: Offsets) {
        if self
            .down
            .is_some_and(|press| !near(press.point, point, drag_max))
        {
            self.cancel();
        }
    }

    pub fn up(
        &mut self,
        hit: Option<RowKey>,
        point: Point,
        tick_ms: u32,
        drag_max: Offsets,
        double_click_ms: u32,
        double_click_max: Offsets,
    ) -> Option<RowKey> {
        let press = self.down.take()?;
        // A click has to end on the very same row from the same Pick session and
        // rendered generation, even when the row index or label happens to be reused.
        if hit != Some(press.row)
            || !near(press.point, point, drag_max)
            || tick_ms.wrapping_sub(press.tick) > i32::MAX as u32
        {
            return None;
        }

        // The fallback also covers list classes where a second WM_LBUTTONDOWN
        // arrives instead of WM_LBUTTONDBLCLK. Compare screen location rather
        // than row ID: the first click may have changed what's below the mouse.
        if double_click_ms != 0
            && self.accepted.is_some_and(|first| {
                press.tick.wrapping_sub(first.tick) <= double_click_ms
                    && near(first.point, press.point, double_click_max)
            })
        {
            self.accepted = None;
            return None;
        }
        self.accepted = Some(press);
        Some(press.row)
    }
}

fn near(a: Point, b: Point, max: Offsets) -> bool {
    a.0.abs_diff(b.0) <= max.0.unsigned_abs() && a.1.abs_diff(b.1) <= max.1.unsigned_abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: RowKey = RowKey {
        session: 1,
        generation: 4,
        index: 2,
    };
    const OTHER_ROW: RowKey = RowKey {
        session: 1,
        generation: 4,
        index: 3,
    };
    const REPLACED: RowKey = RowKey {
        session: 1,
        generation: 5,
        index: 2,
    };
    const NEXT_SESSION: RowKey = RowKey {
        session: 2,
        generation: 4,
        index: 2,
    };
    const A: Point = (-120, 41);
    const DRAG: Offsets = (4, 4);
    const DOUBLE: Offsets = (2, 2);

    fn up(g: &mut Gesture, hit: Option<RowKey>, point: Point, tick: u32) -> Option<RowKey> {
        g.up(hit, point, tick, DRAG, 500, DOUBLE)
    }

    #[test]
    fn activates_a_real_row_once() {
        let mut g = Gesture::default();
        assert!(!g.is_pressed());
        g.down(Some(ROW), A, 15);
        assert!(g.is_pressed());
        g.moved((-121, 42), DRAG);
        assert!(g.is_pressed());
        assert_eq!(up(&mut g, Some(ROW), (-121, 42), 45), Some(ROW));
        assert!(!g.is_pressed());
        assert_eq!(up(&mut g, Some(ROW), A, 46), None);
    }

    #[test]
    fn blank_and_cross_row_clicks_do_not_activate() {
        let mut g = Gesture::default();
        for (a, b) in [
            (None, Some(ROW)),
            (Some(ROW), None),
            (Some(ROW), Some(OTHER_ROW)),
        ] {
            g.down(a, A, 20);
            assert_eq!(up(&mut g, b, A, 21), None);
        }
        g.down(Some(ROW), A, 20);
        assert_eq!(up(&mut g, Some(REPLACED), A, 21), None);
    }

    #[test]
    fn cross_session_release_never_activates_and_allows_fresh_click() {
        let mut g = Gesture::default();
        g.down(Some(ROW), A, 20);
        assert_eq!(up(&mut g, Some(NEXT_SESSION), A, 30), None);
        assert!(!g.is_pressed());
        // The rejected release must not latch double-click suppression for a fresh click.
        g.down(Some(NEXT_SESSION), A, 50);
        assert_eq!(up(&mut g, Some(NEXT_SESSION), A, 60), Some(NEXT_SESSION));
    }

    #[test]
    fn drag_cancels_even_if_pointer_returns_before_release() {
        let mut g = Gesture::default();
        g.down(Some(ROW), A, 15);
        g.moved((-126, 40), DRAG);
        g.moved(A, DRAG);
        assert_eq!(up(&mut g, Some(ROW), A, 40), None);
        g.down(Some(ROW), A, 50);
        assert_eq!(up(&mut g, Some(ROW), (i32::MAX, 41), 70), None);
    }

    #[test]
    fn layout_or_capture_loss_cancels_an_armed_click() {
        let mut g = Gesture::default();
        g.down(Some(ROW), A, 15);
        g.cancel();
        assert_eq!(up(&mut g, Some(ROW), A, 40), None);
    }

    #[test]
    fn native_double_click_has_no_second_activation() {
        let mut g = Gesture::default();
        g.down(Some(ROW), A, 10);
        assert_eq!(up(&mut g, Some(ROW), A, 20), Some(ROW));
        g.double_down();
        assert_eq!(up(&mut g, Some(ROW), A, 50), None);
        g.down(Some(ROW), A, 70);
        assert_eq!(up(&mut g, Some(ROW), A, 90), Some(ROW));
    }

    #[test]
    fn fallback_suppresses_second_click_even_if_rows_changed_and_tick_wrapped() {
        let mut g = Gesture::default();
        g.down(Some(ROW), A, u32::MAX - 10);
        assert_eq!(up(&mut g, Some(ROW), A, u32::MAX - 2), Some(ROW));
        g.cancel(); // The first activation repainted or dismissed its panel.
        g.down(Some(REPLACED), (-121, 42), 6);
        assert_eq!(up(&mut g, Some(REPLACED), (-121, 42), 20), None);

        g.down(Some(REPLACED), A, 40);
        assert_eq!(up(&mut g, Some(REPLACED), A, 50), Some(REPLACED));
        g.down(Some(OTHER_ROW), (-120, 75), 70);
        assert_eq!(up(&mut g, Some(OTHER_ROW), (-120, 75), 90), Some(OTHER_ROW));
    }
}
