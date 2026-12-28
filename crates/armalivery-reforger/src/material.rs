//! Turns the game's materials into what can be painted: one base colour texture on one UV set.
//!
//! What the lines of a material mean was worked out from the game's own materials and textures. Where that leaves
//! room for doubt it says "assumed" below.

use anyhow::{Context, Result, bail, ensure};
use enfusion_formats::edds;
use enfusion_formats::pak::GameFiles;
use enfusion_formats::text::{Block, material};
use glam::{Vec2, Vec3, Vec4};
use paint_core::{Pixel, mips};
use rayon::prelude::*;

/// Side of a flattened texture. The masks are 512 or 1024 wide, but lettering needs more.
const FLATTENED_SIDE: u32 = 2048;

pub struct Look {
    pub kind: Kind,
    pub image: Image,
    /// Which of the model's UV sets the image lies on, from 0.
    pub uv_set: usize,
    /// The image's place: UVs times the scale, plus the offset.
    pub scale: Vec2,
    pub offset: Vec2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Several tiled materials, blended by a mask: the way most vehicles are painted.
    Layered,
    Plain,
    /// Seen through, or cut out by the image's alpha.
    Decal,
    Glass,
}

impl Look {
    /// Decals and glass lie over paint; they stay as they are.
    pub fn is_paintable(&self) -> bool {
        matches!(self.kind, Kind::Layered | Kind::Plain)
    }
}

#[derive(Clone)]
pub struct Image {
    pub size: [u32; 2],
    /// Opaque, but for what is seen through.
    pub pixels: Vec<Pixel>,
    /// The alpha of the game's colour textures: how matt each pixel is.
    pub roughness: Vec<u8>,
}

impl Image {
    fn of_one_pixel(pixel: Pixel) -> Self {
        Self { size: [1, 1], pixels: vec![pixel], roughness: vec![255] }
    }
}

/// `None`: it has no colour, so nothing of it is seen here.
pub fn look(files: &GameFiles, path: &str) -> Result<Option<Look>> {
    let block = material(files, path)?;
    let read = || match block.kind.as_str() {
        _ if !has_colour(&block)? => Ok(None),
        "MatPBRMulti" => layered(files, &block).map(Some),
        // windows and lamps
        "MatPBRBasic" if block.value("BlendMode") == Some("AlphaBlend") => glass(&block).map(Some),
        "MatPBRBasic" => plain(files, &block).map(Some),
        "MatPBRDecal" => decal(files, &block).map(Some),
        "MatPBRBasicGlass" => glass(&block).map(Some),
        other => bail!("materials of the kind {other} are not supported"),
    };
    read().with_context(|| format!("could not read {path}"))
}

/// Some decals are only relief and gloss, such as badges, seams and screws: Workbench says of `GBufferAlbedo` that the
/// colour is then the one of what lies under it. `MatWaterErase` keeps the water out of a hull.
fn has_colour(block: &Block) -> Result<bool> {
    Ok(match block.kind.as_str() {
        "MatWaterErase" => false,
        "MatPBRDecal" => block.number("GBufferAlbedo")?.unwrap_or(0.0) == 0.0,
        _ => true,
    })
}

fn plain(files: &GameFiles, block: &Block) -> Result<Look> {
    let mut image = match block.resource("BCRMap") {
        Some(path) => texture(files, path)?,
        None => Image::of_one_pixel([255; 4]),
    };
    tint(&mut image, colour(block, "Color")?);
    let (scale, offset) = place(block, "GlobalMapsUVTransform")?;
    Ok(Look { kind: Kind::Plain, image, uv_set: uv_set(block, "UVSrcGlobalMaps")?, scale, offset })
}

fn decal(files: &GameFiles, block: &Block) -> Result<Look> {
    let opacity = block.resource("OpacityMap").context("a decal without an opacity map")?;
    let mut look = plain(files, block)?;
    let opacity = texture(files, opacity)?;
    let size = [0, 1].map(|side| look.image.size[side].max(opacity.size[side]));
    let opacity = mips::resized(opacity.pixels, opacity.size, size);
    let mut pixels = mips::resized(look.image.pixels, look.image.size, size);
    pixels.iter_mut().zip(opacity).for_each(|(pixel, opacity)| pixel[3] = opacity[0]);
    look.image = Image { roughness: vec![255; pixels.len()], size, pixels };
    Ok(Look { kind: Kind::Decal, ..look })
}

