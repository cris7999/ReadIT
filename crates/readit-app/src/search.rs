//! What is being searched in the document and what was found so far.

use std::collections::BTreeMap;

use readit_render::page_text::Area;

/// The boxes of one of the times that the words appear.
pub type Match = Vec<Area>;

#[derive(Debug, Default)]
pub struct Search {
    /// As it is written.
    pub text: String,
    /// Changes with the text, to ignore what comes late.
    pub id: u64,
    /// Where to start: the page seen when the search was opened.
    pub start: usize,
    /// By page; no page is empty.
    found: BTreeMap<usize, Vec<Match>>,
    pages_read: usize,
    /// The page and the number in it of the match chosen.
    current: Option<(usize, usize)>,
}

impl Search {
    pub fn new(start: usize) -> Self {
        Self {
            start,
            ..Self::default()
        }
    }

    /// Forgets what was found, since the text is another.
    pub fn restart(&mut self) {
        self.id += 1;
        self.found.clear();
        self.pages_read = 0;
        self.current = None;
    }

    /// Takes what was found in a page. Whether it is the first match, which
    /// is chosen.
    pub fn receive(&mut self, id: u64, page: usize, matches: Vec<Match>) -> bool {
        if id != self.id {
            return false;
        }
        self.pages_read += 1;
        if matches.is_empty() {
            return false;
        }
        self.found.insert(page, matches);
        let is_first = self.current.is_none();
        if is_first {
            self.current = Some((page, 0));
        }
        is_first
    }

    pub fn count(&self) -> usize {
        self.found.values().map(Vec::len).sum()
    }

    /// How many pages were read.
    pub fn pages_read(&self) -> usize {
        self.pages_read
    }

    /// The number of the match chosen, from 1.
    pub fn position(&self) -> Option<usize> {
        let (page, index) = self.current?;
        let before: usize = self.found.range(..page).map(|(_, found)| found.len()).sum();
        Some(before + index + 1)
    }

    /// The match chosen and its page.
    pub fn current(&self) -> Option<(usize, &Match)> {
        let (page, index) = self.current?;
        Some((page, self.found.get(&page)?.get(index)?))
    }

    /// The matches of a page, and whether each one is the one chosen.
    pub fn in_page(&self, page: usize) -> impl Iterator<Item = (&Match, bool)> {
        let matches = self.found.get(&page).map_or(&[][..], Vec::as_slice);
        let numbered = matches.iter().enumerate();
        numbered.map(move |(index, found)| (found, self.current == Some((page, index))))
    }

    /// Chooses the next match; after the last one, the first.
    pub fn next(&mut self) {
        let Some((page, index)) = self.current else {
            return;
        };
        let in_page = self.found.get(&page).map_or(0, Vec::len);
        self.current = if index + 1 < in_page {
            Some((page, index + 1))
        } else {
            let after = self.found.range(page + 1..).next();
            let next = after.or_else(|| self.found.first_key_value());
            next.map(|(page, _)| (*page, 0))
        };
    }

    pub fn previous(&mut self) {
        let Some((page, index)) = self.current else {
            return;
        };
        self.current = if index > 0 {
            Some((page, index - 1))
        } else {
            let before = self.found.range(..page).next_back();
            let previous = before.or_else(|| self.found.last_key_value());
            previous.map(|(page, found)| (*page, found.len() - 1))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(count: usize) -> Vec<Match> {
        vec![Vec::new(); count]
    }

    #[test]
    fn matches_are_chosen_in_order_and_around() {
        let mut search = Search::new(3);
        search.restart();
        let id = search.id;
        assert!(!search.receive(id, 3, matches(0)));
        assert!(search.receive(id, 4, matches(2)));
        // From the start of the document, once the end was reached.
        assert!(!search.receive(id, 1, matches(1)));
        assert_eq!((search.count(), search.pages_read()), (3, 3));
        let mut positions = Vec::new();
        for _ in 0..4 {
            positions.push(search.position());
            search.next();
        }
        assert_eq!(positions, [Some(2), Some(3), Some(1), Some(2)]);
        for expected in [Some(2), Some(1), Some(3)] {
            search.previous();
            assert_eq!(search.position(), expected);
        }
        let chosen: Vec<bool> = search.in_page(4).map(|(_, is_chosen)| is_chosen).collect();
        assert_eq!(chosen, [false, true]);
        assert_eq!(search.current().map(|(page, _)| page), Some(4));
    }

    #[test]
    fn what_comes_late_is_ignored() {
        let mut search = Search::new(0);
        search.restart();
        let old = search.id;
        search.receive(old, 0, matches(5));
        search.restart();
        assert!(!search.receive(old, 1, matches(5)));
        assert_eq!((search.count(), search.position()), (0, None));
        search.next();
        search.previous();
        assert_eq!(search.position(), None);
    }
}
