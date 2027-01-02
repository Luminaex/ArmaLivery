//! The 3D view and the UV view. The left button paints in both; the others move the view.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, Event, PointerButton, Pos2, Rect, Response, Sense, Shape, Stroke, TouchId, TouchPhase,
};
use eframe::egui_wgpu;
use egui_phosphor::regular as icon;
use glam::{Mat4, Vec2, Vec3};
use paint_core::mirrored;

use crate::camera::Camera;
use crate::canvas::{Canvas, Kind, Move, Place, Target, Tool};
use crate::controls::{Drag, Mouse};
use crate::gpu::{Filter, Globals, Gpu, Pass, Picture, ViewBinding};
use crate::model::{Display, Model, Opened, SharedTexels, Worn};
use crate::selecting::{SelectionMarks, Sight};
use crate::theme;
use crate::transforming::Handles;

const HIGHLIGHT_FILL: Color32 = Color32::from_rgba_premultiplied(110, 72, 0, 110);
const HIGHLIGHT_LINE: Stroke = Stroke { width: 1.5, color: Color32::from_rgb(255, 210, 63) };
const RING: Stroke = Stroke { width: 1.5, color: Color32::WHITE };
/// For the brush on the other side of the model.
const MIRRORED_RING: Stroke = Stroke { width: 1.5, color: Color32::from_rgb(140, 200, 255) };
const RING_EDGE: Stroke = Stroke { width: 3.5, color: Color32::from_black_alpha(140) };
/// Along what something was caught by.
const GUIDE: Stroke = Stroke { width: 2.0, color: Color32::from_rgb(255, 80, 200) };
const ZOOM_PER_POINT: f32 = 0.004;
/// How much larger the brush gets when it is dragged for that. 70 points double it.
const SIZE_PER_POINT: f32 = 0.01;
/// The surface is looked up this often along the pointer's way, in points.
const LOOKUP_STEP: f32 = 0.5;
/// Neighbouring lookups on a surface seen at a grazing angle are up to this many points apart on it.
const JUMP: f32 = 5.0;
/// Wireframe lines are drawn this much nearer than the surface they lie on, as a share of the distance.
const LINE_OFFSET: f32 = 0.002;

/// What the pointer is on, in either view.
#[derive(Debug, Clone, PartialEq)]
pub struct Hover {
    /// More than one when several parts share the spot on the texture.
    pub triangles: Vec<usize>,
    pub uv: Vec2,
}

/// What a view needs to show and paint a model.
pub struct Work<'a, V> {
    pub model: &'a Arc<V>,
    pub canvas: &'a mut Canvas,
    pub tool: &'a mut Tool,
    pub display: &'a Display,
    /// To be highlighted when the pointer is in the other view.
    pub hover: Option<&'a Hover>,
    /// To be marked, if wanted.
    pub shared: Option<&'a Arc<SharedTexels>>,
    pub selected: Option<&'a Arc<SelectionMarks>>,
    /// Drawn on the model, and in the way of the pointer.
    pub worn: Option<&'a Arc<Worn>>,
    /// Why nothing was painted.
    pub error: &'a mut Option<String>,
    pub mouse: &'a Mouse,
    /// Behind the model and the texture.
    pub background: [u8; 3],
}