fn glass(block: &Block) -> Result<Look> {
    let [r, g, b] = to_srgb(colour(block, "Color")? * 0.3);
    let image = Image::of_one_pixel([r, g, b, 90]);
    Ok(Look { kind: Kind::Glass, image, uv_set: 0, scale: Vec2::ONE, offset: Vec2::ZERO })
}

/// One of the tiled materials of a layered one.
struct Layer {
    /// Linear, with the roughness as alpha, and multiplied with the tile.
    colour: Vec4,
    tile: Tile,
    /// How much of it there is: a channel of the mask, and a tile that breaks up its edges. The first layer has none.
    mask: Option<Mask>,
}

struct Mask {
    channel: usize,
    scale: f32,
    detail: Option<Tile>,
    offset: f32,
    sharpness: f32,
}

/// A texture that repeats, in linear colours with the roughness as alpha.
struct Tile {
    side: usize,
    colours: Vec<Vec4>,
    scale: Vec2,
    offset: Vec2,
}

/// The macro map: colour over all layers, where 128 changes nothing.
struct Macro {
    image: Image,
    black_power: f32,
    white_power: f32,
    multiplies: bool,
}

fn layered(files: &GameFiles, block: &Block) -> Result<Look> {
    let uv_set_of_maps = uv_set(block, "UVSrcGlobalMaps")?;
    let detail_set = uv_set(block, "UVSrcDetail")?;
    let is_on = |layer: usize| anyhow::Ok(block.number(&format!("Enabled_{layer}"))?.is_some_and(|on| on != 0.0));
    let mut numbers = vec![1];
    for layer in 2..=4 {
        if is_on(layer)? {
            numbers.push(layer);
        }
    }
    let mask = block.resource("MaskMap").map(|path| texture(files, path)).transpose()?;
    if mask.is_none() && numbers == [1] && block.resource("GlobalMCRMap").is_none() {
        return single_layer(files, block, detail_set);
    }

    // where the tiles lie on the other UV set, only their mean colour can be put on this one
    let is_tiled_here = detail_set == uv_set_of_maps;
    let mut layers = Vec::new();
    for layer in numbers {
        let (scale, offset) = place(block, &format!("UVTransform_{layer}"))?;
        let tile = |path: Option<&str>, more: f32| {
            path.map(|path| Tile::new(texture(files, path)?, scale * more, offset, is_tiled_here)).transpose()
        };
        let number = |key: &str| block.number(&format!("{key}_{layer}"));
        let mask = match layer {
            1 => None,
            _ => {
                let channel = layer - 2;
                let scale = block.number(["MaskRedScale", "MaskGreenScale", "MaskBlueScale"][channel])?.unwrap_or(1.0);
                let more = number("MaskUVScale")?.unwrap_or(1.0);
                let detail = tile(block.resource(&format!("Mask_{layer}")), more)?;
                let (offset, sharpness) =
                    (number("MaskOffset")?.unwrap_or(0.0), number("MaskSharpness")?.unwrap_or(1.0));
                Some(Mask { channel, scale, detail, offset, sharpness })
            }
        };
        let colour = colour(block, &format!("Color_{layer}"))? * colour(block, "Color")?;
        let tile = tile(block.resource(&format!("BCR_{layer}")), 1.0)?.unwrap_or_else(Tile::white);
        layers.push(Layer { colour: colour.extend(number("Roughness")?.unwrap_or(1.0)), tile, mask });
    }
    let macro_map = match block.resource("GlobalMCRMap") {
        Some(path) => Some(Macro {
            image: texture(files, path)?,
            // assumed: full strength where a material does not say
            black_power: block.number("OverlayBlackPower")?.unwrap_or(1.0),
            white_power: block.number("OverlayWhitePower")?.unwrap_or(1.0),
            multiplies: block.value("GlobalMCRMode") == Some("Multiply"),
        }),
        None => None,
    };

    let side = FLATTENED_SIDE as usize;
    let mut pixels = vec![[0; 4]; side * side];
    pixels.par_chunks_mut(side).enumerate().for_each(|(y, row)| {
        for (x, pixel) in row.iter_mut().enumerate() {
            let uv = (Vec2::new(x as f32, y as f32) + 0.5) / side as f32;
            let amounts = mask.as_ref().map_or([0.0; 4], |mask| mask.at(uv));
            let mut out = Vec4::ZERO;
            for layer in &layers {
                let mut colour = layer.colour * layer.tile.at(uv);
                colour.w = colour.w.min(1.0); // the numbers of materials go up to 2
                let amount = layer.mask.as_ref().map_or(1.0, |mask| mask.amount(amounts, uv));
                out = out.lerp(colour, amount);
            }
            let (mut colour, roughness) = (out.truncate(), out.w);
            if let Some(map) = &macro_map {
                colour = map.over(colour, uv);
            }
            let [r, g, b] = to_srgb(colour);
            *pixel = [r, g, b, (roughness * 255.0).round() as u8];
        }
    });
    let image = apart(pixels, [FLATTENED_SIDE; 2]);
    let (scale, offset) = place(block, "GlobalMapsUVTransform")?;
    Ok(Look { kind: Kind::Layered, image, uv_set: uv_set_of_maps, scale, offset })
}

