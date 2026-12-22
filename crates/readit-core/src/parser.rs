//! Low-level parsing: direct objects and indirect objects (ISO 32000-2 §7.3).

use crate::error::{Error, ErrorKind, Result};
use crate::lexer::{Lexer, Token, is_whitespace};
use crate::object::{Dictionary, IndirectValue, Object, ObjectId, PdfString, Stream};

/// Arrays and dictionaries nested deeper than this are rejected, so a
/// hostile file cannot overflow the stack.
const MAX_DEPTH: usize = 256;

/// Most white space between the data of a stream and `endstream`; one end of
/// line is what the format asks for. Without a limit, many streams could
/// each read the same long run of spaces.
const MAX_BLANK_BEFORE_ENDSTREAM: usize = 32;

/// Parses one direct object from the start of `input`.
pub fn parse_object(input: &[u8]) -> Result<Object> {
    Parser::new(input, 0).object()
}

/// Parses the indirect object `N G obj ... endobj` that starts at `offset`.
pub fn parse_indirect(bytes: &[u8], offset: usize) -> Result<(ObjectId, IndirectValue)> {
    parse_indirect_with(bytes, offset, &|_| None)
}

/// Finds the integer that a reference leads to, if it can.
pub(crate) type FindInteger<'a> = dyn Fn(ObjectId) -> Option<i64> + 'a;

/// Like [`parse_indirect`], for streams whose `/Length` is in another object.
pub(crate) fn parse_indirect_with(
    bytes: &[u8],
    offset: usize,
    find_length: &FindInteger,
) -> Result<(ObjectId, IndirectValue)> {
    let mut parser = Parser::new(bytes, offset);
    let id = parser.object_header()?;
    let value = parser.indirect_value_with(find_length)?;
    Ok((id, value))
}

/// What a content stream is made of.
pub(crate) enum Item<'a> {
    Object(Object),
    Keyword(&'a [u8]),
}

