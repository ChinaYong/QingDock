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
