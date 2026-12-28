//! Textures (`.edds`): a DDS file whose sizes come smallest first and may be packed with LZ4.

use anyhow::{Context, Result, bail, ensure};
use intel_tex_2::{RgbaSurface, bc7};
use rayon::prelude::*;

use crate::chunks::{pack_lz4, unpack_lz4};
use crate::reader::Reader;

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<[u8; 4]>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    /// One number per 4 x 4 block for red only.
    Bc4,
    Bc1,
    Bc3,
    /// Red and green.
    Bc5,
    Bc7,
    Rgba,
    Bgra,
    Red,
}

impl Format {
    /// From the number that DirectX has for it. Whether colours are sRGB makes no difference to the bytes.
    fn from_dxgi(number: u32) -> Result<Self> {
        Ok(match number {
            71 | 72 => Self::Bc1,
            77 | 78 => Self::Bc3,
            80 => Self::Bc4,
            83 => Self::Bc5,
            98 | 99 => Self::Bc7,
            28 | 29 => Self::Rgba,
            87 | 91 => Self::Bgra,
            61 => Self::Red,
            other => bail!("the pixel format {other} is not supported"),
        })
    }

    fn block_bytes(self) -> Option<usize> {
        match self {
            Self::Bc1 | Self::Bc4 => Some(8),
            Self::Bc3 | Self::Bc5 | Self::Bc7 => Some(16),
            Self::Rgba | Self::Bgra | Self::Red => None,
        }
    }

    fn decode(self, data: &[u8], width: usize, height: usize) -> Result<Vec<[u8; 4]>> {
        let (columns, rows) = (width.div_ceil(4), height.div_ceil(4));
        let expected = match self.block_bytes() {
            Some(bytes) => columns * rows * bytes,
            None => width * height * if self == Self::Red { 1 } else { 4 },
        };
        ensure!(data.len() == expected, "{width} x {height} pixels in {} bytes instead of {expected}", data.len());
        let Some(block_bytes) = self.block_bytes() else {
            return Ok(match self {
                Self::Red => data.iter().map(|&red| [red, red, red, 255]).collect(),
                Self::Bgra => data.as_chunks().0.iter().map(|&[b, g, r, a]| [r, g, b, a]).collect(),
                _ => data.as_chunks().0.to_vec(),
            });
        };
        let mut out = vec![[0, 0, 0, 255]; width * height];
        for (number, block) in data.chunks_exact(block_bytes).enumerate() {
            let pixels = self.decode_block(block);
            let (left, top) = (number % columns * 4, number / columns * 4);
            for y in top..(top + 4).min(height) {
                for x in left..(left + 4).min(width) {
                    out[y * width + x] = pixels[(y - top) * 4 + x - left];
                }
            }
        }
        Ok(out)
    }

    fn decode_block(self, block: &[u8]) -> [[u8; 4]; 16] {
        let mut rgba = [0; 64];
        match self {
            Self::Bc1 => bcdec_rs::bc1(block, &mut rgba, 16),
            Self::Bc3 => bcdec_rs::bc3(block, &mut rgba, 16),
            Self::Bc7 => bcdec_rs::bc7(block, &mut rgba, 16),
            Self::Bc4 => {
                let mut red = [0; 16];
                bcdec_rs::bc4(block, &mut red, 4, false);
                return red.map(|red| [red, red, red, 255]);
            }
            Self::Bc5 => {
                let mut pairs = [0; 32];
                bcdec_rs::bc5(block, &mut pairs, 8, false);
                return std::array::from_fn(|i| [pairs[2 * i], pairs[2 * i + 1], 0, 255]);
            }
            Self::Rgba | Self::Bgra | Self::Red => unreachable!("these have no blocks"),
        }
        std::array::from_fn(|i| rgba[4 * i..][..4].try_into().expect("four bytes"))
    }
}

/// Colours with alpha, 32 bits, and the bits of red, green and blue.
const PLAIN_BGRA: [u32; 5] = [0x41, 32, 0xFF_0000, 0xFF00, 0xFF];

/// Where in the header its first unused number would be, Bohemia's tools leave their mark.
const MADE_BY_ENFUSION: (usize, &[u8]) = (36, b"ENF1");
/// BC7 with colours in sRGB, in DirectX' numbers.
const BC7_SRGB: u32 = 99;
const HEAD: usize = 148;

