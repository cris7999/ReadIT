//! What is in the window and the drawings it needs, without drawing anything.

use std::ops::Range;

use eframe::egui::Vec2;
use readit_render::rasterizer::Area;

use crate::layout::{Layout, Position};

/// Most pixels of a drawing of a whole page in sight: 64 MB. With more zoom,
/// what is seen is drawn apart.
const MAX_WHOLE_PIXELS: f64 = (16 << 20) as f64;
/// The same for the pages drawn before they are seen.
const MAX_HIDDEN_PIXELS: f64 = (8 << 20) as f64;
/// Details start and end at multiples of these pixels, and reach at least as
/// many beyond the window, so that not every movement needs another one.
const BLOCK: f64 = 256.0;

/// The part of the document in the window. Offset and size in points of the
/// window, from the left top corner of the content.
#[derive(Debug, Clone, Copy)]
pub struct View {
    pub offset: Position,
    pub size: Vec2,
    /// Points of the window in one of the document.
    pub zoom: f64,
}

/// What the screen can show.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    pub pixels_per_point: f64,
    /// Most pixels in a side of a drawing.
    pub max_side: f64,
}

/// A drawing of a page, with so many pixels per point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wish {
    pub page: usize,
    pub scale: f64,
    pub part: Part,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Whole,
    /// What is seen of a page too enlarged to be drawn whole.
    Detail(Area),
    Thumbnail,
}

/// Where a drawing is used. Each page has at most one for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    Whole,
    Detail,
    Thumbnail,
}

impl Wish {
    pub fn slot(&self) -> Slot {
        match self.part {
            Part::Whole => Slot::Whole,
            Part::Detail(_) => Slot::Detail,
            Part::Thumbnail => Slot::Thumbnail,
        }
    }
}

impl View {
    pub fn visible_pages(&self, layout: &Layout) -> Range<usize> {
        let bottom = self.offset.y + f64::from(self.size.y);
        layout.visible(self.offset.y / self.zoom, bottom / self.zoom)
    }

    /// The width of the content: what is narrower than the window is in its
    /// center.
    pub fn content_width(&self, layout: &Layout) -> f64 {
        (layout.width() * self.zoom).max(self.size.x.into())
    }

    /// The left top corner of a page in the content.
    pub fn page_corner(&self, layout: &Layout, page: usize) -> Position {
        let corner = layout.corner(page);
        Position {
            x: self.content_width(layout) / 2.0 + corner.x * self.zoom,
            y: corner.y * self.zoom,
        }
    }

    /// The page in the middle of the window.
    pub fn current_page(&self, layout: &Layout) -> usize {
        let middle = self.offset.y + f64::from(self.size.y) / 2.0;
        layout.page_at(middle / self.zoom)
    }

    /// The drawings needed, the most urgent first: what is in sight and then
    /// the pages around it.
    pub fn wishes(&self, layout: &Layout, screen: Screen) -> Vec<Wish> {
        let visible = self.visible_pages(layout);
        let wanted = self.zoom * screen.pixels_per_point;
        let whole = |page: usize, max_pixels: f64| {
            let (width, height) = layout.page_size(page);
            let max_scale = (max_pixels / (width * height).max(1.0)).sqrt();
            let max_scale = max_scale.min(screen.max_side / width.max(height).max(1.0));
            Wish {
                page,
                scale: wanted.min(max_scale),
                part: Part::Whole,
            }
        };
        let mut wishes = Vec::new();
        for page in visible.clone() {
            let whole = whole(page, MAX_WHOLE_PIXELS);
            if whole.scale < wanted {
                wishes.extend(self.detail(layout, page, screen));
            }
            wishes.push(whole);
        }
        let after = (visible.end < layout.page_count()).then_some(visible.end);
        let around = [after, visible.start.checked_sub(1)];
        let around = around.into_iter().flatten();
        wishes.extend(around.map(|page| whole(page, MAX_HIDDEN_PIXELS)));
        wishes
    }

