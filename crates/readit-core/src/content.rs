//! Content streams: the operators that draw a page (ISO 32000-2 §7.8.2).

use crate::lexer::is_whitespace;
use crate::object::Object;
use crate::parser::{Item, Parser};

/// Most operands kept for one operator; none takes more than 33. Extra ones
/// are dropped from the front, since operators use the last ones.
const MAX_OPERANDS: usize = 64;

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
    /// end. An inline image is one operator, `BI`, without operands.
    pub fn next_operator(&mut self, operands: &mut Vec<Object>) -> Option<&'a [u8]> {
        let operator = self.next_keyword(operands)?;
        if operator == b"BI" {
            self.skip_inline_image(operands);
            operands.clear();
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

    /// Moves past `/Key value ... ID data EI`, or to the end without an `EI`.
    fn skip_inline_image(&mut self, operands: &mut Vec<Object>) {
        while let Some(word) = self.next_keyword(operands) {
            if word == b"ID" {
                break;
            }
        }
        let start = self.parser.pos();
        let end = self.bytes[start..]
            .windows(3)
            .enumerate()
            .find(|(i, w)| {
                let ends = self
                    .bytes
                    .get(start + i + 3)
                    .is_none_or(|b| is_whitespace(*b));
                is_whitespace(w[0]) && &w[1..] == b"EI" && ends
            })
            .map_or(self.bytes.len(), |(i, _)| start + i + 3);
        self.parser.set_pos(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(read(image)[1].1, []);
        assert_eq!(names(b"BI ID EI Q"), ["BI", "Q"]);
        assert_eq!(names(b"BI /W 1 ID abc EI"), ["BI"]);
        assert_eq!(names(b"BI /W 1 ID abc Q"), ["BI"]);
        assert_eq!(names(b"BI /W 1"), ["BI"]);
    }
}
