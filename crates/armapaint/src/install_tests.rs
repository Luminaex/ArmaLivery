//! Tests that read the installed game. Run by hand:
//! `cargo test --release -- --ignored --nocapture`

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use a3_formats::paa::Paa;
use anyhow::{Result, ensure};
use eframe::egui::{
    self, Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase, pos2, vec2,
};
use eframe::{egui_wgpu, wgpu};
use glam::Vec3;
use paint_core::{Blend, BuiltIn, Document, Pixel};
use rayon::prelude::*;

use crate::app::{App, OpenVehicle, Panels};
use crate::brushes::{BrushSettings, TipName};
use crate::camera::View;
use crate::canvas::{Canvas, Kind};
use crate::catalogue::{Catalogue, Category, Subject};
use crate::game_files::GameFiles;
use crate::gpu::{DEPTH_BITS, Gpu, SAMPLES};
use crate::mesh::{Hidden, Mesh};
use crate::moving::PartState;
use crate::selecting::Shape;
use crate::tasks::{Dialog, Next};
use crate::textures::{Texture, Use};
use crate::transforming::Placement;
use crate::vehicle::{Display, Vehicle};
use crate::{steam, textures, turntable};

fn catalogue() -> Catalogue {
    Catalogue::load(GameFiles::index(&steam::find_arma().unwrap()).unwrap()).unwrap()
}

