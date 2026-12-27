//! How the dabs of one stroke differ from each other: by chance, and by how hard the pen is pressed.

use glam::Vec2;
use serde::{Deserialize, Serialize};

use crate::random::{random, random_signed};

/// The lightest touch still paints dabs of this share of the size.
const SMALLEST: f32 = 0.05;

/// The shares are from 0 (none) to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Dynamics {
    /// How much smaller a dab may be.
    pub size_jitter: f32,
    /// How much weaker a dab may be.
    pub opacity_jitter: f32,
    /// How far a dab may be turned; 1 is half a turn either way.
    pub angle_jitter: f32,
    /// How far a dab may be moved to each side, in diameters.
    pub scatter: f32,
    pub pressure_sizes: bool,
    pub pressure_fades: bool,
}

/// What makes one dab different.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Variation {
    /// Share of the brush's size.
    pub size: f32,
    pub opacity: f32,
    /// In radians.
    pub turn: f32,
    /// In diameters of the brush.
    pub offset: Vec2,
}

impl Dynamics {
    /// The share of the brush's size that remains at a pressure from 0 to 1.
    pub fn size_at(&self, pressure: f32) -> f32 {
        if self.pressure_sizes { pressure.clamp(SMALLEST, 1.0) } else { 1.0 }
    }

    /// `number`: of the dab within its stroke. The same seed gives the same stroke.
    pub fn vary(&self, seed: u64, number: u64, pressure: f32) -> Variation {
        let (up_to, either_way) = (|stream| random(seed, number, stream), |stream| random_signed(seed, number, stream));
        let pressed = if self.pressure_fades { pressure.clamp(0.0, 1.0) } else { 1.0 };
        let size = self.size_at(pressure);
        Variation {
            size: size * (1.0 - self.size_jitter * up_to(0)).max(SMALLEST),
            opacity: pressed * (1.0 - self.opacity_jitter * up_to(1)),
            turn: self.angle_jitter * either_way(2) * std::f32::consts::PI,
            offset: Vec2::new(either_way(3), either_way(4)) * self.scatter * size,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Dynamics = Dynamics {
        size_jitter: 0.5,
        opacity_jitter: 0.4,
        angle_jitter: 0.25,
        scatter: 2.0,
        pressure_sizes: false,
        pressure_fades: false,
    };

    #[test]
    fn a_seed_gives_the_same_dabs_every_time_and_another_one_others() {
        let stroke = |seed| (0..100).map(|number| ALL.vary(seed, number, 1.0)).collect::<Vec<_>>();
        assert_eq!(stroke(5), stroke(5));
        assert_ne!(stroke(5), stroke(6));
        assert_eq!(ALL.vary(5, 70, 1.0), stroke(5)[70], "whatever came before");
    }

    #[test]
    fn jitter_stays_within_its_limits_and_uses_them() {
        let dabs: Vec<_> = (0..1000).map(|number| ALL.vary(1, number, 1.0)).collect();
        let range = |value: fn(&Variation) -> f32| {
            dabs.iter().map(value).fold((f32::MAX, f32::MIN), |(low, high), v| (low.min(v), high.max(v)))
        };
        let quarter = std::f32::consts::FRAC_PI_4;
        for ((low, high), (from, to)) in [
            (range(|dab| dab.size), (0.5, 1.0)),
            (range(|dab| dab.opacity), (0.6, 1.0)),
            (range(|dab| dab.turn), (-quarter, quarter)),
            (range(|dab| dab.offset.x), (-2.0, 2.0)),
            (range(|dab| dab.offset.y), (-2.0, 2.0)),
        ] {
            let slack = (to - from) * 0.02;
            assert!(low >= from && low < from + slack && high <= to && high > to - slack, "{low} to {high}");
        }
        let plain = Variation { size: 1.0, opacity: 1.0, turn: 0.0, offset: Vec2::ZERO };
        assert_eq!(Dynamics::default().vary(1, 2, 0.3), plain);
    }

    #[test]
    fn pressure_makes_dabs_larger_and_stronger() {
        let pen = Dynamics { pressure_sizes: true, pressure_fades: true, ..Dynamics::default() };
        let at = |pressure| pen.vary(1, 1, pressure);
        assert_eq!((at(1.0).size, at(1.0).opacity), (1.0, 1.0));
        assert_eq!((at(0.4).size, at(0.4).opacity), (0.4, 0.4));
        assert_eq!((at(0.0).size, at(0.0).opacity), (SMALLEST, 0.0));
        let scattered = Dynamics { scatter: 1.0, ..pen };
        assert_eq!(scattered.vary(1, 1, 0.5).offset * 2.0, scattered.vary(1, 1, 1.0).offset);
    }
}
