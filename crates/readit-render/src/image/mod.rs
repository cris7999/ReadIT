//! Images (ISO 32000-2 §8.9): from what a file holds to what can be drawn.

mod ahead;
mod codec;
mod samples;

use std::sync::Arc;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object, Stream};

use crate::color::ColorSpace;
use crate::dict::{entry, number, number_array};
use crate::image::codec::{Decoded, decode};
use crate::image::samples::Samples;
use crate::kept::Weigh;
use crate::picture::{Colors, Picture, Raster};
use crate::resources::ColorSpaces;

pub(crate) use ahead::read_ahead;

/// An image ready to be drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Image {
    /// Where to put the current color.
    Stencil(Arc<Raster<1>>),
    Picture {
        picture: Arc<Picture>,
        /// Whether its colors are only an approximation.
        is_approximate: bool,
        /// Whether its colors, or those of its mask, have a name that each
        /// page explains.
        has_page_colors: bool,
    },
}

impl Image {
    /// The image in `stream`, whose color space may be one of `spaces`.
    /// `None` if it is broken or has more than `limit` samples.
    pub(crate) fn read(
        doc: &Document,
        stream: &Stream,
        spaces: &ColorSpaces,
        limit: usize,
    ) -> Option<Self> {
        if is_stencil(doc, stream) {
            let stencil = read_stencil(doc, stream, limit)?;
            return Some(Image::Stencil(Arc::new(stencil)));
        }
        let source = Source::read(doc, stream, spaces, limit)?;
        let alpha = source.alpha(doc, &stream.dict, spaces, limit);
        let is_approximate = source.space.is_approximate();
        let picture = Picture {
            colors: source.into_colors()?,
            alpha,
        };
        Some(Image::Picture {
            picture: Arc::new(picture),
            is_approximate,
            has_page_colors: has_page_colors(doc, &stream.dict),
        })
    }

    /// Whether it looks the same in every page.
    pub(crate) fn is_same_everywhere(&self) -> bool {
        match self {
            Image::Stencil(_) => true,
            Image::Picture {
                has_page_colors, ..
            } => !has_page_colors,
        }
    }

    /// The bytes it takes in memory.
    pub(crate) fn len(&self) -> usize {
        match self {
            Image::Stencil(stencil) => stencil.bytes().len(),
            Image::Picture { picture, .. } => picture.len(),
        }
    }
}

impl Weigh for Image {
    fn weight(&self) -> usize {
        self.len()
    }
}

/// The numbers of an image and what they mean.
struct Source {
    decoded: Decoded,
    space: ColorSpace,
    decode: Vec<(f32, f32)>,
}

impl Source {
    fn read(doc: &Document, stream: &Stream, spaces: &ColorSpaces, limit: usize) -> Option<Self> {
        let space = match entry(doc, &stream.dict, "ColorSpace") {
            Object::Null => None,
            Object::Name(name) => Some(spaces.named(&name)),
            space => Some(ColorSpace::read(doc, &space)),
        };
        let mut decoded = read_samples(doc, stream, space.as_ref(), limit)?;
        let samples = &mut decoded.samples;
        // What the data says counts more than a space that does not fit.
        let space = space
            .filter(|space| space.components() == Some(samples.components))
            .or_else(|| ColorSpace::device(samples.components))?;
        let ranges = space.ranges(samples.bits);
        let decode = number_array(doc, &entry(doc, &stream.dict, "Decode"))
            .filter(|numbers| numbers.len() >= 2 * ranges.len())
            .map(|numbers| {
                let pairs = numbers.as_chunks::<2>().0.iter().take(ranges.len());
                pairs.map(|[from, to]| (*from as f32, *to as f32)).collect()
            });
        Some(Self {
            decode: decode.unwrap_or(ranges),
            decoded,
            space,
        })
    }

    /// The opacity, by the first way of saying it that `dict` has.
    fn alpha(
        &self,
        doc: &Document,
        dict: &Dictionary,
        spaces: &ColorSpaces,
        limit: usize,
    ) -> Option<Raster<1>> {
        let mask = |key| doc.stream(dict.get(key)?).ok()?;
        if let Some(mask) = mask("SMask") {
            return read_soft_mask(doc, &mask, spaces, limit);
        }
        if number(&entry(doc, dict, "SMaskInData")).is_some_and(|kind| kind > 0.0) {
            return self.decoded.alpha.clone();
        }
        if let Some(mask) = mask("Mask") {
            return if is_stencil(doc, &mask) {
                read_stencil(doc, &mask, limit)
            } else {
                read_soft_mask(doc, &mask, spaces, limit)
            };
        }
        let hidden = number_array(doc, &entry(doc, dict, "Mask"))?;
        self.color_key(&hidden)
    }

