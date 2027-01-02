//! The window for a GIF: where its camera is, what is behind the model, and a picture of it as it will be.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use eframe::egui::{self, Color32, Id, Modal, Rect, Sense, Slider, vec2};
use glam::Vec3;
use paint_ui::views::paint_in_front;
use paint_ui::widgets::{setting, switch};

use crate::app::Panels;
use crate::camera::Camera;
use crate::gpu::{Filter, ViewBinding};
use crate::model::{Display, Worn};
use crate::settings::GifBackground;
use crate::tasks::{Dialog, Done};
use crate::turntable::{self, Shot, Turntable};
use crate::vehicle::Vehicle;

/// Of the preview, in points.
const WIDTH: f32 = 464.0;
/// Of what is beside it.
const CHOICES: f32 = 270.0;

pub struct GifPreview {
    vehicle: Arc<Vehicle>,
    worn: Option<Arc<Worn>>,
    display: Display,
    points: Vec<Vec3>,
    binding: Arc<ViewBinding>,
    /// The camera of the first picture, and what it was worked out for.
    first: Option<(Shot, Camera)>,
    /// When it began to turn.
    turning: Option<f64>,
}

impl GifPreview {
    fn camera(&mut self, shot: Shot) -> Camera {
        match self.first {
            Some((known, camera)) if known == shot => camera,
            _ => {
                let camera = shot.camera(&self.points);
                self.first = Some((shot, camera));
                camera
            }
        }
    }
}

impl Panels {
    /// Asks how it should look first.
    pub fn choose_gif(&mut self) {
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        open.canvas.upload(&self.gpu, &open.vehicle);
        open.vehicle.show_materials(&self.gpu, &open.canvas.document);
        let (vehicle, display) = (open.vehicle.clone(), turntable::shown(&self.display));
        let worn = self.backpack.worn(&open.vehicle).cloned();
        let points = turntable::points(&vehicle, worn.as_deref(), &display);
        let binding = Arc::new(self.gpu.view_binding(Filter::Smooth));
        let preview = GifPreview { vehicle, worn, display, points, binding, first: None, turning: None };
        self.dialog = Some(Dialog::Gif(Box::new(preview)));
    }

