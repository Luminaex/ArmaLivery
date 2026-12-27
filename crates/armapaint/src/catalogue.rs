//! What the game's configs say: which classes can be retextured, what they are called and how they start out.

use std::collections::{BTreeMap, HashMap, HashSet};

use a3_formats::config::{self, Class, Entry, Value};
use a3_formats::odol::{self, Animation, Effect};
use a3_formats::stringtable;
use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::game_files::{GameFiles, normalise};

pub struct Catalogue {
    pub files: GameFiles,
    vehicles: Class,
    /// Retexturable classes, sorted by category and name.
    pub objects: Vec<Object>,
}

pub struct Object {
    /// A `CfgVehicles` class, or for a uniform the `CfgWeapons` item.
    pub class: String,
    /// The `CfgVehicles` class with the model and the textures: for a uniform the soldier it is worn as.
    pub config: String,
    pub name: String,
    pub category: Category,
    pub faction: String,
    /// Game path of the model.
    pub model: String,
    /// The others are opened by their exact class name only.
    pub is_listed: bool,
}

/// What is painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Vehicle,
    /// Shown on the soldier it is worn as.
    Uniform,
    Backpack,
}

impl Subject {
    pub const ALL: [(Self, &str); 3] =
        [(Self::Vehicle, "Vehicles"), (Self::Uniform, "Uniforms"), (Self::Backpack, "Backpacks")];

    /// What its list offers.
    pub fn categories(self) -> &'static [Category] {
        use Category::*;
        match self {
            Self::Vehicle => &[Helicopter, Plane, Car, Truck, Boat, Armour, Static, Object],
            Self::Uniform => &[Service, Civilian, Military],
            Self::Backpack => &[Bag, Kit],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Helicopter,
    Plane,
    Car,
    Truck,
    Boat,
    Armour,
    Static,
    Object,
    /// A soldier or civilian by its own class. Not listed: the uniform it wears is.
    Person,
    /// Uniforms of the police, medics and aid workers.
    Service,
    Civilian,
    Military,
    Bag,
    /// Folded weapons and drones.
    Kit,
}

impl Category {
    pub fn subject(self) -> Subject {
        match self {
            Self::Person | Self::Service | Self::Civilian | Self::Military => Subject::Uniform,
            Self::Bag | Self::Kit => Subject::Backpack,
            _ => Subject::Vehicle,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Helicopter => "Helicopters",
            Self::Plane => "Planes",
            Self::Car => "Cars",
            Self::Truck => "Trucks",
            Self::Boat => "Boats",
            Self::Armour => "Armour",
            Self::Static => "Static weapons",
            Self::Object => "Objects",
            Self::Person => "People",
            Self::Service => "Police, medical and aid",
            Self::Civilian => "Civilian",
            Self::Military => "Military",
            Self::Bag => "Bags",
            Self::Kit => "Weapon and drone bags",
        }
    }
}

/// The first base class found among a class's ancestors decides its category.
const BASE_CLASSES: [(&str, Category); 12] = [
    ("staticweapon", Category::Static),
    ("camanbase", Category::Person),
    ("van_01_base_f", Category::Truck),
    ("van_02_base_f", Category::Car),
    ("tractor_01_base_f", Category::Truck),
    ("truck_f", Category::Truck),
    ("wheeled_apc_f", Category::Armour),
    ("tank", Category::Armour),
    ("plane", Category::Plane),
    ("helicopter", Category::Helicopter),
    ("ship", Category::Boat),
    ("car", Category::Car),
];

/// Gendarmerie and IDAP.
const SERVICE_FACTIONS: [&str; 2] = ["blu_gen_f", "civ_idap_f"];
const SERVICE_WORD: &str = "paramedic";
const CIVILIAN_SIDE: f64 = 3.0;
/// Parade uniforms are in the civilian faction, but have one of these in their names.
const MILITARY_TAGS: [&str; 5] = ["[NATO]", "[CSAT]", "[AAF]", "[LDF]", "[US]"];

impl Catalogue {
    pub fn load(files: GameFiles) -> Result<Self> {
        let parsed = files
            .configs
            .par_iter()
            .map(|path| config::parse(&files.read(path)?).with_context(|| format!("could not read {path}")))
            .collect::<Result<Vec<_>>>()?;
        let mut vehicles = Class::default();
        let mut weapons = Class::default();
        let mut factions = Class::default();
        for mut root in parsed {
            for (name, target) in
                [("cfgvehicles", &mut vehicles), ("cfgweapons", &mut weapons), ("cfgfactionclasses", &mut factions)]
            {
                if let Some(Entry::Class(class)) = root.entries.remove(name) {
                    target.merge(class);
                }
            }
        }
        let mut texts = HashMap::new();
        for path in &files.stringtables {
            let xml = String::from_utf8(files.read(path)?).with_context(|| format!("{path} is not UTF-8"))?;
            for (key, text) in stringtable::english(&xml) {
                texts.entry(key).or_insert(text);
            }
        }
        let mut out = Self { files, vehicles, objects: Vec::new() };
        out.objects = out.scan(&weapons, &factions, &texts)?;
        Ok(out)
    }

