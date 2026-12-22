//! A signature on its way to a page.

use eframe::egui::{
    Align2, Color32, FontId, Painter, Rect, Shape, Stroke, TextureHandle, Vec2, pos2,
};
use readit_core::mark::{self, Drawing, Mark};
use readit_render::page_text::Area;
use readit_sign::Identity;

/// The color of what is drawn by hand.
pub const INK: Color32 = Color32::from_rgb(mark::INK[0], mark::INK[1], mark::INK[2]);

/// The usual width of a signature, in points of the page.
const WIDTH: f32 = 170.0;
/// The most of a page that it takes unless the user gives it a size.
const MAX_SHARE: f32 = 0.45;
/// Moving the pointer less than this is a click.
const CLICK: f32 = 8.0;

pub struct Stamp {
    pub mark: Mark,
    /// Of its picture.
    texture: Option<TextureHandle>,
    pub signer: Option<Box<Identity>>,
    /// The page and the part of it that the user chose.
    pub place: Option<(usize, Area)>,
}

impl Stamp {
    pub fn new(mark: Mark, texture: Option<TextureHandle>, signer: Option<Box<Identity>>) -> Self {
        Self {
            mark,
            texture,
            signer,
            place: None,
        }
    }

    /// Where it goes in a page of `size` if the pointer goes from `from` to
    /// `to`: around a click, or as large as what is dragged.
    pub fn area(&self, size: Vec2, from: Vec2, to: Vec2) -> Area {
        area(self.mark.aspect() as f32, size, from, to)
    }

    /// Paints it in `area`, with `zoom` points of the window in each one of
    /// the page.
    pub fn paint(&self, painter: &Painter, area: Rect, zoom: f32) {
        let size = area.size() / zoom;
        let places = self.mark.places(size.x.into(), size.y.into());
        if let (Some(drawing), Some(place)) = (self.mark.drawing(), places.drawing) {
            let corner = area.min + Vec2::new(place.left as f32, place.top as f32) * zoom;
            let scale = place.scale as f32 * zoom;
            match drawing {
                Drawing::Strokes(strokes) => {
                    let stroke = Stroke::new(strokes.pen() as f32 * scale, INK);
                    for line in strokes.lines() {
                        let points = line.iter();
                        let points =
                            points.map(|(x, y)| corner + Vec2::new(*x as f32, *y as f32) * scale);
                        painter.add(Shape::line(points.collect(), stroke));
                    }
                }
                Drawing::Picture(_) => {
                    if let Some(texture) = &self.texture {
                        let (width, height) = drawing.size();
                        let size = Vec2::new(width as f32, height as f32) * scale;
                        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        let area = Rect::from_min_size(corner, size);
                        painter.image(texture.id(), area, whole, Color32::WHITE);
                    }
                }
            }
        }
        if let Some(text) = places.text {
            let font = FontId::proportional(text.size as f32 * zoom);
            for (index, line) in self.mark.lines().iter().enumerate() {
                let top = (text.top + text.leading * index as f64) as f32 * zoom;
                let corner = area.min + Vec2::new(0.0, top);
                painter.text(corner, Align2::LEFT_TOP, line, font.clone(), Color32::BLACK);
            }
        }
    }
}

fn area(aspect: f32, page: Vec2, from: Vec2, to: Vec2) -> Area {
    let moved = to - from;
    if moved.x.abs().max(moved.y.abs()) < CLICK {
        let width = WIDTH
            .min(page.x * MAX_SHARE)
            .min(page.y * MAX_SHARE * aspect);
        let size = Vec2::new(width, width / aspect);
        // Whole, even next to an edge.
        let corner = (to - size / 2.0).max(Vec2::ZERO).min(page - size);
        return between(corner, corner + size);
    }
    // As far as the pointer, without going out of the page.
    let room = |from: f32, moved: f32, page: f32| if moved < 0.0 { from } else { page - from };
    let room = Vec2::new(room(from.x, moved.x, page.x), room(from.y, moved.y, page.y));
    let width = moved.x.abs().max(moved.y.abs() * aspect);
    let width = width.min(room.x).min(room.y * aspect).max(CLICK);
    let size = Vec2::new(width, width / aspect);
    let corner = Vec2::new(
        if moved.x < 0.0 {
            from.x - size.x
        } else {
            from.x
        },
        if moved.y < 0.0 {
            from.y - size.y
        } else {
            from.y
        },
    );
    between(corner, corner + size)
}

fn between(from: Vec2, to: Vec2) -> Area {
    Area {
        left: from.x,
        top: from.y,
        right: to.x,
        bottom: to.y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Vec2 = Vec2::new(600.0, 800.0);

    fn numbers(aspect: f32, from: (f32, f32), to: (f32, f32)) -> [f32; 4] {
        let Area {
            left,
            top,
            right,
            bottom,
        } = area(aspect, PAGE, from.into(), to.into());
        [left, top, right, bottom]
    }

    #[test]
    fn a_click_puts_it_around_the_pointer_and_inside_the_page() {
        let at = |x, y| numbers(2.0, (x, y), (x + 3.0, y));
        assert_eq!(at(297.0, 400.0), [215.0, 357.5, 385.0, 442.5]);
        assert_eq!(at(0.0, 0.0), [0.0, 0.0, 170.0, 85.0]);
        assert_eq!(at(599.0, 799.0), [430.0, 715.0, 600.0, 800.0]);
        // A small page.
        let small = area(1.0, Vec2::splat(100.0), Vec2::ZERO, Vec2::ZERO);
        assert_eq!((small.right, small.bottom), (45.0, 45.0));
    }

    #[test]
    fn dragging_gives_it_a_size() {
        let to = |x, y| numbers(2.0, (300.0, 400.0), (x, y));
        assert_eq!(to(500.0, 410.0), [300.0, 400.0, 500.0, 500.0]);
        assert_eq!(to(310.0, 500.0), [300.0, 400.0, 500.0, 500.0]);
        assert_eq!(to(200.0, 390.0), [200.0, 350.0, 300.0, 400.0]);
        // Never out of the page.
        assert_eq!(to(900.0, 400.0), [300.0, 400.0, 600.0, 550.0]);
        assert_eq!(numbers(0.5, (300.0, 700.0), (500.0, 700.0))[3], 800.0);
    }
}
