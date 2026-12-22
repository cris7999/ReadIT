//! Splits PDF bytes into tokens (ISO 32000-2 §7.2).

use crate::error::{Error, ErrorKind, Result};
use crate::object::Name;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token<'a> {
    Integer(i64),
    Real(f64),
    /// A literal `( )` or hex `< >` string, already decoded.
    String(Vec<u8>),
    Name(Name),
    ArrayStart,
    ArrayEnd,
    DictStart,
    DictEnd,
    /// Any other run of regular characters: `true`, `obj`, `R`, `stream`...
    Keyword(&'a [u8]),
}

pub(crate) fn is_whitespace(b: u8) -> bool {
    matches!(b, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

pub(crate) fn is_regular(b: u8) -> bool {
    !is_whitespace(b) && !is_delimiter(b)
}

/// The byte `\n`, `\r`, `\t`, `\b` or `\f` stand for, from their letter.
fn named_escape(letter: u8) -> Option<u8> {
    match letter {
        b'n' => Some(b'\n'),
        b'r' => Some(b'\r'),
        b't' => Some(b'\t'),
        b'b' => Some(0x08),
        b'f' => Some(0x0C),
        _ => None,
    }
}

pub(crate) fn hex_value(b: u8) -> Option<u8> {
    char::from(b)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

/// A run of regular characters is a number if it only has digits, signs and a dot.
fn number<'a>(word: &[u8]) -> Option<Token<'a>> {
    let numeric = word
        .iter()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'));
    if !numeric {
        return None;
    }
    let text = std::str::from_utf8(word).ok()?;
    match text.parse::<i64>() {
        Ok(i) => Some(Token::Integer(i)),
        Err(_) => Some(Token::Real(
            text.parse().unwrap_or_else(|_| broken_number(text)),
        )),
    }
}

/// A number written wrong: as other readers do, only the first sign and what
/// follows up to another sign or dot count, and nothing is 0.
fn broken_number(text: &str) -> f64 {
    let digits = text.trim_start_matches(['+', '-']);
    let is_negative = text[..text.len() - digits.len()].contains('-');
    let whole = digits.split(['+', '-']).next().unwrap_or_default();
    let end = whole.match_indices('.').nth(1).map(|(second, _)| second);
    let value = whole[..end.unwrap_or(whole.len())].parse().unwrap_or(0.0);
    if is_negative && value != 0.0 {
        -value
    } else {
        value
    }
}

pub(crate) struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub(crate) fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn set_pos(&mut self, pos: usize) {
        self.pos = pos;
    }

    pub(crate) fn error(&self, kind: ErrorKind) -> Error {
        Error::new(self.pos, kind)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.pos + ahead).copied()
    }

    fn eat(&mut self, b: u8) -> bool {
        let found = self.peek() == Some(b);
        if found {
            self.pos += 1;
        }
        found
    }

    pub(crate) fn skip_whitespace_and_comments(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                self.skip_comment();
            } else if is_whitespace(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comment(&mut self) {
        while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
            self.pos += 1;
        }
    }

    /// Whether the next token is a number or a keyword, not a string, a name
    /// or a delimiter. Skips the white space before it.
    pub(crate) fn at_regular(&mut self) -> bool {
        self.skip_whitespace_and_comments();
        self.peek().is_some_and(is_regular)
    }

    /// The next token, or `None` at the end of the input.
    pub(crate) fn next_token(&mut self) -> Result<Option<Token<'a>>> {
        self.skip_whitespace_and_comments();
        match self.peek() {
            Some(b) => self.token_at(b).map(Some),
            None => Ok(None),
        }
    }

    /// The token that starts with `b`, the byte at the current position.
    fn token_at(&mut self, b: u8) -> Result<Token<'a>> {
        match (b, self.peek_at(1)) {
            (b'(', _) => self.literal_string().map(Token::String),
            (b'<', Some(b'<')) => Ok(self.punct(2, Token::DictStart)),
            (b'<', _) => self.hex_string().map(Token::String),
            (b'>', Some(b'>')) => Ok(self.punct(2, Token::DictEnd)),
            (b'[', _) => Ok(self.punct(1, Token::ArrayStart)),
            (b']', _) => Ok(self.punct(1, Token::ArrayEnd)),
            (b'/', _) => Ok(Token::Name(self.name())),
            _ => Ok(self.regular_token()),
        }
    }

    fn punct(&mut self, len: usize, token: Token<'a>) -> Token<'a> {
        self.pos += len;
        token
    }

    fn regular_token(&mut self) -> Token<'a> {
        let start = self.pos;
        while self.peek().is_some_and(is_regular) {
            self.pos += 1;
        }
        if self.pos == start {
            // A stray delimiter such as `)` or `{`: hand it to the parser to reject.
            self.pos += 1;
        }
        let word = &self.bytes[start..self.pos];
        number(word).unwrap_or(Token::Keyword(word))
    }

    fn literal_string(&mut self) -> Result<Vec<u8>> {
        let start = self.pos;
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1usize;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'\\' => {
                    self.escape(&mut out);
                    continue;
                }
                b'\r' => {
                    // An unescaped end of line is always read as `\n`.
                    self.eat(b'\n');
                    out.push(b'\n');
                    continue;
                }
                _ => {}
            }
            if depth == 0 {
                return Ok(out);
            }
            out.push(b);
        }
        Err(Error::new(start, ErrorKind::UnterminatedString))
    }

    fn escape(&mut self, out: &mut Vec<u8>) {
        let Some(b) = self.peek() else { return };
        self.pos += 1;
        match b {
            b'0'..=b'7' => out.push(self.octal(b)),
            b'\r' => {
                // Backslash + end of line continues the string on the next line.
                self.eat(b'\n');
            }
            b'\n' => {}
            other => out.push(named_escape(other).unwrap_or(other)),
        }
    }

    fn octal(&mut self, first: u8) -> u8 {
        let mut value = u32::from(first - b'0');
        for _ in 0..2 {
            match self.peek() {
                Some(d @ b'0'..=b'7') => {
                    value = value * 8 + u32::from(d - b'0');
                    self.pos += 1;
                }
                _ => break,
            }
        }
        // High-order overflow is ignored (ISO 32000-2 §7.3.4.2).
        value.to_le_bytes()[0]
    }

    fn hex_string(&mut self) -> Result<Vec<u8>> {
        let start = self.pos;
        self.pos += 1;
        let mut digits = Vec::new();
        loop {
            let Some(b) = self.peek() else {
                return Err(Error::new(start, ErrorKind::UnterminatedString));
            };
            if b == b'>' {
                self.pos += 1;
                break;
            }
            if !is_whitespace(b) {
                let digit = hex_value(b).ok_or_else(|| self.error(ErrorKind::InvalidHexString))?;
                digits.push(digit);
            }
            self.pos += 1;
        }
        if digits.len() % 2 == 1 {
            digits.push(0);
        }
        Ok(digits
            .chunks(2)
            .map(|pair| pair[0] * 16 + pair[1])
            .collect())
    }

    fn name(&mut self) -> Name {
        self.pos += 1;
        let mut out = Vec::new();
        while let Some(b) = self.peek().filter(|&b| is_regular(b)) {
            self.pos += 1;
            let decoded = if b == b'#' { self.hex_pair() } else { None };
            out.push(decoded.unwrap_or(b));
        }
        Name::new(out)
    }

    fn hex_pair(&mut self) -> Option<u8> {
        let hi = hex_value(self.peek()?)?;
        let lo = hex_value(self.peek_at(1)?)?;
        self.pos += 2;
        Some(hi * 16 + lo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first `limit` tokens of `input`; `limit` stops a lexer that
    /// never advances from looping forever.
    fn tokens(input: &[u8], limit: usize) -> Vec<Token<'_>> {
        let mut lexer = Lexer::new(input, 0);
        std::iter::from_fn(|| lexer.next_token().ok().flatten())
            .take(limit)
            .collect()
    }

    #[test]
    fn broken_numbers_are_read_up_to_where_they_break() {
        let cases = [
            ("-", 0.0),
            (".", 0.0),
            ("--5", -5.0),
            ("+-5.5", -5.5),
            ("12-34", 12.0),
            ("-1.5.7", -1.5),
        ];
        for (text, expected) in cases {
            let token = number(text.as_bytes());
            assert_eq!(token, Some(Token::Real(expected)), "{text}");
        }
        assert_eq!(number(b"5a"), None);
    }

    #[test]
    fn a_stray_delimiter_is_one_token_and_lexing_goes_on() {
        assert_eq!(
            tokens(b"1 ){ 2", 5),
            [
                Token::Integer(1),
                Token::Keyword(b")"),
                Token::Keyword(b"{"),
                Token::Integer(2),
            ]
        );
    }

    #[test]
    fn lexing_goes_on_after_a_hex_string() {
        assert_eq!(
            tokens(b"<41 4> 1", 3),
            [Token::String(b"A@".to_vec()), Token::Integer(1)]
        );
    }

    #[test]
    fn hex_digits_in_strings_and_names_make_one_byte_each_pair() {
        assert_eq!(tokens(b"<7fA5>", 2), [Token::String(vec![0x7F, 0xA5])]);
        assert_eq!(
            tokens(b"/A#7fB", 2),
            [Token::Name(Name::new(b"A\x7FB".to_vec()))]
        );
    }
}
