//! Clicks beside an open menu: they close it and do nothing else, whatever is under them.

use eframe::egui::{Context, Event, LayerId, Order, Plugin, PointerButton, Popup, RawInput};

/// Takes such clicks out of the input before anything sees them. To be added to the window's context once.
#[derive(Default)]
pub struct Menus {
    /// A window that closes in the same way, if one was shown in the last frame.
    window: Option<LayerId>,
    is_beside_window: bool,
    /// The button is held since such a click began.
    is_taken: bool,
}

impl Menus {
    /// To be called in every frame that shows a window which closes as menus do. Returns whether to close it.
    pub fn closes(ctx: &Context, window: LayerId) -> bool {
        let closes = ctx.with_plugin(|menus: &mut Self| {
            menus.window = Some(window);
            menus.is_beside_window
        });
        closes.expect("the plugin is added when the program starts")
    }

    /// Returns whether a click at this place is only there to close something.
    fn close(&mut self, ctx: &Context, layer: Option<LayerId>, window: Option<LayerId>) -> bool {
        if Popup::is_any_open(ctx) {
            if layer.is_some_and(|layer| Popup::is_id_open(ctx, layer.id)) {
                return false;
            }
            Popup::close_all(ctx);
        } else if window.is_some() && layer != window && layer.is_none_or(|layer| layer.order != Order::Foreground) {
            self.is_beside_window = true;
        } else {
            return false;
        }
        // the keys are for the tools again
        ctx.memory_mut(|memory| {
            if let Some(field) = memory.focused() {
                memory.surrender_focus(field);
            }
        });
        true
    }
}

impl Plugin for Menus {
    fn debug_name(&self) -> &'static str {
        "menus"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        self.is_beside_window = false;
        let window = self.window.take();
        input.events.retain(|event| match event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, .. } => {
                self.is_taken = self.close(ctx, ctx.layer_id_at(*pos), window);
                !self.is_taken
            }
            Event::PointerButton { button: PointerButton::Primary, pressed: false, .. } => {
                !std::mem::take(&mut self.is_taken)
            }
            _ => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Modifiers, Pos2, Rect, Sense, vec2};

    use super::*;

    /// A view with a text field over it, a menu and, if `has_window`, a window that closes as menus do. Every click is a
    /// frame of its own. Returns what happened in each: whether the view and the menu's entry were clicked, and whether
    /// the menu, the window and the field had the user's attention after it.
    fn clicks(places: &[Pos2], has_window: bool) -> Vec<[bool; 5]> {
        let ctx = Context::default();
        ctx.add_plugin(Menus::default());
        let mut has_window = has_window;
        let mut frame = |events: Vec<Event>| {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
            let input = RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut seen = [false; 5];
            let mut text = String::new();
            let mut output = ctx.run_ui(input, |ui| {
                seen[0] |= ui.interact(screen, ui.scope_id().with("view"), Sense::click()).clicked();
                ui.put(FIELD, egui::TextEdit::singleline(&mut text));
                let button = ui.put(BUTTON, egui::Button::new("Menu"));
                Popup::menu(&button).show(|ui| seen[1] |= ui.button("Entry").clicked());
                if has_window {
                    let window = egui::Window::new("Effects").fixed_pos(WINDOW.min).fixed_size(WINDOW.size());
                    let shown = window.show(ui.ctx(), |ui| ui.allocate_space(ui.available_size())).unwrap();
                    has_window = !Menus::closes(ui.ctx(), shown.response.layer_id);
                }
                (seen[2], seen[3]) = (Popup::is_any_open(ui.ctx()), has_window);
                seen[4] = ui.ctx().egui_wants_keyboard_input();
            });
            output.textures_delta.clear(); // nothing is drawn
            seen
        };
        for _ in 0..3 {
            frame(vec![]);
        }
        let mut all = Vec::new();
        for &pos in places {
            let button = |pressed| {
                let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
                Event::PointerButton { pos, button, pressed, modifiers }
            };
            frame(vec![Event::PointerMoved(pos)]);
            let (pressed, released) = (frame(vec![button(true)]), frame(vec![button(false)]));
            let after = frame(vec![]);
            all.push([pressed[0] || released[0], pressed[1] || released[1], after[2], after[3], after[4]]);
        }
        all
    }

    const FIELD: Rect = Rect { min: Pos2::new(200.0, 10.0), max: Pos2::new(300.0, 30.0) };
    const BUTTON: Rect = Rect { min: Pos2::new(10.0, 10.0), max: Pos2::new(60.0, 30.0) };
    const WINDOW: Rect = Rect { min: Pos2::new(200.0, 100.0), max: Pos2::new(280.0, 160.0) };
    const VIEW: Pos2 = Pos2::new(100.0, 250.0);

    #[test]
    fn a_click_beside_a_menu_only_closes_it() {
        let entry = BUTTON.left_bottom() + vec2(20.0, 20.0);
        let seen =
            clicks(&[BUTTON.center(), VIEW, VIEW, BUTTON.center(), entry, BUTTON.center(), BUTTON.center()], false);
        let [open, closed] = [[false, false, true, false, false], [false; 5]];
        let (view, chosen) = ([true, false, false, false, false], [false, true, false, false, false]);
        assert_eq!(seen, [open, closed, view, open, chosen, open, closed]);
    }

    #[test]
    fn a_click_beside_the_window_closes_it_and_the_keys_are_free() {
        let seen = clicks(&[FIELD.center(), BUTTON.center(), VIEW], false);
        assert_eq!(seen.iter().map(|seen| seen[4]).collect::<Vec<_>>(), [true, false, false]);
        let seen = clicks(&[WINDOW.center(), VIEW, VIEW], true);
        assert_eq!(seen, [[false, false, false, true, false], [false; 5], [true, false, false, false, false]]);
    }
}