#[test]
#[ignore = "reads the installed game"]
fn every_class_can_be_read() {
    let catalogue = catalogue();
    let built: Vec<_> = catalogue.objects.par_iter().map(|object| (object, Mesh::build(&catalogue, object))).collect();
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
    let screen = OffScreen::new();
    let gpu = Gpu::new(screen.state.device.clone(), screen.state.queue.clone(), screen.state.target_format).unwrap();
    let mut models = BTreeSet::new();
    let listed =
        catalogue.objects.iter().filter(|object| object.is_listed && object.category.subject() == Subject::Vehicle);
    let start = Instant::now();
    let mut slowest = (Duration::ZERO, String::new());
    for object in listed.filter(|object| models.insert(&object.model)) {
        let (vehicle, slots) = Vehicle::open(&catalogue, &gpu, &object.class).unwrap();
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
    let screen = OffScreen::new();
    let gpu = Gpu::new(screen.state.device.clone(), screen.state.queue.clone(), screen.state.target_format).unwrap();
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
            let opened = Vehicle::open(&catalogue, &gpu, &object.class).and_then(|(vehicle, slots)| {
                let mut canvas = Canvas::new(&vehicle, Document::new(slots));
                canvas.upload(&gpu, &vehicle);
                if vehicle.mesh.slots.iter().all(|slot| slot.unpaintable.is_some()) {
                    unpaintable.insert(object.class.clone());
                }
                for problem in &vehicle.problems {
                    println!("  {}: {problem}", object.class);
                }
                if subject == Subject::Uniform { stands_properly(&vehicle.mesh) } else { is_on_the_back(&vehicle.mesh) }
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

fn stands_properly(mesh: &Mesh) -> Result<()> {
    let size = mesh.max - mesh.min;
    ensure!((1.2..2.2).contains(&size.y) && size.x < 2.0 && size.z < 1.0, "is {size} m large");
    let bounds = |part: &str| {
        let of_part =
            (0..mesh.triangles.len()).filter(|&t| mesh.parts.name(t).is_some_and(|name| name.starts_with(part)));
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
fn is_on_the_back(mesh: &Mesh) -> Result<()> {
    let (size, middle) = (mesh.max - mesh.min, (mesh.max + mesh.min) / 2.0);
    ensure!(size.max_element() < 2.0, "is {size} m large");
    ensure!(middle.z > 0.0 && (-0.2..0.6).contains(&middle.y), "is at {middle}");
    Ok(())
}

const SIZE: [u32; 2] = [1600, 900];

/// Draws the whole window for one vehicle off screen and saves it as a PNG in the temporary folder, to be looked at.
/// `ARMAPAINT_CLASS` picks the vehicle; `ARMAPAINT_POINTER` ("x,y") puts the pointer somewhere.
#[test]
#[ignore = "reads the installed game"]
fn draws_a_vehicle() {
    let class = std::env::var("ARMAPAINT_CLASS").unwrap_or("C_Hatchback_01_F".into());
    let pointer = std::env::var("ARMAPAINT_POINTER").ok().map(|text| {
        let (x, y) = text.split_once(',').expect("ARMAPAINT_POINTER is x,y");
        pos2(x.parse().unwrap(), y.parse().unwrap())
    });
    let mut window = Window::open(&class);
    // the hover found in one frame is highlighted in the next
    for _ in 0..2 {
        window.frame(pointer.map(Event::PointerMoved).into_iter().collect());
    }
    let path = std::env::temp_dir().join(format!("armapaint_{class}.png"));
    window.screen.save(&path);
    println!("{}", path.display());
}

#[test]
#[ignore = "reads the installed game"]
fn the_pointer_moves_the_camera_and_picks_slots() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, wheel) = (pos2(640.0, 520.0), pos2(805.0, 640.0));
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
/// `%TEMP%\ArmaPaintScratch\vehicle` to be looked at and tried in the game.
#[test]
#[ignore = "reads the installed game"]
fn paints_two_slots_and_exports_them() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("vehicle");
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
    let (door, wheel) = (pos2(640.0, 520.0), pos2(805.0, 640.0));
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
    let (left, right) = (pos2(1200.0, 400.0), pos2(1300.0, 420.0));
    window.frame(vec![Event::PointerMoved(left)]);
    window.frame(vec![press(left, true), Event::PointerMoved(right), press(right, false)]);
    let hover = window.opened().hover.clone().unwrap();
    let texel = (hover.uv.y * 4096.0) as usize * 4096 + (hover.uv.x * 4096.0) as usize;
    let look = looks(&window);
    assert_eq!((look[0][texel], look[1] == after_stroke[1]), ([200, 30, 30, 255], true));
    window.frame(key(Key::Z, Modifiers::COMMAND));
    assert!(looks(&window) == after_stroke);

    // opening something else asks first, and saving comes back to it
    let ctx = window.ctx.clone();
    window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
    (0..30).for_each(|_| window.frame(vec![])); // it fades in
    window.screen.save(&folder.join("question.png"));
    window.frame(key(Key::Escape, Modifiers::NONE));
    assert!(window.panels().dialog.is_none() && looks(&window) == after_stroke);
    let project = folder.join("van.armapaint");
    window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(_))));
    let click = |pos| vec![Event::PointerMoved(pos), press(pos, true), press(pos, false)];
    let (dont_save, cancel) = (pos2(768.0, 476.0), pos2(841.0, 476.0));
    window.frame(click(cancel));
    assert!(window.panels().dialog.is_none() && looks(&window) == after_stroke);
    window.panels().save_to(&ctx, folder.join("no such folder").join("van.armapaint"), Some(Next::Quit));
    while window.panels().busy.is_some() {
        window.frame(vec![]);
    }
    assert!(window.panels().error.is_some() && !window.panels().may_close, "a failed save does not lead to quitting");
    assert!(window.opened().canvas.document.has_unsaved_changes());
    window.panels().closing(&ctx);
    assert!(matches!(window.panels().dialog, Some(Dialog::Unsaved(Next::Quit))) && !window.panels().may_close);
    window.panels().dialog = None;
    window.panels().save_to(&ctx, project.clone(), Some(Next::OpenClass("C_Hatchback_01_F".into())));
    window.wait();
    assert_eq!(window.opened().vehicle.class, "C_Hatchback_01_F");

    window.panels().request(&ctx, Next::OpenProject(project.clone()));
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
    window.panels().request(&ctx, Next::OpenClass("C_Hatchback_01_F".into()));
    (0..30).for_each(|_| window.frame(vec![]));
    window.frame(click(dont_save));
    window.wait();
    assert_eq!(window.opened().vehicle.class, "C_Hatchback_01_F");
}

/// Paints, saves, opens and exports a uniform and a backpack whose texture is not square. The files stay in
/// `%TEMP%\ArmaPaintScratch\uniform` and `backpack` to be looked at and tried in the game.
#[test]
#[ignore = "reads the installed game"]
fn paints_a_uniform_and_a_backpack_and_exports_them() {
    let middle = pos2(705.0, 330.0);
    for (class, name) in [("U_B_CombatUniform_mcam", "uniform"), ("B_Kitbag_mcamo", "backpack")] {
        let folder = std::env::temp_dir().join("ArmaPaintScratch").join(name);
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
        let from = if is_uniform { pos2(620.0, 285.0) } else { middle + vec2(-60.0, 60.0) };
        let to = if is_uniform { pos2(560.0, 360.0) } else { middle + vec2(60.0, 200.0) };
        window.panels().tool.brush.size = 0.06;
        window.drag(from, to);
        assert!(look(&window) != vanilla);
        window.key(Key::N, Modifiers::COMMAND | Modifiers::SHIFT);
        window.key(Key::G, Modifiers::NONE);
        window.panels().tool.colour = [30, 80, 170];
        window.click(if is_uniform { pos2(1200.0, 180.0) } else { pos2(1250.0, 330.0) });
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
            let on_bag = pos2(755.0, 310.0);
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
            window.click(pos2(150.0, 747.0));
            window.click(pos2(1340.0, 340.0));
            assert!(window.panels().error.as_ref().is_some_and(|error| error.contains("insignia")));
        }

        let project = folder.join("project.armapaint");
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        window.panels().request(&ctx, Next::OpenProject(project));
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

/// Fills, layers, blend modes and the eyedropper in the real window. Pictures and files go to
/// `%TEMP%\ArmaPaintScratch\layers`.
#[test]
#[ignore = "reads the installed game"]
fn builds_a_layered_livery() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("layers");
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap(); // the export would ask about files that are there
    }
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let look = |window: &Window| window.opened().canvas.document.flatten(0);
    let (vanilla, door) = (look(&window), pos2(640.0, 520.0));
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
    window.panels().tool.fill_similar = true;
    let before = look(&window);
    window.change(|document| document.add_layer());
    window.click(pos2(1250.0, 400.0));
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
    let (upper, lower) = (pos2(1200.0, 686.0), pos2(1200.0, 713.0));
    window.click(pos2(1115.0, 627.0)); // New
    assert_eq!(layers(&window), [one("Layer 1", true, 100), one("Layer 2", true, 100)]);

    // the whole drag is one step, and the keys work right after it
    let version = window.opened().canvas.document.version();
    window.drag(pos2(1350.0, 651.0), pos2(1303.0, 651.0));
    let opacity = layers(&window)[1].2;
    assert!((40..60).contains(&opacity), "{opacity}");
    assert_eq!(window.opened().canvas.document.version(), version + 1);
    window.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(layers(&window)[1].2, 100);

    window.click(pos2(1103.0, 713.0)); // the lower one's tick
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

    window.click(pos2(1103.0, 713.0));
    window.click(upper);
    window.click(pos2(1283.0, 627.0)); // Merge down
    assert_eq!(layers(&window), [one("Base coat, b", true, 100)]);
}

