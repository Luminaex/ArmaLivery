//! Tests that read the installed game. Run by hand:
//! `cargo test --release -- --ignored --nocapture --test-threads=4`

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, pos2, vec2,
};
use eframe::wgpu;
use paint_core::{BuiltIn, Document, Lie, Pixel, Placed, Text};
use paint_ui::brushes::{BrushSettings, TipName};
use paint_ui::camera::View;
use paint_ui::canvas::{Canvas, Hand};
use paint_ui::gpu::{Filter, Globals};
use paint_ui::mesh::PartState;
use paint_ui::model::Display;
use paint_ui::open::Open;
use paint_ui::testing::OffScreen;
use rayon::prelude::*;

use crate::app::{App, BACKGROUND, Workspace};
use crate::catalogue::{Catalogue, Entry, is_vehicle, short};
use crate::export::{self, Exported};
use crate::identity::{Identity, Version};
use crate::object;
use crate::places::Places;
use crate::programs::{Programs, Progress};
use crate::steam;
use crate::tabs::is_unsaved;
use crate::tasks::{self, Dialog, Next, PROJECT};
use crate::vehicle::{INSIDE, OUTSIDE, Vehicle, is_inside};

const UAZ: &str = "Prefabs/Vehicles/Wheeled/UAZ469/UAZ469_covered_CIV_blue.et";
const VAN: &str = "Prefabs/Vehicles/Wheeled/S1203/S1203_cargo_white.et";
const HELICOPTER: &str = "Prefabs/Vehicles/Helicopters/UH1H/UH1H_civ_livery_v1.et";
const BTR: &str = "Prefabs/Vehicles/Wheeled/BTR70/BTR70.et";
const SIZE: [u32; 2] = [1600, 900];
/// The button in the bar with the list of vehicles.
const LIST: Pos2 = pos2(200.0, 13.0);

/// It names a part by a path that the file no longer has, so only the number finds it.
const RALLY: &str = "Prefabs/Vehicles/Wheeled/V2101/V2101_rally_01_fullkit.et";
/// Decals that are only relief, as badges and screws, on the S105, S1203, VAZ 2100, Mi-8, M923A1 and their parts.
const RELIEF: [&str; 10] = [
    "Mi8_ControlPanelLights",
    "M923A1_Decals",
    "M923A1_Fuel_tank_metal",
    "S105Decal02_mat",
    "S105Spoiler_mat",
    "S105_Decals",
    "S1203_decals",
    "V2101InteriorDecal_mat",
    "V2101_decal01",
    "V2101_decal02",
];