/// Writes a texture as the game's tools do for colours: BC7 in sRGB, with alpha as it is. `levels`: the image and all its
/// smaller versions, each half as large as the one before.
pub fn write(levels: &[Image]) -> Result<Vec<u8>> {
    let full = levels.first().context("a texture without an image")?;
    let mut expected = [full.width, full.height];
    ensure!(expected.iter().all(|side| side.is_power_of_two()), "sides must be powers of two, not {expected:?}");
    for (number, level) in levels.iter().enumerate() {
        ensure!([level.width, level.height] == expected, "level {number} is {} x {}", level.width, level.height);
        ensure!(level.rgba.len() == expected[0] as usize * expected[1] as usize, "level {number} has the wrong size");
        ensure!((number + 1 == levels.len()) == (expected == [1, 1]), "the smaller versions do not go down to a pixel");
        expected = expected.map(|side| (side / 2).max(1));
    }
    let mut out = vec![0; HEAD];
    let mut set = |at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    // the header's size, what it has (sides, format, number of levels, packed size), and the sides
    let start = [124, 0xA_1007, full.height, full.width, full.width * full.height, 0, levels.len() as u32];
    start.into_iter().enumerate().for_each(|(number, value)| set(4 + 4 * number, value));
    set(76, 32); // the size of what describes the pixels, which only refers to the second header
    set(80, 4);
    set(108, 0x40_1008); // a texture with smaller versions
    // the second header: flat, one image
    [BC7_SRGB, 3, 0, 1, 0].into_iter().enumerate().for_each(|(number, value)| set(128 + 4 * number, value));
    out[..4].copy_from_slice(b"DDS ");
    out[84..88].copy_from_slice(b"DX10");
    out[MADE_BY_ENFUSION.0..][..4].copy_from_slice(MADE_BY_ENFUSION.1);

    let stored: Vec<_> = levels.par_iter().rev().map(stored).collect();
    for (packing, data) in &stored {
        out.extend_from_slice(*packing);
        out.extend((data.len() as u32).to_le_bytes());
    }
    stored.iter().for_each(|(_, data)| out.extend(data));
    Ok(out)
}

/// A level as it is in the file, packed if that makes it smaller.
fn stored(level: &Image) -> (&'static [u8; 4], Vec<u8>) {
    let blocks = compressed(level);
    let packed = [&(blocks.len() as u32).to_le_bytes()[..], &pack_lz4(&blocks)].concat();
    if packed.len() < blocks.len() { (b"LZ4 ", packed) } else { (b"COPY", blocks) }
}

/// BC7 blocks, those at the edge of tiny images filled up with their last pixels.
fn compressed(Image { width, height, rgba }: &Image) -> Vec<u8> {
    let (columns, rows) = (width.div_ceil(4), height.div_ceil(4));
    let pixel = |x: u32, y: u32| rgba[(y.min(height - 1) * width + x.min(width - 1)) as usize];
    let row = |row: u32| {
        let lines = (4 * row..4 * row + 4).flat_map(|y| (0..4 * columns).map(move |x| pixel(x, y)));
        let pixels: Vec<_> = lines.collect();
        let surface = RgbaSurface { data: pixels.as_flattened(), width: 4 * columns, height: 4, stride: 16 * columns };
        bc7::compress_blocks(&bc7::alpha_basic_settings(), &surface)
    };
    (0..rows).into_par_iter().flat_map_iter(row).collect()
}

