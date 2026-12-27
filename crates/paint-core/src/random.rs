//! Randomness that repeats: each value depends only on the seed and on what it is for, never on what was drawn before.
//!
//! Adapted from PhotoCraft (crates/paint/src/rng.rs), Copyright (c) 2026 ArtCraft Team and the PhotoCraft contributors,
//! MIT OR Apache-2.0. Changed: only the functions used here.

/// SplitMix64's last step.
fn mix(value: u64) -> u64 {
    let value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Evenly spread from 0 to 1, without 1. `stream`: what the value is for.
pub(crate) fn random(seed: u64, index: u64, stream: u64) -> f32 {
    let key = index.wrapping_mul(0xD1B5_4A32_D192_ED03) ^ stream.wrapping_mul(0x8CB9_2BA7_2F3D_8DD7);
    (mix(seed ^ mix(key)) >> 40) as f32 / (1u64 << 24) as f32
}

/// From -1 to 1.
pub(crate) fn random_signed(seed: u64, index: u64, stream: u64) -> f32 {
    random(seed, index, stream) * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_repeat_and_are_spread_evenly() {
        assert_eq!(random(7, 3, 1), random(7, 3, 1));
        assert!(random(7, 3, 1) != random(8, 3, 1) && random(7, 3, 1) != random(7, 3, 2));
        let values: Vec<f32> = (0..10_000).map(|index| random(1, index, 0)).collect();
        assert!(values.iter().all(|value| (0.0..1.0).contains(value)));
        assert!((values.iter().sum::<f32>() / 10_000.0 - 0.5).abs() < 0.02);
    }
}
