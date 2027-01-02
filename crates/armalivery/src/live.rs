//! Live test in the game: a small mission in the user's Arma 3 profile whose script shows what was sent to it last, while it
//! runs: everything that is open, side by side.
//!
//! Everything sent gets a number of its own. The game keeps textures it has loaded and the files it has read open, so no
//! name is used twice. The manifest is written last: once it is there, all that it names is complete.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use paint_core::{Document, mips};
use serde::{Deserialize, Serialize};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

use crate::app::OpenVehicle;
use crate::catalogue::{Category, Subject};
use crate::export;
use crate::materials::{Material, ToSend, whole_path};
use crate::mesh::SQUAD_LOGO;
use crate::tabs;
use crate::whole_file;

/// What the editor calls the mission.
pub const NAME: &str = "ArmaLivery_live_test";
/// Why a model of the user's own does not go there.
pub const NOT_OWN: &str = "Only what is in the game can be sent to it. Export the textures and use them in your addon";
const SCRIPT: &str = include_str!("live/init.sqf");
/// Says that the folder is ours.
const MARK: &str = "made_by_ArmaLivery.txt";
const MARK_TEXT: &str = "ArmaLivery made this mission to show in the game what you paint. It writes to the folder \"live\" and \
                         deletes the older textures there. You can delete the whole folder; it is made again when needed.\n";
/// The folder in the mission for what is sent.
const LIVE: &str = "live";

/// The maps that the mission can be on. Each has a mission of its own, and what was sent to one is not in the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum World {
    #[default]
    #[serde(rename = "VR")]
    Vr,
    Altis,
}

impl World {
    pub const ALL: [Self; 2] = [Self::Vr, Self::Altis];

    /// The game's name for it, which the mission's folder ends with.
    pub fn name(self) -> &'static str {
        match self {
            Self::Vr => "VR",
            Self::Altis => "Altis",
        }
    }

    /// What the game's editor calls it.
    pub fn in_editor(self) -> &'static str {
        match self {
            Self::Vr => "Virtual Reality",
            Self::Altis => "Altis",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Vr => "An empty plain, which is there in a moment",
            Self::Altis => {
                "On the runway of the main airport, in daylight among real surroundings. It takes longer to load"
            }
        }
    }

    fn mission(self) -> &'static str {
        match self {
            Self::Vr => include_str!("live/mission.sqm"),
            Self::Altis => include_str!("live/mission_altis.sqm"),
        }
    }
}

/// The user's documents folder, wherever it was moved to.
pub fn documents() -> Result<PathBuf> {
    let folder: String = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders")
        .and_then(|key| key.get_value("Personal"))
        .context("Windows did not say where the documents folder is")?;
    Ok(folder.into())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub folder: PathBuf,
}

/// What stands for the name of the profile that the game makes first.
const DEFAULT_NAME: &str = "Default profile";

impl Profile {
    pub fn is_default(&self) -> bool {
        self.name == DEFAULT_NAME
    }
}

/// The Arma 3 profiles in the documents folder, at least one.
pub fn profiles(documents: &Path) -> Result<Vec<Profile>> {
    let mut found = Vec::new();
    let default = documents.join("Arma 3");
    if default.is_dir() {
        found.push(Profile { name: DEFAULT_NAME.into(), folder: default });
    }
    let others = documents.join("Arma 3 - Other Profiles");
    if others.is_dir() {
        let read = || -> std::io::Result<Vec<_>> { fs::read_dir(&others)?.collect() };
        let mut others = read().with_context(|| format!("could not read {}", others.display()))?;
        others.sort_by_key(|entry| entry.file_name());
        let folders = others.into_iter().filter(|entry| entry.path().is_dir());
        found.extend(
            folders.map(|entry| Profile { name: entry.file_name().to_string_lossy().into(), folder: entry.path() }),
        );
    }
    if found.is_empty() {
        bail!("there is no Arma 3 profile in {}; start the game once to get one", documents.display());
    }
    Ok(found)
}

/// Something that is open, as it is sent.
pub struct Item {
    /// For the player to tell it from the others.
    pub name: String,
    pub class: String,
    pub category: Category,
    /// Whether the model has plates for a squad's logo, which the document may have no slot for.
    pub has_logo_plates: bool,
    pub document: Document,
    pub materials: ToSend,
}

