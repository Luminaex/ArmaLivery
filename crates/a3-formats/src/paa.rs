//! PAA textures: DXT1 and DXT5, with plain or LZO-compressed mips.
//!
//! What [`write`] makes has the structure of ImageToPAA's files: the tags AVGC, MAXC, FLAG (with alpha only) and OFFS, no
//! palette, mips down to 4 pixels on the shorter side, LZO for those above 128 pixels.

use std::ops::Range;

use texpresso::{Algorithm, COLOUR_WEIGHTS_UNIFORM, Format as Dxt, Params};

use crate::reader::Reader;
use crate::{Error, Result};

const LZO_FLAG: u16 = 0x8000;
/// Mips up to this size are stored plain.
const LARGEST_PLAIN: u32 = 128;
const SMALLEST_SIDE: u32 = 4;
/// Close to ImageToPAA on test images: 3 dB behind it (45 dB) on smooth gradients, ahead in flat and noisy parts.
const QUALITY: Params =
    Params { algorithm: Algorithm::IterativeClusterFit, weights: COLOUR_WEIGHTS_UNIFORM, weigh_colour_by_alpha: true };
/// Places in the list of mip offsets.
const OFFSETS: usize = 16;
/// A mip's length has three bytes.
const LONGEST_MIP: usize = 0xFF_FFFF;

pub struct Paa<'a> {
    data: &'a [u8],
    dxt: Dxt,
    /// Largest first.
    pub mips: Vec<Mip>,
}

pub struct Mip {
    pub width: u32,
    pub height: u32,
    lzo: bool,
    bytes: Range<usize>,
}

/// 8-bit straight-alpha RGBA, rows from the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl<'a> Paa<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(data, 0);
        let dxt = match r.u16()? {
            0xFF01 => Dxt::Bc1,
            0xFF05 => Dxt::Bc3,
            other => {
                return Err(Error::new(format!(
                    "{} textures are not supported, only DXT1 and DXT5",
                    format_name(other)
                )));
            }
        };
        while r.rest().starts_with(b"GGAT") {
            r.skip(8)?;
            let len = r.count()?;
            r.skip(len)?;
        }
        let palette_entries = usize::from(r.u16()?);
        r.skip(palette_entries * 3)?;
        let mut mips = Vec::new();
        loop {
            let (width, height) = (r.u16()?, r.u16()?);
            let lzo = width & LZO_FLAG != 0;
            let width = width & !LZO_FLAG;
            if width == 0 || height == 0 {
                break;
            }
            let len = r.bytes(3)?;
            let len = usize::from(len[0]) | usize::from(len[1]) << 8 | usize::from(len[2]) << 16;
            let start = r.pos();
            r.skip(len)?;
            mips.push(Mip { width: width.into(), height: height.into(), lzo, bytes: start..start + len });
        }
        if mips.is_empty() {
            return Err(Error::new("the texture has no image in it"));
        }
        Ok(Self { data, dxt, mips })
    }

    pub fn decode(&self, level: usize) -> Result<Image> {
        let mip = &self.mips[level];
        let (width, height) = (mip.width as usize, mip.height as usize);
        let want = self.dxt.compressed_size(width, height);
        let stored = &self.data[mip.bytes.clone()];
        let unpacked;
        let blocks = if mip.lzo {
            unpacked = lzo1x::decompress(stored, want).map_err(|e| Error::new(format!("mip {level}: LZO: {e}")))?;
            &unpacked
        } else {
            stored
        };
        if blocks.len() != want {
            let got = blocks.len();
            return Err(Error::new(format!("mip {level} ({width} x {height}) holds {got} bytes, expected {want}")));
        }
        let mut rgba = vec![0; width * height * 4];
        self.dxt.decompress(blocks, width, height, &mut rgba);
        Ok(Image { width: mip.width, height: mip.height, rgba })
    }
}

