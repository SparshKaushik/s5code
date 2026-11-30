//! The idle signal (web's `waitForIdle`): a stretch with no input while this window has focus.
//! A key or pointer press, the wheel or a gesture restarts it (web's `keydown`, `pointerdown`
//! and `wheel`; moving the pointer doesn't), and so does the window losing focus: input inside
//! another app never reaches us, so the wait starts over when the window comes back. The
//! browser panel's page takes its input through Rune, so typing there counts too.

use std::time::Duration;

use rune::time::Instant;

use crate::App;

pub struct Idle {
    since: Instant,
}

impl Idle {
    pub fn start() -> Idle {
        Idle { since: Instant::now() }
    }

    /// How long until `quiet` has passed without input, or `None` once it has.
    fn remaining_at(&mut self, background: bool, last_input: Option<Instant>, now: Instant, quiet: Duration) -> Option<Duration> {
        if background {
            self.since = now;
            return Some(quiet);
        }
        let from = last_input.map_or(self.since, |input| input.max(self.since));
        quiet.checked_sub(now.saturating_duration_since(from)).filter(|left| !left.is_zero())
    }

    pub fn remaining(&mut self, s: &App, quiet: Duration) -> Option<Duration> {
        self.remaining_at(s.ui.notify.background, rune::last_activity(), Instant::now(), quiet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_means_quiet_and_focused_for_the_whole_stretch() {
        let quiet = Duration::from_secs(30);
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut idle = Idle { since: start };
        assert_eq!(idle.remaining_at(false, None, at(10), quiet), Some(Duration::from_secs(20)));
        assert_eq!(idle.remaining_at(false, None, at(30), quiet), None);
        let mut idle = Idle { since: start };
        assert_eq!(idle.remaining_at(false, Some(at(20)), at(30), quiet), Some(Duration::from_secs(20)), "input restarts the wait");
        assert_eq!(idle.remaining_at(false, Some(at(20)), at(50), quiet), None);
        let mut idle = Idle { since: start };
        assert_eq!(idle.remaining_at(false, Some(start - Duration::from_secs(60)), at(5), quiet), Some(Duration::from_secs(25)), "input before the wait began");
        assert_eq!(idle.remaining_at(true, None, at(40), quiet), Some(quiet), "a window in the background is never idle");
        assert_eq!(idle.remaining_at(false, None, at(60), quiet), Some(Duration::from_secs(10)), "coming back starts over");
        assert_eq!(idle.remaining_at(false, None, at(70), quiet), None);
    }
}
