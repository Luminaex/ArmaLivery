//! How the window looks: the colours, the spacing and the icons.

use eframe::egui::{self, Color32, CornerRadius, Stroke};

/// What is chosen.
const ACCENT: Color32 = Color32::from_rgb(15, 95, 140);

/// Behind the panels.
const PANEL: Color32 = Color32::from_rgb(28, 30, 35);
/// Behind fields and tracks.
const WELL: Color32 = Color32::from_rgb(17, 18, 22);
/// Buttons: at rest, under the pointer and pressed.
const BUTTON: [Color32; 3] =
    [Color32::from_rgb(41, 45, 53), Color32::from_rgb(52, 57, 67), Color32::from_rgb(62, 68, 80)];
/// Lines between areas.
const LINE: Color32 = Color32::from_rgb(52, 56, 64);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(7.0, 3.0);
        style.spacing.interact_size.y = 22.0;
        style.spacing.window_margin = 14.into();
        style.spacing.menu_margin = 8.into();

        let visuals = &mut style.visuals;
        visuals.panel_fill = PANEL;
        visuals.window_fill = PANEL;
        visuals.extreme_bg_color = WELL;
        visuals.faint_bg_color = Color32::from_rgb(34, 37, 43);
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.menu_corner_radius = CornerRadius::same(8);
        visuals.selection.bg_fill = ACCENT;
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(214, 237, 250));
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        visuals.widgets.noninteractive.bg_fill = PANEL;
        let widgets = &mut visuals.widgets;
        for (widget, fill) in [
            (&mut widgets.inactive, BUTTON[0]),
            (&mut widgets.hovered, BUTTON[1]),
            (&mut widgets.active, BUTTON[2]),
            (&mut widgets.open, BUTTON[1]),
        ] {
            (widget.bg_fill, widget.weak_bg_fill) = (fill, fill);
        }
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(6);
        }
    });
}