/// A texture file. `mips`: the image and its smaller versions, each half the size of the one before, down to a single
/// pixel, which is the average colour. DXT1 when every pixel of the image is opaque, otherwise DXT5.
pub fn write(mips: &[Image]) -> Result<Vec<u8>> {
    let (Some(image), Some(average)) = (mips.first(), mips.last()) else {
        return Err(Error::new("there is no image to write"));
    };
    for (level, mip) in mips.iter().enumerate() {
        let size = ((image.width >> level).max(1), (image.height >> level).max(1));
        if (mip.width, mip.height) != size || mip.rgba.len() != size.0 as usize * size.1 as usize * 4 {
            return Err(Error::new(format!("mip {level} does not have the size {} x {}", size.0, size.1)));
        }
    }
    let sides_fit = [image.width, image.height].iter().all(|side| side.is_power_of_two() && *side >= SMALLEST_SIDE);
    if !sides_fit || image.width.max(image.height) >= LZO_FLAG.into() || average.rgba.len() != 4 {
        return Err(Error::new(format!("{} x {} is not a size for a texture", image.width, image.height)));
    }

    let has_alpha = image.rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] < 255);
    let dxt = if has_alpha { Dxt::Bc3 } else { Dxt::Bc1 };
    let mut out = if has_alpha { 0xFF05u16 } else { 0xFF01 }.to_le_bytes().to_vec();
    let mut tag = |name: &[u8; 4], content: &[u8]| {
        out.extend(b"GGAT");
        out.extend(name.iter().rev());
        out.extend((content.len() as u32).to_le_bytes());
        out.extend(content);
    };
    let [r, g, b, a] = [0, 1, 2, 3].map(|channel| average.rgba[channel]);
    tag(b"AVGC", &[b, g, r, a]);
    tag(b"MAXC", &[255; 4]); // ImageToPAA writes white whatever the image holds
    if has_alpha {
        tag(b"FLAG", &1u32.to_le_bytes());
    }
    tag(b"OFFS", &[0; OFFSETS * 4]);
    let offsets = out.len() - OFFSETS * 4;
    out.extend(0u16.to_le_bytes()); // palette entries

    for (level, mip) in mips.iter().take_while(|mip| mip.width.min(mip.height) >= SMALLEST_SIDE).enumerate() {
        let (width, height) = (mip.width as usize, mip.height as usize);
        let mut stored = vec![0; dxt.compressed_size(width, height)];
        dxt.compress(&without_level_blocks(mip), width, height, QUALITY, &mut stored);
        let mut stored_width = mip.width as u16;
        if mip.width.max(mip.height) > LARGEST_PLAIN {
            let packed = lzo1x::compress(&stored);
            if packed.len() < stored.len() {
                stored = packed;
                stored_width |= LZO_FLAG;
            }
        }
        if stored.len() > LONGEST_MIP {
            return Err(Error::new(format!(
                "the {width} x {height} image is too detailed for the format: {} bytes, {LONGEST_MIP} at most",
                stored.len()
            )));
        }
        let start = u32::try_from(out.len()).map_err(|_| Error::new("the texture is larger than 4 GB"))?;
        out[offsets + level * 4..][..4].copy_from_slice(&start.to_le_bytes());
        out.extend(stored_width.to_le_bytes());
        out.extend((mip.height as u16).to_le_bytes());
        out.extend(&(stored.len() as u32).to_le_bytes()[..3]);
        out.extend(stored);
    }
    out.extend([0; 6]);
    Ok(out)
}

/// The image's pixels, with one of them changed by one step in each block of 4 x 4 whose colours differ but have the same
/// sum of red, green and blue. texpresso 2.0.2 gives such a block a single colour (it looks for the direction in which
/// the colours differ starting from grey, at a right angle to it): pure red next to pure blue would become all red.
fn without_level_blocks(image: &Image) -> Vec<u8> {
    let mut rgba = image.rgba.clone();
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    let (width, height) = (image.width as usize, image.height as usize);
    let sum = |pixel: [u8; 4]| pixel[..3].iter().map(|&channel| u32::from(channel)).sum::<u32>();
    for corner in (0..height).step_by(4).flat_map(|y| (0..width).step_by(4).map(move |x| y * width + x)) {
        let first = pixels[corner];
        let mut block = (0..16).map(|i| pixels[corner + i / 4 * width + i % 4]);
        if block.clone().all(|pixel| sum(pixel) == sum(first)) && block.any(|pixel| pixel[..3] != first[..3]) {
            let blue = &mut pixels[corner][2];
            *blue = if *blue == 255 { 254 } else { *blue + 1 };
        }
    }
    rgba
}

