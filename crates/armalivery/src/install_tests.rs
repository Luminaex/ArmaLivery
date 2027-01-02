//! Tests that read the installed game. Run by hand:
//! `cargo test --release -- --ignored --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use a3_formats::paa::Paa;
use anyhow::{Result, ensure};
use eframe::egui::{
    self, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, pos2, vec2,
};
use eframe::wgpu;
use egui_phosphor::regular as icon;
use glam::Vec3;
use paint_core::{
    Beam, Blend, BuiltIn, Combine, Content, Document, Finish, Lie, Made, OutlineEffect, Pattern, PatternKind, Picture,
    Pixel, Placed, ShadowEffect, Text, TextAlign, Typesetting,
};
use rayon::prelude::*;

use crate::app::{App, OpenVehicle, Panels};
use crate::appearance::Setup as PanelSetup;
use crate::brushes::{BrushSettings, TipName};
use crate::camera::View;
use crate::canvas::{Canvas, FillBy, Hand, Kind};
use crate::catalogue::{Catalogue, Category, Subject};
use crate::controls::Buttons;
use crate::game_files::GameFiles;
use crate::guided::Step;
use crate::kept::Kept;
use crate::live::World;
use crate::local_data::Places;
use crate::materials::tests::{made_of, with_spots};
use crate::materials::{self, Materials, Preset, SlotMaterial};
use crate::mesh::{Hidden, Mesh, PartState, SQUAD_LOGO};
use crate::model::Display;
use crate::own_model::{self, Purpose, Setup};
use crate::settings::{GifBackground, Settings};
use crate::tabs;
use crate::tasks::{Dialog, Next};
use crate::textures::{Texture, Use};
use crate::theme::Style;
use crate::turntable::Shot;
use crate::update::tests::Fake;
use crate::update::{Release, Releases};
use crate::vehicle::Vehicle;
use crate::{family, layouts, live, steam, textures, turntable};
use paint_ui::placing::PlacedBox;
use paint_ui::selecting::Shape;
use paint_ui::testing::OffScreen;
use paint_ui::transforming::{Held, Placement};

fn catalogue() -> Catalogue {
    Catalogue::load(GameFiles::index(&steam::find_arma().unwrap(), index()).unwrap()).unwrap()
}

/// The index of the game's archives that all tests share. It is made before the first of them reads it.
fn index() -> &'static Path {
    static INDEX: LazyLock<PathBuf> = LazyLock::new(|| {
        let index = std::env::temp_dir().join("ArmaLiveryScratch").join("pbo_index.json");
        GameFiles::index(&steam::find_arma().unwrap(), &index).unwrap();
        index
    });
    &INDEX
}

#[test]
#[ignore = "reads the installed game"]
fn every_class_can_be_read() {
    let catalogue = catalogue();
    let built: Vec<_> =
        catalogue.objects.par_iter().map(|object| (object, Mesh::build(&catalogue, object, false))).collect();
    let mut failed = 0;
    let mut paths = BTreeSet::new();
    for (object, mesh) in &built {
        match mesh {
            Ok(mesh) => paths.extend(mesh.groups.iter().map(|g| g.texture.as_str()).filter(|t| !t.is_empty())),
            Err(error) => {
                failed += 1;
                println!("  {}: {error:#}", object.class);
            }
        }
    }
    println!("{} of {} classes read", built.len() - failed, built.len());
    let problem = |path: &&str| match textures::load(&catalogue.files, path, Use::Context).unwrap() {
        Texture::Missing(problem) => Some(problem),
        Texture::Colour(_) | Texture::Image(_) => None,
    };
    let problems: Vec<_> = paths.par_iter().filter_map(problem).collect();
    println!("{} of {} textures read; missing:", paths.len() - problems.len(), paths.len());
    problems.iter().for_each(|problem| println!("  {problem}"));
    assert_eq!(failed, 0);
}

/// Opens one vehicle per model, uploads included: the graphics device stops the test at anything it does not accept.
#[test]
#[ignore = "reads the installed game"]
fn every_vehicle_model_can_be_opened() {
    let catalogue = catalogue();
    let screen = OffScreen::new(SIZE);
    let gpu = screen.gpu();
    let mut models = BTreeSet::new();
    let listed =
        catalogue.objects.iter().filter(|object| object.is_listed && object.category.subject() == Subject::Vehicle);
    let start = Instant::now();
    let mut slowest = (Duration::ZERO, String::new());
    for object in listed.filter(|object| models.insert(&object.model)) {
        let (vehicle, slots) = Vehicle::open(&catalogue, &gpu, &object.class, None, &[]).unwrap();
        let began = Instant::now();
        let mut canvas = Canvas::new(&vehicle, Document::new(slots));
        canvas.upload(&gpu, &vehicle);
        slowest = slowest.max((began.elapsed(), object.class.clone()));
        for problem in &vehicle.problems {
            println!("  {}: {problem}", object.class);
        }
        screen.state.queue.submit([]);
        drop(vehicle);
        screen.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    println!("{} models opened in {:?}; slowest to prepare for painting: {slowest:?}", models.len(), start.elapsed());
}

/// Opens every uniform and backpack, listed or not, and checks that soldiers stand upright, face forward and have their
/// left on the left. Names those that fail.
#[test]
#[ignore = "reads the installed game"]
fn every_uniform_and_backpack_can_be_opened() {
    let catalogue = catalogue();
    let mut names = BTreeSet::new();
    let twice: Vec<_> = catalogue.objects.iter().filter(|o| !names.insert(o.class.to_lowercase())).collect();
    assert!(twice.is_empty(), "{} names two things", twice[0].class);
    let screen = OffScreen::new(SIZE);
    let gpu = screen.gpu();
    let start = Instant::now();
    let mut failed = Vec::new();
    for subject in [Subject::Uniform, Subject::Backpack] {
        let of_subject = catalogue.objects.iter().filter(|object| object.category.subject() == subject);
        let objects: Vec<_> = of_subject.filter(|object| object.category != Category::Person).collect();
        let listed = objects.iter().filter(|object| object.is_listed).count();
        let models: BTreeSet<_> = objects.iter().map(|object| &object.model).collect();
        println!("{subject:?}: {} classes, {listed} of them listed, {} models", objects.len(), models.len());
        let mut unpaintable = BTreeSet::new();
        for object in objects {
            let opened = Vehicle::open(&catalogue, &gpu, &object.class, None, &[]).and_then(|(vehicle, slots)| {
                let mut canvas = Canvas::new(&vehicle, Document::new(slots));
                canvas.upload(&gpu, &vehicle);
                if vehicle.mesh.slots.iter().all(|slot| slot.unpaintable.is_some()) {
                    unpaintable.insert(object.class.clone());
                }
                for problem in &vehicle.problems {
                    println!("  {}: {problem}", object.class);
                }
                if subject == Subject::Uniform { stands_properly(&vehicle) } else { is_on_the_back(&vehicle.mesh) }
            });
            if let Err(error) = opened {
                failed.push(format!("{}: {error:#}", object.class));
            }
            screen.state.queue.submit([]);
            screen.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        println!("  nothing to paint on: {unpaintable:?}");
    }
    println!("opened in {:?}; failed: {}", start.elapsed(), failed.len());
    failed.iter().for_each(|failure| println!("  {failure}"));
    assert!(failed.is_empty());
}

fn stands_properly(vehicle: &Vehicle) -> Result<()> {
    let mesh = &vehicle.mesh;
    let size = mesh.max - mesh.min;
    ensure!((1.2..2.2).contains(&size.y) && size.x < 2.0 && size.z < 1.0, "is {size} m large");
    let bounds = |part: &str| {
        let of_part =
            (0..mesh.triangles.len()).filter(|&t| vehicle.parts.name(t).is_some_and(|name| name.starts_with(part)));
        of_part.flat_map(|t| mesh.corners(t)).fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)))
    };
    for (side, sign) in [("left", -1.0), ("right", 1.0)] {
        let (leg, boot) = (bounds(&format!("{side} lower leg")), bounds(&format!("{side} boot")));
        if leg.0.x > leg.1.x || boot.0.x > boot.1.x {
            continue; // bare legs and shoes are not a part of every uniform
        }
        let (leg, middle) = ((leg.0 + leg.1) / 2.0, (boot.0 + boot.1) / 2.0);
        ensure!(middle.z < leg.z + 0.01, "the {side} boot points to the rear");
        ensure!(leg.x * sign > 0.0, "the {side} leg is on the other side");
    }
    Ok(())
}

/// Models are made around the hips, and bags in the same space as the soldiers.
fn is_on_the_back(mesh: &paint_ui::mesh::Mesh) -> Result<()> {
    let (size, middle) = (mesh.max - mesh.min, (mesh.max + mesh.min) / 2.0);
    ensure!(size.max_element() < 2.0, "is {size} m large");
    ensure!(middle.z > 0.0 && (-0.2..0.6).contains(&middle.y), "is at {middle}");
    Ok(())
}

const SIZE: [u32; 2] = [1600, 932];

/// Draws the whole window for one vehicle off screen and saves it as a PNG in the temporary folder, to be looked at.
/// `ARMALIVERY_CLASS` picks the vehicle; `ARMALIVERY_POINTER` ("x,y") puts the pointer somewhere.
#[test]
#[ignore = "reads the installed game"]
fn draws_a_vehicle() {
    let class = std::env::var("ARMALIVERY_CLASS").unwrap_or("C_Hatchback_01_F".into());
    let pointer = std::env::var("ARMALIVERY_POINTER").ok().map(|text| {
        let (x, y) = text.split_once(',').expect("ARMALIVERY_POINTER is x,y");
        pos2(x.parse().unwrap(), y.parse().unwrap())
    });
    let mut window = Window::open(&class);
    // the hover found in one frame is highlighted in the next
    for _ in 0..2 {
        window.frame(pointer.map(Event::PointerMoved).into_iter().collect());
    }
    let path = std::env::temp_dir().join(format!("armalivery_{class}.png"));
    window.screen.save(&path);
    println!("{}", path.display());
}

#[test]
#[ignore = "reads the installed game"]
fn the_pointer_moves_the_camera_and_picks_slots() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, wheel) = (pos2(494.0, 568.0), pos2(661.0, 690.0));
    let button = |button, pos, pressed| Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE };

    window.frame(vec![Event::PointerMoved(wheel)]);
    window.frame(vec![button(PointerButton::Secondary, wheel, true)]);
    window.frame(vec![button(PointerButton::Secondary, wheel, false)]);
    assert_eq!((window.opened().slot, window.opened().hover.is_some()), (1, true));

    for dragged in [PointerButton::Primary, PointerButton::Secondary, PointerButton::Middle] {
        let before = window.opened().model_view.camera;
        window.frame(vec![Event::PointerMoved(door), button(dragged, door, true)]);
        window.frame(vec![Event::PointerMoved(door + vec2(60.0, 20.0))]);
        window.frame(vec![button(dragged, door + vec2(60.0, 20.0), false)]);
        let camera = window.opened().model_view.camera;
        let (turned, moved) = (camera.light_direction() != before.light_direction(), camera.eye() != before.eye());
        let expected = (dragged == PointerButton::Secondary, dragged != PointerButton::Primary);
        assert_eq!((turned, moved), expected, "{dragged:?}");
        assert!(window.opened().canvas.document.has_unsaved_changes(), "the left button painted");
    }

    let before = window.opened().model_view.camera;
    window.frame(vec![Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, 3.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    }]);
    window.frame(vec![]);
    assert_ne!(window.opened().model_view.camera.eye(), before.eye());

    let key =
        |pressed| Event::Key { key: Key::F, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    window.frame(vec![Event::PointerGone]);
    (0..30).for_each(|_| window.frame(vec![])); // let the wheel's smooth scrolling end
    window.frame(vec![key(true), key(false)]);
    let mut framed = window.opened().model_view.camera;
    let mesh = &window.opened().vehicle.mesh;
    assert_ne!(framed.eye(), before.eye());
    framed.frame(mesh.min, mesh.max);
    assert_eq!(framed, window.opened().model_view.camera);
}

/// The whole way: paints one stroke over two slots of a real vehicle, saves, opens and exports it. The files stay in
/// `%TEMP%\ArmaLiveryScratch\vehicle` to be looked at and tried in the game.
#[test]
#[ignore = "reads the installed game"]
fn paints_two_slots_and_exports_them() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("vehicle");
    fs::create_dir_all(&folder).unwrap();
    for old in fs::read_dir(&folder).unwrap() {
        fs::remove_file(old.unwrap().path()).unwrap();
    }
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let looks = |window: &Window| -> Vec<Vec<Pixel>> {
        let document = &window.opened().canvas.document;
        (0..document.slots().len()).map(|slot| document.flatten(slot)).collect()
    };
    let painted = |window: &Window| -> Vec<usize> {
        let document = &window.opened().canvas.document;
        (0..document.slots().len()).filter(|&slot| document.is_painted(slot)).collect()
    };
    let untouched = looks(&window);

    // from the door down over the wheel, in one stroke
    let (door, wheel) = (pos2(494.0, 568.0), pos2(661.0, 690.0));
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    window.frame(vec![Event::PointerMoved(door)]);
    window.frame(vec![press(door, true)]);
    let mut slowest = Duration::ZERO;
    for step in 1..=20 {
        let start = Instant::now();
        window.frame(vec![Event::PointerMoved(door.lerp(wheel, step as f32 / 20.0))]);
        slowest = slowest.max(start.elapsed());
    }
    window.frame(vec![press(wheel, false)]);
    println!("slowest frame of the stroke: {slowest:?}");
    assert_eq!(painted(&window), [0, 1]);
    window.screen.save(&folder.join("window.png"));
    let after_stroke = looks(&window);

    let key = |key, modifiers| {
        [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
    };
    window.frame(key(Key::Z, Modifiers::COMMAND));
    assert!(looks(&window) == untouched && painted(&window).is_empty());
    window.frame(key(Key::Y, Modifiers::COMMAND));
    assert!(looks(&window) == after_stroke);

    // a stroke in the UV view, and back
    let (left, right) = (pos2(1196.0, 377.0), pos2(1277.0, 393.0));
    window.frame(vec![Event::PointerMoved(left)]);
    window.frame(vec![press(left, true), Event::PointerMoved(right), press(right, false)]);
    let hover = window.opened().hover.clone().unwrap();
    let texel = (hover.uv.y * 4096.0) as usize * 4096 + (hover.uv.x * 4096.0) as usize;
    let look = looks(&window);
    assert_eq!((look[0][texel], look[1] == after_stroke[1]), ([200, 30, 30, 255], true));
    window.frame(key(Key::Z, Modifiers::COMMAND));
    assert!(looks(&window) == after_stroke);

    // closing it asks first, and saving comes back to it
    let ctx = window.ctx.clone();
    window.panels().request(&ctx, Next::CloseTab(0));
    (0..30).for_each(|_| window.frame(vec![])); // it fades in
    window.screen.save(&folder.join("question.png"));
    window.frame(key(Key::Escape, Modifiers::NONE));
    assert!(window.panels().dialog.is_none() && looks(&window) == after_stroke);
    let project = folder.join("van.armalivery");
    window.panels().request(&ctx, Next::CloseTab(0));
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(_))));
    let click = |pos| vec![Event::PointerMoved(pos), press(pos, true), press(pos, false)];
    let (dont_save, cancel) = (pos2(768.0, 492.0), pos2(841.0, 492.0));
    window.frame(click(cancel));
    assert!(window.panels().dialog.is_none() && looks(&window) == after_stroke);
    window.panels().save_to(&ctx, folder.join("no such folder").join("van.armalivery"), Some(Next::Quit));
    while window.panels().busy.is_some() {
        window.frame(vec![]);
    }
    assert!(window.panels().error.is_some() && !window.panels().may_close, "a failed save does not lead to quitting");
    assert!(window.opened().canvas.document.has_unsaved_changes());
    window.panels().closing(&ctx);
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::Quit))) && !window.panels().may_close);
    window.panels().dialog = None;
    window.panels().save_to(&ctx, project.clone(), Some(Next::CloseTab(0)));
    window.wait();
    assert!(window.panels().open.is_none());

    window.reopen(&project);
    window.wait();
    assert!(looks(&window) == after_stroke && !window.opened().canvas.document.has_unsaved_changes());
    assert_eq!(window.opened().project, Some(project));
    window.panels().closing(&ctx);
    assert!(!window.panels().is_blocked(), "nothing to lose");

    let start = Instant::now();
    window.panels().export_to(&ctx, &folder);
    window.wait();
    println!("exported in {:?} to {}", start.elapsed(), folder.display());
    let Some(Dialog::Exported(export)) = &window.panels().dialog else { panic!("not exported") };
    let files: Vec<PathBuf> = export.files().iter().map(|file| folder.join(file)).collect();
    println!("{}", export.snippet());
    window.frame(vec![]);
    window.screen.save(&folder.join("exported.png"));
    for (slot, look) in after_stroke.iter().enumerate().take(2) {
        let data = fs::read(&files[slot * 2]).unwrap();
        let texture = Paa::parse(&data).unwrap().decode(0).unwrap();
        let squares = texture.rgba.iter().zip(look.as_flattened()).map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2));
        let error = (squares.sum::<f64>() / texture.rgba.len() as f64).sqrt();
        println!("slot {slot}: {} x {}, off by {error:.2} on average", texture.width, texture.height);
        assert!(error < 4.0);
    }
    window.panels().dialog = None;
    window.panels().export_to(&ctx, &folder);
    assert!(matches!(window.panels().dialog, Some(Dialog::Overwrite(..))), "asks before replacing files");

    // without saving, the changes go
    window.panels().dialog = None;
    window.frame(vec![]);
    window.frame(click(door));
    assert!(window.opened().canvas.document.has_unsaved_changes());
    window.panels().request(&ctx, Next::CloseTab(0));
    (0..30).for_each(|_| window.frame(vec![]));
    window.frame(click(dont_save));
    window.wait();
    assert!(window.panels().open.is_none());
}

/// Paints, saves, opens and exports a uniform and a backpack whose texture is not square. The files stay in
/// `%TEMP%\ArmaLiveryScratch\uniform` and `backpack` to be looked at and tried in the game.
#[test]
#[ignore = "reads the installed game"]
fn paints_a_uniform_and_a_backpack_and_exports_them() {
    let middle = pos2(560.0, 376.0);
    for (class, name) in [("U_B_CombatUniform_mcam", "uniform"), ("B_Kitbag_mcamo", "backpack")] {
        let folder = std::env::temp_dir().join("ArmaLiveryScratch").join(name);
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap(); // the export would ask about files that are there
        }
        fs::create_dir_all(&folder).unwrap();
        let mut window = Window::open(class);
        let ctx = window.ctx.clone();
        let is_uniform = window.panels().subject == Subject::Uniform;
        let size = window.opened().vehicle.slots[0].size;
        println!("{class}: {size:?}");
        assert_eq!(size[0] != size[1], !is_uniform);
        let view = if is_uniform { View::FrontCorner } else { View::RearCorner };
        let turn = |window: &mut Window, view| {
            let mesh = window.opened().vehicle.clone();
            let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
            camera.look_from(view);
            camera.frame(mesh.mesh.min, mesh.mesh.max);
        };
        turn(&mut window, view);
        let look = |window: &Window| window.opened().canvas.document.flatten(0);
        let vanilla = look(&window);

        // the right sleeve, or across the bag
        let from = if is_uniform { pos2(473.0, 330.0) } else { middle + vec2(-60.0, 60.0) };
        let to = if is_uniform { pos2(413.0, 406.0) } else { middle + vec2(60.0, 200.0) };
        window.panels().tool.brush.size = 0.06;
        window.drag(from, to);
        assert!(look(&window) != vanilla);
        window.key(Key::N, Modifiers::COMMAND | Modifiers::SHIFT);
        window.key(Key::G, Modifiers::NONE);
        window.panels().tool.colour = [30, 80, 170];
        window.click(if is_uniform { pos2(1196.0, 199.0) } else { pos2(1236.0, 320.0) });
        assert_eq!(window.panels().error, None);
        let painted = look(&window);
        window.frame(vec![Event::PointerMoved(from)]);
        window.screen.save(&folder.join("window.png"));

        window.panels().display.shared = true;
        let start = Instant::now();
        window.frame(vec![]);
        println!("shared texels found in {:?}", start.elapsed());
        window.frame(vec![]);
        window.screen.save(&folder.join("shared.png"));
        if is_uniform {
            window.panels().display.shared = false;
            window.panels().backpack.shown = true;
            turn(&mut window, View::RearCorner);
            let on_bag = pos2(610.0, 355.0);
            window.frame(vec![Event::PointerMoved(on_bag)]);
            window.frame(vec![]);
            window.screen.save(&folder.join("worn.png"));
            assert!(window.panels().backpack.shown && window.opened().hover.is_none(), "the backpack is in the way");
            let version = window.opened().canvas.document.version();
            window.key(Key::B, Modifiers::NONE);
            window.click(on_bag);
            assert_eq!(window.opened().canvas.document.version(), version);
            window.panels().backpack.shown = false;
            window.click(on_bag);
            assert_ne!(window.opened().canvas.document.version(), version);
            window.key(Key::Z, Modifiers::COMMAND);
            // the insignia
            window.click_label("Slots");
            window.frame(vec![]);
            let title = {
                let texts = window.screen.texts.borrow();
                texts.iter().find(|(text, _)| text.contains("insignia")).unwrap().0.clone()
            };
            window.click_label(&title);
            window.click(pos2(1309.0, 329.0));
            assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("insignia")));
        }

        let project = folder.join("project.armalivery");
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        window.reopen(&project);
        window.wait();
        assert!(look(&window) == painted && window.opened().vehicle.class == class);
        window.panels().export_to(&ctx, &folder);
        window.wait();
        let Some(Dialog::Exported(export)) = &window.panels().dialog else { panic!("not exported") };
        println!("{}\n{}", export.instructions(), export.snippet());
        let data = fs::read(folder.join(&export.files()[0])).unwrap();
        (0..20).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join("exported.png"));
        let texture = Paa::parse(&data).unwrap().decode(0).unwrap();
        assert_eq!([texture.width, texture.height], size);
        let squares = texture.rgba.iter().zip(painted.as_flattened()).map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2));
        let error = (squares.sum::<f64>() / texture.rgba.len() as f64).sqrt();
        println!("off by {error:.2} on average");
        assert!(error < 5.0);
    }
}

/// The map for Send to game is chosen beside the button, and kept for the next start only if that is wanted.
#[test]
#[ignore = "reads the installed game"]
fn sends_to_the_chosen_map() {
    let base = std::env::temp_dir().join("ArmaLiveryScratch").join("map");
    let documents = base.with_extension("documents");
    for old in [&base, &documents] {
        if old.exists() {
            fs::remove_dir_all(old).unwrap();
        }
    }
    fs::create_dir_all(documents.join("Arma 3")).unwrap();
    let missions = documents.join("Arma 3/missions");
    let button = |world: &str| format!("{world} {}", egui_phosphor::regular::CARET_DOWN);
    let send = |window: &mut Window, world: World| {
        window.click_label("Send to game");
        window.wait();
        let notice = window.panels().notice.clone().unwrap();
        assert!(notice.contains(&format!("ArmaLivery_live_test on the map {}", world.in_editor())), "{notice}");
        assert!(missions.join(format!("ArmaLivery_live_test.{}/live/manifest_1.txt", world.name())).is_file());
    };
    let choose = |window: &mut Window, from: &str, label: &str| {
        window.click_label(&button(from));
        assert!(egui::Popup::is_any_open(&window.ctx));
        window.click_label(label);
        window.screen.save(&base.with_extension(format!("{from}_{label}.png")));
        window.key(Key::Escape, Modifiers::NONE);
        window.frame(vec![]);
    };

    let class = "B_GEN_Van_02_vehicle_F";
    let mut window = Window::open_in(class, base.clone());
    send(&mut window, World::Vr);
    assert!(!missions.join("ArmaLivery_live_test.Altis").exists());
    choose(&mut window, "VR", "Altis");
    send(&mut window, World::Altis);
    drop(window);

    let mut window = Window::open_in(class, base.clone());
    assert_eq!(window.panels().world, World::Altis, "it was remembered");
    choose(&mut window, "Altis", "Remember the last one");
    assert_eq!(window.panels().world, World::Altis, "until the program ends");
    drop(window);
    assert_eq!(Window::open_in(class, base.clone()).panels().world, World::Vr);
}

/// The button for the live test, from the question about the profile to what lies in the mission's folder. All of it in
/// `%TEMP%\ArmaLiveryScratch\live test.*`; the mission there can be copied to a profile to try it.
#[test]
#[ignore = "reads the installed game"]
fn sends_paint_to_a_test_mission() {
    let base = std::env::temp_dir().join("ArmaLiveryScratch").join("live test");
    fs::create_dir_all(base.parent().unwrap()).unwrap();
    let documents = base.with_extension("documents");
    for old in [&base, &documents] {
        if old.exists() {
            fs::remove_dir_all(old).unwrap();
        }
    }
    let mut window = Window::open_in("B_GEN_Van_02_vehicle_F", base.clone());
    let ctx = window.ctx.clone();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&base.with_extension(name));
    };
    window.drag(pos2(494.0, 568.0), pos2(661.0, 690.0)); // over both slots
    window.click_label("Send to game");
    assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("no Arma 3 profile")));

    for profile in ["Arma 3", "Arma 3 - Other Profiles/Tester"] {
        fs::create_dir_all(documents.join(profile)).unwrap();
    }
    window.click_label("Send to game");
    assert!(matches!(&window.panels().dialog, Some(Dialog::Profile(profiles)) if profiles.len() == 2));
    picture(&mut window, "1_question.png");
    window.click_label("Tester");
    let start = Instant::now();
    window.wait();
    println!("sent in {:?}", start.elapsed());
    picture(&mut window, "2_sent.png");
    assert!(window.panels().notice.as_ref().is_some_and(|notice| notice.contains("ArmaLivery_live_test")));
    assert_eq!(fs::read_dir(documents.join("Arma 3")).unwrap().count(), 0, "the other profile is left alone");
    let live = documents.join("Arma 3 - Other Profiles/Tester/missions/ArmaLivery_live_test.VR/live");
    let manifest = fs::read_to_string(live.join("manifest_1.txt")).unwrap();
    println!("{manifest}");
    assert!(manifest.starts_with(r#"[["B_GEN_Van_02_vehicle_F 0","vehicle","B_GEN_Van_02_vehicle_F",""#));
    let look = flat(&window);
    for (slot, file) in manifest.split('"').filter_map(|word| word.strip_prefix("live\\")).enumerate() {
        let texture = Paa::parse(&fs::read(live.join(file)).unwrap()).unwrap().decode(0).unwrap();
        let squares = texture.rgba.iter().zip(look[slot].as_flattened());
        let squares = squares.map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2));
        assert!((squares.sum::<f64>() / texture.rgba.len() as f64).sqrt() < 4.0);
    }

    // the profile is remembered, and the line goes away with the next click
    window.key(Key::Z, Modifiers::COMMAND);
    window.click_label("Send to game");
    window.wait();
    assert!(window.panels().dialog.is_none() && window.panels().notice.is_some());
    let manifest = fs::read_to_string(live.join("manifest_2.txt")).unwrap();
    assert!(manifest.contains(r##"[0,"#reset"],[1,"#reset"]"##) && !manifest.contains(".paa"));
    window.click(pos2(494.0, 568.0));
    assert_eq!(window.panels().notice, None);

    // whatever is open goes along
    let painted = flat(&window);
    for class in ["B_GEN_Van_02_vehicle_F", "B_Heli_Transport_01_F", "U_B_CombatUniform_mcam", "B_AssaultPack_khk"] {
        window.panels().request(&ctx, Next::OpenClass(class.into()));
        window.wait();
        if class.ends_with("vehicle_F") {
            window.drag(pos2(494.0, 568.0), pos2(661.0, 690.0));
            assert!(flat(&window) != painted);
        }
    }
    window.click_label("Send to game");
    window.wait();
    assert!(window.panels().notice.as_ref().is_some_and(|notice| notice.starts_with("Sent 5 tabs.")));
    let manifest = fs::read_to_string(live.join("manifest_3.txt")).unwrap();
    println!("{manifest}");
    for start in [
        r#"[["B_GEN_Van_02_vehicle_F 0","vehicle","#,
        r#"["B_GEN_Van_02_vehicle_F 1","vehicle","#,
        r#"["B_Heli_Transport_01_F 0","vehicle","#,
        r#"["U_B_CombatUniform_mcam 0","uniform","#,
        r#"["B_AssaultPack_khk 0","backpack","#,
    ] {
        assert!(manifest.contains(start), "{start}");
    }
    assert!(["3_0_0_", "3_1_0_"].iter().all(|file| manifest.contains(file)), "each has its own paint");
    picture(&mut window, "4_all.png");
    while window.panels().tabs().count() > 1 {
        window.panels().close_tab(1);
    }
    window.click_label("Send to game");
    window.wait();
    let manifest = fs::read_to_string(live.join("manifest_4.txt")).unwrap();
    assert!(manifest.contains("vehicle_F 0") && !manifest.contains("vehicle_F 1") && !manifest.contains("Heli"));

    // the settings can change it
    window.click_label("File");
    window.click_label("Settings");
    window.click_label("Folders and game");
    picture(&mut window, "3_settings.png");
    let default = live::profiles(&documents).unwrap().into_iter().find(|p| p.folder.ends_with("Arma 3")).unwrap();
    window.click_label(&default.name);
    let kept = Kept::<Settings>::load(base.join("settings.json"));
    assert_eq!((kept.problem, kept.now.profile), (None, Some(default.folder)));
}

/// Which models have plates for the squad's logo, whatever texture the plates have at first, and that each of them shows the
/// whole canvas the right way round.
#[test]
#[ignore = "reads the installed game"]
fn finds_the_logo_plates() {
    let catalogue = catalogue();
    let mut models = BTreeSet::new();
    let listed = catalogue.objects.iter().filter(|o| o.is_listed && o.category.subject() == Subject::Vehicle);
    let objects: Vec<_> = listed.filter(|object| models.insert(&object.model)).collect();
    let mut found = BTreeSet::new();
    let mut strange = Vec::new();
    for object in &objects {
        let mesh = Mesh::build(&catalogue, object, true).unwrap();
        assert_eq!(mesh.has_logo_plates, mesh.slots.last().is_some_and(|slot| slot.selection == SQUAD_LOGO));
        if !mesh.has_logo_plates {
            continue;
        }
        found.insert(object.class.clone());
        let slot = mesh.slots.len() - 1;
        let groups = mesh.groups.iter().filter(|group| group.slot == Some(slot));
        let triangles: Vec<_> = groups.clone().flat_map(|group| group.triangles.clone()).collect();
        assert!(!triangles.is_empty() && mesh.slots[slot].unpaintable.is_none(), "{}", object.class);
        assert_eq!(mesh.slots[slot].texture, "", "it starts transparent");
        let uvs = || triangles.iter().flat_map(|&t| mesh.corner_uvs(t));
        let (min, max) = uvs().fold((glam::Vec2::MAX, glam::Vec2::MIN), |(a, b), uv| (a.min(uv), b.max(uv)));
        // seen from outside, u goes on clockwise from v: a negative area would be a mirrored plate
        let mirrored = triangles.iter().filter(|&&triangle| {
            let [a, b, c] = mesh.corner_uvs(triangle);
            (b - a).perp_dot(c - a) > 0.0
        });
        let (mirrored, hidden) = (mirrored.count(), groups.filter(|group| group.hidden != Hidden::No).count());
        if mirrored > 0 || hidden > 0 || min.min_element() < -0.05 || max.max_element() > 1.05 {
            strange.push(format!("{}: {mirrored} mirrored, {hidden} hidden, {min} to {max}", object.class));
        }
    }
    println!("{} of {} models have plates: {found:?}", found.len(), objects.len());
    strange.iter().for_each(|line| println!("  {line}"));
    let of_model = |class: &str| Mesh::build(&catalogue, catalogue.object(class).unwrap(), false).unwrap();
    // the plates of the first two have another texture than most
    for class in ["O_Plane_Fighter_02_F", "I_Plane_Fighter_04_F", "B_Heli_Transport_01_F"] {
        assert!(of_model(class).has_logo_plates, "{class}");
    }
    for class in ["O_Heli_Transport_04_F", "B_GEN_Van_02_vehicle_F", "B_Soldier_F"] {
        assert!(catalogue.object(class).is_err() || !of_model(class).has_logo_plates, "{class}");
    }
}

/// The squad logo of the Ghost Hawk: added, painted, exported, sent, saved, opened again and taken off. Pictures and files
/// go to `%TEMP%\ArmaLiveryScratch\logo`.
#[test]
#[ignore = "reads the installed game"]
fn paints_the_squad_logo() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("logo");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(folder.join("export")).unwrap();
    let mut window = Window::open("B_Heli_Transport_01_F");
    let ctx = window.ctx.clone();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(name));
    };
    let before = flat(&window);
    let older = folder.join("older.armalivery");
    window.panels().save_to(&ctx, older.clone(), None);
    window.wait();

    window.click_label("Slots");
    picture(&mut window, "1_off.png");
    window.click_label("Add 256 x 256");
    window.wait();
    let logo = before.len();
    let opened = window.opened();
    assert_eq!((opened.canvas.document.slots()[logo].size(), opened.slot), ([256; 2], logo));
    assert!(opened.canvas.document.has_unsaved_changes() && !opened.canvas.document.is_painted(logo));

    // a letter that shows which way round it is, in the UV view
    window.panels().tool.placing.text.text = "R".into();
    window.panels().tool.placing.text_size = 0.12;
    window.key(Key::X, Modifiers::NONE);
    window.click(pos2(1313.0, 330.0));
    assert_eq!(window.panels().error, None);
    assert!(window.opened().canvas.document.is_painted(logo));
    assert!(flat(&window)[..logo] == before, "nothing else is painted");
    let centre = {
        let mesh = &window.opened().vehicle.mesh;
        let group = mesh.groups.iter().find(|group| group.slot == Some(logo)).unwrap();
        mesh.corners(group.triangles.start)[0]
    };
    println!("a plate at {centre}");
    window.frame(vec![Event::PointerMoved(pos2(20.0, 832.0))]);
    let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
    camera.look_from(if centre.x > 0.0 { View::Right } else { View::Left });
    camera.frame(centre - 0.5, centre + 0.5);
    picture(&mut window, "2_painted.png");

    let sent = folder.join("profile");
    window.panels().export_to(&ctx, &folder.join("export"));
    window.wait();
    picture(&mut window, "3_exported.png");
    window.click_label("Close");
    let code = fs::read_to_string(folder.join("export/b_heli_transport_01_f_init.txt")).unwrap();
    assert!(
        code.contains(r#"this setObjectTexture ["clan", "textures\b_heli_transport_01_f_clan_ca.paa"];"#),
        "{code}"
    );
    live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
    let manifest = sent.join("missions/ArmaLivery_live_test.VR/live/manifest_1.txt");
    assert!(fs::read_to_string(manifest).unwrap().contains(r#"["clan","live\1_0_clan_ca.paa"]"#));

    let painted = flat(&window);
    let project = folder.join("logo.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    window.reopen(&older);
    window.wait();
    assert_eq!(window.opened().canvas.document.slots().len(), logo, "a project without it opens without it");
    window.reopen(&project);
    window.wait();
    assert!(flat(&window) == painted);

    window.click_label("Slots");
    window.click_label("x");
    window.click_label("Delete for good?");
    window.wait();
    assert!(flat(&window) == before);
    window.click_label("Add 512 x 512");
    window.wait();
    assert_eq!(window.opened().canvas.document.slots()[logo].size(), [512; 2]);
    assert!(!window.opened().canvas.document.is_painted(logo));
}

/// Fills, layers, blend modes and the eyedropper in the real window. Pictures and files go to
/// `%TEMP%\ArmaLiveryScratch\layers`.
#[test]
#[ignore = "reads the installed game"]
fn builds_a_layered_livery() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("layers");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap(); // the export would ask about files that are there
    }
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let look = |window: &Window| window.opened().canvas.document.flatten(0);
    let (vanilla, door) = (look(&window), pos2(494.0, 568.0));
    let ctx = window.ctx.clone();

    // the whole island under the door, then a stroke over it on a layer of its own
    window.key(Key::G, Modifiers::NONE);
    window.click(door);
    let filled = look(&window);
    let count = filled.iter().zip(&vanilla).filter(|(a, b)| a != b).count();
    println!("the island has {count} texels");
    assert!(count > 100_000 && window.opened().canvas.document.is_settled());
    window.screen.save(&folder.join("filled.png"));
    window.key(Key::N, Modifiers::COMMAND | Modifiers::SHIFT);
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.colour = [20, 200, 90];
    window.drag(door, door + vec2(80.0, 20.0));
    let document = &window.opened().canvas.document;
    assert_eq!((document.layers().len(), document.active()), (2, 1));
    let stroked = look(&window);
    assert!(stroked != filled);
    window.change(|document| document.change_layer(1, |layer| layer.blend = Blend::Multiply));
    assert!(look(&window) != stroked);
    (0..3).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("layers.png"));

    // Alt takes the colour one sees, whatever the tool, and paints nothing
    let version = window.opened().canvas.document.version();
    window.click_with(door, Modifiers::ALT);
    assert_eq!(window.opened().canvas.document.version(), version);
    let hover = window.opened().hover.clone().unwrap();
    let texel = [hover.uv.x, hover.uv.y].map(|share| (share.fract() * 4096.0) as u32);
    let [r, g, b, _] = window.opened().canvas.document.colour_at(0, texel);
    assert_eq!(window.panels().tool.colour, [r, g, b]);
    assert_eq!([r, g, b], [16, 24, 11], "red with green multiplied on it");

    // the flood in the UV view stays on what is similar
    window.key(Key::G, Modifiers::NONE);
    window.panels().tool.fill_by = FillBy::Similar;
    let before = look(&window);
    window.change(|document| document.add_layer());
    window.click(pos2(1236.0, 377.0));
    let error = window.panels().error.clone();
    println!(
        "flood in the UV view: {} texels, {error:?}",
        look(&window).iter().zip(&before).filter(|(a, b)| a != b).count()
    );
    window.frame(vec![]);
    window.screen.save(&folder.join("flood.png"));

    // a hidden layer is not painted on
    window.change(|document| document.change_layer(2, |layer| layer.visible = false));
    let version = window.opened().canvas.document.version();
    window.click(door);
    assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("hidden")));
    assert_eq!(window.opened().canvas.document.version(), version);

    // what is exported is what one sees
    window.panels().error = None;
    let shown = look(&window);
    window.panels().export_to(&ctx, &folder);
    window.wait();
    let file = fs::File::open(folder.join("b_gen_van_02_vehicle_f_0_camo1_co.png")).unwrap();
    let mut reader = png::Decoder::new(std::io::BufReader::new(file)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    assert!(pixels == shown.as_flattened());
}

/// The button that fills all of a slot, what it keeps to, and a click beside everything on the texture. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\fill`.
#[test]
#[ignore = "reads the installed game"]
fn a_whole_slot_is_filled() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("fill");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let look = |window: &Window| window.opened().canvas.document.flatten(window.opened().slot);
    let changed = |a: &[[u8; 4]], b: &[[u8; 4]]| a.iter().zip(b).filter(|(a, b)| a != b).count();
    let (vanilla, slot) = (look(&window), window.opened().slot);
    window.key(Key::G, Modifiers::NONE);

    // an island is selected, and only that is filled
    let door = pos2(494.0, 568.0);
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Island;
    window.click(door);
    window.key(Key::G, Modifiers::NONE);
    window.click_label("Fill whole slot");
    let island = changed(&look(&window), &vanilla);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(look(&window) == vanilla, "one step");
    window.change(|document| document.select(None));

    window.click_label("Fill whole slot");
    assert_eq!(window.panels().error, None);
    let whole = changed(&look(&window), &vanilla);
    println!("{island} texels of the island, {whole} of the slot");
    assert!(island > 100_000 && whole > island * 2);
    let document = &window.opened().canvas.document;
    assert!((0..document.slots().len()).all(|other| other == slot || !document.is_painted(other)));
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("1_filled.png"));
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(look(&window) == vanilla, "one step");

    // beside all of it nothing went wrong, and the line at the bottom says what to do
    let places = (0..400).map(|number| pos2(1050.0 + (number % 20) as f32 * 25.0, 200.0 + (number / 20) as f32 * 20.0));
    let is_unused = |place| {
        window.click(place);
        window.panels().notice.is_some()
    };
    assert!(places.into_iter().any(is_unused), "there is unused space");
    assert_eq!(window.panels().error, None);
    window.frame(vec![]);
    window.screen.save(&folder.join("2_unused.png"));
    assert!(window.screen.texts.borrow().iter().any(|(text, _)| text.starts_with("Unused space")));

    window.change(|document| document.change_layer(0, |layer| layer.visible = false));
    window.click_label("Fill whole slot");
    assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("hidden")));
}

/// The layer panel by pointer and keyboard. The places are those of the pictures from `builds_a_layered_livery`.
#[test]
#[ignore = "reads the installed game"]
fn the_layer_panel_does_what_it_says() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let layers = |window: &Window| -> Vec<(String, bool, u32)> {
        let layers = window.opened().canvas.document.layers().iter();
        layers.map(|l| (l.name.clone(), l.visible, (l.opacity * 100.0).round() as u32)).collect()
    };
    let one = |name: &str, visible, opacity| (name.to_owned(), visible, opacity);
    window.click_label("New layer");
    window.frame(vec![]);
    // the last such text, as the options of the brush are in the window too
    let place = |label: &str| {
        let texts = window.screen.texts.borrow();
        let found = texts.iter().rfind(|(text, _)| text == label).map(|(_, rect)| rect.center());
        found.unwrap_or_else(|| panic!("there is no \"{label}\" in {texts:?}"))
    };
    // beside the names, which move when they are changed
    let [upper, lower] = ["Layer 2", "Layer 1"].map(|name| place(name) + vec2(60.0, 0.0));
    let (opacity, eye) = (place("100"), pos2(place(icon::EYE).x, lower.y)); // the eye of the lower one
    assert_eq!(layers(&window), [one("Layer 1", true, 100), one("Layer 2", true, 100)]);

    // the whole drag is one step, and the keys work right after it
    let version = window.opened().canvas.document.version();
    let end = opacity - vec2(39.0, 0.0); // of the slider
    window.drag(end, end - vec2(198.0, 0.0));
    let opacity = layers(&window)[1].2;
    assert!((40..60).contains(&opacity), "{opacity}");
    assert_eq!(window.opened().canvas.document.version(), version + 1);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(layers(&window)[1].2, 100);

    window.click(eye); // the lower one's tick
    assert_eq!(layers(&window)[0], one("Layer 1", false, 100));
    (0..30).for_each(|_| window.frame(vec![])); // egui counts clicks in a row wherever they are
    window.click(lower);
    assert_eq!(window.opened().canvas.document.active(), 0);

    window.click(lower); // the second in a row
    assert!(window.opened().renaming.is_some());
    window.frame(vec![]);
    window.key(Key::A, Modifiers::COMMAND);
    window.frame(vec![Event::Text("Base coat, b".into())]); // letters are not shortcuts now
    window.key(Key::Enter, Modifiers::NONE);
    window.frame(vec![]);
    assert_eq!(
        (layers(&window)[0].clone(), window.opened().renaming.is_none()),
        (one("Base coat, b", false, 100), true)
    );

    window.drag(lower, upper);
    window.frame(vec![]);
    assert_eq!(layers(&window), [one("Layer 2", true, 100), one("Base coat, b", false, 100)]);
    assert_eq!(window.opened().canvas.document.active(), 1);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(layers(&window)[0].0, "Base coat, b");

    // a key does not delete a layer from under the drag
    let press = |pos, pressed| {
        let (button, modifiers) = (PointerButton::Primary, Modifiers::NONE);
        Event::PointerButton { pos, button, pressed, modifiers }
    };
    window.frame(vec![Event::PointerMoved(upper)]);
    window.frame(vec![press(upper, true)]);
    window.frame(vec![Event::PointerMoved(upper.lerp(lower, 0.5))]);
    window.frame(vec![Event::PointerMoved(lower)]);
    window.key(Key::Delete, Modifiers::NONE);
    window.frame(vec![press(lower, false)]);
    window.frame(vec![]);
    assert_eq!(layers(&window), [one("Layer 2", true, 100), one("Base coat, b", false, 100)]);
    window.key(Key::Z, Modifiers::COMMAND);

    window.click(eye);
    window.click(upper);
    window.click_label(icon::ARROW_LINE_DOWN);
    assert_eq!(layers(&window), [one("Base coat, b", true, 100)]);

    // the name that is being typed goes to its layer, not to the one that takes its number
    window.click_label("New layer");
    window.panels().open.as_mut().unwrap().renaming = Some((1, "Half typed".into()));
    window.frame(vec![]);
    window.click_label(icon::COPY);
    let names: Vec<_> = layers(&window).into_iter().map(|(name, ..)| name).collect();
    assert_eq!(names, ["Base coat, b", "Half typed", "Half typed copy"]);
    assert!(window.opened().renaming.is_none());

    // Tab goes to a button, which must not end the shortcuts
    window.key(Key::Tab, Modifiers::NONE);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(layers(&window).len(), 2);
}

/// A window that goes away without a word, as in a crash, and what the next one offers.
#[test]
#[ignore = "reads the installed game"]
fn recovers_painting_after_a_crash() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let autosaves = window.panels().places.autosaves();
    let door = pos2(494.0, 568.0);
    window.drag(door, door + vec2(60.0, 10.0));
    fs::create_dir_all(&autosaves).unwrap(); // the first autosave may not have made it yet
    let project = autosaves.join("the user's own.armalivery");
    let ctx = window.ctx.clone();
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    let saved = fs::read(&project).unwrap();
    window.drag(door, door + vec2(0.0, 60.0));
    let painted = window.opened().canvas.document.flatten(0);
    let start = Instant::now();
    let left_behind = loop {
        window.frame(vec![]);
        let files = fs::read_dir(&autosaves).unwrap().map(|file| file.unwrap().path());
        let autosave = files.filter(|path| *path != project).find(|path| path.extension().unwrap() == "armalivery");
        if let Some(path) = autosave {
            break path;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "no autosave");
        std::thread::sleep(Duration::from_millis(5));
    };
    println!("autosaved after {:?}", start.elapsed());
    drop(window);

    let mut window = Window::open_in("C_Hatchback_01_F", autosaves.parent().unwrap().to_owned());
    let Some(Dialog::Recover(paint_ui::autosave::Recovery { orphans, .. })) = &window.panels().dialog else {
        panic!("nothing is offered")
    };
    assert_eq!((orphans.len(), orphans[0].about.project.as_ref()), (1, Some(&project)));
    (0..30).for_each(|_| window.frame(vec![]));
    let picture = std::env::temp_dir().join("ArmaLiveryScratch").join("recovery.png");
    window.screen.save(&picture);
    println!("{}", picture.display());
    window.click_label("Recover");
    let ctx = window.ctx.clone();
    window.wait();
    let opened = window.opened();
    assert!(opened.vehicle.class == "B_GEN_Van_02_vehicle_F" && opened.canvas.document.flatten(0) == painted);
    assert!(opened.canvas.document.has_unsaved_changes() && opened.project.is_none());
    assert_eq!(opened.recovered_from.as_ref(), Some(&project));
    assert!(fs::read(&project).unwrap() == saved, "the user's file is as it was");
    window.panels().closing(&ctx);
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::Quit))));
    window.panels().dialog = None;
    window.panels().leave();
    assert!(left_behind.exists(), "nobody has agreed to lose it");

    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    assert!(!left_behind.exists() && fs::read(&project).unwrap() != saved);
    assert_eq!(fs::read_dir(&autosaves).unwrap().count(), 1, "only the project is left");
}

/// Opens every part of every vehicle, listed ones, and prints how far each goes.
#[test]
#[ignore = "reads the installed game"]
fn every_moving_part_opens() {
    let catalogue = catalogue();
    let mut models = BTreeSet::new();
    let listed = catalogue.objects.iter().filter(|o| o.is_listed && o.category.subject() == Subject::Vehicle);
    let objects: Vec<_> = listed.filter(|object| models.insert(&object.model)).collect();
    let mut moving = 0;
    for object in objects {
        let mut mesh = Mesh::build(&catalogue, object, false).unwrap();
        let count = mesh.rig.parts.len();
        if count == 0 {
            continue;
        }
        moving += 1;
        println!("{}", object.class);
        let bounds = |mesh: &paint_ui::mesh::Mesh, part: usize| {
            let groups = mesh.groups.iter().filter(|group| group.parts.iter().any(|used| used.part == part));
            let corners = groups.flat_map(|group| group.triangles.clone()).flat_map(|t| mesh.corners(t));
            corners.fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)))
        };
        let size = (mesh.max - mesh.min).length();
        for part in 0..count {
            let mut states = vec![PartState::Closed; count];
            mesh.pose(&states);
            let closed = bounds(&mesh, part);
            states[part] = PartState::Open;
            mesh.pose(&states);
            let open = bounds(&mesh, part);
            assert!(mesh.positions.iter().chain(&mesh.normals).all(|p| p.is_finite()));
            let triangles: usize =
                mesh.groups.iter().filter(|g| g.parts.iter().any(|u| u.part == part)).map(|g| g.triangles.len()).sum();
            let shown = mesh.groups.iter().any(|g| g.hidden == Hidden::No && g.parts.iter().any(|u| u.part == part));
            println!(
                "   {:26} {:?} n={triangles} shown={shown} closed {:.2} {:.2}  open {:.2} {:.2}",
                mesh.rig.parts[part].name, mesh.rig.parts[part].start, closed.0, closed.1, open.0, open.1
            );
            assert!((open.0 + open.1 - closed.0 - closed.1).length() / 2.0 < size, "it flew away");
            let name = &mesh.rig.parts[part].name;
            let outermost = |(min, max): (Vec3, Vec3)| max.x.max(-min.x);
            if name.ends_with("door") && name.contains("eft") | name.contains("ight") {
                assert!(outermost(open) > outermost(closed) - 0.1, "it opens into the vehicle");
            } else if name == "Canopy" {
                assert!(open.1.y > closed.1.y, "it opens downwards");
            } else if name.ends_with("'s hatch") {
                assert!(open.1.y > closed.1.y - 0.05, "it opens into the vehicle");
            }
        }
    }
    println!("{moving} models with moving parts");
}

/// `ARMALIVERY_CLASS`, with all parts closed, open and hidden, from two sides.
#[test]
#[ignore = "reads the installed game"]
fn draws_moving_parts() {
    let class = std::env::var("ARMALIVERY_CLASS").unwrap_or("B_Heli_Transport_01_F".into());
    let mut window = Window::open(&class);
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("parts");
    fs::create_dir_all(&folder).unwrap();
    for (view, view_name) in [(View::FrontCorner, "front"), (View::RearCorner, "rear")] {
        let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
        camera.look_from(view);
        window.panels().display.lit = false; // dark liveries are easier to see
        let zoom = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 3.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        window.frame(vec![Event::PointerMoved(pos2(560.0, 517.0)), zoom]);
        (0..30).for_each(|_| window.frame(vec![]));
        for state in [PartState::Closed, PartState::Open, PartState::Hidden] {
            window.panels().display.parts.fill(state);
            let start = Instant::now();
            window.frame(vec![]);
            println!("{state:?}: {:?}", start.elapsed());
            window.frame(vec![]);
            window.screen.save(&folder.join(format!("{class}_{view_name}_{state:?}.png")));
        }
    }
}

/// Paint goes to what is on the screen: under open and hidden doors, and not on what is hidden. Moving parts changes no
/// texture.
#[test]
#[ignore = "reads the installed game"]
fn paints_what_the_doors_cover() {
    let mut window = Window::open("B_Heli_Transport_01_F");
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("parts");
    fs::create_dir_all(&folder).unwrap();
    let mesh = &window.opened().vehicle.mesh;
    let parts = &window.opened().vehicle.rig.parts;
    println!("{:?}", parts.iter().map(|part| &part.name).collect::<Vec<_>>());
    let door = parts.iter().position(|part| part.name == "Right door").unwrap();
    // look straight at it
    let in_door = |mesh: &paint_ui::mesh::Mesh, t: usize| mesh.group_of(t).parts.iter().any(|used| used.part == door);
    let corners = (0..mesh.triangles.len()).filter(|&t| in_door(mesh, t)).flat_map(|t| mesh.corners(t));
    let (min, max) = corners.fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)));
    let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
    camera.look_from(View::Right);
    camera.frame(min, max);
    let middle = pos2(560.0, 521.0);
    let looks = |window: &Window| -> Vec<Vec<Pixel>> {
        let document = &window.opened().canvas.document;
        (0..document.slots().len()).map(|slot| document.flatten(slot)).collect()
    };
    let vanilla = looks(&window);
    // painted triangles of the door, and others
    let painted = |window: &Window, looks: &[Vec<Pixel>]| {
        let (mesh, mut counts) = (&window.opened().vehicle.mesh, [0; 2]);
        for (slot, layout) in window.opened().vehicle.slots.iter().enumerate() {
            for (triangle, [a, b, c]) in &layout.triangles {
                let at = ((a + b + c) / 3.0).fract_gl();
                let index = (at.y * layout.size[1] as f32) as usize * layout.size[0] as usize
                    + (at.x * layout.size[0] as f32) as usize;
                if looks[slot][index] != vanilla[slot][index] {
                    counts[usize::from(!in_door(mesh, *triangle))] += 1;
                }
            }
        }
        counts
    };
    window.panels().tool.brush.size = 0.8;
    for state in [PartState::Closed, PartState::Open, PartState::Hidden] {
        window.panels().display.parts[door] = state;
        window.frame(vec![]);
        assert!(looks(&window) == vanilla, "the textures stay as they are");
        window.click(middle);
        window.frame(vec![Event::PointerMoved(middle)]);
        let hover = window.opened().hover.clone();
        let hit_door = hover.is_some_and(|hover| in_door(&window.opened().vehicle.mesh, hover.triangles[0]));
        window.screen.save(&folder.join(format!("painted_{state:?}.png")));
        let [on_door, elsewhere] = painted(&window, &looks(&window));
        println!(
            "{state:?}: {on_door} triangles of the door and {elsewhere} others; the pointer is on the door: {hit_door}"
        );
        match state {
            PartState::Closed => assert!(on_door > 0 && hit_door),
            _ => assert!(on_door == 0 && !hit_door),
        }
        if window.opened().canvas.document.can_undo() {
            window.key(Key::Z, Modifiers::COMMAND);
        }
    }
    // the rest of the hull, close to where the door was
    let frame = middle + vec2(-300.0, 0.0);
    window.click(frame);
    let [on_door, elsewhere] = painted(&window, &looks(&window));
    assert!(on_door == 0 && elsewhere > 0, "{on_door} {elsewhere}");

    // the menu, and that the click which closes it paints nothing
    let version = window.opened().canvas.document.version();
    window.click_label("Parts");
    assert!(egui::Popup::is_any_open(&window.ctx));
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("menu.png"));
    window.click(pos2(453.0, 750.0));
    assert_eq!(window.opened().canvas.document.version(), version);
}

/// Mirrored, textured and cloned strokes on the van. Pictures go to `%TEMP%\ArmaLiveryScratch\brushes`.
#[test]
#[ignore = "reads the installed game"]
fn mirrors_and_clones_on_a_real_vehicle() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("brushes");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, wheel) = (pos2(494.0, 568.0), pos2(661.0, 690.0));
    let look = |window: &Window, slot| window.opened().canvas.document.flatten(slot);
    // where the pointer is on the model
    let place = |window: &mut Window, pos| {
        window.frame(vec![Event::PointerMoved(pos)]);
        window.frame(vec![Event::PointerMoved(pos)]);
        let hover = window.opened().hover.clone().unwrap();
        let (mesh, triangle) = (&window.opened().vehicle.mesh, hover.triangles[0]);
        let ([a, b, c], [u, v, w]) = (mesh.corners(triangle), mesh.corner_uvs(triangle));
        let uv = hover.uv - (hover.uv - (u + v + w) / 3.0).round(); // the texture repeats
        let turn = (v - u).perp_dot(w - u);
        let (along_b, along_c) = ((uv - u).perp_dot(w - u) / turn, (v - u).perp_dot(uv - u) / turn);
        (a + (b - a) * along_b + (c - a) * along_c, mesh.normal(triangle))
    };
    let colour = |window: &Window, at: Vec3, normal: Vec3| {
        let (opened, display) =
            (window.opened(), Display { parts: window.opened().vehicle.rig.start(), ..Default::default() });
        let found = opened.vehicle.nearest(at, normal, 0.05, 0, &display, |_| true);
        let found = found.unwrap_or_else(|| panic!("nothing at {at} that faces {normal}"));
        let uvs = opened.vehicle.mesh.corner_uvs(found.triangle);
        let uv = (uvs[0] * found.weights[0] + uvs[1] * found.weights[1] + uvs[2] * found.weights[2]).fract_gl();
        let slot = opened.vehicle.mesh.group_of(found.triangle).slot.unwrap();
        let texel = [uv.x, uv.y].map(|share| (share * opened.vehicle.slots[slot].size[0] as f32) as u32);
        (slot, opened.canvas.document.colour_at(slot, texel))
    };
    let red = [200, 30, 30, 255];
    let mirror = |v: Vec3| Vec3::new(-v.x, v.y, v.z);

    let (at, normal) = place(&mut window, door);
    window.panels().tool.mirror = true;
    window.drag(door, door + vec2(30.0, 0.0));
    assert_eq!([colour(&window, at, normal).1, colour(&window, mirror(at), mirror(normal)).1], [red; 2]);
    window.frame(vec![]);
    window.screen.save(&folder.join("mirrored.png"));
    window.key(Key::Z, Modifiers::COMMAND);
    assert!([colour(&window, at, normal).1, colour(&window, mirror(at), mirror(normal)).1].iter().all(|c| *c != red));

    // in the UV view
    let places = (0..400).map(|i| pos2(1140.0 + (i % 20) as f32 * 20.0, 172.0 + (i / 20) as f32 * 20.0));
    let on_side = places.into_iter().find_map(|pos| {
        window.frame(vec![Event::PointerMoved(pos)]);
        window.opened().hover.as_ref()?;
        let (at, normal) = place(&mut window, pos);
        (at.x.abs() > 0.8 && normal.x.abs() > 0.95 && (1.0..1.8).contains(&at.y)).then_some((pos, at, normal))
    });
    let (on_texture, at, normal) = on_side.unwrap();
    window.click(on_texture);
    let there = colour(&window, mirror(at), mirror(normal)).1;
    println!("UV view: {at} facing {normal}; there {there:?}");
    assert_eq!([colour(&window, at, normal).1, there], [red; 2]);
    window.key(Key::Z, Modifiers::COMMAND);
    window.panels().tool.mirror = false;

    // from the door to the wheel, which has another texture
    window.key(Key::S, Modifiers::NONE);
    window.click(wheel);
    assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("Alt+click")));
    let (from, to) = (place(&mut window, pos2(453.0, 588.0)), place(&mut window, wheel));
    let ((from_slot, source), (to_slot, before)) = (colour(&window, from.0, from.1), colour(&window, to.0, to.1));
    assert!(from_slot != to_slot && source != before);
    window.click_with(pos2(453.0, 588.0), Modifiers::ALT);
    assert_eq!(window.panels().error, None);
    window.click(wheel);
    let copied = colour(&window, to.0, to.1).1;
    println!("clone: {source:?} over {before:?} gives {copied:?}");
    assert!(copied.iter().zip(source).all(|(a, b)| a.abs_diff(b) <= 6));
    window.drag(wheel, wheel + vec2(-30.0, 10.0));
    window.frame(vec![]);
    window.screen.save(&folder.join("cloned.png"));
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);

    // how long the frames of large strokes take
    let brushes: Vec<BrushSettings> = [TipName::Round, TipName::BuiltIn(BuiltIn::Chalk)]
        .map(|tip| BrushSettings { tip, size: 0.5, ..BrushSettings::default() })
        .into();
    for (kind, mirror) in [(Kind::Brush, false), (Kind::Brush, true), (Kind::Clone, false)] {
        for brush in &brushes {
            let panels = window.panels();
            panels.brushes.take(&mut panels.tool, brush.clone()).unwrap();
            (panels.tool.kind, panels.tool.mirror) = (kind, mirror);
            let press = |pos, pressed| {
                let modifiers = Modifiers::NONE;
                Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
            };
            let old = look(&window, 0);
            window.frame(vec![Event::PointerMoved(door), press(door, true)]);
            let mut times = Vec::new();
            for step in 1..=20 {
                let start = Instant::now();
                window.frame(vec![Event::PointerMoved(door + vec2(-6.0 * step as f32, 0.0))]);
                times.push(start.elapsed());
            }
            window.frame(vec![press(door, false)]);
            assert!(look(&window, 0) != old);
            times.sort();
            println!("{kind:?} {:?} mirrored {mirror}: median {:?}, worst {:?}", brush.tip, times[10], times[19]);
            window.screen.save(&folder.join(format!(
                "{kind:?}_{}_{mirror}.png",
                if brush.tip == TipName::Round { "round" } else { "chalk" }
            )));
            window.key(Key::Z, Modifiers::COMMAND);
        }
    }

    // the brush's menu
    window.key(Key::B, Modifiers::NONE);
    window.click_menu(pos2(153.0, 69.0));
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("menu.png"));
}

/// Selects, confines, moves, copies and pastes on the van, in both views, by pointer and keyboard. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\transform`.
#[test]
#[ignore = "reads the installed game"]
fn selects_and_transforms_on_a_real_vehicle() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("transform");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let picture = |window: &mut Window, name: &str| {
        window.frame(vec![]);
        window.frame(vec![]);
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    // the slot and the texel under the pointer in the 3D view
    let texel = |window: &mut Window, pos| {
        window.frame(vec![Event::PointerMoved(pos)]);
        window.frame(vec![Event::PointerMoved(pos)]);
        let opened = window.opened();
        let hover = opened.hover.clone().unwrap_or_else(|| panic!("nothing at {pos}"));
        let slot = opened.vehicle.mesh.group_of(hover.triangles[0]).slot.unwrap();
        let [width, height] = opened.vehicle.slots[slot].size;
        let at = hover.uv.fract_gl() * glam::Vec2::new(width as f32, height as f32);
        (slot, [at.x as u32, at.y as u32])
    };
    let colour = |window: &mut Window, pos| {
        let (slot, texel) = texel(window, pos);
        window.opened().canvas.document.colour_at(slot, texel)
    };
    let selected = |window: &mut Window, pos| {
        let (slot, texel) = texel(window, pos);
        window.opened().canvas.document.selection().map_or(0, |selection| selection.amount(slot, texel))
    };
    let red = [200, 30, 30, 255];
    let door = pos2(481.0, 563.0);

    // a rectangle on the door, and a stroke right across it
    window.key(Key::M, Modifiers::NONE);
    let start = Instant::now();
    window.drag(door - vec2(40.0, 30.0), door + vec2(40.0, 30.0));
    println!("selected on the model in {:?}", start.elapsed());
    picture(&mut window, "1_rectangle");
    assert_eq!([0.0, 35.0, 45.0].map(|x| selected(&mut window, door + vec2(x, 0.0)) > 0), [true, true, false]);
    assert!(!window.opened().canvas.document.has_unsaved_changes());
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.brush.size = 0.15;
    window.drag(door - vec2(80.0, 10.0), door + vec2(80.0, 10.0));
    picture(&mut window, "2_confined");
    assert_eq!(colour(&mut window, door), red);
    assert!([-60.0, 60.0].iter().all(|x| colour(&mut window, door + vec2(*x, x / 8.0)) != red));
    let painted = flat(&window);

    // the patch goes to a panel with another texture
    window.key(Key::T, Modifiers::NONE);
    picture(&mut window, "3_box");
    assert!(window.opened().canvas.has_transformable_paint());
    let wheel = pos2(661.0, 690.0);
    let (from_slot, to_slot) = (texel(&mut window, door).0, texel(&mut window, wheel).0);
    assert_ne!(from_slot, to_slot);
    let start = Instant::now();
    window.drag(door, wheel);
    println!("moved in {:?} a frame", start.elapsed() / 13);
    picture(&mut window, "4_moved");
    assert_eq!(window.panels().error, None);
    assert_eq!(colour(&mut window, wheel), red);
    assert_ne!(colour(&mut window, door), red);
    assert!(window.opened().canvas.document.is_painted(to_slot));
    window.key(Key::Escape, Modifiers::NONE);
    assert!(flat(&window) == painted && window.opened().canvas.document.is_settled());

    // Ctrl+click puts it there too; turned by the numbers, and put down with another tool
    window.click_with(pos2(413.0, 517.0), Modifiers::COMMAND);
    window.change_transform(|placement| (placement.turn, placement.scale) = (0.6, 1.5));
    picture(&mut window, "5_turned");
    let turned = flat(&window);
    assert!(turned != painted && window.opened().canvas.is_transforming());
    window.key(Key::B, Modifiers::NONE);
    assert!(!window.opened().canvas.is_transforming() && window.opened().canvas.document.is_settled());
    assert!(flat(&window) == turned);
    picture(&mut window, "6_applied");
    assert!(selected(&mut window, pos2(413.0, 517.0)) > 0, "the selection went along");
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted);

    // undo in the middle of it takes it back
    window.key(Key::T, Modifiers::NONE);
    window.drag(door, door + vec2(0.0, -40.0));
    assert!(flat(&window) != painted);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted);

    // flat in the UV view, down by whole pixels
    let opened = window.opened();
    let [width, _] = opened.vehicle.slots[from_slot].size;
    window.panels().open.as_mut().unwrap().slot = from_slot;
    window.frame(vec![]);
    let boxed = |window: &Window| window.opened().canvas.placement();
    let on_texture =
        (0..60 * 60).map(|i| pos2(1140.0 + (i % 60) as f32 * 7.0, 142.0 + (i / 60) as f32 * 7.0)).find(|&pos| {
            window.frame(vec![Event::PointerMoved(pos)]);
            let Some(hover) = &window.opened().hover else { return false };
            let at = hover.uv.fract_gl() * width as f32;
            window.opened().canvas.document.colour_at(from_slot, [at.x as u32, at.y as u32]) == red
        });
    let on_texture = on_texture.expect("the patch is in the UV view");
    window.drag(on_texture, on_texture + vec2(0.0, 25.0));
    picture(&mut window, "7_flat");
    assert!(boxed(&window).is_some() && window.panels().tool.transform_on_texture);
    window.key(Key::Enter, Modifiers::NONE);
    // every texel is where it was, some rows further down; almost opaque ones may differ a little on another ground
    let (before, after) = (&painted[from_slot], &flat(&window)[from_slot]);
    let is_red = |pixel: &Pixel| pixel.iter().zip(red).all(|(a, b)| a.abs_diff(b) <= 3);
    let reds: Vec<_> = (0..before.len()).filter(|&texel| before[texel] == red).collect();
    let is_moved_by = |rows: &usize| reds.iter().all(|texel| is_red(&after[texel + rows * width as usize]));
    let rows = (100..400).find(is_moved_by);
    println!("{} texels moved flat by {rows:?} rows", reds.len());
    assert!(rows.is_some());
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted);

    // copied to a new layer, which is moved while the original stays
    window.frame(vec![Event::Copy]);
    window.frame(vec![Event::Paste("anything".into())]);
    assert_eq!(window.opened().canvas.document.layers().len(), 2);
    window.click_with(pos2(413.0, 517.0), Modifiers::COMMAND);
    window.key(Key::Enter, Modifiers::NONE);
    picture(&mut window, "8_pasted");
    assert_eq!([door, pos2(413.0, 517.0)].map(|pos| colour(&mut window, pos)), [red; 2]);
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted && window.opened().canvas.document.layers().len() == 1);

    // by island, by colour everywhere, inverted, cleared
    window.key(Key::M, Modifiers::NONE);
    window.change(|document| document.select(None)); // a click takes out what is selected
    window.panels().tool.select.shape = Shape::Island;
    window.click(door);
    picture(&mut window, "9_island");
    assert!(selected(&mut window, door + vec2(70.0, 0.0)) > 0);
    window.panels().tool.select.shape = Shape::Colour;
    window.panels().tool.select.everywhere = true;
    let start = Instant::now();
    window.click(door);
    println!("the same colour everywhere in {:?}", start.elapsed());
    picture(&mut window, "10_colour");
    assert_eq!([door, door + vec2(70.0, 0.0)].map(|pos| selected(&mut window, pos)), [255, 0]);
    window.key(Key::I, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!([door, door + vec2(70.0, 0.0)].map(|pos| selected(&mut window, pos)), [0, 255]);
    window.panels().tool.select.shape = Shape::Lasso;
    window.key(Key::D, Modifiers::COMMAND);
    assert!(window.opened().canvas.document.selection().is_none());

    // how long the frames of a large patch take: most of the side
    window.panels().tool.select.shape = Shape::Rectangle;
    let start = Instant::now();
    window.drag(pos2(271.0, 345.0), pos2(757.0, 771.0));
    println!("most of the van selected in {:?}", start.elapsed());
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.brush.size = 5.0;
    window.click(door);
    window.key(Key::T, Modifiers::NONE);
    let start = Instant::now();
    window.frame(vec![]);
    println!("its box in {:?}", start.elapsed());
    let press = |pos, pressed| {
        let modifiers = Modifiers::NONE;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    window.frame(vec![Event::PointerMoved(door)]);
    window.frame(vec![press(door, true)]);
    let mut times = Vec::new();
    for step in 1..=10 {
        let start = Instant::now();
        window.frame(vec![Event::PointerMoved(door + vec2(-4.0 * step as f32, 0.0))]);
        times.push(start.elapsed());
    }
    window.frame(vec![press(door, false)]);
    times.sort();
    println!("moving it: median {:?}, worst {:?}", times[5], times[9]);
    picture(&mut window, "11_large");
}

/// Goes to `%TEMP%\ArmaLiveryScratch\gif`, with some of its frames as PNG.
#[test]
#[ignore = "reads the installed game"]
fn makes_a_gif_of_a_full_turn() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("gif");
    fs::create_dir_all(&folder).unwrap();
    for class in ["B_GEN_Van_02_vehicle_F", "B_Heli_Transport_01_F", "U_B_CombatUniform_mcam"] {
        let mut window = Window::open(class);
        // what must not be in it
        window.panels().display.shared = true;
        window.panels().display.wireframe = true;
        window.panels().backpack.shown = true;
        window.key(Key::M, Modifiers::NONE);
        window.drag(pos2(413.0, 447.0), pos2(656.0, 649.0));
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.colour = [255, 210, 0];
        window.panels().tool.brush.size = 0.4;
        window.drag(pos2(494.0, 548.0), pos2(615.0, 548.0));
        let path = folder.join(format!("{class}.gif"));
        let ctx = window.ctx.clone();
        let start = Instant::now();
        window.panels().gif_to(&ctx, path.clone());
        window.frame(vec![]);
        window.frame(vec![]);
        window.screen.save(&folder.join("progress.png"));
        let mut longest = Duration::ZERO;
        while window.panels().busy.is_some() {
            let frame = Instant::now();
            window.frame(vec![]);
            longest = longest.max(frame.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(window.panels().error, None);
        assert!(matches!(&window.panels().dialog, Some(Dialog::MadeGif(made)) if *made == path));
        let size = fs::metadata(&path).unwrap().len() / 1024;
        window.panels().dialog = None;
        println!("{class}: {size} kB in {:?}, the window's longest frame {longest:?}", start.elapsed());

        let frames = frames_of(&path);
        assert_eq!(frames.len(), turntable::FRAMES);
        for number in [0, 20, 45] {
            assert_ne!(frames[number], frames[number + 1]);
            save_frame(&frames[number], &folder.join(format!("{class}_{number}.png")));
        }

        // with nothing behind it, and with a colour that is easy to tell
        let mut other = |background| {
            let gif = &mut window.panels().settings.now.gif;
            (gif.background, gif.colour) = (background, [0, 255, 0]);
            let path = folder.join(format!("{class}_{background:?}.gif"));
            window.panels().gif_to(&ctx, path.clone());
            window.wait();
            window.panels().dialog = None;
            frames_of(&path)
        };
        let (bare, green) = (other(GifBackground::None), other(GifBackground::Own));
        assert_eq!([bare.len(), green.len()], [turntable::FRAMES; 2]);
        for (number, (bare, green)) in bare.iter().zip(&green).enumerate() {
            let pixels = || bare.as_chunks::<4>().0.iter().zip(green.as_chunks::<4>().0);
            let (mut seen, mut is_different, mut rim) = (0, 0, 0);
            for (bare, green) in pixels() {
                assert!(bare[3] == 0 || bare[3] == 255);
                let is_green = green[..3] == [0, 255, 0];
                seen += usize::from(bare[3] == 255);
                // other than at half-covered edges, each frame has what it has over green and nothing of the one before
                is_different += usize::from((bare[3] == 0) != is_green);
                rim += usize::from(bare[3] == 255 && bare[1] > 200 && bare[0] < 120 && bare[2] < 120);
            }
            let all = pixels().count();
            assert!(seen > all / 50 && seen < all * 9 / 10, "{class} {number}: {seen} of {all} are seen");
            assert!(is_different < all / 40, "{class} {number}: {is_different} of {all} are different");
            assert_eq!(rim, 0, "{class} {number}");
        }
        for number in [0, 20, 45] {
            save_frame(&bare[number], &folder.join(format!("{class}_None_{number}.png")));
        }
    }
}

/// On a painted Ghost Hawk with a text, by the ticks of the panel; then on a vehicle that they were not made for. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\details`.
#[test]
#[ignore = "reads the installed game"]
fn details_are_drawn_over_the_paint_and_come_back() {
    const KINDS: [&str; 7] = [
        "Panel lines",
        "Rivet rows",
        "Plates and bolts",
        "Edge highlights",
        "Hardware accents",
        "Armour seams",
        "Mesh vents",
    ];
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("details");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_Heli_Transport_01_F");
    // a layer of the user's with one slot all in a colour
    let paint = |document: &mut Document, slot: usize, colour: Pixel| {
        let size = document.slots()[slot].size();
        let mut images = vec![Vec::new(); document.slots().len()];
        images[slot] = vec![colour; (size[0] * size[1]) as usize];
        let (mark, name) = ("paint".into(), "paint".into());
        document.put_made(vec![Made { mark, name, opacity: 1.0, blend: Blend::Normal, finish: None, images }], &[]);
        document.select_layer(document.marked("paint").unwrap());
        document.duplicate_layer(); // which has no mark
        document.delete_made(&["paint".into()]);
    };
    window.change(|document| paint(document, 0, [150, 20, 25, 255]));
    let names = |window: &Window| -> Vec<String> {
        window.opened().canvas.document.layers().iter().map(|layer| layer.name.clone()).collect()
    };
    let flat = |window: &Window| [0, 1].map(|slot| window.opened().canvas.document.flatten(slot));
    window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Right);
    (0..12).for_each(|_| window.frame(vec![]));
    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text.text = "RESCUE".into();
    window.click(pos2(600.0, 545.0));
    assert_eq!(window.panels().error, None);
    let (own, painted) = (names(&window), flat(&window));
    assert!(window.opened().canvas.document.layers().last().unwrap().object().is_some());
    window.click_label("Details");

    // one, off and on again, which needs no work the second time
    window.click_label("Panel lines");
    window.wait();
    assert_eq!(names(&window).len(), own.len() + 1);
    let with_lines = flat(&window);
    assert!(with_lines[0] != painted[0]);
    window.click_label("Panel lines");
    assert!(flat(&window) == painted);
    window.click_label("Panel lines");
    assert!(window.panels().busy.is_none() && flat(&window) == with_lines);

    let start = Instant::now();
    window.click_label("All on");
    window.wait();
    println!("all after {:?}; {:?}", start.elapsed(), window.panels().notice);
    let document = &window.opened().canvas.document;
    assert!(KINDS.iter().all(|kind| document.layers().iter().any(|layer| layer.name == *kind && layer.has_pixels())));
    let (below, text) = own.split_at(own.len() - 1);
    let all_names = names(&window);
    assert!(all_names.starts_with(below) && all_names.ends_with(text), "over the paint, under the text: {all_names:?}");
    let all = flat(&window);
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("ghost_hawk.png"));
    window.click_label("Relief in the game");
    let finishes = |window: &Window| {
        window.opened().canvas.document.layers().iter().filter(|layer| layer.finish.is_some()).count()
    };
    assert_eq!(finishes(&window), 2);
    assert!(flat(&window) == all);

    // how strong the first is, by its slider, and it stays so when they are made again for more paint
    let strength = |window: &Window| {
        let document = &window.opened().canvas.document;
        document.layers()[document.marked("detail: panel lines").unwrap()].opacity
    };
    assert_eq!(strength(&window), 0.78);
    let row = window.screen.texts.borrow().iter().find(|(text, _)| text == "Panel lines").unwrap().1.center().y;
    window.drag(pos2(1233.0, row), pos2(1190.0, row));
    let weaker = strength(&window);
    assert!((0.1..0.6).contains(&weaker), "{weaker}");
    assert!(flat(&window)[0] != all[0]);
    window.change(|document| paint(document, 1, [20, 60, 150, 255]));
    let lines_on_the_tail = |window: &Window| {
        let mut lines = window.opened().canvas.document.clone();
        for number in 0..lines.layers().len() {
            lines.change_layer(number, |layer| layer.visible = layer.name == "Panel lines");
        }
        lines.flatten(1) != lines.slots()[1].base()
    };
    assert!(!lines_on_the_tail(&window));
    window.click_label(&format!("{} Update", egui_phosphor::regular::ARROWS_CLOCKWISE));
    window.wait();
    assert!(lines_on_the_tail(&window) && strength(&window) == weaker);
    // one step takes that back
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(!lines_on_the_tail(&window));
    window.change(|document| {
        document.delete_layer();
        let layer = document.marked("detail: panel lines").unwrap();
        document.change_layer(layer, |layer| layer.opacity = 0.78);
    });
    assert!(flat(&window) == all);

    // what is saved, sent and exported is the same document
    let project = folder.join("details.armalivery");
    let ctx = window.ctx.clone();
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    window.reopen(&project);
    window.wait();
    assert!(flat(&window) == all && finishes(&window) == 2);
    window.click_label("Details");
    window.click_label("All off");
    assert!(flat(&window) == painted, "the paint was never changed");
    window.click_label("Delete");
    assert_eq!(names(&window), own);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(names(&window).len(), own.len() + KINDS.len());

    // others have them too, with a word of warning; what is missing is said
    for (class, can_have) in
        [("B_MRAP_01_F", true), ("B_GEN_Van_02_vehicle_F", true), ("U_B_CombatUniform_mcam", false)]
    {
        let mut window = Window::open(class);
        window.click_label("Details");
        (0..3).for_each(|_| window.frame(vec![]));
        assert_eq!(window.shows("All on"), can_have, "{class}");
        if can_have {
            assert!(window.screen.texts.borrow().iter().any(|(text, _)| text.contains("Not tuned")));
            window.click_label("All on");
            while window.panels().busy.is_some() {
                window.frame(vec![]);
                std::thread::sleep(Duration::from_millis(5));
            }
            let panels = window.panels();
            println!("{class}: {:?} {:?}", panels.error, panels.notice);
            (0..12).for_each(|_| window.frame(vec![]));
        }
        window.screen.save(&folder.join(format!("{class}.png")));
    }
}

/// Set by the sliders, by dragging the picture, and from the 3D view; the file is what the window showed. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\gif_camera`.
#[test]
#[ignore = "reads the installed game"]
fn the_camera_of_a_gif_can_be_set() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("gif_camera");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    let data = folder.join("data");
    let mut window = Window::open_in("B_GEN_Van_02_vehicle_F", data.clone());
    let picture = |window: &mut Window, name: &str| -> Vec<u8> {
        (0..12).for_each(|_| window.frame(vec![]));
        let path = folder.join(format!("{name}.png"));
        window.screen.save(&path);
        fs::read(path).unwrap()
    };
    let shot = |window: &mut Window| window.panels().settings.now.gif.shot;
    window.panels().choose_gif();
    let first = picture(&mut window, "1_first");
    assert_eq!(shot(&mut window), None, "it looks from where the 3D view does");
    let place = |window: &Window, label: &str| {
        let texts = window.screen.texts.borrow();
        texts.iter().rfind(|(text, _)| text == label).unwrap_or_else(|| panic!("there is no {label}")).1
    };
    let middle = place(&window, "Turning").left_top() + vec2(200.0, -150.0);
    window.drag(middle, middle + vec2(100.0, 40.0));
    let dragged = shot(&mut window).unwrap();
    assert!((dragged.tilt - 36.0).abs() < 4.0 && (dragged.start - 85.0).abs() < 6.0, "{dragged:?}");
    assert!(picture(&mut window, "2_dragged") != first);
    window.click_label("Reset");
    assert_eq!(shot(&mut window), None);
    assert!(picture(&mut window, "3_reset") == first || window.panels().settings.now.gif.shot.is_none());

    // nearer, and the same from the 3D view
    window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Right);
    window.click_label("Use the 3D view");
    let taken = shot(&mut window).unwrap();
    assert!((taken.start - 90.0).abs() < 0.01 && taken.tilt.abs() < 0.01 && taken.is_usable(), "{taken:?}");
    window.click_label("Turning");
    picture(&mut window, "4_turning");
    window.click_label("Turning");
    window.panels().settings.now.gif.shot = Some(Shot { start: 90.0, tilt: 0.0, zoom: 1.0 });
    picture(&mut window, "5_right");
    window.click_label("Cancel");
    let kept = Kept::<Settings>::load(data.join("settings.json"));
    assert_eq!(kept.now.gif.shot, Some(Shot { start: 90.0, tilt: 0.0, zoom: 1.0 }));

    let ctx = window.ctx.clone();
    let mut made = |name: &str, shot: Shot, is_reversed| {
        let gif = &mut window.panels().settings.now.gif;
        (gif.background, gif.shot, gif.is_reversed) = (GifBackground::None, Some(shot), is_reversed);
        let path = folder.join(format!("{name}.gif"));
        window.panels().gif_to(&ctx, path.clone());
        window.wait();
        window.panels().dialog = None;
        let frames = frames_of(&path);
        save_frame(&frames[0], &folder.join(format!("{name}.png")));
        frames
    };
    // how much of the picture it covers, across and down
    let covered = |frame: &[u8]| {
        let width = turntable::SIZE[0] as usize;
        let seen = |n: &usize| frame[n * 4 + 3] > 0;
        let places = || (0..frame.len() / 4).filter(seen).map(|n| [n % width, n / width]);
        [0, 1].map(|axis| {
            let along = || places().map(|place| place[axis]);
            along().max().unwrap() - along().min().unwrap()
        })
    };
    let side = Shot { start: 90.0, tilt: 0.0, zoom: 1.0 };
    let from_side = made("side", side, false);
    let front = made("front", Shot { start: 0.0, ..side }, false);
    let small = made("small", Shot { zoom: 0.5, ..side }, false);
    let above = made("above", Shot { tilt: 90.0, ..side }, false);
    let other_way = made("other_way", side, true);
    let [long, high] = covered(&from_side[0]);
    assert!(long > 2 * high && covered(&front[0])[0] * 2 < long, "{long} {high}");
    assert!((covered(&small[0])[0] as f32 / long as f32 - 0.5).abs() < 0.06);
    assert!(covered(&above[0]) != [long, high]);
    let same = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 24).count() < a.len() / 100;
    assert!(same(&other_way[0], &from_side[0]) && !same(&other_way[10], &from_side[10]));
    assert!(same(&other_way[10], &from_side[turntable::FRAMES - 10]), "it goes through the same pictures backwards");
}

/// As a program that plays it shows them.
fn frames_of(path: &Path) -> Vec<Vec<u8>> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(fs::File::open(path).unwrap()).unwrap();
    let [width, height] = turntable::SIZE.map(|side| side as usize);
    assert_eq!([decoder.width(), decoder.height()].map(usize::from), [width, height]);
    let mut shown = vec![0; width * height * 4];
    let mut frames = Vec::new();
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        assert_eq!(frame.delay, turntable::DELAY);
        let [left, top, wide] = [frame.left, frame.top, frame.width].map(usize::from);
        let places = || (0..frame.buffer.len() / 4).map(|n| ((top + n / wide) * width + left + n % wide) * 4);
        for (place, pixel) in places().zip(frame.buffer.as_chunks::<4>().0) {
            if pixel[3] > 0 {
                shown[place..place + 4].copy_from_slice(pixel);
            }
        }
        frames.push(shown.clone());
        match frame.dispose {
            gif::DisposalMethod::Background => places().for_each(|place| shown[place..place + 4].fill(0)),
            gif::DisposalMethod::Previous => panic!("no frame asks for that"),
            _ => {}
        }
    }
    assert_eq!(decoder.repeat(), gif::Repeat::Infinite);
    frames
}

fn save_frame(frame: &[u8], path: &Path) {
    let mut png = png::Encoder::new(fs::File::create(path).unwrap(), turntable::SIZE[0], turntable::SIZE[1]);
    png.set_color(png::ColorType::Rgba);
    png.write_header().unwrap().write_image_data(frame).unwrap();
}

/// A patch goes from one side of a helicopter to the front of the other one (both show the same part of the texture, so the
/// box is on whichever side one looks at), and from a soldier's chest to the leg. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\transform`.
#[test]
#[ignore = "reads the installed game"]
fn a_patch_goes_to_the_other_side() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("transform");
    fs::create_dir_all(&folder).unwrap();
    for (class, from, to, view) in [
        ("B_Heli_Transport_01_F", pos2(481.0, 563.0), pos2(567.0, 553.0), View::Left),
        ("U_B_CombatUniform_mcam", pos2(547.0, 376.0), pos2(505.0, 528.0), View::Front),
    ] {
        let mut window = Window::open(class);
        let camera = |window: &mut Window, view| {
            window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
            window.frame(vec![]);
        };
        let picture = |window: &mut Window, name: &str| {
            window.frame(vec![]);
            window.frame(vec![]);
            window.screen.save(&folder.join(format!("{class}_{name}.png")));
        };
        camera(&mut window, if view == View::Left { View::Right } else { view });
        window.key(Key::M, Modifiers::NONE);
        window.drag(from - vec2(30.0, 20.0), from + vec2(30.0, 20.0));
        // a yellow ground with a red corner at the top left, so that one sees how it lies
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.colour = [230, 200, 0];
        window.panels().tool.brush.size = 1.5;
        window.click(from);
        window.panels().tool.colour = [200, 0, 0];
        window.panels().tool.brush.size = 0.1;
        window.drag(from - vec2(30.0, 20.0), from - vec2(5.0, 20.0));
        window.key(Key::T, Modifiers::NONE);
        picture(&mut window, "before");
        let version = window.opened().canvas.document.version();
        camera(&mut window, view);
        window.click_with(to, Modifiers::COMMAND);
        window.key(Key::Enter, Modifiers::NONE);
        picture(&mut window, "after");
        assert_eq!(window.panels().error, None);
        assert_ne!(window.opened().canvas.document.version(), version);

        // saving puts down what is still being moved
        window.click_with(from, Modifiers::COMMAND);
        assert!(window.opened().canvas.is_transforming());
        let project = folder.join(format!("{class}.armalivery"));
        let ctx = window.ctx.clone();
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        let saved = flat(&window);
        assert!(!window.opened().canvas.document.has_unsaved_changes());
        window.reopen(&project);
        window.wait();
        assert!(flat(&window) == saved);
    }
}

/// Texts and pictures on a van and a helicopter, in both views, by pointer and keyboard, with effects, saved and opened.
/// Pictures go to `%TEMP%\ArmaLiveryScratch\placing`.
#[test]
#[ignore = "reads the installed game"]
fn puts_texts_and_pictures_on_real_vehicles() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("placing");
    fs::create_dir_all(&folder).unwrap();
    let picture = |window: &mut Window, name: &str| {
        (0..3).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let look_from = |window: &mut Window, view| {
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
    };
    // a round crest: red, with a white bar on the left, see-through around it
    let crest = {
        let pixel = |i: i32| {
            let (x, y) = (i % 200 - 100, i / 200 - 100);
            match x * x + y * y {
                10_000.. => [0; 4],
                _ if x < -40 => [255; 4],
                _ => [200, 0, 0, 255],
            }
        };
        let pixels: Vec<_> = (0..200 * 200).flat_map(pixel).collect();
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 200, 200);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        Picture { name: "crest.png".into(), file: Arc::new(file) }
    };

    for (class, on, to) in [
        ("B_GEN_Van_02_vehicle_F", pos2(494.0, 568.0), pos2(635.0, 609.0)),
        ("C_Heli_Light_01_civil_F", pos2(514.0, 517.0), pos2(575.0, 507.0)),
        ("B_Heli_Transport_01_F", pos2(494.0, 563.0), pos2(580.0, 553.0)),
    ] {
        let mut window = Window::open(class);
        look_from(&mut window, View::Right);
        let vanilla = flat(&window);
        window.key(Key::X, Modifiers::NONE);
        window.panels().tool.placing.text.text = "G-ARMA".into();
        picture(&mut window, &format!("{class}_0_tool"));
        let start = Instant::now();
        window.click(on);
        println!("{class}: placed in {:?}, the fonts included", start.elapsed());
        assert_eq!(window.panels().error, None);
        let (layers, active) = {
            let document = &window.opened().canvas.document;
            (document.layers().len(), document.layers()[document.active()].clone())
        };
        assert_eq!((layers, active.name.as_str()), (2, "G-ARMA"));
        picture(&mut window, &format!("{class}_1_text"));
        let placed = flat(&window);
        assert!(placed != vanilla && window.opened().canvas.document.is_settled());
        let facing = facings(&window, &vanilla, &placed);
        println!("  texels facing right, left, neither: {facing:?}");
        assert!(facing[0] > 1000);
        let has_sides_of_its_own = class.contains("Van");
        assert!(!has_sides_of_its_own || facing[1] == 0, "nothing of it is on the far side");

        // dragged by the box; another text, as if typed
        let mut times = Vec::new();
        window.frame(vec![Event::PointerMoved(on)]);
        let press = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        window.frame(vec![press(on, true)]);
        for step in 1..=10 {
            let start = Instant::now();
            window.frame(vec![Event::PointerMoved(on.lerp(to, step as f32 / 10.0))]);
            times.push(start.elapsed());
        }
        window.frame(vec![press(to, false)]);
        times.sort();
        println!("  dragging it: median {:?}, worst {:?}", times[5], times[9]);
        picture(&mut window, &format!("{class}_2_moved"));
        assert!(flat(&window) != placed);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == placed, "the drag is one step");
        window.change_object(|object| {
            let Content::Text(text) = &mut object.content else { panic!("not a text") };
            (text.text, text.colour) = ("POLICE\n112".into(), [250, 220, 0]);
            (object.lie.both_sides, object.lie.turn) = (true, 0.1);
        });
        let document = &window.opened().canvas.document;
        assert_eq!(document.layers()[1].name, "POLICE");
        let panels = window.panels();
        let is_shared = panels.open.as_ref().unwrap().canvas.is_object_shared(&panels.tool);
        let facing = facings(&window, &vanilla, &flat(&window));
        println!("  on both sides: {facing:?}, shared: {is_shared}");
        assert!(facing[1] > 1000 && is_shared != has_sides_of_its_own);
        picture(&mut window, &format!("{class}_3_right"));
        look_from(&mut window, View::Left);
        picture(&mut window, &format!("{class}_4_left"));

        // a picture on a layer of its own, with every effect
        window.panels().tool.placing.picture = Some(crest.clone());
        window.key(Key::P, Modifiers::NONE);
        window.click(on);
        assert_eq!(window.panels().error, None);
        let start = Instant::now();
        window.change(|document| {
            document.change_layer(2, |layer| {
                layer.effects.outline = Some(OutlineEffect::default());
                layer.effects.shadow = Some(ShadowEffect { distance: 0.04, ..Default::default() });
                layer.effects.hue = 160.0;
            });
        });
        println!("  outline and shadow in {:?}", start.elapsed());
        window.panels().effects_open = true;
        picture(&mut window, &format!("{class}_5_effects"));
        window.panels().effects_open = false;
        let middle = window.opened().canvas.document.layers()[2].object().unwrap().lie.centre;
        let far = window.opened().model_view.camera;
        window.panels().open.as_mut().unwrap().model_view.camera.frame(middle - 0.25, middle + 0.25);
        window.key(Key::B, Modifiers::NONE);
        picture(&mut window, &format!("{class}_5_close"));
        window.panels().open.as_mut().unwrap().model_view.camera = far;
        window.key(Key::P, Modifiers::NONE);

        // flat on the texture in the UV view
        window.panels().tool.hand = Hand::Another;
        window.frame(vec![]);
        window.click(pos2(1236.0, 296.0));
        assert_eq!(window.panels().error, None);
        let slot = window.opened().slot;
        let object = window.opened().canvas.document.layers()[3].object().unwrap().clone();
        assert_eq!((object.lie.slot, &object.view), (Some(slot), &serde_json::Value::Null));
        picture(&mut window, &format!("{class}_6_flat"));

        // what is exported is what one sees
        let shown = flat(&window);
        let ctx = window.ctx.clone();
        let exports = folder.join(class);
        if exports.exists() {
            fs::remove_dir_all(&exports).unwrap(); // the export would ask about files that are there
        }
        fs::create_dir(&exports).unwrap();
        window.panels().export_to(&ctx, &exports);
        window.wait();
        let pngs = fs::read_dir(&exports).unwrap().map(|entry| entry.unwrap().path());
        let pngs: Vec<_> = pngs.filter(|path| path.extension().is_some_and(|extension| extension == "png")).collect();
        assert!(!pngs.is_empty());
        for path in pngs {
            let file = std::io::BufReader::new(fs::File::open(&path).unwrap());
            let mut reader = png::Decoder::new(file).read_info().unwrap();
            let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut pixels).unwrap();
            assert!(shown.iter().any(|slot| slot.as_flattened() == pixels), "{}", path.display());
        }
        window.panels().dialog = None;

        // it can all be changed after it was saved and opened
        let project = folder.join(format!("{class}.armalivery"));
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        window.reopen(&project);
        window.wait();
        assert!(flat(&window) == shown);
        window.change(|document| document.select_layer(1));
        window.key(Key::T, Modifiers::NONE);
        window.change_object(|object| object.lie.size *= 1.2);
        assert!(flat(&window) != shown);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == shown);

        // it is no paint, until it is made paint
        window.key(Key::B, Modifiers::NONE);
        window.click(on);
        assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("turn it into paint")));
        window.panels().error = None;
        window.key(Key::M, Modifiers::NONE);
        window.drag(on - vec2(30.0, 30.0), on + vec2(30.0, 30.0));
        window.key(Key::Delete, Modifiers::NONE);
        assert!(window.panels().error.take().is_some_and(|error| error.contains("turn it into paint")));
        window.change(|document| document.select(None));
        window.key(Key::B, Modifiers::NONE);
        window.change(Document::turn_into_paint);
        assert!(flat(&window) == shown);
        look_from(&mut window, View::Left);
        window.click(to);
        assert_eq!(window.panels().error, None);
        assert!(flat(&window) != shown);

        // with another part hidden it is only changed after one says how
        window.key(Key::Z, Modifiers::COMMAND);
        window.change(|document| document.select_layer(2));
        window.key(Key::P, Modifiers::NONE);
        window.panels().display.hidden_parts = true;
        window.frame(vec![]);
        let panels = window.panels();
        assert!(panels.open.as_ref().unwrap().canvas.shown_otherwise(&panels.tool, &panels.display).is_some());
        picture(&mut window, &format!("{class}_7_other_view"));
    }
}

/// With a part of a large picture selected the transform tool has only that part in hand, at once and in both views. The rest
/// stays, and no pixel is lost. Pictures go to `%TEMP%\ArmaLiveryScratch\part`.
#[test]
#[ignore = "reads the installed game"]
fn the_selected_part_of_a_picture_is_moved() {
    const SIDE: u32 = 500;
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("part");
    fs::create_dir_all(&folder).unwrap();
    // each pixel says where it was at first
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, SIDE, SIDE);
    encoder.set_color(png::ColorType::Rgba);
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let (x, y) = (i % SIDE, i / SIDE);
        [(x % 256) as u8, (y % 256) as u8, (x / 256 * 16 + y / 256 * 160) as u8, 255]
    });
    encoder.write_header().unwrap().write_image_data(&pixels.collect::<Vec<_>>()).unwrap();
    let marked = Picture { name: "marked.png".into(), file: Arc::new(file) };
    let first_place = |pixel: Pixel| {
        let high = i32::from(pixel[2]);
        [i32::from(pixel[0]) + high % 160 / 16 * 256, i32::from(pixel[1]) + high / 160 * 256]
    };

    let object = |window: &Window| {
        let document = &window.opened().canvas.document;
        document.layers()[document.active()].object().unwrap().clone()
    };
    let content = |window: &Window| {
        let Content::Picture(picture) = &object(window).content else { panic!("no picture") };
        paint_ui::lettering::decode_png(&picture.file).unwrap()
    };
    // how far the pixels are from where they were at first, and how many are so far away
    let shifts = |window: &Window| {
        let (pixels, [width, _]) = content(window);
        let mut shifts = BTreeMap::<[i32; 2], usize>::new();
        for (i, &pixel) in pixels.iter().enumerate().filter(|(_, pixel)| pixel[3] > 0) {
            let ([x, y], width) = (first_place(pixel), width as i32);
            *shifts.entry([i as i32 % width - x, i as i32 / width - y]).or_default() += 1;
        }
        // on the edge of what is selected two of them are mixed
        shifts.retain(|_, count| *count > 500);
        shifts
    };
    let shot = |window: &mut Window, name: String| {
        (0..3).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let all = (SIDE * SIDE) as usize;

    for (class, on, view, size, turn, flips, both_sides) in [
        ("B_Heli_Transport_01_F", pos2(494.0, 540.0), View::Left, 2.5, 0.0, [false; 2], false),
        ("B_GEN_Van_02_vehicle_F", pos2(494.0, 568.0), View::Right, 0.8, 0.3, [true, false], true),
    ] {
        let mut window = Window::open(class);
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
        (window.panels().tool.placing.picture, window.panels().tool.placing.picture_size) =
            (Some(marked.clone()), size);
        window.key(Key::P, Modifiers::NONE);
        window.click(on);
        window.change_object(|object| {
            (object.lie.turn, object.lie.flips, object.lie.both_sides) = (turn, flips, both_sides);
        });
        let (placed, as_placed) = (object(&window), flat(&window));
        let lie = placed.lie;
        window
            .panels()
            .open
            .as_mut()
            .unwrap()
            .model_view
            .camera
            .frame(lie.centre - size / 2.0, lie.centre + size / 2.0);
        window.frame(vec![]);

        // select and then transform, with nothing done to the picture before
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Rectangle;
        window.drag(pos2(500.0, 440.0), pos2(560.0, 500.0));
        shot(&mut window, format!("{class}_0_selected"));
        window.key(Key::T, Modifiers::NONE);
        shot(&mut window, format!("{class}_1_box"));
        assert!(window.opened().canvas.has_part() && !window.opened().canvas.is_transforming());
        let start = Instant::now();
        window.drag(pos2(530.0, 470.0), pos2(580.0, 520.0));
        println!("{class}: 13 frames of moving in {:?}", start.elapsed());
        assert_eq!(window.panels().error, None);
        assert!(window.opened().canvas.is_transforming());
        shot(&mut window, format!("{class}_2_moved"));
        window.key(Key::Enter, Modifiers::NONE);
        assert!(!window.opened().canvas.is_transforming() && window.opened().canvas.document.is_settled());
        let moved = shifts(&window);
        println!("{class}: {moved:?}");
        assert!(moved.len() == 2 && object(&window).lie == lie);
        let (&way, &count) = moved.iter().find(|(way, _)| **way != [0, 0]).unwrap();
        assert!((1000..all / 4).contains(&count) && moved[&[0, 0]] >= all - 2 * count - 500, "{way:?}");
        let after = flat(&window);
        assert!(after != as_placed);

        // the selection went along: what is deleted now is what was moved
        window.key(Key::Delete, Modifiers::NONE);
        assert_eq!(shifts(&window), BTreeMap::from([([0, 0], moved[&[0, 0]])]));
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == after);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(object(&window) == placed && flat(&window) == as_placed, "one step");

        // out over the edge the picture grows, and what was there stays where it was
        window.drag(pos2(530.0, 470.0), pos2(330.0, 470.0));
        window.key(Key::Enter, Modifiers::NONE);
        shot(&mut window, format!("{class}_3_outside"));
        let (out, (_, grown)) = (shifts(&window), content(&window));
        println!("{class}: {out:?} {grown:?}");
        assert!(
            grown[0] > SIDE && out.len() == 2 && out.values().sum::<usize>() >= all - count - 500,
            "nothing is lost"
        );
        let stays = out.iter().max_by_key(|(_, count)| **count).map(|(way, _)| *way).unwrap();
        let place =
            |lie: &Lie, size, [x, y]: [i32; 2]| Beam::new(lie, size).place_of(glam::Vec2::new(x as f32, y as f32));
        let (was, is) =
            (place(&lie, [SIDE; 2], [7, 9]), place(&object(&window).lie, grown, [7 + stays[0], 9 + stays[1]]));
        assert!(was.distance(is) < 1e-4, "{was} {is}");

        // it is saved like that, and the selected part can be turned, scaled and flipped by the numbers
        let project = std::env::temp_dir().join("ArmaLiveryScratch").join("part").join(format!("{class}.armalivery"));
        let ctx = window.ctx.clone();
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        let saved = flat(&window);
        window.change_transform(|part| (part.turn, part.scale, part.flips) = (0.5, 1.5, [true, false]));
        assert!(flat(&window) != saved);
        shot(&mut window, format!("{class}_4_turned"));
        window.key(Key::Escape, Modifiers::NONE);
        assert!(flat(&window) == saved && window.opened().canvas.document.is_settled());
        window.reopen(&project);
        window.wait();
        assert!(flat(&window) == saved && content(&window).1 == grown);

        // with nothing selected it is the whole picture again
        window.change(|document| document.select(None));
        window.key(Key::T, Modifiers::NONE);
        window.frame(vec![]);
        let before = object(&window);
        window.change_object(|object| object.lie.turn += 0.1);
        assert!(object(&window).content == before.content && !window.opened().canvas.has_part());
    }

    // flat on a texture, in the UV view
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let on = pos2(1310.0, 329.0);
    window.panels().tool.placing.picture = Some(marked);
    window.panels().tool.placing.picture_size = 0.8;
    window.key(Key::P, Modifiers::NONE);
    window.click(on);
    let lie = object(&window).lie;
    assert!(lie.slot.is_some());
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Rectangle;
    window.drag(on - vec2(12.0, 12.0), on + vec2(12.0, 12.0));
    window.key(Key::T, Modifiers::NONE);
    window.frame(vec![]);
    assert!(window.opened().canvas.has_part());
    window.drag(on, on + vec2(30.0, 10.0));
    window.key(Key::Enter, Modifiers::NONE);
    shot(&mut window, "uv".into());
    let moved = shifts(&window);
    println!("UV: {moved:?}");
    assert!(moved.len() == 2 && window.panels().error.is_none());
}

/// The underside of the Ghost Hawk's engine housing is a ledge over the doors. A picture and paint that lie across it cover
/// it too, but not the belly, which has nothing behind it. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\ledge`.
#[test]
#[ignore = "reads the installed game"]
fn what_lies_across_a_ledge_covers_it() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("ledge");
    fs::create_dir_all(&folder).unwrap();
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header().unwrap().write_image_data(&[255, 0, 0, 255].repeat(64 * 64)).unwrap();
    let red = Picture { name: "red.png".into(), file: Arc::new(file) };
    // the shares that are red of the ledge and of the belly, of what lies in a square
    let shares = |window: &Window, centre: Vec3, facing: Vec3, size: f32| {
        let (textures, model) = (flat(window), &window.opened().vehicle);
        let (mesh, axes) = (
            &model.mesh,
            Lie { slot: None, centre, facing, turn: 0.0, size, stretch: 1.0, flips: [false; 2], both_sides: false }
                .axes(),
        );
        let mut sums = [[0.0_f32; 2]; 2];
        for triangle in 0..mesh.triangles.len() {
            let Some(slot) = mesh.group_of(triangle).slot.filter(|&slot| slot == 0) else { continue };
            let (normal, corners, uvs) = (mesh.normal(triangle), mesh.corners(triangle), mesh.corner_uvs(triangle));
            for [v, w] in
                (0..400).map(|i| [i % 20, i / 20].map(|i| (i as f32 + 0.5) / 20.0)).filter(|[v, w]| v + w < 1.0)
            {
                let place = corners[0] + (corners[1] - corners[0]) * v + (corners[2] - corners[0]) * w;
                let within = axes.transpose() * (place - centre);
                if within.truncate().abs().max_element() > size / 2.0 - 0.03 {
                    continue;
                }
                let part = match place.y {
                    2.05..2.3 if normal.y < -0.9 && within.z.abs() < size / 4.0 => 0,
                    ..0.8 if normal.y < -0.9 => 1,
                    _ => continue,
                };
                let uv = (uvs[0] + (uvs[1] - uvs[0]) * v + (uvs[2] - uvs[0]) * w).fract_gl();
                let [width, height] = model.slots[slot].size;
                let at = (uv.y * height as f32) as usize * width as usize + (uv.x * width as f32) as usize;
                let area = (corners[1] - corners[0]).cross(corners[2] - corners[0]).length();
                sums[part][0] += area;
                sums[part][1] += if textures[slot][at] == [255, 0, 0, 255] { area } else { 0.0 };
            }
        }
        sums.map(|[all, red]| red / all.max(1e-9))
    };
    for (view, x) in [(View::Left, 494.0), (View::Left, 560.0), (View::Right, 494.0), (View::Right, 560.0)] {
        let mut window = Window::open("B_Heli_Transport_01_F");
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
        (window.panels().tool.placing.picture, window.panels().tool.placing.picture_size) = (Some(red.clone()), 2.5);
        window.key(Key::P, Modifiers::NONE);
        window.click(pos2(x, 540.0));
        let lie = {
            let document = &window.opened().canvas.document;
            document.layers()[document.active()].object().unwrap().lie
        };
        let [ledge, belly] = shares(&window, lie.centre, lie.facing, 2.5);
        println!("{view:?} {x}: ledge {ledge:.3}, belly {belly:.3}");
        window.screen.save(&folder.join(format!("{view:?}_{x}.png")));
        assert!(ledge > 0.85 && belly < 0.05);

        // the same as paint, from the lower hull
        window.key(Key::Z, Modifiers::COMMAND);
        window.panels().tool.placing.picture_size = 1.0;
        window.click(pos2(x, 568.0));
        window.change(Document::turn_into_paint);
        window.key(Key::T, Modifiers::NONE);
        window.frame(vec![]);
        window.drag(pos2(x, 568.0), pos2(x, 532.0));
        let (centre, facing) = window.opened().canvas.placement().unwrap().middle();
        window.key(Key::Enter, Modifiers::NONE);
        let [ledge, belly] = shares(&window, centre, facing, 1.0);
        println!("  paint: ledge {ledge:.3}");
        window.screen.save(&folder.join(format!("{view:?}_{x}_paint.png")));
        assert_eq!(window.panels().error, None);
        assert!(belly < 0.05);
    }
}

/// Parts of a placed picture are selected and deleted, and it is painted on, in both views, turned and on curved surfaces. It
/// stays a picture that can be moved and scaled, also after it was saved and opened. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\editing`.
#[test]
#[ignore = "reads the installed game"]
fn a_placed_picture_is_edited() {
    const SIDES: [u32; 2] = [400, 240];
    const WHITE: Pixel = [255; 4];
    const BLUE: Pixel = [20, 40, 160, 255];
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("editing");
    fs::create_dir_all(&folder).unwrap();
    let picture = |window: &mut Window, name: &str| {
        (0..3).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    // on white: a blue frame round a white field with a red bar in it
    let pixel = |i: u32| -> Pixel {
        let (x, y) = (i % SIDES[0], i / SIDES[0]);
        match (x.min(SIDES[0] - 1 - x)).min(y.min(SIDES[1] - 1 - y)) {
            40..60 => BLUE,
            90.. => [200, 0, 0, 255],
            _ => WHITE,
        }
    };
    let logo = |scale: u32| {
        let mut file = Vec::new();
        let sides = SIDES.map(|side| side * scale);
        let mut encoder = png::Encoder::new(&mut file, sides[0], sides[1]);
        encoder.set_color(png::ColorType::Rgba);
        let pixels =
            (0..sides[0] * sides[1]).flat_map(|i| pixel(i / sides[0] / scale * SIDES[0] + i % sides[0] / scale));
        encoder.write_header().unwrap().write_image_data(&pixels.collect::<Vec<_>>()).unwrap();
        Picture { name: "logo.png".into(), file: Arc::new(file) }
    };
    let object = |window: &Window| {
        let document = &window.opened().canvas.document;
        document.layers()[document.active()].object().unwrap().clone()
    };
    let at = |window: &Window, [x, y]: [u32; 2]| {
        let Content::Picture(picture) = &object(window).content else { panic!("no picture") };
        let (pixels, size) = paint_ui::lettering::decode_png(&picture.file).unwrap();
        pixels[(y * size[1] / SIDES[1] * size[0] + x * size[0] / SIDES[0]) as usize]
    };
    // where the 3D view shows a pixel of the picture
    let seen = |window: &mut Window, around: Pos2, wanted: [u32; 2]| {
        let lie = object(window).lie;
        let mut best = (f32::INFINITY, around);
        for step in [50, 10, 3] {
            let middle = best.1;
            for (x, y) in (-5..=5).flat_map(|y| (-5..=5).map(move |x| (x * step, y * step))) {
                let pos = middle + vec2(x as f32, y as f32);
                (0..2).for_each(|_| window.frame(vec![Event::PointerMoved(pos)]));
                let Some(hover) = window.opened().hover.clone() else { continue };
                let mesh = &window.opened().vehicle.mesh;
                let ([a, b, c], corners) = (mesh.corner_uvs(hover.triangles[0]), mesh.corners(hover.triangles[0]));
                let area = (b - a).perp_dot(c - a);
                // the triangle may lie on a repeat of the texture
                let uv = hover.uv + ((a + b + c) / 3.0 - hover.uv).round() - a;
                let (v, w) = (uv.perp_dot(c - a) / area, (b - a).perp_dot(uv) / area);
                let place = corners[0] + (corners[1] - corners[0]) * v + (corners[2] - corners[0]) * w;
                let (pixel, _) = Beam::new(&lie, SIDES).pixel_at(place);
                let distance = pixel.distance(glam::Vec2::new(wanted[0] as f32, wanted[1] as f32));
                if distance < best.0 {
                    best = (distance, pos);
                }
            }
        }
        assert!(best.0 < 12.0, "{wanted:?} is not to be seen: {best:?}");
        best.1
    };
    let look_from = |window: &mut Window, view| {
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
    };

    for (class, on, view, turn, scale) in [
        ("B_GEN_Van_02_vehicle_F", pos2(494.0, 568.0), View::Right, 0.3, 1),
        ("C_Hatchback_01_sport_F", pos2(560.0, 560.0), View::FrontCorner, -0.2, 4),
        ("B_Heli_Transport_01_F", pos2(494.0, 563.0), View::Right, 0.0, 1),
        ("U_B_CombatUniform_mcam", pos2(547.0, 376.0), View::Front, 0.1, 1),
    ] {
        let mut window = Window::open(class);
        look_from(&mut window, view);
        window.panels().tool.placing.picture = Some(logo(scale));
        window.panels().tool.placing.picture_size = if class.starts_with("U_") { 0.15 } else { 0.4 };
        window.key(Key::P, Modifiers::NONE);
        window.click(on);
        assert_eq!(window.panels().error, None);
        window.change_object(|object| object.lie.turn = turn);
        let (placed, as_placed) = (object(&window), flat(&window));
        let (middle, half) = (placed.lie.centre, placed.lie.size * 0.7);
        window.panels().open.as_mut().unwrap().model_view.camera.frame(middle - half, middle + half);
        window.frame(vec![]);
        let on = pos2(546.0, 507.0);
        let corner = seen(&mut window, on, [15, 15]);
        let field = seen(&mut window, on, [75, 120]);
        picture(&mut window, &format!("{class}_0_placed"));

        // the white background goes with a click and a key, and the white field stays
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Colour;
        window.click(corner);
        assert_eq!(window.panels().error, None);
        picture(&mut window, &format!("{class}_1_selected"));
        let start = Instant::now();
        window.key(Key::Delete, Modifiers::NONE);
        println!("{class}: deleted in {:?}", start.elapsed());
        assert_eq!(window.panels().error, None);
        let probes = [[5, 5], [390, 230], [50, 120], [75, 120], [200, 120]];
        assert_eq!(probes.map(|p| at(&window, p)), [[0; 4], [0; 4], BLUE, WHITE, [200, 0, 0, 255]], "{class}");
        assert_eq!((object(&window).lie, window.opened().canvas.document.layers().len()), (placed.lie, 2));
        window.change(|document| document.select(None));
        picture(&mut window, &format!("{class}_2_deleted"));

        // a part of what is there goes with a rectangle on the view
        let cut = flat(&window);
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Rectangle;
        window.drag(field - vec2(8.0, 8.0), field + vec2(8.0, 8.0));
        window.key(Key::Delete, Modifiers::NONE);
        assert_eq!((window.panels().error.clone(), at(&window, [75, 120])), (None, [0; 4]), "{class}");
        assert_eq!(at(&window, [200, 120]), [200, 0, 0, 255]);
        window.key(Key::Z, Modifiers::COMMAND);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == cut, "one step each");

        // white everywhere, but for what a rectangle takes out of it again
        while at(&window, [5, 5]) != WHITE {
            window.key(Key::Z, Modifiers::COMMAND);
        }
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Colour;
        window.panels().tool.select.everywhere = true;
        window.click(corner);
        window.panels().tool.select.shape = Shape::Rectangle;
        window.panels().tool.select.combine = Combine::Subtract;
        window.drag(field - vec2(8.0, 8.0), field + vec2(8.0, 8.0));
        window.key(Key::Delete, Modifiers::NONE);
        assert_eq!(window.panels().error, None);
        let probes = [[5, 5], [325, 120], [75, 120], [50, 120]];
        assert_eq!(probes.map(|p| at(&window, p)), [[0; 4], [0; 4], WHITE, BLUE], "{class}");
        window.key(Key::Z, Modifiers::COMMAND);
        (window.panels().tool.select.combine, window.panels().tool.select.everywhere) = (Combine::Replace, false);
        window.panels().tool.select.shape = Shape::Colour;
        window.click(corner);
        window.key(Key::Delete, Modifiers::NONE);
        window.change(|document| document.select(None));
        assert!(flat(&window) == cut);

        // the brush and the eraser change the picture and nothing beside it
        window.key(Key::B, Modifiers::NONE);
        (window.panels().tool.colour, window.panels().tool.brush.size) = ([0, 200, 0], 0.03);
        let green = [0, 200, 0, 255];
        let middle = seen(&mut window, on, [200, 120]);
        let start = Instant::now();
        window.drag(field, middle);
        println!("  a stroke of 14 frames in {:?}", start.elapsed());
        assert_eq!(
            (window.panels().error.clone(), [[75, 120], [200, 120]].map(|p| at(&window, p))),
            (None, [green; 2])
        );
        picture(&mut window, &format!("{class}_3_painted"));
        let painted = flat(&window);
        assert!(painted != cut && window.opened().canvas.document.is_settled());
        window.key(Key::E, Modifiers::NONE);
        window.click(middle);
        assert_eq!([[75, 120], [200, 120]].map(|p| at(&window, p)[3]), [255, 0]);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == painted);
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(flat(&window) == cut);
        window.key(Key::Y, Modifiers::COMMAND);
        assert!(flat(&window) == painted);

        // one is told that beside it nothing is painted
        window.panels().tool.brush.size = 0.005;
        window.click(corner + (corner - middle) * 0.5);
        let told = window.panels().error.take();
        assert!(told.as_ref().is_none_or(|told| told.contains("only change the picture itself")), "{told:?}");
        assert!(flat(&window) == painted);

        // a selection keeps the brush within it
        window.panels().tool.brush.size = 0.2;
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Colour;
        let frame = seen(&mut window, on, [50, 120]);
        window.click(frame);
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.colour = [250, 220, 0];
        window.click(field);
        assert_eq!([[50, 120], [75, 120]].map(|p| at(&window, p)), [[250, 220, 0, 255], green]);
        picture(&mut window, &format!("{class}_4_within"));
        window.key(Key::Z, Modifiers::COMMAND);
        window.change(|document| document.select(None));

        // it is still one picture: moved, scaled, and copied with what was done to it
        window.key(Key::P, Modifiers::NONE);
        window.panels().tool.hand = Hand::Chosen;
        window.change_object(|object| object.lie.size *= 0.8);
        assert_eq!([[5, 5], [75, 120]].map(|p| at(&window, p)), [[0; 4], green]);
        window.key(Key::Z, Modifiers::COMMAND);
        window.key(Key::J, Modifiers::COMMAND);
        assert_eq!(window.opened().canvas.document.layers().len(), 3);
        assert_eq!(at(&window, [75, 120]), green);
        window.key(Key::Z, Modifiers::COMMAND);
        let ctx = window.ctx.clone();
        let project = folder.join(format!("{class}.armalivery"));
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        window.reopen(&project);
        window.wait();
        assert!(flat(&window) == painted);
        window.change(|document| document.select_layer(1));
        assert_eq!([[5, 5], [75, 120]].map(|p| at(&window, p)), [[0; 4], green]);

        assert!(as_placed != painted);

        // where it lies on the model it is changed in the UV view as well
        if class == "C_Hatchback_01_sport_F" {
            window.key(Key::E, Modifiers::NONE);
            window.panels().tool.brush.size = 0.03;
            window.click(pos2(1308.0, 359.0));
            assert_eq!(window.panels().error, None);
            assert!(flat(&window) != painted && object(&window).lie == placed.lie);
            window.key(Key::Z, Modifiers::COMMAND);
            assert!(flat(&window) == painted);
        }

        // flat on the texture, in the UV view
        window.key(Key::P, Modifiers::NONE);
        window.panels().tool.placing.picture = Some(logo(1));
        window.panels().tool.hand = Hand::Another;
        window.frame(vec![]);
        let there = pos2(1300.0, 300.0);
        window.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND)]); // exactly there: nothing is to catch it
        window.click_with(there, Modifiers::COMMAND);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        assert_eq!(window.panels().error, None);
        assert!(object(&window).lie.slot.is_some());
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.brush.size = 0.03;
        window.panels().tool.colour = [0, 200, 0];
        window.click(there);
        assert_eq!((window.panels().error.clone(), at(&window, [200, 120])), (None, green), "{class}");
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Lasso;
        window.drag_along(&[
            there + vec2(-6.0, -6.0),
            there + vec2(6.0, -6.0),
            there + vec2(6.0, 6.0),
            there + vec2(-6.0, 6.0),
        ]);
        window.key(Key::Delete, Modifiers::NONE);
        assert_eq!((window.panels().error.clone(), at(&window, [200, 120])[3]), (None, 0), "{class}");
        picture(&mut window, &format!("{class}_5_flat"));
    }
}

/// Several things open at once, each as it was left; copied paint goes from one to another; closing and quitting ask about
/// what is not saved. Pictures go to `%TEMP%\ArmaLiveryScratch\tabs`.
#[test]
#[ignore = "reads the installed game"]
fn several_things_are_open_in_tabs() {
    const VAN: &str = "B_GEN_Van_02_vehicle_F";
    const HATCHBACK: &str = "C_Hatchback_01_F";
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("tabs");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(&folder).unwrap();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let classes = |window: &mut Window| -> Vec<String> {
        window.panels().tabs().map(|(_, open)| open.vehicle.class.clone()).collect()
    };
    let open = |window: &mut Window, class: &str| {
        let ctx = window.ctx.clone();
        window.panels().request(&ctx, Next::OpenClass(class.into()));
        window.wait();
    };
    let mut window = Window::open(VAN);
    let ctx = window.ctx.clone();
    let door = pos2(494.0, 568.0);
    window.drag(door, pos2(661.0, 690.0));
    let painted = flat(&window);
    window.panels().open.as_mut().unwrap().slot = 1;
    let camera = |window: &Window| window.opened().model_view.camera;
    window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Right);
    window.frame(vec![]);
    let seen = camera(&window);

    // another one leaves it as it is
    window.key(Key::T, Modifiers::COMMAND);
    picture(&mut window, "1_new_tab");
    assert!(window.panels().open.is_none() && window.panels().dialog.is_none());
    open(&mut window, HATCHBACK);
    assert_eq!(classes(&mut window), [VAN, HATCHBACK]);
    window.key(Key::Z, Modifiers::COMMAND); // which has nothing to undo here
    picture(&mut window, "2_two");
    window.key(Key::PageUp, Modifiers::COMMAND);
    assert!(window.opened().vehicle.class == VAN && flat(&window) == painted);
    assert!(window.opened().slot == 1 && camera(&window) == seen);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) != painted);
    window.key(Key::Y, Modifiers::COMMAND);
    assert!(flat(&window) == painted);

    // each has an autosave of its own
    window.panels().show_tab(1);
    window.change(Document::add_layer);
    let autosaves = window.panels().places.autosaves();
    let start = Instant::now();
    loop {
        window.frame(vec![]);
        let count = fs::read_dir(&autosaves).map_or(0, |files| {
            files.filter(|file| file.as_ref().unwrap().path().extension().is_some_and(|e| e == "armalivery")).count()
        });
        if count == 2 {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{count} autosaves");
        std::thread::sleep(Duration::from_millis(5));
    }

    // the paint fits on another colour of the van, and not on the car
    window.panels().show_tab(0);
    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![Event::Copy]);
    window.panels().show_tab(1);
    window.frame(vec![Event::Paste("anything".into())]);
    assert!(window.panels().error.take().unwrap().contains("does not have"));
    open(&mut window, "C_Van_02_vehicle_F");
    let before = flat(&window);
    window.frame(vec![Event::Paste("anything".into())]);
    window.frame(vec![]);
    assert_eq!(window.panels().error, None);
    assert!(flat(&window) != before && window.opened().canvas.document.layers().len() == 2);
    picture(&mut window, "3_pasted");

    // a saved project is opened once
    let project = folder.join("My van.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    window.panels().show_tab(0);
    window.panels().request(&ctx, Next::OpenProject(project.clone()));
    assert!(window.panels().busy.is_none() && window.panels().place == 2);
    window.panels().show_tab(0);
    window.panels().save_to(&ctx, project.clone(), None);
    assert!(window.panels().error.take().unwrap().contains("another tab"));

    // without changes a tab goes at once, and the one in front stays there
    window.panels().request(&ctx, Next::CloseTab(2));
    assert_eq!((classes(&mut window), window.panels().place), (vec![VAN.to_owned(), HATCHBACK.to_owned()], 0));
    window.panels().request(&ctx, Next::CloseTab(1));
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::CloseTab(1)))));
    assert_eq!(window.opened().vehicle.class, HATCHBACK, "one sees what the question is about");
    picture(&mut window, "4_close");
    window.click_label("Cancel");

    // quitting asks once about all of them
    window.panels().closing(&ctx);
    picture(&mut window, "5_quit");
    window.click_label("Cancel");
    assert!(!window.panels().may_close);
    for (number, name) in ["a", "b"].iter().enumerate() {
        window.panels().show_tab(number);
        window.panels().save_to(&ctx, folder.join(format!("{name}.armalivery")), None);
        window.wait();
        window.change(Document::add_layer);
    }
    window.panels().closing(&ctx);
    (0..12).for_each(|_| window.frame(vec![]));
    window.click_label("Save all");
    window.wait();
    assert!(window.panels().may_close);
    assert!(window.panels().tabs().all(|(_, open)| !open.canvas.document.has_unsaved_changes()));
    window.panels().leave();
    assert_eq!(classes(&mut window), [""; 0]);
    assert_eq!(fs::read_dir(&autosaves).unwrap().count(), 0, "no autosave is left");

    // both changes are in the files
    window.reopen(&folder.join("a.armalivery"));
    window.wait();
    assert!(window.opened().vehicle.class == VAN && flat(&window) == painted);
}

/// A click in the strip counts for the tab that it was on, and for none while a save or a question is pending, even when a
/// key was pressed in the same moment. A project is only open once, even when its file is gone.
#[test]
#[ignore = "reads the installed game"]
fn each_tab_keeps_to_itself() {
    let mut window = Window::open("C_Hatchback_01_F");
    let (ctx, folder) = (window.ctx.clone(), window.panels().places.data.clone());
    let file = |name: &str| folder.join(format!("{name}.armalivery"));
    let open_and_save = |window: &mut Window, names: &[&str]| {
        for name in names {
            window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
            window.wait();
            window.panels().save_to(&ctx, file(name), None);
            window.wait();
        }
        window.frame(vec![]);
    };
    let names =
        |window: &mut Window| -> Vec<String> { window.panels().tabs().map(|(_, open)| tabs::title(open)).collect() };
    // on the name of a tab, or on its cross
    let click_with_key = |window: &mut Window, name: &str, on_cross: bool, key: Key| {
        let found =
            window.screen.texts.borrow().iter().find(|(text, _)| text == name).map(|(_, rect)| rect.left_center());
        let pos = found.unwrap() + vec2(if on_cross { 206.0 } else { 4.0 }, 0.0);
        let modifiers = Modifiers::COMMAND;
        let button =
            |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        window.frame(vec![Event::PointerMoved(pos)]);
        window.frame(vec![button(true)]);
        let press = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        window.frame(vec![press(true), press(false), button(false)]);
    };
    window.panels().request(&ctx, Next::CloseTab(0));
    open_and_save(&mut window, &["a", "b", "c"]);

    // what is saved is what was in front
    window.panels().show_tab(0);
    window.change(Document::add_layer);
    click_with_key(&mut window, "b", false, Key::S);
    window.wait();
    assert_eq!((names(&mut window), window.panels().place), (["a", "b", "c"].map(String::from).to_vec(), 0));
    assert!(window.panels().tabs().all(|(_, open)| !open.canvas.document.has_unsaved_changes()));

    // the question is about the tab that was in front
    window.change(Document::add_layer);
    click_with_key(&mut window, "c", true, Key::W);
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::CloseTab(0)))));
    assert_eq!((names(&mut window).len(), window.panels().place), (3, 0));
    window.click_label("Save");
    window.wait();
    assert_eq!(names(&mut window), ["b", "c"]);

    // the others move up when one is closed
    open_and_save(&mut window, &["d"]);
    window.panels().show_tab(0);
    window.frame(vec![]);
    click_with_key(&mut window, "c", true, Key::W);
    assert_eq!((names(&mut window), window.panels().place), (vec!["d".to_owned()], 0));
    open_and_save(&mut window, &["e", "f"]);
    window.panels().show_tab(0);
    window.frame(vec![]);
    click_with_key(&mut window, "f", false, Key::W);
    assert_eq!((names(&mut window), window.panels().place), (vec!["e".to_owned(), "f".to_owned()], 1));

    // without its file a project is still open
    fs::remove_file(file("e")).unwrap();
    for path in [file("e"), folder.join("E.ArmaLivery")] {
        window.panels().save_to(&ctx, path.clone(), None);
        assert!(window.panels().busy.is_none(), "{path:?} is saved from two tabs");
        assert!(window.panels().error.take().unwrap().contains("another tab"));
    }
    window.panels().request(&ctx, Next::OpenProject(file("e")));
    assert!(window.panels().busy.is_none() && window.panels().place == 0);
    window.panels().save(&ctx, false, None);
    window.wait();
    assert!(file("e").exists());
}

/// Parts are selected click by click, and taken out again.
#[test]
#[ignore = "reads the installed game"]
fn parts_are_selected_by_clicking() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("islands");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, wheel) = (pos2(494.0, 568.0), pos2(661.0, 690.0));
    let selected = |window: &mut Window, pos| {
        (0..2).for_each(|_| window.frame(vec![Event::PointerMoved(pos)]));
        let opened = window.opened();
        let hover = opened.hover.clone().unwrap();
        let slot = opened.vehicle.mesh.group_of(hover.triangles[0]).slot.unwrap();
        let [width, height] = opened.vehicle.slots[slot].size;
        let at = hover.uv.fract_gl() * glam::Vec2::new(width as f32, height as f32);
        let texel = [at.x as u32, at.y as u32];
        window.opened().canvas.document.selection().is_some_and(|selection| selection.amount(slot, texel) > 127)
    };
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Island;
    let both = |window: &mut Window| [door, wheel].map(|pos| selected(window, pos));
    window.click(door);
    assert_eq!(both(&mut window), [true, false]);
    window.click(wheel);
    assert_eq!(both(&mut window), [true, true], "no key is held");
    window.screen.save(&folder.join("both.png"));
    window.click(pos2(120.0, 200.0));
    assert_eq!(both(&mut window), [true, true], "beside the model nothing changes");
    window.click(door);
    assert_eq!(both(&mut window), [false, true]);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(both(&mut window), [true, true], "each click is a step");
    window.click(door);
    window.click(wheel);
    assert!(window.opened().canvas.document.selection().is_none(), "nothing is left");
    assert_eq!(window.panels().error, None);
}

/// Single triangles are selected with clicks and drags in both views, without the switch for the wireframe, and what selections do
/// works with them. Pictures go to `%TEMP%\ArmaLiveryScratch\triangles`.
#[test]
#[ignore = "reads the installed game"]
fn triangles_are_selected_one_by_one() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("triangles");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
    camera.look_from(View::FrontCorner);
    let bonnet = (Vec3::new(-1.0, 0.0, -3.2), Vec3::new(1.0, 1.0, -1.8));
    camera.frame(bonnet.0, bonnet.1);
    window.frame(vec![]);
    let size = |window: &Window, triangle: usize| {
        let [a, b, c] = window.opened().vehicle.mesh.corners(triangle);
        (b - a).cross(c - a).length() / 2.0
    };
    let hovered = |window: &mut Window, pos| {
        (0..2).for_each(|_| window.frame(vec![Event::PointerMoved(pos)]));
        let hover = window.opened().hover.clone();
        hover.map(|hover| hover.triangles)
    };
    let selected = |window: &Window| -> u64 {
        let document = &window.opened().canvas.document;
        let Some(selection) = document.selection() else { return 0 };
        let slots = (0..document.slots().len()).filter(|&slot| selection.is_on(slot));
        slots.flat_map(|slot| selection.levels(slot).swap_remove(0).0).map(|amount| u64::from(amount > 0)).sum()
    };
    // two neighbours that are large enough to be hit, and the way between them
    let grid = (0..12).flat_map(|y| (0..20).map(move |x| pos2(300.0 + 25.0 * x as f32, 350.0 + 25.0 * y as f32)));
    let mut found: Vec<(Pos2, usize)> = Vec::new();
    for pos in grid {
        let Some(hit) = hovered(&mut window, pos) else { continue };
        let is_new = found.iter().all(|&(_, other)| other != hit[0]);
        if is_new && window.opened().vehicle.mesh.group_of(hit[0]).slot.is_some() && size(&window, hit[0]) > 0.004 {
            found.push((pos, hit[0]));
        }
    }
    let (one, other) = (found[found.len() / 2].0, found[found.len() / 2 + 1].0);
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Triangle;
    window.panels().open.as_mut().unwrap().uv_view.wireframe = false;
    window.click(one);
    assert_eq!(window.panels().error, None);
    let first = selected(&window);
    assert!(first > 0);
    hovered(&mut window, other);
    window.screen.save(&folder.join("0_one_and_hover.png"));
    window.click(other);
    let both = selected(&window);
    assert!(both > first, "no key is held");
    window.click(one);
    assert!(selected(&window) < both);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&window), both, "each click is a step");
    window.click(pos2(100.0, 880.0));
    assert_eq!(selected(&window), both, "beside the model nothing changes");
    window.click(other);
    window.click(one);
    // neighbours share the texels in the gutter round an island at most
    assert_eq!(selected(&window), 0);

    // a drag takes all on its way, and one that starts on a selected one takes them out again
    let (from, to) = (one - vec2(80.0, 0.0), one + vec2(120.0, 40.0));
    let start = Instant::now();
    window.drag(from, to);
    println!("a drag of 14 frames in {:?}", start.elapsed());
    let dragged = selected(&window);
    assert!(dragged > both);
    window.screen.save(&folder.join("1_dragged.png"));
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(selected(&window), 0, "a drag is one step");
    window.drag(from, to);
    window.drag(from, to);
    assert_eq!(selected(&window), 0);

    // the brush stays inside, and Delete takes that paint off
    let vanilla = flat(&window);
    window.drag(from, to);
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.brush.size = 1.0;
    window.click(one);
    assert_eq!(window.panels().error, None);
    window.screen.save(&folder.join("2_painted.png"));
    let painted = flat(&window);
    let selection = window.opened().canvas.document.selection().unwrap().clone();
    let mut changed = 0;
    for (slot, (before, after)) in vanilla.iter().zip(&painted).enumerate() {
        let width = window.opened().vehicle.slots[slot].size[0] as usize;
        for at in (0..before.len()).filter(|&at| before[at] != after[at]) {
            assert!(selection.amount(slot, [(at % width) as u32, (at / width) as u32]) > 0);
            changed += 1;
        }
    }
    assert!(changed > 100, "{changed}");
    window.key(Key::Delete, Modifiers::NONE);
    assert!(flat(&window) == vanilla);
    window.key(Key::I, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(selected(&window) > dragged);
    window.key(Key::D, Modifiers::COMMAND);
    assert_eq!(selected(&window), 0);

    // in the UV view, also what lies between two frames of a fast drag
    window.key(Key::M, Modifiers::NONE);
    window.click(pos2(1216.0, 380.0));
    let one_there = selected(&window);
    assert!(one_there > 0);
    window.click(pos2(1216.0, 380.0));
    assert_eq!(selected(&window), 0);
    window.drag_along(&[pos2(1216.0, 380.0), pos2(1404.0, 380.0)]);
    assert!(selected(&window) > one_there * 3);
    window.frame(vec![Event::PointerMoved(pos2(1301.0, 218.0))]);
    window.frame(vec![]);
    window.screen.save(&folder.join("3_uv.png"));
    assert_eq!(window.panels().error, None);
}

/// Texts and pictures that are chosen together are moved, turned, coloured and deleted together, on the model and flat on
/// textures. Pictures go to `%TEMP%\ArmaLiveryScratch\group`.
#[test]
#[ignore = "reads the installed game"]
fn texts_and_pictures_are_changed_together() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("group");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let lies = |window: &Window| -> Vec<Lie> {
        window.opened().canvas.document.layers().iter().filter_map(|layer| Some(layer.object()?.lie)).collect()
    };
    let chosen = |window: &Window| window.opened().canvas.document.chosen();
    let places = [pos2(400.0, 545.0), pos2(500.0, 545.0), pos2(600.0, 545.0)];
    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text_size = 0.2;
    for (text, pos) in ["ONE", "TWO", "SIX"].iter().zip(places) {
        window.panels().tool.hand = Hand::Another;
        window.panels().tool.placing.text.text = (*text).into();
        window.click(pos);
        assert_eq!(window.panels().error, None);
    }
    assert_eq!((window.opened().canvas.document.layers().len(), chosen(&window)), (4, vec![3]));
    window.panels().tool.hand = Hand::Chosen;

    // Shift+click takes more of them, and lets go
    window.click_with(places[0], Modifiers::SHIFT);
    assert_eq!(chosen(&window), [1, 3]);
    window.click_with(places[1], Modifiers::SHIFT);
    window.click_with(places[2], Modifiers::SHIFT);
    assert_eq!((chosen(&window), window.panels().error.clone()), (vec![1, 2], None));
    picture(&mut window, "1_two_chosen");

    // they move as one, in one step
    let (before, looks) = (lies(&window), flat(&window));
    window.drag(places[0], places[0] + vec2(10.0, -40.0));
    let after = lies(&window);
    let moved: Vec<_> = before.iter().zip(&after).map(|(a, b)| b.centre - a.centre).collect();
    // seen from the side; the panel leans inwards towards the roof
    let apart = (moved[0] - moved[1]).with_x(0.0).length();
    assert!(moved[0].length() > 0.05 && apart < 0.02 && moved[2].length() == 0.0, "{moved:?}");
    picture(&mut window, "2_moved");
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(lies(&window) == before && flat(&window) == looks);

    // turned and grown about the one that leads
    window.change(|document| document.lead(1));
    window.change_object(|object| {
        object.lie.turn -= 0.2;
        object.lie.size *= 1.2;
    });
    let after = lies(&window);
    let turned: Vec<_> = before.iter().zip(&after).map(|(a, b)| (b.turn - a.turn, b.size / a.size)).collect();
    assert!(
        turned[..2].iter().all(|(turn, size)| (turn + 0.2).abs() < 0.01 && (size - 1.2).abs() < 0.01),
        "{turned:?}"
    );
    assert_eq!(turned[2], (0.0, 1.0));
    let apart = |lies: &[Lie]| lies[0].centre.distance(lies[1].centre);
    assert!((apart(&after) / apart(&before) - 1.2).abs() < 0.1, "{} {}", apart(&before), apart(&after));
    picture(&mut window, "3_turned");
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(lies(&window) == before);

    // one colour for both, their words stay
    window.change_object(|object| {
        let Content::Text(text) = &mut object.content else { panic!("no text") };
        text.colour = [220, 30, 40];
    });
    let texts: Vec<_> =
        window.opened().canvas.document.layers().iter().filter_map(|layer| layer.object().cloned()).collect();
    let colours = texts.iter().map(|object| match &object.content {
        Content::Text(text) => (text.text.as_str(), text.colour == [220, 30, 40]),
        Content::Picture(_) => panic!("no text"),
    });
    assert_eq!(colours.collect::<Vec<_>>(), [("ONE", true), ("TWO", true), ("SIX", false)]);
    picture(&mut window, "4_coloured");

    // on the knob Shift is for turning in steps, not for choosing
    let (before, knob) = (lies(&window), pos2(402.0, 511.0));
    let button = |pos, pressed| {
        let modifiers = Modifiers::SHIFT;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    window.frame(vec![Event::ModifiersChanged(Modifiers::SHIFT), Event::PointerMoved(knob)]);
    window.frame(vec![button(knob, true)]);
    let end = knob + vec2(9.0, 1.0); // so that both stay on the side, where upright is the same
    (1..=5).for_each(|step| window.frame(vec![Event::PointerMoved(knob.lerp(end, step as f32 / 5.0))]));
    window.frame(vec![button(end, false)]);
    window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    let turns: Vec<_> = lies(&window).iter().zip(&before).map(|(a, b)| (a.turn - b.turn).to_degrees()).collect();
    assert!(turns[0].abs() > 14.0 && (turns[0] / 15.0 - (turns[0] / 15.0).round()).abs() < 0.01, "{turns:?}");
    assert!((turns[1] - turns[0]).abs() < 0.2 && turns[2] == 0.0, "{turns:?}");
    assert_eq!(chosen(&window), [1, 2]);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(lies(&window) == before);

    // without Shift the one that leads still catches where it is level
    window.change_object(|object| object.lie.turn += 0.02);
    window.drag(knob, knob + vec2(0.5, 0.0));
    let turns: Vec<_> = lies(&window).iter().map(|lie| lie.turn).collect();
    assert!(turns.iter().all(|turn| turn.abs() < 1e-4), "{turns:?}");
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(lies(&window) == before);

    // in the list
    let click_layer = |window: &mut Window, name: &str, modifiers| {
        window.frame(vec![]);
        let texts = window.screen.texts.borrow().clone();
        let row = texts.iter().rev().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name}")).1;
        window.frame(vec![Event::ModifiersChanged(modifiers)]);
        window.click_with(row.center(), modifiers);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    };
    click_layer(&mut window, "SIX", Modifiers::COMMAND);
    assert_eq!(chosen(&window), [1, 2, 3]);
    window.key(Key::Escape, Modifiers::NONE);
    assert_eq!(chosen(&window), [3]);

    // one that lies flat on a texture turns with those on the model, but stays where it is
    window.panels().tool.hand = Hand::Another;
    window.panels().tool.placing.text.text = "FLAT".into();
    window.click(pos2(1293.0, 305.0));
    window.panels().tool.hand = Hand::Chosen;
    assert_eq!((window.panels().error.clone(), lies(&window).len()), (None, 4));
    assert!(lies(&window)[3].slot.is_some());
    click_layer(&mut window, "SIX", Modifiers::COMMAND);
    let before = lies(&window);
    window.change_object(|object| {
        object.lie.turn += 0.3;
        object.lie.centre.y += 0.02;
    });
    let after = lies(&window);
    assert!((after[3].turn - before[3].turn - 0.3).abs() < 0.01 && after[3].centre == before[3].centre);
    picture(&mut window, "5_flat_too");

    // Delete takes them all, and one step brings them back
    window.key(Key::Delete, Modifiers::NONE);
    assert_eq!(lies(&window).len(), 2);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!((lies(&window) == after, chosen(&window)), (true, vec![3, 4]));
    assert_eq!(window.panels().error, None);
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
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("rigid");
    fs::create_dir_all(&folder).unwrap();
    for (class, view, nearer, route, limits) in [
        (
            "B_GEN_Van_02_vehicle_F",
            View::Right,
            0.0,
            [[545.0, 470.0], [430.0, 500.0], [640.0, 560.0], [700.0, 550.0], [640.0, 480.0]],
            Limits { spacing: 0.01, angle: 0.5, step: (25.0, 0.06) },
        ),
        (
            "C_Hatchback_01_sport_F",
            View::FrontCorner,
            0.0,
            [[480.0, 540.0], [555.0, 565.0], [690.0, 570.0], [430.0, 520.0], [520.0, 560.0]],
            Limits { spacing: 0.12, angle: 20.0, step: (50.0, 0.15) },
        ),
        // the pointer goes from the hull to the engine, which is a part of its own in front of it
        (
            "B_Heli_Transport_01_F",
            View::Right,
            7.0,
            [[540.0, 550.0], [450.0, 545.0], [620.0, 480.0], [700.0, 600.0], [560.0, 600.0]],
            Limits { spacing: 0.12, angle: 20.0, step: (180.0, 1.0) },
        ),
    ] {
        let mut window = Window::open(class);
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
        let picture = |window: &mut Window, name: &str| {
            (0..3).for_each(|_| window.frame(vec![]));
            window.screen.save(&folder.join(format!("{class}_{name}.png")));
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
        window.panels().tool.placing.text_size = 0.12;
        for (text, beside) in
            [("ONE", vec2(-45.0, 0.0)), ("TWO", vec2(45.0, 0.0)), ("SIX", vec2(-45.0, 40.0)), ("MID", vec2(0.0, 0.0))]
        {
            window.panels().tool.hand = Hand::Another;
            window.panels().tool.placing.text.text = text.into();
            window.click(route[0] + beside);
            assert_eq!(window.panels().error, None, "{class} {text}");
        }
        window.panels().tool.hand = Hand::Chosen;
        window.change(|document| {
            [1, 2, 3].into_iter().for_each(|layer| document.choose_too(layer));
            document.lead(4);
        });
        let lies = |window: &Window| -> Vec<Lie> {
            window.opened().canvas.document.layers().iter().filter_map(|layer| Some(layer.object()?.lie)).collect()
        };
        let first = lies(&window);
        picture(&mut window, "0");
        let press = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        for (leg, ends) in route.windows(2).enumerate() {
            window.frame(vec![Event::PointerMoved(ends[0])]);
            window.frame(vec![press(ends[0], true)]);
            let mut before = lies(&window);
            for step in 0..=60 {
                window.frame(vec![Event::PointerMoved(ends[0].lerp(ends[1], step as f32 / 60.0))]);
                let now = lies(&window);
                for (old, new) in before.iter().zip(&now) {
                    let turned = old.axes().transpose() * new.axes();
                    let trace = turned.x_axis.x + turned.y_axis.y + turned.z_axis.z;
                    let turned = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
                    let went = old.centre.distance(new.centre);
                    let is_smooth = turned < limits.step.0 && went < limits.step.1;
                    assert!(is_smooth, "{class} {leg} {step}: {turned} {went} {old:?} {new:?}");
                }
                before = now;
            }
            window.frame(vec![press(ends[1], false)]);
            assert_eq!(window.panels().error, None);
            let (spacing, angle) = changed(&first, &before);
            println!("{class} {leg}: distances changed by {:.1} %, angles by {angle:.1} degrees", spacing * 100.0);
            assert!(spacing < limits.spacing && angle < limits.angle, "{class} {leg}: {spacing} {angle}");
            picture(&mut window, &(leg + 1).to_string());
        }

        let assert_back = |window: &Window, what: &str| {
            let now = lies(window);
            let off = first.iter().zip(&now).map(|(a, b)| a.centre.distance(b.centre)).fold(0.0, f32::max);
            let (spacing, angle) = changed(&first, &now);
            println!("{class} {what}: off by {:.2} mm", off * 1000.0);
            assert!(off < 0.001 && spacing < 0.002 && angle < 0.05, "{class} {what}: {off} {spacing} {angle}");
        };
        window.drag(route[4], route[0]);
        assert_back(&window, "back");
        for _ in 0..4 {
            route.windows(2).for_each(|ends| window.drag(ends[0], ends[1]));
            window.drag(route[4], route[0]);
        }
        assert_back(&window, "after five rounds");
        for turn in [30.0_f32, -30.0] {
            (0..5).for_each(|_| window.change_object(|object| object.lie.turn += turn.to_radians()));
            let (spacing, angle) = changed(&first, &lies(&window));
            assert!(spacing < limits.spacing && angle < limits.angle, "{class} turned: {spacing} {angle}");
        }
        assert_back(&window, "turned there and back");
        // another one leads
        window.drag(route[0] + vec2(-45.0, 0.0), route[1]);
        assert_eq!(window.opened().canvas.document.active(), 1);
        window.change(|document| document.lead(4));
        window.key(Key::Z, Modifiers::COMMAND);
        assert_back(&window, "undone");
        assert_eq!(window.panels().error, None);
    }
}

/// Paint, texts and both together are dragged over seams, creases and ledges, and past the edge of the model and of a
/// texture. None of it gets lost on the way, or where the button is released, unless one is told so.
#[test]
#[ignore = "reads the installed game"]
fn nothing_is_lost_on_a_seam() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("seam");
    fs::create_dir_all(&folder).unwrap();
    let painted = |window: &Window, layer: usize| -> usize {
        let document = &window.opened().canvas.document;
        let layer = &document.layers()[layer];
        let on_slot = |(slot, [width, height]): (usize, [u32; 2])| {
            let texels = (0..width * height).into_par_iter();
            texels.filter(|i| layer.is_painted_at(slot, [i % width, i / width])).count()
        };
        document.slots().iter().map(|slot| slot.size()).enumerate().map(on_slot).sum()
    };
    let note = |window: &mut Window| {
        let panels = window.panels();
        panels.open.as_ref().unwrap().canvas.placing_note(&panels.tool)
    };
    let press = |pos, pressed| {
        let modifiers = Modifiers::NONE;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    for (class, view, nearer, at, ways) in [
        (
            "B_Heli_Transport_01_F",
            View::Right,
            9.0,
            pos2(660.0, 545.0),
            [vec2(0.0, 150.0), vec2(20.0, -230.0), vec2(-330.0, 60.0), vec2(280.0, 60.0)],
        ),
        (
            "B_GEN_Van_02_vehicle_F",
            View::Right,
            4.0,
            pos2(560.0, 560.0),
            [vec2(0.0, 160.0), vec2(0.0, -200.0), vec2(-300.0, 40.0), vec2(330.0, 0.0)],
        ),
        (
            "C_Hatchback_01_sport_F",
            View::FrontCorner,
            4.0,
            pos2(520.0, 560.0),
            [vec2(0.0, 150.0), vec2(40.0, -200.0), vec2(-200.0, -20.0), vec2(330.0, 40.0)],
        ),
    ] {
        let mut window = Window::open(class);
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![]);
        window.frame(vec![Event::PointerMoved(pos2(560.0, 550.0))]);
        window.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, nearer),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }]);
        (0..30).for_each(|_| window.frame(vec![]));
        window.panels().tool.brush.size = 0.08;
        for (from, to) in [([-35.0, -35.0], [-35.0, 35.0]), ([-35.0, 0.0], [35.0, 0.0]), ([35.0, -35.0], [35.0, 35.0])]
        {
            window.drag(at + from.into(), at + to.into());
        }
        window.key(Key::X, Modifiers::NONE);
        window.panels().tool.placing.text_size = 0.12;
        for (text, beside) in [("ONE", vec2(0.0, -16.0)), ("TWO", vec2(0.0, 22.0))] {
            window.panels().tool.hand = Hand::Another;
            window.panels().tool.placing.text.text = text.into();
            window.click(at + beside);
            assert_eq!(window.panels().error, None, "{class} {text}");
        }
        window.panels().tool.hand = Hand::Chosen;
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
                assert!(window.opened().canvas.document.selection().is_some(), "{class}");
                window.key(Key::T, Modifiers::NONE);
            }
            window.panels().tool.hand = Hand::Chosen;
            window.frame(vec![]);
            let before = flat(&window);
            // with paint among them the texts go along with it
            let leading = *layers.iter().min().filter(|&&layer| layer == 0).unwrap_or(&layers[layers.len() - 1]);
            let first = painted(&window, leading);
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
                    let share = painted(&window, leading) as f32 / first as f32;
                    least = least.min(share);
                    // on another texture it can take fewer texels
                    let enough = if leading == 0 && now.is_none() { 0.55 } else { 0.0 };
                    assert!(share > enough, "{class} {what} {number} {step}: {share} is left");
                    told = told.or(now);
                }
                window.frame(vec![press(start + way, false)]);
                window.frame(vec![]);
                assert!(flat(&window) != before, "{class} {what} {number} did not move");
                let kept = painted(&window, leading) as f32 / first as f32;
                assert!(
                    kept > 0.5 || leading != 0 && kept > 0.0,
                    "{class} {what} {number}: {kept} is left when released"
                );
                println!("{class} {what} {number}: at least {least:.2}, slowest {slowest:?}, {told:?}");
                (0..2).for_each(|_| window.frame(vec![]));
                window.screen.save(&folder.join(format!("{class}_{what}_{number}.png")));
                // undone it is there as before
                window.key(Key::Enter, Modifiers::NONE);
                window.key(Key::Z, Modifiers::COMMAND);
                assert!(flat(&window) == before, "{class} {what} {number}");
            }
        }

        // flat in the UV view, past the edge of the texture
        window.key(Key::D, Modifiers::COMMAND);
        assert!(window.opened().canvas.document.selection().is_none(), "{class}");
        window.change(|document| document.select_layer(0));
        window.panels().tool.hand = Hand::Chosen;
        window.frame(vec![]);
        let before = painted(&window, 0);
        let slot = (0..window.opened().canvas.document.slots().len())
            .find(|&slot| window.opened().canvas.document.is_painted(slot))
            .unwrap();
        window.panels().open.as_mut().unwrap().slot = slot;
        window.frame(vec![]);
        // the crossbar of the letter is in the middle of the box
        let [width, height] = window.opened().canvas.document.slots()[slot].size();
        let layer = &window.opened().canvas.document.layers()[0];
        let texels = (0..width * height).map(|i| [i % width, i / width]);
        let on_paint = texels.filter(|&texel| layer.is_painted_at(slot, texel));
        let share = |[x, y]: [u32; 2]| pos2(x as f32 / width as f32, y as f32 / height as f32);
        let bounds = on_paint.fold(Rect::NOTHING, |bounds, texel| bounds.union(Rect::from_pos(share(texel))));
        let shown = Rect::from_min_max(pos2(1130.0, 153.0), pos2(1490.0, 513.0));
        let at = shown.lerp_inside(bounds.center().to_vec2());
        window.drag(at, pos2(at.x, 135.0));
        let (kept, told) = (painted(&window, 0) as f32 / before as f32, note(&mut window));
        println!("{class} past the edge of the texture: {kept:.2}, {told:?}");
        window.screen.save(&folder.join(format!("{class}_flat.png")));
        assert!(kept > 0.5 && told.is_some(), "{class}: {kept} {told:?}");
    }
}

/// Paint that is dragged to where a part of it has no place, such as a window, is cut off when it is put down by as much as one
/// was told, and is not taken to where less than half of it would be left.
#[test]
#[ignore = "reads the installed game"]
fn paint_is_put_down_as_it_was_seen() {
    let press = |pos, pressed| {
        let modifiers = Modifiers::NONE;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    for (class, view, at, ways) in [
        (
            "C_Hatchback_01_sport_F",
            View::FrontCorner,
            pos2(560.0, 560.0),
            [vec2(-100.0, -173.0), vec2(0.0, -200.0), vec2(173.0, -100.0)],
        ),
        (
            "B_GEN_Van_02_vehicle_F",
            View::Right,
            pos2(660.0, 540.0),
            [vec2(0.0, 200.0), vec2(-100.0, 173.0), vec2(0.0, -200.0)],
        ),
    ] {
        let mut window = Window::open(class);
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(view);
        window.frame(vec![Event::PointerMoved(pos2(560.0, 550.0))]);
        window.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 4.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }]);
        (0..30).for_each(|_| window.frame(vec![]));
        window.panels().tool.brush.size = 0.08;
        for (from, to) in [([-35.0, -35.0], [-35.0, 35.0]), ([-35.0, 0.0], [35.0, 0.0]), ([35.0, -35.0], [35.0, 35.0])]
        {
            window.drag(at + from.into(), at + to.into());
        }
        window.key(Key::T, Modifiers::NONE);
        window.panels().tool.hand = Hand::Chosen;
        window.frame(vec![]);
        let lost = |window: &mut Window| -> f32 {
            let panels = window.panels();
            let note = panels.open.as_ref().unwrap().canvas.placing_note(&panels.tool).unwrap_or_default();
            let words: Vec<_> = note.split(' ').collect();
            words.iter().position(|word| *word == "%").map_or(0.0, |sign| words[sign - 1].parse().unwrap())
        };
        for (number, way) in ways.into_iter().enumerate() {
            window.frame(vec![Event::PointerMoved(at)]);
            window.frame(vec![press(at, true)]);
            (0..=8).for_each(|step| window.frame(vec![Event::PointerMoved(at + way * (step as f32 / 8.0))]));
            let told = lost(&mut window);
            window.frame(vec![press(at + way, false)]);
            window.frame(vec![]);
            let is_lost = lost(&mut window);
            println!("{class} {number}: {told} % and {is_lost} %");
            assert!((told - is_lost).abs() <= 5.0 && is_lost <= 52.0, "{class} {number}: {told} %, then {is_lost} %");
            window.key(Key::Enter, Modifiers::NONE);
            window.key(Key::Z, Modifiers::COMMAND);
        }
    }
}

/// Keys that would end a drag in the middle do nothing, a text whose font is missing keeps the paint from moving without it,
/// and one is told of a text that went along to where nothing of it can be seen.
#[test]
#[ignore = "reads the installed game"]
fn a_drag_is_done_as_a_whole_or_not_at_all() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let folder = window.panels().places.data.clone();
    let ctx = window.ctx.clone();
    let press = |pos, pressed| {
        let modifiers = Modifiers::NONE;
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    };
    let door = pos2(494.0, 568.0);
    window.panels().tool.brush.size = 0.15;
    window.drag(door - vec2(20.0, 0.0), door + vec2(20.0, 0.0));
    let project = folder.join("van.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    let (before, saved) = (flat(&window), fs::read(&project).unwrap());

    window.key(Key::T, Modifiers::NONE);
    window.drag(door, door + vec2(0.0, -30.0));
    let once = flat(&window);
    assert!(once != before);
    let from = door + vec2(0.0, -30.0);
    window.frame(vec![Event::PointerMoved(from)]);
    window.frame(vec![press(from, true)]);
    window.frame(vec![Event::PointerMoved(from + vec2(20.0, 0.0))]);
    window.frame(vec![Event::PointerMoved(from + vec2(40.0, 0.0))]);
    for key in [Key::T, Key::W, Key::S, Key::PageDown] {
        window.key(key, Modifiers::COMMAND);
        assert!(window.opened().canvas.is_painting(), "{key:?}");
    }
    window.key(Key::Enter, Modifiers::NONE);
    window.frame(vec![press(from + vec2(40.0, 0.0), false)]);
    window.frame(vec![]);
    let twice = flat(&window);
    assert!(twice != before && twice != once);
    assert_eq!((window.panels().tabs().count(), fs::read(&project).unwrap() == saved), (1, true));
    window.key(Key::Enter, Modifiers::NONE);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == before, "both drags are one step");

    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text_size = 0.12;
    window.panels().tool.placing.text.text = "GONE".into();
    window.click(door + vec2(0.0, -40.0));
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    let font = window.panels().tool.placing.text.font.clone();
    let missing = folder.join("missing.armalivery");
    rewritten(&project, &missing, |description| {
        let text = description.to_string();
        assert!(text.contains(&font));
        *description = serde_json::from_str(&text.replace(&font, "No Such Font")).unwrap();
    });
    window.reopen(&missing);
    window.wait();
    let before = flat(&window);
    for kind in [Key::T, Key::X] {
        window.change(|document| {
            document.select_layer(0);
            document.choose_too(1);
            if kind == Key::X {
                document.select_layer(1);
            }
        });
        window.key(kind, Modifiers::NONE);
        window.panels().tool.hand = Hand::Chosen;
        window.frame(vec![]);
        let at = if kind == Key::X { door + vec2(0.0, -40.0) } else { door };
        window.drag(at, at + vec2(0.0, 40.0));
        assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("not installed")), "{kind:?}");
        assert!(flat(&window) == before && !window.opened().canvas.is_painting(), "{kind:?}");
    }

    // flat in the UV view, one of them past the edge of the texture
    window.reopen(&project);
    window.wait();
    window.key(Key::X, Modifiers::NONE);
    for (text, at) in [("HIGH", pos2(1301.0, 167.0)), ("LOW", pos2(1301.0, 218.0))] {
        window.panels().tool.hand = Hand::Another;
        window.panels().tool.placing.text.text = text.into();
        window.click(at);
        assert_eq!(window.panels().error, None);
    }
    window.change(|document| {
        document.select_layer(3);
        document.choose_too(2);
    });
    window.panels().tool.hand = Hand::Chosen;
    window.frame(vec![]);
    let note = |window: &mut Window| {
        let panels = window.panels();
        panels.open.as_ref().unwrap().canvas.placing_note(&panels.tool)
    };
    assert_eq!(note(&mut window), None);
    window.drag(pos2(1301.0, 218.0), pos2(1301.0, 175.0));
    println!("{:?}", note(&mut window));
    assert!(note(&mut window).is_some_and(|note| note.contains("\"HIGH\" lies where nothing")));
}

/// Layers of paint, a text and an empty one that are chosen together in the list, and what is done with all of them.
/// Pictures go to `%TEMP%\ArmaLiveryScratch\chosen`.
#[test]
#[ignore = "reads the installed game"]
fn any_layers_are_changed_together() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("chosen");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let chosen = |window: &Window| window.opened().canvas.document.chosen();
    let names =
        |window: &Window| window.opened().canvas.document.layers().iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let row = |window: &mut Window, name: &str| {
        window.frame(vec![]);
        let texts = window.screen.texts.borrow();
        let found = texts.iter().rev().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name}"));
        found.1.left_center() + vec2(10.0, 0.0)
    };
    let click_layer = |window: &mut Window, name: &str, modifiers| {
        let at = row(window, name);
        (0..30).for_each(|_| window.frame(vec![])); // two clicks in a row would rename it
        window.frame(vec![Event::ModifiersChanged(modifiers)]);
        window.click_with(at, modifiers);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    };
    let door = pos2(494.0, 568.0);
    window.panels().tool.brush.size = 0.15;
    window.drag(door - vec2(20.0, 0.0), door + vec2(20.0, 0.0));
    window.change(Document::add_layer);
    window.panels().tool.colour = [30, 60, 200];
    window.drag(door + vec2(-20.0, 30.0), door + vec2(20.0, 30.0));
    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text.text = "TEXT".into();
    window.click(door + vec2(-40.0, -30.0));
    assert_eq!(
        (window.panels().error.clone(), names(&window)),
        (None, vec!["Layer 1".into(), "Layer 2".into(), "TEXT".into()])
    );

    // paint and a text with the transform tool: all of it moves, in one step
    click_layer(&mut window, "Layer 1", Modifiers::SHIFT);
    click_layer(&mut window, "Layer 2", Modifiers::COMMAND);
    assert_eq!((chosen(&window), window.opened().canvas.document.active()), (vec![0, 1, 2], 1));
    window.key(Key::T, Modifiers::NONE);
    picture(&mut window, "1_chosen");
    let middle = |window: &Window, layer: usize| -> Vec3 {
        let open = window.opened();
        let layer = &open.canvas.document.layers()[layer];
        if let Some(object) = layer.object() {
            return object.lie.centre;
        }
        let mesh = &open.vehicle.mesh;
        let corners = (0..mesh.triangles.len()).filter_map(|triangle| {
            let slot = mesh.group_of(triangle).slot?;
            let uv = mesh.uvs_in_square(triangle).iter().copied().sum::<glam::Vec2>() / 3.0;
            let [width, height] = open.vehicle.slots[slot].size;
            let texel = [(uv.x * width as f32) as u32, (uv.y * height as f32) as u32];
            let is_on = uv.min_element() >= 0.0 && uv.max_element() < 1.0 && layer.is_painted_at(slot, texel);
            is_on.then(|| mesh.corners(triangle).iter().copied().sum::<Vec3>() / 3.0)
        });
        let corners: Vec<_> = corners.collect();
        corners.iter().copied().sum::<Vec3>() / corners.len().max(1) as f32
    };
    let (before, text) = (flat(&window), middle(&window, 2));
    let version = window.opened().canvas.document.version();
    window.drag(door, door - vec2(60.0, 0.0));
    picture(&mut window, "2_moved");
    assert_eq!(window.panels().error, None);
    let moved = middle(&window, 2) - text;
    println!("the text moved by {moved:?}");
    assert!(moved.length() > 0.1);
    let shown = flat(&window);
    let on = |window: &Window, layer: usize| {
        let open = window.opened();
        let hover = open.hover.as_ref().expect("on the model");
        let slot = open.vehicle.mesh.group_of(hover.triangles[0]).slot.unwrap();
        let at = hover.uv.fract_gl() * glam::Vec2::from(open.vehicle.slots[slot].size.map(|side| side as f32));
        open.canvas.document.layers()[layer].is_painted_at(slot, [at.x as u32, at.y as u32])
    };
    for (layer, pos) in [(0, door), (1, door + vec2(0.0, 30.0))] {
        for (x, expected) in [(15.0, false), (-60.0, true)] {
            let pos = pos + vec2(x, 0.0);
            window.frame(vec![Event::PointerMoved(pos)]);
            window.frame(vec![]);
            assert_eq!(on(&window, layer), expected, "layer {layer} at {x}");
        }
    }
    window.key(Key::Enter, Modifiers::NONE);
    assert!(flat(&window) == shown && window.opened().canvas.document.version() == version + 1);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == before && middle(&window, 2) == text && chosen(&window) == [0, 1, 2]);

    // turned and grown by the numbers, and put back with Escape; grabbed at the text it moves too
    window.key(Key::T, Modifiers::NONE);
    window.frame(vec![]);
    window.change_transform(|placement| (placement.turn, placement.scale) = (0.4, 1.3));
    picture(&mut window, "3_turned");
    let lie = window.opened().canvas.document.layers()[2].object().unwrap().lie;
    assert!((lie.turn - 0.4).abs() < 0.05, "{lie:?}");
    window.key(Key::Escape, Modifiers::NONE);
    assert!(flat(&window) == before && window.opened().canvas.document.is_settled() && chosen(&window) == [0, 1, 2]);
    window.frame(vec![]);
    window.drag(door + vec2(-40.0, -30.0), door + vec2(-40.0, -50.0));
    assert!(window.opened().canvas.is_transforming() && flat(&window) != before);
    window.key(Key::Escape, Modifiers::NONE);
    assert!(flat(&window) == before);

    // with the text tool only texts move, and it says so
    window.key(Key::X, Modifiers::NONE);
    window.frame(vec![]);
    picture(&mut window, "4_text_tool");
    window.drag(door + vec2(-40.0, -30.0), door + vec2(-40.0, -50.0));
    assert!(window.panels().error.take().unwrap().contains("Transform tool"));
    assert!(flat(&window) == before && chosen(&window) == [0, 1, 2]);

    // hidden together, dragged together, merged into one, and brought back
    let tick = pos2(1041.0, row(&mut window, "Layer 2").y);
    window.click(tick);
    let shown = |window: &Window| window.opened().canvas.document.layers().iter().filter(|l| l.visible).count();
    assert_eq!(shown(&window), 0);
    window.click(tick);
    assert_eq!(shown(&window), 3);
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);
    window.change(Document::add_layer);
    click_layer(&mut window, "Layer 1", Modifiers::NONE);
    click_layer(&mut window, "TEXT", Modifiers::COMMAND);
    window.key(Key::B, Modifiers::NONE);
    window.key(Key::E, Modifiers::COMMAND);
    assert!(window.panels().error.take().unwrap().contains("between"));
    let (from, to) = (row(&mut window, "TEXT"), row(&mut window, "Layer 2"));
    window.drag(from, to);
    window.frame(vec![]);
    assert_eq!(
        (names(&window), chosen(&window)),
        (vec!["Layer 1", "TEXT", "Layer 2", "Layer 4"].into_iter().map(String::from).collect(), vec![0, 1])
    );
    let looks = flat(&window);
    window.click_label(icon::ARROW_LINE_DOWN);
    assert_eq!((names(&window).len(), chosen(&window), window.panels().error.clone()), (3, vec![0], None));
    assert!(flat(&window) == looks);
    window.key(Key::Z, Modifiers::COMMAND);

    // the last ones go after a question
    for name in ["Layer 2", "Layer 4"] {
        click_layer(&mut window, name, Modifiers::COMMAND);
    }
    assert_eq!(chosen(&window), [0, 1, 2, 3]);
    window.panels().effects_open = true;
    picture(&mut window, "5_all");
    window.panels().effects_open = false;
    window.key(Key::Delete, Modifiers::NONE);
    assert!(matches!(window.panels().dialog, Some(Dialog::DeleteLastLayer)));
    window.click_label("Cancel");
    assert_eq!(names(&window).len(), 4);
}

/// A click beside a text, a picture or moved paint lets go of it and changes nothing: on the model, beside it and in the
/// UV view. Pictures go to `%TEMP%\ArmaLiveryScratch\beside`.
#[test]
#[ignore = "reads the installed game"]
fn a_click_beside_a_box_only_lets_go() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("beside");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, empty, texture) = (pos2(494.0, 568.0), pos2(300.0, 300.0), pos2(1293.0, 305.0));
    let state = |window: &Window| {
        let document = &window.opened().canvas.document;
        (
            document.version(),
            document.layers().iter().map(|layer| layer.object().map(|object| object.lie)).collect::<Vec<_>>(),
        )
    };
    let holds = |window: &mut Window| {
        let panels = window.panels();
        panels.open.as_ref().unwrap().canvas.has_in_hand(&panels.tool)
    };
    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text.text = "TEXT".into();
    window.click(door);
    window.frame(vec![]);
    let placed = state(&window);
    assert!(placed.1.len() == 2 && holds(&mut window));

    for tool in [Key::X, Key::T] {
        for beside in [door + vec2(150.0, 0.0), empty, texture] {
            for end in [beside, beside + vec2(30.0, 20.0)] {
                window.key(tool, Modifiers::NONE);
                window.drag(beside, end);
                assert_eq!(
                    (state(&window), window.panels().error.clone()),
                    (placed.clone(), None),
                    "{tool:?} {beside:?}"
                );
                assert!(!holds(&mut window));
                // the same text again: by itself the click does not move it
                window.click(door);
                assert_eq!(state(&window), placed);
                assert!(holds(&mut window), "{tool:?} {beside:?}");
            }
        }
    }
    window.click(door + vec2(150.0, 0.0));
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("1_let_go.png"));
    // pressed and dragged at once it moves, and with Ctrl it comes to the pointer
    window.drag(door, door + vec2(0.0, 40.0));
    assert!(state(&window).1[1] != placed.1[1]);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(state(&window), placed);
    window.click_with(door + vec2(150.0, 0.0), Modifiers::COMMAND);
    let there = state(&window);
    assert!(there.1.len() == 2 && there.1[1] != placed.1[1]);
    window.key(Key::Z, Modifiers::COMMAND);

    // with nothing in hand the text tool places the next one, and several are let go together
    window.key(Key::X, Modifiers::NONE);
    window.click(empty);
    window.click(door + vec2(150.0, 0.0));
    assert_eq!(state(&window).1.len(), 3);
    window.click_with(door, Modifiers::SHIFT);
    assert_eq!(window.opened().canvas.document.chosen(), [1, 2]);
    let two = state(&window);
    window.click(empty);
    assert_eq!((state(&window), window.opened().canvas.document.chosen().len()), (two, 1));

    // paint in the box of the transform tool is put down where it is
    window.change(|document| document.select_layer(0));
    window.key(Key::B, Modifiers::NONE);
    let wheel = pos2(661.0, 690.0);
    window.drag(wheel, wheel + vec2(20.0, 0.0));
    window.key(Key::T, Modifiers::NONE);
    window.frame(vec![]);
    assert!(holds(&mut window));
    window.drag(wheel, wheel - vec2(60.0, 0.0));
    assert!(window.opened().canvas.is_transforming());
    let moved = flat(&window);
    window.click(empty);
    assert!(!window.opened().canvas.is_transforming() && !holds(&mut window) && flat(&window) == moved);
    window.frame(vec![]);
    window.click(wheel - vec2(50.0, 0.0));
    assert!(holds(&mut window) && flat(&window) == moved && window.panels().error.is_none());
}

/// Every menu closes by a click on a view, which does nothing else, and the keys work at once. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\menus`.
#[test]
#[ignore = "reads the installed game"]
fn a_click_on_a_view_closes_any_menu_and_nothing_else() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("menus");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, texture) = (pos2(494.0, 618.0), pos2(1293.0, 305.0));
    let look = |window: &Window| {
        let document = &window.opened().canvas.document;
        (document.version(), document.layers().len(), document.chosen(), document.selection().is_some())
    };
    let find = |window: &mut Window, label: &str| {
        window.frame(vec![]);
        let texts = window.screen.texts.borrow();
        let found = texts.iter().find(|(text, _)| text.starts_with(label));
        let all = || texts.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
        found.unwrap_or_else(|| panic!("there is no {label} in {:?}", all())).1
    };
    let check = |window: &mut Window, tool: Key, label: &str, open: &dyn Fn(&mut Window)| {
        for view in [door, texture] {
            window.key(tool, Modifiers::NONE);
            let kind = window.panels().tool.kind;
            open(window);
            window.frame(vec![]);
            let before = look(window);
            assert!(egui::Popup::is_any_open(&window.ctx), "{label} did not open");
            window.screen.save(&folder.join(format!("{}.png", label.trim().replace([':', ' ', '"'], "_"))));
            window.drag(view, view + vec2(15.0, 10.0));
            assert!(!egui::Popup::is_any_open(&window.ctx), "{label} is still open");
            assert_eq!((look(window), window.panels().tool.kind), (before, kind), "{label}");
            assert!(!window.ctx.egui_wants_keyboard_input(), "{label} keeps the keys");
            window.key(Key::G, Modifiers::NONE);
            assert_eq!(window.panels().tool.kind, Kind::Fill, "{label}: the keys");
        }
    };
    window.key(Key::X, Modifiers::NONE);
    window.click(door);
    let labels = ["File", "Van", "Show", "Parts", "View"];
    let more: Vec<_> = {
        window.frame(vec![]);
        let texts = window.screen.texts.borrow();
        let is_list = |text: &str| text.contains(" variants") || text.starts_with("Colour: ");
        texts.iter().map(|(text, _)| text.clone()).filter(|text| is_list(text)).collect()
    };
    println!("{more:?}");
    assert!(!more.is_empty());
    let all =
        labels.iter().map(|label| (Key::B, (*label).to_owned())).chain(more.into_iter().map(|label| (Key::B, label)));
    let of_tools = [(Key::B, "Round"), (Key::X, "Arial"), (Key::P, "Decals"), (Key::B, "Normal")];
    for (tool, label) in all.chain(of_tools.map(|(tool, label)| (tool, label.to_owned()))) {
        check(&mut window, tool, &label, &|window| {
            let at = find(window, &label).center();
            window.click(at);
        });
    }
    check(&mut window, Key::B, "a colour", &|window| {
        let at = find(window, "Colour").right_center() + vec2(25.0, 0.0);
        window.click(at);
    });
    check(&mut window, Key::X, "the menu of a layer", &|window| {
        let at = find(window, "Layer 1").center();
        window.click_button(PointerButton::Secondary, at, Modifiers::NONE);
    });
    // with the cursor in a field of a menu, and in one beside it
    check(&mut window, Key::B, "a search", &|window| {
        let at = find(window, "Van").center();
        window.click(at);
        (0..3).for_each(|_| window.frame(vec![]));
        assert!(window.ctx.egui_wants_keyboard_input(), "one can type at once");
    });

    // the window with the effects closes in the same way, and then the click after it paints
    window.key(Key::B, Modifiers::NONE);
    window.change(|document| document.select_layer(0));
    let before = look(&window);
    window.click_label("Effects...");
    (0..12).for_each(|_| window.frame(vec![]));
    assert!(window.panels().effects_open);
    window.click(door);
    assert!(!window.panels().effects_open && look(&window) == before);
    window.click(door);
    assert_eq!(look(&window).0, before.0 + 1);

    // a click on a view ends typing
    window.key(Key::X, Modifiers::NONE);
    window.change(|document| document.select_layer(1));
    let field = find(&mut window, "Text").center();
    window.click(field);
    println!("typing: {}", window.ctx.egui_wants_keyboard_input());
    window.click(pos2(300.0, 300.0));
    assert!(!window.ctx.egui_wants_keyboard_input());
    window.key(Key::B, Modifiers::NONE);
    assert_eq!((window.panels().tool.kind, window.panels().error.clone()), (Kind::Brush, None));
}

/// From the start screen to a model, and every tool's options, in a small and in a large window: all of it must fit.
/// Pictures go to `%TEMP%\ArmaLiveryScratch\layout`.
#[test]
#[ignore = "reads the installed game"]
fn everything_fits_in_the_window() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("layout");
    fs::create_dir_all(&folder).unwrap();
    for size in [[1280, 720], [1920, 1080]] {
        let data = folder.join(format!("data {}", size[0]));
        if data.exists() {
            fs::remove_dir_all(&data).unwrap(); // it would be offered to recover its autosaves
        }
        let mut window = Window::start(None, data, size);
        let picture = |window: &mut Window, name: &str| {
            (0..12).for_each(|_| window.frame(vec![]));
            window.screen.save(&folder.join(format!("{}_{name}.png", size[0])));
        };
        while window.app.panels().is_none() {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        picture(&mut window, "0_start");
        assert!(window.panels().open.is_none());
        window.click_label("New");
        picture(&mut window, "1_new");
        window.panels().search = "ghost hawk".into();
        window.frame(vec![]);
        window.click_label("Ghost Hawk"); // the family, which shows its variants
        picture(&mut window, "1_variants");
        window.click_row("B_Heli_Transport_01_F");
        window.wait();
        // the longest that the bar can be, but for the name
        window.panels().updates.found = Some(Release { version: "10.10.10".into(), notes: String::new() });
        assert_eq!(window.opened().vehicle.class, "B_Heli_Transport_01_F");
        picture(&mut window, "2_opened");

        // in one row over the views, which must not jump when another tool is chosen
        let fits = |window: &Window, tool: &str| {
            let texts = window.screen.texts.borrow();
            let (_, views) = texts.iter().find(|(text, _)| text == "3D").unwrap();
            assert!(views.top() < 70.0 + tabs::HEIGHT, "the options of {tool} take more than a row");
            let mut bar = texts.iter().filter(|(_, rect)| rect.bottom() < views.top());
            assert!(bar.all(|(_, rect)| rect.right() < size[0] as f32), "the options of {tool} are cut off");
        };
        for (key, name) in [
            (Key::B, "brush"),
            (Key::E, "eraser"),
            (Key::S, "clone"),
            (Key::G, "fill"),
            (Key::I, "eyedropper"),
            (Key::M, "select"),
            (Key::T, "transform"),
            (Key::X, "text"),
            (Key::P, "picture"),
        ] {
            window.key(key, Modifiers::NONE);
            window.panels().tool.select.shape = Shape::Colour;
            picture(&mut window, &format!("3_{name}"));
            fits(&window, name);
        }
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Triangle;
        picture(&mut window, "3_triangles");
        fits(&window, "triangles");
        window.key(Key::X, Modifiers::NONE);
        window.click(pos2(size[0] as f32 * 0.33, size[1] as f32 * 0.55 + tabs::HEIGHT / 2.0));
        assert_eq!(window.panels().error, None);
        assert_eq!(window.opened().canvas.document.layers().len(), 2);
        window.panels().effects_open = true;
        picture(&mut window, "4_text_placed");
        fits(&window, "a placed text");
        // the menu changes it at once and stays open, and all of it is a step to undo
        window.panels().effects_open = false;
        window.click_label("Spacing");
        let set = |window: &Window| {
            let layers = window.opened().canvas.document.layers();
            let Content::Text(text) = &layers[1].object().unwrap().content else { panic!("no text") };
            (text.typesetting, layers[1].object().unwrap().extent)
        };
        let usual = set(&window);
        window.click_label("Right");
        let aligned = set(&window);
        assert!(aligned.0.align == TextAlign::Right && aligned.1 == usual.1);
        picture(&mut window, "4_text_spacing");
        window.click_label("Reset");
        assert!(set(&window) == usual);
        window.key(Key::Escape, Modifiers::NONE);
        window.change_object(|object| {
            let Content::Text(text) = &mut object.content else { panic!("no text") };
            (text.typesetting.letter_spacing, text.typesetting.slant) = (0.4, 20.0);
        });
        assert!(set(&window).1.x > usual.1.x + 1.0);
        picture(&mut window, "4_text_spaced");
        window.key(Key::Z, Modifiers::COMMAND);
        assert!(set(&window) == usual);
        window.panels().effects_open = false;
        window.frame(vec![]);
        window.key(Key::P, Modifiers::NONE);
        window.panels().tool.hand = Hand::Another;
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 40, 20);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[90, 200, 120].repeat(800)).unwrap();
        let name = "A long name for a picture.png".into();
        window.panels().tool.placing.picture = Some(Picture { name, file: Arc::new(file) });
        window.click(pos2(size[0] as f32 * 0.33, size[1] as f32 * 0.55 + tabs::HEIGHT / 2.0));
        assert_eq!(window.panels().error, None);
        assert_eq!(window.opened().canvas.document.layers().len(), 3);
        picture(&mut window, "4_picture_placed");
        fits(&window, "a placed picture");
        window.key(Key::Z, Modifiers::COMMAND);
        window.key(Key::X, Modifiers::NONE);
        window.click_label("Show");
        picture(&mut window, "5_show");
        window.key(Key::Escape, Modifiers::NONE);
        window.click_label("UH-80 Ghost Hawk     ");
        picture(&mut window, "6_models");
        // it goes to a tab of its own, and the unsaved work stays
        window.panels().search = "hatchback".into();
        window.frame(vec![]);
        window.click_label("Hatchback");
        window.click_row("C_Hatchback_01_sport_F");
        window.wait();
        assert_eq!(window.opened().vehicle.class, "C_Hatchback_01_sport_F");
        assert_eq!(window.panels().tabs().count(), 2);
        picture(&mut window, "7_second_tab");
        window.panels().new_tab();
        picture(&mut window, "8_new_tab");
        window.panels().show_tab(0);
        assert_eq!(window.opened().vehicle.class, "B_Heli_Transport_01_F");
        assert!(window.opened().canvas.document.has_unsaved_changes());
        window.key(Key::X, Modifiers::NONE);
        window.change(|document| document.duplicate_layer());
        window.change(|document| document.choose_too(1));
        picture(&mut window, "9_two_chosen");
        fits(&window, "two texts");
    }
}

/// Changes a key, the mouse and the look, all of which must work at once and still be there after a new start, and deletes
/// the only layer. Pictures go to `%TEMP%\ArmaLiveryScratch\settings`.
#[test]
#[ignore = "reads the installed game"]
fn settings_work_at_once_and_are_kept() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("settings");
    fs::create_dir_all(&folder).unwrap();
    let (class, data) = ("B_GEN_Van_02_vehicle_F", folder.join("data"));
    if data.exists() {
        fs::remove_dir_all(&data).unwrap();
    }
    let mut window = Window::open_in(class, data.clone());
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    // windows are drawn last
    let place = |window: &Window, label: &str| {
        let texts = window.screen.texts.borrow();
        texts.iter().rev().find(|(text, _)| text == label).unwrap_or_else(|| panic!("there is no \"{label}\"")).1
    };
    // the key is in the same row as what it is for
    let click_key = |window: &mut Window, action: &str| {
        let row = place(window, action);
        let texts = window.screen.texts.borrow().clone();
        let found = |rect: &Rect| rect.left() > row.right() && (rect.center().y - row.center().y).abs() < 4.0;
        // the row may have others beside the window
        let keys = texts.iter().filter(|(_, rect)| found(rect)).map(|(_, rect)| *rect);
        window.click(keys.min_by(|a, b| a.left().total_cmp(&b.left())).unwrap().center());
    };

    // a taken key is refused, and does not do what it is for either; a free one is taken
    window.key(Key::Comma, Modifiers::COMMAND);
    window.click_label("Shortcuts");
    picture(&mut window, "1_shortcuts");
    click_key(&mut window, "Eyedropper");
    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![]);
    picture(&mut window, "2_refused");
    assert!(window.screen.texts.borrow().iter().any(|(text, _)| text.contains("B is taken by \"Brush\"")));
    click_key(&mut window, "Eyedropper");
    window.key(Key::E, Modifiers::COMMAND | Modifiers::ALT);
    window.frame(vec![]);
    picture(&mut window, "3_changed");
    assert_eq!(window.panels().tool.kind, Kind::Brush);
    window.key(Key::I, Modifiers::NONE);
    assert_eq!(window.panels().tool.kind, Kind::Brush, "its first key is free now");
    window.key(Key::E, Modifiers::COMMAND | Modifiers::ALT);
    assert_eq!(window.panels().tool.kind, Kind::Eyedropper);
    window.key(Key::B, Modifiers::NONE);

    window.click_label("Mouse and camera");
    window.frame(vec![]);
    window.click_label(&format!("As in Blender. {}", Buttons::Blender.describe()));
    picture(&mut window, "4_mouse");
    window.click_label("Appearance");
    window.frame(vec![]);
    picture(&mut window, "5_look");
    window.panels().settings.now.look.background = Some([90, 120, 150]);
    window.click_label("125%");
    window.panels().settings_window.is_open = false;
    window.frame(vec![]);
    picture(&mut window, "6_larger");
    assert_eq!(window.ctx.zoom_factor(), 1.25);
    window.panels().settings.now.look.scale = 1.0;
    window.frame(vec![]);

    let door = pos2(494.0, 568.0);
    for (dragged, modifiers, expected) in [
        (PointerButton::Secondary, Modifiers::NONE, (false, false)),
        (PointerButton::Middle, Modifiers::NONE, (true, true)),
        (PointerButton::Middle, Modifiers::SHIFT, (false, true)),
    ] {
        let button = |pos, pressed| Event::PointerButton { pos, button: dragged, pressed, modifiers };
        let before = window.opened().model_view.camera;
        window.frame(vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(door), button(door, true)]);
        window.frame(vec![Event::PointerMoved(door + vec2(60.0, 20.0))]);
        window.frame(vec![button(door + vec2(60.0, 20.0), false)]);
        let camera = window.opened().model_view.camera;
        let (turned, moved) = (camera.light_direction() != before.light_direction(), camera.eye() != before.eye());
        assert_eq!((turned, moved), expected, "{dragged:?} {modifiers:?}");
    }
    window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);

    // the only layer goes after a question, and undo brings it back
    window.key(Key::Num1, Modifiers::NONE);
    window.drag(door, pos2(661.0, 690.0));
    let painted = flat(&window);
    window.key(Key::Delete, Modifiers::NONE);
    assert!(matches!(window.panels().dialog, Some(Dialog::DeleteLastLayer)));
    picture(&mut window, "7_last_layer");
    window.click_label("Cancel");
    assert!(window.panels().dialog.is_none() && flat(&window) == painted);
    window.key(Key::Delete, Modifiers::NONE);
    (0..30).for_each(|_| window.frame(vec![])); // it fades in
    let answer = place(&window, "Delete");
    window.click(answer.center());
    assert!(!window.opened().canvas.document.is_painted(0) && window.opened().canvas.document.layers().len() == 1);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted);
    window.key(Key::N, Modifiers::COMMAND | Modifiers::SHIFT);
    window.key(Key::Delete, Modifiers::NONE);
    assert!(window.panels().dialog.is_none() && window.opened().canvas.document.layers().len() == 1);
    assert_eq!(window.panels().error, None);

    let kept = window.panels().settings.now.clone();
    drop(window);
    let mut window = Window::open_in(class, data.clone());
    assert_eq!(kept.mouse.buttons, Buttons::Blender);
    assert_eq!(window.panels().settings.now.shortcuts, kept.shortcuts);
    assert_eq!(window.panels().settings.now.mouse, kept.mouse);
    drop(window);
    fs::write(data.join("settings.json"), "{").unwrap();
    let mut window = Window::open_in(class, data.clone());
    assert!(window.panels().settings.problem.as_ref().is_some_and(|problem| problem.contains("damaged")));
    window.panels().dialog = None; // it offers to recover what the first window had not saved
    window.key(Key::Comma, Modifiers::COMMAND);
    window.click_label("Mouse and camera");
    window.frame(vec![]);
    window.click_label(&format!("As in Blender. {}", Buttons::Blender.describe()));
    assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("not kept")));
    assert_eq!(fs::read_to_string(data.join("settings.json")).unwrap(), "{");
}

/// A colour from a palette, a palette and a decal of the user's own, and the window for sharing them. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\community`.
#[test]
#[ignore = "reads the installed game"]
fn palettes_and_decals_are_used_and_shared() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("community");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("C_Van_02_vehicle_F");
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let place = |window: &Window, label: &str| {
        let texts = window.screen.texts.borrow();
        texts.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("there is no \"{label}\"")).1
    };
    window.frame(vec![]);
    let colour = place(&window, "Colour").right_center() + vec2(25.0, 0.0);
    window.click(colour);
    picture(&mut window, "1_palettes");
    let first = place(&window, "Dry steppe").left_bottom() + vec2(9.0, 14.0);
    window.click(first);
    assert_eq!(window.panels().tool.colour, [0xc9, 0xb0, 0x83]);
    window.click(place(&window, "Name of a new palette").center());
    window.frame(vec![Event::Text("Mine".into())]);
    window.click_label("New palette");
    (0..3).for_each(|_| window.frame(vec![]));
    window.click_label("Add colour");
    picture(&mut window, "2_own_palette");
    let data = window.panels().places.data.clone();
    let file = fs::read_to_string(data.join("palettes/mine.json")).unwrap();
    assert_eq!(file.matches("#c9b083").count(), 2, "{file}");
    window.click_label("Share");
    assert!(matches!(window.panels().dialog, Some(Dialog::Share(_))));
    picture(&mut window, "3_share");
    assert!(data.join("share/mine/community/palettes/mine.json").exists());
    window.click_label("Close");
    assert!(window.panels().dialog.is_none());

    window.key(Key::P, Modifiers::NONE);
    window.click_label("Decals");
    picture(&mut window, "4_decals");
    let decal = place(&window, "Your own").left_top() - vec2(-32.0, 50.0);
    window.click(decal);
    (0..3).for_each(|_| window.frame(vec![]));
    let chosen = window.panels().tool.placing.picture.clone().expect("a decal was chosen");
    assert!(!egui::Popup::is_any_open(&window.ctx));
    window.click(pos2(494.0, 568.0));
    assert_eq!(window.panels().error, None);
    assert_eq!(window.opened().canvas.document.layers().len(), 2);
    // another picture takes its place on the model, and is kept for the next time
    let mut other = Vec::new();
    let mut encoder = png::Encoder::new(&mut other, 40, 20);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[90, 200, 120].repeat(800)).unwrap();
    let other = Picture { name: "Green Bar.png".into(), file: Arc::new(other) };
    window.change_object(|object| object.content = Content::Picture(other.clone()));
    window.click_label("Decals");
    window.click_label("Keep the picture in use");
    picture(&mut window, "5_own_decal");
    assert_eq!(fs::read(data.join("decals/green-bar.png")).unwrap(), *other.file);
    window.click_label("Share");
    assert!(data.join("share/green-bar/community/decals/green-bar.png").exists());
    assert_ne!(chosen, other);
}

/// Alt+click on a layer's tick and the menu behind the right button. Pictures go to `%TEMP%\ArmaLiveryScratch\at_hand`.
#[test]
#[ignore = "reads the installed game"]
fn layers_are_shown_alone_and_have_a_menu() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("at_hand");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let door = pos2(494.0, 568.0);
    window.drag(door, pos2(661.0, 690.0));
    (0..2).for_each(|_| window.change(Document::add_layer));
    window.change(|document| document.set_visible(&[1], false));
    let shown =
        |window: &Window| window.opened().canvas.document.layers().iter().map(|l| l.visible).collect::<Vec<_>>();
    let names =
        |window: &Window| window.opened().canvas.document.layers().iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let row = |window: &mut Window, name: &str| {
        window.frame(vec![]);
        window.screen.texts.borrow().iter().find(|(text, _)| text == name).unwrap().1.left_center() + vec2(10.0, 0.0)
    };
    let tick = |window: &mut Window, modifiers| {
        let at = pos2(1041.0, row(window, "Layer 1").y);
        window.frame(vec![Event::ModifiersChanged(modifiers)]);
        window.click_with(at, modifiers);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    };
    let version = window.opened().canvas.document.version();
    tick(&mut window, Modifiers::ALT);
    assert_eq!(shown(&window), [true, false, false]);
    tick(&mut window, Modifiers::ALT);
    assert_eq!((shown(&window), window.opened().canvas.document.version()), (vec![true, false, true], version + 2));
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(shown(&window), [true, false, false]);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(shown(&window), [true, false, true]);

    let choose = |window: &mut Window, layer: &str, command: &str| {
        let at = row(window, layer);
        window.click_button(PointerButton::Secondary, at, Modifiers::NONE);
        window.frame(vec![]);
        // the menu is drawn last, and the buttons over the list have the same names
        let texts = window.screen.texts.borrow().clone();
        let found = texts.iter().rev().find(|(text, _)| text == command).unwrap_or_else(|| panic!("no {command}"));
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join("layer_menu.png"));
        window.click(found.1.center());
        assert!(!egui::Popup::is_any_open(&window.ctx));
    };
    choose(&mut window, "Layer 1", "Duplicate");
    assert_eq!(names(&window), ["Layer 1", "Layer 1 copy", "Layer 2", "Layer 3"]);
    choose(&mut window, "Layer 1 copy", "Clear");
    let empty = |window: &Window| -> Vec<bool> {
        window.opened().canvas.document.layers().iter().map(|layer| layer.is_empty()).collect()
    };
    assert_eq!(empty(&window), [false, true, true, true]);
    choose(&mut window, "Layer 1 copy", "Merge down");
    assert_eq!(names(&window), ["Layer 1", "Layer 2", "Layer 3"]);
    choose(&mut window, "Layer 2", "Merge down"); // it is hidden, so that is grey
    assert_eq!(names(&window).len(), 3);
    window.click(pos2(1200.0, 932.0)); // which leaves the menu open, and this closes it
    assert!(!egui::Popup::is_any_open(&window.ctx));
    choose(&mut window, "Layer 3", "Rename");
    window.frame(vec![]);
    window.key(Key::A, Modifiers::COMMAND);
    window.frame(vec![Event::Text("Stripes".into())]);
    window.key(Key::Enter, Modifiers::NONE);
    window.frame(vec![]);
    assert_eq!(names(&window), ["Layer 1", "Layer 2", "Stripes"]);
    choose(&mut window, "Stripes", "Delete layer");
    choose(&mut window, "Layer 2", "Delete layer");
    assert_eq!(names(&window), ["Layer 1"]);
    choose(&mut window, "Layer 1", "Delete layer");
    assert!(matches!(window.panels().dialog, Some(Dialog::DeleteLastLayer)));
    assert_eq!(window.panels().error, None);
    window.click_label("Cancel");

    // with something selected, only the paint in it goes, and no layer
    let painted = flat(&window);
    let slot = window.opened().slot;
    window.key(Key::M, Modifiers::NONE);
    window.drag(door - vec2(20.0, 40.0), door + vec2(60.0, 60.0));
    assert!(window.opened().canvas.document.selection().is_some());
    window.key(Key::Delete, Modifiers::NONE);
    window.frame(vec![]);
    window.screen.save(&folder.join("deleted_selected.png"));
    assert!(window.panels().dialog.is_none() && names(&window) == ["Layer 1"]);
    assert!(window.opened().canvas.document.is_painted(slot), "the rest of the line stays");
    let rest = flat(&window);
    assert!(rest != painted);
    window.change(Document::add_layer);
    window.key(Key::Delete, Modifiers::NONE);
    assert!(window.panels().error.take().unwrap().contains("no paint on what is chosen"));
    (0..2).for_each(|_| window.key(Key::Z, Modifiers::COMMAND));
    assert!(flat(&window) == painted);
    choose(&mut window, "Layer 1", "Delete selected paint");
    assert!(flat(&window) == rest && window.panels().error.is_none());
    window.key(Key::Z, Modifiers::COMMAND);
    window.click_label(icon::TRASH);
    assert!(flat(&window) == rest);
    choose(&mut window, "Layer 1", "Delete layer");
    assert!(matches!(window.panels().dialog, Some(Dialog::DeleteLastLayer)));
    window.click_label("Cancel");
    window.key(Key::D, Modifiers::COMMAND);
    window.key(Key::Delete, Modifiers::NONE);
    assert!(matches!(window.panels().dialog, Some(Dialog::DeleteLastLayer)));
}

/// Alt and the right button change the brush in both views and do not move them.
#[test]
#[ignore = "reads the installed game"]
fn a_drag_changes_the_size_of_the_brush() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("at_hand");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let drag = |window: &mut Window, from: Pos2, by: f32, modifiers: Modifiers| {
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers };
        window.frame(vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(from)]);
        window.frame(vec![button(from, true)]);
        (1..=10).for_each(|step| {
            window.frame(vec![Event::PointerMoved(from + vec2(by * step as f32 / 10.0, 0.0))]);
        });
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]); // it goes on without the key
        window.screen.save(&folder.join("brush_size.png"));
        window.frame(vec![button(from + vec2(by, 0.0), false)]);
    };
    let (door, texture) = (pos2(494.0, 568.0), pos2(1293.0, 305.0));
    for buttons in [Buttons::RightOrbits, Buttons::MiddleOrbits, Buttons::Blender] {
        window.panels().settings.now.mouse.buttons = buttons;
        for place in [door, texture] {
            let (camera, slot) = (window.opened().model_view.camera, window.opened().slot);
            let before = window.panels().tool.brush.size;
            drag(&mut window, place, 70.0, Modifiers::ALT);
            let larger = window.panels().tool.brush.size;
            assert!((1.7..2.2).contains(&(larger / before)), "{before} to {larger}");
            drag(&mut window, place, -70.0, Modifiers::ALT);
            assert!((window.panels().tool.brush.size / before - 1.0).abs() < 0.15);
            assert_eq!((window.opened().model_view.camera, window.opened().slot), (camera, slot));
        }
    }
    window.panels().settings.now.mouse.buttons = Buttons::RightOrbits;
    let (camera, size) = (window.opened().model_view.camera, window.panels().tool.brush.size);
    drag(&mut window, door, 70.0, Modifiers::NONE);
    assert_ne!(window.opened().model_view.camera, camera);
    let camera = window.opened().model_view.camera;
    window.panels().tool.kind = Kind::Fill; // which has no size
    drag(&mut window, door, 70.0, Modifiers::ALT);
    assert_ne!(window.opened().model_view.camera, camera);
    assert_eq!(window.panels().tool.brush.size, size);
    window.panels().tool.kind = Kind::Brush;
    window.panels().tool.resize(1e6);
    assert_eq!(window.panels().tool.brush.size, 5.0);
    assert!(!window.opened().canvas.document.has_unsaved_changes(), "nothing was painted");
}

/// Projects and pictures dropped onto the window, and what is at hand after the next start. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\at_hand`.
#[test]
#[ignore = "reads the installed game"]
fn what_was_used_is_at_hand_the_next_time() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("at_hand");
    fs::create_dir_all(&folder).unwrap();
    let data = folder.join("data");
    if data.exists() {
        fs::remove_dir_all(&data).unwrap();
    }
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let start = |data: &Path| {
        let mut window = Window::start(None, data.to_owned(), SIZE);
        while window.app.panels().is_none() {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        window
    };
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 40, 20);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[90, 200, 120].repeat(800)).unwrap();
    let (mark, broken) = (folder.join("Mark.PNG"), folder.join("broken.png"));
    fs::write(&mark, &png).unwrap();
    fs::write(&broken, "no picture").unwrap();

    let mut window = start(&data);
    window.drop_files(&[&mark]);
    assert!(window.panels().error.as_ref().unwrap().contains("first"), "there is nothing to put it on");
    let class = "B_GEN_Van_02_vehicle_F";
    let ctx = window.ctx.clone();
    window.panels().request(&ctx, Next::OpenClass(class.into()));
    window.wait();
    assert!(window.panels().remembered.now.painted.is_empty(), "it was only looked at");
    let door = pos2(494.0, 568.0);
    window.panels().tool.colour = [10, 20, 30];
    window.drag(door, pos2(661.0, 690.0));
    window.key(Key::G, Modifiers::NONE);
    window.panels().tool.colour = [40, 50, 60];
    window.click(door);
    window.key(Key::B, Modifiers::NONE);

    // a picture that is dropped twice is there twice
    for count in [2, 3] {
        window.drop_files(&[&mark]);
        assert_eq!((window.panels().error.clone(), window.panels().tool.kind), (None, Kind::Picture));
        window.click(door);
        assert_eq!(window.panels().error, None);
        assert_eq!(window.opened().canvas.document.layers().len(), count);
    }
    let clip = folder.join("clip.webm");
    for (files, expected) in [
        (vec![&broken], "broken.png"),
        (vec![&mark, &broken], "one file"),
        (vec![&data], "neither"),
        (vec![&clip], "not videos"),
    ] {
        window.drop_files(&files.into_iter().map(PathBuf::as_path).collect::<Vec<_>>());
        assert!(window.panels().error.as_ref().unwrap().contains(expected), "{expected}");
    }
    window.panels().error = None;

    let (first, second) = (folder.join("First van.armalivery"), folder.join("Second van.armapaint"));
    for path in [&second, &first] {
        window.panels().save_to(&ctx, path.clone(), None);
        window.wait();
    }
    window.change(Document::add_layer);
    window.drop_files(&[&second]);
    window.wait();
    assert_eq!(window.opened().project.as_ref(), Some(&second));
    assert_eq!(window.opened().canvas.document.layers().len(), 3);
    window.drop_files(&[&first]);
    assert!(window.panels().busy.is_none(), "it is open already");
    assert_eq!(window.opened().canvas.document.layers().len(), 4);
    window.panels().show_tab(1);

    window.key(Key::B, Modifiers::NONE);
    window.frame(vec![]);
    let place = |window: &Window, label: &str| {
        let texts = window.screen.texts.borrow();
        texts.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("there is no \"{label}\"")).1
    };
    window.click(place(&window, "Colour").right_center() + vec2(25.0, 0.0));
    picture(&mut window, "1_colours");
    window.click(place(&window, "Used last").left_bottom() + vec2(9.0 + 20.0, 14.0));
    assert_eq!(window.panels().tool.colour, [10, 20, 30]);
    window.click(door); // closes the menu
    window.frame(vec![]);
    let colours = |window: &mut Window| window.panels().remembered.now.colours.iter().map(|c| c.0).collect::<Vec<_>>();
    assert_eq!(colours(&mut window), [[10, 20, 30], [40, 50, 60]]);
    drop(window);

    fs::remove_file(&second).unwrap();
    let mut window = start(&data);
    assert_eq!(window.panels().recent_projects, std::slice::from_ref(&first));
    picture(&mut window, "2_start");
    window.click_label("New");
    picture(&mut window, "3_list");
    assert!(place(&window, "Painted last").top() < place(&window, "All").top() + 200.0);
    // the star of the one that was painted
    let details = place(&window, &format!("{class}   Gendarmerie"));
    let star = pos2(SIZE[0] as f32 / 2.0 + 380.0 * 0.7 - 20.0, details.top());
    window.click(star);
    assert_eq!(window.panels().remembered.now.favourites, [class]);
    assert!(window.panels().busy.is_none(), "a star opens nothing");
    picture(&mut window, "4_favourite");
    assert!(place(&window, "Favourites").top() < place(&window, "Painted last").top());
    window.click_label("Back");
    window.click_label("First van");
    window.wait();
    assert_eq!(window.opened().project.as_ref(), Some(&first));
    drop(window);

    // one that goes while the start screen is shown
    let mut window = start(&data);
    assert_eq!(window.panels().remembered.now.favourites, [class]);
    fs::remove_file(&first).unwrap();
    window.click_label("First van");
    while window.panels().busy.is_some() {
        window.frame(vec![]);
    }
    assert!(window.panels().error.is_some() && window.panels().recent_projects.is_empty());
    drop(window);
    fs::write(data.join("remembered.json"), "{").unwrap();
    let mut window = start(&data);
    assert!(window.panels().error.as_ref().unwrap().contains("remembered.json"));
    window.panels().toggle_favourite(class);
    assert!(window.panels().error.as_ref().unwrap().contains("not kept"));
    assert_eq!(fs::read_to_string(data.join("remembered.json")).unwrap(), "{");
}

/// After a crash a report is offered, and it holds the log of what was done. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\report`.
#[test]
#[ignore = "reads the installed game"]
fn a_crash_can_be_reported() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("report");
    fs::create_dir_all(&folder).unwrap();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let data = window.panels().places.data.clone();
    window.drag(pos2(494.0, 568.0), pos2(661.0, 690.0));
    window.key(Key::G, Modifiers::NONE);
    window.panels().error = Some("the paint has run out".into());
    window.frame(vec![]);
    drop(window); // which leaves its autosave
    crate::log::write_crash(&data, "the brush broke").unwrap();

    let start = |data: &Path| {
        let mut window = Window::start(None, data.to_owned(), SIZE);
        while window.app.panels().is_none() {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        window
    };
    let mut window = start(&data);
    assert!(matches!(window.panels().dialog, Some(Dialog::Recover(..))));
    picture(&mut window, "1_offer");
    // the one in the question, not the one behind it
    let texts = window.screen.texts.borrow().clone();
    window.click(texts.iter().rev().find(|(text, _)| text == "Report a problem...").unwrap().1.center());
    assert!(matches!(window.panels().dialog, Some(Dialog::Report(..))));
    picture(&mut window, "2_preview");
    window.click_label("log_before.txt");
    picture(&mut window, "3_log");
    window.click_label("Make the zip");
    picture(&mut window, "4_written");
    window.click_label("Close");
    assert!(matches!(window.panels().dialog, Some(Dialog::Recover(..))), "the painting is still offered");
    window.panels().dialog = None;

    let zip = fs::File::open(data.join("reports/ArmaLivery_report.zip")).unwrap();
    let mut zip = zip::ZipArchive::new(zip).unwrap();
    let mut read = |name: &str| {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut text).unwrap();
        text
    };
    let (about, before) = (read("about.txt"), read("log_before.txt"));
    println!("{about}\n{before}");
    assert!(about.contains("Windows 1") && about.contains("Graphics: ") && about.contains("Open: nothing"));
    for expected in [
        "Opening B_GEN_Van_02_vehicle_F",
        "Opened B_GEN_Van_02_vehicle_F: slots",
        "Change 1, on layer 1 of 1",
        "Key for Fill",
        "ERROR the paint has run out",
        "CRASH the brush broke",
    ] {
        assert!(before.contains(expected), "{expected}");
    }
    let user = std::env::var("USERNAME").unwrap().to_lowercase();
    assert!(![about, before].iter().any(|text| text.to_lowercase().contains(&user)));
    drop(window);

    // without anything to recover there is only the report
    fs::remove_dir_all(data.join("autosave")).unwrap();
    crate::log::write_crash(&data, "the brush broke again").unwrap();
    let mut window = start(&data);
    assert!(matches!(window.panels().dialog, Some(Dialog::Crashed)));
    picture(&mut window, "5_only_a_report");
    window.click_label("Not now");
    assert!(window.panels().dialog.is_none());
    drop(window);
    let mut window = start(&data);
    assert!(window.panels().dialog.is_none(), "it is only offered once");
}

/// One text over the edge between two textures of the Ghost Hawk.
#[test]
#[ignore = "reads the installed game"]
fn a_text_crosses_two_slots() {
    let mut window = Window::open("B_Heli_Transport_01_F");
    window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Right);
    window.frame(vec![]);
    let vanilla = flat(&window);
    window.panels().tool.placing.text.text = "AIR AMBULANCE".into();
    window.panels().tool.placing.text_size = 0.35;
    window.key(Key::X, Modifiers::NONE);
    window.click(pos2(544.0, 560.0));
    assert_eq!(window.panels().error, None);
    (0..3).for_each(|_| window.frame(vec![]));
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("placing");
    fs::create_dir_all(&folder).unwrap();
    window.screen.save(&folder.join("two_slots.png"));
    let after = flat(&window);
    let changed = |slot: usize| vanilla[slot].iter().zip(&after[slot]).filter(|(a, b)| a != b).count();
    println!("texels of the first two slots: {} and {}", changed(0), changed(1));
    assert!(changed(0) > 500 && changed(1) > 500);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == vanilla);
}

/// Pictures for `docs/media`, drawn off screen with made-up liveries. They go to `%TEMP%\ArmaLiveryScratch\media`: look at
/// each before it is copied. The numbered pictures are the frames of more GIFs, for a program such as ffmpeg.
#[test]
#[ignore = "reads the installed game"]
fn draws_the_pictures_for_the_readme() {
    const SIZE: [u32; 2] = [1440, 842];
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("media");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(folder.join("decal")).unwrap();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{name}.png")));
    };
    let look_from = |window: &mut Window, view, zoom: f32| {
        let open = window.panels().open.as_mut().unwrap();
        let (min, max) = (open.vehicle.mesh.min, open.vehicle.mesh.max);
        open.model_view.camera.look_from(view);
        let (middle, half) = ((min + max) / 2.0, (max - min) / 2.0 / zoom);
        open.model_view.camera.frame(middle - half, middle + half);
        window.frame(vec![]);
    };
    // every frame of a drag
    let film = |window: &mut Window, name: &str, path: &[Pos2]| {
        let press = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        window.frame(vec![Event::PointerMoved(path[0])]);
        window.frame(vec![press(path[0], true)]);
        for (number, pos) in path.iter().enumerate() {
            window.frame(vec![Event::PointerMoved(*pos)]);
            window.screen.save(&folder.join(name).join(format!("{number:03}.png")));
        }
        window.frame(vec![press(path[path.len() - 1], false)]);
        window.frame(vec![]);
        window.screen.save(&folder.join(name).join(format!("{:03}.png", path.len())));
    };
    let mut window = Window::start(None, folder.join("data"), SIZE);
    while window.app.panels().is_none() {
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let ctx = window.ctx.clone();
    let open = |window: &mut Window, class: &str| {
        window.panels().open = None;
        window.panels().request(&ctx, Next::OpenClass(class.into()));
        window.wait();
    };
    let brush = |window: &mut Window, colour, size, tip| {
        window.key(Key::B, Modifiers::NONE);
        let panels = window.panels();
        let settings = BrushSettings { tip, size, ..BrushSettings::default() };
        panels.brushes.take(&mut panels.tool, settings).unwrap();
        (panels.tool.colour, panels.tool.mirror) = (colour, true);
    };
    let new_layer = |window: &mut Window, name: &str, blend| {
        window.change(|document| {
            document.add_layer();
            document.change_layer(document.active(), |layer| (layer.name, layer.blend) = (name.into(), blend));
        });
    };
    let line = |from: Pos2, to: Pos2, frames: usize, wave: f32| -> Vec<Pos2> {
        let share = |i| i as f32 / (frames - 1) as f32;
        (0..frames).map(|i| from.lerp(to, share(i)) + vec2(0.0, wave * (share(i) * 6.0).sin())).collect()
    };
    let (white, navy) = ([240, 240, 235], [20, 45, 90]);
    // a star in a ring
    let star = {
        let pixel = |i: i32| {
            let (x, y) = ((i % 400 - 200) as f32 / 200.0, (i / 400 - 200) as f32 / 200.0);
            let (radius, turn) = (x.hypot(y), (x.atan2(-y) / std::f32::consts::TAU * 5.0).rem_euclid(1.0) - 0.5);
            let tip = 1.0 - 2.0 * turn.abs();
            match radius {
                1.0.. => [0; 4],
                0.86.. => [240, 240, 235, 255],
                _ if radius < 0.3 / (0.3 + tip * 0.62) * 0.75 => [250, 200, 40, 255],
                _ => [20, 45, 90, 255],
            }
        };
        let pixels: Vec<_> = (0..400 * 400).flat_map(pixel).collect();
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 400, 400);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        Picture { name: "star.png".into(), file: Arc::new(file) }
    };

    open(&mut window, "C_Van_02_vehicle_F");
    look_from(&mut window, View::Right, 1.4);
    new_layer(&mut window, "Navy stripe", Blend::Normal);
    brush(&mut window, navy, 0.3, TipName::Round);
    window.drag_along(&line(pos2(120.0, 512.0), pos2(890.0, 512.0), 60, 18.0));
    new_layer(&mut window, "Chalk line", Blend::Normal);
    brush(&mut window, white, 0.07, TipName::BuiltIn(BuiltIn::Chalk));
    let chalk = line(pos2(120.0, 474.0), pos2(650.0, 474.0), 40, 14.0);
    window.drag_along(&chalk);
    look_from(&mut window, View::FrontCorner, 1.25);
    window.frame(vec![Event::PointerMoved(pos2(400.0, 502.0))]);
    picture(&mut window, "painting");
    look_from(&mut window, View::Right, 1.4);
    window.panels().tool.placing.picture = Some(star);
    window.panels().tool.placing.picture_size = 0.75;
    window.panels().tool.placing.both_sides = true;
    window.key(Key::P, Modifiers::NONE);
    window.click(pos2(230.0, 432.0));
    window.change(|document| {
        document.change_layer(document.active(), |layer| {
            layer.effects.shadow = Some(ShadowEffect::default());
        });
    });
    film(&mut window, "decal", &line(pos2(230.0, 432.0), pos2(600.0, 417.0), 45, 0.0));
    assert_eq!(window.panels().error, None);
    look_from(&mut window, View::FrontCorner, 1.0);
    window.panels().gif_to(&ctx, folder.join("turntable.gif"));
    window.wait();
    window.panels().dialog = None; // it says where the GIF is, and nothing can be painted meanwhile

    open(&mut window, "I_Heli_Transport_02_F");
    look_from(&mut window, View::Right, 2.8);
    new_layer(&mut window, "White", Blend::Normal);
    brush(&mut window, white, 2.5, TipName::Round);
    for y in [400.0, 460.0, 520.0] {
        window.drag_along(&line(pos2(110.0, y), pos2(915.0, y), 30, 0.0));
    }
    new_layer(&mut window, "Navy", Blend::Normal);
    brush(&mut window, navy, 1.2, TipName::Round);
    window.drag_along(&line(pos2(110.0, 592.0), pos2(915.0, 592.0), 40, 0.0));
    window.key(Key::P, Modifiers::NONE);
    window.panels().tool.placing.picture_size = 0.9;
    window.click(pos2(310.0, 517.0));
    window.panels().tool.placing.text = Text {
        text: "SKYLINE AIR".into(),
        font: "Arial".into(),
        bold: true,
        italic: true,
        colour: [235, 120, 20],
        typesetting: Typesetting { letter_spacing: 0.15, ..Default::default() },
    };
    window.panels().tool.placing.text_size = 0.4;
    window.key(Key::X, Modifiers::NONE);
    window.click(pos2(695.0, 521.0));
    window.change(|document| {
        document.change_layer(document.active(), |layer| {
            layer.effects.outline = Some(OutlineEffect { colour: navy, width: 0.03 });
            layer.effects.shadow = Some(ShadowEffect { distance: 0.05, ..Default::default() });
        });
    });
    assert_eq!(window.panels().error, None);
    window.frame(vec![Event::PointerGone]);
    picture(&mut window, "helicopter");

    open(&mut window, "U_B_CombatUniform_mcam");
    look_from(&mut window, View::Front, 1.4);
    new_layer(&mut window, "Dye", Blend::Multiply);
    window.key(Key::G, Modifiers::NONE);
    window.panels().tool.colour = [70, 130, 190];
    window.click(pos2(480.0, 282.0));
    new_layer(&mut window, "Chalk stripes", Blend::Normal);
    brush(&mut window, white, 0.05, TipName::BuiltIn(BuiltIn::Chalk));
    for y in [225.0, 262.0] {
        window.drag_along(&line(pos2(445.0, y), pos2(575.0, y), 12, 0.0));
    }
    picture(&mut window, "uniform");

    // metallic paint, with other finishes over it
    open(&mut window, "O_Heli_Light_02_unarmed_F");
    look_from(&mut window, View::Right, 2.0);
    let finish_of = |name: &str| Finish::ALL.into_iter().find(|(known, _)| *known == name).unwrap().1;
    let finished = |window: &mut Window, finish| {
        window.change(|document| document.change_layer(document.active(), |layer| layer.finish = Some(finish)));
    };
    new_layer(&mut window, "Blue", Blend::Normal);
    window.key(Key::G, Modifiers::NONE);
    window.panels().tool.colour = [0, 62, 130];
    window.click_label("Fill whole slot");
    window.change(|document| {
        let key = document.slots()[0].origin.key.clone();
        materials::choose(document, &key, made_of(Preset::Metallic([170, 210, 255])));
    });
    let blue = window.opened().canvas.document.active();
    new_layer(&mut window, "Matte black", Blend::Normal);
    brush(&mut window, [22, 22, 24], 0.9, TipName::Round);
    for y in [565.0, 608.0] {
        window.drag_along(&line(pos2(110.0, y), pos2(890.0, y), 60, 0.0));
    }
    finished(&mut window, finish_of("Matte"));
    new_layer(&mut window, "Gloss orange", Blend::Normal);
    brush(&mut window, [240, 110, 15], 0.12, TipName::Round);
    window.drag_along(&line(pos2(110.0, 538.0), pos2(890.0, 538.0), 60, 0.0));
    finished(&mut window, finish_of("Gloss"));
    new_layer(&mut window, "Chrome stripe", Blend::Normal);
    brush(&mut window, [225, 228, 232], 0.3, TipName::Round);
    window.drag_along(&line(pos2(110.0, 478.0), pos2(890.0, 478.0), 60, 0.0));
    finished(&mut window, finish_of("Chrome"));
    assert_eq!(window.panels().error, None);
    window.click_label("Material");
    look_from(&mut window, View::FrontCorner, 2.3);
    window.panels().open.as_mut().unwrap().model_view.camera.orbit(glam::Vec2::new(-35.0, -22.0));
    window.click_label("Whole slot: Metallic paint");
    window.frame(vec![Event::PointerGone]);
    picture(&mut window, "materials");

    // the finish of the body is changed while the light goes to and fro
    window.click_label("This layer");
    window.change(|document| document.select_layer(blue));
    window.click_label("Materials");
    window.frame(vec![Event::PointerGone]);
    (0..12).for_each(|_| window.frame(vec![]));
    fs::create_dir_all(folder.join("finishes")).unwrap();
    let finishes = ["Matte", "Gloss", "Polished", "Chrome"];
    for number in 0..finishes.len() * 30 {
        if number % 30 == 0 {
            finished(&mut window, finish_of(finishes[number / 30]));
        }
        let share = number as f32 / 60.0;
        window.panels().display.sun.turn = 110.0 + 60.0 * (share * std::f32::consts::TAU).sin();
        (0..2).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join("finishes").join(format!("{number:03}.png")));
    }
    assert_eq!(window.panels().error, None);
}

/// How many of the texels that differ are on parts that face to the right, to the left, and neither.
fn facings(window: &Window, before: &[Vec<Pixel>], after: &[Vec<Pixel>]) -> [usize; 3] {
    let mut out = [0; 3];
    let opened = window.opened();
    let display = &Display { parts: opened.vehicle.rig.start(), ..Default::default() };
    for (slot, (before, after)) in before.iter().zip(after).enumerate() {
        let [width, _] = opened.vehicle.slots[slot].size;
        let changed: Vec<_> = (0..before.len()).filter(|&i| before[i] != after[i]).collect();
        for texel in changed.iter().step_by((changed.len() / 200).max(1)) {
            let at = glam::Vec2::new((texel % width as usize) as f32 + 0.5, (texel / width as usize) as f32 + 0.5);
            let uv = at / glam::Vec2::from(opened.vehicle.slots[slot].size.map(|side| side as f32));
            let share = changed.len().div_ceil(200);
            for triangle in opened.vehicle.shown_at(slot, uv, display) {
                let x = opened.vehicle.mesh.normal(triangle).x;
                out[if x > 0.1 {
                    0
                } else if x < -0.1 {
                    1
                } else {
                    2
                }] += share;
            }
        }
    }
    out
}

/// What each slot looks like with all layers.
fn flat(window: &Window) -> Vec<Vec<Pixel>> {
    let document = &window.opened().canvas.document;
    (0..document.slots().len()).map(|slot| document.flatten(slot)).collect::<Vec<_>>()
}

/// Prints the families and their colours, for judging them by eye.
#[test]
#[ignore = "reads the installed game"]
fn classes_whose_first_texture_is_laid_out_alike_are_a_family() {
    let catalogue = catalogue();
    let mut seen = BTreeSet::new();
    for family in &catalogue.families {
        for &member in &family.members {
            let object = &catalogue.objects[member];
            assert!(object.is_listed && seen.insert(member), "{} is in two families", object.class);
        }
        let colours: Vec<_> = family.colours.iter().filter(|colour| !colour.members.is_empty()).collect();
        assert_eq!(colours.iter().map(|colour| colour.members.len()).sum::<usize>(), family.members.len());
        let names: BTreeSet<_> = colours.iter().map(|colour| colour.name.as_str()).collect();
        assert!(names.len() == colours.len() && !names.contains(""), "{}: {names:?}", family.name);
        if family.members.len() > 1 {
            println!("{} ({:?})", family.name, catalogue.objects[family.members[0]].category);
        }
        for colour in colours.iter().filter(|_| family.members.len() > 1) {
            let classes: Vec<_> = colour.members.iter().map(|&m| catalogue.objects[m].class.as_str()).collect();
            println!("    {}: {}", colour.name, classes.join(" "));
        }
    }
    assert_eq!(seen.len(), catalogue.objects.iter().filter(|object| object.is_listed).count());
    for object in &catalogue.objects {
        let keys = catalogue.slot_keys(object);
        assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), keys.len(), "{}: {keys:?}", object.class);
        // paint must not go from one slot of a class to another
        let layouts: Vec<_> = keys.iter().filter_map(|key| catalogue.layouts.of(object.category, key)).collect();
        assert_eq!(layouts.iter().collect::<BTreeSet<_>>().len(), layouts.len(), "{}: {keys:?}", object.class);
    }
    for category in Subject::ALL.iter().flat_map(|(subject, _)| subject.categories().iter().copied()) {
        let listed = catalogue.families.iter().filter(|family| {
            family.members.first().is_some_and(|&member| catalogue.objects[member].category == category)
        });
        let lines: Vec<_> = listed.collect();
        let classes: usize = lines.iter().map(|family| family.members.len()).sum();
        let images: usize = lines.iter().map(|family| family.colour_count()).sum();
        println!("{category:?}: {classes} classes, {images} first textures, {} families", lines.len());
    }

    let family = |class: &str| &catalogue.families[catalogue.object(class).unwrap().family];
    let classes = |class: &str| -> BTreeSet<String> {
        catalogue.variants(catalogue.object(class).unwrap()).map(|object| object.class.clone()).collect()
    };
    let trucks = classes("B_Truck_01_transport_F");
    for kind in ["covered", "mover", "box", "Repair", "ammo", "fuel", "medical"] {
        assert!(trucks.contains(&format!("B_Truck_01_{kind}_F")), "{kind} is not in {trucks:?}");
    }
    assert!(classes("B_T_Truck_01_transport_F").is_disjoint(&trucks), "another colour");
    assert_eq!(family("B_Truck_01_fuel_F").name, "HEMTT");
    for (a, b, colours) in [
        ("B_Truck_01_fuel_F", "B_T_Truck_01_covered_F", 2),
        ("O_Heli_Light_02_dynamicLoadout_F", "O_Heli_Light_02_unarmed_F", 2),
        ("B_Heli_Transport_03_F", "B_Heli_Transport_03_unarmed_F", 2),
        ("B_Heli_Transport_01_F", "B_CTRG_Heli_Transport_01_sand_F", 3),
        ("B_Heli_Light_01_F", "C_Heli_Light_01_civil_F", 3),
        ("C_Offroad_01_F", "B_G_Offroad_01_repair_F", 7),
        ("C_Van_02_medevac_F", "B_GEN_Van_02_transport_F", 14),
        ("O_Boat_Armed_01_hmg_F", "B_Boat_Armed_01_minigun_F", 3),
        ("U_B_FullGhillie_ard", "U_O_FullGhillie_ard", 5),
    ] {
        assert!(std::ptr::eq(family(a), family(b)), "{a} and {b}");
        assert_eq!(family(a).colour_count(), colours, "{}", family(a).name);
    }
    for (a, b) in [
        ("B_APC_Tracked_01_rcws_F", "B_APC_Tracked_01_AA_F"),
        ("B_MBT_01_cannon_F", "B_APC_Tracked_01_CRV_F"),
        ("U_B_CombatUniform_mcam", "U_O_CombatUniform_ocamo"),
        ("B_UAV_06_F", "B_UAV_01_F"),
    ] {
        assert!(!std::ptr::eq(family(a), family(b)), "{a} and {b}");
    }

    // the same kind in another colour, where there is one
    let in_colour = |class: &str, colour: &str| {
        let object = catalogue.object(class).unwrap();
        let number = family(class).colours.iter().position(|known| known.name == colour);
        let number = number.unwrap_or_else(|| panic!("no {colour}"));
        catalogue.in_colour(object, number).unwrap().class.clone()
    };
    for (class, colour, expected) in [
        ("B_Truck_01_ammo_F", "Olive", "B_T_Truck_01_ammo_F"),
        ("B_Truck_01_Repair_F", "Olive", "B_T_Truck_01_Repair_F"),
        ("B_MRAP_01_hmg_F", "Olive", "B_T_MRAP_01_hmg_F"),
        ("B_MBT_01_arty_F", "Olive", "B_T_MBT_01_arty_F"),
    ] {
        assert_eq!(in_colour(class, colour), expected);
    }
}

/// Where the places of a slot's texture are on the model, in a grid over the texture. A place can be on several.
fn places_on_model(mesh: &paint_ui::mesh::Mesh, slot: usize) -> Vec<Vec<Vec3>> {
    let mut places = vec![Vec::new(); GRID * GRID];
    let groups = mesh.groups.iter().filter(|group| group.slot == Some(slot));
    for triangle in groups.flat_map(|group| group.triangles.clone()) {
        let ([a, b, c], corners) = (mesh.corner_uvs(triangle).map(|uv| uv * GRID as f32), mesh.corners(triangle));
        let area = (b - a).perp_dot(c - a);
        let (min, max) = (a.min(b).min(c).floor().as_ivec2(), a.max(b).max(c).ceil().as_ivec2());
        for (y, x) in (min.y..max.y).flat_map(|y| (min.x..max.x).map(move |x| (y, x))) {
            let at = glam::IVec2::new(x, y).as_vec2() + 0.5;
            let (of_b, of_c) = ((at - a).perp_dot(c - a) / area, (b - a).perp_dot(at - a) / area);
            if of_b >= 0.0 && of_c >= 0.0 && of_b + of_c <= 1.0 {
                let [row, column] = [y, x].map(|side| side.rem_euclid(GRID as i32) as usize);
                let place = corners[0] + (corners[1] - corners[0]) * of_b + (corners[2] - corners[0]) * of_c;
                places[row * GRID + column].push(place);
            }
        }
    }
    places
}

const GRID: usize = 128;

/// Reads the UVs of all models whose slots share paint in another colour, and checks that the same place of the texture is
/// the same place on both. What has the very same texture in the game may differ: that is how the game has it.
#[test]
#[ignore = "reads the installed game"]
fn models_that_count_as_one_have_the_same_uvs() {
    /// Metres; the models are not all made with the same care.
    const NEAR: f32 = 0.2;
    let catalogue = catalogue();
    // by family and layout, the slots of each model with their textures
    type SlotsOfModels<'a> = BTreeMap<(&'a str, usize), (&'a str, BTreeSet<String>)>;
    let mut uses: BTreeMap<(usize, usize), SlotsOfModels> = BTreeMap::new();
    for object in catalogue.objects.iter().filter(|object| object.is_listed) {
        for (slot, key) in catalogue.slot_keys(object).into_iter().enumerate() {
            let layout = catalogue.layouts.of(object.category, &key).unwrap();
            let models = uses.entry((object.family, layout)).or_default();
            models.entry((&object.model, slot)).or_insert((&object.class, BTreeSet::new())).1.insert(key);
        }
    }
    let mut pairs = Vec::new();
    for ((family, _), models) in &uses {
        let models: Vec<_> = models.iter().collect();
        for (number, (a, (class_a, keys_a))) in models.iter().enumerate() {
            for (b, (class_b, keys_b)) in &models[number + 1..] {
                if a.0 != b.0 && (keys_a.len() > 1 || keys_b.len() > 1 || keys_a != keys_b) {
                    pairs.push((*family, (*class_a, a.1), (*class_b, b.1), keys_a.is_disjoint(keys_b)));
                }
            }
        }
    }
    let places: BTreeMap<_, _> = pairs
        .iter()
        .flat_map(|&(_, a, b, _)| [a, b])
        .collect::<BTreeSet<_>>()
        .into_par_iter()
        .map(|(class, slot)| {
            let mesh = Mesh::build(&catalogue, catalogue.object(class).unwrap(), false).unwrap();
            ((class, slot), places_on_model(&mesh, slot))
        })
        .collect::<Vec<_>>()
        .into_iter()
        .collect();
    let mut compared = 0;
    for (family, a, b, is_other_texture) in pairs {
        let both: Vec<_> = places[&a].iter().zip(&places[&b]).filter(|(a, b)| !a.is_empty() && !b.is_empty()).collect();
        if both.is_empty() {
            continue; // each uses another part of the texture
        }
        // a model can lie elsewhere as a whole
        let middle = |axis: usize| {
            let mut apart: Vec<_> = both.iter().map(|(a, b)| b[0][axis] - a[0][axis]).collect();
            apart.sort_by(f32::total_cmp);
            apart[apart.len() / 2]
        };
        let share_near = |shift: Vec3| {
            let is_near = |a: &Vec3, b: &Vec3| (*a + shift).distance(*b) < NEAR;
            let near = both.iter().filter(|(a, b)| a.iter().any(|a| b.iter().any(|b| is_near(a, b)))).count();
            near as f32 / both.len() as f32
        };
        let share = share_near(Vec3::ZERO).max(share_near(Vec3::from_array([0, 1, 2].map(middle))));
        compared += 1;
        if share < 0.95 {
            let name = &catalogue.families[family].name;
            println!("{name}: {a:?} and {b:?} have {:.0}% in the same place", share * 100.0);
            assert!(!is_other_texture, "they only go together by their layout");
        }
    }
    println!("{compared} pairs of models compared");
    assert!(compared > 100);
    for (model, other) in layouts::ALIKE {
        let known = |model: &str| catalogue.objects.iter().any(|object| object.is_listed && object.model == model);
        assert!(known(model) && known(other), "{model}");
    }
}

/// Paints a truck in one colour and goes to another and back, in every way there is.
#[test]
#[ignore = "reads the installed game"]
fn paint_goes_from_one_colour_to_another() {
    const SAND: &str = "B_Truck_01_covered_F";
    const OLIVE: &str = "B_T_Truck_01_covered_F";
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("colours");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    for name in ["sand", "olive"] {
        fs::create_dir_all(folder.join(name)).unwrap();
    }
    let mut window = Window::open(SAND);
    let ctx = window.ctx.clone();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(name));
    };
    let switch = |window: &mut Window, class: &str| {
        window.panels().switch_variant(&ctx, class, None);
        window.wait();
        assert_eq!((window.opened().vehicle.class.clone(), window.panels().error.clone()), (class.to_owned(), None));
    };
    let of_class = |window: &mut Window, class: &str, slot: usize| -> Vec<Pixel> {
        let catalogue = window.panels().catalogue.clone();
        let mesh = Mesh::build(&catalogue, catalogue.object(class).unwrap(), false).unwrap();
        let Texture::Image(images) = textures::load(&catalogue.files, &mesh.slots[slot].texture, Use::Slot).unwrap()
        else {
            panic!("no image")
        };
        images[0].rgba.as_chunks::<4>().0.to_vec()
    };
    let bare = [SAND, OLIVE].map(|class| of_class(&mut window, class, 0));
    assert!(flat(&window)[0] == bare[0] && bare[0] != bare[1]);

    window.panels().tool.kind = Kind::Brush;
    window.panels().tool.colour = [250, 10, 200];
    window.panels().tool.brush.opacity = 1.0;
    window.frame(vec![]);
    window.drag(pos2(560.0, 452.0), pos2(700.0, 472.0));
    let count = window.opened().canvas.document.slots().len();
    let sand = flat(&window);
    let is_painted: Vec<_> = (0..count).map(|slot| window.opened().canvas.document.is_painted(slot)).collect();
    println!("painted: {is_painted:?}");
    let on = is_painted.iter().position(|&is| is).expect("nothing is painted");
    window.panels().save_to(&ctx, folder.join("sand.armalivery"), None);
    window.wait();

    // through the list of colours next to the name
    let button = window.screen.texts.borrow().iter().find(|(text, _)| text.starts_with("Colour: Sand")).cloned();
    window.click_menu(button.expect("no list of colours").1.center());
    picture(&mut window, "1_list.png");
    window.click_label("Olive");
    window.wait();
    assert_eq!((window.opened().vehicle.class.clone(), window.panels().notice.clone()), (OLIVE.to_owned(), None));
    assert_eq!(window.opened().canvas.document.slots().len(), count, "each slot is where it was");
    assert!(window.opened().canvas.document.slots().iter().all(|slot| slot.number.is_some()));
    let olive = flat(&window);
    let bare = [SAND, OLIVE].map(|class| of_class(&mut window, class, on));
    let mut paint = 0;
    for number in 0..bare[0].len() {
        let (before, now) = (sand[on][number], olive[on][number]);
        if before == [250, 10, 200, 255] {
            paint += 1;
            assert_eq!(now, before);
        } else if before == bare[0][number] && bare[0][number] != bare[1][number] {
            assert!(now == bare[1][number] || now != before, "sand under the olive one");
        }
    }
    assert!(paint > 100, "{paint}");
    assert!(olive[on].iter().zip(&bare[1]).filter(|(now, bare)| now == bare).count() > olive[on].len() / 2);
    picture(&mut window, "2_olive.png");

    // undo is about the paint, whatever the colour is
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window)[on] == bare[1]);
    window.key(Key::Y, Modifiers::COMMAND);
    assert!(flat(&window) == olive);
    switch(&mut window, SAND);
    assert!(flat(&window) == sand);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window)[on] == bare[0]);
    window.key(Key::Y, Modifiers::COMMAND);

    // each colour is exported by itself
    let read = |name: &str| {
        let files = fs::read_dir(folder.join(name)).unwrap().map(|file| file.unwrap().path());
        let files: Vec<_> = files.collect();
        let code = files.iter().find(|file| file.extension().is_some_and(|ending| ending == "txt")).unwrap();
        let png = files.iter().find(|file| {
            let file = file.file_name().unwrap().to_string_lossy();
            file.ends_with(".png") && file.contains(&format!("_{on}_"))
        });
        let file = std::io::BufReader::new(fs::File::open(png.unwrap()).unwrap());
        let mut reader = png::Decoder::new(file).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        (fs::read_to_string(code).unwrap(), pixels.as_chunks::<4>().0.to_vec(), files.len())
    };
    window.panels().export_to(&ctx, &folder.join("sand"));
    window.wait();
    picture(&mut window, "3_exported.png");
    window.click_label("Close");
    let (code, pixels, _) = read("sand");
    assert!(pixels == sand[on] && code.contains(SAND) && code.contains("B_Truck_01_mover_F") && !code.contains("B_T_"));
    switch(&mut window, OLIVE);
    window.panels().export_to(&ctx, &folder.join("olive"));
    window.wait();
    window.click_label("Close");
    let (code, pixels, _) = read("olive");
    println!("{code}");
    assert!(pixels == olive[on] && code.contains(OLIVE) && code.contains("B_T_Truck_01_mover_F"));
    assert!(!code.contains("(B_Truck") && !code.contains("\\b_truck"), "files of one colour have names of their own");
    let sent = folder.join("profile");
    live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
    let manifest = fs::read_to_string(sent.join("missions/ArmaLivery_live_test.VR/live/manifest_1.txt")).unwrap();
    assert!(manifest.contains(OLIVE) && manifest.contains(".paa"), "{manifest}");

    // the project has the colour; one from the version before is as it was
    window.panels().save_to(&ctx, folder.join("olive.armalivery"), None);
    window.wait();
    as_version_4(&folder.join("sand.armalivery"), &folder.join("version_4.armalivery"));
    for (name, class, looks) in
        [("sand", SAND, &sand), ("olive", OLIVE, &olive), ("version_4", SAND, &sand), ("olive", OLIVE, &olive)]
    {
        window.reopen(&folder.join(format!("{name}.armalivery")));
        window.wait();
        assert_eq!((window.opened().vehicle.class.clone(), window.panels().error.clone()), (class.to_owned(), None));
        assert!(flat(&window) == *looks, "{name}");
        switch(&mut window, if class == SAND { OLIVE } else { SAND });
        assert!(flat(&window) == if class == SAND { olive.clone() } else { sand.clone() }, "{name}");
    }

    // the squad logo comes along
    window.panels().set_logo(&ctx, Some(256));
    window.wait();
    let class = window.opened().vehicle.class.clone();
    switch(&mut window, if class == SAND { OLIVE } else { SAND });
    let logo = window.opened().canvas.document.slots().iter().find(|slot| slot.name == SQUAD_LOGO).cloned();
    assert_eq!(logo.map(|slot| (slot.size(), slot.number.is_some())), Some(([256; 2], true)));

    // a variant that only the other colour was painted on has it too, and what none has is said
    switch(&mut window, "B_T_Truck_01_fuel_F");
    let tank = window.opened().canvas.document.slots().iter().rposition(|slot| slot.origin.number == 2).unwrap();
    window.panels().open.as_mut().unwrap().select_slot(tank);
    window.frame(vec![]);
    window.drag(pos2(1259.0, 305.0), pos2(1361.0, 356.0));
    assert!(window.opened().canvas.document.is_painted(tank));
    switch(&mut window, SAND);
    assert!(window.panels().notice.as_ref().is_some_and(|notice| notice.contains("kept")));
    picture(&mut window, "4_left_behind.png");
    fs::create_dir_all(folder.join("both")).unwrap();
    window.panels().export_to(&ctx, &folder.join("both"));
    window.wait();
    assert_eq!(window.panels().error, None);
    let name = "b_truck_01_fuel_f_2_camo3_co.png";
    let written: Vec<_> = fs::read_dir(folder.join("both"))
        .unwrap()
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(written.iter().any(|file| file == name), "{written:?}");
    window.click_label("Close");
    switch(&mut window, "B_Truck_01_fuel_F");
    assert!(window.opened().canvas.document.is_painted(tank));
    let file = std::io::BufReader::new(fs::File::open(folder.join("both").join(name)).unwrap());
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    assert!(pixels == flat(&window)[tank].as_flattened(), "written as it is when that one is open");
}

/// A project as the version before colours went together wrote it.
fn as_version_4(from: &Path, to: &Path) {
    rewritten(from, to, |description| {
        assert_eq!(description["version"], 7);
        description["version"] = 4.into();
        for layer in description["layers"].as_array_mut().unwrap() {
            layer.as_object_mut().unwrap().remove("finish").unwrap();
        }
    });
}

/// A project with a changed description.
fn rewritten(from: &Path, to: &Path, change: impl Fn(&mut serde_json::Value)) {
    let mut project = zip::ZipArchive::new(fs::File::open(from).unwrap()).unwrap();
    let mut older = zip::ZipWriter::new(fs::File::create(to).unwrap());
    for number in 0..project.len() {
        let mut file = project.by_index(number).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        let name = file.name().unwrap().into_owned();
        if name == "project.json" {
            let mut description: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            change(&mut description);
            bytes = serde_json::to_vec(&description).unwrap();
        }
        older.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        older.write_all(&bytes).unwrap();
    }
    older.finish().unwrap();
}

/// Opens every colour of everything after another one, and checks that all of its slots are where the paint is.
#[test]
#[ignore = "reads the installed game"]
fn every_colour_can_follow_another() {
    let catalogue = catalogue();
    let screen = OffScreen::new(SIZE);
    let gpu = screen.gpu();
    let mut count = 0;
    let mut resized = BTreeSet::new();
    for family in catalogue.families.iter().filter(|family| family.colour_count() > 1) {
        let first = &catalogue.objects[family.members[0]];
        if first.category == Category::Object {
            continue; // hundreds of signs and boxes
        }
        let (vehicle, slots) = Vehicle::open(&catalogue, &gpu, &first.class, None, &[]).unwrap();
        let mut document = Document::new(slots);
        let own = vehicle.mesh.slots.len();
        for number in 0..family.colours.len() {
            let Some(other) = catalogue.in_colour(first, number) else { continue };
            let known = family::known_slots(&document);
            let (vehicle, slots) = Vehicle::open(&catalogue, &gpu, &other.class, None, &known)
                .unwrap_or_else(|error| panic!("{} after {}: {error:#}", other.class, first.class));
            document.switch_slots(slots);
            if other.model == first.model {
                // the game leaves some slots out of some colours
                let selections =
                    |object| catalogue.class(&catalogue.object(object).unwrap().config).hidden_selections();
                let (before, now) = (selections(&first.class), selections(&other.class));
                for (slot, selection) in document.slots()[..own].iter().zip(before) {
                    let is_known = now.contains(&selection);
                    assert_eq!(slot.number.is_some(), is_known, "{selection} of {} after {}", other.class, first.class);
                    if !is_known {
                        println!("{} has no {selection}, which {} has", other.class, first.class);
                    }
                }
            }
            resized.extend(vehicle.problems.into_iter().filter(|problem| problem.contains("This painting has it")));
            count += 1;
            screen.state.queue.submit([]);
            screen.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    }
    println!("{count} colours opened; other sizes:");
    resized.iter().for_each(|problem| println!("  {problem}"));
}

/// Paints the cab of a truck and what only one variant has, and goes from one to another in every way there is.
#[test]
#[ignore = "reads the installed game"]
fn variants_share_their_paint() {
    const FUEL: &str = "B_Truck_01_fuel_F";
    const COVERED: &str = "B_Truck_01_covered_F";
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("variants");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(folder.join("export")).unwrap();
    let mut window = Window::open(COVERED);
    let ctx = window.ctx.clone();
    let picture = |window: &mut Window, name: &str| {
        (0..12).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(name));
    };
    let switch = |window: &mut Window, class: &str| {
        window.panels().switch_variant(&ctx, class, None);
        window.wait();
        assert_eq!(window.opened().vehicle.class, class);
    };
    let slot_of = |window: &Window, class: &str, number: usize| {
        let slots = window.opened().canvas.document.slots();
        slots.iter().position(|slot| (slot.origin.class.as_str(), slot.origin.number) == (class, number)).unwrap()
    };
    let painted = |window: &Window| -> Vec<bool> {
        let document = &window.opened().canvas.document;
        (0..document.slots().len()).map(|slot| document.is_painted(slot)).collect()
    };
    let paint = |window: &mut Window, slot: usize| {
        window.panels().open.as_mut().unwrap().select_slot(slot);
        window.panels().tool.kind = Kind::Brush;
        window.frame(vec![]);
        window.drag(pos2(1259.0, 305.0), pos2(1361.0, 356.0));
        assert!(window.opened().canvas.document.is_painted(slot), "slot {slot}");
    };

    paint(&mut window, 0);
    paint(&mut window, 2);
    let own = window.opened().canvas.document.slots().len();
    let covered = flat(&window);
    let project = folder.join("truck.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    assert!(!window.opened().canvas.document.has_unsaved_changes());

    // through the list next to the name
    let count = window.screen.texts.borrow().iter().find(|(text, _)| text.contains(" variants")).cloned();
    window.click_menu(count.expect("no list of variants").1.center());
    picture(&mut window, "1_list.png");
    let row =
        window.screen.texts.borrow().iter().find(|(text, _)| text.starts_with(FUEL)).map(|(_, rect)| rect.center());
    window.click(row.expect("no fuel truck"));
    window.wait();
    assert_eq!(window.opened().vehicle.class, FUEL);
    assert!(!window.opened().canvas.document.has_unsaved_changes(), "nothing to save");
    let numbers: Vec<_> = window.opened().canvas.document.slots().iter().map(|slot| slot.number).collect();
    println!("the slots now: {numbers:?}");
    assert!(numbers[0] == Some(0) && numbers[2].is_none() && numbers.len() > own);
    assert!(flat(&window)[..own] == covered, "all paint is kept");
    picture(&mut window, "2_fuel.png");

    let tank = numbers.iter().rposition(|number| number.is_some()).unwrap();
    assert!(tank >= own);
    paint(&mut window, tank);
    let both = flat(&window);
    picture(&mut window, "3_tank.png");
    switch(&mut window, COVERED);
    assert!(flat(&window) == both);
    picture(&mut window, "4_covered.png");
    // the tank's stroke is the last step, and it cannot be seen here
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(!painted(&window)[tank] && painted(&window)[2]);
    assert!(window.panels().notice.as_ref().is_some_and(|notice| notice.contains(FUEL)), "it says what was undone");
    window.key(Key::Y, Modifiers::COMMAND);
    assert!(flat(&window) == both);

    // the code has every variant, each texture once
    window.panels().export_to(&ctx, &folder.join("export"));
    window.wait();
    picture(&mut window, "5_exported.png");
    window.click_label("Close");
    let files = fs::read_dir(folder.join("export")).unwrap().map(|file| file.unwrap().file_name());
    let files: Vec<_> = files.map(|name| name.to_string_lossy().into_owned()).collect();
    println!("{files:?}");
    assert_eq!(files.iter().filter(|name| name.ends_with(".paa")).count(), 3);
    let code = files.iter().find(|name| name.ends_with(".txt")).unwrap();
    let code = fs::read_to_string(folder.join("export").join(code)).unwrap();
    println!("{code}");
    let part =
        |class: &str| code.split(&format!("({class}):")).nth(1).unwrap().split("\n\n\n").next().unwrap().to_owned();
    let count = |class: &str| part(class).matches("this setObjectTexture [").count();
    assert_eq!([COVERED, FUEL, "B_Truck_01_mover_F"].map(count), [2, 2, 1]);

    // the test mission gets what the open variant has
    let sent = folder.join("profile");
    live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
    let manifest = fs::read_to_string(sent.join("missions/ArmaLivery_live_test.VR/live/manifest_1.txt")).unwrap();
    println!("{manifest}");
    assert!(manifest.contains(COVERED) && manifest.matches(".paa").count() == 2);

    // a project has all of it, whichever variant was open
    switch(&mut window, FUEL);
    let all = folder.join("all.armalivery");
    window.panels().save_to(&ctx, all.clone(), None);
    window.wait();
    window.reopen(&project);
    window.wait();
    assert!(window.opened().vehicle.class == COVERED && flat(&window) == covered);
    window.reopen(&all);
    window.wait();
    assert!(window.opened().vehicle.class == FUEL && flat(&window) == both);
    assert_eq!(slot_of(&window, COVERED, 2), 2);

    // a text knows which variant it was placed on
    window.key(Key::X, Modifiers::NONE);
    window.panels().tool.placing.text.text = "FUEL".into();
    window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Right);
    window.frame(vec![]);
    window.click(pos2(560.0, 572.0));
    assert_eq!(window.panels().error, None);
    let with_text = flat(&window);
    assert!(with_text != both);
    switch(&mut window, COVERED);
    assert!(flat(&window) == with_text, "its pixels stay");
    picture(&mut window, "6_text_elsewhere.png");
    window.click_label("Show them as they were");
    window.wait();
    assert_eq!(window.opened().vehicle.class, FUEL);
    assert!(flat(&window) == with_text);
    picture(&mut window, "7_text.png");
}

/// From the button that says so to the point where the program closes to start the new one.
#[test]
#[ignore = "reads the installed game"]
fn a_newer_version_is_offered_and_installed() {
    let base = std::env::temp_dir().join("ArmaLiveryScratch").join("updates");
    if base.exists() {
        fs::remove_dir_all(&base).unwrap();
    }
    let program = base.join("program").join("armalivery.exe");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(&program, "old program").unwrap();
    let start = |name: &str, releases: &Releases| {
        let mut window = Window::start_in(None, base.join(name), SIZE, releases.clone(), program.clone());
        while window.app.panels().is_none() || window.panels().updates.is_checking() {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        (0..12).for_each(|_| window.frame(vec![]));
        window
    };
    let is_offered =
        |window: &Window| window.screen.texts.borrow().iter().any(|(text, _)| text == "Update to 9.0.0...");

    // nothing to see when there is no answer, except when the user asks
    let nothing = Fake::start(Vec::new());
    let mut window = start("nothing", &nothing.releases);
    assert_eq!((window.panels().error.clone(), is_offered(&window)), (None, false));
    window.click_label("Settings");
    window.click_label("Updates");
    window.click_label("Check now");
    while window.panels().updates.is_checking() {
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    (0..3).for_each(|_| window.frame(vec![]));
    window.screen.save(&base.join("1_nothing.png"));
    let texts = window.screen.texts.borrow().clone();
    assert!(texts.iter().any(|(text, _)| text.starts_with("No version has been published yet")), "{texts:?}");
    let count = nothing.asked.lock().unwrap().len();
    assert_eq!(count, 2);
    // switched off, it does not ask
    window.click_label("Check for updates when ArmaLivery starts");
    (0..3).for_each(|_| window.frame(vec![]));
    assert!(!window.panels().settings.now.updates.check);
    drop(window);
    drop(start("nothing", &nothing.releases));
    assert_eq!(nothing.asked.lock().unwrap().len(), count);

    let fake = Fake::with_version("9.0.0", b"new program");
    let mut window = start("newer", &fake.releases);
    let ctx = window.ctx.clone();
    assert!(is_offered(&window));
    window.screen.save(&base.join("2_start.png"));
    window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
    window.wait();
    window.change(Document::add_layer);
    window.click_label("Update to 9.0.0...");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&base.join("3_question.png"));
    window.click_label("Not now");
    assert!(window.panels().dialog.is_none() && fs::read(&program).unwrap() == b"old program");

    // painting comes first
    let press = |window: &mut Window, label: &str| {
        (0..12).for_each(|_| window.frame(vec![])); // a dialog finds its place
        window.click_label(label);
    };
    press(&mut window, "Update to 9.0.0...");
    press(&mut window, "Update");
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::Update(_)))));
    press(&mut window, "Cancel");
    assert!(fs::read(&program).unwrap() == b"old program" && window.panels().open.is_some());
    press(&mut window, "Update to 9.0.0...");
    press(&mut window, "Update");
    press(&mut window, "Don't save");
    window.wait();
    window.screen.save(&base.join("4_updated.png"));
    assert!(window.panels().restart && window.panels().may_close);
    assert_eq!(fs::read(&program).unwrap(), b"new program");
}

/// A model that the test makes itself: chosen textures, paint, project, export, and what happens when files go or change.
#[test]
#[ignore = "reads the installed game"]
fn paints_a_model_of_the_users_own() {
    use own_model::tests::{van, write_png};
    let base = std::env::temp_dir().join("ArmaLiveryScratch").join("own_model");
    if base.exists() {
        fs::remove_dir_all(&base).unwrap();
    }
    let addon = base.join("my").join("van");
    let (model, body) = (addon.join("van.p3d"), addon.join("data").join("body_co.png"));
    write_png(&body, [512, 256], [40, 90, 160, 255]);
    fs::write(&model, van()).unwrap();
    let mut window = Window::start(None, base.join("data"), SIZE);
    while window.app.panels().is_none() {
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let settle = |window: &mut Window| (0..12).for_each(|_| window.frame(vec![]));
    let has_text =
        |window: &Window, wanted: &str| window.screen.texts.borrow().iter().any(|(text, _)| text.contains(wanted));
    settle(&mut window);
    window.screen.save(&base.join("0_start.png"));
    window.drop_files(&[&model]);
    window.wait();
    settle(&mut window);
    assert!(matches!(window.panels().dialog, Some(Dialog::OwnModel(_))));
    assert!(has_text(&window, "body_co.png, 512 x 256") && has_text(&window, "roof.tga was not found"));
    window.screen.save(&base.join("1_textures.png"));
    window.click_label("Open");
    window.wait();
    settle(&mut window);
    window.screen.save(&base.join("2_opened.png"));
    let names = |window: &Window| -> Vec<_> {
        window.opened().canvas.document.slots().iter().map(|slot| (slot.name.clone(), slot.size())).collect()
    };
    let blank = [2048; 2];
    let expected = [("camo1, body_co.paa", [512, 256]), ("camo2", blank), ("camo10", blank), ("roof.tga", blank)];
    assert_eq!(names(&window), expected.map(|(name, size)| (name.to_owned(), size)));

    // on the 3D view, whatever is in its middle
    window.drag(pos2(450.0, 532.0), pos2(560.0, 512.0));
    let painted = |window: &Window| -> Vec<usize> {
        let document = &window.opened().canvas.document;
        (0..document.slots().len()).filter(|&slot| document.is_painted(slot)).collect()
    };
    let slots = painted(&window);
    assert!(!slots.is_empty(), "nothing was painted");
    // and on the texture of the sides
    window.drag(pos2(1216.0, 330.0), pos2(1301.0, 330.0));
    assert!(painted(&window).contains(&0), "{:?}", painted(&window));
    window.screen.save(&base.join("3_painted.png"));
    let ctx = window.ctx.clone();
    window.panels().send_to_game(&ctx);
    assert!(window.panels().error.take().unwrap().contains("in the game"));
    // it does not keep the others from being sent
    let missions = base.join("data.documents").join("Arma 3").join("missions");
    fs::create_dir_all(&missions).unwrap();
    window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
    window.wait();
    window.panels().show_tab(0);
    window.click_label("Send to game");
    window.wait();
    let notice = window.panels().notice.clone().unwrap();
    assert!(notice.starts_with("Sent.") && notice.contains("Not sent") && notice.contains("van"), "{notice}");
    let manifest = fs::read_to_string(missions.join("ArmaLivery_live_test.VR/live/manifest_1.txt")).unwrap();
    assert!(manifest.starts_with(r#"[["C_Hatchback_01_F 0","#) && !manifest.contains("van"), "{manifest}");
    settle(&mut window);
    window.screen.save(&base.join("3_sent.png"));
    window.panels().close_tab(1);

    let looks = flat(&window);
    let project = base.join("van.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    let own_folder = addon.join("data");
    window.panels().export_to(&ctx, &own_folder);
    assert!(window.panels().error.take().unwrap().contains("lies under your paint"));
    let out = base.join("out");
    fs::create_dir_all(&out).unwrap();
    window.panels().export_to(&ctx, &out);
    window.wait();
    settle(&mut window);
    window.screen.save(&base.join("4_exported.png"));
    assert!(has_text(&window, "body_co.paa") && !has_text(&window, "Copy the code"));
    let count = fs::read_dir(&out).unwrap().count();
    assert_eq!(count, painted(&window).len() * 2, "a .paa and a .png for each, and nothing else");
    let data = fs::read(out.join("body_co.paa")).unwrap();
    let paa = Paa::parse(&data).unwrap().decode(0).unwrap();
    assert_eq!([paa.width, paa.height], [512, 256]);
    window.click_label("Close");

    // the project opens again as it was
    let open = |window: &mut Window| {
        window.reopen(&project);
        while window.panels().busy.is_some() {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        settle(window);
    };
    open(&mut window);
    assert_eq!(window.panels().error, None);
    assert!(window.panels().dialog.is_none() && flat(&window) == looks);

    // without the texture it asks, without the model it says so
    let moved = body.with_file_name("moved.png");
    fs::rename(&body, &moved).unwrap();
    open(&mut window);
    assert!(matches!(&window.panels().dialog, Some(Dialog::OwnModel(setup)) if !setup.is_ready()));
    assert!(has_text(&window, "body_co.png"));
    window.screen.save(&base.join("5_missing.png"));
    window.click_label("Cancel");
    fs::rename(&moved, &body).unwrap();
    let away = model.with_extension("away");
    fs::rename(&model, &away).unwrap();
    open(&mut window);
    let error = window.panels().error.take().unwrap();
    assert!(error.contains("could not open the model") && error.contains("van.p3d"), "{error}");

    fs::rename(&away, &model).unwrap();
    open(&mut window);

    // the model was changed: its sides are called something else now, and their paint is kept
    let mut data = van();
    for at in 0..data.len() - 6 {
        if data[at..].starts_with(b"Camo1\0") {
            data[at..at + 5].copy_from_slice(b"Side1");
        }
    }
    fs::write(&model, data).unwrap();
    window.click_label("Slots");
    window.click_label("Model and textures...");
    window.wait();
    settle(&mut window);
    window.screen.save(&base.join("6_changed.png"));
    assert!(has_text(&window, "The model does not have it any more"));
    window.click_label("body_co.paa");
    window.click_label("Apply");
    window.wait();
    settle(&mut window);
    window.screen.save(&base.join("7_applied.png"));
    let keys: Vec<_> = window.opened().canvas.document.slots().iter().map(|slot| slot.origin.key.clone()).collect();
    assert_eq!((keys[0].as_str(), keys.last().unwrap().as_str()), ("camo1", r"my\van\data\body_co.paa"));
    assert!(window.opened().canvas.document.is_painted(0) && window.opened().vehicle.mesh.slots[0].number.is_none());
    assert!(flat(&window)[0] == looks[0]);
}

/// Every model that the game's classes have, read as if it were the user's own.
#[test]
#[ignore = "reads the installed game"]
fn the_games_models_can_be_read_as_own_ones() {
    let catalogue = catalogue();
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("own_binarised");
    fs::create_dir_all(&folder).unwrap();
    let models: BTreeSet<_> = catalogue.objects.iter().map(|object| object.model.as_str()).collect();
    let failed: Vec<_> = models
        .par_iter()
        .filter_map(|model| {
            let path = folder.join(model.replace('\\', "_"));
            fs::write(&path, catalogue.files.read(model).unwrap()).unwrap();
            let setup = Setup::look(&catalogue.files, &path, &[], Purpose::New);
            fs::remove_file(&path).unwrap();
            setup.err().map(|error| format!("{model}: {error:#}"))
        })
        .collect();
    println!("{} models, {} failed: {failed:#?}", models.len(), failed.len());
    assert!(failed.is_empty());

    let screen = OffScreen::new(SIZE);
    let path = folder.join("van.p3d");
    let object = catalogue.object("B_GEN_Van_02_vehicle_F").unwrap();
    fs::write(&path, catalogue.files.read(&object.model).unwrap()).unwrap();
    let setup = Setup::look(&catalogue.files, &path, &[], Purpose::New).unwrap();
    let (own, slots) = setup.open(&catalogue.files, &screen.gpu()).unwrap();
    let (known, _) = Vehicle::open(&catalogue, &screen.gpu(), &object.class, None, &[]).unwrap();
    println!("{:?}", slots.iter().map(|slot| (&slot.name, slot.size())).collect::<Vec<_>>());
    println!("{:?}", own.problems);
    let bounds = |mesh: &paint_ui::mesh::Mesh| (mesh.min, mesh.max);
    println!("{:?} as its own, {:?} as the class", bounds(&own.mesh), bounds(&known.mesh));
    assert!((own.mesh.max - own.mesh.min).distance(known.mesh.max - known.mesh.min) < 0.5);
}

/// Binarises a model of the test's own with Bohemia's program, and reads both.
#[test]
#[ignore = "needs Arma 3 Tools"]
fn a_binarised_model_is_read_like_its_source() {
    let tools = steam::find_arma().unwrap().with_file_name("Arma 3 Tools");
    let binarize = tools.join("Binarize").join("binarize_x64.exe");
    if !binarize.exists() {
        println!("NOT TESTED: {} is not there", binarize.display());
        return;
    }
    let base = std::env::temp_dir().join("ArmaLiveryScratch").join("binarised");
    let (source, out) = (base.join("source"), base.join("out"));
    for folder in [&source, &out] {
        fs::create_dir_all(folder).unwrap();
    }
    fs::write(source.join("van.p3d"), own_model::tests::van()).unwrap();
    let config = "class CfgSkeletons {};\nclass CfgModels { class van { skeletonName = \"\"; sectionsInherit = \"\"; \
                  sections[] = {\"camo1\", \"camo2\", \"camo10\"}; }; };\n";
    fs::write(source.join("model.cfg"), config).unwrap();
    let mut run = std::process::Command::new(binarize);
    let textures = format!("-textures={}", base.display());
    let output = run.arg(textures).args([&source, &out]).arg("van.p3d").current_dir(&base).output().unwrap();
    println!("{}", output.status);
    let files = GameFiles::none();
    let shapes = [&source, &out].map(|folder| {
        let setup = Setup::look(&files, &folder.join("van.p3d"), &[], Purpose::New).unwrap();
        setup.triangles_by_part()
    });
    assert_eq!(shapes[0].len(), 4);
    assert_eq!(shapes[0], shapes[1]);
}

/// In the UV view a text catches the edges and the middle of its panel, and a turn catches the nearest step. With Ctrl they
/// do not.
#[test]
#[ignore = "reads the installed game"]
fn a_text_catches_where_it_is_straight() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let lie = |window: &Window| {
        let document = &window.opened().canvas.document;
        document.layers()[document.active()].object().unwrap().lie
    };
    let drag = |window: &mut Window, from: Pos2, to: Pos2, modifiers: Modifiers| {
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        window.frame(vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(from)]);
        window.frame(vec![button(from, true)]);
        (1..=10).for_each(|step| window.frame(vec![Event::PointerMoved(from.lerp(to, step as f32 / 10.0))]));
        let target = paint_ui::canvas::Target::Texture(window.opened().slot);
        let guides = window.opened().canvas.guides(target).to_vec();
        window.frame(vec![button(to, false)]);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        assert_eq!(window.panels().error, None);
        guides
    };
    window.panels().tool.placing.text.text = "TEXT".into();
    window.key(Key::X, Modifiers::NONE);
    let there = pos2(1236.0, 296.0);
    window.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND)]);
    window.click_with(there, Modifiers::COMMAND);
    window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    let start = lie(&window);

    // along the panel by single points: with Ctrl every one counts, without it several end at the same place
    let (mut free, mut caught) = (Vec::new(), Vec::new());
    for step in 0..12 {
        for (modifiers, places) in [(Modifiers::COMMAND, &mut free), (Modifiers::NONE, &mut caught)] {
            let guides = drag(&mut window, there, there + vec2(0.0, step as f32 - 3.5), modifiers);
            places.push((lie(&window).centre.y, guides.len()));
            window.key(Key::Z, Modifiers::COMMAND);
            assert_eq!(lie(&window), start);
        }
    }
    assert!(free.windows(2).all(|two| two[1].0 > two[0].0) && free.iter().all(|(_, guides)| *guides == 0));
    assert!(caught.windows(2).any(|two| two[0].0 == two[1].0 && two[0].1 > 0));

    // by the knob: from 10 degrees to about 1
    window.change_object(|object| object.lie.turn = 10f32.to_radians());
    let points = 11.0 / (free[11].0 - free[0].0);
    // both textures have the same size
    let knob = |window: &Window, middle: Pos2, degrees: f32| {
        let corners =
            PlacedBox::of(window.opened().canvas.document.layers().last().unwrap().object().unwrap()).corners();
        let radius = corners[1].distance(corners[2]) / 2.0 * points + 26.0;
        middle + vec2(degrees.to_radians().sin(), -degrees.to_radians().cos()) * radius
    };
    let (from, to) = (knob(&window, there, 10.0), knob(&window, there, 1.0));
    let guides = drag(&mut window, from, to, Modifiers::NONE);
    assert!(lie(&window).turn.abs() < 1e-4 && guides.len() == 1);
    window.key(Key::Z, Modifiers::COMMAND);
    drag(&mut window, from, to, Modifiers::COMMAND);
    assert!((lie(&window).turn.to_degrees() - 1.0).abs() < 0.5, "{}", lie(&window).turn.to_degrees());

    // on a panel that leans on the texture it is level when it leans as much
    let mut window = Window::open("B_Heli_Transport_01_F");
    window.panels().tool.placing.text.text = "TEXT".into();
    window.key(Key::X, Modifiers::NONE);
    let there = pos2(1148.0, 440.0);
    window.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND)]);
    window.click_with(there, Modifiers::COMMAND);
    let (from, to) = (knob(&window, there, 0.0), knob(&window, there, -12.5));
    let guides = drag(&mut window, from, to, Modifiers::NONE);
    let turn = lie(&window).turn.to_degrees();
    assert!((turn + 13.3).abs() < 0.1 && guides[0].label.as_deref() == Some("Level"), "{turn} {guides:?}");
}

/// In the UV view a large picture catches the borders of the texture: moved, and scaled by each corner, also with the pointer
/// outside. Paint in the hand of the transform tool does too. The panel under its middle, which it is larger than, leaves it
/// alone.
#[test]
#[ignore = "reads the installed game"]
fn a_picture_catches_the_borders_of_the_texture() {
    let mut window = Window::open("B_Heli_Transport_01_F");
    let slot = window.opened().slot;
    let size = window.opened().canvas.document.slots()[slot].size()[0] as f32;
    let corners = |window: &Window| {
        let document = &window.opened().canvas.document;
        PlacedBox::of(document.layers()[document.active()].object().unwrap()).corners()
    };
    let guides = |window: &Window| window.opened().canvas.guides(paint_ui::canvas::Target::Texture(slot)).to_vec();
    // what is there before the button is released
    let drag = |window: &mut Window, from: Pos2, to: Pos2| {
        let modifiers = Modifiers::NONE;
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        window.frame(vec![Event::PointerMoved(from)]);
        window.frame(vec![button(from, true)]);
        (1..=10).for_each(|step| window.frame(vec![Event::PointerMoved(from.lerp(to, step as f32 / 10.0))]));
        let guides = guides(window);
        window.frame(vec![button(to, false)]);
        assert_eq!(window.panels().error, None);
        guides
    };
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, 60, 50);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&[90, 200, 120].repeat(3000)).unwrap();
    window.panels().tool.placing.picture = Some(Picture { name: "green.png".into(), file: Arc::new(file) });
    window.key(Key::P, Modifiers::NONE);
    let there = pos2(1236.0, 296.0);
    let place = |window: &mut Window, at: Pos2| {
        window.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND)]);
        window.click_with(at, Modifiers::COMMAND);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        let corners = corners(window);
        (corners[0] + corners[2]) / 2.0
    };
    // where texels are on the screen
    let (first, second) = (place(&mut window, there), place(&mut window, there + vec2(20.0, 20.0)));
    let points = 20.0 / (second.x - first.x);
    let on_screen = |at: glam::Vec3| there + vec2(at.x - first.x, at.y - first.y) * points;

    // as large as most of the texture, over many panels
    let middle = glam::Vec3::new(size * 0.489, size * 0.476, 0.0);
    window.change_object(|object| {
        object.lie.centre = middle;
        object.lie.turn = 0.0;
        object.lie.size *=
            size * 0.94 / PlacedBox::of(object).corners()[0].distance(PlacedBox::of(object).corners()[1]);
    });
    let start = corners(&window);
    let hold = on_screen(middle) + vec2(5.0, 5.0);
    let to_left = start[0].x * points;
    for (away, is_caught) in [(-5.0, true), (-2.0, true), (3.0, true), (5.0, true), (9.0, false), (11.0, false)] {
        let guides = drag(&mut window, hold, hold + vec2(away - to_left, 0.0));
        let left = corners(&window)[0].x;
        assert_eq!((left.abs() < 0.01, !guides.is_empty()), (is_caught, is_caught), "{away}: {left} {guides:?}");
        window.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(corners(&window), start);
    }

    // by each corner, about the middle with Alt: the side that is nearest to its border gets there first
    let margins = [start[0].x, start[0].y, size - start[2].x, size - start[2].y];
    let nearest = margins.into_iter().fold(f32::INFINITY, f32::min);
    for corner in 0..4 {
        for past in [-4.0, 0.0, 4.0] {
            let (from, way) = (on_screen(start[corner]), start[corner] - middle);
            let half = if nearest == margins[0] || nearest == margins[2] { way.x.abs() } else { way.y.abs() };
            let to = from + vec2(way.x, way.y) / half * (nearest * points + past);
            window.frame(vec![Event::ModifiersChanged(Modifiers::ALT)]);
            let guides = drag(&mut window, from, to);
            window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
            let now = corners(&window);
            let away = [now[0].x, now[0].y, size - now[2].x, size - now[2].y];
            let met = away.into_iter().map(f32::abs).fold(f32::INFINITY, f32::min);
            assert!(met < 0.01 && !guides.is_empty(), "corner {corner}, {past} past: {away:?}");
            window.key(Key::Z, Modifiers::COMMAND);
            assert_eq!(corners(&window), start);
        }
    }

    // without Alt the opposite corner stays, and a side makes it wider only
    window.change_object(|object| object.lie.size /= 2.0);
    let small = corners(&window);
    let (from, middle) = (on_screen(small[2]), (small[0] + small[2]) / 2.0);
    drag(&mut window, from, from + vec2(40.0, 40.0));
    assert!(corners(&window)[0].distance(small[0]) < 0.1 && corners(&window)[2].x > small[2].x);
    window.key(Key::Z, Modifiers::COMMAND);
    let right = on_screen((small[1] + small[2]) / 2.0);
    drag(&mut window, right, right + vec2(40.0, 0.0));
    let now = corners(&window);
    assert!(now[0].distance(small[0]) < 0.1 && now[3].distance(small[3]) < 0.1, "{now:?}");
    assert!(now[1].x > small[1].x && (now[2].y - small[2].y).abs() < 0.1, "{now:?} {middle}");
    window.key(Key::Z, Modifiers::COMMAND);
    // arrows move it by a texel, and by ten with Shift
    window.key(Key::ArrowRight, Modifiers::NONE);
    window.key(Key::ArrowDown, Modifiers::SHIFT);
    assert!(corners(&window)[0].distance(small[0] + glam::Vec3::new(1.0, 10.0, 0.0)) < 0.01);

    // paint
    window.change(|document| document.add_layer());
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Rectangle;
    window.drag(there - vec2(30.0, 30.0), there + vec2(30.0, 30.0));
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.brush.size = 2.0;
    window.click(there);
    window.key(Key::T, Modifiers::NONE);
    drag(&mut window, there, there + vec2(15.0, 0.0));
    let held = |window: &Window| window.opened().canvas.placement().unwrap().corners();
    let left = held(&window)[0].x * points;
    let there = there + vec2(15.0, 0.0);
    let guides = drag(&mut window, there, there - vec2(left + 3.0, 0.0));
    assert!(held(&window)[0].x.abs() < 0.01 && !guides.is_empty(), "{:?}", held(&window));
}

/// A picture is made as large as fits a panel or the texture, and one that is stretched stays so whatever is done with it.
#[test]
#[ignore = "reads the installed game"]
fn a_picture_is_fitted_and_stays_stretched() {
    const COLOURS: [Pixel; 4] = [[200, 0, 0, 255], [0, 200, 0, 255], [0, 0, 200, 255], [200, 200, 0, 255]];
    let mut window = Window::open("B_Heli_Transport_01_F");
    let slot = window.opened().slot;
    let size = window.opened().canvas.document.slots()[slot].size()[0] as usize;
    let object = |window: &Window| {
        let document = &window.opened().canvas.document;
        Placed::clone(document.layers()[document.active()].object().unwrap())
    };
    let bounds = |corners: [glam::Vec3; 4]| {
        let corners = corners.map(glam::Vec3::truncate);
        let of = |f: fn(glam::Vec2, glam::Vec2) -> glam::Vec2| corners.into_iter().reduce(f).unwrap();
        [of(glam::Vec2::min), of(glam::Vec2::max)]
    };
    let is_near = |a: [glam::Vec2; 2], b: [[f32; 2]; 2], limit: f32| {
        a.into_iter().zip(b).all(|(a, b)| a.abs_diff_eq(b.into(), limit))
    };
    // 40 x 10: a colour in each quarter
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, 40, 10);
    encoder.set_color(png::ColorType::Rgba);
    let pixels: Vec<_> = (0..400).flat_map(|i| COLOURS[i % 40 / 20 + i / 200 * 2]).collect();
    encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
    window.panels().tool.placing.picture = Some(Picture { name: "quarters.png".into(), file: Arc::new(file) });
    window.key(Key::P, Modifiers::NONE);

    // one on the model comes to lie flat on the panel under its middle
    window.click(pos2(481.0, 540.0));
    assert_eq!(object(&window).lie.slot, None);
    window.click_label("Fit panel");
    assert_eq!(window.panels().error, None);
    assert_eq!(object(&window).lie.slot, Some(window.opened().slot));
    assert_eq!(object(&window).lie.stretch, 1.0);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(object(&window).lie.slot, None);
    window.panels().open.as_mut().unwrap().slot = slot;

    let there = pos2(1236.0, 296.0);
    let bring = |window: &mut Window, at: Pos2| {
        window.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND)]);
        window.click_with(at, Modifiers::COMMAND);
        window.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        object(window).lie.centre
    };
    let (first, second) = (bring(&mut window, there), bring(&mut window, there + vec2(20.0, 20.0)));
    let points = 20.0 / (second.x - first.x);
    let on_screen = |x: f32, y: f32| there + vec2(x - first.x, y - first.y) * points;

    // one that leans is fitted to the texture on its side, in its own shape
    window.change_object(|object| object.lie.turn = 1.7);
    let leaning = object(&window);
    window.click_label("Fit texture");
    assert_eq!(window.panels().error, None);
    let whole = size as f32;
    let column = [[whole * 0.375, 0.0], [whole * 0.625, whole]];
    assert!(is_near(bounds(PlacedBox::of(&object(&window)).corners()), column, 0.01));
    assert_eq!(object(&window).lie.stretch, 1.0);
    assert!((object(&window).lie.turn.to_degrees() - 90.0).abs() < 0.01);
    let at = |window: &mut Window, x: usize, y: usize| flat(window)[slot][y * size + x];
    let (left, right, last) = (size * 3 / 8, size * 5 / 8 - 1, size - 1);
    let [a, b, c, d] = [[left, 0], [right, 0], [left, last], [right, last]].map(|[x, y]| at(&mut window, x, y));
    assert_eq!([a, b, c, d], [2, 0, 3, 1].map(|colour| COLOURS[colour]), "up to the edges");
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(object(&window), leaning, "one step");

    // the panel under its middle
    window.change_object(|object| {
        (object.lie.turn, object.lie.centre) = (0.1, glam::Vec3::new(whole * 0.489, whole * 0.476, 0.0));
    });
    window.click_label("Fit panel");
    let fits = [[35.0, 982.5], [2043.0, 1484.5]];
    assert!(is_near(bounds(PlacedBox::of(&object(&window)).corners()), fits, 0.01));
    // stretched over all of it, as the side handles do
    window.change_object(|object| (object.lie.size, object.lie.stretch) = (621.0, 2008.0 / 2484.0));
    let panel = [[35.0, 923.0], [2043.0, 1544.0]];
    assert!(is_near(bounds(PlacedBox::of(&object(&window)).corners()), panel, 0.01));
    assert_eq!([at(&mut window, 35, 923), at(&mut window, 2042, 1543)], [COLOURS[0], COLOURS[3]]);

    // moved, turned and flipped it is as large
    let fitted = object(&window);
    let sides = |object: &Placed| {
        let [a, b, c, _] = PlacedBox::of(object).corners();
        [a.distance(b), b.distance(c)]
    };
    let hold = on_screen(1000.0, 1200.0);
    window.drag(hold, hold + vec2(0.0, -60.0));
    window.click_label("Flip across");
    window.change_object(|object| object.lie.turn = 0.3);
    let moved = object(&window);
    assert!(moved.lie.centre != fitted.lie.centre && moved.lie.stretch == fitted.lie.stretch);
    assert!(sides(&moved).into_iter().zip([2008.0, 621.0]).all(|(a, b)| (a - b).abs() < 0.1), "{:?}", sides(&moved));
    (0..3).for_each(|_| window.key(Key::Z, Modifiers::COMMAND));
    assert_eq!(object(&window), fitted);

    // the brush is round on it, as far as its pixels allow: they are 50 x 62 texels
    let white = |window: &mut Window| {
        let texture = &flat(window)[slot];
        let found = (0..size * size).filter(|&i| texture[i][..3].iter().all(|part| *part > 230));
        let found: Vec<_> = found.map(|i| glam::Vec2::new((i % size) as f32, (i / size) as f32)).collect();
        let min = found.iter().copied().reduce(glam::Vec2::min).expect("something white");
        let max = found.iter().copied().reduce(glam::Vec2::max).unwrap() + 1.0;
        (min, max, max - min)
    };
    window.key(Key::B, Modifiers::NONE);
    window.panels().tool.colour = [255; 3];
    window.panels().tool.brush.hardness = 1.0;
    let density = window.opened().vehicle.slots[slot].density.unwrap();
    window.panels().tool.brush.size = 400.0 / density;
    window.click(on_screen(600.0, 1230.0));
    assert_eq!(window.panels().error, None);
    let (_, _, round) = white(&mut window);
    assert!((round - 400.0).abs().max_element() < 90.0, "{round}");
    assert_eq!(object(&window).lie, fitted.lie);

    // a part of it is moved and turned within it
    window.key(Key::M, Modifiers::NONE);
    window.panels().tool.select.shape = Shape::Rectangle;
    window.drag(on_screen(340.0, 1000.0), on_screen(860.0, 1460.0));
    window.key(Key::T, Modifiers::NONE);
    let (hold, before) = (on_screen(600.0, 1230.0), white(&mut window));
    window.drag(hold, hold + vec2(500.0 * points, 0.0));
    assert_eq!(window.panels().error, None);
    let after = white(&mut window);
    assert!((after.0 - before.0 - glam::Vec2::new(500.0, 0.0)).abs().max_element() < 70.0, "{before:?} {after:?}");
    // by the knob, a quarter: what is round stays so
    let corners = window.opened().canvas.placement().unwrap().corners();
    let (top, middle) = ((corners[0] + corners[1]) / 2.0, (corners[0] + corners[2]) / 2.0);
    let (centre, radius) = (on_screen(middle.x, middle.y), top.distance(middle) * points + 26.0);
    window.drag(centre - vec2(0.0, radius), centre + vec2(radius, 0.0));
    assert!((window.opened().canvas.placement().unwrap().turn.to_degrees() - 90.0).abs() < 0.1);
    let turned = white(&mut window);
    assert!((turned.2 - glam::Vec2::new(after.2.y, after.2.x)).abs().max_element() < 90.0, "{after:?} {turned:?}");
    window.key(Key::Enter, Modifiers::NONE);
    // it grew by see-through rows for the turned part, and the rest lies where it did
    let grown = bounds(PlacedBox::of(&object(&window)).corners());
    assert!(is_near(grown, [[35.0, 923.0 - 62.1], [2043.0, 1544.0 + 62.1]], 0.5), "{grown:?}");
    assert_eq!([at(&mut window, 65, 960), at(&mut window, 2012, 1506)], [COLOURS[0], COLOURS[3]]);

    // in a project
    let picture = object(&window);
    let shown = flat(&window);
    let project = std::env::temp_dir().join("ArmaLiveryScratch").join("fitted.armalivery");
    let ctx = window.ctx.clone();
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    window.reopen(&project);
    window.wait();
    assert_eq!(object(&window), picture);
    assert!(flat(&window) == shown);
}

/// How long the frames take while a picture is changed: small and large, on the model and in the UV view, and after many
/// changes. Prints the median and the longest.
#[test]
#[ignore = "reads the installed game"]
fn a_picture_is_changed_without_a_wait() {
    let picture_of = |side: u32| {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, side, side);
        encoder.set_color(png::ColorType::Rgba);
        let pixel = |i: u32| {
            let (x, y) = (i % side * 16 / side, i / side * 16 / side);
            if (3..13).contains(&x) && (3..13).contains(&y) {
                [200, (x * 9) as u8, (y * 9) as u8, 255]
            } else {
                [255; 4]
            }
        };
        let pixels: Vec<_> = (0..side * side).flat_map(pixel).collect();
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        Picture { name: "large.png".into(), file: Arc::new(file) }
    };
    // the frames of a drag, each with a move
    let drag = |window: &mut Window, name: &str, from: Pos2, to: Pos2| {
        let button = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        let mut timed = |events| {
            let start = Instant::now();
            window.frame(events);
            start.elapsed().as_secs_f32() * 1000.0
        };
        timed(vec![Event::PointerMoved(from)]);
        let pressed = timed(vec![button(from, true)]);
        let mut frames: Vec<_> =
            (1..=30).map(|step| timed(vec![Event::PointerMoved(from.lerp(to, step as f32 / 30.0))])).collect();
        let released = timed(vec![button(to, false)]);
        let mut idle: Vec<_> = (0..20).map(|_| timed(vec![])).collect();
        frames.sort_by(f32::total_cmp);
        idle.sort_by(f32::total_cmp);
        println!(
            "  {name:32} press {pressed:6.1}  drag {:6.1} (longest {:6.1})  release {released:6.1}  idle {:5.1} ms",
            frames[15], frames[29], idle[10]
        );
    };
    for (class, side, size) in [
        ("B_Heli_Transport_01_F", 160, 2.5),
        ("B_Heli_Transport_01_F", 2000, 2.5),
        ("O_T_VTOL_02_vehicle_dynamicLoadout_F", 160, 2.5),
        ("O_T_VTOL_02_vehicle_dynamicLoadout_F", 160, 8.0),
    ] {
        let mut window = Window::open(class);
        println!("{class}, a picture of {side} pixels and {size} m");
        window.panels().open.as_mut().unwrap().model_view.camera.look_from(View::Left);
        window.frame(vec![]);
        let on = pos2(494.0, 540.0);
        window.panels().tool.placing.picture = Some(picture_of(side));
        window.panels().tool.placing.picture_size = size;
        window.key(Key::P, Modifiers::NONE);
        window.click(on);
        assert_eq!(window.panels().error, None);
        let uv = pos2(1293.0, 305.0);
        drag(&mut window, "picture moved, 3D", on, on + vec2(60.0, 0.0));
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.brush.size = 0.1;
        drag(&mut window, "brush, 3D", on - vec2(40.0, 0.0), on + vec2(40.0, 10.0));
        window.key(Key::E, Modifiers::NONE);
        drag(&mut window, "eraser, 3D", on - vec2(40.0, 20.0), on + vec2(40.0, -20.0));
        window.key(Key::B, Modifiers::NONE);
        (0..40).for_each(|_| window.drag(on - vec2(40.0, 0.0), on + vec2(40.0, 10.0)));
        drag(&mut window, "brush, 3D, after 40 strokes", on - vec2(40.0, 0.0), on + vec2(40.0, 10.0));
        window.key(Key::M, Modifiers::NONE);
        window.panels().tool.select.shape = Shape::Rectangle;
        drag(&mut window, "rectangle, 3D", on - vec2(30.0, 30.0), on + vec2(30.0, 30.0));
        window.key(Key::T, Modifiers::NONE);
        drag(&mut window, "part moved, 3D", on, on + vec2(40.0, 10.0));
        drag(&mut window, "part moved again, 3D", on + vec2(40.0, 10.0), on);
        let start = Instant::now();
        window.key(Key::M, Modifiers::NONE);
        println!("  part put down {:?}", start.elapsed());
        let start = Instant::now();
        window.key(Key::Delete, Modifiers::NONE);
        println!("  deleted {:?}", start.elapsed());
        assert_eq!(window.panels().error, None);

        // flat on a texture, with others beside it to catch it
        window.key(Key::P, Modifiers::NONE);
        window.panels().tool.hand = Hand::Another;
        window.panels().tool.placing.picture_size = 0.5;
        [vec2(-60.0, 40.0), vec2(60.0, 40.0), vec2(0.0, 0.0)].into_iter().for_each(|way| window.click(uv + way));
        window.panels().tool.hand = Hand::Chosen;
        drag(&mut window, "picture moved, UV", uv, uv + vec2(30.0, 10.0));
        let uv = uv + vec2(30.0, 10.0);
        let before = flat(&window);
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.brush.size = 0.03;
        drag(&mut window, "brush, UV", uv - vec2(5.0, 0.0), uv + vec2(5.0, 2.0));
        assert!(flat(&window) != before && window.panels().error.is_none());
    }
}

struct Window {
    ctx: egui::Context,
    screen: OffScreen,
    app: App,
}

impl Window {
    /// Keeps its files in a folder of the test's own, not in the user's.
    fn open(class: &str) -> Self {
        let thread = std::thread::current();
        let test = thread.name().unwrap().rsplit(':').next().unwrap();
        let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("data").join(test);
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        Self::open_in(class, folder)
    }

    fn open_in(class: &str, data: PathBuf) -> Self {
        let mut window = Self::start(Some(class), data, SIZE);
        let start = Instant::now();
        while window.app.panels().is_none_or(|panels| panels.open.is_none()) {
            assert!(start.elapsed() < Duration::from_secs(60), "{class} did not open");
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        window.frame(vec![]); // takes away the waiting window
        println!("{class} opened after {:?}", start.elapsed());
        window
    }

    /// As the program starts, without waiting for anything.
    fn start(class: Option<&str>, data: PathBuf, size: [u32; 2]) -> Self {
        // a server that is not there, except for the test of updates
        let nowhere = "http://127.0.0.1:9".to_owned();
        let releases = Releases { latest: nowhere.clone(), files: nowhere, https_only: false };
        let program = data.with_extension("program").join("armalivery.exe");
        Self::start_in(class, data, size, releases, program)
    }

    fn start_in(class: Option<&str>, data: PathBuf, size: [u32; 2], releases: Releases, program: PathBuf) -> Self {
        let settings = data.join("settings.json");
        // it would be asked for a style and a setup
        if !settings.exists() {
            fs::create_dir_all(&data).unwrap();
            fs::write(settings, r#"{"welcomed":true}"#).unwrap();
        }
        Self::start_as_it_is(class, data, size, releases, program)
    }

    fn start_as_it_is(
        class: Option<&str>,
        data: PathBuf,
        size: [u32; 2],
        releases: Releases,
        program: PathBuf,
    ) -> Self {
        let (ctx, screen) = (egui::Context::default(), OffScreen::new(size));
        let gpu = screen.gpu();
        let documents = Some(data.with_extension("documents"));
        let places = Places { index: index().to_owned(), documents, data, program, releases };
        let app = App::new(&ctx, gpu, class.map(str::to_owned), places);
        Self { ctx, screen, app }
    }

    fn panels(&mut self) -> &mut Panels {
        self.app.panels().unwrap()
    }

    fn opened(&self) -> &OpenVehicle {
        self.app.opened().unwrap()
    }

    /// Reads a project from its file, also when it is open.
    fn reopen(&mut self, project: &Path) {
        let ctx = self.ctx.clone();
        let panels = self.panels();
        if let Some(number) = panels.tab_of(project) {
            panels.close_tab(number);
        }
        panels.request(&ctx, Next::OpenProject(project.to_owned()));
    }

    /// Until nothing is being opened, saved or exported.
    fn wait(&mut self) {
        while self.panels().busy.is_some() {
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(self.panels().error, None);
        self.frame(vec![]);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(vec![event(true), event(false)]);
    }

    fn click(&mut self, pos: Pos2) {
        self.click_with(pos, Modifiers::NONE);
    }

    /// A button in the toolbar that opens a menu. It moves when others are added before it.
    fn click_menu(&mut self, pos: Pos2) {
        self.click(pos);
        assert!(egui::Popup::is_any_open(&self.ctx), "no menu button at {pos:?}");
    }

    fn drop_files(&mut self, paths: &[&Path]) {
        self.screen.drop_files(paths);
        self.frame(vec![]);
    }

    /// Clicks on the first such text that is seen.
    fn click_label(&mut self, label: &str) {
        self.frame(vec![]);
        let found = self.screen.texts.borrow().iter().find(|(text, _)| text == label).map(|(_, rect)| rect.center());
        self.click(found.unwrap_or_else(|| panic!("there is no \"{label}\"")));
    }

    fn shows(&self, label: &str) -> bool {
        self.screen.texts.borrow().iter().any(|(text, _)| text == label)
    }

    /// Until the list of models or the vehicle is there.
    fn is_ready(&mut self, is_ready: impl Fn(&Panels) -> bool) {
        while !self.app.panels().is_some_and(|panels| is_ready(panels)) {
            self.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        (0..12).for_each(|_| self.frame(vec![]));
    }

    /// Clicks on a line in a list of models.
    fn click_row(&mut self, class: &str) {
        self.frame(vec![]);
        let is_it = |text: &str| text.split(' ').next() == Some(class);
        let found = self.screen.texts.borrow().iter().find(|(text, _)| is_it(text)).map(|(_, rect)| rect.center());
        self.click(found.unwrap_or_else(|| panic!("{class} is not in the list")));
    }

    fn click_with(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.click_button(PointerButton::Primary, pos, modifiers);
    }

    fn click_button(&mut self, button: PointerButton, pos: Pos2, modifiers: Modifiers) {
        let button = |pressed| Event::PointerButton { pos, button, pressed, modifiers };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        let button = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![button(from, true)]);
        (1..=10).for_each(|step| self.frame(vec![Event::PointerMoved(from.lerp(to, step as f32 / 10.0))]));
        self.frame(vec![button(to, false)]);
    }

    /// Draws a stroke through all of the places.
    fn drag_along(&mut self, path: &[Pos2]) {
        let button = |pos, pressed| {
            let modifiers = Modifiers::NONE;
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
        };
        self.frame(vec![Event::PointerMoved(path[0])]);
        self.frame(vec![button(path[0], true)]);
        path.iter().for_each(|pos| self.frame(vec![Event::PointerMoved(*pos)]));
        self.frame(vec![button(path[path.len() - 1], false)]);
    }

    /// Changes the document as a panel does.
    fn change(&mut self, change: impl FnOnce(&mut Document)) {
        self.panels().step(|document| {
            change(document);
            document.commit();
        });
        self.frame(vec![]);
    }

    /// As the numbers in the toolbar do.
    fn change_transform(&mut self, change: impl FnOnce(&mut Placement)) {
        let panels = self.panels();
        let open = panels.open.as_mut().unwrap();
        let (vehicle, slot) = (&open.vehicle, open.slot);
        open.canvas.change_transform(vehicle, &panels.display, &mut panels.tool, slot, change).unwrap();
        self.frame(vec![]);
    }

    /// As the fields in the toolbar do, as one step.
    fn change_object(&mut self, change: impl FnOnce(&mut Placed)) {
        let panels = self.panels();
        let open = panels.open.as_mut().unwrap();
        open.canvas.change_object(&open.vehicle, &panels.display, &mut panels.tool, change).unwrap();
        self.change(|_| {});
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.app.work_in_background(&self.ctx);
        self.screen.frame(&self.ctx, |ui| self.app.show(ui), events);
    }
}

#[test]
#[ignore = "reads the installed game"]
fn a_project_given_at_the_start_is_opened() {
    let mut window = Window::open("C_Hatchback_01_F");
    let data = std::env::temp_dir().join("ArmaLiveryScratch").join("data").join("start-with-a-file");
    if data.exists() {
        fs::remove_dir_all(&data).unwrap();
    }
    let project = data.with_extension("armalivery");
    let ctx = window.ctx.clone();
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();

    let mut window = Window::start(project.to_str(), data, SIZE);
    let start = Instant::now();
    while window.app.panels().is_none_or(|panels| panels.open.is_none()) {
        assert!(start.elapsed() < Duration::from_secs(60), "the project did not open");
        window.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(window.opened().project.as_deref(), Some(project.as_path()));
    assert_eq!(window.opened().vehicle.class, "C_Hatchback_01_F");
}

/// What every vehicle's slots offer, and that all that the written files name is in the game. The files for the Orca go to
/// `%TEMP%\ArmaLiveryScratch\materials`.
#[test]
#[ignore = "reads the installed game"]
fn every_vehicle_can_have_materials() {
    let catalogue = catalogue();
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("materials");
    fs::create_dir_all(&folder).unwrap();
    let vehicles = catalogue.objects.iter().filter(|o| o.is_listed && o.category.subject() == Subject::Vehicle);
    let mut models = BTreeSet::new();
    let (mut offered, mut mixed, mut refused) = (0, BTreeSet::new(), BTreeSet::new());
    let (mut finished, mut impossible, mut unseen) = (0, BTreeSet::new(), BTreeSet::new());
    for object in vehicles.filter(|object| models.insert(&object.model)) {
        let mesh = Mesh::build(&catalogue, object, true).unwrap();
        let materials = Materials::read(&catalogue.files, &mesh);
        for (index, slot) in mesh.slots.iter().enumerate() {
            let about = |text: &str| format!("{} {}: {text}", object.class, slot.selection);
            match materials.others(index) {
                Some(Ok(others)) => {
                    offered += 1;
                    if !others.is_empty() {
                        mixed.insert(about(&others.join(", ")));
                    }
                }
                Some(Err(problem)) => {
                    refused.insert(about(&problem));
                }
                None => assert!(slot.triangles == 0 || slot.selection == SQUAD_LOGO, "{}", about("nothing")),
            }
        }
        let all: Vec<_> = (0..mesh.slots.len()).collect();
        // all that a finish can do
        let everything = Finish { relief: 0.5, heat: Some(1.0), ..Finish::ALL[4].1 };
        let mut document = with_spots(&mesh.slots, &[], None);
        let painted = with_spots(&mesh.slots, &all, Some(everything));
        let mut sees = |document: &Document, name: &str| {
            let sent = materials.to_send(&mesh.slots, document);
            impossible.extend(sent.problems.iter().map(|problem| format!("{} {name} {problem}", object.class)));
            for (number, slot, material) in &sent.materials {
                let Some(material) = material else { continue };
                let made = material.files(document, *slot).unwrap();
                let text = made.text(|ending| format!(r"C:\{ending}.paa"));
                finished += usize::from(name == "finish" && made.textures.len() == 3);
                for texture in text.lines().filter_map(|line| line.trim().strip_prefix("texture = \"")) {
                    let texture = texture.trim_end_matches("\";");
                    let is_there = texture.starts_with('#')
                        || made.textures.iter().any(|map| texture == format!(r"C:\{}.paa", map.ending))
                        || catalogue.files.find(texture, ".paa").is_some();
                    assert!(is_there, "{} {number}: {texture}", object.class);
                }
                if object.class.starts_with("O_Heli_Light_02") {
                    fs::write(folder.join(format!("orca_{number}_{name}.rvmat")), text).unwrap();
                }
            }
        };
        sees(&painted, "finish");
        let glowing = SlotMaterial { preset: None, glow: true };
        let all = [("game", SlotMaterial::default()), ("Glow", glowing)];
        for (name, chosen) in all.into_iter().chain(Preset::ALL.map(|preset| (preset.label(), made_of(preset)))) {
            mesh.slots.iter().for_each(|slot| materials::choose(&mut document, &slot.origin.key, chosen));
            sees(&document, name);
            for (index, slot) in mesh.slots.iter().enumerate() {
                if let (Some(Ok(_)), Err(error)) = (materials.others(index), materials.surface(index, [64; 2], chosen))
                {
                    unseen.insert(format!("{} {}: {error:#}", object.class, slot.selection));
                }
            }
        }
    }
    println!("{finished} slots with a finish, {} impossible", impossible.len());
    impossible.iter().for_each(|line| println!("  {line}"));
    println!("{} slots that the 3D view shows plain", unseen.len());
    unseen.iter().for_each(|line| println!("  {line}"));
    println!("{offered} slots of {} models, {} mixed, {} refused", models.len(), mixed.len(), refused.len());
    mixed.iter().chain(&refused).for_each(|line| println!("  {line}"));
    assert!(offered > 200);
}

/// How materials and finishes look in the 3D view, and that they can be switched off. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\preview`, for other vehicles too: `ARMALIVERY_CLASSES`, with commas between them.
#[test]
#[ignore = "reads the installed game"]
fn the_3d_view_shows_materials_and_finishes() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("preview");
    fs::create_dir_all(&folder).unwrap();
    let classes = std::env::var("ARMALIVERY_CLASSES").unwrap_or("B_Heli_Transport_01_F".into());
    for class in classes.split(',') {
        let mut window = Window::open(class);
        println!("{:?}", window.opened().vehicle.problems);
        window.panels().display.grid = false;
        let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
        camera.zoom(0.55, camera.ray(glam::Vec2::ZERO, 1.2), None);
        let shot = |window: &mut Window, name: &str| {
            window.frame(vec![egui::Event::PointerGone]); // and with it the ring of the brush
            (0..3).for_each(|_| window.frame(vec![]));
            let path = folder.join(format!("{class}_{name}.png"));
            window.screen.save(&path);
            view_of(&path)
        };
        let differ = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 24).count();
        let game = shot(&mut window, "1_game");
        window.panels().display.materials = false;
        let plain = shot(&mut window, "0_plain");
        window.panels().display.materials = true;

        // four stripes, each on a layer of its own
        for (number, (_, finish)) in Finish::ALL.into_iter().enumerate() {
            if number > 0 {
                window.panels().step(Document::add_layer);
            }
            window.panels().tool.colour = [200, 30, 30];
            let y = 490.0 + 36.0 * number as f32;
            window.drag(pos2(380.0, y), pos2(800.0, y));
            window.panels().step(|document| {
                document.change_layer(document.active(), |layer| layer.finish = Some(finish));
                document.commit();
            });
        }
        let finishes = shot(&mut window, "2_finishes");
        window.panels().display.materials = false;
        let without = shot(&mut window, "3_finishes_off");
        window.panels().display.materials = true;
        assert!(differ(&finishes, &without) > 1000, "{class}");
        window.panels().display.sun.turn = 200.0;
        let turned = shot(&mut window, "4_light_turned");
        assert!(differ(&finishes, &turned) > 1000, "{class}");

        let count = window.opened().canvas.document.layers().len();
        for _ in 0..count {
            window.key(Key::Z, Modifiers::COMMAND); // the finishes and the layers
            window.key(Key::Z, Modifiers::COMMAND);
            window.key(Key::Z, Modifiers::COMMAND);
        }
        window.panels().display.sun = Display::default().sun;
        // nothing is left of them
        assert!(differ(&shot(&mut window, "5_undone"), &game) < 200, "{class}");
        let glowing = ("Glow", SlotMaterial { preset: None, glow: true });
        let all = || Preset::ALL.map(|preset| (preset.label(), made_of(preset))).into_iter().chain([glowing]);
        for (name, chosen) in all() {
            let open = window.panels().open.as_mut().unwrap();
            for slot in &open.vehicle.mesh.slots {
                materials::choose(&mut open.canvas.document, &slot.origin.key, chosen);
            }
            open.canvas.document.commit();
            let shown = shot(&mut window, &format!("6_{name}"));
            // paint that is matte already looks the same
            assert!(name == "Matte" || differ(&shown, &plain) > 1000, "{class} {name}");
        }
        for _ in all() {
            window.key(Key::Z, Modifiers::COMMAND);
        }

        // what else a finish does
        let wear = |kind| Finish { pattern: Some(Pattern::new(kind)), ..Finish::NONE };
        let others = [
            Finish { relief: 1.0, ..Finish::NONE },
            Finish { relief: -1.0, alone: true, ..Finish::NONE },
            wear(PatternKind::Scratches),
            wear(PatternKind::Chips),
            wear(PatternKind::Grime),
        ];
        for (number, finish) in others.into_iter().enumerate() {
            if number > 0 {
                window.panels().step(Document::add_layer);
            }
            let y = 480.0 + 36.0 * number as f32;
            window.drag(pos2(380.0, y), pos2(800.0, y));
            window.panels().step(|document| {
                document.change_layer(document.active(), |layer| layer.finish = Some(finish));
                document.commit();
            });
        }
        let others = shot(&mut window, "7_others");
        assert!(differ(&others, &game) > 1000, "{class}");

        // from nearby: raised, cut in, and chipped down to metal that is cut in a little
        let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
        camera.zoom(0.35, camera.ray(glam::Vec2::ZERO, 1.2), None);
        window.panels().display.sun.turn = 60.0;
        let chipped = Finish { relief: -0.4, pattern: Some(Pattern::new(PatternKind::Chips)), ..Finish::ALL[3].1 };
        let others = [
            Finish { relief: 1.0, ..Finish::ALL[1].1 },
            Finish { relief: -1.0, ..Finish::ALL[1].1 },
            chipped,
            Finish { pattern: Some(Pattern::new(PatternKind::Scratches)), ..Finish::ALL[2].1 },
        ];
        for (number, finish) in others.into_iter().enumerate() {
            window.panels().step(Document::add_layer);
            window.panels().tool.colour = [120, 130, 140];
            let y = 400.0 + 100.0 * number as f32;
            window.drag(pos2(250.0, y), pos2(850.0, y));
            window.panels().step(|document| {
                document.change_layer(document.active(), |layer| layer.finish = Some(finish));
                document.commit();
            });
        }
        window.click_label("Material");
        window.click_label("Relief, wear and heat");
        (0..12).for_each(|_| window.frame(vec![]));
        shot(&mut window, "8_near");
    }
}

/// The pixels of the 3D view in a picture of the window.
fn view_of(path: &Path) -> Vec<u8> {
    let mut reader = png::Decoder::new(std::io::BufReader::new(fs::File::open(path).unwrap())).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let row = reader.next_frame(&mut pixels).unwrap().line_size;
    let (pixel, view) = (row / SIZE[0] as usize, [75..1015, 145..880]);
    pixels
        .chunks(row)
        .take(view[1].end)
        .skip(view[1].start)
        .flat_map(|row| &row[view[0].start * pixel..view[0].end * pixel])
        .copied()
        .collect()
}

/// Chooses a material for the Orca in the Material tab, sends it and takes it away again. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\materials`.
#[test]
#[ignore = "reads the installed game"]
fn a_material_is_chosen_and_sent() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("materials");
    let sent = folder.join("profile");
    if sent.exists() {
        fs::remove_dir_all(&sent).unwrap();
    }
    fs::create_dir_all(&folder).unwrap();
    let live = sent.join("missions/ArmaLivery_live_test.VR/live");
    let send = |window: &Window, number: u32| {
        live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
        fs::read_to_string(live.join(format!("manifest_{number}.txt"))).unwrap()
    };
    let mut window = Window::open("O_Heli_Light_02_unarmed_F");
    window.click_label("Material");
    window.click_label("Whole slot");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("1_samples.png"));
    window.click_label("Carbon");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("2_carbon.png"));
    assert!(window.opened().canvas.document.has_unsaved_changes());
    window.key(Key::Z, Modifiers::COMMAND);
    window.click_label("Chrome");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("2_chosen.png"));
    assert!(send(&window, 1).ends_with(r#",[[0,"live\1_0_0.rvmat"]]]]"#));
    assert!(fs::read_to_string(live.join("1_0_0.rvmat")).unwrap().contains("fresnel(4.6,6.5)"));

    // glow is a tick of its own, with a warning as long as it is there
    let is_warned = |window: &Window| {
        let texts = window.screen.texts.borrow();
        texts.iter().any(|(text, _)| text.contains("The whole texture glows"))
    };
    assert!(!is_warned(&window));
    window.click_label("Glow");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("2_glow.png"));
    assert!(is_warned(&window));
    send(&window, 2);
    let text = fs::read_to_string(live.join("2_0_0.rvmat")).unwrap();
    assert!(text.contains("emmisive[] = {50, 50, 50, 1};") && text.contains("fresnel(4.6,6.5)"));
    window.key(Key::Z, Modifiers::COMMAND);
    (0..2).for_each(|_| window.frame(vec![]));
    assert!(!is_warned(&window));

    // exported with its maps for a mission, which every variant has
    window.panels().tool.brush.size = 0.8;
    window.panels().tool.colour = [60, 62, 66];
    let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
    camera.frame(Vec3::new(-1.0, -1.0, -2.0), Vec3::new(1.0, 1.0, 1.0));
    window.frame(vec![]);
    window.drag(pos2(470.0, 480.0), pos2(640.0, 480.0));
    assert!(window.opened().canvas.document.is_painted(0));
    window.change(|document| {
        document.change_layer(document.active(), |layer| layer.finish = Some(Finish::ALL[5].1));
    });
    window.screen.save(&folder.join("4_carbon_layer.png"));
    let mission = folder.join("Export.VR");
    if mission.exists() {
        fs::remove_dir_all(&mission).unwrap();
    }
    fs::create_dir_all(mission.join("textures")).unwrap();
    fs::write(mission.join("mission.sqm"), "").unwrap();
    let to_send = folder.join("to_send");
    if to_send.exists() {
        fs::remove_dir_all(&to_send).unwrap();
    }
    fs::create_dir_all(&to_send).unwrap();
    let ctx = window.ctx.clone();
    window.panels().export_to(&ctx, &to_send);
    window.wait();
    let Some(Dialog::Exported(export)) = &window.panels().dialog else { panic!("not exported") };
    assert_eq!(export.existing().len(), export.files().len());
    assert!(!export.files().iter().any(|file| file.ends_with("_editor.rvmat")));
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("5_to_send.png"));
    window.click_label("Close");
    window.panels().export_to(&ctx, &mission.join("textures"));
    window.wait();
    assert_eq!(window.panels().error, None);
    let Some(Dialog::Exported(export)) = &window.panels().dialog else { panic!("not exported") };
    println!("{:?}\n{}\n{:#?}", export.files(), export.snippet(), export.notes());
    assert!(export.snippet().contains("setObjectMaterial [_slot, _path]"));
    assert_eq!(export.existing().len(), export.files().len());
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("5_exported.png"));
    window.click_label("Close");
    (0..2).for_each(|_| window.key(Key::Z, Modifiers::COMMAND));

    // another variant keeps it
    let ctx = window.ctx.clone();
    window.panels().switch_variant(&ctx, "O_Heli_Light_02_dynamicLoadout_F", None);
    window.wait();
    assert_eq!(window.opened().vehicle.class, "O_Heli_Light_02_dynamicLoadout_F");
    assert!(send(&window, 3).contains(r"3_0_0.rvmat"));

    window.click_label("As the game");
    let manifest = send(&window, 4);
    assert!(!manifest.contains("rvmat") && manifest.ends_with(r##",[[0,"#reset"]]]]"##), "{manifest}");

    // a slot with mirrors and lamps says so
    let mut window = Window::open("C_SUV_01_F");
    window.click_label("Material");
    window.click_label("Whole slot");
    window.click_label("Glossy");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("3_mixed.png"));
    let note = "mirrors, lamps lose their own material";
    assert!(window.screen.texts.borrow().iter().any(|(text, _)| text.contains(note)));
}

/// A layer of carbon fibre and one of metallic paint beside each other, near enough to see the grain. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\grain`.
#[test]
#[ignore = "reads the installed game"]
fn a_layer_is_made_of_carbon_or_metallic_paint() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("grain");
    fs::create_dir_all(&folder).unwrap();
    for class in ["O_Heli_Light_02_unarmed_F", "C_Hatchback_01_F"] {
        let mut window = Window::open(class);
        window.click_label("Material");
        let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
        camera.frame(Vec3::new(-0.8, -0.8, -1.2), Vec3::new(0.8, 0.8, 0.8));
        window.frame(vec![]);
        window.panels().tool.brush.size = 0.35;
        for (number, colour) in [[50, 52, 56], [30, 70, 160]].into_iter().enumerate() {
            if number > 0 {
                window.panels().step(Document::add_layer);
            }
            window.panels().tool.colour = colour;
            let y = 420.0 + 130.0 * number as f32;
            window.drag(pos2(400.0, y), pos2(760.0, y));
            let before = window.opened().canvas.document.flatten(0);
            window.change(|document| {
                document.change_layer(document.active(), |layer| layer.finish = Some(Finish::ALL[5 + number].1));
            });
            assert!(window.opened().canvas.document.flatten(0) != before, "the grain is in the colours");
        }
        window.frame(vec![Event::PointerGone]);
        (0..4).for_each(|_| window.frame(vec![]));
        window.screen.save(&folder.join(format!("{class}.png")));

        // and it is there again when the project is opened
        let before = window.opened().canvas.document.flatten(0);
        let (project, ctx) = (folder.join("grain.armalivery"), window.ctx.clone());
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        window.reopen(&project);
        window.wait();
        assert!(window.opened().canvas.document.flatten(0) == before);
    }
}

/// All HEMTTs in one colour have the files of one cab. They stay in `%TEMP%\ArmaLiveryScratch\variants.Altis`.
#[test]
#[ignore = "reads the installed game"]
fn variants_share_their_materials() {
    let mission = std::env::temp_dir().join("ArmaLiveryScratch").join("variants.Altis");
    if mission.exists() {
        fs::remove_dir_all(&mission).unwrap();
    }
    fs::create_dir_all(&mission).unwrap();
    fs::write(mission.join("mission.sqm"), "").unwrap();
    let mut window = Window::open("B_Truck_01_transport_F");
    let key = window.opened().vehicle.mesh.slots[0].origin.key.clone();
    for preset in [Preset::Carbon, Preset::Chrome] {
        window.change(|document| materials::choose(document, &key, made_of(preset)));
        let folder = mission.join(format!("{preset:?}"));
        fs::create_dir_all(&folder).unwrap();
        let (start, ctx) = (Instant::now(), window.ctx.clone());
        window.panels().export_to(&ctx, &folder);
        window.wait();
        println!("{preset:?} exported in {:?}", start.elapsed());
        let Some(Dialog::Exported(export)) = window.panels().dialog.take() else { panic!("not exported") };
        println!("{:?}\n{:?}", export.files(), export.problems);
        assert!(export.codes.len() > 4, "{}", export.codes.len());
        let rvmats = export.files().iter().filter(|file| file.ends_with(".rvmat")).count();
        assert_eq!(rvmats, if preset == Preset::Carbon { 7 } else { 1 });
    }
}

/// Two gloss stripes on the Ghost Hawk, sent, saved and opened again. Says how exactly the rest of the slot keeps its shine.
/// Pictures go to `%TEMP%\ArmaLiveryScratch\finishes`.
#[test]
#[ignore = "reads the installed game"]
fn a_layer_has_a_finish() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("finishes");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(&folder).unwrap();
    let sent = folder.join("profile");
    let live = sent.join("missions").join("ArmaLivery_live_test.VR").join("live");
    let mut window = Window::open("B_Heli_Transport_01_F");
    let untouched: Vec<_> = (0..2).map(|slot| window.opened().canvas.document.flatten(slot)).collect();
    window.drag(pos2(420.0, 520.0), pos2(760.0, 520.0));
    window.drag(pos2(420.0, 600.0), pos2(760.0, 600.0));
    let painted: Vec<_> = (0..2).filter(|&slot| window.opened().canvas.document.is_painted(slot)).collect();
    assert!(!painted.is_empty());
    window.click_label("Material");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("1_samples.png"));
    window.click_label("Gloss");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("2_gloss.png"));
    let finish = |window: &Window| window.opened().canvas.document.layers()[0].finish;
    assert_eq!(finish(&window), Some(Finish::ALL[2].1));

    live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
    println!("{}", fs::read_to_string(live.join("manifest_1.txt")).unwrap());
    for &slot in &painted {
        let text = fs::read_to_string(live.join(format!("1_0_{slot}.rvmat"))).unwrap();
        println!("{text}");
        assert!(text.contains("specular[] = {0.98, 0.98, 0.98, 1};") && text.contains("specularPower = 242;"));
        let read = |bytes: &[u8]| Paa::parse(bytes).unwrap().decode(0).unwrap();
        let map = read(&fs::read(live.join(format!("1_0_{slot}_smdi.paa"))).unwrap());
        let own = format!(r"a3\air_f_beta\heli_transport_01\data\heli_transport_01_ext0{}_smdi.paa", slot + 1);
        let own = read(&window.app.panels().unwrap().catalogue.files.read(&own).unwrap());
        let document = &window.opened().canvas.document;
        assert_eq!([map.width, map.height], document.slots()[slot].size());
        let layer = &document.layers()[0];
        let (mut off, mut before, mut after, mut levels, mut count) =
            ([0.0; 2], [0.0; 2], [0.0; 2], BTreeSet::new(), 0);
        let mut gloss = 0;
        for (number, pixel) in map.rgba.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (number as u32 % map.width, number as u32 / map.width);
            if layer.is_painted_at(slot, [x, y]) {
                gloss += usize::from(pixel[1] > 245 && pixel[2] > 245);
                continue;
            }
            let step = map.width / own.width;
            let game = &own.rgba[((y / step * own.width + x / step) * 4) as usize..][..4];
            for (channel, (old, new)) in [(0.071, 0.98), (110.0, 242.0)].into_iter().enumerate() {
                let share = |pixel: &[u8]| f64::from(pixel[channel + 1]) / 255.0;
                let (old, new) = (share(game) * old, share(pixel) * new);
                off[channel] += (old - new).abs();
                before[channel] += old;
                after[channel] += new;
            }
            levels.insert(pixel[1]);
            count += 1;
        }
        let mean = |sums: [f64; 2]| sums.map(|sum| sum / f64::from(count));
        println!(
            "slot {slot}: {gloss} texels of gloss; the rest: strength and sharpness {:?} before, {:?} after, off by {:?}, \
             strengths used: {levels:?}",
            mean(before),
            mean(after),
            mean(off)
        );
        assert!(gloss > 1000);
    }

    // its colours go, and come back with the project
    window.click_label("Finish only");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("3_finish_only.png"));
    assert!((0..2).all(|slot| window.opened().canvas.document.flatten(slot) == untouched[slot]));
    let before = finish(&window);
    assert!(before.unwrap().alone);
    let ctx = window.ctx.clone();
    let project = folder.join("stripes.armalivery");
    window.panels().save_to(&ctx, project.clone(), None);
    window.wait();
    window.reopen(&project);
    window.wait();
    assert_eq!(finish(&window), before);
    live::send(&sent, World::Vr, &[live::Item::of(window.opened())]).unwrap();
    let manifest = fs::read_to_string(live.join("manifest_2.txt")).unwrap();
    assert!(
        manifest.contains(&format!(r#"[{},"live\2_0_"#, painted[0])) && !manifest.contains("_co.paa"),
        "{manifest}"
    );

    window.key(Key::Z, Modifiers::COMMAND); // nothing to undo in a project that was just opened
    window.click_label("As the game");
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(finish(&window), before);
}

/// Every style with every setup, in a small and in a large window, and what asks for them. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\styles`.
#[test]
#[ignore = "reads the installed game"]
fn every_style_goes_with_every_setup() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("styles");
    for size in [[1280, 720], [1920, 1080]] {
        let data = folder.join(format!("data {}", size[0]));
        if data.exists() {
            fs::remove_dir_all(&data).unwrap();
        }
        let mut window = Window::start(Some("B_GEN_Van_02_vehicle_F"), data, size);
        while window.app.panels().is_none_or(|panels| panels.open.is_none()) {
            window.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
        window.key(Key::Num1, Modifiers::NONE);
        let middle = pos2(size[0] as f32 * 0.45, size[1] as f32 * 0.55);
        for (name, colour, y) in [("Navy stripe", [28, 47, 102], 20.0), ("Chalk line", [240, 239, 232], -20.0)] {
            window.panels().tool.colour = colour;
            window.change(|document| {
                document.add_layer();
                document.change_layer(document.active(), |layer| layer.name = name.into());
            });
            window.drag(middle + vec2(-60.0, y), middle + vec2(60.0, y));
        }
        window.change(|document| {
            document.change_layer(2, |layer| layer.finish = Some(Finish::ALL[4].1));
        });
        for (style, name, _) in Style::ALL {
            for setup in [PanelSetup::Standard, PanelSetup::Painter, PanelSetup::Guided] {
                let look = &mut window.panels().settings.now.look;
                (look.style, look.setup) = (style, setup);
                let kinds: &[Kind] = match setup {
                    PanelSetup::Guided => &[Kind::Eyedropper],
                    _ => &[
                        Kind::Brush,
                        Kind::Eraser,
                        Kind::Clone,
                        Kind::Fill,
                        Kind::Eyedropper,
                        Kind::Select,
                        Kind::Transform,
                        Kind::Text,
                        Kind::Picture,
                    ],
                };
                let mut tops = Vec::new();
                for &kind in kinds {
                    window.panels().tool.kind = kind;
                    (0..4).for_each(|_| window.frame(vec![]));
                    let about = format!("{}_{name}_{setup:?}_{kind:?}", size[0]);
                    tops.push(fits(&window, size, &about));
                    if kind == Kind::Brush || setup == PanelSetup::Guided {
                        window.screen.save(&folder.join(format!("{about}.png")));
                    }
                }
                assert!(tops.iter().all(|top| *top == tops[0]), "{name} {setup:?}: the views move: {tops:?}");
                if setup == PanelSetup::Guided {
                    for step in [Step::Choose, Step::Base, Step::Add, Step::Finish, Step::Game] {
                        window.panels().go_to_step(step);
                        if step == Step::Add {
                            window.click_label("Add lettering");
                        }
                        (0..4).for_each(|_| window.frame(vec![]));
                        let about = format!("{}_{name}_{setup:?}_{step:?}", size[0]);
                        fits(&window, size, &about);
                        window.screen.save(&folder.join(format!("{about}.png")));
                    }
                }
            }
            window.panels().settings.now.look.setup = PanelSetup::Standard;
            window.panels().settings_window.is_open = true;
            (0..12).for_each(|_| window.frame(vec![]));
            let about = format!("{}_{name}_settings", size[0]);
            fits(&window, size, &about);
            window.screen.save(&folder.join(format!("{about}.png")));
            window.panels().settings_window.is_open = false;
            window.click_label("Material");
            (0..4).for_each(|_| window.frame(vec![]));
            window.screen.save(&folder.join(format!("{}_{name}_material.png", size[0])));
            window.click_label("Layers");
        }
        assert_eq!(window.panels().error, None);
    }
}

/// Nothing that is written is beyond the window's edges, and the bars over the views have a single row each. Where these end.
fn fits(window: &Window, size: [u32; 2], about: &str) -> f32 {
    let texts = window.screen.texts.borrow();
    for (text, rect) in texts.iter().filter(|(text, _)| !text.trim().is_empty()) {
        let is_inside = rect.left() >= 0.0 && rect.right() <= size[0] as f32 && rect.top() >= 0.0;
        assert!(is_inside, "{about}: \"{text}\" is at {rect:?}");
    }
    let (_, views) = texts.iter().find(|(text, _)| text == "Frame").unwrap();
    assert!(views.top() < 150.0, "{about}: the bars take {} points", views.top());
    views.top()
}

/// The window that asks for a style and a setup, after an update and at the first start, and the tutorial. Pictures go to
/// `%TEMP%\ArmaLiveryScratch\welcome`.
#[test]
#[ignore = "reads the installed game"]
fn asks_once_for_a_style_and_a_setup() {
    let folder = std::env::temp_dir().join("ArmaLiveryScratch").join("welcome");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    let start = |data: &Path, class| {
        let nowhere = "http://127.0.0.1:9".to_owned();
        let releases = Releases { latest: nowhere.clone(), files: nowhere, https_only: false };
        let program = data.with_extension("program").join("armalivery.exe");
        let mut window = Window::start_as_it_is(class, data.to_owned(), [1280, 720], releases, program);
        window.is_ready(|panels| class.is_none() || panels.open.is_some());
        window
    };
    let kept = |data: &Path| -> serde_json::Value {
        serde_json::from_slice(&fs::read(data.join("settings.json")).unwrap()).unwrap()
    };

    // somebody who had it before
    let data = folder.join("update");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("settings.json"), r#"{"look":{"scale":1.0,"background":[27,30,34],"autosave":5}}"#).unwrap();
    let mut window = start(&data, None);
    assert!(window.shows("ArmaLivery has new styles and setups") && !window.shows("Start the tutorial"));
    window.screen.save(&folder.join("update.png"));
    window.key(Key::Escape, Modifiers::NONE);
    window.click_label("Booth");
    window.click_label("Painter");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("update_booth.png"));
    window.click_label("Keep it as it was");
    window.frame(vec![]);
    let look = window.panels().settings.now.look.clone();
    assert_eq!((look.style, look.setup, look.background), (Style::Classic, PanelSetup::Standard, None));
    assert!(window.panels().welcome.is_none() && window.panels().error.is_none());
    assert_eq!(kept(&data)["welcomed"], true);
    drop(window);
    let mut window = start(&data, None);
    assert!(window.panels().welcome.is_none(), "it was asked already");
    drop(window);

    fs::write(data.join("settings.json"), "{}").unwrap();
    let mut window = start(&data, None);
    window.click_label("Cockpit");
    window.click_label("Use this");
    assert!(window.panels().welcome.is_none());
    assert_eq!(kept(&data)["look"]["style"], "cockpit");
    drop(window);

    // somebody new, without and with the tutorial
    let data = folder.join("skip");
    let mut window = start(&data, None);
    assert!(window.shows("Welcome to ArmaLivery") && !window.shows("Keep it as it was"));
    window.screen.save(&folder.join("new.png"));
    window.click_label("Neutral");
    (0..12).for_each(|_| window.frame(vec![])); // with other letters everything is laid out anew
    window.click_label("Skip the tutorial");
    (0..12).for_each(|_| window.frame(vec![]));
    assert!(!window.panels().guide.is_tutorial && window.shows("Guided tutorial"));
    window.screen.save(&folder.join("start_screen.png"));
    assert_eq!(kept(&data)["look"]["style"], "neutral");
    window.click_label("Guided tutorial");
    assert!(window.panels().guide.is_tutorial);
    drop(window);

    let data = folder.join("tutorial");
    let mut window = start(&data, None);
    window.click_label("Painter");
    window.click_label("Start the tutorial");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("tutorial_1.png"));
    assert!(window.shows("What do you want to paint?") && window.shows("Leave the tutorial"));
    let ctx = window.ctx.clone();
    window.panels().request(&ctx, Next::OpenClass("B_GEN_Van_02_vehicle_F".into()));
    window.wait();
    (0..12).for_each(|_| window.frame(vec![]));
    assert!(window.shows("Tutorial, step 2 of 5"), "a vehicle was chosen");

    // all of it is one step
    let version = window.opened().canvas.document.version();
    let before = window.opened().canvas.document.flatten(0);
    window.panels().tool.colour = [200, 100, 30];
    window.click_label("Colour the whole vehicle");
    window.frame(vec![]);
    let document = &window.opened().canvas.document;
    assert_eq!((document.version(), document.layers()[0].name.as_str()), (version + 1, "Base colour"));
    assert!(document.flatten(0) != before);
    window.screen.save(&folder.join("tutorial_2.png"));
    let layers = document.layers().len();
    window.panels().tool.colour = [30, 100, 200];
    window.click_label("Colour the whole vehicle");
    assert_eq!(window.opened().canvas.document.layers().len(), layers, "it is the same layer again");
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(window.opened().canvas.document.flatten(0) == before);

    window.click_label("Next: stripes and lettering");
    window.click_label("Paint a stripe");
    window.drag(pos2(560.0, 420.0), pos2(640.0, 440.0));
    assert!(window.opened().canvas.document.flatten(0) != before);
    window.click_label("Next: finish");
    window.click_label("Next: in the game");
    window.frame(vec![]);
    window.screen.save(&folder.join("tutorial_5.png"));
    window.click_label("End the tutorial");
    (0..4).for_each(|_| window.frame(vec![]));
    assert!(!window.panels().guide.is_tutorial && window.shows("Colour and brush"));
    assert_eq!(kept(&data)["look"]["setup"], "painter", "the setup is the one that was chosen");
    assert_eq!(window.panels().error, None);
}

/// Panels that were moved are where they were left, in each setup; V goes to the other view.
#[test]
#[ignore = "reads the installed game"]
fn panels_stay_where_they_are_put() {
    let data = std::env::temp_dir().join("ArmaLiveryScratch").join("panels");
    if data.exists() {
        fs::remove_dir_all(&data).unwrap();
    }
    let start = || {
        let mut window = Window::start(Some("B_GEN_Van_02_vehicle_F"), data.clone(), [1280, 720]);
        window.is_ready(|panels| panels.open.is_some());
        window
    };
    let edge = |window: &mut Window| {
        window.frame(vec![]);
        window.screen.texts.borrow().iter().find(|(text, _)| text == "UV").unwrap().1.left()
    };
    let mut window = start();
    let first = edge(&mut window);
    window.drag(pos2(820.0, 300.0), pos2(700.0, 300.0));
    let moved = edge(&mut window);
    assert!((first - moved - 120.0).abs() < 10.0, "from {first} to {moved}");
    eframe::App::on_exit(&mut window.app);
    drop(window);

    let mut window = start();
    assert!((edge(&mut window) - moved).abs() < 1.0);
    window.panels().settings.now.look.setup = PanelSetup::Painter;
    (0..4).for_each(|_| window.frame(vec![]));
    assert!(window.shows("Frame") && !window.shows("Wireframe"), "the 3D view is in front");
    window.key(Key::V, Modifiers::NONE);
    (0..4).for_each(|_| window.frame(vec![]));
    assert!(window.shows("Wireframe") && !window.shows("Frame"));
    window.key(Key::V, Modifiers::NONE);
    (0..4).for_each(|_| window.frame(vec![]));
    assert!(window.shows("Frame") && !window.shows("Wireframe"));

    window.panels().settings.now.look.setup = PanelSetup::Standard;
    (0..4).for_each(|_| window.frame(vec![]));
    assert!((edge(&mut window) - moved).abs() < 1.0, "each setup has its own");
    // where a skin is to be in a mission is asked for, kept, and in the code
    window.change(|document| document.change_layer(0, |layer| layer.name = "Paint".into()));
    window.drag(pos2(300.0, 420.0), pos2(360.0, 430.0));
    let (ctx, out) = (window.ctx.clone(), data.join("van_skin1"));
    fs::create_dir_all(&out).unwrap();
    window.panels().ask_for_skin_folder(&ctx, out.clone());
    (0..12).for_each(|_| window.frame(vec![]));
    window.click_label("textures");
    window.key(Key::A, Modifiers::COMMAND);
    window.frame(vec![Event::Text(r"..\skins".into())]);
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&data.join("skin_folder_wrong.png"));
    window.click_label("Export"); // it cannot be clicked
    assert!(matches!(window.panels().dialog, Some(Dialog::SkinFolder(..))));
    window.click_label(r"..\skins");
    window.key(Key::A, Modifiers::COMMAND);
    window.frame(vec![Event::Text(r"Data\Textures\Vehicles\Police\van_skin1".into())]);
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&data.join("skin_folder.png"));
    window.key(Key::Enter, Modifiers::NONE);
    window.wait();
    let Some(Dialog::Exported(export)) = window.panels().dialog.take() else { panic!("not exported") };
    assert!(export.snippet().contains(r#", "Data\Textures\Vehicles\Police\van_skin1\"#), "{}", export.snippet());
    assert_eq!(export.existing().len(), export.files().len());
    let kept = Kept::<Settings>::load(data.join("settings.json"));
    assert_eq!(kept.now.skin_folder.as_str(), r"Data\Textures\Vehicles\Police\van_skin1");

    // what is behind a GIF is chosen first, and kept
    window.panels().choose_gif();
    (0..12).for_each(|_| window.frame(vec![]));
    window.click_label("None: see-through");
    (0..12).for_each(|_| window.frame(vec![]));
    window.screen.save(&data.join("gif.png"));
    window.click_label("Cancel");
    let kept = Kept::<Settings>::load(data.join("settings.json"));
    assert!(window.panels().dialog.is_none() && kept.now.gif.background == GifBackground::None);

    window.panels().settings_window.is_open = true;
    (0..12).for_each(|_| window.frame(vec![]));
    window.click_label("Put the panels of this setup back");
    (0..4).for_each(|_| window.frame(vec![]));
    assert!((edge(&mut window) - first).abs() < 1.0);
    assert_eq!(window.panels().error, None);
}
