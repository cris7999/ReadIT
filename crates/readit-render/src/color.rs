//! Color spaces (ISO 32000-2 §8.6), reduced to what can be shown today.

use std::sync::Arc;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use crate::cmyk;
use crate::dict::{entry, number, number_array};
use crate::display_list::Color;
use crate::function::Function;

/// How the numbers of a color become a color.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    Lab(Lab),
    Indexed(Arc<Palette>),
    Inks(Arc<Inks>),
    /// Any other space, shown as black.
    Unknown,
    Pattern,
}

/// Red, green and blue, from 0 to 1.
type Rgb = [f32; 3];

/// Colors by number.
#[derive(Debug, PartialEq)]
pub(crate) struct Palette {
    /// Never empty.
    colors: Vec<Rgb>,
    is_approximate: bool,
}

/// Separation and DeviceN: amounts of inks that may be of any kind.
#[derive(Debug, PartialEq)]
pub(crate) struct Inks {
    count: usize,
    /// If it is not known, they are shown as gray.
    look: Option<Look>,
}

/// How inks look: the function gives their color in the space.
#[derive(Debug, PartialEq)]
struct Look {
    space: ColorSpace,
    function: Function,
}

/// CIE L*a*b*: lightness, from 0 to 100, and two axes of color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lab {
    /// The least and most of `a` and `b`.
    ranges: [(f32, f32); 2],
}

impl ColorSpace {
    /// The space `object` describes: a name or an array such as
    /// `[/ICCBased 5 0 R]`.
    pub(crate) fn read(doc: &Document, object: &Object) -> Self {
        match doc.resolve(object) {
            Ok(object) if is_family(&object, &[b"Indexed", b"I"]) => Palette::read(doc, &object)
                .map_or(ColorSpace::Unknown, |palette| {
                    ColorSpace::Indexed(Arc::new(palette))
                }),
            Ok(object) => Self::direct(doc, &object),
            Err(_) => ColorSpace::Unknown,
        }
    }

    /// A space that is not a palette of another one.
    fn direct(doc: &Document, object: &Object) -> Self {
        match object {
            Object::Name(name) => Self::named(name.as_bytes()),
            Object::Array(items) => Self::family(doc, items),
            _ => ColorSpace::Unknown,
        }
    }

    /// A space that is only a name, such as `/DeviceRGB`.
    pub(crate) fn named(name: &[u8]) -> Self {
        match name {
            b"DeviceGray" | b"CalGray" | b"G" => ColorSpace::Gray,
            b"DeviceRGB" | b"CalRGB" | b"RGB" => ColorSpace::Rgb,
            b"DeviceCMYK" | b"CMYK" => ColorSpace::Cmyk,
            b"Pattern" => ColorSpace::Pattern,
            _ => ColorSpace::Unknown,
        }
    }

    fn family(doc: &Document, items: &[Object]) -> Self {
        let [Object::Name(name), rest @ ..] = items else {
            return ColorSpace::Unknown;
        };
        match (name.as_bytes(), rest) {
            (b"ICCBased", [profile, ..]) => Self::icc_based(doc, profile),
            (b"Lab", [parameters, ..]) => match doc.resolve(parameters) {
                Ok(Object::Dictionary(parameters)) => ColorSpace::Lab(Lab::read(doc, &parameters)),
                _ => ColorSpace::Unknown,
            },
            (b"Separation", [_, look @ ..]) => Self::inks(doc, 1, look),
            (b"DeviceN", [inks, look @ ..]) => match doc.resolve(inks) {
                Ok(Object::Array(inks)) if !inks.is_empty() => Self::inks(doc, inks.len(), look),
                _ => ColorSpace::Unknown,
            },
            (name, _) => Self::named(name),
        }
    }

    fn inks(doc: &Document, count: usize, look: &[Object]) -> Self {
        let look = match look {
            [space, function, ..] => Look::read(doc, count, space, function),
            _ => None,
        };
        ColorSpace::Inks(Arc::new(Inks { count, look }))
    }

    /// The device space with as many components as the profile: near enough
    /// for the profiles in common use, which are variants of sRGB.
    fn icc_based(doc: &Document, profile: &Object) -> Self {
        let components = match doc.stream(profile) {
            Ok(Some(stream)) => entry(doc, &stream.dict, "N"),
            _ => Object::Null,
        };
        match components {
            Object::Integer(components) => usize::try_from(components)
                .ok()
                .and_then(Self::device)
                .unwrap_or(ColorSpace::Unknown),
            _ => ColorSpace::Unknown,
        }
    }

