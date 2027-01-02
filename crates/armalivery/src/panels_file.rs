//! Where the panels are in the setups whose panels can be moved, and the file that it is kept in.

use egui_dock::{DockState, NodeIndex};
use serde::{Deserialize, Serialize};

use crate::app::Tab;
use crate::appearance::Setup;
use crate::kept::Keep;

/// `None` while they are where they were at first.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Arrangements {
    standard: Option<DockState<Tab>>,
    painter: Option<DockState<Tab>>,
}

impl Keep for Arrangements {
    const WHAT: &str = "the places of the panels";

    /// Every panel has to be there once.
    fn is_usable(&self) -> bool {
        let has_all = |dock: &Option<DockState<Tab>>, setup| {
            let sorted = |dock: &DockState<Tab>| {
                let mut tabs: Vec<_> = dock.iter_all_tabs().map(|(_, tab)| *tab).collect();
                tabs.sort_unstable();
                tabs
            };
            dock.as_ref().is_none_or(|dock| sorted(dock) == sorted(&first(setup)))
        };
        has_all(&self.standard, Setup::Standard) && has_all(&self.painter, Setup::Painter)
    }
}

impl Arrangements {
    pub fn of(&self, setup: Setup) -> DockState<Tab> {
        let kept = match setup {
            Setup::Painter => &self.painter,
            Setup::Standard | Setup::Guided => &self.standard,
        };
        kept.clone().unwrap_or_else(|| first(setup))
    }

    /// `None`: where they were at first.
    pub fn set(&mut self, setup: Setup, dock: Option<DockState<Tab>>) {
        match setup {
            Setup::Painter => self.painter = dock,
            Setup::Standard | Setup::Guided => self.standard = dock,
        }
    }
}

/// How it comes. Guided has panels that stay where they are, so this is not seen there.
fn first(setup: Setup) -> DockState<Tab> {
    let below = vec![Tab::Layers, Tab::Slots, Tab::Material, Tab::Details];
    if setup == Setup::Painter {
        let mut dock = DockState::new(vec![Tab::Model, Tab::Uv]);
        let tree = dock.main_surface_mut();
        let [_, right] = tree.split_right(NodeIndex::root(), 0.76, vec![Tab::Brush]);
        tree.split_below(right, 0.55, below);
        return dock;
    }
    let mut dock = DockState::new(vec![Tab::Model]);
    let tree = dock.main_surface_mut();
    let [_, right] = tree.split_right(NodeIndex::root(), 0.62, vec![Tab::Uv]);
    tree.split_below(right, 0.54, below);
    dock
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::kept::Kept;

    #[test]
    fn only_what_has_every_panel_once_is_used() {
        let folder = std::env::temp_dir().join(format!("armalivery_panels_{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("panels.json");
        assert!(Arrangements::default().is_usable());
        let mut lacking = first(Setup::Standard);
        lacking.retain_tabs(|tab| *tab != Tab::Uv);
        for (standard, painter) in
            [(lacking, None), (first(Setup::Painter), None), (first(Setup::Standard), Some(first(Setup::Standard)))]
        {
            assert!(!Arrangements { standard: Some(standard), painter }.is_usable());
        }
        let both = Arrangements { standard: Some(first(Setup::Standard)), painter: Some(first(Setup::Painter)) };
        assert!(both.is_usable());

        fs::write(&path, r#"{"standard":{"surfaces":[]}}"#).unwrap();
        let damaged = Kept::<Arrangements>::load(path.clone());
        assert!(damaged.problem.is_some() && damaged.save().is_err());
        assert!(damaged.now.of(Setup::Painter).find_tab(&Tab::Brush).is_some());
        fs::remove_dir_all(&folder).unwrap();
    }
}
