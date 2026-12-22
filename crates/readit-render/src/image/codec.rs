//! The formats that only images use, each decoded by its own library.

use std::panic::{AssertUnwindSafe, catch_unwind};

use readit_core::document::Document;
use readit_core::image::{ImageCodec, ImageFormat};
use readit_core::object::{Dictionary, Object};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace as JpegSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use rayon::prelude::*;

use crate::dict::{entry, number};
use crate::image::samples::Samples;
use crate::picture::Raster;

/// Turns the data of an image into samples, so that libraries can be swapped.
trait Decoder {
    /// `None` if nothing can be decoded, or it is more than `limit` samples.
    fn decode(&self, data: &[u8], limit: usize) -> Option<Decoded>;
}

pub(crate) struct Decoded {
    pub(crate) samples: Samples,
    /// Only JPEG 2000 can hold it.
    pub(crate) alpha: Option<Raster<1>>,
}

impl From<Samples> for Decoded {
    fn from(samples: Samples) -> Self {
        Self {
            samples,
            alpha: None,
        }
    }
}

/// What `data` holds, coded with `codec`. `size` is what the PDF says of the
/// image; the data may know better. `is_palette` is whether samples are
/// numbers of colors.
pub(crate) fn decode(
    doc: &Document,
    codec: &ImageCodec,
    data: &[u8],
    size: (usize, usize),
    is_palette: bool,
    limit: usize,
) -> Option<Decoded> {
    let decoder: Box<dyn Decoder> = match codec.format {
        ImageFormat::Jpeg => Box::new(Jpeg {
            is_rgb: entry(doc, &codec.parms, "ColorTransform") == Object::Integer(0),
        }),
        ImageFormat::Jpeg2000 => Box::new(Jpeg2000 { is_palette }),
        ImageFormat::Jbig2 => Box::new(Jbig2 {
            globals: globals(doc, &codec.parms),
        }),
        ImageFormat::Fax => Box::new(Fax::read(doc, &codec.parms, size.1)),
    };
    // The libraries should not fail this way, but a broken image must never
    // take down the page, let alone the program.
    catch_unwind(AssertUnwindSafe(|| decoder.decode(data, limit))).ok()?
}

struct Jpeg {
    /// Whether colors are not converted, unless the data says so.
    is_rgb: bool,
}

impl Jpeg {
    /// The space to decode to an image in `space`.
    fn output_space(&self, space: JpegSpace) -> JpegSpace {
        match space {
            JpegSpace::Luma => JpegSpace::Luma,
            JpegSpace::CMYK | JpegSpace::YCCK => JpegSpace::CMYK,
            // Without conversion.
            JpegSpace::YCbCr if self.is_rgb => JpegSpace::YCbCr,
            _ => JpegSpace::RGB,
        }
    }
}

impl Decoder for Jpeg {
    fn decode(&self, data: &[u8], limit: usize) -> Option<Decoded> {
        let max_side = usize::from(u16::MAX);
        let options = DecoderOptions::default()
            .set_strict_mode(false)
            .set_max_width(max_side)
            .set_max_height(max_side);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
        decoder.decode_headers().ok()?;
        let space = self.output_space(decoder.input_colorspace()?);
        decoder.set_options(options.jpeg_set_out_colorspace(space));
        decoder.output_buffer_size().filter(|size| *size <= limit)?;
        let values = decoder.decode().ok()?;
        let (width, height) = decoder.dimensions()?;
        let components = space.num_components();
        (values.len() == width * height * components).then_some(())?;
        let samples = Samples {
            width,
            height,
            components,
            bits: 8,
            values,
        };
        Some(samples.into())
    }
}

struct Jpeg2000 {
    is_palette: bool,
}

