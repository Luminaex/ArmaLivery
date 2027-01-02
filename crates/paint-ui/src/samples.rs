//! Finishes to choose from, each with a ball that has it.

use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, FontId, Id, Sense, TextureHandle, TextureOptions, pos2, vec2};
use glam::{Vec2, Vec3};
use paint_core::{Finish, Grain};

/// What can be chosen: its name, what it looks like (`None` for what the game has), and more about it.
pub struct Sample {
    pub name: &'static str,
    pub look: Option<Finish>,
    pub hint: &'static str,
}

/// Samples in a row.
const COLUMNS: usize = 4;
const GAP: f32 = 5.0;
/// Of a sample with a ball.
const WIDEST: f32 = 104.0;
/// Across, in points and in pixels.
const BALL: f32 = 34.0;
const PIXELS: usize = 96;

/// Returns the number of the one that is clicked. `chosen`: what there is now.
pub fn samples(ui: &mut egui::Ui, samples: &[Sample], chosen: Option<usize>) -> Option<usize> {
    let width = ((ui.available_width() - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32).min(WIDEST);
    let font = FontId::proportional(egui::TextStyle::Body.resolve(ui.style()).size - 1.5);
    let mut clicked = None;
    for (row, samples) in samples.chunks(COLUMNS).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let name = |sample: &Sample| {
                let text = egui::text::LayoutJob {
                    halign: egui::Align::Center,
                    ..egui::text::LayoutJob::simple(sample.name.into(), font.clone(), Color32::PLACEHOLDER, width - 6.0)
                };
                ui.painter().layout_job(text)
            };
            let names: Vec<_> = samples.iter().map(name).collect();
            let height = names.iter().map(|name| name.size().y).fold(0.0, f32::max) + BALL + 15.0;
            for (column, (sample, name)) in samples.iter().zip(names).enumerate() {
                let number = row * COLUMNS + column;
                let is_chosen = chosen == Some(number);
                let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), is_chosen, sample.name)
                });
                let style = ui.style().interact_selectable(&response, is_chosen);
                let (painter, colour) = (ui.painter(), style.text_color());
                painter.rect(rect, style.corner_radius, style.weak_bg_fill, style.bg_stroke, egui::StrokeKind::Inside);
                let middle = pos2(rect.center().x, rect.top() + 6.0 + BALL / 2.0);
                match sample.look {
                    Some(finish) => {
                        let picture = ball(ui.ctx(), sample.name, finish);
                        let rect = egui::Rect::from_center_size(middle, egui::Vec2::splat(BALL));
                        let whole = egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        painter.image(picture.id(), rect, whole, Color32::WHITE);
                    }
                    None => {
                        let around = |step: usize| {
                            middle + egui::Vec2::angled(step as f32 / 48.0 * std::f32::consts::TAU) * (BALL / 2.0 - 1.0)
                        };
                        let circle: Vec<_> = (0..=48).map(around).collect();
                        painter.extend(egui::Shape::dashed_line(&circle, (1.5, colour), 4.0, 3.0));
                    }
                }
                painter.galley(pos2(middle.x, rect.top() + BALL + 10.0), name, colour);
                if response.on_hover_text(sample.hint).clicked() {
                    clicked = Some(number);
                }
            }
        });
    }
    clicked
}

/// Made once, and kept with the window.
fn ball(ctx: &egui::Context, name: &str, finish: Finish) -> Arc<TextureHandle> {
    let id = Id::unique(("ball", name));
    if let Some(kept) = ctx.data(|data| data.get_temp(id)) {
        return kept;
    }
    let picture = Arc::new(ctx.load_texture(format!("ball {name}"), draw(finish), TextureOptions::LINEAR));
    ctx.data_mut(|data| data.insert_temp(id, picture.clone()));
    picture
}

/// A ball of grey-blue paint under a lamp, with a bright sky over a dark ground around it.
fn draw(finish: Finish) -> ColorImage {
    let pixels = (0..PIXELS * PIXELS).map(|number| {
        let at = Vec2::new((number % PIXELS) as f32, (number / PIXELS) as f32);
        let at = (at + 0.5) / PIXELS as f32 * 2.0 - 1.0;
        let edge = ((1.0 - at.length()) * PIXELS as f32 / 2.0 + 0.5).clamp(0.0, 1.0);
        let inside = at.clamp_length_max(0.999);
        let normal = Vec3::new(inside.x, -inside.y, (1.0 - inside.length_squared()).sqrt());
        let [r, g, b] = (shade(normal, finish) * 255.0).to_array().map(|channel| channel as u8);
        Color32::from_rgba_unmultiplied(r, g, b, (edge * 255.0) as u8)
    });
    ColorImage::new([PIXELS; 2], pixels.collect())
}

/// What one sees of a place on the ball, 0 to 1.
fn shade(normal: Vec3, finish: Finish) -> Vec3 {
    let lamp = Vec3::new(-0.45, 0.65, 0.62).normalize();
    let seen = 2.0 * normal.z * normal - Vec3::Z; // what is reflected to the eye comes from there
    let grain = match finish.grain {
        Some(Grain::Weave) => {
            let [x, y] = [normal.x, normal.y].map(|at| ((at + 1.0) * 5.0).floor() as i32);
            if (x + y).rem_euclid(4) < 2 { 0.3 } else { 0.62 }
        }
        Some(Grain::Flakes) => {
            let [x, y] = [normal.x, normal.y].map(|at| ((at + 1.0) * 16.0).floor());
            let chance = ((x * 12.9898 + y * 78.233).sin() * 43758.547).fract().abs();
            0.95 + 0.9 * chance.powi(6)
        }
        None => 1.0,
    };
    let paint = Vec3::new(0.44, 0.49, 0.56) * grain * (0.35 + 0.75 * normal.dot(lamp).max(0.0));
    // the horizon is sharp in a mirror and soft in anything else
    let soft = 0.9 - 0.82 * finish.sharpness;
    let sky = ((seen.y + soft) / (2.0 * soft)).clamp(0.0, 1.0);
    let around = Vec3::new(0.16, 0.18, 0.2).lerp(Vec3::new(0.86, 0.91, 0.97), sky * (1.0 - 0.3 * seen.y.max(0.0)));
    let reflected = if finish.mirror { 0.5 + 0.45 * finish.shine } else { 0.3 * finish.shine * finish.sharpness };
    let light = seen.dot(lamp).max(0.0).powf(3.0 + 140.0 * finish.sharpness * finish.sharpness) * finish.shine;
    (paint.lerp(around, reflected) + Vec3::splat(light * 0.85)).min(Vec3::ONE)
}