/// A window that goes away without a word, as in a crash, and what the next one offers.
#[test]
#[ignore = "reads the installed game"]
fn recovers_painting_after_a_crash() {
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let autosaves = window.panels().autosaves.clone();
    let door = pos2(640.0, 520.0);
    window.drag(door, door + vec2(60.0, 10.0));
    let project = autosaves.join("the user's own.armapaint");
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
        let autosave = files.filter(|path| *path != project).find(|path| path.extension().unwrap() == "armapaint");
        if let Some(path) = autosave {
            break path;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "no autosave");
        std::thread::sleep(Duration::from_millis(5));
    };
    println!("autosaved after {:?}", start.elapsed());
    drop(window);

    let mut window = Window::open_in("C_Hatchback_01_F", autosaves.clone());
    let Some(Dialog::Recover(orphans, _)) = &window.panels().dialog else { panic!("nothing is offered") };
    assert_eq!((orphans.len(), orphans[0].about.project.as_ref()), (1, Some(&project)));
    (0..30).for_each(|_| window.frame(vec![]));
    let picture = std::env::temp_dir().join("ArmaPaintScratch").join("recovery.png");
    window.screen.save(&picture);
    println!("{}", picture.display());
    window.click(pos2(511.0, 467.0)); // Recover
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
        let mut mesh = Mesh::build(&catalogue, object).unwrap();
        let count = mesh.rig.parts.len();
        if count == 0 {
            continue;
        }
        moving += 1;
        println!("{}", object.class);
        let bounds = |mesh: &Mesh, part: usize| {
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

/// `ARMAPAINT_CLASS`, with all parts closed, open and hidden, from two sides.
#[test]
#[ignore = "reads the installed game"]
fn draws_moving_parts() {
    let class = std::env::var("ARMAPAINT_CLASS").unwrap_or("B_Heli_Transport_01_F".into());
    let mut window = Window::open(&class);
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("parts");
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
        window.frame(vec![Event::PointerMoved(pos2(705.0, 470.0)), zoom]);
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
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("parts");
    fs::create_dir_all(&folder).unwrap();
    let mesh = &window.opened().vehicle.mesh;
    println!("{:?}", mesh.rig.parts.iter().map(|part| &part.name).collect::<Vec<_>>());
    let door = mesh.rig.parts.iter().position(|part| part.name == "Right door").unwrap();
    // look straight at it
    let in_door = |mesh: &Mesh, t: usize| mesh.group_of(t).parts.iter().any(|used| used.part == door);
    let corners = (0..mesh.triangles.len()).filter(|&t| in_door(mesh, t)).flat_map(|t| mesh.corners(t));
    let (min, max) = corners.fold((Vec3::MAX, Vec3::MIN), |(min, max), p| (min.min(p), max.max(p)));
    let camera = &mut window.panels().open.as_mut().unwrap().model_view.camera;
    camera.look_from(View::Right);
    camera.frame(min, max);
    let middle = pos2(705.0, 473.0);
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
    window.click_menu(pos2(825.0, 13.0));
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("menu.png"));
    window.click(pos2(600.0, 700.0));
    assert_eq!(window.opened().canvas.document.version(), version);
}