    /// The device space with so many components.
    pub(crate) fn device(components: usize) -> Option<Self> {
        match components {
            1 => Some(ColorSpace::Gray),
            3 => Some(ColorSpace::Rgb),
            4 => Some(ColorSpace::Cmyk),
            _ => None,
        }
    }

    /// Whether its colors are only an approximation.
    pub(crate) fn is_approximate(&self) -> bool {
        match self {
            ColorSpace::Unknown => true,
            ColorSpace::Inks(inks) => inks.look.is_none(),
            ColorSpace::Indexed(palette) => palette.is_approximate,
            _ => false,
        }
    }

    /// How many numbers a color has, if that is known.
    pub(crate) fn components(&self) -> Option<usize> {
        match self {
            ColorSpace::Gray | ColorSpace::Indexed(_) => Some(1),
            ColorSpace::Rgb | ColorSpace::Lab(_) => Some(3),
            ColorSpace::Cmyk => Some(4),
            ColorSpace::Inks(inks) => Some(inks.count),
            ColorSpace::Unknown | ColorSpace::Pattern => None,
        }
    }

    /// What the least and the most of each component of an image with
    /// samples of `bits` stand for, unless it says otherwise.
    pub(crate) fn ranges(&self, bits: u32) -> Vec<(f32, f32)> {
        match self {
            ColorSpace::Indexed(_) => vec![(0.0, 2_f32.powi(bits as i32) - 1.0)],
            ColorSpace::Lab(lab) => vec![(0.0, 100.0), lab.ranges[0], lab.ranges[1]],
            _ => vec![(0.0, 1.0); self.components().unwrap_or(0)],
        }
    }

    /// The opaque color with these `components`. `None` if there are not
    /// enough of them, or for a pattern.
    pub(crate) fn color(&self, components: &[f64]) -> Option<Color> {
        let parts: Vec<f32> = components.iter().map(|value| *value as f32).collect();
        let [red, green, blue] = self.rgb(&parts)?;
        Some(Color {
            red,
            green,
            blue,
            alpha: 1.0,
        })
    }

    /// Like [`ColorSpace::color`]. Components out of range take the nearest
    /// value.
    pub(crate) fn rgb(&self, components: &[f32]) -> Option<Rgb> {
        let unit = |value: &f32| value.clamp(0.0, 1.0);
        match (self, components) {
            (ColorSpace::Gray, [gray, ..]) => Some([unit(gray); 3]),
            (ColorSpace::Rgb, [red, green, blue, ..]) => Some([red, green, blue].map(unit)),
            (ColorSpace::Cmyk, [cyan, magenta, yellow, black, ..]) => {
                Some(cmyk::rgb([cyan, magenta, yellow, black].map(unit)))
            }
            (ColorSpace::Lab(lab), [lightness, a, b, ..]) => Some(lab.rgb(*lightness, *a, *b)),
            (ColorSpace::Indexed(palette), [number, ..]) => {
                // Negative numbers become 0.
                let last = palette.colors.len() - 1;
                Some(palette.colors[(*number as usize).min(last)])
            }
            (ColorSpace::Inks(inks), amounts) if amounts.len() >= inks.count => {
                let look = inks.look.as_ref().and_then(|look| look.rgb(amounts));
                look.or_else(|| Some([1.0 - amounts.iter().map(unit).fold(0.0, f32::max); 3]))
            }
            (ColorSpace::Unknown, _) => Some([0.0; 3]),
            _ => None,
        }
    }

    /// The color a space starts with; `None` for a pattern.
    pub(crate) fn initial_color(&self) -> Option<Color> {
        match self {
            ColorSpace::Pattern => None,
            ColorSpace::Indexed(_) => self.color(&[0.0]),
            ColorSpace::Cmyk => self.color(&[0.0, 0.0, 0.0, 1.0]),
            ColorSpace::Inks(inks) => self.color(&vec![1.0; inks.count]),
            _ => Some(BLACK),
        }
    }
}

const BLACK: Color = Color {
    red: 0.0,
    green: 0.0,
    blue: 0.0,
    alpha: 1.0,
};