/// Uniforms: the one layer's texture is the whole piece.
fn single_layer(files: &GameFiles, block: &Block, uv_set: usize) -> Result<Look> {
    let mut image = match block.resource("BCR_1") {
        Some(path) => texture(files, path)?,
        None => Image::of_one_pixel([255; 4]),
    };
    tint(&mut image, colour(block, "Color_1")? * colour(block, "Color")?);
    let (scale, offset) = place(block, "UVTransform_1")?;
    Ok(Look { kind: Kind::Plain, image, uv_set, scale, offset })
}

impl Mask {
    /// Assumed, but it fits what the game shows: where the mask is empty nothing makes the layer appear, and a high
    /// offset and sharpness make it opaque even where the scaled mask is low.
    fn amount(&self, amounts: [f32; 4], uv: Vec2) -> f32 {
        let detail = self.detail.as_ref().map_or(1.0, |detail| srgb(detail.at(uv).x));
        (amounts[self.channel] * self.scale * (detail + self.offset) * self.sharpness).clamp(0.0, 1.0)
    }
}

impl Tile {
    /// `is_tiled`: whether it shows its pattern, or just its mean colour.
    fn new(image: Image, scale: Vec2, offset: Vec2, is_tiled: bool) -> Result<Self> {
        // as many texels as a repeat has room for, so that the pattern does not flicker
        let room = FLATTENED_SIDE as f32 / scale.abs().max_element().max(1.0);
        let side = if is_tiled { 1 << (room.max(1.0).log2() as u32) } else { 1 };
        let side = side.min(image.size[0]).min(image.size[1]);
        let roughness = averaged(&image.roughness, image.size, side);
        let pixels = mips::resized(image.pixels, image.size, [side; 2]);
        let colour = |(&[r, g, b, _], roughness): (&Pixel, f32)| Vec3::from([r, g, b].map(to_linear)).extend(roughness);
        let colours = pixels.iter().zip(roughness).map(colour).collect();
        Ok(Self { side: side as usize, colours, scale, offset })
    }

    fn white() -> Self {
        Self { side: 1, colours: vec![Vec4::ONE], scale: Vec2::ONE, offset: Vec2::ZERO }
    }

    fn at(&self, uv: Vec2) -> Vec4 {
        let at = (uv * self.scale + self.offset) * self.side as f32 - 0.5;
        let (corner, share) = (at.floor(), at - at.floor());
        let texel = |x: f32, y: f32| {
            let [x, y] = [corner.x + x, corner.y + y].map(|at| (at as i64).rem_euclid(self.side as i64) as usize);
            self.colours[y * self.side + x]
        };
        let above = texel(0.0, 0.0).lerp(texel(1.0, 0.0), share.x);
        above.lerp(texel(0.0, 1.0).lerp(texel(1.0, 1.0), share.x), share.y)
    }
}