    pub fn show_gif_choice(&mut self, ctx: &egui::Context, mut preview: Box<GifPreview>) {
        let (mut save, mut cancel) = (false, false);
        let shown = Modal::new(Id::unique("gif")).show(ctx, |ui| {
            ui.set_width(WIDTH + CHOICES + 16.0);
            ui.heading("Export GIF");
            ui.label("A looping picture of the model turning round once.");
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.vertical(|ui| {
                    ui.set_width(WIDTH);
                    self.gif_preview(ui, &mut preview);
                });
                ui.vertical(|ui| {
                    ui.set_width(CHOICES);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.gif_camera(ui, &preview);
                    ui.add_space(10.0);
                    self.gif_background(ui);
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                save = ui.add(egui::Button::new("Save as...").selected(true)).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if !(save || cancel || shown.should_close()) {
            self.dialog = Some(Dialog::Gif(preview));
            return;
        }
        self.error = self.settings.save().err().map(|error| format!("{error:#}"));
        if save {
            self.save_gif(ctx);
        }
    }

    /// Where the camera is now.
    fn shot(&self) -> Option<Shot> {
        let camera = &self.open.as_ref()?.model_view.camera;
        Some(self.settings.now.gif.shot.unwrap_or_else(|| Shot::from(camera)))
    }

    fn gif_backdrop(&self) -> Option<[u8; 3]> {
        match self.settings.now.gif.background {
            GifBackground::View => Some(self.settings.now.look.background()),
            GifBackground::Dark => Some([22, 24, 28]),
            GifBackground::Light => Some([242, 244, 245]),
            GifBackground::Own => Some(self.settings.now.gif.colour),
            GifBackground::None => None,
        }
    }

    fn gif_preview(&mut self, ui: &mut egui::Ui, preview: &mut GifPreview) {
        const DEGREES_PER_POINT: f32 = 0.45;
        let Some(mut shot) = self.shot() else { return };
        let (rect, response) = ui.allocate_exact_size(vec2(WIDTH, WIDTH / turntable::ASPECT), Sense::drag());
        let response = response.on_hover_cursor(egui::CursorIcon::Grab);
        let scrolled = if response.hovered() { ui.input(|input| input.smooth_scroll_delta().y) } else { 0.0 };
        if response.dragged() || scrolled != 0.0 {
            let by = response.drag_delta() * DEGREES_PER_POINT;
            shot.start = (shot.start + by.x + 180.0).rem_euclid(360.0) - 180.0;
            shot.tilt = (shot.tilt + by.y).clamp(*Shot::TILTS.start(), *Shot::TILTS.end());
            shot.zoom = (shot.zoom * (scrolled * 0.003).exp()).clamp(*Shot::ZOOMS.start(), *Shot::ZOOMS.end());
            self.settings.now.gif.shot = Some(shot);
        }

        match self.gif_backdrop() {
            Some([r, g, b]) => drop(ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(r, g, b))),
            None => checks(ui, rect),
        }
        let mut camera = preview.camera(shot);
        if let Some(began) = preview.turning {
            let length = turntable::FRAMES as f64 * f64::from(turntable::DELAY) / 100.0;
            let share = ((ui.input(|input| input.time) - began) / length).fract() as f32;
            camera = camera.turned(if self.settings.now.gif.is_reversed { -share } else { share });
            ui.ctx().request_repaint();
        }
        let globals = turntable::globals(&preview.vehicle, &preview.display, &camera);
        let (vehicle, worn, display) = (preview.vehicle.clone(), preview.worn.clone(), preview.display.clone());
        paint_in_front(ui, rect, &self.gpu, &preview.binding, globals, move |pass| {
            if let Some(worn) = &worn {
                worn.draw(pass);
            }
            vehicle.draw(pass, &display, None, None);
        });
        ui.horizontal(|ui| {
            let mut is_turning = preview.turning.is_some();
            if switch(ui, &mut is_turning, "Turning").changed() {
                preview.turning = is_turning.then(|| ui.input(|input| input.time));
            }
            ui.weak("Drag the picture to move the camera, scroll to zoom");
        });
    }

    fn gif_camera(&mut self, ui: &mut egui::Ui, preview: &GifPreview) {
        let Some(mut shot) = self.shot() else { return };
        ui.strong("Camera");
        // a slider rounds what it is given, which alone is no change
        let mut is_changed = false;
        let mut slider = |ui: &mut egui::Ui, label, value: &mut f32, range, suffix, is_logarithmic, hint| {
            let mut shown = *value;
            let slider = Slider::new(&mut shown, range).logarithmic(is_logarithmic).max_decimals(0).suffix(suffix);
            if setting(ui, label, |ui| ui.add(slider)).on_hover_text(hint).changed() {
                (*value, is_changed) = (shown, true);
            }
        };
        let hint = "What the first picture shows: 0 is the front, 90 the right side, -90 the left, 180 the rear";
        slider(ui, "Start", &mut shot.start, Shot::STARTS, "\u{b0}", false, hint);
        let hint = "0 is level with it, 90 looks straight down, and below 0 is from under it";
        slider(ui, "Tilt", &mut shot.tilt, Shot::TILTS, "\u{b0}", false, hint);
        let hint = "100% is as large as it can be all the way round. Above that, parts of it are cut off";
        let mut percent = shot.zoom * 100.0;
        let range = Shot::ZOOMS.start() * 100.0..=Shot::ZOOMS.end() * 100.0;
        slider(ui, "Zoom", &mut percent, range, "%", true, hint);
        if is_changed {
            shot.zoom = (percent / 100.0).clamp(*Shot::ZOOMS.start(), *Shot::ZOOMS.end());
            self.settings.now.gif.shot = Some(shot);
        }
        switch(ui, &mut self.settings.now.gif.is_reversed, "Turn the other way");
        ui.horizontal(|ui| {
            if ui.button("Use the 3D view").on_hover_text("Its direction and how near it is").clicked()
                && let Some(open) = &self.open
            {
                self.settings.now.gif.shot = Some(Shot::like(&open.model_view.camera, &preview.points));
            }
            let gif = &mut self.settings.now.gif;
            let hint = "It looks from where the 3D view does each time, and all of the model is in the picture";
            let can_reset = gif.shot.is_some() || gif.is_reversed;
            if ui.add_enabled(can_reset, egui::Button::new("Reset")).on_hover_text(hint).clicked() {
                (gif.shot, gif.is_reversed) = (None, false);
            }
        });
    }

    fn gif_background(&mut self, ui: &mut egui::Ui) {
        let gif = &mut self.settings.now.gif;
        ui.strong("Behind it");
        for (background, label) in [
            (GifBackground::View, "The background of the 3D view"),
            (GifBackground::Dark, "Dark"),
            (GifBackground::Light, "Light"),
            (GifBackground::Own, "My own colour"),
            (GifBackground::None, "None: see-through"),
        ] {
            ui.horizontal(|ui| {
                ui.radio_value(&mut gif.background, background, label);
                if background == GifBackground::Own
                    && self.palettes.button(ui, &self.remembered.now.colours, &mut gif.colour)
                {
                    gif.background = background;
                }
            });
        }
        if gif.background == GifBackground::None {
            ui.weak("Edges are a little rougher, and clear glass with nothing behind it becomes a hole.");
        }
    }

    fn save_gif(&mut self, ctx: &egui::Context) {
        let Some(open) = &self.open else { return };
        let dialog = rfd::FileDialog::new().add_filter("GIF", &["gif"]);
        if let Some(path) = dialog.set_file_name(format!("{}.gif", open.vehicle.file_name())).save_file() {
            self.gif_to(ctx, path);
        }
    }

    pub fn gif_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        let (Some(shot), background) = (self.shot(), self.gif_backdrop()) else { return };
        let Some(open) = &mut self.open else { return };
        open.canvas.settle();
        open.canvas.upload(&self.gpu, &open.vehicle);
        open.vehicle.show_materials(&self.gpu, &open.canvas.document);
        let turntable = Turntable {
            gpu: self.gpu.clone(),
            vehicle: open.vehicle.clone(),
            worn: self.backpack.worn(&open.vehicle).cloned(),
            display: turntable::shown(&self.display),
            shot,
            is_reversed: self.settings.now.gif.is_reversed,
            background,
        };
        let percent = Arc::new(AtomicU32::new(0));
        let done = percent.clone();
        self.start(ctx, format!("Making {}", path.display()), None, move || {
            turntable.save(&path, &done)?;
            Ok(Done::MadeGif(path))
        });
        self.show_percent(percent);
    }
}

/// What programs show where a picture is see-through.
fn checks(ui: &egui::Ui, rect: Rect) {
    const SIDE: f32 = 12.0;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, Color32::from_gray(150));
    for row in 0..(rect.height() / SIDE).ceil() as usize {
        for column in (row % 2..(rect.width() / SIDE).ceil() as usize).step_by(2) {
            let corner = rect.min + vec2(column as f32, row as f32) * SIDE;
            painter.rect_filled(Rect::from_min_size(corner, vec2(SIDE, SIDE)), 0.0, Color32::from_gray(190));
        }
    }
}
