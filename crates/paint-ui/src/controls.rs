//! How the pointer moves the views, as the user has set it up.

use eframe::egui::{self, PointerButton, Slider};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mouse {
    pub buttons: Buttons,
    /// Shares of the usual speed.
    pub orbit: f32,
    pub pan: f32,
    pub zoom: f32,
}

/// What moves the 3D view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Buttons {
    RightOrbits,
    MiddleOrbits,
    Blender,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drag {
    Orbit,
    Pan,
}

/// The same whatever moves the view.
pub const BRUSH_DRAG: &str = "Alt and a drag with the right button to the side change the brush's size, in both views";

const SPEEDS: std::ops::RangeInclusive<f32> = 0.25..=4.0;
impl Default for Mouse {
    fn default() -> Self {
        Self { buttons: Buttons::RightOrbits, orbit: 1.0, pan: 1.0, zoom: 1.0 }
    }
}

impl Mouse {
    /// Whether every speed is one that can be chosen.
    pub fn is_usable(&self) -> bool {
        [self.orbit, self.pan, self.zoom].iter().all(|speed| SPEEDS.contains(speed))
    }

    pub fn settings(&mut self, ui: &mut egui::Ui) {
        ui.strong("In the 3D view");
        for buttons in Buttons::ALL {
            let name = if buttons == Buttons::Blender { "As in Blender. " } else { "" };
            ui.radio_value(&mut self.buttons, buttons, format!("{name}{}", buttons.describe()));
        }
        ui.weak("The left button paints. In the UV view the right and the middle button both pan.");
        ui.weak(BRUSH_DRAG);
        ui.add_space(10.0);
        egui::Grid::new("speeds").num_columns(2).show(ui, |ui| {
            for (label, speed) in
                [("Orbit speed", &mut self.orbit), ("Pan speed", &mut self.pan), ("Zoom speed", &mut self.zoom)]
            {
                ui.label(label);
                let mut percent = *speed * 100.0;
                let range = SPEEDS.start() * 100.0..=SPEEDS.end() * 100.0;
                if ui.add(Slider::new(&mut percent, range).logarithmic(true).fixed_decimals(0).suffix("%")).changed() {
                    *speed = percent / 100.0;
                }
                ui.end_row();
            }
        });
        ui.separator();
        if ui.button("Reset").clicked() {
            *self = Self::default();
        }
    }
}

impl Buttons {
    const ALL: [Self; 3] = [Self::RightOrbits, Self::MiddleOrbits, Self::Blender];

    /// What a drag does to the 3D view.
    pub fn drag(self, button: PointerButton, shift: bool) -> Option<Drag> {
        match (self, button) {
            (Self::RightOrbits, PointerButton::Secondary) => Some(Drag::Orbit),
            (Self::RightOrbits, PointerButton::Middle) => Some(Drag::Pan),
            (Self::MiddleOrbits, PointerButton::Middle) => Some(Drag::Orbit),
            (Self::MiddleOrbits, PointerButton::Secondary) => Some(Drag::Pan),
            (Self::Blender, PointerButton::Middle) => Some(if shift { Drag::Pan } else { Drag::Orbit }),
            _ => None,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::RightOrbits => "Right drag: orbit. Middle drag: pan",
            Self::MiddleOrbits => "Middle drag: orbit. Right drag: pan",
            Self::Blender => "Middle drag: orbit. Shift+middle drag: pan",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_move_the_view_as_described() {
        use PointerButton::{Middle, Primary, Secondary};
        for buttons in Buttons::ALL {
            assert_eq!(buttons.drag(Primary, false), None, "the left button paints");
            let all = [(Secondary, false), (Middle, false), (Middle, true)].map(|(b, shift)| buttons.drag(b, shift));
            assert!(all.contains(&Some(Drag::Orbit)) && all.contains(&Some(Drag::Pan)), "{buttons:?}");
        }
        assert_eq!(Buttons::Blender.drag(Middle, true), Some(Drag::Pan));
        assert_eq!(Buttons::Blender.drag(Secondary, false), None);
    }
}
