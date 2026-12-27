//! The effects that BetterTTV and FrankerFaceZ codes such as `w!` and `ffzX`
//! have on the emote next to them.

use serde::{Deserialize, Serialize};

/// A set of effects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Effects(u32);

impl Effects {
    pub const FLIP_X: Self = Self(1);
    pub const FLIP_Y: Self = Self(1 << 1);
    /// Twice as wide, as FrankerFaceZ draws it.
    pub const WIDE: Self = Self(1 << 2);
    /// Four times as wide as high, as BetterTTV draws it.
    pub const EXTRA_WIDE: Self = Self(1 << 3);
    pub const TURN_LEFT: Self = Self(1 << 4);
    pub const TURN_RIGHT: Self = Self(1 << 5);
    pub const CURSED: Self = Self(1 << 6);
    pub const RED: Self = Self(1 << 7);
    pub const PARTY: Self = Self(1 << 8);
    pub const RAINBOW: Self = Self(1 << 9);
    /// BetterTTV's.
    pub const SHAKE: Self = Self(1 << 10);
    /// FrankerFaceZ's, which is five times as fast.
    pub const FAST_SHAKE: Self = Self(1 << 11);
    pub const SPIN: Self = Self(1 << 12);
    pub const SLIDE: Self = Self(1 << 13);
    pub const ARRIVE: Self = Self(1 << 14);
    pub const LEAVE: Self = Self(1 << 15);
    pub const JAM: Self = Self(1 << 16);
    pub const BOUNCE: Self = Self(1 << 17);
    /// No gap to the emote before.
    pub const JOINED: Self = Self(1 << 18);

    const ALL: u32 = (1 << 19) - 1;

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub fn from_bits(bits: u32) -> Self {
        Self(bits & Self::ALL)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether all of `other` are among these.
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl std::ops::BitOr for Effects {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for Effects {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// What a code does that is listed among the emotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectCode {
    pub effects: Effects,
    /// Whether it is written before the emote, not after it.
    pub before: bool,
    /// Whether it only works for subscribers of FrankerFaceZ (see
    /// [`super::ffz::subscribers`]).
    pub paid: bool,
}

/// What BetterTTV's `code` does. Its API only tells that it is an effect.
pub(super) fn bttv(code: &str) -> Option<EffectCode> {
    let effects = match code {
        "w!" => Effects::EXTRA_WIDE,
        "h!" => Effects::FLIP_X,
        "v!" => Effects::FLIP_Y,
        "z!" => Effects::JOINED,
        "c!" => Effects::CURSED,
        "l!" => Effects::TURN_LEFT,
        "r!" => Effects::TURN_RIGHT,
        "p!" => Effects::PARTY,
        "s!" => Effects::SHAKE,
        _ => return None,
    };
    Some(EffectCode {
        effects,
        before: true,
        paid: false,
    })
}

/// What a FrankerFaceZ code does with these `modifier_flags`; `None` if that is
/// nothing known.
pub(super) fn ffz(flags: u32, paid: bool) -> Option<EffectCode> {
    const FLAGS: [(u32, Effects); 14] = [
        (1 << 1, Effects::FLIP_X),
        (1 << 2, Effects::FLIP_Y),
        (1 << 3, Effects::WIDE),
        (1 << 4, Effects::SLIDE),
        (1 << 5, Effects::ARRIVE),
        (1 << 6, Effects::LEAVE),
        (1 << 7, Effects::SPIN),
        (1 << 8, Effects::TURN_RIGHT),
        (1 << 11, Effects::RAINBOW),
        (1 << 12, Effects::RED),
        (1 << 13, Effects::FAST_SHAKE),
        (1 << 14, Effects::CURSED),
        (1 << 15, Effects::JAM),
        (1 << 16, Effects::BOUNCE),
    ];
    let mut effects = Effects::default();
    for (flag, effect) in FLAGS {
        if flags & flag != 0 {
            effects |= effect;
        }
    }
    (!effects.is_empty()).then_some(EffectCode {
        effects,
        before: false,
        paid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_of_both_services_are_known() {
        for code in ["w!", "h!", "v!", "z!", "c!", "l!", "r!", "p!", "s!"] {
            assert!(bttv(code).is_some_and(|code| code.before && !code.paid));
        }
        assert_eq!(bttv("x!"), None);

        let of = |flags| ffz(flags, true).map(|code| code.effects);
        // ffzX, ffzW and ffzHyper. The first bit only hides the code.
        assert_eq!(of(3), Some(Effects::FLIP_X));
        assert_eq!(of(9), Some(Effects::WIDE));
        assert_eq!(of(12289), Some(Effects::RED | Effects::FAST_SHAKE));
        assert_eq!(of(1), None);
    }
}