    /// Every class with hiddenSelections and a model this program reads: public vehicles, and all uniforms and backpacks.
    fn scan(&self, weapons: &Class, factions: &Class, texts: &HashMap<String, String>) -> Result<Vec<Object>> {
        let text = |value: &str| match value.strip_prefix('$') {
            Some(key) => texts.get(&key.to_lowercase()).map_or(key, String::as_str).to_owned(),
            None => value.to_owned(),
        };
        // scope is not looked up in the ancestors: a class that does not state it is not meant to be listed
        let is_public = |class: &Class| class.value("scope").and_then(Value::as_number) == Some(2.0);
        let mut found = Vec::new();
        for (key, class) in self.vehicles.classes() {
            let config = self.class(key);
            let category = config.category();
            if is_public(class) || category.subject() == Subject::Backpack {
                let name = text(config.text("displayname").unwrap_or_default());
                found.push((class, config, name, category, is_public(class) && category != Category::Person));
            }
        }
        for (key, class) in weapons.classes() {
            let item = ClassConfig::new(weapons, key);
            let Some(config) = item.uniform_class().map(|worn_as| self.class(worn_as)) else { continue };
            let name = text(item.text("displayname").unwrap_or_default());
            let category = config.uniform_category(&name);
            let is_listed = item.value("scope").and_then(Value::as_number) == Some(2.0);
            found.push((class, config, name, category, is_listed));
        }

        let mut readable = HashMap::new();
        let mut objects = Vec::new();
        for (class, config, name, category, is_listed) in found {
            if config.hidden_selections().is_empty() {
                continue;
            }
            let Some(model) = config.text("model").and_then(|model| self.files.find(model, ".p3d")) else { continue };
            let is_readable = match readable.get(&model) {
                Some(&known) => known,
                None => {
                    let found = odol::supported_version(&self.files.read_start(&model, 8)?).is_some();
                    readable.insert(model.clone(), found);
                    found
                }
            };
            if !is_readable {
                continue;
            }
            let faction = config.text("faction").unwrap_or_default();
            let faction_name =
                factions.class(&faction.to_lowercase()).and_then(|f| f.value("displayname")).and_then(Value::as_text);
            objects.push(Object {
                class: class.name.clone(),
                config: config.name().to_owned(),
                name,
                category,
                faction: text(faction_name.unwrap_or(faction)),
                model,
                is_listed,
            });
        }
        objects.sort_by_cached_key(|o| (o.category, o.name.to_lowercase(), o.class.to_lowercase()));
        Ok(objects)
    }

    pub fn object(&self, class: &str) -> Result<&Object> {
        let found = self.objects.iter().find(|o| o.class.eq_ignore_ascii_case(class));
        found.with_context(|| format!("{class} is not a class that can be retextured"))
    }

    /// A `CfgVehicles` class together with its ancestors.
    pub fn class(&self, name: &str) -> ClassConfig<'_> {
        ClassConfig::new(&self.vehicles, name)
    }
}

pub struct ClassConfig<'a> {
    /// The class first, then its ancestors, by lower-case name.
    chain: Vec<(String, &'a Class)>,
}