/// Opens every vehicle, uploads included: the graphics device stops the test at anything it does not accept.
#[test]
#[ignore = "reads the installed game"]
fn every_vehicle_can_be_opened() {
    let catalogue = Catalogue::load(&steam::find_game().unwrap()).unwrap();
    let screen = OffScreen::new(SIZE);
    let gpu = screen.gpu();
    let (mut sides, mut failed) = ([const { BTreeSet::new() }; 2], Vec::new());
    let mut lying_over = BTreeSet::new();
    let start = Instant::now();
    for entry in &catalogue.vehicles {
        match Vehicle::open(&catalogue.files, &gpu, entry, &[]) {
            Ok((vehicle, slots)) => {
                let mut canvas = Canvas::new(&vehicle, Document::new(slots));
                canvas.upload(&gpu, &vehicle);
                failed.extend(vehicle.problems.iter().map(|problem| format!("{}: {problem}", entry.path)));
                let groups = vehicle.mesh.groups.iter().filter(|group| group.slot.is_none());
                lying_over.extend(groups.map(|group| short(&group.material).to_owned()));
                for slot in &vehicle.mesh.slots {
                    sides[usize::from(is_inside(&slot.texture))].insert(slot.selection.clone());
                }
            }
            Err(error) => failed.push(format!("{}: {error:#}", entry.path)),
        }
        screen.state.queue.submit([]);
        screen.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    println!("{} vehicles in {:?}", catalogue.vehicles.len(), start.elapsed());
    println!("decals and glass: {lying_over:?}");
    println!("outside: {:?}\ninside: {:?}", sides[0], sides[1]);
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(RELIEF.iter().all(|decal| !lying_over.contains(*decal)), "relief is drawn as colour");
}

/// Parts lie beside the vehicles that have them, and cannot be placed alone. All that could be painted on them is on a vehicle.
#[test]
#[ignore = "reads the installed game"]
fn only_parts_are_left_out_of_the_list() {
    let Catalogue { files, vehicles } = Catalogue::load(&steam::find_game().unwrap()).unwrap();
    let materials = |path: &str| -> BTreeSet<_> {
        object::load(&files, path).unwrap().into_iter().map(|part| part.material.to_lowercase()).collect()
    };
    let is_listed = |path: &str| vehicles.iter().any(|entry| entry.path == path);
    let left_out: Vec<_> = files.paths().into_iter().filter(|path| is_vehicle(path) && !is_listed(path)).collect();
    println!("{} vehicles, without {left_out:#?}", vehicles.len());
    assert!(!vehicles.is_empty() && !left_out.is_empty());
    let on_vehicles: BTreeSet<_> = vehicles.iter().flat_map(|entry| materials(&entry.path)).collect();
    for part in left_out {
        let lost: Vec<_> = materials(part).into_iter().filter(|material| !on_vehicles.contains(material)).collect();
        assert!(lost.is_empty(), "{part} alone has {lost:?}");
    }
}

/// Paints by pointer in both views, undoes, saves, closes, opens and goes on.
#[test]
#[ignore = "reads the installed game"]
fn paints_saves_closes_opens_and_goes_on() {
    let mut window = Window::open("paints", UAZ);
    window.save_picture("1_opened");
    let untouched = window.flat();
    let (from, to) = (pos2(400.0, 480.0), pos2(560.0, 480.0));

    let layers = window.document().layers().len();
    window.workspace().tool.colour = [230, 40, 30];
    window.drag(from, to);
    let painted = window.flat();
    assert_ne!(untouched, painted, "the brush paints on the model");
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(window.flat() == untouched && window.document().can_redo());
    window.key(Key::Y, Modifiers::COMMAND);
    assert!(window.flat() == painted);

    // a second layer, by its button, and a stroke in the UV view
    window.click_label("New");
    assert_eq!(window.document().layers().len(), layers + 1);
    window.workspace().tool.colour = [250, 210, 0];
    window.drag(pos2(1200.0, 250.0), pos2(1400.0, 330.0));
    let painted = window.flat();
    window.save_picture("2_painted");

    let project = window.folder.join("uaz.reforgerlivery");
    let ctx = window.ctx.clone();
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    assert!(!window.document().has_unsaved_changes());
    let data = window.folder.clone();
    drop(window);

    let mut window = Window::start(None, data, SIZE);
    window.wait_for(|workspace| workspace.busy.is_none());
    assert_eq!(window.workspace().recent_projects, std::slice::from_ref(&project));
    window.save_picture("3_start");
    window.click_label("uaz");
    window.wait_for(|workspace| workspace.open.is_some());
    assert!(window.flat() == painted, "it is all there again");
    assert_eq!(window.document().layers().len(), layers + 1);
    window.workspace().tool.colour = [20, 200, 90];
    window.drag(from + vec2(0.0, 30.0), to + vec2(0.0, 30.0));
    assert!(window.flat() != painted && window.document().has_unsaved_changes());
    window.save_picture("4_goes_on");

    // closing it: asked about the changes first
    window.workspace().request(&ctx, Next::CloseTab(0));
    window.frame(vec![]);
    assert!(matches!(window.workspace().dialog, Some(Dialog::Unsaved(_))));
    window.save_picture("5_unsaved");
    window.click_label("Cancel");
    assert!(window.workspace().dialog.is_none() && window.document().has_unsaved_changes());
}

/// Hides the outside, paints through where it was, and hides a door to the same end.
#[test]
#[ignore = "reads the installed game"]
fn inside_and_outside_are_told_apart() {
    let mut window = Window::open("sides", UAZ);
    let painted_sides = |window: &mut Window, before: &[Vec<Pixel>]| {
        let after = window.flat();
        let slots = &window.opened().vehicle.mesh.slots;
        let changed = slots.iter().enumerate().filter(|&(slot, _)| before[slot] != after[slot]);
        changed.map(|(_, slot)| is_inside(&slot.texture)).collect::<Vec<_>>()
    };
    let (from, to) = (pos2(420.0, 470.0), pos2(560.0, 470.0));
    let before = window.flat();
    window.drag(from, to);
    let sides = painted_sides(&mut window, &before);
    assert!(sides.contains(&false), "the outside is in front");
    window.key(Key::Z, Modifiers::COMMAND);

    window.click_label("Inside");
    let parts = &window.workspace().display.parts;
    assert_eq!([parts[OUTSIDE], parts[INSIDE]], [PartState::Hidden, PartState::Closed]);
    window.save_picture("1_inside");
    window.drag(from, to);
    let sides = painted_sides(&mut window, &before);
    assert!(!sides.is_empty() && !sides.contains(&false), "only the inside was painted: {sides:?}");
    window.key(Key::Z, Modifiers::COMMAND);

    window.click_label("Outside");
    window.save_picture("2_outside");
    window.click_label("All");
    window.click_label("Parts");
    window.save_picture("3_parts");
    let door = window.opened().vehicle.parts.iter().position(|part| part == "Door L01").unwrap();
    window.click_label("Door L01");
    assert_eq!(window.workspace().display.parts[door], PartState::Hidden);
    window.save_picture("4_no_door");
}

/// Paints, exports, and reads the mod back over the game's files: every part shows the paint, by the program's own reading.
#[test]
#[ignore = "reads the installed game"]
fn exports_a_mod_that_shows_the_paint() {
    exports_and_reads_back("export", UAZ);
}

#[test]
#[ignore = "reads the installed game"]
fn exports_a_vehicle_with_a_renamed_part() {
    exports_and_reads_back("export_rally", RALLY);
}

fn exports_and_reads_back(test: &str, prefab: &str) {
    let mut window = Window::open(test, prefab);
    let addons = window.folder.join("addons");
    window.workspace().tool.colour = [230, 40, 30];
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    let project = window.folder.join("uaz.reforgerlivery");
    let ctx = window.ctx.clone();
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();

    window.click_label("File");
    window.click_label("Export...");
    window.save_picture("1_export");
    window.click_label("Export");
    window.wait();
    window.save_picture("2_exported");
    let Some(Dialog::Exported(exported)) = window.workspace().dialog.take() else { panic!("no result") };
    assert_eq!(exported.folder, addons.join(&exported.id));
    let contents = |exported: &Exported| -> Vec<_> {
        exported.files.iter().map(|path| fs::read(exported.folder.join(path)).unwrap()).collect()
    };
    let first = contents(&exported);
    let modified = |path: &str| fs::metadata(exported.folder.join(path)).unwrap().modified().unwrap();
    for texture in exported.files.iter().filter(|path| path.ends_with(".edds")) {
        assert!(modified(texture) >= modified(&texture.replace(".edds", ".png")));
    }

    // what the mod looks like, over the game
    let mut catalogue = Catalogue::load(&steam::find_game().unwrap()).unwrap();
    catalogue.files.add_folder(&exported.folder).unwrap();
    let prefab = format!("Prefabs/{0}/{0}_{1}.et", exported.id, short(prefab));
    let entry = Entry { name: "Painted".into(), path: prefab };
    let (painted, slots) = Vehicle::open(&catalogue.files, &window.screen.gpu(), &entry, &[]).unwrap();
    assert_eq!(painted.problems, window.opened().vehicle.problems);
    let shown = Document::new(slots);
    let before = window.document().clone();
    let mut compared = 0;
    for (number, slot) in before.slots().iter().enumerate() {
        let name = slot.origin.key.clone();
        let find = |name: &str| shown.slots().iter().position(|slot| slot.origin.key == name);
        if !before.is_painted(number) {
            assert!(find(&name).is_some(), "{name} is the game's still");
            continue;
        }
        assert_eq!(find(&name), None, "{name} is nowhere on it any more");
        let other = find(&format!("Assets/{0}/{0}_{1}.emat", exported.id, short(&name))).unwrap();
        let (a, b) = (before.flatten(number), shown.flatten(other));
        let error: u64 =
            a.as_flattened().iter().zip(b.as_flattened()).map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2)).sum();
        let error = (error as f64 / (a.len() * 4) as f64).sqrt();
        println!("{name}: off by {error:.2} of 255 on average");
        assert!(error < 1.5);
        compared += 1;
    }
    assert!(compared > 0);

    // the same mod again after closing, and another one under another name
    let data = window.folder.clone();
    drop(window);
    let mut window = Window::start(None, data, SIZE);
    window.wait_for(|workspace| workspace.busy.is_none());
    window.workspace().request(&ctx, Next::OpenProject(project));
    window.wait_for(|workspace| workspace.open.is_some());
    window.workspace().export_to(&ctx, addons.clone());
    window.wait();
    let Some(Dialog::Exported(again)) = window.workspace().dialog.take() else { panic!("no result") };
    assert!(again == exported && contents(&again) == first, "nothing changed");
    window.workspace().exported_as.identity.name = "Other".into();
    window.workspace().export_to(&ctx, addons.clone());
    window.wait();
    let Some(Dialog::Exported(other)) = window.workspace().dialog.take() else { panic!("no result") };
    assert_eq!((other.id.as_str(), other.files.len()), ("Other", exported.files.len()));
    assert_eq!(window.workspace().exported_as.saved.as_ref().unwrap().name, "Other");
}

/// Runs Workbench without a window. The game is not started, and nothing goes to the Workshop.
#[test]
#[ignore = "reads the installed game, and runs Workbench"]
fn packs_a_mod_for_trying() {
    let mut window = Window::open("try", UAZ);
    window.workspace().tool.colour = [230, 40, 30];
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    window.workspace().exported_as.identity.name = "Try, a test".into();
    let export = window.workspace().exporting().unwrap();
    let folder = window.workspace().places.trying();
    let (programs, progress) = (Programs::find().unwrap(), Progress::default());
    let packed = tasks::pack_for_trying(&programs, export, &folder, &progress).unwrap();
    assert_eq!(packed.id, "TryATest");
    let mut files: Vec<_> = fs::read_dir(folder.join("packed").join(&packed.id)).unwrap().map(Result::unwrap).collect();
    files.sort_by_key(|file| file.file_name());
    let names: Vec<_> = files.iter().map(|file| file.file_name().into_string().unwrap()).collect();
    assert_eq!(names, ["addon.gproj", "data.pak", "resourceDatabase.rdb"]);
    println!("{} bytes", files[1].metadata().unwrap().len());
}

