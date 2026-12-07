#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Ignore,
    Arm,
    Swallow,
    Capture,
    Replay,
}
#[derive(Debug, Default)]
pub struct Hold {
    start: Option<u64>,
    fired: bool,
}
impl Hold {
    #[cfg(windows)]
    pub fn waiting(&self) -> bool {
        self.start.is_some() && !self.fired
    }
    pub fn down(&mut self, now: u64) -> Effect {
        if self.start.is_some() {
            return Effect::Swallow;
        }
        self.start = Some(now);
        self.fired = false;
        Effect::Arm
    }
    pub fn tick(&mut self, now: u64, ms: u64) -> Effect {
        if self
            .start
            .is_some_and(|start| now.saturating_sub(start) >= ms)
            && !self.fired
        {
            self.fired = true;
            Effect::Capture
        } else {
            Effect::Ignore
        }
    }
    pub fn up(&mut self, now: u64, ms: u64) -> Effect {
        match self.start.take() {
            None => Effect::Ignore,
            Some(_) if self.fired => {
                self.fired = false;
                Effect::Swallow
            }
            Some(start) if now.saturating_sub(start) >= ms => Effect::Capture,
            Some(_) => Effect::Replay,
        }
    }
}
pub fn stationary(start: (i32, i32), end: (i32, i32)) -> bool {
    start.0.abs_diff(end.0) <= 10 && start.1.abs_diff(end.1) <= 10
}
#[cfg(test)]
mod tests {
    use super::{Effect::*, Hold};
    #[test]
    fn short_press_only_replays_without_a_pointer_drag() {
        assert!(super::stationary((-30, 0), (-26, 4)));
        assert!(!super::stationary((-30, 0), (-19, 4)));
        assert!(!super::stationary((i32::MIN, 0), (i32::MAX, 0)));
    }
    #[test]
    fn tap_is_replayed_once() {
        let mut h = Hold::default();
        assert_eq!(h.down(10), Arm);
        assert_eq!(h.down(11), Swallow);
        assert_eq!(h.tick(50, 100), Ignore);
        assert_eq!(h.up(79, 100), Replay);
        assert_eq!(h.up(80, 100), Ignore);
        assert_eq!(h.tick(600, 100), Ignore);
    }
    #[test]
    fn long_hold_latches_until_release() {
        let mut h = Hold::default();
        assert_eq!(h.down(10), Arm);
        assert_eq!(h.tick(110, 100), Capture);
        assert_eq!(h.tick(111, 100), Ignore);
        assert_eq!(h.up(170, 100), Swallow);
        assert_eq!(h.down(171), Arm);
        assert_eq!(h.up(271, 100), Capture);
    }
}
