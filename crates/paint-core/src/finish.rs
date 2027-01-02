//! What a layer makes of the surface where it has paint: how it shines, and more that is no colour.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::grain::Grain;
use crate::pattern::Pattern;

/// What a layer makes of the surface under its paint. What the numbers come to is up to the program.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Finish {
    /// How much light it gives back, 0 to 1.
    pub shine: f32,
    /// How small and clear the lights on it are, 0 to 1.
    pub sharpness: f32,
    /// The layer's colours are not seen, only its finish.
    #[serde(default)]
    pub alone: bool,
    /// `shine`, `sharpness` and `mirror` count for nothing: the shine stays as it is under the layer.
    #[serde(default)]
    pub keeps_shine: bool,
    /// Reflects like metal: the colours are dark, as most of what is seen is the surroundings.
    #[serde(default)]
    pub mirror: bool,
    /// How high the paint stands over what is under it, from -1 (cut into it) to 1. Its edges are what is seen of that.
    #[serde(default)]
    pub relief: f32,
    /// How warm a thermal camera sees it, 0 to 1; `None` leaves that as it is under the layer.
    #[serde(default)]
    pub heat: Option<f32>,
    /// The paint is only there where the pattern is.
    #[serde(default)]
    pub pattern: Option<Pattern>,
    /// What its colours look like from near. Goes with `shine` and the like.
    #[serde(default)]
    pub grain: Option<Grain>,
}

/// What is left of the light of a mirror's colours: 0.2, as the numbers of a picture have it.
const MIRROR_COLOUR: f32 = 0.48;

impl Finish {
    /// By name, in the order of a menu.
    pub const ALL: [(&'static str, Self); 7] = [
        ("Matte", Self::new(0.1, 0.0)),
        ("Satin", Self::new(0.3, 0.2)),
        ("Gloss", Self::new(0.7, 0.8)),
        ("Polished", Self::new(1.0, 0.95)),
        ("Chrome", Self { mirror: true, ..Self::new(1.0, 0.95) }),
        ("Carbon fibre", Self { grain: Some(Grain::Weave), ..Self::new(0.7, 0.8) }),
        ("Metallic paint", Self { grain: Some(Grain::Flakes), ..Self::new(0.7, 0.3) }),
    ];
    /// To begin with when none of them will do.
    pub const CUSTOM: Self = Self::new(0.5, 0.5);
    /// Changes nothing yet.
    pub const NONE: Self = Self { keeps_shine: true, ..Self::new(0.0, 0.0) };

    const fn new(shine: f32, sharpness: f32) -> Self {
        Self {
            shine,
            sharpness,
            alone: false,
            keeps_shine: false,
            mirror: false,
            relief: 0.0,
            heat: None,
            pattern: None,
            grain: None,
        }
    }

    /// The name of its shine; `None` if that stays as it is.
    pub fn label(self) -> Option<&'static str> {
        let shine = |finish: Self| (finish.shine, finish.sharpness, finish.mirror);
        let known = Self::ALL.into_iter().find(|&(_, other)| shine(other) == shine(self));
        let label = || self.grain.map_or_else(|| known.map_or("Custom", |(label, _)| label), Grain::label);
        (!self.keeps_shine).then(label)
    }

    /// All that it does, in words.
    pub fn words(self) -> String {
        let relief = match self.relief {
            0.0 => None,
            relief if relief > 0.0 => Some("raised"),
            _ => Some("engraved"),
        };
        let pattern = self.pattern.map(|pattern| pattern.kind.label());
        let heat = self.heat.map(|_| "thermal");
        let words: Vec<_> = [self.label(), relief, pattern, heat].into_iter().flatten().collect();
        words.join(", ") + if self.alone { " only" } else { "" }
    }

    /// With the shine of another one.
    pub fn shining_as(self, other: Self) -> Self {
        let Self { shine, sharpness, keeps_shine, mirror, grain, .. } = other;
        Self { shine, sharpness, keeps_shine, mirror, grain, ..self }
    }

    /// `None` if it does nothing.
    pub fn if_any(self) -> Option<Self> {
        (Self { alone: false, ..self }.shining_as(Self::NONE) != Self::NONE || !self.keeps_shine).then_some(self)
    }

    /// What is left of a number of the layer's colours.
    pub(crate) fn darkened(self, channel: u8) -> u8 {
        if self.mirror && !self.keeps_shine { (f32::from(channel) * MIRROR_COLOUR + 0.5) as u8 } else { channel }
    }

    pub(crate) fn check(self) -> Result<()> {
        let is_share = |value| (0.0..=1.0).contains(&value);
        let Self { shine, sharpness, relief, heat, pattern, .. } = self;
        ensure!(
            is_share(shine) && is_share(sharpness),
            "its finish has a shine of {shine} and a sharpness of {sharpness}"
        );
        ensure!(
            (-1.0..=1.0).contains(&relief) && heat.is_none_or(is_share),
            "its finish has a relief of {relief} and a heat of {heat:?}"
        );
        pattern.map_or(Ok(()), Pattern::check)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finish_says_what_it_does() {
        assert_eq!(Finish::NONE.if_any(), None);
        assert_eq!(Finish { alone: true, ..Finish::NONE }.if_any(), None);
        let cut = Finish { relief: -0.5, alone: true, ..Finish::NONE };
        assert_eq!((cut.if_any(), cut.label(), cut.words()), (Some(cut), None, "engraved only".into()));
        let trim = cut.shining_as(Finish::ALL[4].1);
        assert_eq!((trim.words(), trim.relief), ("Chrome, engraved only".into(), -0.5));
        for (name, finish) in Finish::ALL {
            assert_eq!((finish.label(), cut.shining_as(finish).shining_as(Finish::NONE)), (Some(name), cut));
        }
        assert!(trim.check().is_ok() && Finish { relief: -1.5, ..trim }.check().is_err());
    }

    #[test]
    fn what_was_saved_without_the_rest_is_still_read() {
        // and with the glow that layers had for a while
        let saved = r#"{"shine": 0.7, "sharpness": 0.8, "alone": true, "glow": 0.5}"#;
        let finish: Finish = serde_json::from_str(saved).unwrap();
        assert_eq!(finish, Finish { alone: true, ..Finish::ALL[2].1 });
    }
}
