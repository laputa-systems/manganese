use std::time::{Duration, Instant};

pub(super) struct Repeat {
    delay: Duration,
    interval: Option<Duration>,
    held: Option<(u32, Instant)>,
}

impl Default for Repeat {
    fn default() -> Self {
        Self { delay: Duration::from_millis(500), interval: Some(Duration::from_millis(50)), held: None }
    }
}

impl Repeat {
    pub(super) fn configure(&mut self, rate: i32, delay: i32) {
        if rate < 0 || delay < 0 { return; }
        self.delay = Duration::from_millis(delay as u64);
        self.interval = (rate > 0).then(|| Duration::from_nanos(1_000_000_000u64.div_ceil(rate as u64)));
        if rate == 0 { self.stop(); }
    }

    pub(super) fn update(&mut self, key: u32, pressed: bool, now: Instant) {
        // Chromium's WaylandKeyboard excludes the evdev codes mapped to modifier DomCodes.
        if matches!(key, 29 | 42 | 54 | 56 | 58 | 69 | 70 | 97 | 100 | 125 | 126 | 464) { return; }
        if self.interval.is_none() { return; }
        if self.held.is_some_and(|(held, _)| key == held) {
            if !pressed { self.stop(); }
        } else if pressed {
            self.held = Some((key, now + self.delay));
        }
    }

    pub(super) fn stop(&mut self) { self.held = None; }

    pub(super) fn deadline(&self) -> Option<Instant> { self.held.map(|(_, at)| at) }

    pub(super) fn commit(&mut self, now: Instant) -> Option<u32> {
        let (key, deadline) = self.held?;
        if now < deadline { return None; }
        self.held = Some((key, now + self.interval?));
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fastest_protocol_rate_has_a_positive_deadline() {
        let mut repeat = Repeat::default();
        let now = Instant::now();
        repeat.configure(i32::MAX, 0);
        repeat.update(30, true, now);
        assert_eq!(repeat.commit(now), Some(30));
        assert_eq!(repeat.commit(now), None);
        assert_eq!(repeat.deadline(), Some(now + Duration::from_nanos(1)));
    }

    #[test]
    fn repeat_uses_the_latest_nonmodifier_until_release_or_focus_loss() {
        let mut repeat = Repeat::default();
        let start = Instant::now();
        let elapsed = |ms| start + Duration::from_millis(ms);
        repeat.configure(25, 600);
        repeat.update(30, true, start);
        repeat.update(42, true, elapsed(200));
        repeat.update(30, true, elapsed(250));
        assert_eq!(repeat.commit(elapsed(599)), None);
        assert_eq!(repeat.commit(elapsed(600)), Some(30));
        repeat.configure(-1, 0);
        assert_eq!(repeat.commit(elapsed(639)), None);
        assert_eq!(repeat.commit(elapsed(641)), Some(30));
        repeat.update(48, true, elapsed(700));
        repeat.update(30, false, elapsed(701));
        assert_eq!(repeat.commit(elapsed(1300)), Some(48));
        repeat.update(48, false, elapsed(1301));
        assert_eq!(repeat.deadline(), None);
        repeat.update(30, true, elapsed(1400));
        repeat.stop();
        assert_eq!(repeat.commit(elapsed(2200)), None);
        repeat.configure(0, 600);
        repeat.update(30, true, elapsed(2200));
        assert_eq!(repeat.deadline(), None);
    }
}