/// Reads a texture in full size.
pub fn read(data: &[u8]) -> Result<Image> {
    let mut reader = Reader::new(data, 0);
    ensure!(reader.bytes(4)? == b"DDS ", "this is not a texture");
    reader.bytes(8)?;
    let (height, width) = (reader.u32()?, reader.u32()?);
    reader.bytes(8)?;
    let levels = reader.u32()?.max(1);
    let mut described = Reader::new(data, 80);
    let (kind, name) = (described.u32()?, described.bytes(4)?);
    let (format, start) = if name == b"DX10" {
        (Format::from_dxgi(Reader::new(data, 128).u32()?)?, HEAD)
    } else {
        // the older header tells where in a pixel the colours are
        let described = [kind, described.u32()?, described.u32()?, described.u32()?, described.u32()?];
        ensure!(described == PLAIN_BGRA, "the pixels are described in the unknown way {described:x?}");
        (Format::Bgra, 128)
    };
    ensure!((1..=16384).contains(&width) && (1..=16384).contains(&height), "it is {width} x {height} pixels large");

    let mut reader = Reader::new(data, start);
    let mut stored = Vec::new();
    for _ in 0..levels {
        stored.push((reader.bytes(4)?, reader.u32()? as usize));
    }
    let (&(packing, length), smaller) = stored.split_last().expect("at least one");
    reader.bytes(smaller.iter().map(|(_, length)| length).sum())?;
    let largest = reader.bytes(length)?;
    ensure!(reader.is_at_end(), "the texture goes on after its end");
    let unpacked;
    let pixels = match packing {
        b"COPY" => largest,
        b"LZ4 " => {
            let (size, blocks) = largest.split_first_chunk().context("the full size is empty")?;
            unpacked = unpack_lz4(blocks, u32::from_le_bytes(*size) as usize)?;
            &unpacked
        }
        other => bail!("the full size is packed in the unknown way {}", other.escape_ascii()),
    };
    let rgba = format.decode(pixels, width as usize, height as usize)?;
    Ok(Image { width, height, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture(dxgi: u32, size: [u32; 2], levels: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = vec![0; HEAD];
        out[..4].copy_from_slice(b"DDS ");
        out[84..88].copy_from_slice(b"DX10");
        for (at, value) in [(12, size[1]), (16, size[0]), (28, levels.len() as u32), (128, dxgi)] {
            out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (packing, data) in levels {
            out.extend([&packing[..], &(data.len() as u32).to_le_bytes()].concat());
        }
        levels.iter().for_each(|(_, data)| out.extend(*data));
        out
    }

    #[test]
    fn the_full_size_is_the_last_one() {
        let pixels = [[1, 2, 3, 4], [5, 6, 7, 8]];
        let data = texture(28, [2, 1], &[(b"COPY", &[9; 4]), (b"COPY", pixels.as_flattened())]);
        assert_eq!(read(&data).unwrap(), Image { width: 2, height: 1, rgba: pixels.to_vec() });
        assert!(read(&data[..data.len() - 1]).is_err());
        assert!(read(&texture(2, [2, 1], &[(b"COPY", &[0; 32])])).is_err());
    }

    #[test]
    fn what_was_written_can_be_read() {
        let image = |width: u32, height: u32| {
            let pixel = |i: u32| [(i % width * 200 / width) as u8, (i / width * 200 / height) as u8, 90, 150];
            Image { width, height, rgba: (0..width * height).map(pixel).collect() }
        };
        let sizes = |[width, height]: [u32; 2]| {
            let last = width.max(height).ilog2();
            (0..=last).map(|level| image((width >> level).max(1), (height >> level).max(1))).collect::<Vec<_>>()
        };
        let levels = sizes([256, 64]);
        let data = write(&levels).unwrap();
        assert_eq!((&data[84..88], &data[36..40], data[28]), (&b"DX10"[..], &b"ENF1"[..], 9));
        let largest_error = |a: &Image, b: &Image| {
            assert_eq!((a.width, a.height), (b.width, b.height));
            let pairs = a.rgba.as_flattened().iter().zip(b.rgba.as_flattened());
            pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap()
        };
        assert!(largest_error(&read(&data).unwrap(), &levels[0]) <= 4);
        assert!(largest_error(&read(&write(&sizes([2, 1])).unwrap()).unwrap(), &image(2, 1)) <= 4);
        assert!(write(&levels[..8]).is_err() && write(&levels[1..]).is_ok() && write(&[]).is_err());
        assert!(write(&[image(3, 1), image(1, 1)]).is_err());
    }

    #[test]
    fn reads_the_older_header() {
        let mut data = texture(0, [1, 1], &[(b"COPY", &[1, 2, 3, 4])]);
        data.drain(128..148);
        for (value, at) in PLAIN_BGRA.iter().zip([80, 88, 92, 96, 100]) {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        data[84..88].fill(0);
        assert_eq!(read(&data).unwrap().rgba, [[3, 2, 1, 4]]);
        data[88] = 24;
        assert!(read(&data).is_err());
    }

    #[test]
    fn unpacks_lz4_and_colour_blocks() {
        // BC1: both colours pure red, on 8 x 4 pixels of which 6 x 3 are used
        let block = [0x00, 0xF8, 0x00, 0xF8, 0, 0, 0, 0];
        let blocks = lz4_flex::block::compress(&[block, block].concat());
        let head = (blocks.len() as u32 | 1 << 31).to_le_bytes();
        let packed = [&16u32.to_le_bytes()[..], &head, &blocks].concat();
        let image = read(&texture(72, [6, 3], &[(b"LZ4 ", &packed)])).unwrap();
        assert_eq!(image.rgba, vec![[255, 0, 0, 255]; 18]);
    }
}