pub(crate) struct Parser<'a> {
    bytes: &'a [u8],
    lexer: Lexer<'a>,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self {
            bytes,
            lexer: Lexer::new(bytes, pos),
        }
    }

    pub(crate) fn pos(&self) -> usize {
        self.lexer.pos()
    }

    /// The `N G obj` that starts an indirect object.
    pub(crate) fn object_header(&mut self) -> Result<ObjectId> {
        let (start, number) = self.expect_integer()?;
        let (_, generation) = self.expect_integer()?;
        self.expect_keyword(b"obj")?;
        let number =
            u32::try_from(number).map_err(|_| Error::new(start, ErrorKind::UnexpectedToken))?;
        let generation =
            u16::try_from(generation).map_err(|_| Error::new(start, ErrorKind::UnexpectedToken))?;
        Ok(ObjectId::new(number, generation))
    }

    /// What follows `N G obj`: a stream or any other object.
    pub(crate) fn indirect_value(&mut self) -> Result<IndirectValue> {
        self.indirect_value_with(&|_| None)
    }

    fn indirect_value_with(&mut self, find_length: &FindInteger) -> Result<IndirectValue> {
        match self.object()? {
            Object::Dictionary(dict) if self.at_keyword(b"stream") => self
                .stream_body(dict, find_length)
                .map(IndirectValue::Stream),
            other => Ok(IndirectValue::Object(other)),
        }
    }

    fn expect_integer(&mut self) -> Result<(usize, i64)> {
        match self.expect_token()? {
            (start, Token::Integer(n)) => Ok((start, n)),
            (start, _) => Err(Error::new(start, ErrorKind::UnexpectedToken)),
        }
    }

    fn expect_keyword(&mut self, word: &[u8]) -> Result<()> {
        match self.expect_token()? {
            (_, Token::Keyword(w)) if w == word => Ok(()),
            (start, _) => Err(Error::new(start, ErrorKind::UnexpectedToken)),
        }
    }

    /// Consumes the keyword `word` if it comes next; otherwise consumes nothing.
    fn at_keyword(&mut self, word: &[u8]) -> bool {
        let saved = self.lexer.pos();
        // Only a word is read: a long string here would be read again later.
        let found = self.lexer.at_regular()
            && matches!(self.lexer.next_token(), Ok(Some(Token::Keyword(w))) if w == word);
        if !found {
            self.lexer.set_pos(saved);
        }
        found
    }

    fn stream_body(&mut self, dict: Dictionary, find_length: &FindInteger) -> Result<Stream> {
        let start = self.data_start();
        let length = match dict.get("Length") {
            Some(Object::Integer(length)) => Some(*length),
            Some(Object::Reference(id)) => find_length(*id),
            _ => None,
        };
        let end = length
            .and_then(|length| declared_end(self.bytes, length, start))
            .or_else(|| scanned_end(self.bytes, start))
            .ok_or_else(|| Error::new(start, ErrorKind::UnterminatedStream))?;
        let data = self.bytes[start..end].to_vec();
        self.lexer.set_pos(end);
        Ok(Stream { dict, data })
    }

    /// The data begins after the end of line that follows `stream`.
    fn data_start(&self) -> usize {
        let mut pos = self.lexer.pos();
        if self.bytes.get(pos) == Some(&b'\r') {
            pos += 1;
        }
        if self.bytes.get(pos) == Some(&b'\n') {
            pos += 1;
        }
        pos
    }

    pub(crate) fn set_pos(&mut self, pos: usize) {
        self.lexer.set_pos(pos);
    }

    /// The next object or keyword of a content stream, or `None` at the end.
    pub(crate) fn item(&mut self) -> Result<Option<Item<'a>>> {
        self.lexer.skip_whitespace_and_comments();
        let start = self.lexer.pos();
        Ok(match self.lexer.next_token()? {
            None => None,
            Some(Token::Keyword(word)) => {
                Some(keyword(start, word).map_or(Item::Keyword(word), Item::Object))
            }
            Some(token) => Some(Item::Object(self.object_from(start, token, MAX_DEPTH)?)),
        })
    }

    pub(crate) fn object(&mut self) -> Result<Object> {
        let (start, token) = self.expect_token()?;
        self.object_from(start, token, MAX_DEPTH)
    }

    /// The next token and the offset where it starts; end of input is an error.
    fn expect_token(&mut self) -> Result<(usize, Token<'a>)> {
        self.lexer.skip_whitespace_and_comments();
        let start = self.lexer.pos();
        match self.lexer.next_token()? {
            Some(token) => Ok((start, token)),
            None => Err(self.lexer.error(ErrorKind::UnexpectedEof)),
        }
    }

    /// The object `token` starts. `levels` is how many more arrays and
    /// dictionaries may open inside the ones already open.
    fn object_from(&mut self, start: usize, token: Token<'a>, levels: usize) -> Result<Object> {
        match token {
            Token::Integer(n) => Ok(self.integer_or_reference(n)),
            Token::Real(r) => Ok(Object::Real(r)),
            Token::String(s) => Ok(Object::String(PdfString::new(s))),
            Token::Name(n) => Ok(Object::Name(n)),
            Token::ArrayStart | Token::DictStart => self.container(start, token, levels),
            Token::Keyword(word) => keyword(start, word),
            Token::ArrayEnd | Token::DictEnd => Err(Error::new(start, ErrorKind::UnexpectedToken)),
        }
    }

    /// The array or dictionary `token` opens, which spends one of `levels`.
    fn container(&mut self, start: usize, token: Token<'a>, levels: usize) -> Result<Object> {
        let levels = levels
            .checked_sub(1)
            .ok_or_else(|| Error::new(start, ErrorKind::TooDeeplyNested))?;
        if token == Token::ArrayStart {
            self.array(levels)
        } else {
            self.dictionary(levels).map(Object::Dictionary)
        }
    }

    /// `12 0 R` is a reference; a lone `12` is an integer.
    fn integer_or_reference(&mut self, n: i64) -> Object {
        let saved = self.lexer.pos();
        self.try_reference(n).unwrap_or_else(|| {
            self.lexer.set_pos(saved);
            Object::Integer(n)
        })
    }

    fn try_reference(&mut self, number: i64) -> Option<Object> {
        if !self.lexer.at_regular() {
            return None;
        }
        let Ok(Some(Token::Integer(generation))) = self.lexer.next_token() else {
            return None;
        };
        if !self.at_keyword(b"R") {
            return None;
        }
        let id = ObjectId::new(u32::try_from(number).ok()?, u16::try_from(generation).ok()?);
        Some(Object::Reference(id))
    }

    fn array(&mut self, levels: usize) -> Result<Object> {
        let mut items = Vec::new();
        loop {
            let (start, token) = self.expect_token()?;
            if token == Token::ArrayEnd {
                return Ok(Object::Array(items));
            }
            items.push(self.object_from(start, token, levels)?);
        }
    }

    fn dictionary(&mut self, levels: usize) -> Result<Dictionary> {
        let mut dict = Dictionary::new();
        loop {
            let (start, token) = self.expect_token()?;
            let key = match token {
                Token::DictEnd => return Ok(dict),
                Token::Name(key) => key,
                _ => return Err(Error::new(start, ErrorKind::DictionaryKeyNotName)),
            };
            let (start, token) = self.expect_token()?;
            dict.insert(key, self.object_from(start, token, levels)?);
        }
    }
}

