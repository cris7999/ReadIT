//! What the user chose of the text, from one place to another, maybe in
//! another page.

use std::ops::Range;

/// A place between two letters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub page: usize,
    /// How many letters of the page go before.
    pub letter: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    /// Where it started.
    anchor: Place,
    /// Where the pointer took it, before or after.
    head: Place,
}

impl Selection {
    pub fn new(anchor: Place, head: Place) -> Self {
        Self { anchor, head }
    }

    /// Some letters of a page.
    pub fn of_page(page: usize, letters: Range<usize>) -> Self {
        let place = |letter| Place { page, letter };
        Self::new(place(letters.start), place(letters.end))
    }

    /// Takes the end that moves to another place.
    pub fn reach(&mut self, head: Place) {
        self.head = head;
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn first_page(&self) -> usize {
        self.anchor.page.min(self.head.page)
    }

    pub fn last_page(&self) -> usize {
        self.anchor.page.max(self.head.page)
    }

    /// The letters chosen of a page. They may go past its end.
    pub fn in_page(&self, page: usize) -> Range<usize> {
        let (start, end) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if page < start.page || page > end.page {
            return 0..0;
        }
        let from = if page == start.page { start.letter } else { 0 };
        let to = if page == end.page {
            end.letter
        } else {
            usize::MAX
        };
        from..to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_through_the_pages_in_both_directions() {
        let (start, end) = (Place { page: 1, letter: 7 }, Place { page: 3, letter: 2 });
        for (anchor, head) in [(start, end), (end, start)] {
            let mut selection = Selection::new(anchor, anchor);
            assert!(selection.is_empty());
            selection.reach(head);
            assert!(!selection.is_empty());
            assert_eq!((selection.first_page(), selection.last_page()), (1, 3));
            let letters = [0, 1, 2, 3, 4].map(|page| selection.in_page(page));
            let all = usize::MAX;
            assert_eq!(letters, [0..0, 7..all, 0..all, 0..2, 0..0]);
        }
        assert_eq!(Selection::of_page(4, 2..5).in_page(4), 2..5);
    }
}
