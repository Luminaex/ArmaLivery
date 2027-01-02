//! Textures as the game names them: a file, or a procedural colour such as `#(argb,8,8,3)color(1,0,0,1)`.

use std::fs;
use std::path::Path;

use a3_formats::paa::{Image, Paa};
use anyhow::{Context, Result, bail, ensure};
use paint_core::mips;
use paint_ui::lettering::read_png;

use crate::game_files::GameFiles;

pub enum Texture {
    /// sRGB and alpha, each 0 to 1.
    Colour([f32; 4]),
    /// The image and, unless it is for [`Use::Slot`], its smaller versions, each half the size of the one before.
    Image(Vec<Image>),
    /// The game has no image under this name; the text says why.
    Missing(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// To be painted on: the image in full. Its smaller versions are made anew after every change.
    Slot,
    /// To be looked at only: a reduced image with its smaller versions.
    Context,
    /// As [`Use::Context`], larger and with all channels as they are: numbers for the look of a material.
    Map,
}

const SLOT_SIZE: u32 = 8192;
const CONTEXT_SIZE: u32 = 1024;
const MAP_SIZE: u32 = 2048;

/// Whether the texture's alpha means transparency. In others it is unused or means something else.
pub fn has_transparency(path: &str) -> bool {
    path.ends_with("_ca.paa") || path.ends_with("_ca")
}

/// An error means that the file is there but cannot be read.
pub fn load(files: &GameFiles, path: &str, wanted: Use) -> Result<Texture> {
    if path.starts_with('#') {
        return Ok(procedural_colour(path).map_or_else(|error| Texture::Missing(format!("{error:#}")), Texture::Colour));
    }
    let Some(found) = files.find(path, ".paa") else {
        return Ok(Texture::Missing(format!("{path} is not in the game's files")));
    };
    let data = files.read(&found)?;
    let images = decode(&data, has_transparency(&found) || wanted == Use::Map, wanted);
    images.map(Texture::Image).with_context(|| format!("could not read {found}"))
}

/// A texture of the user's own, a `.paa` or `.png`: the image and, for [`Use::Context`], its smaller versions.
pub fn load_file(path: &Path, wanted: Use) -> Result<Vec<Image>> {
    let read = || -> Result<_> {
        let data = fs::read(path)?;
        if has_ending(path, "paa") {
            return decode(&data, has_transparency(&path.to_string_lossy().to_lowercase()), wanted);
        }
        ensure!(has_ending(path, "png"), "only .paa and .png files can be used");
        let (pixels, size) = read_png(&data)?;
        ensure!(
            size.iter().all(|side| side.is_power_of_two() && *side <= SLOT_SIZE),
            "it is {} x {}; the sides of a texture must be powers of two up to {SLOT_SIZE}, such as 2048",
            size[0],
            size[1]
        );
        let image =
            |(pixels, [width, height]): (Vec<_>, [u32; 2])| Image { width, height, rgba: pixels.into_flattened() };
        Ok(match wanted {
            Use::Slot => vec![image((pixels, size))],
            Use::Context | Use::Map => {
                let fits = |(_, size): &(Vec<_>, [u32; 2])| size[0].max(size[1]) <= CONTEXT_SIZE;
                mips::chain(pixels, size).into_iter().filter(fits).map(image).collect()
            }
        })
    };
    read().with_context(|| format!("could not use {}", path.display()))
}

fn has_ending(path: &Path, ending: &str) -> bool {
    path.extension().is_some_and(|other| other.eq_ignore_ascii_case(ending))
}

fn decode(data: &[u8], keep_alpha: bool, wanted: Use) -> Result<Vec<Image>> {
    let max_size = match wanted {
        Use::Slot => SLOT_SIZE,
        Use::Context => CONTEXT_SIZE,
        Use::Map => MAP_SIZE,
    };
    let paa = Paa::parse(data)?;
    let fits = paa.mips.iter().position(|mip| mip.width.max(mip.height) <= max_size);
    let first = fits.with_context(|| format!("no version of the texture is as small as {max_size}"))?;
    let (width, height) = (paa.mips[first].width, paa.mips[first].height);
    let mut images = Vec::new();
    // the last possible one is a single pixel
    let possible = if wanted == Use::Slot { 1 } else { width.max(height).ilog2() as usize + 1 };
    for (level, mip) in paa.mips[first..].iter().enumerate().take(possible) {
        if (mip.width, mip.height) != ((width >> level).max(1), (height >> level).max(1)) {
            break;
        }
        let mut image = paa.decode(first + level)?;
        if !keep_alpha {
            image.rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|pixel| pixel[3] = 255);
        }
        images.push(image);
    }
    Ok(images)
}

pub fn procedural_colour(text: &str) -> Result<[f32; 4]> {
    let numbers = text.split_once("color(").and_then(|(_, rest)| rest.split_once(')')).map(|(numbers, _)| numbers);
    let Some(numbers) = numbers else { bail!("{text} is a kind of procedural texture that is not supported") };
    let mut colour: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    for (channel, number) in colour.iter_mut().zip(numbers.split(',')) {
        *channel = number.trim().parse().with_context(|| format!("{text} is not a valid colour"))?;
    }
    Ok(colour.map(|channel| channel.clamp(0.0, 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_at_the_single_pixel_version() {
        let mut data = vec![0x01, 0xFF, 0, 0];
        for size in [2, 1, 1, 1] {
            data.extend([size, 0, size, 0, 8, 0, 0]);
            data.extend([0; 8]);
        }
        data.extend([0; 6]);
        let sizes: Vec<_> = decode(&data, false, Use::Context).unwrap().iter().map(|image| image.width).collect();
        assert_eq!(sizes, [2, 1]);
        assert_eq!(decode(&data, false, Use::Slot).unwrap().len(), 1);
    }

    #[test]
    fn reads_procedural_colours() {
        assert_eq!(procedural_colour("#(argb,8,8,3)color(0.5,0,2,0.25,ca)").unwrap(), [0.5, 0.0, 1.0, 0.25]);
        assert_eq!(procedural_colour("#(rgb,8,8,3)color(1,1,1)").unwrap(), [1.0; 4]);
        assert!(procedural_colour("#(argb,512,512,1)r2t(rtt,1.0)").is_err());
    }
}