/// The windows for the Workshop, up to where something would leave the computer.
#[test]
#[ignore = "reads the installed game"]
fn keeps_which_version_is_on_the_workshop() {
    let mut window = Window::open("publish", UAZ);
    window.click_label("File");
    window.click_label("Publish...");
    assert!(window.workspace().dialog.is_none() && window.workspace().error.take().is_some(), "nothing is painted");
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    let project = window.folder.join("uaz.reforgerlivery");
    let ctx = window.ctx.clone();
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    window.click_label("File");
    window.click_label("Publish...");
    window.save_picture("1_first");
    window.click_label("It is published");
    window.wait();
    window.save_picture("2_update");
    let published = || Identity::read(fs::File::open(&project).unwrap()).unwrap().unwrap().published();
    assert_eq!(published(), Some(Version::FIRST));
    window.click_label("Publish update"); // needs to know what changed
    assert!(window.workspace().busy.is_none() && matches!(window.workspace().dialog, Some(Dialog::Publish(_))));
    window.click_label("It is not");
    window.wait();
    assert_eq!(published(), None);
    window.workspace().dialog = Some(Dialog::Tried);
    window.save_picture("3_tried");
    window.click_label("Close");
    assert!(window.workspace().dialog.is_none());
}

/// Everything that can be painted, on every vehicle, without the textures.
#[test]
#[ignore = "reads the installed game"]
fn every_vehicle_can_be_exported() {
    let catalogue = Catalogue::load(&steam::find_game().unwrap()).unwrap();
    let folder = std::env::temp_dir().join("ArmaLiveryReforgerScratch").join("every_export");
    let mut failed = Vec::new();
    let (mut prefabs, mut most) = (0, (0, String::new()));
    for (number, entry) in catalogue.vehicles.iter().enumerate() {
        let folder = folder.join(number.to_string());
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        match export::tests::check_prefabs(&catalogue.files, &entry.path, &folder) {
            Ok(count) => {
                prefabs += count;
                most = most.max((count, entry.path.clone()));
            }
            Err(error) => failed.push(format!("{}: {error:#}", entry.path)),
        }
    }
    println!("{} vehicles, {prefabs} prefabs, most for {most:?}", catalogue.vehicles.len());
    failed.iter().for_each(|error| println!("FAILED {error}"));
    assert!(failed.is_empty(), "{} failed", failed.len());
}