impl<V: Opened> Work<'_, V> {
    fn paint(&mut self, target: Target, sight: &Sight<'_>, moves: &[Move]) {
        let result = self.canvas.paint(self.model, self.display, self.tool, target, sight, moves);
        if result.is_err() || moves.iter().any(|step| matches!(step, Move::Begin { .. })) {
            *self.error = result.err().map(|error| format!("{error:#}"));
        }
    }

    fn moves(
        &self,
        trail: &mut Trail,
        ui: &egui::Ui,
        response: &Response,
        between: impl Fn(Pen, Pen) -> Vec<Move>,
    ) -> Vec<Move> {
        let rope = if self.tool.is_brush() { self.tool.smoothing } else { 0.0 };
        trail.moves(ui, response, rope, between)
    }

    /// The marks of the selection and whether to tint it. While paint is being moved, the box shows where it is.
    fn shown_selection(&self) -> Option<(Arc<SelectionMarks>, bool)> {
        let selected = self.selected.filter(|_| !self.canvas.is_transforming())?;
        Some((selected.clone(), self.tool.kind == Kind::Select))
    }

    /// Before the pointer's moves are looked at.
    fn prepare(&mut self, ui: &egui::Ui, target: Target, sight: &Sight<'_>) {
        if self.tool.kind == Kind::Transform {
            let is_still = !ui.input(|input| input.pointer.any_down());
            self.canvas.prepare_transform(self.model, self.display, target, sight, is_still);
        }
    }

    /// The outline that is being drawn, or the box of the transform tool.
    fn draw_marks(&self, ui: &egui::Ui, rect: Rect, target: Target, sight: &Sight<'_>, is_drawn_here: bool) {
        let on_screen = |at: Vec2| rect.center() + egui::vec2(at.x, at.y);
        if let Some(points) = self.canvas.outline().filter(|points| is_drawn_here && points.len() > 1) {
            let points: Vec<_> = points.iter().copied().map(on_screen).collect();
            // a lasso is closed with a straight line
            ring(ui, rect, Some(points), RING);
        }
        if self.tool.kind.has_box() {
            for other in self.canvas.others(self.tool, target, sight) {
                ring(ui, rect, Some(other.corners.map(on_screen).to_vec()), HIGHLIGHT_LINE);
            }
        }
        if self.tool.kind.has_box()
            && let Some(handles) = self.canvas.handles(self.tool, target, sight)
        {
            draw_handles(ui, rect, &handles, on_screen);
            for guide in self.canvas.guides(target) {
                let [Some(from), Some(to)] = guide.line.map(|end| sight.at(end)) else { continue };
                draw_guide(ui, rect, [from, to].map(on_screen), guide.label.as_deref());
            }
        }
    }
}

pub struct ModelView {
    gpu: Arc<Gpu>,
    binding: Arc<ViewBinding>,
    pub camera: Camera,
    trail: Trail,
}

impl ModelView {
    pub fn new(gpu: &Arc<Gpu>, model: &Model) -> Self {
        let camera = Camera::framing(model.mesh.min, model.mesh.max);
        let binding = Arc::new(gpu.view_binding(Filter::Smooth));
        Self { gpu: gpu.clone(), binding, camera, trail: Trail::default() }
    }