/// Mirrored, textured and cloned strokes on the van. Pictures go to `%TEMP%\ArmaPaintScratch\brushes`.
#[test]
#[ignore = "reads the installed game"]
fn mirrors_and_clones_on_a_real_vehicle() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("brushes");
    fs::create_dir_all(&folder).unwrap();
    let mut window = Window::open("B_GEN_Van_02_vehicle_F");
    let (door, wheel) = (pos2(640.0, 520.0), pos2(805.0, 640.0));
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
            (window.opened(), Display { parts: window.opened().vehicle.mesh.rig.start(), ..Default::default() });
        let found = opened.vehicle.nearest(at, normal, 0.05, 0, &display);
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
    let places = (0..400).map(|i| pos2(1140.0 + (i % 20) as f32 * 20.0, 140.0 + (i / 20) as f32 * 20.0));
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
    let (from, to) = (place(&mut window, pos2(600.0, 540.0)), place(&mut window, wheel));
    let ((from_slot, source), (to_slot, before)) = (colour(&window, from.0, from.1), colour(&window, to.0, to.1));
    assert!(from_slot != to_slot && source != before);
    window.click_with(pos2(600.0, 540.0), Modifiers::ALT);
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
    window.click_menu(pos2(618.0, 37.0));
    (0..20).for_each(|_| window.frame(vec![]));
    window.screen.save(&folder.join("menu.png"));
}

