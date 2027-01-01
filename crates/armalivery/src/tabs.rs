//! What is open at once: a tab for each, in a strip under the bar. The one in front is `Panels::open`; the others wait
//! behind it as they were left.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, vec2};
use egui_phosphor::regular as icon;

use crate::app::{OpenVehicle, Panels};
use crate::model::Display;
use crate::shortcuts::Action;
use crate::tasks::Next;

/// Of the strip.
pub const HEIGHT: f32 = 32.0;
/// Of a tab, as long as there is room for all of them.
const WIDTH: f32 = 230.0;

/// A tab that is not in front.
pub struct Behind {
    open: OpenVehicle,
    display: Display,
}

/// What a click in the strip asks for.
enum Click {
    Show(usize),
    Close(usize),
    New,
}

impl Panels {
    /// How many tabs there are, with an empty one in front.
    fn tab_count(&self) -> usize {
        self.behind.len() + 1
    }

    /// Everything that is open and the number of its tab, from the left.
    pub fn tabs(&self) -> impl Iterator<Item = (usize, &OpenVehicle)> {
        let (left, right) = self.behind.split_at(self.place);
        let front = self.open.as_ref().map(|open| (self.place, open));
        let left = left.iter().enumerate().map(|(number, tab)| (number, &tab.open));
        let right = right.iter().enumerate().map(|(number, tab)| (self.place + 1 + number, &tab.open));
        left.chain(front).chain(right)
    }

    /// As [`Self::tabs`], in any order.
    pub fn tabs_mut(&mut self) -> impl Iterator<Item = &mut OpenVehicle> {
        self.open.iter_mut().chain(self.behind.iter_mut().map(|tab| &mut tab.open))
    }

    /// Leaves the tab in front as it is, for another one to take its place.
    fn put_behind(&mut self) {
        self.step(|_| {}); // which ends what is being typed
        self.unfinished = None;
        self.seen.forget_document();
        (self.error, self.notice) = (None, None);
        if let Some(mut open) = self.open.take() {
            open.canvas.settle();
            open.hover = None;
            self.behind.insert(self.place, Behind { open, display: self.display.clone() });
        }
    }

    /// Takes one of those behind to the front, where nothing is open.
    fn take_front(&mut self, number: usize) {
        let Behind { open, display } = self.behind.remove(number);
        self.log.write(&format!("Tab {} of {}: {}", number + 1, self.tab_count(), open.vehicle.class));
        (self.open, self.display, self.place) = (Some(open), display, number);
    }

    pub fn show_tab(&mut self, number: usize) {
        if number == self.place {
            return;
        }
        // an empty tab goes when another one is shown
        let is_after_empty = self.open.is_none() && number > self.place;
        self.put_behind();
        self.take_front(if is_after_empty { number - 1 } else { number });
    }

    /// The next one to the right, or with -1 to the left; after the last comes the first.
    pub fn step_tab(&mut self, step: isize) {
        let next = (self.place as isize + step).rem_euclid(self.tab_count() as isize);
        self.show_tab(next as usize);
    }

    /// Shows the start screen in a tab of its own, to choose what is opened there.
    pub fn new_tab(&mut self) {
        self.put_behind();
        self.place = self.behind.len();
        self.choosing = false;
    }

    /// Opens something in a tab of its own.
    pub fn add_tab(&mut self, open: OpenVehicle) {
        self.new_tab();
        self.display.switched_off_slots.clear();
        self.display.parts = open.vehicle.rig.start();
        self.display.extra_starts = open.vehicle.rig.extra_starts();
        self.display.model = open.vehicle.model.clone();
        self.open = Some(open);
    }

    /// Once it is saved or the user does not want it.
    pub fn close_tab(&mut self, number: usize) {
        let closed = if number == self.place {
            let front = self.open.take();
            if !self.behind.is_empty() {
                self.take_front(self.place.min(self.behind.len() - 1));
            }
            self.unfinished = None;
            self.seen.forget_document();
            front
        } else {
            let is_left = number < self.place;
            let closed = self.behind.remove(if is_left { number } else { number - 1 });
            self.place -= usize::from(is_left);
            Some(closed.open)
        };
        if let Some(Err(error)) = closed.map(|open| open.autosave.discard()) {
            self.error = Some(format!("{error:#}"));
        }
    }

    /// The tab that a project is open in.
    pub fn tab_of(&self, project: &Path) -> Option<usize> {
        let wanted = file_at(project)?;
        let is_it = |open: &OpenVehicle| open.project.as_deref().and_then(file_at).as_ref() == Some(&wanted);
        self.tabs().find(|(_, open)| is_it(open)).map(|(number, _)| number)
    }

