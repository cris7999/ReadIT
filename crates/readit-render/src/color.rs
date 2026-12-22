//! Color spaces (ISO 32000-2 §8.6), reduced to what can be shown today.

use readit_core::document::Document;
use readit_core::object::Object;

use crate::dict::entry;
use crate::display_list::Color;

/// How the numbers of a color become a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorSpace {
    Gray,
    Rgb,
    Cmyk,
    /// Separation and DeviceN: amounts of ink. Shown as gray until their
    /// functions are read.
    Ink,
    /// Any other space, shown as black.
    Unknown,
    Pattern,
}

impl ColorSpace {
    /// The space `object` describes: a name or an array such as
    /// `[/ICCBased 5 0 R]`.
    pub(crate) fn read(doc: &Document, object: &Object) -> Self {
        match doc.resolve(object) {
            Ok(Object::Name(name)) => Self::named(name.as_bytes()),
            Ok(Object::Array(items)) => Self::family(doc, &items),
            _ => ColorSpace::Unknown,
        }
    }

    /// A space that is only a name, such as `/DeviceRGB`.
    pub(crate) fn named(name: &[u8]) -> Self {
        match name {
            b"DeviceGray" | b"CalGray" | b"G" => ColorSpace::Gray,
            b"DeviceRGB" | b"CalRGB" | b"RGB" => ColorSpace::Rgb,
            b"DeviceCMYK" | b"CMYK" => ColorSpace::Cmyk,
            b"Separation" | b"DeviceN" => ColorSpace::Ink,
            b"Pattern" => ColorSpace::Pattern,
            _ => ColorSpace::Unknown,
        }
    }

    fn family(doc: &Document, items: &[Object]) -> Self {
        match items {
            [Object::Name(name), profile, ..] if name.as_bytes() == b"ICCBased" => {
                Self::icc_based(doc, profile)
            }
            [Object::Name(name), ..] => Self::named(name.as_bytes()),
            _ => ColorSpace::Unknown,
        }
    }

    /// The device space with as many components as the profile: near enough
    /// for the profiles in common use, which are variants of sRGB.
    fn icc_based(doc: &Document, profile: &Object) -> Self {
        let components = match doc.stream(profile) {
            Ok(Some(stream)) => entry(doc, &stream.dict, "N"),
            _ => Object::Null,
        };
        match components {
            Object::Integer(1) => ColorSpace::Gray,
            Object::Integer(3) => ColorSpace::Rgb,
            Object::Integer(4) => ColorSpace::Cmyk,
            _ => ColorSpace::Unknown,
        }
    }

    /// Whether its colors are only an approximation.
    pub(crate) fn is_approximate(self) -> bool {
        matches!(self, ColorSpace::Ink | ColorSpace::Unknown)
    }

    /// The opaque color with these `components`, each from 0 to 1.
    /// `None` if there are not enough of them, or for a pattern.
    pub(crate) fn color(self, components: &[f64]) -> Option<Color> {
        let part = |i: usize| components.get(i).map(|value| value.clamp(0.0, 1.0) as f32);
        let rgb = |red, green, blue| Color {
            red,
            green,
            blue,
            alpha: 1.0,
        };
        Some(match self {
            ColorSpace::Gray => rgb(part(0)?, part(0)?, part(0)?),
            ColorSpace::Rgb => rgb(part(0)?, part(1)?, part(2)?),
            ColorSpace::Cmyk => {
                let light = 1.0 - part(3)?;
                let mix = |ink: f32| (1.0 - ink) * light;
                rgb(mix(part(0)?), mix(part(1)?), mix(part(2)?))
            }
            ColorSpace::Ink => {
                let most = components.iter().copied().fold(0.0, f64::max);
                let gray = 1.0 - most.min(1.0) as f32;
                rgb(gray, gray, gray)
            }
            ColorSpace::Unknown => BLACK,
            ColorSpace::Pattern => return None,
        })
    }

    /// The color a space starts with; `None` for a pattern.
    pub(crate) fn initial_color(self) -> Option<Color> {
        (self != ColorSpace::Pattern).then_some(BLACK)
    }
}

const BLACK: Color = Color {
    red: 0.0,
    green: 0.0,
    blue: 0.0,
    alpha: 1.0,
};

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
            ("[/Separation /Gold /DeviceCMYK 9 0 R]", ColorSpace::Ink),
            ("[/Pattern /DeviceRGB]", ColorSpace::Pattern),
            ("[/Lab << >>]", ColorSpace::Unknown),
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
            [0.0, 0.25, 0.5]
        );
        assert_eq!(rgb(ColorSpace::Ink, &[0.25, 0.75]), [0.25; 3]);
        assert_eq!(rgb(ColorSpace::Ink, &[7.0]), [0.0; 3]);
        assert_eq!(rgb(ColorSpace::Unknown, &[1.0]), [0.0; 3]);
        assert_eq!(ColorSpace::Rgb.color(&[1.0, 1.0]), None);
        assert_eq!(ColorSpace::Cmyk.color(&[1.0; 3]), None);
    }

    #[test]
    fn only_some_spaces_are_approximate() {
        assert!(ColorSpace::Ink.is_approximate());
        assert!(ColorSpace::Unknown.is_approximate());
        assert!(!ColorSpace::Rgb.is_approximate());
    }
}
