//! Makes images of texts, with the fonts installed on this PC, and of PNG files.

use std::io::Cursor;

use anyhow::{Context, Result, ensure};
use cosmic_text::fontdb::{FaceInfo, Query};
use cosmic_text::{
    Attrs, Buffer, CacheKeyFlags, Color, Family, FeatureTag, FontFeatures, FontSystem, Metrics, PhysicalGlyph, Shaping,
    Style, SwashCache, Weight,
};
use paint_core::{Content, Image, Pixel, Text, TextAlign, project};

/// Images are not wider or higher than this, in pixels.
pub const LARGEST_SIDE: u32 = 8192;
/// From one line to the next, in heights of the font.
const LINE: f32 = 1.2;
const BOLD: Weight = Weight::BOLD;

/// The installed fonts. They are looked for when they are first needed.
#[derive(Default)]
pub struct Fonts(Option<Loaded>);

struct Loaded {
    system: FontSystem,
    glyphs: SwashCache,
    families: Vec<String>,
}

/// Which styles a font family has besides the plain one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Styles {
    pub bold: bool,
    pub italic: bool,
}

/// A text that is drawn.
struct Letters {
    pixels: Vec<Pixel>,
    size: [u32; 2],
    /// This many pixels are as high as a capital letter.
    unit: f32,
}

impl Fonts {
    fn loaded(&mut self) -> &mut Loaded {
        self.0.get_or_insert_with(|| {
            let system = FontSystem::new();
            let families = system.db().faces().filter_map(|face| Some(face.families.first()?.0.clone()));
            // those are for text that runs from top to bottom
            let mut families: Vec<_> = families.filter(|name| !name.starts_with('@')).collect();
            families.sort_by_key(|name| name.to_lowercase());
            families.dedup();
            Loaded { system, glyphs: SwashCache::new(), families }
        })
    }

    pub fn families(&mut self) -> &[String] {
        &self.loaded().families
    }

    pub fn styles(&mut self, family: &str) -> Styles {
        let loaded = self.loaded();
        let faces = || loaded.system.db().faces();
        let of_family = |face: &&FaceInfo| face.families.iter().any(|(name, _)| name == family);
        Styles {
            bold: faces().filter(of_family).any(|face| face.weight >= Weight::SEMIBOLD),
            italic: faces().filter(of_family).any(|face| face.style != Style::Normal),
        }
    }

    /// The image of a text or a picture; `None` when nothing of it can be seen, as with a text of spaces.
    ///
    /// `unit`: this many pixels should be as high as a capital letter. A picture has the size it has.
    pub fn image(&mut self, content: &Content, unit: f32) -> Result<Option<Image>> {
        match content {
            Content::Text(text) => {
                let letters = self.text(text, unit)?;
                Ok(letters.map(|Letters { pixels, size, unit }| Image::new(&pixels, size, unit)))
            }
            Content::Picture(picture) => {
                let (pixels, size) =
                    decode_png(&picture.file).with_context(|| format!("could not use {}", picture.name))?;
                Ok(Some(Image::new(&pixels, size, size[1] as f32)))
            }
        }
    }

    pub fn ensure_installed(&mut self, font: &String) -> Result<()> {
        let is_there = self.loaded().families.contains(font);
        ensure!(is_there, "the font \"{font}\" is not installed on this PC: choose another");
        Ok(())
    }

