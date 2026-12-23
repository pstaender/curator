//! The picture viewer's slideshow (`slideshow` of each home screen): order, stepping,
//! timing, transitions and the "Ken Burns" zoom. Pure, so it is tested without a display;
//! the viewer (`ui::PictureView`) draws with it.

use std::time::Duration;

use crate::config::SlideTransition;

/// How long a transition between two pictures takes.
pub fn transition_time(transition: SlideTransition) -> Duration {
    match transition {
        SlideTransition::None => Duration::ZERO,
        SlideTransition::Fade => Duration::from_millis(900),
        SlideTransition::Slide => Duration::from_millis(700),
    }
}

/// Ken Burns: the zoom goes from 1 to this (or back) while a picture is shown.
pub const KEN_BURNS_ZOOM: f32 = 1.15;
/// Ken Burns without a timer: the movement takes this long, then the picture stays.
pub const KEN_BURNS_BY_HAND: Duration = Duration::from_secs(15);

/// The order the pictures are shown in (indexes of `0..count`): from `start` on, in their
/// order, or `start` first and the others shuffled (`seed` > 0).
pub fn order(count: usize, start: usize, shuffle: bool, seed: u64) -> Vec<usize> {
    if !shuffle {
        return (0..count).collect();
    }
    let mut rest: Vec<usize> = (0..count).filter(|&i| i != start).collect();
    // xorshift64*: enough for a picture order (no dependency for this).
    let mut state = seed.max(1);
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };
    for i in (1..rest.len()).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        rest.swap(i, j);
    }
    let mut all = Vec::with_capacity(count);
    if start < count {
        all.push(start);
    }
    all.extend(rest);
    all
}

/// One step from position `pos` of `len` (`forward` or back): `None` at the end (or the
/// start) unless `endless`, which goes around.
pub fn step(pos: usize, len: usize, forward: bool, endless: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match (forward, endless) {
        (true, _) if pos + 1 < len => Some(pos + 1),
        (true, true) => Some(0),
        (false, _) if pos > 0 => Some(pos - 1),
        (false, true) => Some(len - 1),
        _ => None,
    }
}

/// Is the next picture due (shown for `shown`, timer `interval_secs`, 0 = by hand)? The
/// transition into the picture doesn't count as showing it.
pub fn due(shown: Duration, interval_secs: u32, transition: SlideTransition) -> bool {
    interval_secs > 0
        && shown >= Duration::from_secs(u64::from(interval_secs)) + transition_time(transition)
}

/// How far a transition is (0 … 1, eased), `elapsed` since the new picture appeared.
pub fn progress(elapsed: Duration, transition: SlideTransition) -> f32 {
    let total = transition_time(transition);
    if total.is_zero() {
        return 1.0;
    }
    let t = (elapsed.as_secs_f32() / total.as_secs_f32()).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t) // smoothstep
}

/// The Ken Burns movement of the picture at `index` (file index: the same picture always
/// moves the same way), `t` from 0 to 1 over its time: zoom (≥ 1) and the shift of the
/// picture's center in parts of its half size, so the zoomed picture never shows its edge
/// where it covered the screen before.
pub fn ken_burns(index: usize, t: f32) -> (f32, [f32; 2]) {
    const DIRECTIONS: [[f32; 2]; 8] = [
        [1.0, 0.0],
        [-1.0, 0.0],
        [0.0, 1.0],
        [0.0, -1.0],
        [0.7, 0.7],
        [-0.7, -0.7],
        [0.7, -0.7],
        [-0.7, 0.7],
    ];
    let t = t.clamp(0.0, 1.0);
    let zoom = if index.is_multiple_of(2) {
        1.0 + (KEN_BURNS_ZOOM - 1.0) * t
    } else {
        KEN_BURNS_ZOOM - (KEN_BURNS_ZOOM - 1.0) * t
    };
    let [dx, dy] = DIRECTIONS[(index * 5 + 3) % DIRECTIONS.len()];
    // From one side to the other, at most as far as the zoom leaves room.
    let room = zoom - 1.0;
    let along = 2.0 * t - 1.0;
    (zoom, [dx * along * room, dy * along * room])
}

