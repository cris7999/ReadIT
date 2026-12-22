//! Content streams: the operators that draw a page (ISO 32000-2 §7.8.2).

use std::collections::HashSet;

use crate::lexer::is_whitespace;
use crate::object::{Dictionary, Name, Object, PdfString};
use crate::parser::{Item, Parser};

/// Most operands kept for one operator; none takes more than 33. Extra ones
/// are dropped from the front, since operators use the last ones.
const MAX_OPERANDS: usize = 64;

/// The short names an inline image may use for its entries.
const SHORT_KEYS: [(&[u8], &str); 10] = [
    (b"BPC", "BitsPerComponent"),
    (b"CS", "ColorSpace"),
    (b"D", "Decode"),
    (b"DP", "DecodeParms"),
    (b"F", "Filter"),
    (b"H", "Height"),
    (b"I", "Interpolate"),
    (b"IM", "ImageMask"),
    (b"L", "Length"),
    (b"W", "Width"),
];
/// How much must look like text after the end of an inline image: its data
/// may have the same letters by chance.
const TEXT_AFTER_IMAGE: usize = 10;

/// Reads the operators of a content stream one by one. What cannot be read
/// is skipped, as other readers do: a page with one bad operator still shows.
pub struct Content<'a> {
    bytes: &'a [u8],
    parser: Parser<'a>,
}

impl<'a> Content<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            parser: Parser::new(bytes, 0),
        }
    }

    /// The next operator, leaving its operands in `operands`; `None` at the
    /// end. An inline image is one operator, `BI`, with two operands: its
    /// dictionary, with whole names, and a string with its data.
    pub fn next_operator(&mut self, operands: &mut Vec<Object>) -> Option<&'a [u8]> {
        let operator = self.next_keyword(operands)?;
        if operator == b"BI" {
            self.read_inline_image(operands);
        }
        Some(operator)
    }

    fn next_keyword(&mut self, operands: &mut Vec<Object>) -> Option<&'a [u8]> {
        operands.clear();
        loop {
            // A failed read always moves forward, at least past one token.
            match self.parser.item() {
                Ok(Some(Item::Keyword(word))) => return Some(word),
                Ok(Some(Item::Object(object))) => {
                    if operands.len() == MAX_OPERANDS {
                        operands.remove(0);
                    }
                    operands.push(object);
                }
                Ok(None) => return None,
                Err(_) => {}
            }
        }
    }

    /// Reads `/Key value ... ID data EI`, to the end without an `EI`.
    fn read_inline_image(&mut self, operands: &mut Vec<Object>) {
        let mut dict = Dictionary::new();
        let mut short = HashSet::new();
        while let Some(word) = self.next_keyword(operands) {
            let mut entries = operands.drain(..);
            while let (Some(key), Some(value)) = (entries.next(), entries.next()) {
                let Object::Name(key) = key else {
                    continue;
                };
                // If both names are there, the short one counts.
                if let Some(whole) = whole_name(&key) {
                    short.insert(whole);
                    dict.insert(whole.into(), value);
                } else if !short.iter().any(|whole| whole.as_bytes() == key.as_bytes()) {
                    dict.insert(key, value);
                }
            }
            if word == b"ID" {
                break;
            }
        }
        let rest = &self.bytes[self.parser.pos()..];
        // The space before the mark is not data.
        let (data_end, end) = image_end(rest, true)
            .map(|mark| (mark - 1, mark + 2))
            .or_else(|| image_end(rest, false).map(|mark| (mark, mark + 2)))
            .unwrap_or((rest.len(), rest.len()));
        // Neither is the one after `ID`.
        let data = rest.get(1..data_end).unwrap_or(&[]);
        self.parser.set_pos(self.parser.pos() + end);
        operands.clear();
        operands.push(Object::Dictionary(dict));
        operands.push(Object::String(PdfString::new(data)));
    }
}

/// The whole name of a short one.
fn whole_name(key: &Name) -> Option<&'static str> {
    let mut known = SHORT_KEYS.iter();
    let (_, whole) = known.find(|(short, _)| *short == key.as_bytes())?;
    Some(whole)
}