impl<'a> ClassConfig<'a> {
    fn new(vehicles: &'a Class, name: &str) -> Self {
        let mut chain: Vec<(String, &Class)> = Vec::new();
        let mut next = Some(name.to_lowercase());
        while let Some(name) = next {
            let Some(class) = vehicles.class(&name) else { break };
            if chain.iter().any(|(seen, _)| *seen == name) {
                break;
            }
            chain.push((name, class));
            next = class.base.as_ref().map(|base| base.to_lowercase());
        }
        Self { chain }
    }

    /// As the config writes it.
    fn name(&self) -> &'a str {
        self.chain.first().map_or("", |(_, class)| &class.name)
    }

    fn value(&self, name: &str) -> Option<&'a Value> {
        self.chain.iter().find_map(|(_, class)| class.value(name))
    }

    fn text(&self, name: &str) -> Option<&'a str> {
        self.value(name).and_then(Value::as_text)
    }

    fn texts(&self, name: &str) -> Vec<&'a str> {
        let values = self.value(name).and_then(Value::as_array).unwrap_or_default();
        values.iter().filter_map(Value::as_text).collect()
    }

    /// The retexturable slots: lower-case names of the model's selections.
    pub fn hidden_selections(&self) -> Vec<String> {
        self.texts("hiddenselections").into_iter().map(str::to_lowercase).collect()
    }

    /// The texture of each slot as a normalised game path. An empty one hides the slot in game; a missing one leaves the
    /// model's own texture.
    pub fn hidden_selection_textures(&self) -> Vec<String> {
        self.texts("hiddenselectionstextures").into_iter().map(normalise).collect()
    }

    /// For a `CfgWeapons` item: the `CfgVehicles` class that wears it, if it is a uniform.
    fn uniform_class(&self) -> Option<&'a str> {
        let info = |class: &'a Class| class.class("iteminfo").and_then(|info| info.value("uniformclass"));
        self.chain.iter().find_map(|(_, class)| info(class)).and_then(Value::as_text)
    }

    /// For the class a uniform is worn as. `name`: what the uniform is called.
    fn uniform_category(&self, name: &str) -> Category {
        let faction = self.text("faction").unwrap_or_default().to_lowercase();
        let is_civilian = self.value("side").and_then(Value::as_number) == Some(CIVILIAN_SIDE);
        if SERVICE_FACTIONS.contains(&faction.as_str()) || name.to_lowercase().contains(SERVICE_WORD) {
            Category::Service
        } else if is_civilian && !MILITARY_TAGS.iter().any(|tag| name.contains(tag)) {
            Category::Civilian
        } else {
            Category::Military
        }
    }

    fn category(&self) -> Category {
        if self.value("isbackpack").and_then(Value::as_number) == Some(1.0) {
            let is_kit = self.chain.iter().any(|(_, class)| class.class("assembleinfo").is_some());
            return if is_kit { Category::Kit } else { Category::Bag };
        }
        let ancestors: HashSet<&str> = self.chain.iter().map(|(name, _)| name.as_str()).collect();
        let found = BASE_CLASSES.iter().find(|(base, _)| ancestors.contains(base));
        found.map_or(Category::Object, |&(_, category)| category)
    }

    /// The value that drives an animation on a freshly spawned vehicle of this class.
    ///
    /// It comes from the `AnimationSources` class, or is 1 when `animationList` gives it a chance of at least a half.
    /// Sources the engine drives (damage, doors, engine speed) start at 0.
    pub fn start_value(&self) -> impl Fn(&Animation) -> f32 + use<> {
        let mut phases: BTreeMap<String, f64> = BTreeMap::new();
        for (_, class) in self.chain.iter().rev() {
            for (name, source) in class.class("animationsources").into_iter().flat_map(Class::classes) {
                let phase = source.value("initphase").and_then(Value::as_number);
                let known = phases.entry(name.to_owned()).or_default();
                *known = phase.unwrap_or(*known);
            }
        }
        let list = self.value("animationlist").and_then(Value::as_array).unwrap_or_default();
        for pair in list.as_chunks::<2>().0 {
            if let [Value::Text(name), Value::Number(chance)] = pair {
                let phase = phases.entry(name.to_lowercase()).or_default();
                if *chance >= 0.5 {
                    *phase = 1.0;
                }
            }
        }
        move |animation| {
            let phase = |name: &str| phases.get(&name.to_lowercase()).copied();
            phase(&animation.name).or(phase(&animation.source)).unwrap_or(0.0) as f32
        }
    }
}

