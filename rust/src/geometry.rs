/// Fit an anchored window length to a monitor work interval in screen pixels.
pub fn fit_axis(origin: i32, length: i32, start: i32, end: i32) -> (i32, i32) {
    let span = end.saturating_sub(start);
    if span <= 0 {
        return (origin, length.max(1));
    }
    let size = length.clamp(1, span);
    (origin.clamp(start, end - size), size)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grows_no_larger_than_reduced_work_area() {
        // Example: 150% scaling requested 840px, taskbar leaves 680px.
        assert_eq!(fit_axis(52, 840, 0, 680), (0, 680));
        assert_eq!(fit_axis(610, 220, 0, 680), (460, 220));
    }
    #[test]
    fn accepts_negative_monitor_coordinates() {
        assert_eq!(fit_axis(-650, 750, -1920, -48), (-798, 750));
        assert_eq!(fit_axis(-2050, 640, -1920, -48), (-1920, 640));
        assert_eq!(fit_axis(-1200, 640, -1920, -48), (-1200, 640));
    }
    #[test]
    fn preserves_size_and_point_without_available_geometry() {
        assert_eq!(fit_axis(37, 200, 0, 0), (37, 200));
    }
}

/// Keep a focused item visible in a vertically scrolled client area. If
/// the item is taller than the viewport, favor its leading edge.
pub fn reveal_scroll_y(offset: i32, viewport: i32, top: i32, bottom: i32, max: i32) -> i32 {
    let delta = if top < 0 || bottom.saturating_sub(top) > viewport {
        top
    } else {
        bottom.saturating_sub(viewport).max(0)
    };
    offset.saturating_add(delta).clamp(0, max.max(0))
}

#[cfg(test)]
mod scroll_tests {
    use super::reveal_scroll_y;

    #[test]
    fn scrolls_only_far_enough_to_reveal_a_field() {
        assert_eq!(reveal_scroll_y(0, 260, 322, 350, 101), 90);
        assert_eq!(reveal_scroll_y(90, 260, 232, 260, 101), 90);
        assert_eq!(reveal_scroll_y(90, 260, -18, 2, 101), 72);
        assert_eq!(reveal_scroll_y(101, 260, 255, 283, 101), 101);
        assert_eq!(reveal_scroll_y(40, 80, 15, 120, 250), 55);
    }
}
