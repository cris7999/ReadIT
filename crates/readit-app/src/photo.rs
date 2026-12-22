//! Reads the picture of a signature, from a file PNG or JPEG.

use std::io::Cursor;

use png::{ColorType, Transformations};
use readit_core::mark::Picture;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// The tag of how a camera was held, in the notes of a photo.
const ORIENTATION: u16 = 0x0112;

type Pixels = (usize, usize, Vec<[u8; 4]>);

/// The picture in a file, without its paper.
pub fn read(bytes: &[u8]) -> Result<Picture, String> {
    let pixels = if bytes.starts_with(b"\x89PNG") {
        read_png(bytes)
    } else {
        read_jpeg(bytes)
    };
    let (width, height, pixels) = pixels.ok_or("no es una imagen PNG o JPG")?;
    let picture = Picture::new(width, height, pixels.as_flattened());
    picture.ok_or_else(|| "no se ve ninguna firma en ella".into())
}

fn read_png(bytes: &[u8]) -> Option<Pixels> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    data.truncate(info.buffer_size());
    let pixels = match info.color_type {
        ColorType::Grayscale => data.iter().map(|gray| [*gray, *gray, *gray, 255]).collect(),
        ColorType::GrayscaleAlpha => {
            let pixels = data.as_chunks().0.iter();
            pixels
                .map(|[gray, alpha]| [*gray, *gray, *gray, *alpha])
                .collect()
        }
        ColorType::Rgb => opaque(&data),
        ColorType::Rgba => data.as_chunks().0.to_vec(),
        ColorType::Indexed => return None,
    };
    Some((info.width as usize, info.height as usize, pixels))
}

fn read_jpeg(bytes: &[u8]) -> Option<Pixels> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(bytes), options);
    let data = decoder.decode().ok()?;
    let (width, height) = decoder.dimensions()?;
    let orientation = decoder.exif().and_then(|notes| orientation(notes));
    Some(upright(
        width,
        height,
        opaque(&data),
        orientation.unwrap_or(1),
    ))
}

fn opaque(data: &[u8]) -> Vec<[u8; 4]> {
    let pixels = data.as_chunks().0.iter();
    pixels
        .map(|[red, green, blue]| [*red, *green, *blue, 255])
        .collect()
}

/// How the camera was held, from 1 to 8, in the notes of a photo: a small
/// TIFF file.
fn orientation(notes: &[u8]) -> Option<u16> {
    let is_little = notes.starts_with(b"II");
    let short = |at: usize| {
        let bytes = [*notes.get(at)?, *notes.get(at + 1)?];
        Some(if is_little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let (first, second) = (usize::from(short(4)?), usize::from(short(6)?));
    let start = if is_little {
        first + (second << 16)
    } else {
        second + (first << 16)
    };
    let entries = (0..usize::from(short(start)?)).map(|entry| start + 2 + entry * 12);
    let mut entries = entries.take_while(|entry| *entry < notes.len());
    let entry = entries.find(|entry| short(*entry) == Some(ORIENTATION))?;
    short(entry + 8)
}

/// Turns a photo as the camera was held. Cameras do not flip them.
fn upright(width: usize, height: usize, pixels: Vec<[u8; 4]>, orientation: u16) -> Pixels {
    let take = |places: &mut dyn Iterator<Item = usize>| places.map(|at| pixels[at]).collect();
    match orientation {
        3 => (width, height, pixels.into_iter().rev().collect()),
        6 => {
            let mut places = (0..width).flat_map(|x| (0..height).rev().map(move |y| y * width + x));
            (height, width, take(&mut places))
        }
        8 => {
            let mut places = (0..width)
                .rev()
                .flat_map(|x| (0..height).map(move |y| y * width + x));
            (height, width, take(&mut places))
        }
        _ => (width, height, pixels),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(color: ColorType, data: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(color);
        let mut writer = encoder.write_header().expect("written");
        writer.write_image_data(data).expect("written");
        writer.finish().expect("written");
        bytes
    }

    #[test]
    fn pictures_of_every_kind_are_read() {
        let red = [[200, 0, 0, 90], [0, 0, 200, 80]];
        let picture = read(&png(ColorType::Rgba, red.as_flattened())).expect("read");
        assert_eq!(picture.rgba(), red.as_flattened());
        let picture = read(&png(ColorType::GrayscaleAlpha, &[7, 90, 8, 80])).expect("read");
        assert_eq!(picture.rgba(), [7, 7, 7, 90, 8, 8, 8, 80]);
        // The white one is paper.
        for (color, data) in [
            (ColorType::Grayscale, vec![0, 255]),
            (ColorType::Rgb, vec![0, 0, 0, 255, 255, 255]),
        ] {
            let picture = read(&png(color, &data)).expect("read");
            assert_eq!(picture.rgba(), [0, 0, 0, 255], "{color:?}");
        }
        for bad in [&b"text"[..], b"\x89PNG", b""] {
            assert!(read(bad).is_err());
        }
        assert!(read(&png(ColorType::Rgba, &[0; 8])).is_err());
    }

    #[test]
    fn photos_are_turned_as_the_camera_was_held() {
        let little = b"II*\0\x08\0\0\0\x02\0\x0F\x01\x02\0\0\0\0\0\0\0\0\0\
            \x12\x01\x03\0\x01\0\0\0\x06\0\0\0";
        assert_eq!(orientation(little), Some(6));
        let big = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x08\0\0";
        assert_eq!(orientation(big), Some(8));
        for bad in [&b""[..], b"MM\0*\0\0\0\x08\0\x09", b"II*\0\xFF\xFF\xFF\xFF"] {
            assert_eq!(orientation(bad), None);
        }
        let pixels = |values: [u8; 6]| values.map(|value| [value; 4]).to_vec();
        // 1 2 3
        // 4 5 6
        let turn = |orientation| upright(3, 2, pixels([1, 2, 3, 4, 5, 6]), orientation);
        assert_eq!(turn(1), (3, 2, pixels([1, 2, 3, 4, 5, 6])));
        assert_eq!(turn(3), (3, 2, pixels([6, 5, 4, 3, 2, 1])));
        assert_eq!(turn(6), (2, 3, pixels([4, 1, 5, 2, 6, 3])));
        assert_eq!(turn(8), (2, 3, pixels([3, 6, 2, 5, 1, 4])));
    }
}