    /// Returns what the pointer is on, and the view's response.
    pub fn show<V: Opened>(&mut self, ui: &mut egui::Ui, mut work: Work<'_, V>) -> (Option<Hover>, Response) {
        let (model, display, hover, worn) = (work.model, work.display, work.hover, work.worn);
        let mouse = work.mouse;
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let aspect = rect.width() / rect.height().max(1.0);
        let ray_at = |camera: &Camera, pos: Pos2| {
            let at = (pos - rect.center()) / (rect.size() / 2.0);
            camera.ray(Vec2::new(at.x, -at.y), aspect)
        };

        let sizing = self.trail.size_brush(ui, &response, &mut work);
        let drag = Vec2::new(response.drag_delta().x, response.drag_delta().y);
        let held = [PointerButton::Middle, PointerButton::Secondary].into_iter().find(|&b| response.dragged_by(b));
        let held = held.filter(|_| sizing.is_none());
        match held.and_then(|button| mouse.buttons.drag(button, ui.input(|input| input.modifiers.shift))) {
            Some(Drag::Pan) => self.camera.pan(drag * mouse.pan, rect.width(), rect.height()),
            Some(Drag::Orbit) => self.camera.orbit(drag * mouse.orbit),
            None => {}
        }
        let scroll = scroll_over(ui, &response);
        if let Some(pos) = response.hover_pos().filter(|_| scroll != 0.0) {
            let ray = ray_at(&self.camera, pos);
            let hit = model.pick(ray, display).map(|hit| hit.distance);
            self.camera.zoom((-scroll * ZOOM_PER_POINT * mouse.zoom).exp(), ray, hit);
        }

        let camera = self.camera;
        let place_at = |pos: Pos2| {
            let ray = ray_at(&camera, pos);
            let hit = model.pick(ray, display)?;
            if worn.is_some_and(|worn| worn.covers(ray, hit.distance)) {
                return None;
            }
            let metres_per_point = (ray_at(&camera, pos + egui::vec2(1.0, 0.0)).direction - ray.direction).length();
            let uvs = model.mesh.uvs_in_square(hit.triangle);
            Some(Place {
                at: ray.origin + ray.direction * hit.distance,
                normal: model.mesh.normal(hit.triangle),
                jump: JUMP * metres_per_point * hit.distance,
                uv: uvs.iter().zip(hit.weights).map(|(&uv, weight)| uv * weight).sum(),
                triangle: Some(hit.triangle),
            })
        };
        let view_projection = self.camera.view_projection(aspect);
        let sight = Sight {
            projection: view_projection,
            half: half_of(rect),
            eye: Some(self.camera.eye()),
            worn: worn.map(|worn| &**worn),
            snap: ui.input(|input| input.modifiers.shift),
            is_centred: ui.input(|input| input.modifiers.alt),
            is_free: ui.input(|input| input.modifiers.command),
        };
        work.prepare(ui, Target::Model, &sight);
        let moves = work.moves(&mut self.trail, ui, &response, |from, to| {
            let at = from_middle(rect, to.pos);
            if work.tool.kind == Kind::Select && work.tool.select.shape.is_drawn() {
                return vec![Move::To { at, place: None, pressure: 1.0 }]; // only the view counts
            }
            if work.tool.kind.has_box() {
                return vec![Move::To { at, place: place_at(to.pos), pressure: 1.0 }];
            }
            let steps = (from.pos.distance(to.pos) / LOOKUP_STEP).ceil().max(1.0) as usize;
            let along = (1..=steps).map(|step| from.lerp(to, step as f32 / steps as f32));
            along.map(|pen| Move::To { at, place: place_at(pen.pos), pressure: pen.pressure }).collect()
        });
        work.paint(Target::Model, &sight, &moves);

        let picks_triangles = work.tool.picks_triangles();
        let wireframe = display.wireframe || picks_triangles;
        let shown = Display { wireframe, dark_grid: theme::is_bright(work.background), ..display.clone() };
        let (drawn, shared, worn) = (model.clone(), work.shared.cloned(), worn.cloned());
        let selected = work.shown_selection();
        let globals = Globals {
            view_projection,
            eye: self.camera.eye(),
            line_offset: LINE_OFFSET,
            light: model.light(display, &self.camera),
            lit: if display.lit { 1.0 } else { 0.0 },
        };
        let [red, green, blue] = work.background;
        let background = Color32::from_rgb(red, green, blue);
        ui.painter_at(rect).rect_filled(rect, 0.0, background);
        paint(ui, rect, &self.gpu, &self.binding, globals, move |pass| {
            if let Some(worn) = &worn {
                worn.draw(pass);
            }
            drawn.draw(pass, &shown, shared.as_deref(), selected.as_ref().map(|(marks, tinted)| (&**marks, *tinted)));
        });

        if model.shows_materials(display) {
            let (at, font) = (rect.left_bottom() + egui::vec2(8.0, -6.0), egui::FontId::proportional(12.0));
            let text = format!("{}  Materials are approximate", icon::INFO);
            // the background can be the user's own
            let weak = ui.visuals().weak_text_color();
            let can_be_read = theme::contrast(weak, background) >= 4.5;
            let colour = if can_be_read { weak } else { theme::readable_on(background) };
            ui.painter_at(rect).text(at, egui::Align2::LEFT_BOTTOM, text, font, colour);
        }

        let to_screen = |p: Vec3| sight.at(p).map(|at| rect.center() + egui::vec2(at.x, at.y));
        let pointer = sizing.or(pointer_over(&response));
        let mark = |triangle: usize| {
            if let [Some(a), Some(b), Some(c)] = model.mesh.corners(triangle).map(to_screen) {
                highlight(ui, rect, [a, b, c]);
            }
        };
        hover.iter().filter(|_| pointer.is_none()).flat_map(|hover| &hover.triangles).for_each(|&t| mark(t));

        let has_tip = shows_tip(ui, &response, work.tool) || sizing.is_some();
        let place = self.trail.draw_rope(ui, rect).or(pointer).and_then(place_at);
        // the one that a click takes
        if let Some(triangle) = place.as_ref().and_then(|place| place.triangle).filter(|_| picks_triangles)
            && model.mesh.group_of(triangle).slot.is_some()
        {
            mark(triangle);
        }
        if let Some(place) = &place
            && let Some(radius) = work.tool.radius(model, Target::Model).filter(|_| has_tip)
        {
            let (side, up) = place.normal.any_orthonormal_pair();
            let around = |turn: Vec2| place.at + (side * turn.x + up * turn.y) * radius;
            if work.tool.mirror && !work.canvas.paints_picture(work.tool) {
                ring(ui, rect, circle().map(|turn| to_screen(mirrored(around(turn)))).collect(), MIRRORED_RING);
            }
            ring(ui, rect, circle().map(|turn| to_screen(around(turn))).collect(), RING);
        }
        if work.tool.kind == Kind::Clone
            && let Some(source) = work.canvas.clone_source(Target::Model, place.map(|place| place.at))
        {
            cross(ui, rect, to_screen(source));
        }
        work.draw_marks(ui, rect, Target::Model, &sight, self.trail.brush.is_some());
        let on = place.map(|place| Hover { triangles: place.triangle.into_iter().collect(), uv: place.uv });
        (on, response)
    }
}