    /// Hides the pixels with all their samples in the ranges of `hidden`.
    fn color_key(&self, hidden: &[f64]) -> Option<Raster<1>> {
        let samples = &self.decoded.samples;
        let (ranges, _) = hidden.as_chunks::<2>();
        if ranges.len() < samples.components {
            return None;
        }
        samples.map(|pixel| {
            let is_hidden = pixel.iter().zip(ranges).all(|(sample, [least, most])| {
                let sample = f64::from(*sample);
                *least <= sample && sample <= *most
            });
            if is_hidden { 0 } else { 255 }
        })
    }

    fn into_colors(self) -> Option<Colors> {
        self.decoded.samples.into_colors(&self.space, &self.decode)
    }
}

/// An image in grays that says how opaque each part of another one is.
fn read_soft_mask(
    doc: &Document,
    mask: &Stream,
    spaces: &ColorSpaces,
    limit: usize,
) -> Option<Raster<1>> {
    match Source::read(doc, mask, spaces, limit)?.into_colors()? {
        Colors::Gray(alpha) => Some(alpha),
        Colors::Rgb(_) => None,
    }
}

fn has_page_colors(doc: &Document, image: &Dictionary) -> bool {
    let is_page_name = |dict: &Dictionary| match entry(doc, dict, "ColorSpace") {
        Object::Name(name) => !name.as_bytes().starts_with(b"Device"),
        _ => false,
    };
    let masks = ["SMask", "Mask"].into_iter();
    let mut masks = masks.filter_map(|key| doc.stream(image.get(key)?).ok()?);
    is_page_name(image) || masks.any(|mask| is_page_name(&mask.dict))
}

fn is_stencil(doc: &Document, image: &Stream) -> bool {
    entry(doc, &image.dict, "ImageMask") == Object::Boolean(true)
}

/// A mask of one bit: 255 where it lets paint through.
fn read_stencil(doc: &Document, stream: &Stream, limit: usize) -> Option<Raster<1>> {
    let samples = read_samples(doc, stream, Some(&ColorSpace::Gray), limit)?.samples;
    let decode = number_array(doc, &entry(doc, &stream.dict, "Decode"));
    let is_inverted = decode.is_some_and(|range| range.first() == Some(&1.0));
    let middle = (1_u16 << samples.bits) / 2;
    samples.map(|pixel| {
        let is_high = u16::from(pixel[0]) >= middle;
        if is_high == is_inverted { 255 } else { 0 }
    })
}