/// A crash leaves an autosave, which is offered and opened.
#[test]
#[ignore = "reads the installed game"]
fn recovers_painting_after_a_crash() {
    let mut window = Window::open("crash", UAZ);
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    let painted = window.flat();
    let autosaves = window.workspace().places.autosaves();
    let start = Instant::now();
    while !autosaves.exists() || fs::read_dir(&autosaves).unwrap().count() < 2 {
        assert!(start.elapsed() < Duration::from_secs(30), "no autosave");
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    window.frame(vec![]);
    let data = window.folder.clone();
    drop(window); // without a word to the program, as a crash

    let mut window = Window::start(None, data, SIZE);
    window.wait_for(|workspace| workspace.dialog.is_some());
    window.save_picture("1_offered");
    window.click_label("Recover");
    window.wait_for(|workspace| workspace.open.is_some());
    assert!(window.flat() == painted && window.document().has_unsaved_changes());
}

/// Several vehicles open at once, each as it was left and with the mod that it is exported as; copied paint goes from one to
/// another; closing and quitting ask about what is not saved.
#[test]
#[ignore = "reads the installed game"]
fn several_vehicles_are_open_in_tabs() {
    let open = |window: &mut Window, prefab: &str| {
        let ctx = window.ctx.clone();
        window.workspace().request(&ctx, Next::OpenVehicle(prefab.into()));
        window.wait();
    };
    let vehicles = |window: &mut Window| -> Vec<String> {
        window.workspace().tabs().map(|(_, open, _)| open.vehicle.path.clone()).collect()
    };
    let published = |project: &Path| Identity::read(fs::File::open(project).unwrap()).unwrap().unwrap().published();
    let mut window = Window::open("tabs", VAN);
    let (ctx, folder) = (window.ctx.clone(), window.folder.clone());
    window.look_from(View::Right, 1.4);
    let door = pos2(590.0, 610.0);
    window.drag(door, door + vec2(100.0, 30.0));
    let painted = window.flat();
    let slot = window.opened().vehicle.mesh.slots.len() - 1;
    window.workspace().open.as_mut().unwrap().slot = slot;
    let seen = window.opened().model_view.camera;
    window.workspace().exported_as.identity.name = "Bakery".into();
    window.workspace().exported_as.change_notes = "A wider stripe".into();

    // another one leaves it as it is
    window.key(Key::T, Modifiers::COMMAND);
    window.save_picture("1_new_tab");
    assert!(window.workspace().open.is_none() && window.workspace().dialog.is_none());
    open(&mut window, UAZ);
    assert_eq!(vehicles(&mut window), [VAN, UAZ]);
    let other = &window.workspace().exported_as;
    assert!(other.identity.name != "Bakery" && other.change_notes.is_empty() && other.saved.is_none());
    window.key(Key::Z, Modifiers::COMMAND); // which has nothing to undo here
    window.save_picture("2_two");
    window.key(Key::PageUp, Modifiers::COMMAND);
    assert!(window.opened().vehicle.path == VAN && window.flat() == painted);
    assert!(window.opened().slot == slot && window.opened().model_view.camera == seen);
    let own = &window.workspace().exported_as;
    assert_eq!((own.identity.name.as_str(), own.change_notes.as_str()), ("Bakery", "A wider stripe"));
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(window.flat() != painted);
    window.key(Key::Y, Modifiers::COMMAND);
    assert!(window.flat() == painted);

    // each has an autosave of its own
    window.workspace().show_tab(1);
    window.change(Document::add_layer);
    let autosaves = window.workspace().places.autosaves();
    let start = Instant::now();
    loop {
        window.frame(vec![]);
        let count = fs::read_dir(&autosaves).map_or(0, |files| {
            let is_one = |path: PathBuf| path.extension().is_some_and(|ending| ending == PROJECT.ending);
            files.filter(|file| is_one(file.as_ref().unwrap().path())).count()
        });
        if count == 2 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{count} autosaves");
        std::thread::sleep(Duration::from_millis(5));
    }

    // the paint fits on another colour of the van, and not on the off-road car
    window.workspace().show_tab(0);
    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![Event::Copy]);
    window.workspace().show_tab(1);
    window.frame(vec![Event::Paste("anything".into())]);
    assert!(window.workspace().error.take().unwrap().contains("does not have"));
    let blue = VAN.replace("white", "blue");
    open(&mut window, &blue);
    let before = window.flat();
    window.frame(vec![Event::Paste("anything".into())]);
    window.frame(vec![]);
    assert_eq!(window.workspace().error, None);
    assert!(window.flat() != before && window.document().layers().len() == 2);
    window.look_from(View::Right, 1.4);
    window.save_picture("3_pasted");

    // a saved project is opened once
    let project = folder.join("My van.reforgerlivery");
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    window.workspace().show_tab(0);
    window.workspace().request(&ctx, Next::OpenProject(project.clone()));
    assert!(window.workspace().busy.is_none() && window.workspace().place == 2);
    window.workspace().show_tab(0);
    window.workspace().save_to(&ctx, project.clone(), None);
    assert!(window.workspace().error.take().unwrap().contains("another tab"));

    fs::rename(&project, folder.join("away")).unwrap();
    window.workspace().save_to(&ctx, project.clone(), None);
    assert!(window.workspace().error.take().unwrap().contains("another tab"), "also while its file is gone");
    fs::rename(folder.join("away"), &project).unwrap();

    // a click on a tab while something is about to be done with the one in front
    window.workspace().request(&ctx, Next::CloseTab(0));
    let events = |pos| {
        [true, false].map(|pressed| {
            let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
            Event::PointerButton { pos, button, pressed, modifiers }
        })
    };
    window.frame(vec![]);
    window.click_label("Cancel");
    let tab = pos2(300.0, 46.0);
    window.frame(vec![Event::PointerMoved(tab)]);
    let key =
        |pressed| Event::Key { key: Key::W, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
    window.frame([key(true), key(false)].into_iter().chain(events(tab)).collect());
    assert!(window.workspace().place == 0 && window.workspace().dialog.take().is_some());
    window.frame(vec![]);
    window.click(tab);
    assert_eq!(window.workspace().place, 1, "the same click alone shows the other tab");

    // the Workshop's version goes to the project in front, and what the file does not have of it is asked about
    window.workspace().show_tab(2);
    window.workspace().offer_to_publish();
    window.frame(vec![]);
    window.click_label("It is published");
    window.wait();
    assert_eq!(published(&project), Some(Version::FIRST));
    window.click_label("Close");
    let is_unpublished = |window: &mut Window, number| {
        let workspace = window.workspace();
        workspace.tabs().all(|(other, _, exported_as)| other != number || exported_as.identity.published().is_none())
    };
    assert!(is_unpublished(&mut window, 0) && is_unpublished(&mut window, 1) && !is_unpublished(&mut window, 2));
    window.workspace().exported_as.identity.set_published(None).unwrap();
    window.workspace().request(&ctx, Next::CloseTab(2));
    assert!(matches!(window.workspace().dialog, Some(Dialog::Unsaved(Next::CloseTab(2)))));
    window.frame(vec![]);
    window.click_label("Save");
    window.wait();
    assert_eq!((published(&project), vehicles(&mut window)), (None, vec![VAN.to_owned(), UAZ.to_owned()]));

    // an export is of the tab in front
    window.workspace().show_tab(0);
    window.workspace().save_to(&ctx, folder.join("a.reforgerlivery"), None);
    window.wait();
    window.workspace().show_tab(1);
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    window.workspace().save_to(&ctx, folder.join("b.reforgerlivery"), None);
    window.wait();
    window.workspace().show_tab(0);
    window.workspace().export_to(&ctx, folder.join("addons"));
    window.wait();
    let Some(Dialog::Exported(exported)) = window.workspace().dialog.take() else { panic!("no result") };
    assert_eq!(exported.id, "Bakery");
    assert!(exported.files.iter().any(|path| path.ends_with("S1203_cargo_white.et")), "{:?}", exported.files);

    // without changes a tab goes at once, and the one in front stays there
    open(&mut window, &blue);
    window.change(Document::add_layer);
    window.key(Key::Z, Modifiers::COMMAND);
    window.workspace().show_tab(0);
    window.change(Document::add_layer);
    window.workspace().request(&ctx, Next::CloseTab(1));
    assert_eq!((vehicles(&mut window), window.workspace().place), (vec![VAN.to_owned(), blue.clone()], 0));
    window.workspace().show_tab(1);
    window.workspace().request(&ctx, Next::CloseTab(0));
    assert!(matches!(window.workspace().dialog, Some(Dialog::Unsaved(Next::CloseTab(0)))));
    assert_eq!(window.opened().vehicle.path, VAN, "one sees what the question is about");
    window.save_picture("4_close");
    window.click_label("Cancel");

    // quitting asks once about all of them
    window.workspace().show_tab(1);
    window.workspace().save_to(&ctx, folder.join("c.reforgerlivery"), None);
    window.wait();
    window.change(Document::add_layer);
    window.workspace().closing(&ctx);
    window.save_picture("5_quit");
    window.click_label("Cancel");
    assert!(!window.workspace().may_close);
    window.workspace().closing(&ctx);
    window.frame(vec![]);
    window.click_label("Save all");
    window.wait();
    assert!(window.workspace().may_close);
    assert!(window.workspace().tabs().all(|(_, open, exported_as)| !is_unsaved(open, exported_as)));
    window.workspace().leave();
    assert_eq!(vehicles(&mut window), [""; 0]);
    assert_eq!(fs::read_dir(&autosaves).unwrap().count(), 0, "no autosave is left");

    // both changes are in the files
    window.workspace().may_close = false;
    for (name, prefab) in [("a", VAN), ("c", &blue)] {
        window.workspace().request(&ctx, Next::OpenProject(folder.join(format!("{name}.reforgerlivery"))));
        window.wait();
        let open = window.opened();
        assert_eq!((open.vehicle.path.as_str(), open.canvas.document.layers().len()), (prefab, 2));
    }
    window.workspace().show_tab(0);
    assert!(window.flat() == painted);
}

/// Two tabs with changes when the program goes away without a word: both are offered, one after the other.
#[test]
#[ignore = "reads the installed game"]
fn every_tab_is_recovered_after_a_crash() {
    let mut window = Window::open("crash_tabs", UAZ);
    let ctx = window.ctx.clone();
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    let mut painted = vec![window.flat()];
    window.workspace().request(&ctx, Next::OpenVehicle(VAN.into()));
    window.wait();
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    painted.push(window.flat());
    let autosaves = window.workspace().places.autosaves();
    let start = Instant::now();
    while !autosaves.exists() || fs::read_dir(&autosaves).unwrap().count() < 4 {
        assert!(start.elapsed() < Duration::from_secs(60), "no autosaves");
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(500));
    window.frame(vec![]);
    let data = window.folder.clone();
    drop(window);

    let mut window = Window::start(None, data, SIZE);
    for count in [1, 2] {
        window.wait_for(|workspace| workspace.dialog.is_some());
        window.save_picture(&format!("{count}_offered"));
        window.click_label("Recover");
        window.wait_for(|workspace| workspace.tabs().count() == count);
    }
    assert!(window.workspace().dialog.is_none());
    let found: Vec<_> = [0, 1]
        .map(|number| {
            window.workspace().show_tab(number);
            assert!(window.document().has_unsaved_changes());
            window.flat()
        })
        .into();
    assert!(painted.iter().all(|look| found.contains(look)));

    // the project that one is a copy of was published in the meantime, which saving over it keeps
    let project = window.folder.join("project.reforgerlivery");
    window.workspace().exported_as.identity.set_published(Some(Version::FIRST)).unwrap();
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    window.workspace().close_tab(1);
    assert_eq!(window.workspace().exported_as.identity.published(), None);
    window.workspace().open.as_mut().unwrap().recovered_from = Some(project.clone());
    let newest = Identity::read(fs::File::open(&project).unwrap()).unwrap().unwrap();
    window.workspace().exported_as.identity.name.clone_from(&newest.name);
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    assert_eq!(Identity::read(fs::File::open(&project).unwrap()).unwrap(), Some(newest));
    assert!(window.flat() == found[0] && !window.document().has_unsaved_changes());
}

/// Keys that would take a drag as it is in the middle do nothing, and a click beside an open menu only closes it.
#[test]
#[ignore = "reads the installed game"]
fn a_drag_is_not_ended_by_keys_nor_begun_by_a_menu() {
    let mut window = Window::open("drags", UAZ);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let untouched = window.flat();
    let (from, to) = (pos2(400.0, 480.0), pos2(560.0, 480.0));
    window.click_label("File");
    window.click(from);
    assert!(!egui::Popup::is_any_open(&window.ctx) && window.flat() == untouched);
    let ctx = window.ctx.clone();
    let project = window.folder.join("uaz.reforgerlivery");
    window.workspace().save_to(&ctx, project.clone(), None);
    window.wait();
    let saved = fs::read(&project).unwrap();

    window.frame(vec![Event::PointerMoved(from)]);
    window.frame(vec![button(from, true)]);
    window.frame(vec![Event::PointerMoved(from.lerp(to, 0.5))]);
    for key in [Key::T, Key::W, Key::S, Key::PageDown] {
        window.key(key, Modifiers::COMMAND);
        assert!(window.opened().canvas.is_painting() && window.workspace().dialog.is_none(), "{key:?}");
    }
    window.frame(vec![Event::PointerMoved(to)]);
    window.frame(vec![button(to, false)]);
    window.frame(vec![]);
    assert!(window.flat() != untouched && window.document().has_unsaved_changes());
    assert!(window.workspace().tabs().count() == 1 && fs::read(&project).unwrap() == saved);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(window.flat() == untouched, "the stroke is one step");
}

/// How much the distances between several texts have changed at most, as a share of them, and the angles, in degrees. Those
/// are measured as if the one were rolled over to the other.
fn changed(start: &[Lie], now: &[Lie]) -> (f32, f32) {
    let angle = |a: &Lie, b: &Lie| {
        let right = glam::Quat::from_rotation_arc(a.facing, b.facing) * a.axes().x_axis;
        right.cross(b.axes().x_axis).dot(b.facing).atan2(right.dot(b.axes().x_axis)).to_degrees()
    };
    let (mut spacing, mut most) = (0.0_f32, 0.0_f32);
    for (i, j) in (0..now.len()).flat_map(|i| (0..i).map(move |j| (i, j))) {
        let apart = |lies: &[Lie]| lies[i].centre.distance(lies[j].centre);
        spacing = spacing.max((apart(now) / apart(start) - 1.0).abs());
        let turned = angle(&now[i], &now[j]) - angle(&start[i], &start[j]);
        most = most.max((turned - (turned / 360.0).round() * 360.0).abs());
    }
    (spacing, most)
}

/// Four texts that are moved together: over panels and creases, round the edge of a bonnet, and over a hull that bends
/// everywhere. They keep their arrangement, as far as the surface lets them, and nothing adds up.
#[test]
#[ignore = "reads the installed game"]
fn a_group_moves_as_one() {
    /// What may change at most: distances, angles, and how far one turns and goes in a step of 2 to 4 points.
    struct Limits {
        spacing: f32,
        angle: f32,
        step: (f32, f32),
    }
    for (name, prefab, view, nearer, route, limits) in [
        (
            "van",
            VAN,
            View::Right,
            2.0,
            [[580.0, 600.0], [430.0, 610.0], [640.0, 640.0], [700.0, 590.0], [600.0, 640.0]],
            Limits { spacing: 0.03, angle: 5.0, step: (60.0, 0.05) },
        ),
        (
            "rally",
            RALLY,
            View::FrontCorner,
            0.0,
            [[800.0, 560.0], [720.0, 545.0], [860.0, 590.0], [690.0, 590.0], [780.0, 570.0]],
            Limits { spacing: 0.12, angle: 20.0, step: (180.0, 1.0) },
        ),
        (
            "helicopter",
            HELICOPTER,
            View::Right,
            2.0,
            [[500.0, 620.0], [400.0, 590.0], [560.0, 640.0], [640.0, 600.0], [520.0, 610.0]],
            Limits { spacing: 0.25, angle: 20.0, step: (180.0, 1.0) },
        ),
    ] {
        let mut window = Window::open(&format!("group_{name}"), prefab);
        window.look_from(view, if prefab == HELICOPTER { 3.0 } else { 1.4 });
        let picture = |window: &mut Window, name: &str| {
            (0..3).for_each(|_| window.frame(vec![]));
            window.save_picture(name);
        };
        let route = route.map(|[x, y]| pos2(x, y));
        window.frame(vec![Event::PointerMoved(route[0])]);
        window.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, nearer),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }]);
        (0..30).for_each(|_| window.frame(vec![]));
        window.key(Key::X, Modifiers::NONE);
        window.workspace().tool.placing.text_size = 0.12;
        for (text, beside) in
            [("ONE", vec2(-45.0, 0.0)), ("TWO", vec2(45.0, 0.0)), ("SIX", vec2(-45.0, 40.0)), ("MID", vec2(0.0, 0.0))]
        {
            window.workspace().tool.hand = Hand::Another;
            window.workspace().tool.placing.text.text = text.into();
            window.click(route[0] + beside);
            assert_eq!(window.workspace().error, None, "{name} {text}");
        }
        window.workspace().tool.hand = Hand::Chosen;
        window.change(|document| {
            [1, 2, 3].into_iter().for_each(|layer| document.choose_too(layer));
            document.lead(4);
        });
        let lies = |window: &mut Window| -> Vec<Lie> {
            window.opened().canvas.document.layers().iter().filter_map(|layer| Some(layer.object()?.lie)).collect()
        };
        let first = lies(&mut window);
        picture(&mut window, "0");
        let press = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        for (leg, ends) in route.windows(2).enumerate() {
            window.frame(vec![Event::PointerMoved(ends[0])]);
            window.frame(vec![press(ends[0], true)]);
            let (mut before, mut most) = (lies(&mut window), (0.0_f32, 0.0_f32));
            for step in 0..=60 {
                window.frame(vec![Event::PointerMoved(ends[0].lerp(ends[1], step as f32 / 60.0))]);
                let now = lies(&mut window);
                for (old, new) in before.iter().zip(&now) {
                    let turned = old.axes().transpose() * new.axes();
                    let trace = turned.x_axis.x + turned.y_axis.y + turned.z_axis.z;
                    let turned = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
                    let went = old.centre.distance(new.centre);
                    most = (most.0.max(turned), most.1.max(went));
                    let is_smooth = turned < limits.step.0 && went < limits.step.1;
                    assert!(is_smooth, "{name} {leg} {step}: {turned} {went} {old:?} {new:?}");
                }
                before = now;
            }
            window.frame(vec![press(ends[1], false)]);
            assert_eq!(window.workspace().error, None);
            let (spacing, angle) = changed(&first, &before);
            println!(
                "{name} {leg}: distances changed by {:.1} %, angles by {angle:.1} degrees, {most:?}",
                spacing * 100.0
            );
            assert!(spacing < limits.spacing && angle < limits.angle, "{name} {leg}: {spacing} {angle}");
            picture(&mut window, &(leg + 1).to_string());
        }

        let assert_back = |window: &mut Window, what: &str| {
            let now = lies(window);
            let off = first.iter().zip(&now).map(|(a, b)| a.centre.distance(b.centre)).fold(0.0, f32::max);
            let (spacing, angle) = changed(&first, &now);
            println!("{name} {what}: off by {:.2} mm", off * 1000.0);
            assert!(off < 0.001 && spacing < 0.002 && angle < 0.05, "{name} {what}: {off} {spacing} {angle}");
        };
        window.drag(route[4], route[0]);
        assert_back(&mut window, "back");
        for _ in 0..4 {
            route.windows(2).for_each(|ends| window.drag(ends[0], ends[1]));
            window.drag(route[4], route[0]);
        }
        assert_back(&mut window, "after five rounds");
        for turn in [30.0_f32, -30.0] {
            (0..5).for_each(|_| window.change_object(|object| object.lie.turn += turn.to_radians()));
            let (spacing, angle) = changed(&first, &lies(&mut window));
            assert!(spacing < limits.spacing && angle < limits.angle, "{name} turned: {spacing} {angle}");
        }
        assert_back(&mut window, "turned there and back");
        // another one leads
        window.drag(route[0] + vec2(-45.0, 0.0), route[1]);
        assert_eq!(window.opened().canvas.document.active(), 1);
        window.change(|document| document.lead(4));
        window.key(Key::Z, Modifiers::COMMAND);
        assert_back(&mut window, "undone");
        assert_eq!(window.workspace().error, None);
    }
}

