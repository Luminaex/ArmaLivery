//! What the program remembers so that it is at hand the next time: recent projects, colours and models, and favourites.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::Panels;
use crate::kept::Keep;
use crate::palettes::Colour;

const MOST_PROJECTS: usize = 8;
const MOST_COLOURS: usize = 16;
const MOST_PAINTED: usize = 12;

/// The newest come first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    projects: Vec<PathBuf>,
    pub colours: Vec<Colour>,
    /// Classes of what was painted.
    pub painted: Vec<String>,
    /// Classes, in the order they were chosen.
    pub favourites: Vec<String>,
}

impl Keep for Remembered {
    const WHAT: &str = "the recent projects and colours and the favourites";

    fn is_usable(&self) -> bool {
        true
    }
}

impl Remembered {
    /// Those whose files are there. The others stay in the list, as their drive may only be away.
    pub fn projects_there(&self) -> Vec<PathBuf> {
        self.projects.iter().filter(|path| path.exists()).cloned().collect()
    }

    pub fn is_favourite(&self, class: &str) -> bool {
        self.favourites.iter().any(|favourite| favourite == class)
    }

    fn toggle_favourite(&mut self, class: &str) {
        if self.is_favourite(class) {
            self.favourites.retain(|favourite| favourite != class);
        } else {
            self.favourites.push(class.to_owned());
        }
    }
}

/// Puts it first. Returns whether that changed anything.
fn put_first<T: PartialEq>(list: &mut Vec<T>, new: T, most: usize) -> bool {
    if list.first() == Some(&new) {
        return false;
    }
    list.retain(|old| *old != new);
    list.insert(0, new);
    list.truncate(most);
    true
}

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
        if put_first(&mut self.remembered.now.projects, path.to_owned(), MOST_PROJECTS) {
            self.keep_remembered();
        }
    }

    /// Notes the colours that were used and what is being painted.
    pub fn remember_painting(&mut self) {
        let mut used = self.palettes.chosen.take();
        let mut painted = None;
        if let Some(open) = self.open.as_mut().filter(|open| !open.canvas.is_painting()) {
            used = open.canvas.painted_with.take().or(used);
            if !open.is_remembered && (open.project.is_some() || open.canvas.document.has_unsaved_changes()) {
                open.is_remembered = true;
                painted = Some(open.vehicle.class.clone());
            }
        }
        let lists = &mut self.remembered.now;
        let is_new_colour = used.is_some_and(|colour| put_first(&mut lists.colours, Colour(colour), MOST_COLOURS));
        let is_new_model = painted.is_some_and(|class| put_first(&mut lists.painted, class, MOST_PAINTED));
        if is_new_colour || is_new_model {
            self.keep_remembered();
        }
    }

    pub fn toggle_favourite(&mut self, class: &str) {
        self.remembered.now.toggle_favourite(class);
        self.error = self.remembered.save().err().map(|error| format!("{error:#}"));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::kept::Kept;

    #[test]
    fn lists_have_the_newest_first_and_an_end() {
        let mut list = Vec::new();
        for new in [1, 2, 3, 2] {
            assert!(put_first(&mut list, new, 3));
        }
        assert!(!put_first(&mut list, 2, 3));
        assert_eq!(list, [2, 3, 1]);
        put_first(&mut list, 4, 3);
        assert_eq!(list, [4, 2, 3]);
    }

    #[test]
    fn lists_are_kept_and_a_damaged_file_is_left_alone() {
        let folder = std::env::temp_dir().join(format!("armalivery_remembered_{}", std::process::id()));
        let path = folder.join("remembered.json");
        let mut kept = Kept::<Remembered>::load(path.clone());
        assert!(kept.problem.is_none() && !folder.exists());
        kept.now.projects = vec![folder.join("gone.armalivery"), path.clone()];
        kept.now.colours = vec![Colour([255, 0, 16])];
        kept.now.toggle_favourite("B_Heli_Transport_01_F");
        kept.now.toggle_favourite("C_Hatchback_01_F");
        kept.now.toggle_favourite("B_Heli_Transport_01_F");
        kept.save().unwrap();
        let again = Kept::<Remembered>::load(path.clone());
        assert_eq!(again.now, kept.now);
        assert_eq!(again.now.projects_there(), std::slice::from_ref(&path), "files that are gone are not offered");
        assert!(again.now.is_favourite("C_Hatchback_01_F") && !again.now.is_favourite("B_Heli_Transport_01_F"));

        for damaged in ["{", r#"{"colours":["red"]}"#] {
            fs::write(&path, damaged).unwrap();
            let kept = Kept::<Remembered>::load(path.clone());
            assert!(kept.problem.as_ref().unwrap().contains("remembered.json"), "{damaged}");
            assert!(kept.save().is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