pub struct UvView {
    gpu: Arc<Gpu>,
    binding: Arc<ViewBinding>,
    /// Screen size of the texture's longer side as a share of the largest that fits, and where its middle is relative to
    /// the view's middle, in points.
    zoom: f32,
    offset: egui::Vec2,
    pub wireframe: bool,
    trail: Trail,
}

impl UvView {
    pub fn new(gpu: &Arc<Gpu>) -> Self {
        let binding = Arc::new(gpu.view_binding(Filter::Pixels));
        Self {
            gpu: gpu.clone(),
            binding,
            zoom: 1.0,
            offset: egui::Vec2::ZERO,
            wireframe: true,
            trail: Trail::default(),
        }
    }

    pub fn fit(&mut self) {
        (self.zoom, self.offset) = (1.0, egui::Vec2::ZERO);
    }

    /// Where the texture is on screen. It keeps its own proportions.
    fn square(&self, view: Rect, size: [u32; 2]) -> Rect {
        let size = egui::vec2(size[0] as f32, size[1] as f32);
        let fit = (view.size() * 0.95 / size).min_elem();
        Rect::from_center_size(view.center() + self.offset, size * fit * self.zoom)
    }

    /// As [`ModelView::show`], for one slot. Triangles that are switched off in the 3D view are not found.
    pub fn show<V: Opened>(&mut self, ui: &mut egui::Ui, mut work: Work<'_, V>, slot: usize) -> Option<Hover> {
        let (model, display, hover) = (work.model, work.display, work.hover);
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let layout = &model.slots[slot];
        let sizing = self.trail.size_brush(ui, &response, &mut work);
        let is_dragged = response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle);
        if is_dragged && sizing.is_none() {
            self.offset += response.drag_delta();
        }
        let scroll = scroll_over(ui, &response);
        if let Some(pos) = response.hover_pos().filter(|_| scroll != 0.0) {
            let zoom = (self.zoom * (scroll * ZOOM_PER_POINT * work.mouse.zoom).exp()).clamp(0.2, 200.0);
            let from_middle = pos - rect.center();
            self.offset = from_middle - (from_middle - self.offset) * (zoom / self.zoom);
            self.zoom = zoom;
        }

        let square = self.square(rect, layout.size);
        let texels = Vec2::new(layout.size[0] as f32, layout.size[1] as f32);
        let uv_at = |pos: Pos2| {
            let at = (pos - square.min) / square.size();
            Vec2::new(at.x, at.y)
        };
        let projection = uv_projection(square, rect);
        let sight = Sight {
            projection: projection * Mat4::from_scale(texels.recip().extend(1.0)),
            half: half_of(rect),
            eye: None,
            worn: None,
            snap: ui.input(|input| input.modifiers.shift),
            is_centred: ui.input(|input| input.modifiers.alt),
            is_free: ui.input(|input| input.modifiers.command),
        };
        work.prepare(ui, Target::Texture(slot), &sight);
        let moves = work.moves(&mut self.trail, ui, &response, |from, to| {
            let uv = uv_at(to.pos);
            let at = (uv * texels).extend(0.0);
            let place = |at: Vec3, uv| Place { at, normal: Vec3::Z, jump: f32::INFINITY, uv, triangle: None };
            let to_there =
                Move::To { at: from_middle(rect, to.pos), place: Some(place(at, uv)), pressure: to.pressure };
            if !work.tool.picks_triangles() {
                return vec![to_there];
            }
            // none on the way is left out
            let steps = (from.pos.distance(to.pos) / LOOKUP_STEP).ceil() as usize;
            let along = (1..steps).map(|step| from.pos.lerp(to.pos, step as f32 / steps as f32));
            let along = along.map(|pos| {
                let uv = uv_at(pos);
                let place = place((uv * texels).extend(0.0), uv);
                Move::To { at: from_middle(rect, pos), place: Some(place), pressure: to.pressure }
            });
            along.chain([to_there]).collect()
        });
        work.paint(Target::Texture(slot), &sight, &moves);