impl Macro {
    /// Assumed: an overlay on linear colours, with its darkening and brightening scaled by the two powers.
    fn over(&self, colour: Vec3, uv: Vec2) -> Vec3 {
        let [r, g, b, _] = self.image.at(uv);
        let map = Vec3::new(r, g, b);
        if self.multiplies {
            return colour * map;
        }
        Vec3::from_array(std::array::from_fn(|channel| {
            let (under, over) = (colour[channel], map[channel]);
            let mixed = if under < 0.5 { 2.0 * under * over } else { 1.0 - 2.0 * (1.0 - under) * (1.0 - over) };
            let power = if over < 0.5 { self.black_power } else { self.white_power };
            under + (mixed - under) * power
        }))
    }
}

impl Image {
    /// The values themselves, 0 to 1, between the four nearest texels.
    fn at(&self, uv: Vec2) -> [f32; 4] {
        let size = self.size.map(|side| side as i64);
        let at = uv * Vec2::new(size[0] as f32, size[1] as f32) - 0.5;
        let (corner, share) = (at.floor(), at - at.floor());
        let texel = |x: i64, y: i64| {
            let (x, y) = ((corner.x as i64 + x).rem_euclid(size[0]), (corner.y as i64 + y).rem_euclid(size[1]));
            self.pixels[(y * size[0] + x) as usize]
        };
        let [a, b, c, d] = [texel(0, 0), texel(1, 0), texel(0, 1), texel(1, 1)];
        std::array::from_fn(|channel| {
            let [a, b, c, d] = [a, b, c, d].map(|pixel| f32::from(pixel[channel]) / 255.0);
            let (above, below) = (a + (b - a) * share.x, c + (d - c) * share.x);
            above + (below - above) * share.y
        })
    }
}

/// The colours of a texture and what its alpha says, which for them is roughness.
fn texture(files: &GameFiles, path: &str) -> Result<Image> {
    let image = edds::read(&files.read(path)?).with_context(|| format!("could not read {path}"))?;
    let size = [image.width, image.height];
    ensure!(size.iter().all(|side| side.is_power_of_two()), "{path} is {} x {}", size[0], size[1]);
    Ok(apart(image.rgba, size))
}

/// Takes the alpha away from the colours.
fn apart(mut pixels: Vec<Pixel>, size: [u32; 2]) -> Image {
    let roughness = pixels.iter_mut().map(|pixel| std::mem::replace(&mut pixel[3], 255)).collect();
    Image { size, pixels, roughness }
}

/// Numbers from 0 to 1 on a smaller square, whose side is no longer than those of the image. All are powers of two.
fn averaged(values: &[u8], [width, height]: [u32; 2], side: u32) -> Vec<f32> {
    let (width, side) = (width as usize, side as usize);
    let (across, down) = (width / side, height as usize / side);
    let mut sums = vec![0u32; side * side];
    for (y, row) in values.chunks_exact(width).enumerate() {
        row.iter().enumerate().for_each(|(x, &value)| sums[y / down * side + x / across] += u32::from(value));
    }
    sums.into_iter().map(|sum| sum as f32 / (across * down * 255) as f32).collect()
}

fn tint(image: &mut Image, colour: Vec3) {
    if colour != Vec3::ONE {
        image.pixels.par_iter_mut().for_each(|[r, g, b, _]| {
            [*r, *g, *b] = to_srgb(Vec3::new(to_linear(*r), to_linear(*g), to_linear(*b)) * colour);
        });
    }
}

/// Linear; white where the material does not say.
fn colour(block: &Block, key: &str) -> Result<Vec3> {
    Ok(block.numbers(key)?.map_or(Vec3::ONE, Vec3::from_array))
}

/// `"UV set 2"` is number 1. The first one is what a material means that does not say.
fn uv_set(block: &Block, key: &str) -> Result<usize> {
    match block.value(key) {
        None | Some("UV set 1") => Ok(0),
        Some("UV set 2") => Ok(1),
        Some(other) => bail!("{key} is {other}"),
    }
}