    fn text(&mut self, text: &Text, unit: f32) -> Result<Option<Letters>> {
        self.ensure_installed(&text.font)?;
        let Loaded { system, glyphs, .. } = self.loaded();
        let attributes = Attrs::new()
            .family(Family::Name(&text.font))
            .weight(if text.bold { BOLD } else { Weight::NORMAL })
            .style(if text.italic { Style::Italic } else { Style::Normal })
            .cache_key_flags(CacheKeyFlags::DISABLE_HINTING);
        let (weight, style, stretch) = (attributes.weight, attributes.style, attributes.stretch);
        let query = Query { families: &[attributes.family], weight, stretch, style };
        let font = system.db().query(&query).and_then(|id| system.get_font(id, weight));
        let font = font.with_context(|| format!("the font \"{}\" cannot be read", text.font))?;
        let metrics = font.metrics();
        // symbols have no capital letters
        let capital = metrics.cap_height.filter(|height| *height > 0.0).unwrap_or(metrics.ascent);
        let capital = capital / f32::from(metrics.units_per_em);
        let set = text.typesetting;
        let mut attributes = attributes.letter_spacing(set.letter_spacing * capital);
        if set.letter_spacing != 0.0 {
            // letters that are joined in one glyph would stay together
            let mut features = FontFeatures::new();
            features.disable(FeatureTag::STANDARD_LIGATURES);
            attributes = attributes.font_features(features);
        }
        let slope = set.slant.to_radians().tan();
        // how far a row of a letter goes to the right, `y` below the line it stands on
        let leaning = |y: i32| -(y as f32 + 0.5) * slope;

        // once more if it is too large
        let mut unit = unit;
        loop {
            let size = unit / capital;
            let mut buffer = Buffer::new(system, Metrics::new(size, size * LINE * set.line_spacing));
            buffer.set_size(None, None);
            buffer.set_text(&text.text, &attributes, Shaping::Advanced, None);
            buffer.shape_until_scroll(system, false);
            let widest = buffer.layout_runs().map(|run| run.line_w).fold(0.0, f32::max);
            let placed: Vec<PhysicalGlyph> = buffer
                .layout_runs()
                .flat_map(|run| {
                    let left = match set.align {
                        TextAlign::Left => 0.0,
                        TextAlign::Centre => (widest - run.line_w) / 2.0,
                        TextAlign::Right => widest - run.line_w,
                    };
                    run.glyphs.iter().map(move |glyph| glyph.physical((left, run.line_y), 1.0)).collect::<Vec<_>>()
                })
                .collect();
            // the box is as large as what one sees of it, or as the leaning boxes of its letters
            let mut bounds: Option<[i32; 4]> = None;
            for glyph in &placed {
                let Some(image) = glyphs.get_image(system, glyph.cache_key) else { continue };
                let place = image.placement;
                if place.width > 0 && place.height > 0 {
                    let (left, top) = (glyph.x + place.left, glyph.y - place.top);
                    let ends = [-place.top, place.height as i32 - 1 - place.top].map(leaning);
                    let (least, most) = (ends[0].min(ends[1]).floor() as i32, ends[0].max(ends[1]).ceil() as i32);
                    let new = [left + least, top, left + place.width as i32 + most, top + place.height as i32];
                    let [a, b, c, d] = bounds.unwrap_or(new);
                    bounds = Some([a.min(new[0]), b.min(new[1]), c.max(new[2]), d.max(new[3])]);
                }
            }
            let Some([left, top, right, bottom]) = bounds else { return Ok(None) };
            let [width, height] = [(right - left) as u32, (bottom - top) as u32];
            let largest = width.max(height);
            if largest > LARGEST_SIDE {
                unit *= LARGEST_SIDE as f32 / largest as f32 * 0.98;
                continue;
            }
            let [r, g, b] = text.colour;
            // the colour is there where the letters are not, too, so that their edges do not get dark
            let mut pixels: Vec<Pixel> = vec![[r, g, b, 0]; width as usize * height as usize];
            for glyph in &placed {
                let (mut row, mut before) = (i32::MIN, 0.0);
                glyphs.with_pixels(system, glyph.cache_key, Color::rgb(r, g, b), |x, y, colour| {
                    let [r, g, b, alpha] = colour.as_rgba();
                    let mut put = |x: i32, alpha: f32| {
                        let (x, y) = ((glyph.x + x - left) as usize, (glyph.y + y - top) as usize);
                        let pixel = &mut pixels[y * width as usize + x];
                        let alpha = (alpha + 0.5) as u8;
                        // letters that touch each other do not add up
                        if alpha > pixel[3] {
                            *pixel = [r, g, b, alpha];
                        }
                    };
                    if y != row {
                        (row, before) = (y, 0.0);
                    }
                    // a row that leans by a part of a pixel has each of its pixels in two places
                    let (whole, part) = (leaning(y).floor(), leaning(y) - leaning(y).floor());
                    let (x, alpha) = (x + whole as i32, f32::from(alpha));
                    put(x, alpha * (1.0 - part) + before * part);
                    if part > 0.0 {
                        put(x + 1, alpha * part);
                    }
                    before = alpha;
                });
            }
            // each size has glyphs of its own
            glyphs.image_cache.clear();
            return Ok(Some(Letters { pixels, size: [width, height], unit }));
        }
    }
}