        let globals =
            Globals { view_projection: projection, eye: Vec3::ZERO, line_offset: 0.0, light: Vec3::ZERO, lit: 0.0 };
        let (drawn, wireframe, shared) =
            (model.clone(), self.wireframe || work.tool.picks_triangles(), work.shared.cloned());
        let selected = work.shown_selection();
        let [red, green, blue] = work.background;
        ui.painter_at(rect).rect_filled(rect, 0.0, Color32::from_rgb(red, green, blue));
        paint(ui, rect, &self.gpu, &self.binding, globals, move |pass| {
            drawn.draw_uv(
                pass,
                slot,
                wireframe,
                shared.as_deref(),
                selected.as_ref().map(|(marks, tinted)| (&**marks, *tinted)),
            );
        });

        let to_screen = |uv: Vec2| square.min + egui::vec2(uv.x, uv.y) * square.size();
        let pointer = sizing.or(pointer_over(&response));
        if let Some(hover) = hover.filter(|_| pointer.is_none()) {
            let in_slot = |&&t: &&usize| model.mesh.group_of(t).slot == Some(slot);
            let mut found = hover.triangles.iter().filter(in_slot).peekable();
            if found.peek().is_some() {
                // single triangles can be too small to spot
                ui.painter_at(rect).add(Shape::circle_stroke(to_screen(hover.uv), 7.0, HIGHLIGHT_LINE));
            }
            for &triangle in found {
                highlight(ui, rect, model.mesh.uvs_in_square(triangle).map(to_screen));
            }
        }

        let has_tip = shows_tip(ui, &response, work.tool) || sizing.is_some();
        let uv = self.trail.draw_rope(ui, rect).or(pointer).map(uv_at);
        if work.tool.kind == Kind::Clone
            && let Some(source) =
                work.canvas.clone_source(Target::Texture(slot), uv.map(|uv| (uv * texels).extend(0.0)))
        {
            cross(ui, rect, Some(to_screen(source.truncate() / texels)));
        }
        work.draw_marks(ui, rect, Target::Texture(slot), &sight, self.trail.brush.is_some());
        let uv = uv?;
        if let Some(radius) = work.tool.radius(model, Target::Texture(slot)).filter(|_| has_tip) {
            ring(ui, rect, Some(circle().map(|turn| to_screen(uv + turn * radius / texels)).collect()), RING);
        }
        let triangles = model.shown_at(slot, uv, display);
        if work.tool.picks_triangles() {
            for &triangle in &triangles {
                highlight(ui, rect, model.mesh.uvs_in_square(triangle).map(to_screen));
            }
        }
        (!triangles.is_empty()).then_some(Hover { triangles, uv })
    }
}

/// Follows the pointer while the paint button is held.
#[derive(Default)]
struct Trail {
    /// Where the brush was last; `None` while nothing is painted.
    brush: Option<Pen>,
    /// How far the brush is behind the pointer in this stroke, in points.
    rope: f32,
    stylus: Stylus,
    /// Where the brush stays while a drag changes its size.
    sizing: Option<Pos2>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pen {
    pos: Pos2,
    /// 0 to 1; 1 for a mouse.
    pressure: f32,
}

impl Pen {
    fn lerp(self, to: Self, share: f32) -> Self {
        Self { pos: self.pos.lerp(to.pos, share), pressure: self.pressure + (to.pressure - self.pressure) * share }
    }
}

/// How hard a pen is pressed. Windows' pens arrive as touches, each just before the pointer event it stands for, and a
/// pen that is not pressed at all has no force. Not tried with a real tablet.
#[derive(Default)]
struct Stylus {
    touching: Option<(TouchId, f32)>,
    /// Seen over the screen without touching it, so it is a pen and not a finger.
    hovering: Option<TouchId>,
}

impl Stylus {
    fn follow(&mut self, id: TouchId, phase: TouchPhase, force: Option<f32>) {
        match (phase, &mut self.touching) {
            (TouchPhase::Start, None) => {
                let unknown = if self.hovering == Some(id) { 0.0 } else { 1.0 };
                self.touching = Some((id, force.unwrap_or(unknown)));
            }
            (TouchPhase::Move, Some((touching, pressure))) if *touching == id => {
                *pressure = force.unwrap_or(*pressure);
            }
            (TouchPhase::Move, None) => self.hovering = Some(id),
            (TouchPhase::End | TouchPhase::Cancel, Some((touching, _))) if *touching == id => self.touching = None,
            _ => {} // another finger
        }
    }

