//! What can be done with a key, and with which.

use std::collections::BTreeMap;
use std::fmt::{self, Display};

use anyhow::{Context, Result, bail};
use eframe::egui::{Event, Key, Modifiers};
use glam::Vec2;
use serde::{Deserialize, Serialize};

use crate::camera::View;
use crate::canvas::Kind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Brush,
    Eraser,
    Clone,
    Fill,
    Eyedropper,
    Select,
    Transform,
    Text,
    Picture,
    SmallerBrush,
    LargerBrush,
    Mirror,
    ClearSelection,
    InvertSelection,
    CopyPaint,
    PastePaint,
    Apply,
    Cancel,
    Undo,
    Redo,
    NewLayer,
    DuplicateLayer,
    MergeDown,
    /// Or only its selected paint, when something is selected. Settings that are saved have this name.
    DeleteLayer,
    Open,
    Save,
    SaveAs,
    Export,
    SendToGame,
    ExportGif,
    Frame,
    FitTexture,
    Shared,
    /// Between the 3D and the UV view, where only one of them is seen.
    SwitchView,
    ViewFrontCorner,
    ViewRearCorner,
    ViewFront,
    ViewRear,
    ViewLeft,
    ViewRight,
    ViewTop,
    ViewBottom,
    NewTab,
    CloseTab,
    NextTab,
    PreviousTab,
    Settings,
    NudgeLeft,
    NudgeRight,
    NudgeUp,
    NudgeDown,
    NudgeLeftFar,
    NudgeRightFar,
    NudgeUpFar,
    NudgeDownFar,
}

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers::CTRL;
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, ..Modifiers::SHIFT };

/// An action, its name and its first key.
type Row = (Action, &'static str, Modifiers, Key);

pub const GROUPS: [(&str, &[Row]); 6] = [
    (
        "Tools",
        &[
            (Action::Brush, "Brush", NONE, Key::B),
            (Action::Eraser, "Eraser", NONE, Key::E),
            (Action::Clone, "Clone", NONE, Key::S),
            (Action::Fill, "Fill", NONE, Key::G),
            (Action::Eyedropper, "Eyedropper", NONE, Key::I),
            (Action::Select, "Select", NONE, Key::M),
            (Action::Transform, "Transform", NONE, Key::T),
            (Action::Text, "Text", NONE, Key::X),
            (Action::Picture, "Picture", NONE, Key::P),
        ],
    ),
    (
        "Brush and selection",
        &[
            (Action::SmallerBrush, "Smaller brush", NONE, Key::OpenBracket),
            (Action::LargerBrush, "Larger brush", NONE, Key::CloseBracket),
            (Action::Mirror, "Mirror on or off", NONE, Key::H),
            (Action::ClearSelection, "Clear the selection", CTRL, Key::D),
            (Action::InvertSelection, "Invert the selection", CTRL_SHIFT, Key::I),
            (Action::CopyPaint, "Copy the selected paint", CTRL, Key::C),
            (Action::PastePaint, "Paste it on a new layer", CTRL, Key::V),
            (Action::Apply, "Put down what is moved", NONE, Key::Enter),
            (Action::Cancel, "Cancel the move", NONE, Key::Escape),
            (Action::NudgeLeft, "Move left by a step", NONE, Key::ArrowLeft),
            (Action::NudgeRight, "Move right by a step", NONE, Key::ArrowRight),
            (Action::NudgeUp, "Move up by a step", NONE, Key::ArrowUp),
            (Action::NudgeDown, "Move down by a step", NONE, Key::ArrowDown),
            (Action::NudgeLeftFar, "Move left by ten steps", SHIFT, Key::ArrowLeft),
            (Action::NudgeRightFar, "Move right by ten steps", SHIFT, Key::ArrowRight),
            (Action::NudgeUpFar, "Move up by ten steps", SHIFT, Key::ArrowUp),
            (Action::NudgeDownFar, "Move down by ten steps", SHIFT, Key::ArrowDown),
        ],
    ),
    (
        "Changes and layers",
        &[
            (Action::Undo, "Undo", CTRL, Key::Z),
            (Action::Redo, "Redo", CTRL, Key::Y),
            (Action::NewLayer, "New layer", CTRL_SHIFT, Key::N),
            (Action::DuplicateLayer, "Duplicate the layer", CTRL, Key::J),
            (Action::MergeDown, "Merge the layer down", CTRL, Key::E),
            (Action::DeleteLayer, "Delete the selected paint, or else the layer", NONE, Key::Delete),
        ],
    ),
    (
        "Files and the game",
        &[
            (Action::Open, "Open a project", CTRL, Key::O),
            (Action::Save, "Save", CTRL, Key::S),
            (Action::SaveAs, "Save as", CTRL_SHIFT, Key::S),
            (Action::Export, "Export", CTRL_SHIFT, Key::E),
            (Action::SendToGame, "Send to game", NONE, Key::F5),
            (Action::ExportGif, "Export GIF", CTRL_SHIFT, Key::G),
            (Action::NewTab, "New tab", CTRL, Key::T),
            (Action::CloseTab, "Close the tab", CTRL, Key::W),
            (Action::NextTab, "Next tab", CTRL, Key::PageDown),
            (Action::PreviousTab, "Previous tab", CTRL, Key::PageUp),
        ],
    ),
    (
        "Views",
        &[
            (Action::Frame, "Show the whole model", NONE, Key::F),
            (Action::FitTexture, "Show the whole texture", SHIFT, Key::F),
            (Action::Shared, "Mark shared places", NONE, Key::U),
            (Action::SwitchView, "Other view: 3D or UV", NONE, Key::V),
            (Action::ViewFrontCorner, "From the front corner", NONE, Key::Num1),
            (Action::ViewRearCorner, "From the rear corner", NONE, Key::Num2),
            (Action::ViewFront, "From the front", NONE, Key::Num3),
            (Action::ViewRear, "From the rear", NONE, Key::Num4),
            (Action::ViewLeft, "From the left", NONE, Key::Num5),
            (Action::ViewRight, "From the right", NONE, Key::Num6),
            (Action::ViewTop, "From above", NONE, Key::Num7),
            (Action::ViewBottom, "From below", NONE, Key::Num8),
        ],
    ),
    ("Program", &[(Action::Settings, "Settings", CTRL, Key::Comma)]),
];

fn all() -> impl Iterator<Item = &'static Row> {
    GROUPS.iter().flat_map(|(_, actions)| *actions)
}