/// Whether `space` is an array that starts with one of `names`.
fn is_family(space: &Object, names: &[&[u8]]) -> bool {
    match space {
        Object::Array(items) => {
            matches!(&items[..], [Object::Name(name), ..] if names.contains(&name.as_bytes()))
        }
        _ => false,
    }
}

impl Look {
    /// `None` if it does not work with all the ink.
    fn read(doc: &Document, inks: usize, space: &Object, function: &Object) -> Option<Self> {
        let space = doc.resolve(space).ok()?;
        // Inks that look like other inks could be endless.
        if is_family(&space, &[b"Separation", b"DeviceN"]) {
            return None;
        }
        let look = Self {
            space: ColorSpace::direct(doc, &space),
            function: Function::read(doc, function)?,
        };
        let is_known = look.space != ColorSpace::Unknown;
        (is_known && look.rgb(&vec![1.0; inks]).is_some()).then_some(look)
    }

    fn rgb(&self, inks: &[f32]) -> Option<Rgb> {
        self.space.rgb(&self.function.call(inks)?)
    }
}

impl Palette {
    /// `[/Indexed base last colors]`.
    fn read(doc: &Document, space: &Object) -> Option<Self> {
        let Object::Array(items) = space else {
            return None;
        };
        let [_, base, last, colors, ..] = &items[..] else {
            return None;
        };
        let base = ColorSpace::direct(doc, &doc.resolve(base).ok()?);
        let last = number(&doc.resolve(last).ok()?)?.clamp(0.0, 255.0) as usize;
        let mut bytes = string_or_stream(doc, colors)?;
        let components = base.components()?;
        bytes.resize((last + 1) * components, 0);
        let ranges = base.ranges(8);
        let color = |color: &[u8]| {
            let parts = color.iter().zip(&ranges);
            let parts =
                parts.map(|(byte, (from, to))| from + f32::from(*byte) / 255.0 * (to - from));
            base.rgb(&parts.collect::<Vec<_>>())
        };
        Some(Self {
            colors: bytes.chunks(components).map(color).collect::<Option<_>>()?,
            is_approximate: base.is_approximate(),
        })
    }
}

fn string_or_stream(doc: &Document, object: &Object) -> Option<Vec<u8>> {
    if let Ok(Some(stream)) = doc.stream(object) {
        return doc.decode_stream(&stream).ok();
    }
    match doc.resolve(object) {
        Ok(Object::String(string)) => Some(string.as_bytes().to_vec()),
        _ => None,
    }
}

impl Lab {
    fn read(doc: &Document, parameters: &Dictionary) -> Self {
        let range = number_array(doc, &entry(doc, parameters, "Range"));
        let ranges = match range.as_deref() {
            Some([a0, a1, b0, b1]) => [(*a0 as f32, *a1 as f32), (*b0 as f32, *b1 as f32)],
            _ => [(-100.0, 100.0); 2],
        };
        Self { ranges }
    }