    /// A mouse always presses in full.
    fn pressure(&self) -> f32 {
        self.touching.map_or(1.0, |(_, pressure)| pressure)
    }
}

impl Trail {
    /// Alt and a drag with the right button change the brush's size: larger to the right. Returns where the brush is
    /// shown meanwhile. The drag is only this if Alt was held as it began.
    fn size_brush<V>(&mut self, ui: &egui::Ui, response: &Response, work: &mut Work<'_, V>) -> Option<Pos2> {
        if response.drag_started_by(PointerButton::Secondary)
            && ui.input(|input| input.modifiers.alt)
            && work.tool.is_brush()
            && !work.canvas.is_painting()
        {
            self.sizing = ui.input(|input| input.pointer.press_origin());
        }
        self.sizing.take_if(|_| !response.dragged_by(PointerButton::Secondary));
        if self.sizing.is_some() {
            work.tool.resize((response.drag_delta().x * SIZE_PER_POINT).exp());
        }
        self.sizing
    }

    /// This frame's moves. Every event counts, not only where the pointer ended up. `between` looks up the way from one
    /// position to the next, without the first one. `rope`: how far the brush of a new stroke stays behind.
    fn moves(
        &mut self,
        ui: &egui::Ui,
        response: &Response,
        rope: f32,
        between: impl Fn(Pen, Pen) -> Vec<Move>,
    ) -> Vec<Move> {
        // on this view and not on something in front of it, also when the button was released within the same frame
        let is_ours = response.is_pointer_button_down_on() || response.contains_pointer();
        let mut out = Vec::new();
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                Event::Touch { id, phase, force, .. } => self.stylus.follow(id, phase, force),
                Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers }
                    if is_ours && response.rect.contains(pos) =>
                {
                    let pen = Pen { pos, pressure: self.stylus.pressure() };
                    self.brush = Some(pen);
                    self.rope = if modifiers.alt { 0.0 } else { rope };
                    out.push(Move::Begin { alt: modifiers.alt, shift: modifiers.shift, command: modifiers.command });
                    out.extend(between(pen, pen));
                }
                Event::PointerMoved(pos) => {
                    if let Some(brush) = &mut self.brush {
                        let way = pos - brush.pos;
                        let slack = way.length() - self.rope;
                        if slack > 0.0 {
                            let to =
                                Pen { pos: brush.pos + way * (slack / way.length()), pressure: self.stylus.pressure() };
                            out.extend(between(std::mem::replace(brush, to), to));
                        }
                    }
                }
                Event::PointerButton { button: PointerButton::Primary, pressed: false, .. } if self.brush.is_some() => {
                    self.brush = None;
                    out.push(Move::End);
                }
                _ => {}
            }
        }
        // the release never arrives when the window loses the pointer
        if self.brush.is_some() && !ui.input(|input| input.pointer.primary_down()) {
            self.brush = None;
            out.push(Move::End);
        }
        out
    }

    /// Shows how far the brush is behind the pointer. Returns where it is, while something is painted.
    fn draw_rope(&self, ui: &egui::Ui, rect: Rect) -> Option<Pos2> {
        let brush = self.brush?.pos;
        if self.rope > 0.0
            && let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
        {
            ui.painter_at(rect).line_segment([brush, pointer], HIGHLIGHT_LINE);
        }
        Some(brush)
    }
}

/// Where the pointer is, unless it is moving the view.
fn pointer_over(response: &Response) -> Option<Pos2> {
    let moves_view = response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle);
    response.hover_pos().filter(|_| !moves_view)
}

/// Whether to draw the brush's outline. The tools without one, and Alt, which picks a colour
/// or a place to copy from, show a cross instead.
fn shows_tip(ui: &egui::Ui, response: &Response, tool: &Tool) -> bool {
    let has_tip = tool.is_brush() && !ui.input(|input| input.modifiers.alt);
    if tool.kind.has_box() && response.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::Move);
    } else if !has_tip && response.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    has_tip
}

/// A place on the view, as [`Sight::at`] gives it.
fn from_middle(rect: Rect, pos: Pos2) -> Vec2 {
    let at = pos - rect.center();
    Vec2::new(at.x, at.y)
}

fn half_of(rect: Rect) -> Vec2 {
    Vec2::new(rect.width(), rect.height()) / 2.0
}