impl Decoder for Jpeg2000 {
    fn decode(&self, data: &[u8], limit: usize) -> Option<Decoded> {
        let settings = hayro_jpeg2000::DecodeSettings {
            resolve_palette_indices: !self.is_palette,
            ..Default::default()
        };
        let image = hayro_jpeg2000::Image::new(data, &settings).ok()?;
        let (width, height) = (image.width() as usize, image.height() as usize);
        let colors = usize::from(image.color_space().num_channels());
        let length = width.checked_mul(height)?.checked_mul(colors + 1)?;
        (length <= limit).then_some(())?;
        let mut context = hayro_jpeg2000::DecoderContext::default();
        context.set_workers(rayon::current_num_threads());
        let decoded = image.decode(&mut context).ok()?;
        if self.is_palette {
            let numbers = decoded.components().first()?;
            return numbers_of_colors(numbers, width, height).map(Decoded::from);
        }
        let channels = decoded.components().len();
        let values = decoded.data_u8().ok()?;
        (values.len() == width * height * channels && channels > 0).then_some(())?;
        let samples = Samples {
            width,
            height,
            components: channels,
            bits: 8,
            values,
        };
        if image.has_alpha() && channels > 1 {
            Some(split_alpha(&samples))
        } else {
            Some(samples.into())
        }
    }
}

fn numbers_of_colors(
    numbers: &hayro_jpeg2000::ComponentData,
    width: usize,
    height: usize,
) -> Option<Samples> {
    let samples = Samples {
        width,
        height,
        components: 1,
        bits: u32::from(numbers.bit_depth()).min(8),
        values: numbers.samples().iter().map(|n| *n as u8).collect(),
    };
    (samples.values.len() == width * height).then_some(samples)
}

/// Takes the last component of each pixel as its opacity.
fn split_alpha(samples: &Samples) -> Decoded {
    let colors = samples.components - 1;
    let values = samples.pixels().flat_map_iter(|pixel| &pixel[..colors]);
    Decoded {
        alpha: samples.map(|pixel| pixel[colors]),
        samples: Samples {
            width: samples.width,
            height: samples.height,
            components: colors,
            bits: samples.bits,
            values: values.copied().collect(),
        },
    }
}

struct Jbig2 {
    /// What several images share.
    globals: Vec<u8>,
}

fn globals(doc: &Document, parms: &Dictionary) -> Vec<u8> {
    let stream = parms.get("JBIG2Globals").map(|globals| doc.stream(globals));
    match stream {
        Some(Ok(Some(stream))) => doc.decode_stream(&stream).unwrap_or_default(),
        _ => Vec::new(),
    }
}

impl Decoder for Jbig2 {
    fn decode(&self, data: &[u8], limit: usize) -> Option<Decoded> {
        let settings = hayro_jbig2::DecodeSettings {
            memory_limit: Some(limit),
            ..Default::default()
        };
        let globals = hayro_jbig2::Globals::new(&self.globals, &settings).ok()?;
        let page = hayro_jbig2::Page::new_embedded(data, Some(&globals), &settings).ok()?;
        let (width, height) = (page.width() as usize, page.height() as usize);
        width
            .checked_mul(height)
            .filter(|size| (1..=limit).contains(size))?;
        let mut values = page.decode().ok()?.data_u8().ok()?;
        // Black is 0 and white, 255.
        values.iter_mut().for_each(|value| *value >>= 7);
        let samples = Samples {
            width,
            height,
            components: 1,
            bits: 1,
            values,
        };
        Some(samples.into())
    }
}

/// CCITT groups 3 and 4 (ISO 32000-2 §7.4.6).
struct Fax {
    settings: hayro_ccitt::DecodeSettings,
    black: u8,
}

impl Fax {
    fn read(doc: &Document, parms: &Dictionary, height: usize) -> Self {
        let integer = |key, default| {
            let value = number(&entry(doc, parms, key));
            value.map_or(default, |value| value as i64)
        };
        let flag = |key, default| match entry(doc, parms, key) {
            Object::Boolean(value) => value,
            _ => default,
        };
        Self {
            settings: hayro_ccitt::DecodeSettings {
                columns: u32::try_from(integer("Columns", 1728)).unwrap_or(0),
                rows: u32::try_from(height).unwrap_or(0),
                end_of_block: flag("EndOfBlock", true),
                end_of_line: flag("EndOfLine", false),
                rows_are_byte_aligned: flag("EncodedByteAlign", false),
                encoding: match integer("K", 0) {
                    ..0 => hayro_ccitt::EncodingMode::Group4,
                    0 => hayro_ccitt::EncodingMode::Group3_1D,
                    1.. => hayro_ccitt::EncodingMode::Group3_2D,
                },
                strict: false,
                cancel: None,
            },
            black: u8::from(flag("BlackIs1", false)),
        }
    }
}

