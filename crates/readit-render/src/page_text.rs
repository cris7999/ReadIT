//! The text of a page and where it is, to search in it.
//!
//! A page only has letters in places: words and lines are guessed from the
//! gaps. Text is kept folded, as it is compared: without case, accents nor
//! ligatures, and with one space between words.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::geometry::{Matrix, Point};

/// A space that is not in the file, but in a gap. It may be wrong, and so a
/// word is found also if it has one inside.
const GUESSED_SPACE: char = '\0';

/// A gap wider than this part of the size of the text is between words.
const WORD_GAP: f64 = 0.17;
/// A letter this far from the line, or back in it, in parts of the size, is
/// in another line.
const LINE_GAP: f64 = 0.6;
/// How far letters reach below and above their line.
const DESCENT: f64 = -0.22;
const ASCENT: f64 = 0.85;

/// A box on the page, in points from the left top corner of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Default)]
pub struct PageText {
    characters: Vec<char>,
    /// The number of the letter that each character comes from.
    letters: Vec<u32>,
    /// Of each letter.
    areas: Vec<Area>,
}

/// What to search for: some text, folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    text: Vec<char>,
    /// The same backwards, only for what is written from right to left: many
    /// files have those letters from left to right.
    reversed: Option<Vec<char>>,
}

impl Query {
    /// `None` if there is nothing to search for.
    pub fn new(text: &str) -> Option<Self> {
        let mut folded: Vec<char> = Vec::new();
        for character in text.trim().chars().flat_map(fold) {
            if character != ' ' || folded.last() != Some(&' ') {
                folded.push(character);
            }
        }
        let is_reversible = folded.iter().any(|character| is_right_to_left(*character));
        let reversed = is_reversible.then(|| folded.iter().rev().copied().collect());
        (!folded.is_empty()).then_some(Self {
            text: folded,
            reversed,
        })
    }

    /// How many characters at the start of `text` are what is searched.
    fn length_at(&self, text: &[char]) -> Option<usize> {
        let backwards = self.reversed.as_deref();
        starts_with(text, &self.text).or_else(|| starts_with(text, backwards?))
    }
}

/// How many characters of `text` are `words`, if it starts with them.
fn starts_with(text: &[char], words: &[char]) -> Option<usize> {
    let mut rest = text.iter();
    for (i, wanted) in words.iter().enumerate() {
        let mut next = *rest.next()?;
        if next == GUESSED_SPACE && *wanted == ' ' {
            next = ' ';
        } else if next == GUESSED_SPACE && i > 0 {
            next = *rest.next()?;
        }
        if next != *wanted {
            return None;
        }
    }
    Some(text.len() - rest.len())
}