impl Item {
    pub fn of(open: &OpenVehicle) -> Self {
        Self {
            name: tabs::title(open),
            class: open.vehicle.class.clone(),
            category: open.vehicle.category,
            has_logo_plates: open.vehicle.has_logo_plates,
            document: open.canvas.document.clone(),
            materials: open.vehicle.materials.to_send(&open.vehicle.mesh.slots, &open.canvas.document),
        }
    }
}

/// Writes everything that is painted on the items for the mission on that map in `profile`, and the mission itself if it is not there yet.
/// What was sent before and is not among them goes away there. Returns whether the mission's script was an older one, which a
/// preview that is running goes on with.
pub fn send(profile: &Path, world: World, items: &[Item]) -> Result<bool> {
    let (live, was_older) = prepare(profile, world)?;
    let number = newest(&live)? + 1;
    let mut entries = Vec::new();
    for (place, item) in items.iter().enumerate() {
        let start = format!("{number}_{place}");
        let textures = write_textures(&live, &start, item)?.join(",");
        let materials = write_materials(&live, &start, item)?.join(",");
        let kind = match item.category.subject() {
            Subject::Vehicle => "vehicle",
            Subject::Uniform if item.category == Category::Person => "person",
            Subject::Uniform => "uniform",
            Subject::Backpack => "backpack",
        };
        // the script keeps what has the same key as before; the game shows several of one class side by side
        let class = &item.class;
        let earlier = items[..place].iter().filter(|other| other.class == *class).count();
        let name = in_menu(&item.name);
        entries.push(format!("[\"{class} {earlier}\",\"{kind}\",\"{class}\",\"{name}\",[{textures}],[{materials}]]"));
    }
    let manifest = format!("[{}]", entries.join(","));
    whole_file::write(&live.join(format!("manifest_{number}.txt")), |file| Ok(file.write_all(manifest.as_bytes())?))?;
    clean_up(&live, number)?;
    Ok(was_older)
}

/// A name for the game's action menu, which reads it as XML.
fn in_menu(name: &str) -> String {
    name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "'")
}

/// The textures of an item, in files whose names begin with `start`. Returns what the script does with each slot.
fn write_textures(live: &Path, start: &str, item: &Item) -> Result<Vec<String>> {
    let document = &item.document;
    let mut textures = Vec::new();
    for (index, slot) in document.slots().iter().enumerate() {
        let Some(own_number) = slot.number else { continue }; // another variant's
        let selector = export::selector(own_number, slot);
        if !document.is_painted(index) {
            // it may have been painted when it was sent before
            textures.push(format!("[{selector},\"#reset\"]"));
            continue;
        }
        let name = format!("{start}_{}.paa", export::slot_name(own_number, slot, slot.is_transparent()));
        let texture = export::paa(mips::chain(document.flatten(index), slot.size()))
            .with_context(|| format!("could not make {name}"))?;
        whole_file::write(&live.join(&name), |file| Ok(file.write_all(&texture)?))?;
        textures.push(format!("[{selector},\"{LIVE}\\{name}\"]"));
    }
    if item.has_logo_plates && !document.slots().iter().any(|slot| slot.name == SQUAD_LOGO && slot.number.is_some()) {
        textures.push(format!("[{},\"#reset\"]", export::logo_selector()));
    }
    Ok(textures)
}

/// As [`write_textures`], for the materials and the textures they need.
fn write_materials(live: &Path, start: &str, item: &Item) -> Result<Vec<String>> {
    let write = |(number, slot, material): &(usize, usize, Option<Material>)| {
        let Some(material) = material else { return Ok(format!("[{number},\"#reset\"]")) };
        let path = |ending: &str| live.join(format!("{start}_{number}_{ending}.paa"));
        whole_path(live)?;
        let files = material.files(&item.document, *slot)?;
        for map in &files.textures {
            whole_file::write(&path(map.ending), |file| Ok(file.write_all(&map.content)?))?;
        }
        let text = files.text(|ending| path(ending).display().to_string());
        let name = format!("{start}_{number}.rvmat");
        whole_file::write(&live.join(&name), |file| Ok(file.write_all(text.as_bytes())?))?;
        Ok(format!("[{number},\"{LIVE}\\{name}\"]"))
    };
    item.materials.materials.iter().map(write).collect()
}