impl Action {
    /// How many steps to the right and down it moves what is in hand.
    pub fn nudge(self) -> Option<Vec2> {
        let (way, steps) = match self {
            Self::NudgeLeft => (Vec2::NEG_X, 1.0),
            Self::NudgeRight => (Vec2::X, 1.0),
            Self::NudgeUp => (Vec2::NEG_Y, 1.0),
            Self::NudgeDown => (Vec2::Y, 1.0),
            Self::NudgeLeftFar => (Vec2::NEG_X, 10.0),
            Self::NudgeRightFar => (Vec2::X, 10.0),
            Self::NudgeUpFar => (Vec2::NEG_Y, 10.0),
            Self::NudgeDownFar => (Vec2::Y, 10.0),
            _ => return None,
        };
        Some(way * steps)
    }

    pub fn of_tool(kind: Kind) -> Self {
        match kind {
            Kind::Brush => Self::Brush,
            Kind::Eraser => Self::Eraser,
            Kind::Clone => Self::Clone,
            Kind::Fill => Self::Fill,
            Kind::Eyedropper => Self::Eyedropper,
            Kind::Select => Self::Select,
            Kind::Transform => Self::Transform,
            Kind::Text => Self::Text,
            Kind::Picture => Self::Picture,
        }
    }

    pub fn of_view(view: View) -> Self {
        match view {
            View::FrontCorner => Self::ViewFrontCorner,
            View::RearCorner => Self::ViewRearCorner,
            View::Front => Self::ViewFront,
            View::Rear => Self::ViewRear,
            View::Left => Self::ViewLeft,
            View::Right => Self::ViewRight,
            View::Top => Self::ViewTop,
            View::Bottom => Self::ViewBottom,
        }
    }
}