/// Where the data ends according to its `/Length`, if that is trustworthy:
/// it must land inside the file and be followed by `endstream`.
fn declared_end(bytes: &[u8], length: i64, start: usize) -> Option<usize> {
    let end = start.checked_add(usize::try_from(length).ok()?)?;
    let rest = bytes.get(end..)?;
    let blank = rest
        .iter()
        .take(MAX_BLANK_BEFORE_ENDSTREAM)
        .take_while(|&&b| is_whitespace(b))
        .count();
    rest[blank..].starts_with(b"endstream").then_some(end)
}

/// Where the data ends when `/Length` is missing or wrong:
/// just before `endstream` and its preceding end of line.
fn scanned_end(bytes: &[u8], start: usize) -> Option<usize> {
    let keyword = b"endstream";
    let found = bytes[start..]
        .windows(keyword.len())
        .position(|window| window == keyword)?;
    let mut end = start + found;
    if end > start && bytes[end - 1] == b'\n' {
        end -= 1;
    }
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    Some(end)
}

fn keyword(start: usize, word: &[u8]) -> Result<Object> {
    match word {
        b"null" => Ok(Object::Null),
        b"true" => Ok(Object::Boolean(true)),
        b"false" => Ok(Object::Boolean(false)),
        _ => Err(Error::new(start, ErrorKind::UnexpectedToken)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::object::{Dictionary, Name, ObjectId, PdfString};

    fn ok(input: &[u8]) -> Object {
        parse_object(input).expect("should parse")
    }

    fn err(input: &[u8]) -> ErrorKind {
        parse_object(input).expect_err("should fail").kind
    }

    fn string(bytes: &[u8]) -> Object {
        Object::String(PdfString::new(bytes))
    }

    fn name(s: &str) -> Object {
        Object::Name(Name::from(s))
    }

    #[test]
    fn keywords() {
        assert_eq!(ok(b"null"), Object::Null);
        assert_eq!(ok(b"true"), Object::Boolean(true));
        assert_eq!(ok(b"false"), Object::Boolean(false));
    }

    #[test]
    fn integers() {
        assert_eq!(ok(b"42"), Object::Integer(42));
        assert_eq!(ok(b"-17"), Object::Integer(-17));
        assert_eq!(ok(b"+5"), Object::Integer(5));
    }

    #[test]
    fn reals() {
        assert_eq!(ok(b"3.25"), Object::Real(3.25));
        assert_eq!(ok(b"-.5"), Object::Real(-0.5));
        assert_eq!(ok(b"4."), Object::Real(4.0));
    }

    #[test]
    fn literal_strings() {
        assert_eq!(ok(b"(abc)"), string(b"abc"));
        assert_eq!(ok(b"(a(b)c)"), string(b"a(b)c"));
        assert_eq!(ok(br"(\n\(\)\\)"), string(b"\n()\\"));
        assert_eq!(ok(br"(\053\0)"), string(b"+\0"));
        assert_eq!(ok(b"(ab\\\ncd)"), string(b"abcd"));
        assert_eq!(ok(b"(a\r\nb)"), string(b"a\nb"));
        assert_eq!(ok(br"(\r\t\b\f\q)"), string(b"\r\t\x08\x0Cq"));
        assert_eq!(ok(b"(ab\\\r\ncd)"), string(b"abcd"));
        assert_eq!(ok(b"(ab\\\rcd)"), string(b"abcd"));
    }

    #[test]
    fn hex_strings() {
        assert_eq!(ok(b"<48656C6c6F>"), string(b"Hello"));
        assert_eq!(ok(b"<90 1F A>"), string(&[0x90, 0x1F, 0xA0]));
        assert_eq!(ok(b"<>"), string(b""));
    }

    #[test]
    fn names() {
        assert_eq!(ok(b"/Type"), name("Type"));
        assert_eq!(ok(b"/A#20B"), name("A B"));
        assert_eq!(ok(b"/"), name(""));
    }

    #[test]
    fn arrays_and_references() {
        assert_eq!(
            ok(b"[1 0 R 2 (x) /N [true]]"),
            Object::Array(vec![
                Object::Reference(ObjectId::new(1, 0)),
                Object::Integer(2),
                string(b"x"),
                name("N"),
                Object::Array(vec![Object::Boolean(true)]),
            ])
        );
        assert_eq!(
            ok(b"[1 2]"),
            Object::Array(vec![Object::Integer(1), Object::Integer(2)])
        );
    }

    #[test]
    fn dictionaries() {
        let mut expected = Dictionary::new();
        expected.insert(Name::from("Type"), name("Page"));
        expected.insert(Name::from("Count"), Object::Integer(3));
        expected.insert(Name::from("Parent"), Object::Reference(ObjectId::new(4, 0)));
        assert_eq!(
            ok(b"<</Type/Page /Count 3 /Parent 4 0 R>>"),
            Object::Dictionary(expected)
        );
    }

    #[test]
    fn comments_and_whitespace_are_skipped() {
        assert_eq!(ok(b"% a comment\r\n \t 5"), Object::Integer(5));
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert_eq!(err(b""), ErrorKind::UnexpectedEof);
        assert_eq!(err(b"]"), ErrorKind::UnexpectedToken);
        assert_eq!(err(b"(abc"), ErrorKind::UnterminatedString);
        assert_eq!(err(b"<4G>"), ErrorKind::InvalidHexString);
        assert_eq!(err(b"<< 1 2 >>"), ErrorKind::DictionaryKeyNotName);
        assert_eq!(err(b"[1 2"), ErrorKind::UnexpectedEof);
    }

    fn indirect(input: &[u8], offset: usize) -> (ObjectId, IndirectValue) {
        parse_indirect(input, offset).expect("should parse")
    }

    fn stream_data(input: &[u8]) -> Vec<u8> {
        match indirect(input, 0).1 {
            IndirectValue::Stream(s) => s.data,
            other => panic!("expected a stream, got {other:?}"),
        }
    }

    #[test]
    fn indirect_object_at_offset() {
        let input = b"junk 12 0 obj (hi) endobj";
        assert_eq!(
            indirect(input, 5),
            (ObjectId::new(12, 0), IndirectValue::Object(string(b"hi")))
        );
    }

    #[test]
    fn stream_uses_its_direct_length() {
        let input = b"3 1 obj << /Length 5 >> stream\nhello\nendstream endobj";
        let (id, value) = indirect(input, 0);
        assert_eq!(id, ObjectId::new(3, 1));
        let IndirectValue::Stream(stream) = value else {
            panic!("expected a stream");
        };
        assert_eq!(stream.data, b"hello");
        assert_eq!(stream.dict.get("Length"), Some(&Object::Integer(5)));
    }

    #[test]
    fn stream_keyword_may_be_followed_by_crlf() {
        assert_eq!(
            stream_data(b"1 0 obj<</Length 2>>stream\r\nab\r\nendstream"),
            b"ab"
        );
    }

    #[test]
    fn a_trustworthy_length_wins_over_endstream_inside_the_data() {
        assert_eq!(
            stream_data(b"1 0 obj <</Length 12>> stream\nendstreamXYZ\nendstream"),
            b"endstreamXYZ"
        );
    }

    #[test]
    fn empty_data_without_length_stays_empty() {
        assert_eq!(stream_data(b"1 0 obj <<>> stream\nendstream"), b"");
        assert_eq!(stream_data(b"1 0 obj <<>> stream\rendstream"), b"");
        assert_eq!(stream_data(b"1 0 obj <<>> stream\r\n\nendstream"), b"");
    }

    #[test]
    fn stream_without_usable_length_is_delimited_by_endstream() {
        assert_eq!(
            stream_data(b"1 0 obj <</Length 8 0 R>> stream\nabc\nendstream endobj"),
            b"abc"
        );
        assert_eq!(
            stream_data(b"1 0 obj <</Length 999>> stream\r\nabc\r\nendstream"),
            b"abc"
        );
    }

    #[test]
    fn malformed_indirect_objects_are_rejected() {
        let kind = |input: &[u8]| parse_indirect(input, 0).expect_err("should fail").kind;
        assert_eq!(kind(b"12 0 (x)"), ErrorKind::UnexpectedToken);
        assert_eq!(kind(b"obj"), ErrorKind::UnexpectedToken);
        assert_eq!(kind(b"1 0 xyz 5 endobj"), ErrorKind::UnexpectedToken);
        assert_eq!(
            kind(b"1 0 obj <</Length 3>> stream\nabc"),
            ErrorKind::UnterminatedStream
        );
    }

    #[test]
    fn containers_nest_up_to_max_depth() {
        let nested = |open: &[u8], close: &[u8], levels: usize| {
            let mut input = open.repeat(levels);
            input.extend_from_slice(b"null");
            input.extend(close.repeat(levels));
            parse_object(&input).map_err(|error| error.kind)
        };
        for (open, close) in [(&b"["[..], &b"]"[..]), (b"<</A ", b">>")] {
            assert!(nested(open, close, MAX_DEPTH).is_ok());
            assert_eq!(
                nested(open, close, MAX_DEPTH + 1),
                Err(ErrorKind::TooDeeplyNested)
            );
        }
    }

    #[test]
    fn deep_nesting_is_rejected_instead_of_overflowing_the_stack() {
        let mut input = vec![b'['; 100_000];
        input.extend(vec![b']'; 100_000]);
        assert_eq!(err(&input), ErrorKind::TooDeeplyNested);
    }
}