/// Makes the mission where it is missing. Returns its folder for what is sent, and whether it had an older script.
fn prepare(profile: &Path, world: World) -> Result<(PathBuf, bool)> {
    let missions = profile.join("missions");
    let mission = missions.join(format!("{NAME}.{}", world.name()));
    let mark = mission.join(MARK);
    if !mission.exists() {
        let create = || fs::create_dir_all(&missions).and_then(|()| fs::create_dir(&mission));
        create().with_context(|| format!("could not create {}", mission.display()))?;
        if let Err(error) = whole_file::write(&mark, |file| Ok(file.write_all(MARK_TEXT.as_bytes())?)) {
            let _ = fs::remove_dir(&mission); // without the mark it would be taken for somebody else's
            return Err(error);
        }
    } else if !mark.exists() {
        bail!("{} was not made by ArmaLivery, so nothing is written there. Rename or move it", mission.display());
    }
    let live = mission.join(LIVE);
    fs::create_dir_all(&live).with_context(|| format!("could not create {}", live.display()))?;
    // the user may have changed the mission in the editor
    let sqm = mission.join("mission.sqm");
    if !sqm.exists() {
        whole_file::write(&sqm, |file| Ok(file.write_all(world.mission().as_bytes())?))?;
    }
    // the script belongs to this version of the program; a running game may hold it open, so only when it differs
    let script = mission.join("init.sqf");
    let is_there = script.exists();
    let is_same = is_there
        && fs::read(&script).with_context(|| format!("could not read {}", script.display()))? == SCRIPT.as_bytes();
    if !is_same {
        whole_file::write(&script, |file| Ok(file.write_all(SCRIPT.as_bytes())?))?;
    }
    Ok((live, is_there && !is_same))
}

fn files(live: &Path) -> Result<Vec<String>> {
    let read = || -> std::io::Result<Vec<_>> {
        fs::read_dir(live)?.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect()
    };
    read().with_context(|| format!("could not read {}", live.display()))
}

/// The number of the last manifest, or 0.
fn newest(live: &Path) -> Result<u32> {
    let number = |file: &String| file.strip_prefix("manifest_")?.strip_suffix(".txt")?.parse().ok();
    Ok(files(live)?.iter().filter_map(number).max().unwrap_or(0))
}

