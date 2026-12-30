//! Keeps the lists of what was used, and the favourites.

use std::path::Path;

use crate::app::Panels;
use crate::vehicle::Vehicle;

impl Panels {
    /// Keeps what goes into the lists by itself. That a damaged file is not written was said at the start.
    fn keep_remembered(&mut self) {
        if self.remembered.problem.is_none()
            && let Err(error) = self.remembered.save()
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    pub fn remember_project(&mut self, path: &Path) {
        self.recent_projects.retain(|other| other != path);
        self.recent_projects.insert(0, path.to_owned());
        if self.remembered.now.note_project(path) {
            self.keep_remembered();
        }
    }

    /// Notes the colours that were used and what is being painted.
    pub fn remember_painting(&mut self) {
        let class = |vehicle: &Vehicle| vehicle.class.clone();
        if self.remembered.now.note_painting(&mut self.palettes, self.open.as_mut(), class) {
            self.keep_remembered();
        }
    }

    pub fn toggle_favourite(&mut self, class: &str) {
        self.remembered.now.toggle_favourite(class);
        self.error = self.remembered.save().err().map(|error| format!("{error:#}"));
    }
}