/// The pixels of a PNG file, rows from the top.
pub fn read_png(bytes: &[u8]) -> Result<(Vec<Pixel>, [u32; 2])> {
    let (pixels, size) = decode_png(bytes)?;
    ensure!(pixels.iter().any(|pixel| pixel[3] > 0), "nothing of it can be seen");
    Ok((pixels, size))
}

/// The same for a placed picture, of which everything may have been erased.
pub fn decode_png(bytes: &[u8]) -> Result<(Vec<Pixel>, [u32; 2])> {
    const MOST_BYTES: usize = 512 << 20;
    ensure!(bytes.len() as u64 <= project::PICTURE_BYTES, "the file is too large");
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: MOST_BYTES });
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info()?;
    let (width, height) = (reader.info().width, reader.info().height);
    ensure!(width.max(height) <= LARGEST_SIDE, "it is {width} x {height}; {LARGEST_SIDE} is the most");
    let mut data = vec![0; reader.output_buffer_size().context("the picture is too large")?];
    let picture = reader.next_frame(&mut data)?;
    let pixels: Vec<Pixel> = match (picture.color_type, picture.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => data.as_chunks::<4>().0.to_vec(),
        (png::ColorType::GrayscaleAlpha, png::BitDepth::Eight) => {
            data.as_chunks::<2>().0.iter().map(|&[grey, alpha]| [grey, grey, grey, alpha]).collect()
        }
        (colours, bits) => anyhow::bail!("its pixels have an unexpected format ({colours:?}, {bits:?})"),
    };
    Ok((pixels, [width, height]))
}