    /// The color in sRGB (ISO 32000-2 §8.6.5.4), taking the white point of
    /// print, D50, which is the one files use.
    fn rgb(&self, lightness: f32, a: f32, b: f32) -> Rgb {
        let middle = (lightness.clamp(0.0, 100.0) + 16.0) / 116.0;
        let [a, b] = [(a, self.ranges[0]), (b, self.ranges[1])]
            .map(|(value, (from, to))| value.max(from).min(to));
        let part = |value: f32| {
            if value >= 6.0 / 29.0 {
                value.powi(3)
            } else {
                108.0 / 841.0 * (value - 4.0 / 29.0)
            }
        };
        let [x, y, z] = [
            0.9642 * part(middle + a / 500.0),
            part(middle),
            0.8249 * part(middle - b / 200.0),
        ];
        [
            3.1339 * x - 1.6169 * y - 0.4906 * z,
            -0.9788 * x + 1.9161 * y + 0.0335 * z,
            0.0719 * x - 0.229 * y + 1.4052 * z,
        ]
        .map(|light| {
            let part = if light <= 0.003_130_8 {
                12.92 * light
            } else {
                1.055 * light.powf(1.0 / 2.4) - 0.055
            };
            part.clamp(0.0, 1.0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use readit_core::parser::parse_object;
    use readit_core::test_pdf::pdf;

    fn read(space: &str) -> ColorSpace {
        let icc = |n: &str| format!("<< /N {n} /Length 0 >>\nstream\n\nendstream");
        let doc = Document::from_bytes(pdf(&[
            "<< /Type /Catalog >>",
            &icc("1"),
            &icc("3"),
            &icc("4"),
            &icc("7"),
            "/DeviceRGB",
            "[/Indexed 7 0 R 1 <00>]",
            "<< /Length 3 >>\nstream\n\x01\x02\x03\nendstream",
            "<< /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0.5 0] /N 1 >>",
            "[/Separation /Endless 10 0 R 9 0 R]",
            "<< /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length 11 >>\n\
             stream\n{ 1 index }\nendstream",
        ]))
        .expect("should open");
        ColorSpace::read(&doc, &parse_object(space.as_bytes()).expect("valid space"))
    }

    #[test]
    fn spaces_are_read_from_names_and_arrays() {
        let cases = [
            ("/DeviceGray", ColorSpace::Gray),
            ("/DeviceCMYK", ColorSpace::Cmyk),
            ("6 0 R", ColorSpace::Rgb),
            ("[/DeviceRGB]", ColorSpace::Rgb),
            ("[/CalGray << >>]", ColorSpace::Gray),
            ("[/CalRGB << >>]", ColorSpace::Rgb),
            ("[/ICCBased 2 0 R]", ColorSpace::Gray),
            ("[/ICCBased 3 0 R]", ColorSpace::Rgb),
            ("[/ICCBased 4 0 R]", ColorSpace::Cmyk),
            ("[/ICCBased 5 0 R]", ColorSpace::Unknown),
            ("[/ICCBased 6 0 R]", ColorSpace::Unknown),
            ("[/DeviceN /A /DeviceCMYK 9 0 R]", ColorSpace::Unknown),
            ("[/Pattern /DeviceRGB]", ColorSpace::Pattern),
            // A palette of palettes, here endless, means nothing.
            ("7 0 R", ColorSpace::Unknown),
            ("[/Indexed /Pattern 1 <00>]", ColorSpace::Unknown),
            ("[]", ColorSpace::Unknown),
            ("7", ColorSpace::Unknown),
        ];
        for (space, expected) in cases {
            assert_eq!(read(space), expected, "{space}");
        }
    }

    #[test]
    fn components_become_rgb() {
        let rgb = |space: ColorSpace, components: &[f64]| {
            let color = space.color(components).expect("enough components");
            assert_eq!(color.alpha, 1.0);
            [color.red, color.green, color.blue]
        };
        assert_eq!(rgb(ColorSpace::Gray, &[0.25]), [0.25; 3]);
        assert_eq!(rgb(ColorSpace::Rgb, &[0.5, -3.0, 9.0]), [0.5, 0.0, 1.0]);
        assert_eq!(
            rgb(ColorSpace::Cmyk, &[1.0, 0.5, 0.0, 0.5]),
            cmyk::rgb([1.0, 0.5, 0.0, 0.5])
        );
        assert_eq!(rgb(ColorSpace::Unknown, &[1.0]), [0.0; 3]);
        assert_eq!(ColorSpace::Rgb.color(&[1.0, 1.0]), None);
        assert_eq!(ColorSpace::Cmyk.color(&[1.0; 3]), None);
    }

    fn bytes(space: &ColorSpace, components: &[f64]) -> [u8; 3] {
        let color = space.color(components).expect("enough components");
        [color.red, color.green, color.blue].map(|part| (part * 255.0).round() as u8)
    }

    #[test]
    fn palettes_give_the_color_with_that_number() {
        let palette = read("[/Indexed /DeviceRGB 1 <FF0000 0000FF>]");
        assert_eq!(bytes(&palette, &[0.0]), [255, 0, 0]);
        assert_eq!(bytes(&palette, &[1.0]), [0, 0, 255]);
        // Numbers out of the palette take the nearest color.
        assert_eq!(bytes(&palette, &[7.0]), [0, 0, 255]);
        assert_eq!(bytes(&palette, &[-7.0]), [255, 0, 0]);
        assert_eq!(palette.initial_color(), palette.color(&[0.0]));
        assert_eq!(palette.components(), Some(1));
        // In a stream, and cut short.
        let palette = read("[/I /G 7 8 0 R]");
        assert_eq!(bytes(&palette, &[2.0]), [3; 3]);
        assert_eq!(bytes(&palette, &[3.0]), [0; 3]);
        assert!(!palette.is_approximate());
        assert!(read("[/Indexed [/Separation /Gold /DeviceCMYK 9 0 R] 0 <00>]").is_approximate());
    }

    #[test]
    fn inks_look_as_their_function_says() {
        let gold = read("[/Separation /Gold /DeviceRGB 9 0 R]");
        assert_eq!(gold.components(), Some(1));
        assert_eq!(bytes(&gold, &[0.0]), [255; 3]);
        assert_eq!(bytes(&gold, &[1.0]), [255, 128, 0]);
        assert_eq!(gold.initial_color(), gold.color(&[1.0]), "all the ink");
        assert_eq!(gold.color(&[]), None);
        assert!(!gold.is_approximate());
        let two = read("[/DeviceN [/A /B] /DeviceRGB 11 0 R]");
        assert_eq!(two.components(), Some(2));
        assert_eq!(bytes(&two, &[1.0, 0.0]), [255, 0, 255]);
        let palette = read("[/Indexed [/Separation /Gold /DeviceRGB 9 0 R] 1 <00FF>]");
        assert_eq!(bytes(&palette, &[1.0]), [255, 128, 0]);
        assert!(!palette.is_approximate());
    }

    #[test]
    fn inks_that_cannot_be_known_are_gray() {
        for space in [
            "[/DeviceN [/A /B] /DeviceRGB 99 0 R]",
            "[/DeviceN [/A /B] /DeviceRGB]",
            // The function gives too few numbers, or the space has no light.
            "[/DeviceN [/A /B] /DeviceCMYK 11 0 R]",
            "[/DeviceN [/A /B] /Pattern 11 0 R]",
            "[/DeviceN [/A /B] 10 0 R 11 0 R]",
        ] {
            let inks = read(space);
            assert_eq!(inks.components(), Some(2), "{space}");
            assert_eq!(bytes(&inks, &[0.25, 0.75]), [64; 3], "{space}");
            assert!(inks.is_approximate(), "{space}");
        }
        assert_eq!(bytes(&read("10 0 R"), &[7.0]), [0; 3]);
        assert_eq!(read("[/DeviceN [] /DeviceRGB 11 0 R]"), ColorSpace::Unknown);
    }

    #[test]
    fn lab_colors_become_rgb() {
        let lab = read("[/Lab << /WhitePoint [0.9642 1 0.8249] /Range [-128 127 -128 127] >>]");
        assert_eq!(bytes(&lab, &[100.0, 0.0, 0.0]), [255; 3]);
        assert_eq!(bytes(&lab, &[0.0, 0.0, 0.0]), [0; 3]);
        let near = |found: [u8; 3], expected: [u8; 3]| {
            let far = found.iter().zip(&expected).any(|(a, b)| a.abs_diff(*b) > 2);
            assert!(!far, "{found:?} is not {expected:?}");
        };
        // The middle gray and the pure colors of sRGB, in Lab for D50.
        near(bytes(&lab, &[50.0, 0.0, 0.0]), [119, 119, 119]);
        near(bytes(&lab, &[54.29, 80.81, 69.89]), [255, 0, 0]);
        near(bytes(&lab, &[29.57, 68.3, -112.03]), [0, 0, 255]);
        assert_eq!(lab.components(), Some(3));
        assert_eq!(
            lab.ranges(8),
            [(0.0, 100.0), (-128.0, 127.0), (-128.0, 127.0)]
        );
        assert_eq!(read("[/Lab << >>]").ranges(8)[1], (-100.0, 100.0));
    }

    #[test]
    fn samples_cover_the_range_of_each_component() {
        assert_eq!(ColorSpace::Cmyk.ranges(8), [(0.0, 1.0); 4]);
        assert_eq!(read("[/Indexed /G 1 <00>]").ranges(4), [(0.0, 15.0)]);
        assert_eq!(ColorSpace::Unknown.components(), None);
        assert_eq!(ColorSpace::Pattern.components(), None);
        let inks = read("[/DeviceN [/A /B] /DeviceCMYK 11 0 R]");
        assert_eq!(inks.ranges(8), [(0.0, 1.0); 2]);
    }

    #[test]
    fn only_some_spaces_are_approximate() {
        assert!(ColorSpace::Unknown.is_approximate());
        assert!(!ColorSpace::Rgb.is_approximate());
    }
}
