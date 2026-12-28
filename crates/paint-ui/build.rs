//! Builds the files of the `community` folder into the program.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let community = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../community");
    let mut code = String::new();
    for (name, folder, ending) in [
        ("BRUSHES", "brushes", "json"),
        ("TIPS", "brushes/tips", "png"),
        ("PALETTES", "palettes", "json"),
        ("DECALS", "decals", "png"),
    ] {
        writeln!(code, "/// `community/{folder}/*.{ending}`, by name.\npub const {name}: &[File] = &[").unwrap();
        for file in files(&community.join(folder), ending) {
            let stem = file.file_stem().unwrap().to_str().expect("names of community files are plain text");
            writeln!(code, "    ({stem:?}, include_bytes!({:?})),", file.to_str().unwrap()).unwrap();
        }
        writeln!(code, "];").unwrap();
    }
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("community.rs"), code).unwrap();
}

fn files(folder: &Path, ending: &str) -> Vec<PathBuf> {
    println!("cargo::rerun-if-changed={}", folder.display());
    let entries = fs::read_dir(folder).unwrap_or_else(|error| panic!("could not read {}: {error}", folder.display()));
    let files = entries.map(|entry| entry.unwrap().path());
    let mut files: Vec<_> = files.filter(|path| path.extension().is_some_and(|other| other == ending)).collect();
    files.sort();
    files
}