/// The box around what is transformed: its corners and sides resize it, the round handle turns it.
fn draw_handles(ui: &egui::Ui, rect: Rect, handles: &Handles, on_screen: impl Fn(Vec2) -> Pos2) {
    let painter = ui.painter_at(rect);
    let corners = handles.corners.map(&on_screen);
    let (top, knob) = (corners[0] + (corners[1] - corners[0]) / 2.0, on_screen(handles.knob));
    for line in [RING_EDGE, HIGHLIGHT_LINE] {
        painter.line_segment([top, knob], line);
        painter.add(Shape::closed_line(corners.to_vec(), line));
    }
    for corner in corners.into_iter().chain(handles.sides().map(|(_, middle)| on_screen(middle))) {
        let square = Rect::from_center_size(corner, egui::Vec2::splat(9.0));
        painter.rect(square, 0.0, Color32::WHITE, Stroke::new(1.5, Color32::BLACK), egui::StrokeKind::Outside);
    }
    painter.circle(knob, 5.5, Color32::WHITE, Stroke::new(1.5, Color32::BLACK));
}

fn draw_guide(ui: &egui::Ui, rect: Rect, line: [Pos2; 2], label: Option<&str>) {
    let painter = ui.painter_at(rect);
    painter.line_segment(line, RING_EDGE);
    painter.line_segment(line, GUIDE);
    if let Some(label) = label {
        let galley = painter.layout_no_wrap(label.to_owned(), egui::FontId::proportional(14.0), Color32::WHITE);
        let at = Rect::from_center_size(line[1] + (line[1] - line[0]).normalized() * 28.0, galley.size());
        painter.rect_filled(at.expand(3.0), 3.0, RING_EDGE.color);
        painter.galley(at.min, galley, Color32::WHITE);
    }
}

fn circle() -> impl Iterator<Item = Vec2> {
    const POINTS: usize = 48;
    (0..POINTS).map(|i| Vec2::from_angle(i as f32 / POINTS as f32 * std::f32::consts::TAU))
}

/// The brush's outline; `None` when a part of it is behind the viewer.
fn ring(ui: &egui::Ui, rect: Rect, points: Option<Vec<Pos2>>, line: Stroke) {
    if let Some(points) = points {
        let painter = ui.painter_at(rect);
        painter.add(Shape::closed_line(points.clone(), RING_EDGE));
        painter.add(Shape::closed_line(points, line));
    }
}

/// Marks where the clone tool copies from; `None` when that is behind the viewer.
fn cross(ui: &egui::Ui, rect: Rect, middle: Option<Pos2>) {
    const HALF: f32 = 8.0;
    let Some(middle) = middle else { return };
    for line in [RING_EDGE, HIGHLIGHT_LINE] {
        for side in [egui::vec2(HALF, 0.0), egui::vec2(0.0, HALF)] {
            ui.painter_at(rect).line_segment([middle - side, middle + side], line);
        }
    }
}

/// Takes the 0 to 1 square to `square` within `view`.
fn uv_projection(square: Rect, view: Rect) -> Mat4 {
    let scale = square.size() / view.size() * 2.0;
    let corner = (square.min - view.min) / view.size() * 2.0;
    Mat4::from_translation(Vec3::new(corner.x - 1.0, 1.0 - corner.y, 0.5))
        * Mat4::from_scale(Vec3::new(scale.x, -scale.y, 1.0))
}

fn scroll_over(ui: &egui::Ui, response: &Response) -> f32 {
    if response.hovered() { ui.input(|input| input.smooth_scroll_delta().y) } else { 0.0 }
}