/// Deletes the textures and materials of all but the last two times: a paused game still shows the ones before. The
/// manifests stay, as the script counts up from the first one; they are tiny.
fn clean_up(live: &Path, number: u32) -> Result<()> {
    for file in files(live)?.iter().filter(|file| file.ends_with(".paa") || file.ends_with(".rvmat")) {
        let its = file.split_once('_').and_then(|(number, _)| number.parse::<u32>().ok());
        if its.is_some_and(|its| its != number && its + 1 != number) {
            // the game may hold it open: then it goes another time
            let _ = fs::remove_file(live.join(file));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use a3_formats::paa::Paa;
    use glam::Vec3;
    use paint_core::{Brush, Dab, Finish, Ink, Slot, Stroke, Surface, Tip};

    use super::*;
    use crate::materials::tests::{of_a_spot, with_a_spot};

    /// A documents folder of the test's own, in the temporary folder.
    fn scratch(test: &str) -> PathBuf {
        let folder = std::env::temp_dir().join("ArmaLiveryScratch").join(format!("live_{test}_{}", std::process::id()));
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// With the numbers that a class gives them.
    fn numbered(slots: Vec<Slot>) -> Document {
        let slot = |(number, slot): (usize, Slot)| {
            let origin = paint_core::Origin { key: slot.name.clone(), class: "B_Heli_F".into(), number };
            slot.of(origin, Some(number))
        };
        Document::new(slots.into_iter().enumerate().map(slot).collect())
    }

    /// Three slots, of which these are painted.
    fn painted(slots: &[usize]) -> Document {
        let slot = |name: &str, alpha| Slot::new(name.into(), [64, 64], vec![[90, 90, 90, alpha]; 64 * 64]).unwrap();
        let mut document = numbered(vec![slot("Camo1", 255), slot("camo2", 255), slot("clan sign", 60)]);
        let surface = Surface::flat(&[[64, 64]; 3]);
        for slot in slots {
            let mut stroke = Stroke::new(0, Brush { tip: Tip::Round { hardness: 1.0 }, opacity: 1.0 });
            let (centre, axes) = (Vec3::new(32.0, 32.0, 0.0), [Vec3::X, Vec3::Y]);
            let triangles = vec![2 * slot, 2 * slot + 1];
            let dab = Dab { centre, normal: Vec3::Z, axes, radius: 20.0, opacity: 1.0, triangles };
            stroke.add(&mut document, &surface, &[dab], Ink::Colour([255, 0, 0]));
            stroke.finish(&mut document);
        }
        document
    }

    fn item(class: &str, category: Category, document: Document) -> Item {
        let (name, class) = (format!("My {class}"), class.to_owned());
        Item { name, class, category, has_logo_plates: false, document, materials: ToSend::default() }
    }

    fn sorted(live: &Path) -> Vec<String> {
        let mut files = files(live).unwrap();
        files.sort();
        files
    }

    #[test]
    fn makes_the_mission_and_numbers_what_is_sent() {
        let profile = scratch("numbers");
        let mission = profile.join("missions").join("ArmaLivery_live_test.VR");
        let live = mission.join("live");
        let manifest = |number| fs::read_to_string(live.join(format!("manifest_{number}.txt"))).unwrap();

        let was_older = send(&profile, World::Vr, &[item("B_Heli_F", Category::Helicopter, painted(&[0, 2]))]).unwrap();
        assert!(!was_older);
        assert_eq!(fs::read_to_string(mission.join("mission.sqm")).unwrap(), World::Vr.mission());
        assert_eq!(fs::read_to_string(mission.join("init.sqf")).unwrap(), SCRIPT);
        assert_eq!(sorted(&live), ["1_0_0_camo1_co.paa", "1_0_2_clan_sign_ca.paa", "manifest_1.txt"]);
        assert_eq!(
            manifest(1),
            r##"[["B_Heli_F 0","vehicle","B_Heli_F","My B_Heli_F",[[0,"live\1_0_0_camo1_co.paa"],[1,"#reset"],[2,"live\1_0_2_clan_sign_ca.paa"]],[]]]"##
        );
        let texture = fs::read(live.join("1_0_0_camo1_co.paa")).unwrap();
        let texture = Paa::parse(&texture).unwrap().decode(0).unwrap();
        assert!(texture.rgba[(32 * 64 + 32) * 4] > 240, "red in the middle");

        // what the user changed in the editor stays, the script does not
        fs::write(mission.join("mission.sqm"), "at night").unwrap();
        fs::write(mission.join("init.sqf"), "old").unwrap();
        fs::write(live.join("mine.paa"), "not ours").unwrap();
        let was_older = send(&profile, World::Vr, &[item("B_Heli_F", Category::Helicopter, painted(&[1]))]).unwrap();
        assert!(was_older, "a preview that is running must be started again");
        assert_eq!(fs::read_to_string(mission.join("mission.sqm")).unwrap(), "at night");
        assert_eq!(fs::read_to_string(mission.join("init.sqf")).unwrap(), SCRIPT);
        assert!(manifest(2).ends_with(r##",[[0,"#reset"],[1,"live\2_0_1_camo2_co.paa"],[2,"#reset"]],[]]]"##));
        assert!(live.join("1_0_0_camo1_co.paa").exists(), "a paused game may still show it");

        send(&profile, World::Vr, &[item("U_F", Category::Military, painted(&[0]))]).unwrap();
        assert!(manifest(3).starts_with(r#"[["U_F 0","uniform","U_F","My U_F",[[0,"live\3_"#));
        assert_eq!(
            sorted(&live),
            [
                "2_0_1_camo2_co.paa",
                "3_0_0_camo1_co.paa",
                "manifest_1.txt",
                "manifest_2.txt",
                "manifest_3.txt",
                "mine.paa"
            ]
        );
        for (category, kind) in [(Category::Person, "person"), (Category::Bag, "backpack")] {
            send(&profile, World::Vr, &[item("Class_F", category, painted(&[0]))]).unwrap();
            assert!(manifest(newest(&live).unwrap()).starts_with(&format!("[[\"Class_F 0\",\"{kind}\",")));
        }
        // the squad logo goes by its name, and is taken off when the document has none
        let slot = |name: &str, alpha| Slot::new(name.into(), [64; 2], vec![[0, 0, 0, alpha]; 64 * 64]).unwrap();
        let without = numbered(vec![slot("camo1", 255)]);
        let with = numbered(vec![slot("camo1", 255), slot(SQUAD_LOGO, 0)]);
        for document in [with, without] {
            send(
                &profile,
                World::Vr,
                &[Item { has_logo_plates: true, ..item("B_Heli_F", Category::Helicopter, document) }],
            )
            .unwrap();
            let expected = r##",[[0,"#reset"],["clan","#reset"]],[]]]"##;
            assert!(manifest(newest(&live).unwrap()).ends_with(expected));
        }
        for kind in ["vehicle", "person", "uniform", "backpack"] {
            assert!(SCRIPT.contains(&format!("case \"{kind}\":")), "the script knows no {kind}");
        }
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn everything_that_is_open_is_sent_at_once() {
        let profile = scratch("several");
        let heli = |slots: &[usize]| item("B_Heli_F", Category::Helicopter, painted(slots));
        let named = |name: &str, item: Item| Item { name: name.into(), ..item };
        let bag = item("B_Bag_F", Category::Bag, painted(&[1]));
        send(&profile, World::Vr, &[heli(&[0]), named("Red & \"<new>\"", heli(&[0])), bag]).unwrap();
        let live = profile.join("missions").join("ArmaLivery_live_test.VR").join("live");
        let manifest = |number| fs::read_to_string(live.join(format!("manifest_{number}.txt"))).unwrap();
        let expected = [
            r##"[["B_Heli_F 0","vehicle","B_Heli_F","My B_Heli_F",[[0,"live\1_0_0_camo1_co.paa"],[1,"#reset"],[2,"#reset"]],[]],"##,
            r##"["B_Heli_F 1","vehicle","B_Heli_F","Red &amp; '&lt;new&gt;'",[[0,"live\1_1_0_camo1_co.paa"],[1,"#reset"],[2,"#reset"]],[]],"##,
            r##"["B_Bag_F 0","backpack","B_Bag_F","My B_Bag_F",[[0,"#reset"],[1,"live\1_2_1_camo2_co.paa"],[2,"#reset"]],[]]]"##,
        ];
        assert_eq!(manifest(1), expected.concat());
        assert_eq!(sorted(&live).len(), 4);
        // the second one takes the place of the first once that is closed
        send(&profile, World::Vr, &[heli(&[2])]).unwrap();
        assert!(manifest(2).starts_with(r#"[["B_Heli_F 0","#) && !manifest(2).contains("B_Bag_F"));
        send(&profile, World::Vr, &[heli(&[2])]).unwrap();
        assert_eq!(sorted(&live).iter().filter(|file| file.starts_with("1_")).count(), 0, "all of them go");
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn each_map_has_a_mission_of_its_own() {
        let profile = scratch("maps");
        let (slots, document) = with_a_spot(Some(Finish::CUSTOM));
        for world in World::ALL {
            let materials = of_a_spot(&slots, &document);
            let item = Item { materials, ..item("B_Heli_F", Category::Helicopter, document.clone()) };
            assert!(!send(&profile, world, &[item]).unwrap());
            let mission = profile.join("missions").join(format!("ArmaLivery_live_test.{}", world.name()));
            assert_eq!(fs::read_to_string(mission.join("init.sqf")).unwrap(), SCRIPT);
            // its own count, and the whole path of the map is that of its own folder
            let live = mission.join("live");
            assert_eq!(newest(&live).unwrap(), 1);
            let text = fs::read_to_string(live.join("1_0_0.rvmat")).unwrap();
            assert!(text.contains(&format!("texture = \"{}\";", live.join("1_0_0_smdi.paa").display())), "{text}");

            let sqm = fs::read_to_string(mission.join("mission.sqm")).unwrap();
            assert!(sqm.contains(NAME) && sqm.matches('{').count() == sqm.matches('}').count());
            let addons = sqm.split("addons[]=").nth(1).unwrap().split(';').next().unwrap();
            assert!(addons.split('"').skip(1).step_by(2).all(|addon| addon.starts_with("A3_")), "{addons}");
        }
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn sends_materials_and_takes_them_away_again() {
        let profile = scratch("materials");
        let live = profile.join("missions").join("ArmaLivery_live_test.VR").join("live");
        let send = |finish| {
            let (slots, document) = with_a_spot(finish);
            let materials = of_a_spot(&slots, &document);
            send(&profile, World::Vr, &[Item { materials, ..item("B_Heli_F", Category::Helicopter, document) }])
                .unwrap();
            fs::read_to_string(live.join(format!("manifest_{}.txt", newest(&live).unwrap()))).unwrap()
        };
        // a finish alone leaves the texture as it is
        let manifest = send(Some(Finish { alone: true, ..Finish::CUSTOM }));
        assert!(manifest.ends_with(r##",[[0,"#reset"],[1,"#reset"]],[[0,"live\1_0_0.rvmat"]]]]"##), "{manifest}");
        let map = live.join("1_0_0_smdi.paa");
        let text = fs::read_to_string(live.join("1_0_0.rvmat")).unwrap();
        assert!(text.contains(&format!("texture = \"{}\";", map.display())), "{text}");
        assert_eq!(Paa::parse(&fs::read(&map).unwrap()).unwrap().mips.len(), 5);
        for _ in 0..2 {
            assert!(send(None).ends_with(r##",[[0,"#reset"]]]]"##));
        }
        assert!(!live.join("1_0_0.rvmat").exists() && !map.exists());
        assert!(SCRIPT.contains("setObjectMaterial _x"));
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn a_texture_the_game_holds_open_goes_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let profile = scratch("open");
        let send =
            |slot| _ = send(&profile, World::Vr, &[item("B_Heli_F", Category::Helicopter, painted(&[slot]))]).unwrap();
        send(0);
        let held = profile.join("missions").join("ArmaLivery_live_test.VR").join("live").join("1_0_0_camo1_co.paa");
        let reader = fs::OpenOptions::new().read(true).share_mode(1).open(&held).unwrap(); // others may only read it
        (0..2).for_each(send);
        assert!(held.exists());
        drop(reader);
        send(0);
        assert!(!held.exists());
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn leaves_a_folder_alone_that_it_did_not_make() {
        let profile = scratch("foreign");
        let mission = profile.join("missions").join("ArmaLivery_live_test.VR");
        fs::create_dir_all(&mission).unwrap();
        fs::write(mission.join("mission.sqm"), "the user's").unwrap();
        let error = send(&profile, World::Vr, &[item("B_Heli_F", Category::Helicopter, painted(&[0]))]).unwrap_err();
        assert!(format!("{error:#}").contains("was not made by ArmaLivery"));
        assert_eq!(files(&mission).unwrap(), ["mission.sqm"]);
        assert_eq!(fs::read_to_string(mission.join("mission.sqm")).unwrap(), "the user's");
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn finds_the_profiles() {
        let documents = scratch("profiles");
        assert!(format!("{:#}", profiles(&documents).unwrap_err()).contains("start the game once"));
        for folder in ["Arma 3", "Arma 3 - Other Profiles/Zoe", "Arma 3 - Other Profiles/Ann"] {
            fs::create_dir_all(documents.join(folder)).unwrap();
        }
        fs::write(documents.join("Arma 3 - Other Profiles").join("a file"), "").unwrap();
        let found = profiles(&documents).unwrap();
        let names: Vec<_> = found.iter().map(|profile| profile.name.as_str()).collect();
        assert_eq!(names, ["Default profile", "Ann", "Zoe"]);
        assert_eq!(found[2].folder, documents.join("Arma 3 - Other Profiles").join("Zoe"));
        fs::remove_dir_all(&documents).unwrap();
    }
}
