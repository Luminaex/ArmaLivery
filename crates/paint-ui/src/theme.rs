//! How the window looks: the styles with their colours, spacing and letters, and the icons.

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Id, Stroke, TextStyle, Visuals};
use serde::{Deserialize, Serialize};

/// A look for the whole window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    #[default]
    Classic,
    Booth,
    Neutral,
    Cockpit,
}

/// What a style is made of.
pub struct Palette {
    is_dark: bool,
    /// Behind the panels.
    pub panel: Color32,
    /// Between them, and behind the tabs.
    pub window: Color32,
    /// Behind fields.
    pub well: Color32,
    /// Sliders and ticks.
    rail: Color32,
    /// Buttons: at rest, under the pointer and pressed.
    pub button: [Color32; 3],
    /// Around them, if anything is.
    button_edge: Option<Color32>,
    /// Between areas.
    pub line: Color32,
    /// On buttons, beside them, and where it is only a remark.
    pub text: Color32,
    pub label: Color32,
    pub weak: Color32,
    /// What is chosen, and the text on that.
    pub accent: Color32,
    pub on_accent: Color32,
    /// The line on the tab in front.
    pub edge: Color32,
    /// Around a switch that is off.
    pub switch_edge: Color32,
    /// Behind the model and the texture.
    pub view: [u8; 3],
    warning: Color32,
    error: Color32,
    corner: u8,
    /// The height of a button, and how far its text is from its sides.
    row: f32,
    padding: f32,
    /// Of the letters.
    size: f32,
    /// The letters; `None` for those of egui.
    font: Option<Font>,
}

struct Font {
    name: &'static str,
    file: &'static [u8],
    /// How far they have to go down to be in the middle of a button, as a share of their size.
    down: f32,
}

const fn hex(rgb: u32) -> Color32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

static CLASSIC: Palette = Palette {
    is_dark: true,
    panel: hex(0x1c1e23),
    window: hex(0x111216),
    well: hex(0x111216),
    rail: hex(0x292d35),
    button: [hex(0x292d35), hex(0x343943), hex(0x3e4450)],
    button_edge: None,
    line: hex(0x343840),
    text: hex(0xd7d7d7),
    label: hex(0xa9adb4),
    weak: hex(0x9297a0),
    accent: hex(0x0f5f8c),
    on_accent: hex(0xd6edfa),
    edge: hex(0x5aaaff),
    switch_edge: hex(0x4d535f),
    view: [27, 30, 34],
    warning: hex(0xff8f00),
    error: hex(0xff0000),
    corner: 6,
    row: 22.0,
    padding: 7.0,
    size: 13.0,
    font: None,
};

/// Light as a spray booth; green masking tape marks what is chosen.
static BOOTH: Palette = Palette {
    is_dark: false,
    panel: hex(0xf4f6f6),
    window: hex(0xc6cdcf),
    well: hex(0xffffff),
    rail: hex(0xc3cdcf),
    button: [hex(0xdce3e4), hex(0xcdd7d9), hex(0xbfcbcd)],
    button_edge: None,
    line: hex(0xbcc6c8),
    text: hex(0x1b282d),
    label: hex(0x47575d),
    weak: hex(0x4b5b61),
    accent: hex(0x3f6f2b),
    on_accent: hex(0xffffff),
    edge: hex(0x3f6f2b),
    switch_edge: hex(0x9aa8ab),
    view: [0xd5, 0xdb, 0xdd],
    warning: hex(0x8f4300),
    error: hex(0xb3261e),
    corner: 2,
    row: 25.0,
    padding: 9.0,
    size: 13.5,
    font: Some(Font { name: "Lato", file: include_bytes!("../fonts/Lato-Regular.ttf"), down: 0.07 }),
};