/// Whether it is a Hebrew or Arabic letter, or of their neighbours.
fn is_right_to_left(character: char) -> bool {
    matches!(character, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

/// `character` as it is compared.
fn fold(character: char) -> impl Iterator<Item = char> {
    let simple = match character {
        '‘' | '’' | '´' => '\'',
        '“' | '”' | '«' | '»' => '"',
        '‐' | '‑' | '–' | '—' | '−' => '-',
        character if character.is_whitespace() || character.is_control() => ' ',
        character => character,
    };
    // Accents go after their letter.
    std::iter::once(simple)
        .nfkd()
        .filter(|part| !is_combining_mark(*part))
        .flat_map(char::to_lowercase)
}

impl PageText {
    pub fn is_empty(&self) -> bool {
        self.characters.is_empty()
    }

    /// How many letters it has.
    pub fn len(&self) -> usize {
        self.areas.len()
    }

    /// Where `query` is: for each time, a box in every line that it takes.
    pub fn find(&self, query: &Query) -> Vec<Vec<Area>> {
        let mut found = Vec::new();
        let mut start = 0;
        while start < self.characters.len() {
            match query.length_at(&self.characters[start..]) {
                Some(length) => {
                    found.push(self.boxes(start, start + length));
                    start += length;
                }
                None => start += 1,
            }
        }
        found
    }

    fn boxes(&self, start: usize, end: usize) -> Vec<Area> {
        let mut boxes: Vec<Area> = Vec::new();
        for letter in &self.letters[start..end] {
            let area = self.areas[*letter as usize];
            match boxes.last_mut() {
                Some(last) if last.is_beside(&area) => last.join(&area),
                _ => boxes.push(area),
            }
        }
        boxes
    }
}

impl Area {
    /// The box around these points.
    pub(crate) fn new(corners: [Point; 4]) -> Self {
        let xs = corners.map(|corner| corner.x as f32);
        let ys = corners.map(|corner| corner.y as f32);
        Self {
            left: xs.into_iter().fold(f32::INFINITY, f32::min),
            top: ys.into_iter().fold(f32::INFINITY, f32::min),
            right: xs.into_iter().fold(f32::NEG_INFINITY, f32::max),
            bottom: ys.into_iter().fold(f32::NEG_INFINITY, f32::max),
        }
    }

    /// Whether both are in the same line of text, horizontal or vertical.
    fn is_beside(&self, other: &Area) -> bool {
        let size = (self.right - self.left).min(self.bottom - self.top);
        let shares = |from: f32, to: f32| to - from > size * 0.5;
        let shares_row = shares(self.top.max(other.top), self.bottom.min(other.bottom));
        let shares_column = shares(self.left.max(other.left), self.right.min(other.right));
        let near = |gap: f32| gap < size * 2.0;
        (shares_row && near(other.left - self.right) && near(self.left - other.right))
            || (shares_column && near(other.top - self.bottom) && near(self.top - other.bottom))
    }

    fn join(&mut self, other: &Area) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }
}

/// Puts letters together, in the order that the page shows them.
#[derive(Default)]
pub(crate) struct TextReader {
    text: PageText,
    /// Where the last letter ends.
    end: Option<Point>,
    /// The last character, not folded.
    last: Option<char>,
}

/// What goes between two letters.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Gap {
    None,
    Word,
    Line,
}

