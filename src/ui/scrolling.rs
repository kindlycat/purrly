//! How fast a list of emotes scrolls, which decides how much of them is loaded,
//! and even steps for a glide.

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

/// Evens out a glide, the scrolling after the fingers have left the trackpad.
///
/// macOS sometimes joins two steps of it into one, and a list that follows them
/// stands still in every other frame. This follows the glide [`Self::DELAY`]
/// late instead, when the next event is usually known, and shows in each frame
/// the position between the events around that time.
#[derive(Default)]
pub struct Glide {
    /// When the glide was at which distance from its start, the oldest first.
    /// At most one is older than the last frame.
    known: VecDeque<(f64, [f32; 2])>,
    /// The distance passed on so far.
    shown: [f32; 2],
}

impl Glide {
    /// About a frame of a 120 Hz display, the time between two events.
    const DELAY: f64 = 1.0 / 120.0;

    /// Adds a step that macOS made at `time`, in seconds.
    pub fn add(&mut self, step: [f32; 2], time: f64) {
        let (last, from) = match self.known.back() {
            Some(&last) => last,
            None => {
                self.known.push_back((time - Self::DELAY, self.shown));
                (time - Self::DELAY, self.shown)
            }
        };
        let to = [from[0] + step[0], from[1] + step[1]];
        if time > last {
            self.known.push_back((time, to));
        } else if let Some(last) = self.known.back_mut() {
            last.1 = to;
        }
    }

    /// The step to scroll by in the frame at `now`, in whole pixels of a display
    /// with that `scale`.
    pub fn step(&mut self, now: f64, scale: f32) -> [f32; 2] {
        let at = now - Self::DELAY;
        while self.known.get(1).is_some_and(|&(time, _)| time <= at) {
            self.known.pop_front();
        }
        let Some(&(from, start)) = self.known.front() else {
            return [0.0; 2];
        };
        let part = self.known.get(1).map_or(0.0, |&(to, _)| {
            ((at - from) / (to - from)).clamp(0.0, 1.0) as f32
        });
        let end = self.known.get(1).map_or(start, |&(_, end)| end);
        std::array::from_fn(|i| {
            let position = start[i] + (end[i] - start[i]) * part;
            let position = (position * scale).round() / scale;
            position - std::mem::replace(&mut self.shown[i], position)
        })
    }

    /// Whether all steps added so far have been passed on.
    pub fn caught_up(&self) -> bool {
        self.known.len() < 2
    }
}

#[cfg(test)]
mod tests {
    use super::{Glide, ScrollTrack, Scrolling};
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

    /// The steps shown in frames 1/120 s apart, for events of `(time in frames,
    /// step)`, each handled in the first frame after it.
    fn glide(events: &[(f64, f32)], frames: usize) -> (Glide, Vec<f32>) {
        let mut glide = Glide::default();
        let mut events = events.iter().peekable();
        let shown = (0..frames)
            .map(|frame| {
                while let Some((time, step)) = events.next_if(|(time, _)| *time <= frame as f64) {
                    glide.add([0.0, *step], time / 120.0);
                }
                glide.step(frame as f64 / 120.0, 2.0)[1]
            })
            .collect();
        (glide, shown)
    }

    #[test]
    fn joined_steps_of_a_glide_are_spread_out() {
        // Every second event is joined with the one before it.
        let events: Vec<_> = (0..10)
            .map(|i| (i as f64 * 2.0 + 0.9, if i == 0 { 18.0 } else { 36.0 }))
            .collect();
        let (glide, shown) = glide(&events, 24);
        assert!(glide.caught_up());
        assert_eq!(shown.iter().sum::<f32>(), 18.0 + 9.0 * 36.0);
        // No frame stands still, and none takes both steps at once.
        for step in &shown[2..19] {
            assert!((9.0..=27.0).contains(step), "{shown:?}");
        }
    }

    #[test]
    fn an_even_glide_stays_even() {
        let events: Vec<_> = (0..20).map(|i| (i as f64 + 0.5, -10.0)).collect();
        let (glide, shown) = glide(&events, 24);
        assert!(glide.caught_up());
        assert_eq!(shown.iter().sum::<f32>(), -200.0);
        assert!(shown[2..20].iter().all(|&step| step == -10.0), "{shown:?}");
    }

    #[test]
    fn a_glide_scrolls_by_whole_pixels() {
        let events: Vec<_> = (0..9).map(|i| (i as f64 + 0.3, 1.0)).collect();
        let (_, shown) = glide(&events, 12);
        assert_eq!(shown.iter().sum::<f32>(), 9.0);
        assert!(shown.iter().all(|step| (step * 2.0).fract() == 0.0));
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