/// Scale and offset. Turned textures come out unturned.
fn place(block: &Block, key: &str) -> Result<(Vec2, Vec2)> {
    let Some(place) = block.block(key) else { return Ok((Vec2::ONE, Vec2::ZERO)) };
    let number = |key: &str, otherwise| Ok::<_, anyhow::Error>(place.number(key)?.unwrap_or(otherwise));
    let scale = Vec2::new(number("TilingU", 1.0)?, number("TilingV", 1.0)?);
    Ok((scale, Vec2::new(number("OffsetU", 0.0)?, number("OffsetV", 0.0)?)))
}

fn to_linear(value: u8) -> f32 {
    let value = f32::from(value) / 255.0;
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

fn srgb(linear: f32) -> f32 {
    if linear <= 0.0031308 { linear * 12.92 } else { 1.055 * linear.powf(1.0 / 2.4) - 0.055 }
}

fn to_srgb(linear: Vec3) -> [u8; 3] {
    linear.clamp(Vec3::ZERO, Vec3::ONE).to_array().map(|value| (srgb(value) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_grey_in_the_macro_map_changes_nothing_and_black_darkens_by_its_power() {
        let map = |value: u8| Macro {
            image: Image::of_one_pixel([value, value, value, 255]),
            black_power: 0.6,
            white_power: 0.0,
            multiplies: false,
        };
        let paint = Vec3::new(0.05, 0.1, 0.2);
        assert!((map(128).over(paint, Vec2::ZERO) - paint).abs().max_element() < 1e-3);
        assert!((map(0).over(paint, Vec2::ZERO) - paint * 0.4).abs().max_element() < 1e-6);
        assert_eq!(map(255).over(paint, Vec2::ZERO), paint);
    }

    #[test]
    fn a_decal_that_takes_the_colour_under_it_has_none() {
        let has = |text: &str| has_colour(&enfusion_formats::text::parse(text).unwrap()).unwrap();
        assert!(has("MatPBRDecal {\n GBufferNormal 1\n}") && has("MatPBRDecal {\n GBufferAlbedo 0\n}"));
        assert!(!has("MatPBRDecal {\n BCRMap \"{1}a.edds\"\n GBufferAlbedo 1\n}") && !has("MatWaterErase {\n}"));
        assert!(has("MatPBRBasic {\n}"));
    }

    #[test]
    fn a_layer_shows_only_where_its_mask_is() {
        // as the blue frame of the UAZ-469 of the PTS, which is opaque in the game
        let mask = Mask { channel: 0, scale: 0.3, detail: None, offset: 0.903, sharpness: 10.0 };
        assert_eq!(mask.amount([1.0, 0.0, 0.0, 1.0], Vec2::ZERO), 1.0);
        assert_eq!(mask.amount([0.0, 1.0, 1.0, 1.0], Vec2::ZERO), 0.0);
    }

    #[test]
    fn roughness_is_averaged_beside_the_colours() {
        assert_eq!(averaged(&[255, 0, 0, 255], [2, 2], 1), [0.5]);
        assert_eq!(averaged(&[255, 255, 0, 0, 255, 255, 255, 255], [4, 2], 2), [1.0, 0.0, 1.0, 1.0]);
        let tile = Tile::new(apart(vec![[255, 255, 255, 51]; 4], [2, 2]), Vec2::ONE, Vec2::ZERO, false).unwrap();
        assert!((tile.at(Vec2::ZERO) - Vec4::new(1.0, 1.0, 1.0, 0.2)).abs().max_element() < 1e-6);
    }

    #[test]
    fn a_tile_repeats() {
        let row = [[255, 255, 255, 255], [0, 0, 0, 0]];
        let image = apart([row, row].concat(), [2, 2]);
        let tile = Tile::new(image, Vec2::splat(4.0), Vec2::ZERO, true).unwrap();
        assert_eq!((tile.side, tile.at(Vec2::new(0.0625, 0.0625))), (2, Vec4::ONE));
        assert_eq!(tile.at(Vec2::new(0.1875, 0.0625)), Vec4::ZERO);
        assert_eq!(tile.at(Vec2::new(0.0625, 0.0625)), tile.at(Vec2::new(0.8125, 0.5625)));
    }
}