/// Where the `EI` that ends the data of an image is.
fn image_end(bytes: &[u8], needs_space: bool) -> Option<usize> {
    let is_end = |i: &usize| {
        let after = &bytes[i + 2..];
        let looks_like_text = |b: &u8| is_whitespace(*b) || (b' '..=b'~').contains(b);
        (!needs_space || i.checked_sub(1).is_some_and(|i| is_whitespace(bytes[i])))
            && after.first().is_none_or(|b| is_whitespace(*b))
            && after.iter().take(TEXT_AFTER_IMAGE).all(looks_like_text)
    };
    let mut places = bytes.windows(2).enumerate();
    std::iter::from_fn(|| places.find(|(_, word)| *word == b"EI").map(|(i, _)| i)).find(is_end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::PdfString;

    /// Every operator of `content` and its operands.
    fn read(content: &[u8]) -> Vec<(String, Vec<Object>)> {
        let mut reader = Content::new(content);
        let mut operands = Vec::new();
        std::iter::from_fn(|| {
            let operator = reader.next_operator(&mut operands)?;
            let name = String::from_utf8_lossy(operator).into_owned();
            Some((name, operands.clone()))
        })
        .collect()
    }

    fn names(content: &[u8]) -> Vec<String> {
        read(content).into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn operators_come_with_the_operands_before_them() {
        let operators = read(b"q 1 0 0 RG\n10 20.5 m [1 2] 0 d /F true null x* % end\nf*");
        let integers = |values: &[i64]| values.iter().map(|n| Object::Integer(*n)).collect();
        assert_eq!(operators[0], ("q".into(), vec![]));
        assert_eq!(operators[1], ("RG".into(), integers(&[1, 0, 0])));
        assert_eq!(
            operators[2],
            ("m".into(), vec![Object::Integer(10), Object::Real(20.5)])
        );
        assert_eq!(
            operators[3],
            (
                "d".into(),
                vec![Object::Array(integers(&[1, 2])), Object::Integer(0)]
            )
        );
        assert_eq!(operators[4].0, "x*");
        assert_eq!(operators[4].1.len(), 3);
        assert_eq!(operators[5], ("f*".into(), vec![]));
        assert_eq!(operators.len(), 6);
    }

    #[test]
    fn what_cannot_be_read_is_skipped() {
        assert_eq!(names(b"q ] >> ) <4G> Q"), ["q", ")", "G", ">", "Q"]);
        assert_eq!(names(b"q [1 2 m Q"), ["q", "Q"]);
        assert_eq!(names(b"q (never closed Q"), ["q"]);
        assert_eq!(names(b""), Vec::<String>::new());
    }

    #[test]
    fn only_the_last_operands_are_kept() {
        let operators = read(format!("{} m", "1 ".repeat(100) + "7").as_bytes());
        assert_eq!(operators[0].1.len(), MAX_OPERANDS);
        assert_eq!(operators[0].1.last(), Some(&Object::Integer(7)));
    }

    #[test]
    fn an_inline_image_is_one_operator() {
        let image = b"q BI /W 2 /H 2 /BPC 8 ID \x01EI(\x02 EIx \xFF\nEI Q";
        assert_eq!(names(image), ["q", "BI", "Q"]);
        let operands = &read(image)[1].1;
        assert_eq!(operands.len(), 2);
        assert_eq!(operands[1], string(b"\x01EI(\x02 EIx \xFF"));
        assert_eq!(names(b"BI ID EI Q"), ["BI", "Q"]);
        assert_eq!(names(b"BI /W 1 ID abc EI"), ["BI"]);
        assert_eq!(names(b"BI /W 1 ID abc Q"), ["BI"]);
        assert_eq!(names(b"BI /W 1"), ["BI"]);
    }

    fn string(data: &[u8]) -> Object {
        Object::String(PdfString::new(data))
    }

    #[test]
    fn an_inline_image_has_a_dictionary_with_whole_names_and_its_data() {
        let operands = &read(b"BI /W 2 /Height 3 /IM true /F [/Fl] ID ab\nEI")[0].1;
        let [Object::Dictionary(dict), data] = &operands[..] else {
            panic!("should be a dictionary and data: {operands:?}");
        };
        assert_eq!(dict.len(), 4);
        assert_eq!(dict.get("Width"), Some(&Object::Integer(2)));
        assert_eq!(dict.get("Height"), Some(&Object::Integer(3)));
        assert_eq!(dict.get("ImageMask"), Some(&Object::Boolean(true)));
        assert!(dict.get("Filter").is_some());
        // The short name counts if there are both.
        let operands = &read(b"BI /W 2 /Width 3 /Height 4 /H 5 ID EI")[0].1;
        let Object::Dictionary(dict) = &operands[0] else {
            panic!("should be a dictionary: {operands:?}");
        };
        assert_eq!(dict.get("Width"), Some(&Object::Integer(2)));
        assert_eq!(dict.get("Height"), Some(&Object::Integer(5)));
        assert_eq!(data, &string(b"ab"));
    }

    #[test]
    fn an_inline_image_ends_where_text_follows() {
        let data = |content: &[u8]| read(content)[0].1[1].clone();
        // The first mark is followed by more data.
        assert_eq!(
            data(b"BI ID a EI \x01\x02 b EI Q q"),
            string(b"a EI \x01\x02 b")
        );
        // Some writers leave no space before the mark.
        assert_eq!(data(b"BI ID abEI\nQ"), string(b"ab"));
        assert_eq!(data(b"BI ID EI"), string(b""));
        assert_eq!(data(b"BI ID abc"), string(b"abc"));
    }
}