impl TextReader {
    /// Adds a letter. `matrix` takes text of size 1 to the page; `advance` is
    /// the space it takes, downwards if it `is_vertical`.
    pub(crate) fn add(&mut self, text: &str, matrix: &Matrix, advance: f64, is_vertical: bool) {
        let at = |x: f64, y: f64| matrix.apply(Point::new(x, y));
        let (start, end, corners) = if is_vertical {
            let corners = [(-0.5, 0.0), (0.5, 0.0), (0.5, advance), (-0.5, advance)];
            (at(0.0, 0.0), at(0.0, advance), corners)
        } else {
            let corners = [
                (0.0, DESCENT),
                (advance, DESCENT),
                (advance, ASCENT),
                (0.0, ASCENT),
            ];
            (at(0.0, 0.0), at(advance, 0.0), corners)
        };
        let corners = corners.map(|(x, y)| at(x, y));
        let points = [start, end].into_iter().chain(corners);
        if points
            .into_iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite())
        {
            return;
        }
        let forward = if is_vertical {
            at(0.0, -1.0)
        } else {
            at(1.0, 0.0)
        };
        let up = at(0.0, 1.0);
        let gap = self.gap(start, forward, up);
        self.separate(gap, text);
        let Ok(letter) = u32::try_from(self.text.areas.len()) else {
            return;
        };
        self.text.areas.push(Area::new(corners));
        for character in text.chars() {
            self.last = Some(character);
            fold(character).for_each(|folded| self.push(folded, letter));
        }
        self.end = Some(end);
    }

    pub(crate) fn finish(self) -> PageText {
        self.text
    }

    fn push(&mut self, character: char, letter: u32) {
        let is_space = |character| matches!(character, ' ' | GUESSED_SPACE);
        let last = self.text.characters.last().copied();
        let is_repeated = is_space(character) && last.is_none_or(is_space);
        if !is_repeated {
            self.text.characters.push(character);
            self.text.letters.push(letter);
        }
    }

    /// `forward` and `up` are one size from `start` along and across the
    /// line.
    fn gap(&self, start: Point, forward: Point, up: Point) -> Gap {
        let Some(end) = self.end else {
            return Gap::None;
        };
        let size = (up.x - start.x).hypot(up.y - start.y);
        let (x, y) = (forward.x - start.x, forward.y - start.y);
        let length = x.hypot(y);
        if size <= 0.0 || length <= 0.0 {
            return Gap::None;
        }
        let (x, y) = (x / length, y / length);
        let (dx, dy) = (start.x - end.x, start.y - end.y);
        let along = (dx * x + dy * y) / size;
        let across = (dy * x - dx * y).abs() / size;
        if across > LINE_GAP || along < -LINE_GAP {
            Gap::Line
        } else if along > WORD_GAP {
            Gap::Word
        } else {
            Gap::None
        }
    }

    /// Writes `gap` before `next`, or puts together a word cut in two lines.
    fn separate(&mut self, gap: Gap, next: &str) {
        let Some(letter) = self.text.letters.last().copied() else {
            return;
        };
        if gap == Gap::Line && self.is_word_cut(next) {
            self.text.characters.pop();
            self.text.letters.pop();
        } else if gap != Gap::None {
            self.push(GUESSED_SPACE, letter);
        }
    }

    fn is_word_cut(&self, next: &str) -> bool {
        let is_hyphen = matches!(self.last, Some('-' | '\u{AD}' | '‐'));
        let before = self.text.characters.iter().rev().nth(1);
        is_hyphen
            && before.is_some_and(|before| before.is_alphabetic())
            && next.chars().next().is_some_and(char::is_lowercase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text of size 10 where each letter is half as wide, with lines that
    /// start at these points.
    fn read(lines: &[(f64, f64, &str)]) -> PageText {
        let mut reader = TextReader::default();
        for (x, y, text) in lines {
            for (i, letter) in text.chars().enumerate() {
                let x = x + i as f64 * 5.0;
                let matrix = Matrix([10.0, 0.0, 0.0, -10.0, x, *y]);
                reader.add(&letter.to_string(), &matrix, 0.5, false);
            }
        }
        reader.finish()
    }

    fn folded(text: &PageText) -> String {
        let characters: String = text.characters.iter().collect();
        characters.replace(GUESSED_SPACE, " ")
    }

    fn query(text: &str) -> Query {
        Query::new(text).expect("something to search")
    }

    #[test]
    fn words_and_lines_come_from_the_gaps() {
        let text = read(&[
            (0.0, 10.0, "Some"),
            (20.5, 10.0, "thing"),
            (48.0, 10.0, "to"),
            (0.0, 22.0, "read"),
            // Raised a little, as in 2nd.
            (20.0, 19.0, "x"),
        ]);
        assert_eq!(folded(&text), "something to readx");
        // Another column goes back up, and spaces are not repeated.
        let text = read(&[(0.0, 50.0, "a "), (100.0, 10.0, " b")]);
        assert_eq!(folded(&text), "a b");
        assert_eq!((text.len(), text.is_empty()), (4, false));
    }

    #[test]
    fn words_cut_at_the_end_of_a_line_are_put_together() {
        let cut = |first, second| folded(&read(&[(0.0, 10.0, first), (0.0, 22.0, second)]));
        assert_eq!(cut("infor-", "mation"), "information");
        assert_eq!(cut("Anglo-", "Saxon"), "anglo- saxon");
        assert_eq!(cut("10-", "x"), "10- x");
        assert_eq!(cut("-", "x"), "- x");
    }

    #[test]
    fn case_accents_and_ligatures_do_not_matter() {
        let text = read(&[(0.0, 10.0, "La ACCIÓN ﬁnal, «año» y ’x’")]);
        assert_eq!(folded(&text), "la accion final, \"ano\" y 'x'");
        for words in [
            "acción",
            "Accion",
            "FINAL",
            "ﬁnal",
            "  la   accion ",
            "año",
            "'X'",
        ] {
            assert_eq!(text.find(&query(words)).len(), 1, "{words}");
        }
        assert_eq!(text.find(&query("nada")), Vec::<Vec<Area>>::new());
        assert_eq!(Query::new(" \t "), None);
        assert_eq!(PageText::default().find(&query("a")).len(), 0);
    }

    #[test]
    fn wrong_gaps_do_not_hide_a_word() {
        let text = read(&[
            (0.0, 10.0, "gr"),
            (12.0, 10.0, "aduates"),
            (60.0, 10.0, "a b"),
        ]);
        assert_eq!(folded(&text), "gr aduates a b");
        for (words, times) in [
            ("graduates", 1),
            ("gr aduates", 1),
            ("aduates a", 1),
            // The space is in the file.
            ("ab", 0),
            ("a b", 1),
            ("bc", 0),
        ] {
            assert_eq!(text.find(&query(words)).len(), times, "{words}");
        }
    }

    #[test]
    fn right_to_left_text_is_found_in_both_orders() {
        for line in ["שלום עולם", "םלוע םולש"] {
            let text = read(&[(0.0, 10.0, line)]);
            assert_eq!(text.find(&query("שלום עולם")).len(), 1, "{line}");
        }
        let text = read(&[(0.0, 10.0, "abc")]);
        assert_eq!(text.find(&query("cba")).len(), 0);
    }

    #[test]
    fn what_is_found_has_a_box_in_each_line() {
        let text = read(&[(0.0, 10.0, "one two"), (0.0, 22.0, "two aaaa")]);
        let area = |left, top: f32, right| Area {
            left,
            top: top - 8.5,
            right,
            bottom: top + 2.2,
        };
        let boxes = text.find(&query("two two"));
        assert_eq!(boxes, [[area(20.0, 10.0, 35.0), area(0.0, 22.0, 15.0)]]);
        assert_eq!(text.find(&query("two")).len(), 2);
        // The same letter is not in two of them.
        assert_eq!(text.find(&query("aa")).len(), 2);
    }

    #[test]
    fn text_may_be_turned_or_vertical() {
        let mut turned = TextReader::default();
        for (i, letter) in ["a", "b", "c"].into_iter().enumerate() {
            let y = 100.0 - i as f64 * 5.0;
            turned.add(
                letter,
                &Matrix([0.0, -10.0, -10.0, 0.0, 50.0, y]),
                0.5,
                false,
            );
        }
        let turned = turned.finish();
        assert_eq!(folded(&turned), "abc");
        let boxes = turned.find(&query("abc"));
        assert_eq!((boxes.len(), boxes[0].len()), (1, 1));
        assert_eq!((boxes[0][0].top, boxes[0][0].bottom), (85.0, 100.0));
        let mut vertical = TextReader::default();
        for (i, letter) in ["日", "本"].into_iter().enumerate() {
            let y = 10.0 + i as f64 * 10.0;
            vertical.add(
                letter,
                &Matrix([10.0, 0.0, 0.0, -10.0, 50.0, y]),
                -1.0,
                true,
            );
        }
        let vertical = vertical.finish();
        let boxes = vertical.find(&query("日本"));
        let expected = Area {
            left: 45.0,
            top: 10.0,
            right: 55.0,
            bottom: 30.0,
        };
        assert_eq!(boxes, [[expected]]);
    }

    #[test]
    fn letters_without_a_place_are_left_out() {
        let mut reader = TextReader::default();
        reader.add("a", &Matrix([f64::NAN; 6]), 0.5, false);
        reader.add("b", &Matrix([0.0; 6]), 0.5, false);
        reader.add("c", &Matrix([0.0; 6]), 0.5, false);
        assert_eq!(folded(&reader.finish()), "bc");
    }
}