impl Decoder for Fax {
    fn decode(&self, data: &[u8], limit: usize) -> Option<Decoded> {
        let (width, height) = (self.settings.columns as usize, self.settings.rows as usize);
        let length = width
            .checked_mul(height)
            .filter(|n| (1..=limit).contains(n))?;
        let mut rows = FaxRows {
            values: Vec::with_capacity(length),
            width,
            length,
            black: self.black,
        };
        // Broken data still shows the rows before the failure.
        let _outcome = hayro_ccitt::decode(data, &mut rows, &self.settings);
        (!rows.values.is_empty()).then_some(())?;
        rows.values.resize(length, 1 - self.black);
        let samples = Samples {
            width,
            height,
            components: 1,
            bits: 1,
            values: rows.values,
        };
        Some(samples.into())
    }
}

struct FaxRows {
    values: Vec<u8>,
    width: usize,
    /// How many values there may be.
    length: usize,
    black: u8,
}

impl hayro_ccitt::Decoder for FaxRows {
    fn push_row(&mut self, changes: &[u32]) {
        let start = self.values.len();
        if start == self.length {
            return;
        }
        let end = start + self.width;
        let mut color = 1 - self.black;
        for change in changes {
            let place = start + (*change as usize).min(self.width);
            self.values.resize(place.max(self.values.len()), color);
            color = 1 - color;
        }
        self.values.resize(end, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use readit_core::parser::parse_object;
    use readit_core::test_pdf::pdf;

    const LIMIT: usize = 16 * 16 * 4;

    fn run(format: ImageFormat, parms: &str, data: &[u8], limit: usize) -> Option<Decoded> {
        let doc = Document::from_bytes(pdf(&["<< /Type /Catalog >>"])).expect("should open");
        let Ok(Object::Dictionary(parms)) = parse_object(parms.as_bytes()) else {
            panic!("should be a dictionary: {parms}");
        };
        let codec = ImageCodec { format, parms };
        decode(&doc, &codec, data, (16, 16), false, limit)
    }

    /// The pixels at the left and right ends of the first and last rows,
    /// which must be the same.
    fn ends(samples: &Samples) -> (Vec<u8>, Vec<u8>) {
        assert_eq!((samples.width, samples.height), (16, 16));
        let pixels: Vec<&[u8]> = samples.pixels().collect();
        assert_eq!(pixels.len(), 256);
        assert_eq!((pixels[0], pixels[15]), (pixels[240], pixels[255]));
        (pixels[0].to_vec(), pixels[15].to_vec())
    }

    fn assert_near(found: &Samples, left: &[u8], right: &[u8]) {
        let (found_left, found_right) = ends(found);
        let near = |found: &[u8], expected: &[u8]| {
            let all = found.iter().zip(expected).all(|(a, b)| a.abs_diff(*b) <= 4);
            assert!(
                all && found.len() == expected.len(),
                "{found:?} is not {expected:?}"
            );
        };
        near(&found_left, left);
        near(&found_right, right);
    }

    #[test]
    fn jpeg_images_keep_their_colors() {
        let jpeg = |data: &[u8]| {
            let decoded = run(ImageFormat::Jpeg, "<< >>", data, LIMIT).expect("should decode");
            assert_eq!(decoded.samples.bits, 8);
            decoded.samples
        };
        assert_near(
            &jpeg(include_bytes!("../../assets/test/gray.jpg")),
            &[50],
            &[200],
        );
        let rgb = include_bytes!("../../assets/test/rgb.jpg");
        assert_near(&jpeg(rgb), &[200, 50, 30], &[30, 60, 200]);
        // Pillow writes the inks inverted, as Photoshop does.
        let cmyk = include_bytes!("../../assets/test/cmyk.jpg");
        assert_near(&jpeg(cmyk), &[55, 205, 225, 255], &[225, 195, 55, 155]);
    }

    #[test]
    fn jpeg_2000_images_keep_their_colors_and_opacity() {
        let decode =
            |data: &[u8]| run(ImageFormat::Jpeg2000, "<< >>", data, LIMIT).expect("should decode");
        let image = decode(include_bytes!("../../assets/test/rgb.jp2"));
        assert_near(&image.samples, &[200, 50, 30], &[30, 60, 200]);
        assert_eq!(image.alpha, None);
        let image = decode(include_bytes!("../../assets/test/rgba.jp2"));
        assert_near(&image.samples, &[200, 50, 30], &[30, 60, 200]);
        let alpha = image.alpha.expect("should have opacity");
        assert_eq!((alpha.bytes()[0], alpha.bytes()[15]), (255, 51));
    }

    #[test]
    fn jpeg_2000_palettes_keep_their_numbers() {
        let doc = Document::from_bytes(pdf(&["<< /Type /Catalog >>"])).expect("should open");
        let codec = ImageCodec {
            format: ImageFormat::Jpeg2000,
            parms: Dictionary::new(),
        };
        let data = include_bytes!("../../assets/test/numbers.jp2");
        let numbers = decode(&doc, &codec, data, (16, 16), true, LIMIT).expect("should decode");
        assert_eq!(numbers.samples.bits, 4);
        assert_eq!(ends(&numbers.samples), (vec![3], vec![12]));
        // As colors, they take the whole range.
        let grays = decode(&doc, &codec, data, (16, 16), false, LIMIT).expect("should decode");
        assert_eq!(ends(&grays.samples), (vec![51], vec![204]));
    }

    #[test]
    fn one_bit_images_have_0_for_black() {
        let fax = include_bytes!("../../assets/test/halves.fax");
        let parms = "<< /K -1 /Columns 16 >>";
        let image = run(ImageFormat::Fax, parms, fax, LIMIT).expect("should decode");
        assert_eq!(ends(&image.samples), (vec![0], vec![1]));
        assert_eq!(image.samples.bits, 1);
        let parms = "<< /K -1 /Columns 16 /BlackIs1 true >>";
        let image = run(ImageFormat::Fax, parms, fax, LIMIT).expect("should decode");
        assert_eq!(ends(&image.samples), (vec![1], vec![0]));
        let jbig2 = include_bytes!("../../assets/test/halves.jb2");
        let image = run(ImageFormat::Jbig2, "<< >>", jbig2, LIMIT).expect("should decode");
        assert_eq!(ends(&image.samples), (vec![0], vec![1]));
    }

    #[test]
    fn a_fax_cut_short_ends_in_white() {
        let fax = include_bytes!("../../assets/test/halves.fax");
        let parms = "<< /K -1 /Columns 16 >>";
        let image = run(ImageFormat::Fax, parms, &fax[..4], LIMIT).expect("should decode");
        assert_eq!(image.samples.values.len(), 256);
        assert_eq!(image.samples.values[..16], [[0; 8], [1; 8]].concat());
        assert_eq!(image.samples.values[240..], [1; 16]);
    }

    #[test]
    fn broken_or_too_large_images_give_nothing() {
        let files: [(ImageFormat, &[u8]); 4] = [
            (
                ImageFormat::Jpeg,
                include_bytes!("../../assets/test/gray.jpg"),
            ),
            (
                ImageFormat::Jpeg2000,
                include_bytes!("../../assets/test/rgb.jp2"),
            ),
            (
                ImageFormat::Jbig2,
                include_bytes!("../../assets/test/halves.jb2"),
            ),
            (
                ImageFormat::Fax,
                include_bytes!("../../assets/test/halves.fax"),
            ),
        ];
        for (format, data) in files {
            let parms = "<< /K -1 /Columns 16 >>";
            assert!(run(format, parms, data, LIMIT).is_some(), "{format:?}");
            assert!(run(format, parms, data, 255).is_none(), "{format:?}");
            assert!(run(format, parms, b"", LIMIT).is_none(), "{format:?}");
        }
        assert!(run(ImageFormat::Fax, "<< /Columns -5 >>", b"abc", LIMIT).is_none());
    }
}
