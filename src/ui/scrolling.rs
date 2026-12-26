//! How fast a list of emotes scrolls, which decides how much of them is loaded.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::images::decoded;

/// How a list with emotes scrolls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scrolling {
    /// It rests: everything in view, the openings first.
    No,
    /// The openings of animations, and the rest of them one after another.
    Slow,
    /// Only the openings, for the time an image stays in view.
    Fast(Duration),
}

impl Scrolling {
    /// How a list of `height` pixels scrolls at `speed` pixels a second.
    ///
    /// The faster it is, the less of an animation is worth decoding, and none if
    /// the emote only flies past.
    pub fn at_speed(speed: f32, height: f32) -> Self {
        /// In view for less than this, in seconds, only openings are decoded.
        const FAST: f32 = 0.56;
        const FLIES_PAST: f32 = 0.14;
        /// Time to spare, because a scroll slows down.
        const SPARE: f32 = 1.5;
        let in_view = height / speed.max(1.0);
        if in_view >= FAST {
            Self::Slow
        } else if in_view < FLIES_PAST {
            Self::Fast(Duration::ZERO)
        } else {
            Self::Fast(Duration::from_secs_f32(SPARE * in_view).min(decoded::OPENING))
        }
    }

    /// How much of an animation is decoded at first, and how many may be decoded
    /// whole at once.
    pub fn limits(self) -> (Duration, usize) {
        match self {
            Self::No => (decoded::OPENING, usize::MAX),
            Self::Slow => (decoded::OPENING, decoded::SCROLLING_LOADS),
            Self::Fast(in_view) => (in_view, 0),
        }
    }
}

/// The scroll positions of about the last [`Self::WINDOW`]. The speed is their
/// average, because the time between two redraws says little about it: images
/// that arrive cause some too, and a mouse wheel moves in jumps.
#[derive(Default)]
pub struct ScrollTrack {
    /// When each position was reached, the oldest first.
    moves: VecDeque<(Instant, f32)>,
}

impl ScrollTrack {
    const WINDOW: Duration = Duration::from_millis(100);

    /// Adds the position `y` at `now`, and tells whether that is a scroll.
    pub fn moved_to(&mut self, y: f32, now: Instant) -> bool {
        if self.moves.back().is_some_and(|&(_, last)| last == y) {
            return false;
        }
        self.moves.push_back((now, y));
        // A move after a pause is measured from before the pause.
        while self.moves.len() > 2 && now.duration_since(self.moves[0].0) > Self::WINDOW {
            self.moves.pop_front();
        }
        self.moves.len() > 1
    }

    /// Adds a move by `delta` at `now`.
    pub fn moved_by(&mut self, delta: f32, now: Instant) {
        let y = self.moves.back().map_or(0.0, |&(_, last)| last);
        self.moved_to(y + delta, now);
    }

    /// The speed in pixels a second, in either direction.
    pub fn speed(&self) -> f32 {
        // No shorter than a frame of a fast display.
        const SHORTEST: f32 = 0.008;
        let (Some((start, _)), Some((end, _))) = (self.moves.front(), self.moves.back()) else {
            return 0.0;
        };
        let positions = self.moves.iter().map(|&(_, y)| y);
        let distance: f32 = positions
            .clone()
            .zip(positions.skip(1))
            .map(|(from, to)| (to - from).abs())
            .sum();
        distance / end.duration_since(*start).as_secs_f32().max(SHORTEST)
    }
}

#[cfg(test)]
mod tests {
    use super::{ScrollTrack, Scrolling};
    use std::time::{Duration, Instant};

    #[test]
    fn the_scroll_speed_is_an_average() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut track = ScrollTrack::default();
        assert!(!track.moved_to(0.0, at(0)));
        assert_eq!(track.speed(), 0.0);
        // One notch of a mouse wheel after a pause.
        assert!(track.moved_to(-100.0, at(1000)));
        assert_eq!(track.speed(), 100.0);

        // 1000 pixels a second, but every other redraw comes late.
        let mut y = -100.0;
        for i in 1..=20 {
            y -= 16.0;
            assert!(track.moved_to(y, at(1000 + i * 16 + i % 2 * 10)));
            assert!(!track.moved_to(y, at(1000 + i * 16 + i % 2 * 10 + 3)));
            if i > 6 {
                assert!(
                    (850.0..1150.0).contains(&track.speed()),
                    "{}",
                    track.speed()
                );
            }
        }
        // Back up, as fast.
        assert!(track.moved_to(y + 16.0, at(1336)));
        assert!((850.0..1150.0).contains(&track.speed()));

        let mut track = ScrollTrack::default();
        track.moved_to(0.0, start);
        track.moved_to(5.0, start);
        assert!(track.speed().is_finite());
    }

    #[test]
    fn moves_add_up() {
        let start = Instant::now();
        let mut track = ScrollTrack::default();
        for i in 0..=10 {
            track.moved_by(-20.0, start + Duration::from_millis(i * 10));
        }
        assert!(
            (1900.0..2100.0).contains(&track.speed()),
            "{}",
            track.speed()
        );
    }

    #[test]
    fn less_is_decoded_the_faster_it_scrolls() {
        let opening = crate::images::decoded::OPENING;
        assert_eq!(Scrolling::at_speed(400.0, 280.0), Scrolling::Slow);
        assert_eq!(Scrolling::at_speed(510.0, 280.0), Scrolling::Fast(opening));
        let Scrolling::Fast(length) = Scrolling::at_speed(1500.0, 280.0) else {
            panic!("not fast");
        };
        assert!(length > Duration::ZERO && length < Duration::from_millis(400));
        let flies_past = Scrolling::Fast(Duration::ZERO);
        assert_eq!(Scrolling::at_speed(3000.0, 280.0), flies_past);
        // An emote stays longer in a taller list.
        assert_eq!(Scrolling::at_speed(1500.0, 900.0), Scrolling::Slow);
    }
}