/// Paint, texts and both together are dragged over seams, creases and ledges, and past the edge of the model and of a
/// texture. None of it gets lost on the way, or where the button is released, unless one is told so.
#[test]
#[ignore = "reads the installed game"]
fn nothing_is_lost_on_a_seam() {
    let painted = |window: &mut Window, layer: usize| -> usize {
        let document = &window.opened().canvas.document;
        let layer = &document.layers()[layer];
        let on_slot = |(slot, [width, height]): (usize, [u32; 2])| {
            let texels = (0..width * height).into_par_iter();
            texels.filter(|i| layer.is_painted_at(slot, [i % width, i / width])).count()
        };
        document.slots().iter().map(|slot| slot.size()).enumerate().map(on_slot).sum()
    };
    let note = |window: &mut Window| {
        let panels = window.workspace();
        panels.open.as_ref().unwrap().canvas.placing_note(&panels.tool)
    };
    let press = |pos, pressed| {
        let modifiers = Modifiers::NONE;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    for (name, prefab, view, at, ways) in [
        (
            "van",
            VAN,
            View::Right,
            pos2(590.0, 610.0),
            [vec2(0.0, 160.0), vec2(0.0, -200.0), vec2(-300.0, 40.0), vec2(330.0, 0.0)],
        ),
        (
            "uaz",
            UAZ,
            View::Right,
            pos2(600.0, 530.0),
            [vec2(0.0, 160.0), vec2(0.0, -200.0), vec2(-300.0, 40.0), vec2(330.0, 0.0)],
        ),
        (
            "helicopter",
            HELICOPTER,
            View::Right,
            pos2(500.0, 620.0),
            [vec2(0.0, 150.0), vec2(20.0, -230.0), vec2(-330.0, -40.0), vec2(280.0, 0.0)],
        ),
        (
            "btr",
            BTR,
            View::Right,
            pos2(485.0, 550.0),
            [vec2(0.0, 150.0), vec2(20.0, -150.0), vec2(-330.0, 0.0), vec2(330.0, 0.0)],
        ),
        (
            "rally",
            RALLY,
            View::FrontCorner,
            pos2(430.0, 555.0),
            [vec2(0.0, 150.0), vec2(40.0, -200.0), vec2(-200.0, -60.0), vec2(330.0, 40.0)],
        ),
    ] {
        let mut window = Window::open(&format!("seam_{name}"), prefab);
        window.look_from(view, if prefab == HELICOPTER { 3.0 } else { 1.4 });
        window.frame(vec![Event::PointerMoved(at)]);
        window.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 4.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }]);
        (0..30).for_each(|_| window.frame(vec![]));
        window.workspace().tool.brush.size = 0.08;
        for (from, to) in [([-35.0, -35.0], [-35.0, 35.0]), ([-35.0, 0.0], [35.0, 0.0]), ([35.0, -35.0], [35.0, 35.0])]
        {
            window.drag(at + from.into(), at + to.into());
        }
        window.key(Key::X, Modifiers::NONE);
        window.workspace().tool.placing.text_size = 0.12;
        for (text, beside) in [("ONE", vec2(0.0, -16.0)), ("TWO", vec2(0.0, 22.0))] {
            window.workspace().tool.hand = Hand::Another;
            window.workspace().tool.placing.text.text = text.into();
            window.click(at + beside);
            assert_eq!(window.workspace().error, None, "{name} {text}");
        }
        window.workspace().tool.hand = Hand::Chosen;
        window.key(Key::T, Modifiers::NONE);
        for (what, layers) in [
            ("paint", vec![0]),
            ("text", vec![1]),
            ("texts", vec![2, 1]),
            ("all", vec![1, 2, 0]),
            ("selected", vec![0]),
        ] {
            window.change(|document| {
                document.select_layer(layers[0]);
                layers[1..].iter().for_each(|&layer| document.choose_too(layer));
            });
            if what == "selected" {
                window.key(Key::M, Modifiers::NONE);
                window.drag(at - vec2(60.0, 60.0), at + vec2(60.0, 60.0));
                assert!(window.opened().canvas.document.selection().is_some(), "{name}");
                window.key(Key::T, Modifiers::NONE);
            }
            window.workspace().tool.hand = Hand::Chosen;
            window.frame(vec![]);
            let before = window.flat();
            // with paint among them the texts go along with it
            let leading = *layers.iter().min().filter(|&&layer| layer == 0).unwrap_or(&layers[layers.len() - 1]);
            let first = painted(&mut window, leading);
            let start = at + [vec2(0.0, 0.0), vec2(0.0, -16.0)][leading];
            for (number, way) in ways.into_iter().enumerate() {
                window.frame(vec![Event::PointerMoved(start)]);
                window.frame(vec![press(start, true)]);
                let (mut least, mut told, mut slowest) = (f32::MAX, None, Duration::ZERO);
                for step in 0..=60 {
                    let begun = Instant::now();
                    window.frame(vec![Event::PointerMoved(start + way * (step as f32 / 60.0))]);
                    slowest = slowest.max(begun.elapsed());
                    let now = note(&mut window);
                    let share = painted(&mut window, leading) as f32 / first as f32;
                    least = least.min(share);
                    // on another texture it can take fewer texels
                    let enough = if leading == 0 && now.is_none() { 0.55 } else { 0.0 };
                    assert!(share > enough, "{name} {what} {number} {step}: {share} is left");
                    told = told.or(now);
                }
                window.frame(vec![press(start + way, false)]);
                window.frame(vec![]);
                assert!(window.flat() != before, "{name} {what} {number} did not move");
                let kept = painted(&mut window, leading) as f32 / first as f32;
                let is_told = note(&mut window).is_some_and(|note| note.contains("is cut off"));
                assert!(
                    kept > 0.5 || is_told || leading != 0 && kept > 0.0,
                    "{name} {what} {number}: {kept} is left when released"
                );
                println!("{name} {what} {number}: at least {least:.2}, slowest {slowest:?}, {told:?}");
                (0..2).for_each(|_| window.frame(vec![]));
                window.save_picture(&format!("{what}_{number}"));
                // undone it is there as before
                window.key(Key::Enter, Modifiers::NONE);
                window.key(Key::Z, Modifiers::COMMAND);
                assert!(window.flat() == before, "{name} {what} {number}");
            }
        }

        // flat in the UV view, past the edge of the texture
        window.key(Key::D, Modifiers::COMMAND);
        assert!(window.opened().canvas.document.selection().is_none(), "{name}");
        window.change(|document| document.select_layer(0));
        window.workspace().tool.hand = Hand::Chosen;
        window.frame(vec![]);
        let before = painted(&mut window, 0);
        let slot = (0..window.opened().canvas.document.slots().len())
            .find(|&slot| window.opened().canvas.document.is_painted(slot))
            .unwrap();
        window.workspace().open.as_mut().unwrap().slot = slot;
        window.frame(vec![]);
        // the crossbar of the letter is in the middle of the box
        let [width, height] = window.opened().canvas.document.slots()[slot].size();
        let layer = &window.opened().canvas.document.layers()[0];
        let texels = (0..width * height).map(|i| [i % width, i / width]);
        let on_paint = texels.filter(|&texel| layer.is_painted_at(slot, texel));
        let share = |[x, y]: [u32; 2]| pos2(x as f32 / width as f32, y as f32 / height as f32);
        let bounds = on_paint.fold(Rect::NOTHING, |bounds, texel| bounds.union(Rect::from_pos(share(texel))));
        let shown = Rect::from_min_max(pos2(1108.0, 153.0), pos2(1512.0, 556.0));
        let at = shown.lerp_inside(bounds.center().to_vec2());
        window.drag(at, pos2(at.x, 135.0));
        let (kept, told) = (painted(&mut window, 0) as f32 / before as f32, note(&mut window));
        println!("{name} past the edge of the texture: {kept:.2}, {told:?}");
        window.save_picture("flat");
        assert!(kept > 0.5 && (kept > 0.95 || told.is_some()), "{name}: {kept} {told:?}");
    }
}