/// A PNG file of the pixels, made quickly rather than small.
pub fn encode_png(pixels: &[Pixel], [width, height]: [u32; 2]) -> Vec<u8> {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(Cursor::new(&mut file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    let written = encoder.write_header().and_then(|mut writer| {
        writer.write_image_data(pixels.as_flattened())?;
        writer.finish()
    });
    written.expect("a picture fits into memory");
    file
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paint_core::{Picture, Typesetting};

    use super::*;

    fn text(words: &str) -> Content {
        set(words, Typesetting::default())
    }

    fn set(words: &str, typesetting: Typesetting) -> Content {
        let (text, font) = (words.into(), "Arial".into());
        Content::Text(Text { text, font, bold: false, italic: false, colour: [200, 100, 50], typesetting })
    }

    /// Arial is a part of Windows.
    #[test]
    fn letters_have_the_height_that_is_asked_for() {
        let mut fonts = Fonts::default();
        let mut extent = |words: &str, unit| fonts.image(&text(words), unit).unwrap().unwrap().extent();
        for unit in [40.0, 300.0] {
            let one = extent("H", unit);
            assert!((one.y - 1.0).abs() < 0.05, "{one}");
            let more = extent("HHHH", unit);
            assert!(more.x > one.x * 4.0 && (more.y - one.y).abs() < 0.01, "{more}");
            // the second line is wider, and both are in the box
            let lines = extent("H\nHHHH", unit);
            assert!((lines.x - more.x).abs() < 0.05 && lines.y > 2.0, "{lines}");
        }
        // too large for a picture, so it has fewer pixels, but the same proportions
        let (small, large) = (extent("HHHHHHHHHHHH", 100.0), extent("HHHHHHHHHHHH", 4096.0));
        assert!((small - large).abs().max_element() < 0.1, "{small} and {large}");
    }

    #[test]
    fn letters_and_lines_stand_as_they_are_set() {
        let usual = Typesetting::default();
        let mut fonts = Fonts::default();
        let mut extent = |words: &str, set_as| fonts.image(&set(words, set_as), 200.0).unwrap().unwrap().extent();
        let is_near = |a: glam::Vec2, x: f32, y: f32| (a - glam::Vec2::new(x, y)).abs().max_element() < 0.02;

        // three gaps between four letters, and none after the last
        let (one, four) = (extent("H", usual), extent("HHHH", usual));
        let apart = Typesetting { letter_spacing: 0.5, ..usual };
        assert!(is_near(extent("HHHH", apart), four.x + 1.5, four.y) && is_near(extent("H", apart), one.x, one.y));

        // only the way between the lines changes
        let two = extent("H\nH", usual);
        let close = extent("H\nH", Typesetting { line_spacing: 0.5, ..usual });
        assert!(is_near(close, two.x, one.y + (two.y - one.y) / 2.0), "{two} and {close}");

        // the top goes to the side by as much as it is high, either way
        for slant in [45.0, -45.0] {
            let leaning = extent("H", Typesetting { slant, ..usual });
            assert!(is_near(leaning, one.x + one.y, one.y), "{leaning}");
        }
    }

    #[test]
    fn short_lines_go_where_they_are_aligned() {
        let mut fonts = Fonts::default();
        // the middle of the I, as a share of the width
        let mut middle = |align| {
            let Content::Text(text) = set("HHHH\nI", Typesetting { align, ..Typesetting::default() }) else { panic!() };
            let Letters { pixels, size: [width, height], .. } = fonts.text(&text, 100.0).unwrap().unwrap();
            let row = &pixels[(width * (height - 50)) as usize..][..width as usize];
            let inked: Vec<_> = (0..width).filter(|&x| row[x as usize][3] > 128).collect();
            inked.iter().sum::<u32>() as f32 / inked.len() as f32 / width as f32
        };
        let middles = [TextAlign::Left, TextAlign::Centre, TextAlign::Right].map(&mut middle);
        assert!(middles[0] < 0.1 && (middles[1] - 0.5).abs() < 0.02 && middles[2] > 0.9, "{middles:?}");
    }

    #[test]
    fn nothing_to_see_and_unknown_fonts() {
        let mut fonts = Fonts::default();
        assert!(fonts.image(&text(" \n "), 100.0).unwrap().is_none());
        let Content::Text(mut unknown) = text("A") else { panic!() };
        unknown.font = "No Such Font".into();
        let error = fonts.image(&Content::Text(unknown), 100.0).err().unwrap();
        assert!(error.to_string().contains("No Such Font"));
        assert_eq!(fonts.styles("Arial"), Styles { bold: true, italic: true });
        assert!(fonts.families().iter().any(|family| family == "Arial"));
    }

    #[test]
    fn pictures_are_read_and_damaged_ones_named() {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, 20, 10);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[77; 600]).unwrap();
        let mut fonts = Fonts::default();
        let mut image = |file: Vec<u8>| {
            fonts.image(&Content::Picture(Picture { name: "crest.png".into(), file: Arc::new(file) }), 1.0)
        };
        assert_eq!(image(file.clone()).unwrap().unwrap().extent(), glam::Vec2::new(2.0, 1.0));
        file.truncate(40);
        assert!(image(file).err().unwrap().to_string().contains("crest.png"));
    }
}
