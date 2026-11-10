//! Long press on a tile or list entry: OK (or a click) held down opens the start options
//! instead of starting right away. A short press still starts as before, on release.
//!
//! The press is followed per frame: `Hold::update` gets whether OK is still held and what
//! is selected now (moving the selection away cancels it).

use std::time::{Duration, Instant};

/// How long OK must be held for the start options.
pub const LONG_PRESS: Duration = Duration::from_millis(650);
/// From when on the press shows its progress (a quick press shows nothing).
pub const SHOW_AFTER: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq)]
pub struct Hold<T> {
    target: T,
    since: Instant,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome<T> {
    /// Still held: how far (0 … 1).
    Holding(f32),
    /// Released before `LONG_PRESS`: start as usual.
    Short(T),
    /// Held long enough: show the start options.
    Long(T),
    /// The selection moved away (or the target is gone): nothing happens.
    Cancelled,
}

impl<T: PartialEq + Clone> Hold<T> {
    pub fn new(target: T, now: Instant) -> Self {
        Self { target, since: now }
    }

    /// `held`: OK / the mouse button is still down; `current`: what is selected now.
    pub fn update(&self, held: bool, current: Option<&T>, now: Instant) -> Outcome<T> {
        if current != Some(&self.target) {
            return Outcome::Cancelled;
        }
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed >= LONG_PRESS {
            Outcome::Long(self.target.clone())
        } else if !held {
            Outcome::Short(self.target.clone())
        } else {
            Outcome::Holding(elapsed.as_secs_f32() / LONG_PRESS.as_secs_f32())
        }
    }
}

/// How much of the progress to draw (0 while it is still a quick press).
pub fn shown_progress(progress: f32) -> f32 {
    let start = SHOW_AFTER.as_secs_f32() / LONG_PRESS.as_secs_f32();
    ((progress - start) / (1.0 - start)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn short_press_starts_on_release() {
        let t0 = Instant::now();
        let hold = Hold::new(3, t0);
        assert!(matches!(
            hold.update(true, Some(&3), t0 + ms(100)),
            Outcome::Holding(_)
        ));
        assert_eq!(
            hold.update(false, Some(&3), t0 + ms(200)),
            Outcome::Short(3)
        );
    }

    #[test]
    fn long_press_fires_while_still_held() {
        let t0 = Instant::now();
        let hold = Hold::new("a", t0);
        assert_eq!(
            hold.update(true, Some(&"a"), t0 + LONG_PRESS),
            Outcome::Long("a")
        );
        // A late release (the frame came late) is still a long press.
        assert_eq!(
            hold.update(false, Some(&"a"), t0 + LONG_PRESS + ms(50)),
            Outcome::Long("a")
        );
    }

    #[test]
    fn moving_away_cancels() {
        let t0 = Instant::now();
        let hold = Hold::new(1, t0);
        assert_eq!(
            hold.update(true, Some(&2), t0 + ms(100)),
            Outcome::Cancelled
        );
        assert_eq!(hold.update(false, None, t0 + ms(100)), Outcome::Cancelled);
        assert_eq!(
            hold.update(true, Some(&2), t0 + ms(900)),
            Outcome::Cancelled
        );
    }

    #[test]
    fn progress_shows_only_after_a_moment() {
        assert_eq!(shown_progress(0.1), 0.0);
        assert_eq!(shown_progress(1.0), 1.0);
        assert!(shown_progress(0.6) > 0.0 && shown_progress(0.6) < 1.0);
    }
}