/// `REFORGER_PREFAB=... cargo test --release -- --ignored draws` shows any vehicle.
#[test]
#[ignore = "reads the installed game"]
fn draws_a_vehicle() {
    let prefab = std::env::var("REFORGER_PREFAB").unwrap_or_else(|_| UAZ.into());
    let mut window = Window::open("draws", &prefab);
    window.workspace().display.shared = true;
    window.frame(vec![]);
    window.save_picture("shared");
    window.workspace().display.shared = false;
    window.click_label("Textures");
    window.save_picture("textures");
    window.click(LIST);
    window.save_picture("list");
}

/// Pictures for `docs/media`, drawn off screen with made-up liveries. They go to `%TEMP%\ArmaLiveryReforgerScratch\media`: look at
/// each before it is copied. The numbered pictures are the frames of a GIF, for a program such as ffmpeg.
#[test]
#[ignore = "reads the installed game"]
fn draws_the_pictures_for_the_readme() {
    const PICTURE: [u32; 2] = [1440, 810];
    let folder = std::env::temp_dir().join("ArmaLiveryReforgerScratch").join("media");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(folder.join("turntable")).unwrap();
    let mut window = Window::start(Some(VAN), folder.clone(), PICTURE);
    window.wait_for(|workspace| workspace.open.is_some());
    let ctx = window.ctx.clone();
    let line = |y: f32, wave: f32| -> Vec<Pos2> {
        let share = |i| i as f32 / 59.0;
        (0..60).map(|i| pos2(90.0 + 790.0 * share(i), y + wave * (share(i) * 6.0).sin())).collect()
    };
    let (white, navy, orange) = ([240, 240, 235], [20, 45, 90], [235, 120, 20]);

    window.look_from(View::Right, 1.4);
    window.brush("White", white, 2.4, TipName::Round);
    for y in [330.0, 400.0, 470.0, 540.0] {
        window.drag_along(&line(y, 0.0));
    }
    window.brush("Navy wave", navy, 0.35, TipName::Round);
    window.drag_along(&line(490.0, 18.0));
    window.brush("Chalk line", orange, 0.08, TipName::BuiltIn(BuiltIn::Chalk));
    window.drag_along(&line(455.0, 18.0));
    window.write("HARBOUR BAKERY", navy, 0.17, pos2(500.0, 552.0));
    window.look_from(View::FrontCorner, 1.25);
    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![Event::PointerGone]);
    window.save_picture("painting");
    window.film_a_turn(&folder.join("turntable"));

    window.workspace().close_tab(0);
    window.workspace().request(&ctx, Next::OpenVehicle(HELICOPTER.into()));
    window.wait();
    window.look_from(View::Right, 2.4);
    window.brush("White", white, 2.5, TipName::Round);
    for y in [400.0, 460.0, 520.0] {
        window.drag_along(&line(y, 0.0));
    }
    window.brush("Navy", navy, 1.0, TipName::Round);
    window.drag_along(&line(560.0, 0.0));
    window.write("SKYLINE AIR", white, 0.25, pos2(440.0, 536.0));
    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![Event::PointerGone]);
    window.save_picture("helicopter");
    window.look_from(View::FrontCorner, 1.8);
    // the edges of the flat texture, to make it larger
    window.drag(pos2(920.0, 300.0), pos2(420.0, 300.0));
    window.drag(pos2(900.0, 504.0), pos2(900.0, 700.0));
    window.click_label("Wireframe");
    window.click_label("Fit");
    window.save_picture("texture");
}