/// Without any tint, so that nothing beside the paint changes how it looks.
static NEUTRAL: Palette = Palette {
    is_dark: true,
    panel: hex(0x474747),
    window: hex(0x2f2f2f),
    well: hex(0x333333),
    rail: hex(0x333333),
    button: [hex(0x5b5b5b), hex(0x696969), hex(0x767676)],
    button_edge: None,
    line: hex(0x666666),
    text: hex(0xececec),
    label: hex(0xd0d0d0),
    weak: hex(0xc0c0c0),
    accent: hex(0xe4e4e4),
    on_accent: hex(0x1e1e1e),
    edge: hex(0xe4e4e4),
    switch_edge: hex(0x777777),
    view: [0x5f; 3],
    warning: hex(0xffc48a),
    error: hex(0xffb0a8),
    corner: 2,
    row: 20.0,
    padding: 6.0,
    size: 12.0,
    // without the signs of its own that it had in the place of the icons
    font: Some(Font { name: "Inter", file: include_bytes!("../fonts/Inter-Regular.ttf"), down: 0.0 }),
};

/// The turquoise of instrument panels, with amber lamps.
static COCKPIT: Palette = Palette {
    is_dark: true,
    panel: hex(0x2b4d50),
    window: hex(0x172c2e),
    well: hex(0x162b2d),
    rail: hex(0x162b2d),
    button: [hex(0x1f3b3d), hex(0x36605f), hex(0x416f6e)],
    button_edge: Some(hex(0x55807e)),
    line: hex(0x55807e),
    text: hex(0xeef4ee),
    label: hex(0xc3d6d2),
    weak: hex(0xb0c8c4),
    accent: hex(0xf2ad32),
    on_accent: hex(0x211703),
    edge: hex(0xf2ad32),
    switch_edge: hex(0x55807e),
    view: [0x27, 0x29, 0x2a],
    warning: hex(0xffc45e),
    error: hex(0xffb3aa),
    corner: 3,
    row: 24.0,
    padding: 8.0,
    size: 13.0,
    font: None,
};

impl Style {
    /// With their names and what they are, in a few words.
    pub const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Classic, "Classic", "Dark blue-grey, the usual look"),
        (Self::Booth, "Booth", "Light, like a spray booth"),
        (Self::Neutral, "Neutral", "Mid-grey and compact; the only colour is your paint"),
        (Self::Cockpit, "Cockpit", "Instrument turquoise, amber lamps"),
    ];

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::Classic => &CLASSIC,
            Self::Booth => &BOOTH,
            Self::Neutral => &NEUTRAL,
            Self::Cockpit => &COCKPIT,
        }
    }
}

fn kept_as() -> Id {
    Id::unique("style of the window")
}

/// What the window looks like now.
pub fn palette(ctx: &egui::Context) -> &'static Palette {
    ctx.data(|data| data.get_temp::<Style>(kept_as())).unwrap_or_default().palette()
}

/// The look to begin with. Another one comes with [`use_style`].
pub fn apply(ctx: &egui::Context) {
    dress(ctx, Style::default());
}

/// Changes how the window looks, unless it does already.
pub fn use_style(ctx: &egui::Context, style: Style) {
    if ctx.data(|data| data.get_temp(kept_as())) != Some(style) {
        dress(ctx, style);
    }
}

fn dress(ctx: &egui::Context, style: Style) {
    ctx.data_mut(|data| data.insert_temp(kept_as(), style));
    let palette = style.palette();
    ctx.set_theme(if palette.is_dark { egui::Theme::Dark } else { egui::Theme::Light });
    let mut fonts = egui::FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    if let Some(Font { name, file, down }) = &palette.font {
        let tweak = egui::FontTweak { y_offset_factor: *down, ..Default::default() };
        fonts.font_data.insert((*name).into(), egui::FontData::from_static(file).tweak(tweak).into());
        // the others have the signs that it lacks
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, (*name).into());
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|style| palette.write(style));
}

