//! Tests that read the installed game. Run by hand:
//! `cargo test --release -- --ignored --nocapture --test-threads=2`

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use eframe::wgpu;
use paint_core::{Document, Pixel};
use paint_ui::canvas::{Canvas, Kind};
use paint_ui::mesh::PartState;
use paint_ui::open::Open;
use paint_ui::testing::OffScreen;

use crate::app::{App, Workspace};
use crate::catalogue::{Catalogue, Entry, is_vehicle, short};
use crate::export::{self, Exported};
use crate::identity::{Identity, Version};
use crate::object;
use crate::places::Places;
use crate::programs::{Programs, Progress};
use crate::steam;
use crate::tasks::{self, Dialog, Next};
use crate::vehicle::{INSIDE, OUTSIDE, Vehicle, is_inside};

const UAZ: &str = "Prefabs/Vehicles/Wheeled/UAZ469/UAZ469_covered_CIV_blue.et";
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

    // another vehicle: asked about the changes first
    window.workspace().request(&ctx, Next::OpenVehicle(UAZ.replace("_blue", "_red")));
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
    window.workspace().identity.name = "Other".into();
    window.workspace().export_to(&ctx, addons.clone());
    window.wait();
    let Some(Dialog::Exported(other)) = window.workspace().dialog.take() else { panic!("no result") };
    assert_eq!((other.id.as_str(), other.files.len()), ("Other", exported.files.len()));
    assert_eq!(window.workspace().saved_identity.as_ref().unwrap().name, "Other");
}

/// Runs Workbench without a window. The game is not started, and nothing goes to the Workshop.
#[test]
#[ignore = "reads the installed game, and runs Workbench"]
fn packs_a_mod_for_trying() {
    let mut window = Window::open("try", UAZ);
    window.workspace().tool.colour = [230, 40, 30];
    window.drag(pos2(400.0, 480.0), pos2(560.0, 480.0));
    window.workspace().identity.name = "Try, a test".into();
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
        assert!(self.workspace().tool.kind == Kind::Brush);
        let document = self.document();
        (0..document.slots().len()).map(|slot| document.flatten(slot)).collect()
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

    fn frame(&mut self, events: Vec<Event>) {
        self.app.work_in_background(&self.ctx);
        self.screen.frame(&self.ctx, |ui| self.app.show(ui), events);
    }
}