/// Searches the list and opens a vehicle by its row.
#[test]
#[ignore = "reads the installed game"]
fn the_list_finds_and_opens_vehicles() {
    let mut window = Window::open("list", UAZ);
    window.click(LIST);
    window.frame(vec![Event::Text("mi8 hedp".into())]);
    window.save_picture("1_searched");
    let entry = window
        .workspace()
        .catalogue
        .vehicles
        .iter()
        .find(|entry| entry.short().starts_with("Mi8MT_armed_gunship_HEDP"));
    let (path, short) = entry.map(|entry| (entry.path.clone(), entry.short().to_owned())).unwrap();
    window.click_label(&short);
    window.wait_for(|workspace| workspace.open.as_ref().is_some_and(|open| open.vehicle.path == path));
    window.save_picture("2_opened");
}

struct Window {
    ctx: egui::Context,
    screen: OffScreen,
    app: App,
    folder: PathBuf,
}

impl Window {
    /// Keeps its files in a folder of the test's own, not in the user's.
    fn open(test: &str, prefab: &str) -> Self {
        let folder = std::env::temp_dir().join("ArmaLiveryReforgerScratch").join(test);
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        fs::create_dir_all(&folder).unwrap();
        let mut window = Self::start(Some(prefab), folder, SIZE);
        window.wait_for(|workspace| workspace.open.is_some());
        window
    }