fn paint(
    ui: &egui::Ui,
    rect: Rect,
    gpu: &Arc<Gpu>,
    view: &Arc<ViewBinding>,
    globals: Globals,
    draw: impl Fn(&mut Pass<'_>) + Send + Sync + 'static,
) {
    let picture = Picture { gpu: gpu.clone(), view: view.clone(), globals, draw, is_in_front: false };
    ui.painter_at(rect).add(egui_wgpu::Callback::new_paint_callback(rect, picture));
}

/// A picture in a window that can lie over the 3D view.
pub fn paint_in_front(
    ui: &egui::Ui,
    rect: Rect,
    gpu: &Arc<Gpu>,
    view: &Arc<ViewBinding>,
    globals: Globals,
    draw: impl Fn(&mut Pass<'_>) + Send + Sync + 'static,
) {
    let picture = Picture { gpu: gpu.clone(), view: view.clone(), globals, draw, is_in_front: true };
    ui.painter_at(rect).add(egui_wgpu::Callback::new_paint_callback(rect, picture));
}

fn highlight(ui: &egui::Ui, rect: Rect, corners: [Pos2; 3]) {
    ui.painter_at(rect).add(Shape::convex_polygon(corners.to_vec(), HIGHLIGHT_FILL, HIGHLIGHT_LINE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_uv_square_lands_where_it_is_shown() {
        let view = Rect::from_min_size(Pos2::new(100.0, 50.0), egui::vec2(400.0, 200.0));
        let square = Rect::from_min_size(Pos2::new(200.0, 50.0), egui::vec2(100.0, 100.0));
        let projection = uv_projection(square, view);
        assert_eq!(projection.project_point3(Vec3::ZERO).truncate(), Vec2::new(-0.5, 1.0));
        assert_eq!(projection.project_point3(Vec3::new(1.0, 1.0, 0.0)).truncate(), Vec2::new(0.0, 0.0));
    }

    /// The moves that a view makes of some frames of events. The way between two events is not split up.
    fn moves_of(frames: Vec<Vec<Event>>, rope: f32) -> Vec<Move> {
        let ctx = egui::Context::default();
        let (mut trail, mut out) = (Trail::default(), Vec::new());
        // the first frame only makes the view known
        for events in [vec![]].into_iter().chain(frames) {
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0));
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                let (_, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
                out.extend(trail.moves(ui, &response, rope, |_, to| {
                    let at = Vec3::new(to.pos.x, to.pos.y, 0.0);
                    let place = Place { at, normal: Vec3::Z, jump: 0.0, uv: Vec2::ZERO, triangle: None };
                    vec![Move::To { at: Vec2::ZERO, place: Some(place), pressure: to.pressure }]
                }));
            });
            output.textures_delta.clear(); // nothing is drawn
        }
        out
    }

    /// Where the brush went and how hard it was pressed there.
    fn way(moves: &[Move]) -> Vec<(f32, f32)> {
        let place = |step: &Move| match step {
            Move::To { place, pressure, .. } => Some((place.unwrap().at.x, *pressure)),
            _ => None,
        };
        moves.iter().filter_map(place).collect()
    }

    fn button(x: f32, pressed: bool) -> Event {
        let modifiers = egui::Modifiers::NONE;
        Event::PointerButton { pos: Pos2::new(x, 100.0), button: PointerButton::Primary, pressed, modifiers }
    }

    fn moved(x: f32) -> Event {
        Event::PointerMoved(Pos2::new(x, 100.0))
    }

    fn touch(x: f32, phase: TouchPhase, force: Option<f32>) -> Event {
        let (device_id, id) = (egui::TouchDeviceId(1), TouchId(7));
        Event::Touch { device_id, id, phase, pos: Pos2::new(x, 100.0), force }
    }

    #[test]
    fn a_pen_paints_as_hard_as_it_is_pressed_and_a_mouse_in_full() {
        // as egui-winit passes a pen on: it hovers, comes down without any force yet, and leaves
        let pen = vec![
            vec![touch(90.0, TouchPhase::Move, None), moved(90.0)],
            vec![touch(100.0, TouchPhase::Start, None), moved(100.0), button(100.0, true)],
            vec![
                touch(110.0, TouchPhase::Move, Some(0.25)),
                moved(110.0),
                touch(120.0, TouchPhase::Move, Some(0.75)),
                moved(120.0),
            ],
            vec![touch(120.0, TouchPhase::End, None), button(120.0, false), Event::PointerGone],
        ];
        let mouse = vec![vec![moved(200.0), button(200.0, true)], vec![moved(210.0)], vec![button(210.0, false)]];
        let moves = moves_of(pen.into_iter().chain(mouse).collect(), 0.0);
        assert_eq!(way(&moves), [(100.0, 0.0), (110.0, 0.25), (120.0, 0.75), (200.0, 1.0), (210.0, 1.0)]);
        assert_eq!(moves.iter().filter(|step| **step == Move::End).count(), 2);

        // a finger without force
        let finger = vec![vec![touch(50.0, TouchPhase::Start, None), moved(50.0), button(50.0, true)]];
        assert_eq!(way(&moves_of(finger, 0.0)), [(50.0, 1.0)]);
    }

    #[test]
    fn a_smoothed_brush_is_pulled_on_a_rope() {
        let stroke = vec![
            vec![moved(100.0), button(100.0, true)],
            vec![moved(115.0), moved(95.0)],
            vec![moved(130.0), moved(125.0), moved(150.0)],
            vec![button(150.0, false)],
        ];
        let xs = |rope| way(&moves_of(stroke.clone(), rope)).iter().map(|(x, _)| *x).collect::<Vec<_>>();
        assert_eq!(xs(20.0), [100.0, 110.0, 130.0]);
        assert_eq!(xs(0.0), [100.0, 115.0, 95.0, 130.0, 125.0, 150.0]);
    }
}
