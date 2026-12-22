//! Where each page goes: one below the other, centered. All in points of
//! the document; the zoom multiplies everything, gaps included.

use std::ops::Range;

/// The space around pages.
pub const GAP: f64 = 8.0;

/// A page that starts less than this from the start of the window is there.
const ALIGNED: f64 = 1.0;

/// A place in the window or in the document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug)]
pub struct Layout {
    /// Width and height of each page.
    pages: Vec<(f64, f64)>,
    /// Where each page starts, and where one after the last would.
    tops: Vec<f64>,
    /// Of the widest page and its gaps.
    width: f64,
}

impl Layout {
    pub fn new(pages: Vec<(f64, f64)>) -> Self {
        let mut top = GAP;
        let mut tops = vec![top];
        let mut widest: f64 = 0.0;
        for (width, height) in &pages {
            top += height + GAP;
            tops.push(top);
            widest = widest.max(*width);
        }
        Self {
            pages,
            tops,
            width: widest + 2.0 * GAP,
        }
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_size(&self, page: usize) -> (f64, f64) {
        self.pages[page]
    }

    pub fn width(&self) -> f64 {
        self.width
    }

    pub fn tallest_page(&self) -> f64 {
        let heights = self.pages.iter().map(|(_, height)| *height);
        heights.fold(0.0, f64::max)
    }

    pub fn height(&self) -> f64 {
        self.tops[self.pages.len()]
    }

    /// The left top corner of `page`, with `x` from the center line.
    pub fn corner(&self, page: usize) -> Position {
        Position {
            x: -self.pages[page].0 / 2.0,
            y: self.tops[page],
        }
    }

    /// The pages with some part between `top` and `bottom`.
    pub fn visible(&self, top: f64, bottom: f64) -> Range<usize> {
        let starts = &self.tops[..self.pages.len()];
        let ends = &self.tops[1..];
        let first = ends.partition_point(|next| next - GAP <= top);
        let end = starts.partition_point(|start| *start < bottom);
        first..end.max(first)
    }

    /// The page that comes next in a window that starts at `top`.
    pub fn page_after(&self, top: f64) -> Option<usize> {
        let starts = &self.tops[..self.pages.len()];
        let next = starts.partition_point(|start| start - GAP <= top + ALIGNED);
        (next < self.pages.len()).then_some(next)
    }

    /// The page before the one that is read in a window that starts at `top`
    /// and has its middle at `middle`.
    pub fn page_before(&self, top: f64, middle: f64) -> usize {
        let first = self.page_at(top + ALIGNED + GAP);
        // If only the end of `first` is in sight, the next one is read.
        let is_reading_next = self.page_at(middle) > first;
        let is_aligned = (self.tops[first] - GAP - top).abs() <= ALIGNED;
        if is_reading_next && !is_aligned {
            first
        } else {
            first.saturating_sub(1)
        }
    }

    /// The page at `y`, or the nearest one above; 0 at the start.
    pub fn page_at(&self, y: f64) -> usize {
        let starts = &self.tops[..self.pages.len()];
        starts
            .partition_point(|start| *start <= y)
            .saturating_sub(1)
    }
}

/// The new scroll offset when the zoom goes from `from` to `to` and what is
/// under `fixed`, a place in the window, must not move. `width` is that of
/// the layout and `window` that of the window, where what is narrower stays
/// in the center.
pub fn zoomed_offset(
    offset: Position,
    fixed: Position,
    (from, to): (f64, f64),
    width: f64,
    window: f64,
) -> Position {
    let center = |zoom: f64| (width * zoom).max(window) / 2.0;
    let from_center = (offset.x + fixed.x - center(from)) / from;
    let x = center(to) + from_center * to - fixed.x;
    let y = (offset.y + fixed.y) / from * to - fixed.y;
    Position {
        x: x.max(0.0),
        y: y.max(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Position {
        Position { x, y }
    }

    fn three_pages() -> Layout {
        Layout::new(vec![(100.0, 200.0), (300.0, 50.0), (100.0, 100.0)])
    }

    #[test]
    fn pages_go_one_below_the_other_and_centered() {
        let layout = three_pages();
        assert_eq!(layout.page_count(), 3);
        assert_eq!(layout.page_size(1), (300.0, 50.0));
        assert_eq!(layout.corner(0), at(-50.0, 8.0));
        assert_eq!(layout.corner(1), at(-150.0, 216.0));
        assert_eq!(layout.corner(2), at(-50.0, 274.0));
        assert_eq!((layout.width(), layout.height()), (316.0, 382.0));
        let empty = Layout::new(Vec::new());
        assert_eq!((empty.width(), empty.height()), (16.0, 8.0));
    }

    #[test]
    fn only_the_pages_in_sight_are_visible() {
        let layout = three_pages();
        assert_eq!(layout.visible(0.0, 1000.0), 0..3);
        assert_eq!(layout.visible(0.0, 100.0), 0..1);
        assert_eq!(layout.visible(207.0, 217.0), 0..2);
        assert_eq!(layout.visible(209.0, 215.0), 1..1);
        assert_eq!(layout.visible(230.0, 240.0), 1..2);
        assert_eq!(layout.visible(270.0, 1000.0), 2..3);
        assert_eq!(layout.visible(5000.0, 6000.0), 3..3);
        assert_eq!(Layout::new(Vec::new()).visible(0.0, 10.0), 0..0);
    }

    #[test]
    fn a_place_belongs_to_a_page() {
        let layout = three_pages();
        for (y, page) in [
            (0.0, 0),
            (8.0, 0),
            (215.0, 0),
            (216.0, 1),
            (274.0, 2),
            (9e9, 2),
        ] {
            assert_eq!(layout.page_at(y), page, "{y}");
        }
        assert_eq!(Layout::new(Vec::new()).page_at(5.0), 0);
    }

    #[test]
    fn pages_are_turned_one_by_one() {
        // They start at 0, 208 and 416, gap included.
        let layout = Layout::new(vec![(100.0, 200.0); 3]);
        for (top, next, previous) in [
            (0.0, Some(1), 0),
            (90.0, Some(1), 0),
            (190.0, Some(1), 0),
            (208.0, Some(2), 0),
            (207.5, Some(2), 0),
            (230.0, Some(2), 0),
            (400.0, Some(2), 1),
            (416.0, None, 1),
        ] {
            assert_eq!(layout.page_after(top), next, "after {top}");
            let found = layout.page_before(top, top + 100.0);
            assert_eq!(found, previous, "before {top}");
        }
        // Several pages in sight.
        assert_eq!(layout.page_before(208.0, 500.0), 0);
        let empty = Layout::new(Vec::new());
        assert_eq!(
            (empty.page_after(0.0), empty.page_before(0.0, 9.0)),
            (None, 0)
        );
    }

    #[test]
    fn zooming_keeps_what_is_under_the_pointer() {
        // Wider than the window before and after: everything grows from the
        // left top corner of the content.
        let offset = zoomed_offset(at(100.0, 50.0), at(20.0, 30.0), (1.0, 2.0), 500.0, 200.0);
        assert_eq!(offset, at(220.0, 130.0));
        let back = zoomed_offset(offset, at(20.0, 30.0), (2.0, 1.0), 500.0, 200.0);
        assert_eq!(back, at(100.0, 50.0));
        // Narrower before: the center line starts in the middle of the
        // window, and 50 to its left becomes 200 to its left.
        let offset = zoomed_offset(at(0.0, 0.0), at(150.0, 0.0), (1.0, 4.0), 100.0, 400.0);
        assert_eq!(offset, at(0.0, 0.0));
        let offset = zoomed_offset(at(0.0, 0.0), at(250.0, 0.0), (1.0, 5.0), 100.0, 400.0);
        assert_eq!(offset, at(250.0, 0.0));
    }
}