    fn start(prefab: Option<&str>, folder: PathBuf, size: [u32; 2]) -> Self {
        let (ctx, screen) = (egui::Context::default(), OffScreen::new(size));
        let app = App::new(&ctx, screen.gpu(), prefab.map(str::to_owned), Places::of_test(&folder));
        Self { ctx, screen, app, folder }
    }

    fn wait_for(&mut self, is_done: impl Fn(&Workspace) -> bool) {
        let start = Instant::now();
        while !self.app.workspace().is_some_and(|workspace| is_done(workspace)) {
            assert!(start.elapsed() < Duration::from_secs(120), "nothing happens");
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.workspace().error, None);
        self.frame(vec![]); // takes away the waiting window
    }

    fn wait(&mut self) {
        self.wait_for(|workspace| workspace.busy.is_none());
    }

    fn workspace(&mut self) -> &mut Workspace {
        self.app.workspace().unwrap()
    }

    fn opened(&mut self) -> &Open<Vehicle> {
        self.workspace().open.as_ref().unwrap()
    }

    fn document(&mut self) -> &Document {
        &self.opened().canvas.document
    }

    /// What every texture looks like with its paint.
    fn flat(&mut self) -> Vec<Vec<Pixel>> {
        let document = self.document();
        (0..document.slots().len()).map(|slot| document.flatten(slot)).collect()
    }

    /// Changes the document as a panel does.
    fn change(&mut self, change: impl FnOnce(&mut Document)) {
        self.workspace().editor().step(|document| {
            change(document);
            document.commit();
        });
        self.frame(vec![]);
    }

    /// As the fields in the bar do, as one step.
    fn change_object(&mut self, change: impl FnOnce(&mut Placed)) {
        let workspace = self.workspace();
        let open = workspace.open.as_mut().unwrap();
        open.canvas.change_object(&open.vehicle, &workspace.display, &mut workspace.tool, change).unwrap();
        self.change(|_| {});
    }

    fn save_picture(&mut self, name: &str) {
        self.frame(vec![]);
        self.screen.save(&Path::new(&self.folder).join(format!("{name}.png")));
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true), event(false)]);
    }

    /// Clicks on the first such text that is seen.
    fn click_label(&mut self, label: &str) {
        self.frame(vec![]);
        let found = self.screen.texts.borrow().iter().find(|(text, _)| text == label).map(|(_, rect)| rect.center());
        self.click(found.unwrap_or_else(|| panic!("there is no \"{label}\"")));
    }

    fn click(&mut self, pos: Pos2) {
        self.drag(pos, pos);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![button(from, true)]);
        if from != to {
            (1..=10).for_each(|step| self.frame(vec![Event::PointerMoved(from.lerp(to, step as f32 / 10.0))]));
        }
        self.frame(vec![button(to, false)]);
        self.frame(vec![]);
    }

    fn drag_along(&mut self, path: &[Pos2]) {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(path[0])]);
        self.frame(vec![button(path[0], true)]);
        path.iter().for_each(|pos| self.frame(vec![Event::PointerMoved(*pos)]));
        self.frame(vec![button(path[path.len() - 1], false)]);
        self.frame(vec![]);
    }

    /// From this side, and closer the larger `zoom` is.
    fn look_from(&mut self, view: View, zoom: f32) {
        let open = self.workspace().open.as_mut().unwrap();
        let (min, max) = (open.vehicle.mesh.min, open.vehicle.mesh.max);
        open.model_view.camera.look_from(view);
        let (middle, half) = ((min + max) / 2.0, (max - min) / 2.0 / zoom);
        open.model_view.camera.frame(middle - half, middle + half);
        self.frame(vec![]);
    }

    /// Takes up a brush that paints both sides, on a new layer.
    fn brush(&mut self, layer: &str, colour: [u8; 3], size: f32, tip: TipName) {
        self.key(Key::B, Modifiers::NONE);
        let workspace = self.workspace();
        let settings = BrushSettings { tip, size, ..BrushSettings::default() };
        workspace.brushes.take(&mut workspace.tool, settings).unwrap();
        (workspace.tool.colour, workspace.tool.mirror) = (colour, true);
        workspace.editor().step(|document| {
            document.add_layer();
            document.change_layer(document.active(), |changed| changed.name = layer.into());
            document.commit();
        });
    }

    /// Puts a text on both sides.
    fn write(&mut self, text: &str, colour: [u8; 3], size: f32, at: Pos2) {
        self.key(Key::X, Modifiers::NONE);
        let placing = &mut self.workspace().tool.placing;
        placing.text = Text { text: text.into(), font: "Arial".into(), bold: true, italic: true, colour };
        (placing.text_size, placing.both_sides) = (size, true);
        self.click(at);
        assert_eq!(self.workspace().error, None);
    }

    /// Saves pictures of the vehicle alone as it turns round once.
    fn film_a_turn(&mut self, folder: &Path) {
        const PICTURE: [u32; 2] = [800, 500];
        const FRAMES: usize = 90;
        let workspace = self.workspace();
        let (gpu, display) = (&workspace.gpu, &Display { grid: false, ..workspace.display.clone() });
        let open = workspace.open.as_ref().unwrap();
        let aspect = PICTURE[0] as f32 / PICTURE[1] as f32;
        let first = open.model_view.camera.fitted_to_turn(&open.vehicle.shown_points(display), aspect, FRAMES);
        let (screen, view) = (gpu.off_screen(PICTURE).unwrap(), gpu.view_binding(Filter::Smooth));
        for frame in 0..FRAMES {
            let camera = first.turned(frame as f32 / FRAMES as f32);
            let globals = Globals {
                view_projection: camera.view_projection(aspect),
                eye: camera.eye(),
                line_offset: 0.0,
                light: camera.light_direction(),
                lit: 1.0,
            };
            let picture = gpu
                .draw_off_screen(&screen, &view, &globals, BACKGROUND, |pass| {
                    open.vehicle.draw(pass, display, None, None)
                })
                .unwrap();
            let file = fs::File::create(folder.join(format!("{frame:03}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, PICTURE[0], PICTURE[1]);
            encoder.set_color(png::ColorType::Rgb);
            encoder.write_header().unwrap().write_image_data(picture.as_flattened()).unwrap();
        }
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.app.work_in_background(&self.ctx);
        self.screen.frame(&self.ctx, |ui| self.app.show(ui), events);
    }
}
