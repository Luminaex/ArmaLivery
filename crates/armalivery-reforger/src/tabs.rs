//! What is open at once: a tab for each, in a strip under the bar. The one in front is `Workspace::open`; the others wait
//! behind it as they were left.

use std::fs;
use std::path::Path;

use eframe::egui::{self, Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, vec2};
use egui_phosphor::regular as icon;
use paint_ui::model::Display;
use paint_ui::open::Open;
use paint_ui::shortcuts::Action;

use crate::app::Workspace;
use crate::identity::Identity;
use crate::tasks::Next;
use crate::vehicle::Vehicle;

/// Of the strip.
pub const HEIGHT: f32 = 32.0;
/// Of a tab, as long as there is room for all of them.
const WIDTH: f32 = 230.0;

/// A tab that is not in front.
pub struct Behind {
    open: Open<Vehicle>,
    display: Display,
    exported_as: ExportedAs,
}

/// The mod that something open is exported as.
pub struct ExportedAs {
    pub identity: Identity,
    /// What the project's file has of it.
    pub saved: Option<Identity>,
    /// What was written of the next version for the Workshop.
    pub change_notes: String,
}

/// What a click in the strip asks for.
enum Click {
    Show(usize),
    Close(usize),
    New,
}

impl ExportedAs {
    /// As a mod of its own.
    pub fn new(name: String) -> Self {
        Self { identity: Identity::new(name), saved: None, change_notes: String::new() }
    }

    /// Whether the project's file would lose its name or which version is on the Workshop.
    fn is_unsaved(&self) -> bool {
        match &self.saved {
            Some(saved) => *saved != self.identity,
            None => self.identity.published().is_some(),
        }
    }
}

impl Workspace {
    /// How many tabs there are, with an empty one in front.
    fn tab_count(&self) -> usize {
        self.behind.len() + 1
    }

    /// Everything that is open and the number of its tab, from the left.
    pub fn tabs(&self) -> impl Iterator<Item = (usize, &Open<Vehicle>, &ExportedAs)> {
        let (left, right) = self.behind.split_at(self.place);
        let front = self.open.as_ref().map(|open| (self.place, open, &self.exported_as));
        let behind = |first: usize| {
            move |(number, tab)| {
                let Behind { open, exported_as, .. }: &Behind = tab;
                (first + number, open, exported_as)
            }
        };
        let (left, right) = (left.iter().enumerate(), right.iter().enumerate());
        left.map(behind(0)).chain(front).chain(right.map(behind(self.place + 1)))
    }

    /// What is open, in any order.
    pub fn tabs_mut(&mut self) -> impl Iterator<Item = &mut Open<Vehicle>> {
        self.open.iter_mut().chain(self.behind.iter_mut().map(|tab| &mut tab.open))
    }

    /// Leaves the tab in front as it is, for another one to take its place.
    fn put_behind(&mut self) {
        self.editor().step(|_| {}); // which ends what is being typed
        self.unfinished = None;
        self.error = None;
        if let Some(mut open) = self.open.take() {
            open.canvas.settle();
            open.hover = None;
            let exported_as = std::mem::replace(&mut self.exported_as, ExportedAs::new(String::new()));
            self.behind.insert(self.place, Behind { open, display: self.display.clone(), exported_as });
        }
    }