/// Selects, confines, moves, copies and pastes on the van, in both views, by pointer and keyboard. Pictures go to
/// `%TEMP%\ArmaPaintScratch\transform`.
#[test]
#[ignore = "reads the installed game"]
fn selects_and_transforms_on_a_real_vehicle() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("transform");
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
    let door = pos2(640.0, 520.0);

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
    let wheel = pos2(805.0, 640.0);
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

    // a click puts it there too; turned by the numbers, and put down with another tool
    window.click(pos2(560.0, 470.0));
    window.change_transform(|placement| (placement.turn, placement.scale) = (0.6, 1.5));
    picture(&mut window, "5_turned");
    let turned = flat(&window);
    assert!(turned != painted && window.opened().canvas.is_transforming());
    window.key(Key::B, Modifiers::NONE);
    assert!(!window.opened().canvas.is_transforming() && window.opened().canvas.document.is_settled());
    assert!(flat(&window) == turned);
    picture(&mut window, "6_applied");
    assert!(selected(&mut window, pos2(560.0, 470.0)) > 0, "the selection went along");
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
        (0..60 * 60).map(|i| pos2(1140.0 + (i % 60) as f32 * 7.0, 110.0 + (i / 60) as f32 * 7.0)).find(|&pos| {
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
    window.click(pos2(560.0, 470.0));
    window.key(Key::Enter, Modifiers::NONE);
    picture(&mut window, "8_pasted");
    assert_eq!([door, pos2(560.0, 470.0)].map(|pos| colour(&mut window, pos)), [red; 2]);
    window.key(Key::Z, Modifiers::COMMAND);
    window.key(Key::Z, Modifiers::COMMAND);
    assert!(flat(&window) == painted && window.opened().canvas.document.layers().len() == 1);

    // by island, by colour everywhere, inverted, cleared
    window.key(Key::M, Modifiers::NONE);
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
    window.drag(pos2(420.0, 300.0), pos2(900.0, 720.0));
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

/// Goes to `%TEMP%\ArmaPaintScratch\gif`, with some of its frames as PNG.
#[test]
#[ignore = "reads the installed game"]
fn makes_a_gif_of_a_full_turn() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("gif");
    fs::create_dir_all(&folder).unwrap();
    for class in ["B_GEN_Van_02_vehicle_F", "B_Heli_Transport_01_F", "U_B_CombatUniform_mcam"] {
        let mut window = Window::open(class);
        // what must not be in it
        window.panels().display.shared = true;
        window.panels().display.wireframe = true;
        window.panels().backpack.shown = true;
        window.key(Key::M, Modifiers::NONE);
        window.drag(pos2(560.0, 400.0), pos2(800.0, 600.0));
        window.key(Key::B, Modifiers::NONE);
        window.panels().tool.colour = [255, 210, 0];
        window.panels().tool.brush.size = 0.4;
        window.drag(pos2(640.0, 500.0), pos2(760.0, 500.0));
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
        let size = fs::metadata(&path).unwrap().len() / 1024;
        println!("{class}: {size} kB in {:?}, the window's longest frame {longest:?}", start.elapsed());

        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options.read_info(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!([decoder.width(), decoder.height()].map(u32::from), turntable::SIZE);
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            assert_eq!(frame.delay, turntable::DELAY);
            frames.push(frame.buffer.to_vec());
        }
        assert_eq!(decoder.repeat(), gif::Repeat::Infinite);
        assert_eq!(frames.len(), turntable::FRAMES);
        for number in [0, 20, 45] {
            assert_ne!(frames[number], frames[number + 1]);
            let file = fs::File::create(folder.join(format!("{class}_{number}.png"))).unwrap();
            let mut png = png::Encoder::new(file, turntable::SIZE[0], turntable::SIZE[1]);
            png.set_color(png::ColorType::Rgba);
            png.write_header().unwrap().write_image_data(&frames[number]).unwrap();
        }
    }
}

/// A patch goes from one side of a helicopter to the front of the other one (both show the same part of the texture, so the
/// box is on whichever side one looks at), and from a soldier's chest to the leg. Pictures go to
/// `%TEMP%\ArmaPaintScratch\transform`.
#[test]
#[ignore = "reads the installed game"]
fn a_patch_goes_to_the_other_side() {
    let folder = std::env::temp_dir().join("ArmaPaintScratch").join("transform");
    fs::create_dir_all(&folder).unwrap();
    for (class, from, to, view) in [
        ("B_Heli_Transport_01_F", pos2(640.0, 515.0), pos2(725.0, 505.0), View::Left),
        ("U_B_CombatUniform_mcam", pos2(705.0, 330.0), pos2(664.0, 480.0), View::Front),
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
        window.click(to);
        window.key(Key::Enter, Modifiers::NONE);
        picture(&mut window, "after");
        assert_eq!(window.panels().error, None);
        assert_ne!(window.opened().canvas.document.version(), version);

        // saving puts down what is still being moved
        window.click(from);
        assert!(window.opened().canvas.is_transforming());
        let project = folder.join(format!("{class}.armapaint"));
        let ctx = window.ctx.clone();
        window.panels().save_to(&ctx, project.clone(), None);
        window.wait();
        let saved = flat(&window);
        assert!(!window.opened().canvas.document.has_unsaved_changes());
        window.panels().request(&ctx, Next::OpenProject(project));
        window.wait();
        assert!(flat(&window) == saved);
    }
}

/// What each slot looks like with all layers.
fn flat(window: &Window) -> Vec<Vec<Pixel>> {
    let document = &window.opened().canvas.document;
    (0..document.slots().len()).map(|slot| document.flatten(slot)).collect::<Vec<_>>()
}

struct Window {
    ctx: egui::Context,
    screen: OffScreen,
    app: App,
}

impl Window {
    /// Keeps its autosaves in a folder of the test's own, not in the user's.
    fn open(class: &str) -> Self {
        let thread = std::thread::current();
        let test = thread.name().unwrap().rsplit(':').next().unwrap();
        let folder = std::env::temp_dir().join("ArmaPaintScratch").join("autosaves").join(test);
        if folder.exists() {
            fs::remove_dir_all(&folder).unwrap();
        }
        Self::open_in(class, folder)
    }

    fn open_in(class: &str, autosaves: PathBuf) -> Self {
        let (ctx, screen) = (egui::Context::default(), OffScreen::new());
        let gpu =
            Gpu::new(screen.state.device.clone(), screen.state.queue.clone(), screen.state.target_format).unwrap();
        let brushes = autosaves.with_extension("brushes");
        let app = App::new(&ctx, gpu, Some(class.to_owned()), autosaves, brushes);
        let mut window = Self { ctx, screen, app };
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

    fn panels(&mut self) -> &mut Panels {
        self.app.panels().unwrap()
    }

    fn opened(&self) -> &OpenVehicle {
        self.app.opened().unwrap()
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

    fn click_with(&mut self, pos: Pos2, modifiers: Modifiers) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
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
        open.canvas.change_transform(vehicle, &panels.display, &panels.tool, slot, change).unwrap();
        self.frame(vec![]);
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.app.work_in_background(&self.ctx);
        self.screen.frame(&self.ctx, &mut self.app, events);
    }
}

/// Stands in for the window's surface: the same renderer settings, drawing to a texture.
struct OffScreen {
    state: egui_wgpu::RenderState,
    picture: wgpu::Texture,
}

impl OffScreen {
    fn new() -> Self {
        let config = egui_wgpu::WgpuConfiguration::default();
        let instance = pollster::block_on(config.wgpu_setup.new_instance());
        let options = egui_wgpu::RendererOptions {
            msaa_samples: SAMPLES,
            depth_stencil_format: egui_wgpu::depth_format_from_bits(DEPTH_BITS, 0),
            ..Default::default()
        };
        let state = pollster::block_on(egui_wgpu::RenderState::create(&config, &instance, None, options)).unwrap();
        let picture = texture(&state, state.target_format, 1);
        Self { state, picture }
    }

    fn frame(&self, ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SIZE[0] as f32, SIZE[1] as f32))),
            events,
            time: Some(ctx.input(|input| input.time) + 1.0 / 60.0),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: SIZE, pixels_per_point: output.pixels_per_point };

        let (device, queue) = (&self.state.device, &self.state.queue);
        let mut renderer = self.state.renderer.write();
        for (id, deltas) in &output.textures_delta.set {
            deltas.iter().for_each(|delta| renderer.update_texture(device, queue, *id, delta));
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let extra = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        assert!(extra.is_empty());
        let colour = texture(&self.state, self.state.target_format, SAMPLES).create_view(&Default::default());
        let depth = texture(&self.state, wgpu::TextureFormat::Depth32Float, SAMPLES).create_view(&Default::default());
        let picture = self.picture.create_view(&Default::default());
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &colour,
                depth_slice: None,
                resolve_target: Some(&picture),
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
        queue.submit([encoder.finish()]);
    }

    fn save(&self, path: &Path) {
        let row = (SIZE[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.state.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * SIZE[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.state.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        let target = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        encoder.copy_texture_to_buffer(self.picture.as_image_copy(), target, self.picture.size());
        self.state.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
        self.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        assert_eq!(self.state.target_format, wgpu::TextureFormat::Rgba8Unorm);
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        let lines = bytes.chunks(row as usize).map(|line| &line[..SIZE[0] as usize * 4]);
        let rgb: Vec<u8> = lines.flat_map(|line| line.as_chunks::<4>().0).flat_map(|&[r, g, b, _]| [r, g, b]).collect();
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), SIZE[0], SIZE[1]);
        png.set_color(png::ColorType::Rgb);
        png.write_header().unwrap().write_image_data(&rgb).unwrap();
    }
}

fn texture(state: &egui_wgpu::RenderState, format: wgpu::TextureFormat, samples: u32) -> wgpu::Texture {
    state.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: SIZE[0], height: SIZE[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | if samples == 1 { wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::empty() },
        view_formats: &[],
    })
}