/// The samples of an image in `space`, which only the images coded in some
/// formats may lack.
fn read_samples(
    doc: &Document,
    stream: &Stream,
    space: Option<&ColorSpace>,
    limit: usize,
) -> Option<Decoded> {
    let integer = |key| {
        let value = number(&entry(doc, &stream.dict, key))?;
        Some(value as usize)
    };
    let size = (
        integer("Width").unwrap_or(0),
        integer("Height").unwrap_or(0),
    );
    let image = doc.decode_image(stream).ok()?;
    if let Some(codec) = &image.codec {
        let is_palette = matches!(space, Some(ColorSpace::Indexed(_)));
        return decode(doc, codec, &image.data, size, is_palette, limit);
    }
    let bits = if is_stencil(doc, stream) {
        1
    } else {
        integer("BitsPerComponent").unwrap_or(8) as u32
    };
    let components = space?.components()?;
    Samples::unpack(size, components, bits, &image.data, limit).map(Decoded::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::tests::stream;
    use readit_core::object::ObjectId;
    use readit_core::test_pdf::pdf;

    const LIMIT: usize = 1000;

    /// Reads object 1 of a file with these objects.
    fn read(objects: &[&str]) -> Option<Image> {
        let mut all = objects.to_vec();
        let catalog = "<< /Type /Catalog /Pages << >> >>";
        all.insert(0, catalog);
        let doc = Document::from_bytes(pdf(&all)).expect("should open");
        let spaces = ColorSpaces::default();
        let id = Object::Reference(ObjectId::new(2, 0));
        let stream = doc.stream(&id).expect("should be read").expect("a stream");
        Image::read(&doc, &stream, &spaces, LIMIT)
    }

    fn picture(objects: &[&str]) -> Picture {
        match read(objects) {
            Some(Image::Picture { picture, .. }) => Arc::unwrap_or_clone(picture),
            other => panic!("should be a picture: {other:?}"),
        }
    }

    fn image(entries: &str, data: &str) -> String {
        let entries = format!("/Subtype /Image /Filter /AHx {entries}");
        stream(&entries, data)
    }

    fn gray(width: usize, bytes: &[u8]) -> Raster<1> {
        Raster::new(width, bytes.len() / width, bytes.to_vec()).expect("whole rows")
    }

    const TWO_GRAYS: &str = "/Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray";

    #[test]
    fn colors_come_from_the_space_and_the_range() {
        let plain = picture(&[&image(TWO_GRAYS, "10 FF")]);
        assert_eq!(plain.colors, Colors::Gray(gray(2, &[16, 255])));
        assert_eq!(plain.alpha, None);
        let entries = format!("{TWO_GRAYS} /Decode [1 0]");
        let inverted = picture(&[&image(&entries, "10 FF")]);
        assert_eq!(inverted.colors, Colors::Gray(gray(2, &[239, 0])));
        let entries = "/Width 2 /Height 1 /BitsPerComponent 1 \
            /ColorSpace [/Indexed /DeviceRGB 1 <0102030A0B0C>]";
        let palette = picture(&[&image(entries, "40")]);
        let expected = Raster::new(2, 1, vec![1, 2, 3, 10, 11, 12]).expect("two pixels");
        assert_eq!(palette.colors, Colors::Rgb(expected));
    }

    #[test]
    fn a_stencil_paints_where_samples_are_0() {
        let entries = "/ImageMask true /Width 3 /Height 1";
        let stencil = |raster| Some(Image::Stencil(Arc::new(raster)));
        assert_eq!(
            read(&[&image(entries, "40")]),
            stencil(gray(3, &[255, 0, 255]))
        );
        let entries = format!("{entries} /Decode [1 0]");
        assert_eq!(
            read(&[&image(&entries, "40")]),
            stencil(gray(3, &[0, 255, 0]))
        );
    }

    #[test]
    fn opacity_may_come_in_three_ways() {
        let alpha = |entries: &str, mask: &str| {
            let entries = format!("{TWO_GRAYS} {entries}");
            picture(&[&image(&entries, "10 FF"), mask]).alpha
        };
        let soft = image(TWO_GRAYS, "80 FF");
        assert_eq!(alpha("/SMask 3 0 R", &soft), Some(gray(2, &[128, 255])));
        // The mask hides where its samples are 1.
        let hard = image("/ImageMask true /Width 1 /Height 2", "00 80");
        assert_eq!(alpha("/Mask 3 0 R", &hard), Some(gray(1, &[255, 0])));
        // Without saying that it is a stencil, 1 is opaque.
        let gray_mask = image(
            "/Width 1 /Height 2 /BitsPerComponent 1 /ColorSpace /G",
            "00 80",
        );
        assert_eq!(alpha("/Mask 3 0 R", &gray_mask), Some(gray(1, &[0, 255])));
        assert_eq!(alpha("/Mask [16 20]", ""), Some(gray(2, &[0, 255])));
        assert_eq!(alpha("/Mask [16]", ""), None);
        // The soft one goes first.
        assert_eq!(
            alpha("/SMask 3 0 R /Mask [16 20]", &soft),
            Some(gray(2, &[128, 255]))
        );
        assert_eq!(alpha("/SMask 9 0 R", ""), None);
    }

    #[test]
    fn coded_images_say_how_many_components_they_have() {
        let hex = |data: &[u8]| -> String { data.iter().map(|b| format!("{b:02x}")).collect() };
        let jpeg = hex(include_bytes!("../../assets/test/gray.jpg"));
        for space in ["", "/ColorSpace /DeviceGray", "/ColorSpace /DeviceRGB"] {
            let entries = format!("/Subtype /Image /Filter [/AHx /DCT] {space}");
            let picture = picture(&[&stream(&entries, &jpeg)]);
            assert_eq!(picture.size(), (16, 16));
            assert!(matches!(picture.colors, Colors::Gray(_)));
        }
    }

    #[test]
    fn images_without_what_they_need_are_not_drawn() {
        assert_eq!(read(&[&image("/Width 2 /Height 1", "10 FF")]), None);
        assert_eq!(
            read(&[&image("/ColorSpace /G /BitsPerComponent 8", "10")]),
            None
        );
        let entries = "/Width 1001 /Height 1 /BitsPerComponent 8 /ColorSpace /G";
        assert_eq!(read(&[&image(entries, "10")]), None);
        assert_eq!(read(&[&stream("/Filter /Nothing", "")]), None);
    }
}