/// The bones that these animations hide on a freshly spawned vehicle. `parents`: the parent of each bone. `start`: as
/// [`ClassConfig::start_value`].
pub fn hidden_bones<'a>(
    animations: impl Iterator<Item = &'a Animation>,
    parents: &[Option<usize>],
    start: impl Fn(&Animation) -> f32,
) -> HashSet<usize> {
    let hidden: HashSet<usize> = animations.filter(|a| hides(a, start(a))).map(|a| a.bone).collect();
    // what hangs off a hidden bone is hidden with it
    let ancestors = |bone| std::iter::successors(Some(bone), |&b: &usize| parents[b]).take(parents.len());
    (0..parents.len()).filter(|&bone| ancestors(bone).any(|b| hidden.contains(&b))).collect()
}

/// Whether an animation hides its bone at a value: while `hide_value <= share <= 1`, or `< unhide_value` when that is set.
/// The share is not clamped: parts that a source adds have a minimum of -1, so they are at 1 (hidden) when the source is
/// at 0 and at 2 (shown) when it is at 1.
pub fn hides(animation: &Animation, value: f32) -> bool {
    const SLACK: f32 = 1e-6;
    let Effect::Hide { hide_value, unhide_value } = animation.effect else { return false };
    let end = if unhide_value > hide_value { unhide_value } else { 1.0 + SLACK };
    (hide_value - SLACK..end).contains(&animation.share(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(name: &str, base: Option<&str>, entries: Vec<(&str, Entry)>) -> (String, Entry) {
        let entries = entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        (name.to_lowercase(), Entry::Class(Class { name: name.into(), base: base.map(Into::into), entries }))
    }

    fn animation(name: &str, bone: usize, min: f32, max: f32) -> Animation {
        let (name, source) = (name.to_owned(), "user".to_owned());
        let effect = Effect::Hide { hide_value: 0.5, unhide_value: -1.0 };
        Animation { name, source, min_value: min, max_value: max, bone, effect }
    }

    #[test]
    fn values_come_from_the_nearest_ancestor() {
        let texts = |t: &[&str]| Entry::Value(Value::Array(t.iter().map(|&t| Value::Text(t.into())).collect()));
        let vehicles = Class {
            entries: [
                class("Car", None, vec![("hiddenselections", texts(&["Camo1", "Camo2"]))]),
                class("Truck_F", Some("Car"), vec![]),
                class("My_Truck", Some("Truck_F"), vec![("hiddenselectionstextures", texts(&[r"\A3\x_co.paa", ""]))]),
            ]
            .into(),
            ..Class::default()
        };
        let truck = ClassConfig::new(&vehicles, "my_TRUCK");
        assert_eq!(truck.hidden_selections(), ["camo1", "camo2"]);
        assert_eq!(truck.hidden_selection_textures(), [r"a3\x_co.paa", ""]);
        assert_eq!(truck.category(), Category::Truck);
    }

    #[test]
    fn start_phases_hide_bones_and_what_hangs_off_them() {
        let number = |n| Entry::Value(Value::Number(n));
        let (_, hide_doors) = class("Hide_Doors", None, vec![("initphase", number(1.0))]);
        let (_, sources) = class("AnimationSources", None, vec![("hide_doors", hide_doors)]);
        let list = Value::Array(vec![Value::Text("Add_Rack".into()), Value::Number(1.0)]);
        let vehicles = Class {
            entries: [
                class("Base", None, vec![("animationsources", sources)]),
                class("Heli", Some("Base"), vec![("animationlist", Entry::Value(list))]),
            ]
            .into(),
            ..Class::default()
        };
        // bones: 0 body, 1 door, 2 door handle, 3 rack (added at 1), 4 bench (added at 1, but not asked for)
        let parents = [None, Some(0), Some(1), Some(0), Some(0)];
        let animations = [
            animation("hide_doors", 1, 0.0, 1.0),
            animation("add_rack", 3, -1.0, 0.0),
            animation("add_bench", 4, -1.0, 0.0),
        ];
        let start = ClassConfig::new(&vehicles, "heli").start_value();
        let hidden = hidden_bones(animations.iter(), &parents, start);
        assert_eq!(hidden, HashSet::from([1, 2, 4]));
    }
}
