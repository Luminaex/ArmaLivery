//! `files <game folder> find <text>` lists paths, `... get <text> <folder>` copies them out of the game,
//! `... picture <path> <folder>` a texture as a PNG,
//! `... layout <path> <folder>` the outlines of a model's UV sets as PNGs, `... check` reads every model. For finding out how things are; keep what it copies out of any repository.

use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result, bail};
use enfusion_formats::{
    edds::{self, Image},
    pak::GameFiles,
    xob::{Mesh, Model},
};

fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let [game, command, rest @ ..] = &arguments[..] else {
        bail!("files <game folder> find|get|picture|layout|check ...")
    };
    let files = GameFiles::open(Path::new(game))?;
    match (*command, rest) {
        ("find", [text]) => {
            let text = text.to_lowercase();
            files.paths().iter().filter(|path| path.to_lowercase().contains(&text)).for_each(|path| println!("{path}"));
        }
        ("get", [text, folder]) => {
            let text = text.to_lowercase();
            for path in files.paths().iter().filter(|path| path.to_lowercase().contains(&text)) {
                std::fs::write(Path::new(folder).join(path.replace('/', "~")), files.read(path)?)?;
            }
        }
        ("picture", [path, folder]) => {
            let image = edds::read(&files.read(path)?)?;
            save(&image, path, "", folder)?;
            println!("{} x {}", image.width, image.height);
        }
        ("layout", [path, folder]) => {
            let data = files.read(path)?;
            let model = Model::read(&data)?;
            let meshes = model.meshes(&data)?;
            for (number, material) in model.materials.iter().enumerate() {
                let meshes: Vec<_> = meshes.iter().filter(|mesh| mesh.material == number).collect();
                let triangles: usize = meshes.iter().map(|mesh| mesh.triangles.len()).sum();
                println!("{} ({}): {triangles} triangles", material.name, material.resource);
                for set in 0..2 {
                    if meshes.iter().any(|mesh| mesh.uv_sets.len() > set) {
                        save(&outlines(&meshes, set), path, &format!("_{}_{}", material.name, set + 1), folder)?;
                    }
                }
            }
        }
        ("check", []) => {
            let (mut good, mut bad) = (0, 0);
            for path in files.paths().iter().filter(|path| path.ends_with(".xob")) {
                let data = files.read(path)?;
                match Model::read(&data).and_then(|model| model.meshes(&data)) {
                    Ok(_) => good += 1,
                    Err(error) => {
                        bad += 1;
                        println!("{path}: {error:#}");
                    }
                }
            }
            println!("{good} models read, {bad} did not");
        }
        _ => bail!("unknown command"),
    }
    Ok(())
}

fn save(image: &Image, path: &str, ending: &str, folder: &str) -> Result<()> {
    let name = Path::new(path).file_stem().context("that is no file")?.to_string_lossy();
    let file = File::create(Path::new(folder).join(format!("{name}{ending}.png")))?;
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(image.rgba.as_flattened())?;
    Ok(())
}

/// The edges of all triangles on one repeat of the texture, white on nothing.
fn outlines(meshes: &[&Mesh], set: usize) -> Image {
    const SIDE: usize = 1024;
    let mut rgba = vec![[0; 4]; SIDE * SIDE];
    for mesh in meshes.iter().filter(|mesh| mesh.uv_sets.len() > set) {
        for &[a, b, c] in &mesh.triangles {
            for (from, to) in [(a, b), (b, c), (c, a)] {
                let [from, to] = [from, to].map(|corner| mesh.uv_sets[set][usize::from(corner)] * SIDE as f32);
                let steps = (to - from).abs().max_element().ceil().clamp(1.0, 4096.0);
                for step in 0..=steps as usize {
                    let at = from.lerp(to, step as f32 / steps).floor();
                    let [x, y] = [at.x, at.y].map(|at| at.rem_euclid(SIDE as f32) as usize % SIDE);
                    rgba[y * SIDE + x] = [255; 4];
                }
            }
        }
    }
    Image { width: SIDE as u32, height: SIDE as u32, rgba }
}