    /// The strip with all tabs.
    pub fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let mut click = None;
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.horizontal_centered(|ui| {
            ui.add_space(6.0);
            let width = ((ui.available_width() - HEIGHT) / self.tab_count() as f32 - 2.0).min(WIDTH);
            for number in 0..self.tab_count() {
                let open = self.tabs().find(|(other, _)| *other == number).map(|(_, open)| open);
                click = tab(ui, open, number, number == self.place, width).or(click.take());
            }
            if self.open.is_some() {
                let new = egui::Button::new(icon::PLUS).frame_when_inactive(false);
                let hint = self.hint("Open something else as well, in a tab of its own", Action::NewTab);
                if ui.add(new).on_hover_text(hint).clicked() {
                    click = Some(Click::New);
                }
            }
        });
        // a key in the same frame may have begun something that is for the tab in front
        match click.filter(|_| !self.is_blocked()) {
            Some(Click::Show(number)) => self.show_tab(number),
            Some(Click::Close(number)) => self.request(ui.ctx(), Next::CloseTab(number)),
            Some(Click::New) => self.new_tab(),
            None => {}
        }
    }
}

/// The one name of a file, however its path is written. One that is gone, but could be written again, has one too: its folder
/// and its name, in which capital letters do not count.
fn file_at(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().or_else(|| {
        let folder = fs::canonicalize(path.parent()?).ok()?;
        Some(folder.join(path.file_name()?.to_string_lossy().to_lowercase()))
    })
}

/// What its tab, and a question about it, call something that is open.
pub fn title(open: &OpenVehicle) -> String {
    let project = open.project.as_ref().and_then(|path| path.file_stem());
    project.map_or_else(|| open.vehicle.name.clone(), |name| name.to_string_lossy().into_owned())
}

/// `open`: `None` for the start screen.
fn tab(ui: &mut egui::Ui, open: Option<&OpenVehicle>, number: usize, is_front: bool, width: f32) -> Option<Click> {
    let (space, _) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
    let rect = space.with_min_y(space.top() + 5.0);
    // not by its number, which is another one's once a tab before it is closed
    let id = ui.scope_id().with(("project tab", open.map(|open| Arc::as_ptr(&open.vehicle))));
    let response = ui.interact(rect, id, Sense::click());
    let close = Rect::from_center_size(rect.right_center() - vec2(14.0, 0.0), vec2(18.0, 18.0));
    let close = ui.interact(close, id.with("close"), Sense::click());
    let is_hovered = response.hovered() || close.hovered();

    let visuals = ui.visuals();
    let corners = CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 };
    let fill = match (is_front, is_hovered) {
        (true, _) => visuals.panel_fill,
        (false, true) => visuals.widgets.hovered.weak_bg_fill,
        (false, false) => visuals.faint_bg_color,
    };
    let painter = ui.painter_at(rect);
    painter.rect(rect, corners, fill, visuals.widgets.noninteractive.bg_stroke, StrokeKind::Inside);
    if is_front {
        painter.hline(rect.x_range(), rect.top() + 1.0, Stroke::new(3.0, visuals.hyperlink_color));
    }
    let colour = if is_front { visuals.strong_text_color() } else { visuals.text_color() };
    let is_unsaved = open.is_some_and(|open| open.canvas.document.has_unsaved_changes());
    let mark = if is_unsaved { "* " } else { "" };
    let text = format!("{mark}{}", open.map_or_else(|| "New".to_owned(), title));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let inside = rect.with_min_x(rect.left() + 10.0).with_max_x(close.rect.left() - 4.0);
    ui.painter_at(inside).text(inside.left_center(), Align2::LEFT_CENTER, text, font.clone(), colour);
    if close.hovered() {
        painter.rect_filled(close.rect, 4.0, visuals.widgets.active.weak_bg_fill);
    }
    let colour = if is_hovered || is_front { colour } else { Color32::TRANSPARENT };
    painter.text(close.rect.center(), Align2::CENTER_CENTER, icon::X, egui::FontId::proportional(12.0), colour);

    let hint = open.map_or_else(
        || "Choose what to open here".to_owned(),
        |open| {
            let file =
                open.project.as_ref().map_or("not saved as a project yet".into(), |path| path.display().to_string());
            let state = if is_unsaved { "\nThere are changes that are not saved" } else { "" };
            format!("{} ({})\n{file}{state}", open.vehicle.name, open.vehicle.class)
        },
    );
    let response = response.on_hover_text(hint);
    if close.on_hover_text("Close this tab. It asks first if something is not saved").clicked()
        || response.middle_clicked()
    {
        Some(Click::Close(number))
    } else {
        response.clicked().then_some(Click::Show(number))
    }
}