    /// Takes one of those behind to the front, where nothing is open.
    fn take_front(&mut self, number: usize) {
        let Behind { open, display, exported_as } = self.behind.remove(number);
        (self.open, self.display, self.exported_as, self.place) = (Some(open), display, exported_as, number);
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
    pub fn add_tab(&mut self, open: Open<Vehicle>, exported_as: ExportedAs) {
        self.new_tab();
        self.display.switched_off_slots.clear();
        self.display.parts = open.vehicle.start();
        self.display.model = open.vehicle.path.clone();
        self.exported_as = exported_as;
        self.open = Some(open);
    }

    /// Once it is saved or the user does not want it.
    pub fn close_tab(&mut self, number: usize) {
        let closed = if number == self.place {
            let front = self.open.take();
            self.exported_as = ExportedAs::new(String::new());
            self.unfinished = None;
            if !self.behind.is_empty() {
                self.take_front(self.place.min(self.behind.len() - 1));
            }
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
        self.tabs().find(|(_, open, _)| is_open_from(open, project)).map(|(number, ..)| number)
    }

    /// Whether a project is open in a tab that is not in front.
    pub fn is_behind(&self, project: &Path) -> bool {
        self.behind.iter().any(|tab| is_open_from(&tab.open, project))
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
                let content = self.tabs().find(|(other, ..)| *other == number);
                let content = content.map(|(_, open, exported_as)| (open, is_unsaved(open, exported_as)));
                click = tab(ui, content, number, number == self.place, width).or(click.take());
            }
            if self.open.is_some() {
                let new = egui::Button::new(icon::PLUS).frame_when_inactive(false);
                let hint = self.shortcuts.hint("Open something else as well, in a tab of its own", Action::NewTab);
                if ui.add(new).on_hover_text(hint).clicked() {
                    click = Some(Click::New);
                }
            }
        });
        // a key may have started something in this frame that is about the tab in front
        match click.filter(|_| !self.is_blocked()) {
            Some(Click::Show(number)) => self.show_tab(number),
            Some(Click::Close(number)) => self.request(ui.ctx(), Next::CloseTab(number)),
            Some(Click::New) => self.new_tab(),
            None => {}
        }
    }
}

/// Whether closing it would lose something.
pub fn is_unsaved(open: &Open<Vehicle>, exported_as: &ExportedAs) -> bool {
    open.canvas.document.has_unsaved_changes() || exported_as.is_unsaved()
}

fn is_open_from(open: &Open<Vehicle>, project: &Path) -> bool {
    open.project.as_ref().is_some_and(|own| is_same_file(own, project))
}

/// Also under another name for the same place, unless the file is gone.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// What its tab, and a question about it, call something that is open.
pub fn title(open: &Open<Vehicle>) -> String {
    let project = open.project.as_ref().and_then(|path| path.file_stem());
    project.map_or_else(|| open.vehicle.name.clone(), |name| name.to_string_lossy().into_owned())
}

/// `content`: what is open and whether it is unsaved; `None` for the start screen.
fn tab(
    ui: &mut egui::Ui,
    content: Option<(&Open<Vehicle>, bool)>,
    number: usize,
    is_front: bool,
    width: f32,
) -> Option<Click> {
    let (space, _) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
    let rect = space.with_min_y(space.top() + 5.0);
    let id = ui.scope_id().with(("project tab", number));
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
    let mark = if content.is_some_and(|(_, is_unsaved)| is_unsaved) { "* " } else { "" };
    let text = format!("{mark}{}", content.map_or_else(|| "New".to_owned(), |(open, _)| title(open)));
    let font = egui::TextStyle::Body.resolve(ui.style());
    let inside = rect.with_min_x(rect.left() + 10.0).with_max_x(close.rect.left() - 4.0);
    ui.painter_at(inside).text(inside.left_center(), Align2::LEFT_CENTER, text, font, colour);
    if close.hovered() {
        painter.rect_filled(close.rect, 4.0, visuals.widgets.active.weak_bg_fill);
    }
    let colour = if is_hovered || is_front { colour } else { Color32::TRANSPARENT };
    painter.text(close.rect.center(), Align2::CENTER_CENTER, icon::X, egui::FontId::proportional(12.0), colour);

    let hint = content.map_or_else(
        || "Choose what to open here".to_owned(),
        |(open, is_unsaved)| {
            let file =
                open.project.as_ref().map_or("not saved as a project yet".into(), |path| path.display().to_string());
            let state = if is_unsaved { "\nThere are changes that are not saved" } else { "" };
            format!("{} ({})\n{file}{state}", open.vehicle.name, open.vehicle.short())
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