/// How long the Ken Burns movement of one picture takes.
pub fn ken_burns_time(interval_secs: u32, transition: SlideTransition) -> Duration {
    if interval_secs == 0 {
        KEN_BURNS_BY_HAND
    } else {
        // Until the next picture has fully replaced it.
        Duration::from_secs(u64::from(interval_secs)) + 2 * transition_time(transition)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_in_sequence_or_shuffled_with_the_start_first() {
        assert_eq!(order(4, 2, false, 7), [0, 1, 2, 3]);
        for seed in [0, 1, 42, u64::MAX] {
            let o = order(10, 3, true, seed);
            assert_eq!(o[0], 3);
            let mut sorted = o.clone();
            sorted.sort();
            assert_eq!(sorted, (0..10).collect::<Vec<_>>(), "every picture once");
        }
        assert_ne!(order(10, 0, true, 1), order(10, 0, true, 2));
        assert!(order(0, 0, true, 1).is_empty());
        assert_eq!(order(1, 0, true, 1), [0]);
    }

    #[test]
    fn steps_stop_at_the_ends_unless_endless() {
        assert_eq!(step(0, 3, true, false), Some(1));
        assert_eq!(step(2, 3, true, false), None);
        assert_eq!(step(2, 3, true, true), Some(0));
        assert_eq!(step(0, 3, false, false), None);
        assert_eq!(step(0, 3, false, true), Some(2));
        assert_eq!(step(1, 3, false, false), Some(0));
        assert_eq!(step(0, 1, true, true), Some(0));
        assert_eq!(step(0, 0, true, true), None);
    }

    #[test]
    fn timer_counts_after_the_transition() {
        let s = Duration::from_secs;
        assert!(!due(s(100), 0, SlideTransition::None), "by hand: never");
        assert!(!due(s(4), 5, SlideTransition::None));
        assert!(due(s(5), 5, SlideTransition::None));
        assert!(!due(s(5), 5, SlideTransition::Fade));
        assert!(due(s(6), 5, SlideTransition::Fade));
    }

    #[test]
    fn transitions_progress_from_0_to_1() {
        let ms = Duration::from_millis;
        assert_eq!(progress(ms(0), SlideTransition::None), 1.0);
        assert_eq!(progress(ms(0), SlideTransition::Fade), 0.0);
        let half = progress(ms(450), SlideTransition::Fade);
        assert!((half - 0.5).abs() < 0.01);
        assert_eq!(progress(ms(5000), SlideTransition::Slide), 1.0);
    }

    #[test]
    fn ken_burns_stays_inside_the_zoomed_picture() {
        for index in 0..16 {
            for step in 0..=10 {
                let t = step as f32 / 10.0;
                let (zoom, [dx, dy]) = ken_burns(index, t);
                assert!((1.0..=KEN_BURNS_ZOOM + 1e-6).contains(&zoom));
                // The shift never uncovers more than the zoom added.
                assert!(dx.abs() <= zoom - 1.0 + 1e-6 && dy.abs() <= zoom - 1.0 + 1e-6);
            }
        }
        // Zooming in and out by turns; the same picture moves the same way.
        assert!(ken_burns(0, 1.0).0 > ken_burns(0, 0.0).0);
        assert!(ken_burns(1, 1.0).0 < ken_burns(1, 0.0).0);
        assert_eq!(ken_burns(4, 0.3), ken_burns(4, 0.3));
        assert_eq!(ken_burns_time(0, SlideTransition::Fade), KEN_BURNS_BY_HAND);
        assert_eq!(
            ken_burns_time(5, SlideTransition::None),
            Duration::from_secs(5)
        );
    }
}
