//! Which textures are laid out alike, so that paint fits on one as it does on the other: a model's part has the same UVs
//! whatever image the class gives it, such as its other colours. Names say nothing about it.

use std::collections::HashMap;

use crate::catalogue::{Catalogue, Category};

/// Models of their own that have the same UVs as another one wherever a selection has the same name, and that other one.
/// This was measured: `models_that_count_as_one_have_the_same_uvs`.
pub const ALIKE: [(&str, &str); 7] = [
    (r"a3\air_f\heli_light_01\heli_light_01_civil_f.p3d", r"a3\air_f\heli_light_01\heli_light_01_f.p3d"),
    (r"a3\boat_f\boat_armed_01\boat_armed_01_hmg_f.p3d", r"a3\boat_f\boat_armed_01\boat_armed_01_minigun_f.p3d"),
    (r"a3\characters_f_mark\indep\i_fullghillie_f.p3d", r"a3\characters_f_mark\blufor\b_fullghillie_f.p3d"),
    (r"a3\characters_f_mark\opfor\o_fullghillie_f.p3d", r"a3\characters_f_mark\blufor\b_fullghillie_f.p3d"),
    (r"a3\soft_f_bootcamp\offroad_01\offroad_01_repair_civ_f.p3d", r"a3\soft_f\offroad_01\offroad_01_unarmed_f.p3d"),
    (r"a3\soft_f_bootcamp\offroad_01\offroad_01_repair_ig_f.p3d", r"a3\soft_f\offroad_01\offroad_01_unarmed_f.p3d"),
    (r"a3\soft_f_orange\van_02\van_02_medevac_f.p3d", r"a3\soft_f_orange\van_02\van_02_vehicle_f.p3d"),
];

/// The numbers of the layouts, by category and [`Catalogue::slot_keys`]. Only within a category: some objects show the
/// uniforms of all armies on one and the same part.
#[derive(Default)]
pub struct Layouts(HashMap<(Category, String), usize>);

impl Layouts {
    /// Those of all listed classes. Others have odd textures at times that belong to another model.
    pub fn find(catalogue: &Catalogue) -> Self {
        // what each number is a part of, itself at the top
        let mut parents: Vec<usize> = Vec::new();
        let mut parts: HashMap<(Category, &str, String), usize> = HashMap::new();
        let mut layouts: HashMap<(Category, String), usize> = HashMap::new();
        for object in catalogue.objects.iter().filter(|object| object.is_listed) {
            let model =
                ALIKE.iter().find(|(model, _)| *model == object.model).map_or(object.model.as_str(), |(_, m)| m);
            let selections = catalogue.class(&object.config).hidden_selections();
            for (selection, key) in selections.into_iter().zip(catalogue.slot_keys(object)) {
                let mut number_of = |known: Option<usize>| {
                    known.unwrap_or_else(|| {
                        parents.push(parents.len());
                        parents.len() - 1
                    })
                };
                let part = (object.category, model, selection);
                let of_part = number_of(parts.get(&part).copied());
                parts.insert(part, of_part);
                let layout = (object.category, key);
                let of_layout = number_of(layouts.get(&layout).copied());
                layouts.insert(layout, of_layout);
                let (from, to) = (top(&parents, of_layout), top(&parents, of_part));
                parents[from] = to;
            }
        }
        layouts.values_mut().for_each(|number| *number = top(&parents, *number));
        Self(layouts)
    }

    pub fn of(&self, category: Category, key: &str) -> Option<usize> {
        self.0.get(&(category, key.to_owned())).copied()
    }

    /// For each slot of a class the one among `known` that has its paint: the one with its own texture, otherwise one that
    /// is laid out alike. Each of them is used once.
    pub fn places(&self, category: Category, keys: &[String], known: &[&str]) -> Vec<Option<usize>> {
        let mut places = vec![None; keys.len()];
        let layouts: Vec<_> = known.iter().map(|key| self.of(category, key)).collect();
        for exactly in [true, false] {
            for (slot, key) in keys.iter().enumerate() {
                let layout = self.of(category, key);
                let is_it = |&place: &usize| {
                    let fits = if exactly { known[place] == key } else { layout.is_some() && layouts[place] == layout };
                    fits && !places.contains(&Some(place))
                };
                if places[slot].is_none() {
                    places[slot] = (0..known.len()).find(is_it);
                }
            }
        }
        places
    }
}

fn top(parents: &[usize], mut number: usize) -> usize {
    while parents[number] != number {
        number = parents[number];
    }
    number
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_goes_by_its_own_texture_first() {
        let layouts = [("green cab", 0), ("sand cab", 0), ("green box", 1), ("sand box", 1), ("tank", 2)];
        let layouts = Layouts(layouts.map(|(key, number)| ((Category::Truck, key.to_owned()), number)).into());
        let places = |keys: &[&str], known: &[&str]| {
            let keys: Vec<_> = keys.iter().map(|&key| key.to_owned()).collect();
            layouts.places(Category::Truck, &keys, known)
        };
        let green = ["green cab", "green box"];
        assert_eq!(places(&["sand box", "sand cab"], &green), [Some(1), Some(0)], "another colour");
        assert_eq!(places(&["tank", "sand cab"], &green), [None, Some(0)]);
        // both colours were painted by themselves before colours went together
        assert_eq!(places(&["sand cab"], &["green cab", "sand cab"]), [Some(1)]);
        assert_eq!(places(&["sand cab", "green cab"], &["green cab"]), [None, Some(0)]);
        assert_eq!(places(&["other"], &["other", "tank"]), [Some(0)], "without a known layout");
        assert_eq!(places(&["other"], &["something"]), [None]);
        let keys = ["sand cab".to_owned()];
        assert_eq!(layouts.places(Category::Car, &keys, &["green cab"]), [None], "in another category");
    }
}