    fn detail(&self, layout: &Layout, page: usize, screen: Screen) -> Option<Wish> {
        let scale = self.zoom * screen.pixels_per_point;
        let (width, height) = layout.page_size(page);
        let corner = self.page_corner(layout, page);
        let blocks = |start: f64, size: f32, length: f64| {
            let start = start * screen.pixels_per_point;
            let end = start + f64::from(size) * screen.pixels_per_point;
            blocks(start..end, (length * scale).ceil(), screen.max_side)
        };
        let (left, width) = blocks(self.offset.x - corner.x, self.size.x, width)?;
        let (top, height) = blocks(self.offset.y - corner.y, self.size.y, height)?;
        Some(Wish {
            page,
            scale,
            part: Part::Detail(Area {
                left,
                top,
                width,
                height,
            }),
        })
    }
}

/// The start and length of the whole blocks that cover `seen` and one more on
/// each side, inside a page of `length` pixels. `None` if nothing is seen.
fn blocks(seen: Range<f64>, length: f64, max_side: f64) -> Option<(u32, u16)> {
    if seen.end <= 0.0 || seen.start >= length {
        return None;
    }
    let start = (((seen.start / BLOCK).floor() - 1.0) * BLOCK).max(0.0);
    let end = (((seen.end / BLOCK).ceil() + 1.0) * BLOCK).min(length);
    let size = (end - start).min(max_side);
    (size >= 1.0).then_some((start as u32, size as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Screen = Screen {
        pixels_per_point: 2.0,
        max_side: 8192.0,
    };

    fn view(x: f64, y: f64, zoom: f64) -> View {
        View {
            offset: Position { x, y },
            size: Vec2::new(500.0, 400.0),
            zoom,
        }
    }

    fn three_pages() -> Layout {
        Layout::new(vec![(600.0, 800.0); 3])
    }

    #[test]
    fn pages_in_sight_go_before_those_around_them() {
        let layout = three_pages();
        let wishes = view(0.0, 900.0, 1.0).wishes(&layout, SCREEN);
        let whole = |page| Wish {
            page,
            scale: 2.0,
            part: Part::Whole,
        };
        assert_eq!(wishes, [whole(1), whole(2), whole(0)]);
        let empty = Layout::new(Vec::new());
        assert_eq!(view(0.0, 0.0, 1.0).wishes(&empty, SCREEN), []);
    }

    #[test]
    fn with_a_high_zoom_only_what_is_seen_is_drawn_sharp() {
        let layout = three_pages();
        // The corner of page 1 is at (8 + 200, 8 + 300) points.
        let wishes = view(2160.0, 3080.0, 10.0).wishes(&layout, SCREEN);
        let Part::Detail(area) = wishes[0].part else {
            panic!("{wishes:?}");
        };
        assert_eq!((wishes[0].page, wishes[0].scale), (0, 20.0));
        // It is seen from (4160, 6000) to (5160, 6800).
        assert_eq!((area.left, area.top), (3840, 5632));
        assert_eq!((area.width, area.height), (1792, 1536));
        assert_eq!((wishes[1].page, wishes[1].part), (0, Part::Whole));
        let pixels = 600.0 * 800.0 * wishes[1].scale.powi(2);
        assert!((pixels - MAX_WHOLE_PIXELS).abs() < 1.0, "{pixels}");
        // Moving a little needs nothing new.
        assert_eq!(view(2165.0, 3090.0, 10.0).wishes(&layout, SCREEN), wishes);
    }

    #[test]
    fn blocks_stay_in_the_page_and_the_limits() {
        assert_eq!(blocks(-100.0..300.0, 5000.0, 8192.0), Some((0, 768)));
        assert_eq!(blocks(4000.0..6000.0, 5000.0, 8192.0), Some((3584, 1416)));
        assert_eq!(blocks(0.0..9000.0, 1e6, 2048.0), Some((0, 2048)));
        assert_eq!(blocks(-300.0..0.0, 5000.0, 8192.0), None);
        assert_eq!(blocks(5000.0..5300.0, 5000.0, 8192.0), None);
    }
}
