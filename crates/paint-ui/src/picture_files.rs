//! Picture files of the user's. Whatever their format, the program goes on with a PNG.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use paint_core::project;

use crate::lettering::{LARGEST_SIDE, encode_png};

/// The formats, for texts that say what can be used.
pub const FORMATS: &str = "PNG, WebP, JPEG, BMP, GIF, TGA and TIFF";
const ENDINGS: [&str; 9] = ["png", "webp", "jpg", "jpeg", "bmp", "gif", "tga", "tif", "tiff"];

/// Whether the file's name is that of a picture.
pub fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ENDINGS.iter().any(|known| ending.eq_ignore_ascii_case(known)))
}

/// Asks for a picture; `None` when the user changed their mind.
pub fn choose() -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter(format!("Pictures ({FORMATS})"), &ENDINGS).pick_file()
}

/// The picture as a PNG file. One that is a PNG already stays as it is.
pub fn read(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    to_png(bytes, path).with_context(|| format!("could not use {}", path.display()))
}

fn to_png(bytes: Vec<u8>, path: &Path) -> Result<Vec<u8>> {
    ensure!(bytes.len() as u64 <= project::PICTURE_BYTES, "the file is too large");
    // the content counts, as pictures from the internet often have the wrong ending; only a TGA has nothing to know it by
    let is_tga = path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("tga"));
    let format = match image::guess_format(&bytes) {
        Ok(ImageFormat::Png) => return Ok(bytes),
        Ok(
            format @ (ImageFormat::WebP | ImageFormat::Jpeg | ImageFormat::Bmp | ImageFormat::Gif | ImageFormat::Tiff),
        ) => format,
        _ if is_tga => ImageFormat::Tga,
        _ => bail!("it is not a picture that can be read. Pictures can be {FORMATS}, but not videos"),
    };
    // it takes at most 512 MB of memory unless told otherwise
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder()?;
    let (width, height) = decoder.dimensions();
    ensure!(width.max(height) <= LARGEST_SIDE, "it is {width} x {height}; {LARGEST_SIDE} is the most");
    // cameras save pictures as the sensor lay, and say how to turn them
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let picture = picture.into_rgba8();
    let size = picture.dimensions().into();
    Ok(encode_png(picture.into_raw().as_chunks::<4>().0, size))
}

#[cfg(test)]
mod tests {
    use image::codecs::gif::GifEncoder;
    use image::codecs::jpeg::JpegEncoder;
    use image::{Frame, ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;
    use crate::lettering::read_png;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    /// The left half is red, the right one blue, and the last row see-through where the format can have that.
    fn sample(has_alpha: bool) -> DynamicImage {
        let picture = RgbaImage::from_fn(16, 8, |x, y| match (x, y) {
            (_, 7) if has_alpha => Rgba([0; 4]),
            (..8, _) => Rgba(RED),
            _ => Rgba(BLUE),
        });
        if has_alpha { picture.into() } else { DynamicImage::from(picture).into_rgb8().into() }
    }

    fn written(format: ImageFormat, has_alpha: bool) -> Vec<u8> {
        let mut file = Cursor::new(Vec::new());
        sample(has_alpha).write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    fn converted(bytes: Vec<u8>, name: &str) -> Result<(Vec<[u8; 4]>, [u32; 2])> {
        read_png(&to_png(bytes, Path::new(name))?)
    }

    fn is_near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 12)
    }

    #[test]
    fn every_format_becomes_a_png() {
        for (format, name, has_alpha) in [
            (ImageFormat::WebP, "a.webp", true),
            (ImageFormat::Jpeg, "a.JPG", false),
            (ImageFormat::Bmp, "a.bmp", false),
            (ImageFormat::Gif, "a.gif", true),
            (ImageFormat::Tga, "a.TGA", true),
            (ImageFormat::Tiff, "a.tif", true),
        ] {
            assert!(is_picture(Path::new(name)));
            let (pixels, size) = converted(written(format, has_alpha), name).unwrap();
            assert_eq!(size, [16, 8], "{name}");
            assert!(is_near(pixels[0], RED) && is_near(pixels[15], BLUE), "{name}: {:?}", &pixels[..16]);
            assert_eq!(pixels[16 * 7][3], if has_alpha { 0 } else { 255 }, "{name}");
        }
        let png = written(ImageFormat::Png, true);
        assert_eq!(to_png(png.clone(), Path::new("a.png")).unwrap(), png, "it stays as it is");
        assert!(converted(written(ImageFormat::WebP, true), "saved as.png").is_ok(), "the content counts");
    }

    #[test]
    fn a_moving_gif_gives_its_first_picture() {
        let mut file = Vec::new();
        let frames = [RED, BLUE].map(|colour| Frame::new(RgbaImage::from_pixel(4, 4, Rgba(colour))));
        GifEncoder::new(&mut file).encode_frames(frames).unwrap();
        assert_eq!(converted(file, "a.gif").unwrap(), (vec![RED; 16], [4, 4]));
    }

    #[test]
    fn a_photo_is_turned_as_its_camera_says() {
        // one entry: the orientation, 6, which means a quarter turn clockwise
        let exif = [b"II*\0\x08\0\0\0\x01\0".as_slice(), &[0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0], &[0; 4]].concat();
        let mut file = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut file, 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.encode_image(&sample(false)).unwrap();
        let (pixels, size) = converted(file, "a.jpeg").unwrap();
        assert_eq!(size, [8, 16]);
        assert!(is_near(pixels[0], RED) && is_near(pixels[7], RED) && is_near(pixels[8 * 15], BLUE));
    }

    #[test]
    fn what_is_no_picture_or_too_large_is_refused_with_the_reason() {
        let refused = |bytes: &[u8], name: &str| format!("{:#}", converted(bytes.to_vec(), name).unwrap_err());
        // a .webm, also under the name of a picture, and an .mp4
        for (bytes, name) in [
            (b"\x1a\x45\xdf\xa3\x01\0\0\0webm".as_slice(), "clip.webm"),
            (b"\x1a\x45\xdf\xa3\x01\0\0\0webm", "clip.webp"),
            (b"\0\0\0\x18ftypmp42\0\0\0\0", "clip.mp4"),
            (b"DDS |\0\0\0", "a.png"),
            (b"", "a.png"),
        ] {
            assert!(refused(bytes, name).contains("not a picture that can be read"), "{name}");
        }
        for name in ["clip.webm", "clip.mp4", "drawing.psd", "png"] {
            assert!(!is_picture(Path::new(name)), "{name}");
        }
        let webp = written(ImageFormat::WebP, true);
        assert!(converted(webp[..webp.len() / 2].to_vec(), "a.webp").is_err());
        let mut wide = Cursor::new(Vec::new());
        RgbImage::from_pixel(LARGEST_SIDE + 1, 1, Rgb([9; 3])).write_to(&mut wide, ImageFormat::Bmp).unwrap();
        assert!(refused(wide.get_ref(), "a.bmp").contains("8193 x 1; 8192 is the most"));
    }
}
