//! The fonts that a file may use without having them (ISO 32000-2 §9.6.2.2),
//! which also stand in for any other font that is missing.

use std::rc::Rc;
use std::sync::Arc;

use super::names::Base;
use super::program::{FontProgram, open};

macro_rules! font {
    ($name:literal) => {
        include_bytes!(concat!("../../assets/fonts/Foxit", $name, ".pfb"))
    };
}

/// Regular, bold, italic, and bold and italic.
type Family = [&'static [u8]; 4];

const SANS: Family = [
    font!("Sans"),
    font!("SansBold"),
    font!("SansItalic"),
    font!("SansBoldItalic"),
];
const SERIF: Family = [
    font!("Serif"),
    font!("SerifBold"),
    font!("SerifItalic"),
    font!("SerifBoldItalic"),
];
const FIXED: Family = [
    font!("Fixed"),
    font!("FixedBold"),
    font!("FixedItalic"),
    font!("FixedBoldItalic"),
];
const SYMBOL: Family = [font!("Symbol"); 4];
const DINGBATS: Family = [font!("Dingbats"); 4];

/// How the names of the standard fonts, and others of the same shape, start.
const NAMES: [(&str, Family); 7] = [
    ("Helvetica", SANS),
    ("Arial", SANS),
    ("Times", SERIF),
    ("CourierNew", FIXED),
    ("Courier", FIXED),
    ("Symbol", SYMBOL),
    ("ZapfDingbats", DINGBATS),
];
/// What may follow, apart from the style.
const ENDINGS: [&str; 9] = [
    "",
    "MT",
    "PS",
    "PSMT",
    "New",
    "NewRoman",
    "NewRomanPS",
    "NewRomanPSMT",
    "Roman",
];

// Bits of `/Flags` (ISO 32000-2, table 121).
const FIXED_PITCH: i64 = 1;
const HAS_SERIFS: i64 = 1 << 1;
const ITALIC: i64 = 1 << 6;
const FORCE_BOLD: i64 = 1 << 18;

/// A font that stands in for a missing one.
pub(crate) struct Substitute {
    pub(crate) program: Rc<dyn FontProgram>,
    /// The encoding, if it has letters of its own.
    pub(crate) symbols: Option<Base>,
    /// Whether it is the same in practice.
    pub(crate) is_exact: bool,
}

/// The font to use in place of the one called `name`.
pub(crate) fn substitute(name: &str, flags: i64) -> Option<Substitute> {
    // A subset has six letters and a plus sign before its name.
    let name = name.split_once('+').map_or(name, |(_, name)| name);
    let name: String = name.chars().filter(|c| *c != ' ').collect();
    let (family, is_exact) = family(&name, flags);
    let name = name.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| name.contains(word));
    let bold = flags & FORCE_BOLD != 0 || says(&["bold", "black", "heavy", "demi"]);
    let italic = flags & ITALIC != 0 || says(&["italic", "oblique"]);
    let symbols = match name.as_str() {
        name if name.starts_with("symbol") => Some(Base::Symbol),
        name if name.starts_with("zapfdingbats") => Some(Base::Dingbats),
        _ => None,
    };
    let data = family[usize::from(bold) + 2 * usize::from(italic)];
    Some(Substitute {
        program: open(Arc::new(data))?,
        symbols,
        is_exact,
    })
}

fn family(name: &str, flags: i64) -> (Family, bool) {
    let known = NAMES.iter().find_map(|(start, family)| {
        let rest = name.strip_prefix(start)?;
        Some((family, rest))
    });
    if let Some((family, rest)) = known {
        let ending = rest.split([',', '-']).next().unwrap_or_default();
        return (*family, ENDINGS.contains(&ending));
    }
    let family = if flags & FIXED_PITCH != 0 {
        FIXED
    } else if flags & HAS_SERIFS != 0 {
        SERIF
    } else {
        SANS
    };
    (family, false)
}