const DIGITS: [Key; 10] =
    [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
/// They come as keys of their own, on the way to a combination.
const HELD: [Key; 8] = [
    Key::ShiftLeft,
    Key::ShiftRight,
    Key::ControlLeft,
    Key::ControlRight,
    Key::AltLeft,
    Key::AltRight,
    Key::SuperLeft,
    Key::SuperRight,
];

/// A key and what is held with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Shortcut {
    ctrl: bool,
    shift: bool,
    alt: bool,
    key: Key,
}

impl Shortcut {
    fn new(modifiers: Modifiers, key: Key) -> Self {
        // Windows says both, tests only "command"
        let ctrl = modifiers.ctrl || modifiers.command;
        Self { ctrl, shift: modifiers.shift, alt: modifiers.alt, key }
    }

    /// What an event presses. The keys for the clipboard come as what they are for.
    pub fn of(event: &Event) -> Option<Self> {
        match event {
            Event::Key { key, physical_key, pressed: true, modifiers, .. } => {
                // the row of digits has other signs on some keyboards, French ones for example
                let digit = physical_key.filter(|key| DIGITS.contains(key));
                (!HELD.contains(key)).then_some(Self::new(*modifiers, digit.unwrap_or(*key)))
            }
            Event::Copy => Some(Self::new(CTRL, Key::C)),
            Event::Cut => Some(Self::new(CTRL, Key::X)),
            Event::Paste(_) | Event::PasteImage(_) => Some(Self::new(CTRL, Key::V)),
            _ => None,
        }
    }

    fn text(self, key: &str) -> String {
        let held = [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")];
        held.into_iter().filter(|(is_held, _)| *is_held).map(|(_, name)| name).chain([key]).collect()
    }
}

impl From<Shortcut> for String {
    fn from(shortcut: Shortcut) -> Self {
        shortcut.text(shortcut.key.name())
    }
}

impl TryFrom<String> for Shortcut {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        let mut parts: Vec<&str> = text.split('+').collect();
        let key = parts.pop().and_then(Key::from_name).with_context(|| format!("\"{text}\" is no key"))?;
        let mut modifiers = NONE;
        for part in parts {
            match part {
                "Ctrl" => modifiers.ctrl = true,
                "Shift" => modifiers.shift = true,
                "Alt" => modifiers.alt = true,
                _ => bail!("\"{text}\" is no key"),
            }
        }
        Ok(Self::new(modifiers, key))
    }
}

/// As people write it.
impl Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = match self.key {
            Key::OpenBracket => "[",
            Key::CloseBracket => "]",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Slash => "/",
            Key::Backslash => "\\",
            Key::Semicolon => ";",
            Key::Quote => "'",
            Key::Backtick => "`",
            Key::Minus => "-",
            Key::Equals => "=",
            Key::Escape => "Esc",
            key => key.name(),
        };
        f.write_str(&self.text(key))
    }
}

/// Only what the user changed is kept, so that later versions can have other first keys.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Shortcuts(BTreeMap<Action, Shortcut>);

impl Shortcuts {
    /// `None` when the user gave its first key to something else, which only a new version's keys can lead to.
    pub fn of(&self, action: Action) -> Option<Shortcut> {
        self.0.get(&action).copied().or_else(|| {
            let &(.., modifiers, key) = all().find(|(other, ..)| *other == action)?;
            Some(Shortcut::new(modifiers, key)).filter(|first| self.0.values().all(|taken| taken != first))
        })
    }

    pub fn action(&self, pressed: Shortcut) -> Option<Action> {
        all().map(|(action, ..)| *action).find(|&action| self.of(action) == Some(pressed))
    }

    /// Refuses a key that does something else.
    pub fn set(&mut self, action: Action, shortcut: Shortcut) -> Result<()> {
        if let Some(other) = self.action(shortcut).filter(|&other| other != action) {
            let name = all().find(|(action, ..)| *action == other).map_or("something else", |(_, name, ..)| name);
            bail!("{shortcut} is taken by \"{name}\". Give that another key first");
        }
        if shortcut == Shortcut::new(CTRL, Key::V) && action != Action::PastePaint {
            bail!("Ctrl+V only arrives when there is something on the clipboard, so it can only paste");
        }
        if shortcut.key == Key::Tab {
            bail!("Tab goes from one button to the next");
        }
        self.0.insert(action, shortcut);
        Ok(())
    }