impl Palette {
    fn write(&self, style: &mut egui::Style) {
        for (text, more) in
            [(TextStyle::Small, -4.0), (TextStyle::Body, 0.0), (TextStyle::Button, 0.0), (TextStyle::Heading, 5.0)]
        {
            style.text_styles.insert(text, FontId::proportional(self.size + more));
        }
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(self.padding, 3.0);
        style.spacing.interact_size.y = self.row;
        style.spacing.window_margin = 14.into();
        style.spacing.menu_margin = 8.into();

        let visuals = &mut style.visuals;
        *visuals = if self.is_dark { Visuals::dark() } else { Visuals::light() };
        visuals.panel_fill = self.panel;
        visuals.window_fill = self.panel;
        visuals.extreme_bg_color = self.window;
        visuals.text_edit_bg_color = Some(self.well);
        visuals.faint_bg_color = self.panel.lerp_to_gamma(self.button[0], 0.5);
        visuals.weak_text_color = Some(self.weak);
        visuals.hyperlink_color = self.edge;
        visuals.warn_fg_color = self.warning;
        visuals.error_fg_color = self.error;
        visuals.window_stroke = Stroke::new(1.0, self.line);
        visuals.window_corner_radius = CornerRadius::same(self.corner + 4);
        visuals.menu_corner_radius = CornerRadius::same(self.corner + 2);
        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = Stroke::new(1.0, self.on_accent);
        let strong = if self.is_dark { Color32::WHITE } else { Color32::BLACK };
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        widgets.noninteractive.bg_fill = self.panel;
        widgets.noninteractive.fg_stroke.color = self.label;
        for (widget, fill, bar, text) in [
            (&mut widgets.inactive, self.button[0], self.rail, self.text),
            (&mut widgets.hovered, self.button[1], self.button[1], strong),
            (&mut widgets.active, self.button[2], self.button[2], strong),
            (&mut widgets.open, self.button[1], self.button[1], self.text),
        ] {
            (widget.weak_bg_fill, widget.bg_fill, widget.fg_stroke.color) = (fill, bar, text);
            if let Some(edge) = self.button_edge {
                widget.bg_stroke = Stroke::new(1.0, edge);
            }
        }
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(self.corner);
        }
    }
}

/// How much light comes from a colour, 0 to 1.
fn luminance(colour: Color32) -> f32 {
    let [r, g, b, _] = egui::Rgba::from(colour).to_array();
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// How well one colour can be read on the other: 1 for not at all, 4.5 for what small letters need.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let [a, b] = [a, b].map(|colour| luminance(colour) + 0.05);
    a.max(b) / a.min(b)
}

/// Black or white, whichever can be read better on this.
pub fn readable_on(colour: Color32) -> Color32 {
    if contrast(colour, Color32::BLACK) > contrast(colour, Color32::WHITE) { Color32::BLACK } else { Color32::WHITE }
}

/// Whether faint lines on this have to be dark.
pub fn is_bright([r, g, b]: [u8; 3]) -> bool {
    luminance(Color32::from_rgb(r, g, b)) > 0.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_can_be_read() {
        for (style, name, _) in Style::ALL {
            let palette = style.palette();
            let Palette { panel, button, text, label, weak, accent, on_accent, warning, edge, .. } = *palette;
            for (what, on, colour) in [
                ("text", panel, text),
                ("labels", panel, label),
                ("remarks", panel, weak),
                ("buttons", button[0], text),
                ("what is chosen", accent, on_accent),
                ("warnings", panel, warning),
                ("links", panel, edge),
            ] {
                let contrast = contrast(on, colour);
                assert!(contrast >= 4.5, "{name}: {what} have a contrast of {contrast:.1}");
            }
        }
    }

    #[test]
    fn a_style_is_put_on_and_taken_off_again() {
        let ctx = egui::Context::default();
        let look = || ctx.global_style().visuals.clone();
        apply(&ctx);
        let first = look();
        use_style(&ctx, Style::Booth);
        assert!(!look().dark_mode && palette(&ctx).view == BOOTH.view);
        use_style(&ctx, Style::Classic);
        assert!(look() == first);
    }
}