fn format_name(tag: u16) -> String {
    match tag {
        0xFF02 => "DXT2".into(),
        0xFF03 => "DXT3".into(),
        0xFF04 => "DXT4".into(),
        0x4444 => "ARGB4444".into(),
        0x1555 => "ARGB1555".into(),
        0x8888 => "ARGB8888".into(),
        0x8080 => "AI88 (grey with alpha)".into(),
        other => format!("unknown type {other:#06x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One 4 x 4 DXT1 block: red (palette colour 0) with its bottom row blue (colour 1).
    const BLOCK: [u8; 8] = [0x00, 0xF8, 0x1F, 0x00, 0x00, 0x00, 0x00, 0x55];

    fn paa(tag: u16, mips: &[(u16, u16, &[u8])]) -> Vec<u8> {
        let mut d = tag.to_le_bytes().to_vec();
        d.extend(b"GGATCGVA\x04\0\0\0\x01\x02\x03\x04");
        d.extend(0u16.to_le_bytes());
        for (width, height, bytes) in mips {
            d.extend(width.to_le_bytes());
            d.extend(height.to_le_bytes());
            d.extend(&(bytes.len() as u32).to_le_bytes()[..3]);
            d.extend(*bytes);
        }
        d.extend([0; 6]);
        d
    }

    #[test]
    fn decodes_plain_and_lzo_mips_to_the_same_pixels() {
        let blocks = BLOCK.repeat(8);
        let packed = lzo1x::compress(&blocks);
        let plain = paa(0xFF01, &[(16, 8, &blocks), (4, 4, &BLOCK)]);
        let lzo = paa(0xFF01, &[(16 | LZO_FLAG, 8, &packed), (4, 4, &BLOCK)]);
        let plain = Paa::parse(&plain).unwrap();
        let lzo = Paa::parse(&lzo).unwrap();
        assert_eq!(plain.mips.len(), 2);

        let image = plain.decode(0).unwrap();
        assert_eq!((image.width, image.height), (16, 8));
        assert_eq!(image, lzo.decode(0).unwrap());
        let pixel = |x: usize, y: usize| &image.rgba[(y * 16 + x) * 4..][..4];
        assert_eq!(pixel(5, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(5, 3), [0, 0, 255, 255]);
    }

    #[test]
    fn dxt5_keeps_its_alpha() {
        let block = [&[128, 0, 0, 0, 0, 0, 0, 0], &BLOCK[..]].concat();
        let data = paa(0xFF05, &[(4, 4, &block)]);
        let image = Paa::parse(&data).unwrap().decode(0).unwrap();
        assert_eq!(image.rgba[..4], [255, 0, 0, 128]);
    }

    #[test]
    fn other_formats_and_short_mips_are_errors() {
        let grey = paa(0x8080, &[(4, 4, &BLOCK)]);
        assert!(Paa::parse(&grey).err().unwrap().to_string().contains("AI88"));
        let short = paa(0xFF01, &[(8, 8, &BLOCK)]);
        assert!(Paa::parse(&short).unwrap().decode(0).is_err());
        assert!(Paa::parse(&paa(0xFF01, &[(LZO_FLAG, 8, &[])])).is_err());
    }

    /// An image and its smaller versions, each made of every other pixel.
    fn mips(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<Image> {
        (0..=width.max(height).ilog2())
            .map(|level| {
                let (w, h) = ((width >> level).max(1), (height >> level).max(1));
                let rgba =
                    (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| pixel(x << level, y << level));
                Image { width: w, height: h, rgba: rgba.collect() }
            })
            .collect()
    }

    fn largest_difference(a: &Image, b: &Image) -> u8 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        a.rgba.iter().zip(&b.rgba).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    }

    fn u32_at(data: &[u8], at: usize) -> usize {
        u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
    }

    #[test]
    fn written_textures_read_back() {
        let opaque = mips(512, 256, |x, y| [(x / 2) as u8, y as u8, 60, 255]);
        let clear = mips(256, 256, |x, y| [200, 40, y as u8, x as u8]);
        for (images, tag, header) in [(&opaque, 0xFF01u16, 112), (&clear, 0xFF05, 128)] {
            let data = write(images).unwrap();
            assert_eq!(data[..2], tag.to_le_bytes());
            let paa = Paa::parse(&data).unwrap();
            assert_eq!(paa.mips.len(), 7, "down to 8 x 4 and 4 x 4");
            for (level, mip) in paa.mips.iter().enumerate() {
                // ImageToPAA's files start their first mip here too
                let start = u32_at(&data, header - 2 - OFFSETS * 4 + level * 4);
                assert_eq!(start + 7, mip.bytes.start);
                assert_eq!(level == 0, start == header);
                assert_eq!(mip.lzo, mip.width > LARGEST_PLAIN);
            }
            let difference = largest_difference(&paa.decode(0).unwrap(), &images[0]);
            assert!(difference <= 8, "{difference}");
            assert_eq!(data[data.len() - 6..], [0; 6]);
        }
    }

    #[test]
    fn the_tags_are_those_of_image_to_paa() {
        let plain = write(&mips(256, 256, |_, _| [135, 0, 16, 255])).unwrap();
        assert_eq!(plain[2..34], *b"GGATCGVA\x04\0\0\0\x10\x00\x87\xFFGGATCXAM\x04\0\0\0\xFF\xFF\xFF\xFF");
        assert_eq!(plain[34..46], *b"GGATSFFO\x40\0\0\0");
        let clear = write(&mips(8, 8, |_, _| [135, 0, 16, 100])).unwrap();
        assert_eq!(clear[34..50], *b"GGATGALF\x04\0\0\0\x01\0\0\0");
    }

    #[test]
    fn neighbouring_colours_of_the_same_sum_stay_apart() {
        for [a, b] in [[[255, 0, 0], [0, 0, 255]], [[255, 0, 0], [0, 255, 0]], [[200, 50, 50], [50, 200, 50]]] {
            let striped = mips(8, 8, |x, _| {
                let [r, g, b] = if x % 2 == 0 { a } else { b };
                [r, g, b, 255]
            });
            let data = write(&striped).unwrap();
            let difference = largest_difference(&Paa::parse(&data).unwrap().decode(0).unwrap(), &striped[0]);
            assert!(difference <= 8, "{a:?} and {b:?}: {difference}");
        }
    }

    #[test]
    fn what_does_not_fit_the_format_is_an_error() {
        assert!(write(&[]).is_err());
        assert!(write(&mips(2, 2, |_, _| [0; 4])).is_err());
        assert!(write(&mips(64, 64, |_, _| [0; 4])[..3]).is_err(), "the average is missing");
        let mut wrong = mips(64, 64, |_, _| [0; 4]);
        wrong.remove(1);
        assert!(write(&wrong).is_err());
    }
}