    /// A tooltip that ends with the key.
    pub fn hint(&self, text: &str, action: Action) -> String {
        self.of(action).map_or_else(|| text.to_owned(), |shortcut| format!("{text} ({shortcut})"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_action_has_a_key_of_its_own() {
        let shortcuts = Shortcuts::default();
        let mut actions = BTreeSet::new();
        for &(action, name, ..) in all() {
            assert!(actions.insert(action), "{name} is listed twice");
            assert_eq!(shortcuts.action(shortcuts.of(action).unwrap()), Some(action), "{name} shares its key");
        }
    }

    #[test]
    fn every_key_can_be_written_and_read() {
        for &key in Key::ALL {
            let shortcut = Shortcut::new(CTRL_SHIFT, key);
            assert_eq!(Shortcut::try_from(String::from(shortcut)).unwrap(), shortcut);
        }
        assert!(Shortcut::try_from("Ctrl+Nonsense".to_owned()).is_err());
        assert!(Shortcut::try_from("Hyper+A".to_owned()).is_err());
        assert_eq!(Shortcuts::default().hint("Set it up", Action::Settings), "Set it up (Ctrl+,)");
    }

    #[test]
    fn a_key_moves_to_another_action_and_a_taken_one_is_refused() {
        let mut shortcuts = Shortcuts::default();
        let [k, b] = [Key::K, Key::B].map(|key| Shortcut::new(NONE, key));
        assert!(shortcuts.set(Action::Eraser, b).unwrap_err().to_string().contains("\"Brush\""));
        shortcuts.set(Action::Brush, k).unwrap();
        shortcuts.set(Action::Eraser, b).unwrap();
        assert_eq!((shortcuts.action(k), shortcuts.action(b)), (Some(Action::Brush), Some(Action::Eraser)));
        assert!(shortcuts.set(Action::Save, Shortcut::new(CTRL, Key::V)).is_err());
        let text = serde_json::to_string(&shortcuts).unwrap();
        assert_eq!(text, r#"{"brush":"K","eraser":"B"}"#);
        assert_eq!(serde_json::from_str::<Shortcuts>(&text).unwrap(), shortcuts);
        // a new version's first key for something that the user has used otherwise
        let taken = Shortcuts([(Action::Undo, k), (Action::Brush, Shortcut::new(NONE, Key::E))].into());
        assert_eq!(taken.of(Action::Eraser), None);
    }

    #[test]
    fn held_keys_are_not_shortcuts_and_digits_are_found_on_every_keyboard() {
        let of = |key, physical_key, modifiers| {
            Shortcut::of(&Event::Key { key, physical_key, pressed: true, repeat: false, modifiers })
        };
        assert_eq!(of(Key::ControlLeft, Some(Key::ControlLeft), CTRL), None);
        assert_eq!(of(Key::K, Some(Key::K), CTRL), Some(Shortcut::new(CTRL, Key::K)));
        assert_eq!(of(Key::Quote, Some(Key::Num4), NONE), Some(Shortcut::new(NONE, Key::Num4)));
        assert_eq!(of(Key::A, Some(Key::Q), NONE), Some(Shortcut::new(NONE, Key::A)), "letters go by what they say");
        assert!(Shortcuts::default().set(Action::Brush, Shortcut::new(NONE, Key::Tab)).is_err());
    }

    #[test]
    fn clipboard_keys_arrive_as_events_of_their_own() {
        let shortcuts = Shortcuts::default();
        let action = |event| shortcuts.action(Shortcut::of(&event).unwrap());
        assert_eq!(action(Event::Copy), Some(Action::CopyPaint));
        assert_eq!(action(Event::Paste("text".into())), Some(Action::PastePaint));
        assert_eq!(Shortcut::of(&Event::PointerGone), None);
    }
}
