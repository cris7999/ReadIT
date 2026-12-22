//! The drawings that the window has, and which ones to forget.

use std::collections::{BTreeSet, HashMap};

use eframe::egui::{
    Align2, Color32, Context, FontId, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2,
};
use readit_render::display_list::Skipped;

use crate::guide::Link;
use crate::view::{Part, Slot, Wish};
use crate::worker::{Drawing, Request};

/// Most pixels of the drawings kept in case their pages come back: 128 MB.
const MAX_KEPT_PIXELS: usize = 32 << 20;

#[derive(Default)]
pub struct Drawings {
    shown: HashMap<(usize, Slot), (Wish, Shown)>,
    /// What the window needs now.
    wishes: Vec<Wish>,
}

enum Shown {
    Page(TextureHandle, Vec<Skipped>, Vec<Link>),
    Problem(String),
}

impl Shown {
    fn pixels(&self) -> usize {
        match self {
            Shown::Page(texture, ..) => texture.resolution().iter().product(),
            Shown::Problem(_) => 0,
        }
    }
}

impl Drawings {
    /// Takes a drawing, unless it is not needed anymore.
    pub fn receive(&mut self, ctx: &Context, wish: Wish, result: Result<Drawing, String>) {
        let key = (wish.page, wish.slot());
        let Some(needed) = self
            .wishes
            .iter()
            .find(|needed| (needed.page, needed.slot()) == key)
        else {
            return;
        };
        let has_needed = self.shown.get(&key).is_some_and(|(has, _)| has == needed);
        if has_needed && wish != *needed {
            return;
        }
        let shown = match result {
            Ok(Drawing {
                image,
                missing,
                links,
            }) => {
                let name = format!("page {}", wish.page);
                let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                Shown::Page(texture, missing, links)
            }
            Err(problem) => Shown::Problem(problem),
        };
        self.shown.insert(key, (wish, shown));
    }

    /// Changes what the window needs. What to ask for, if it is not the same
    /// as before.
    pub fn need(&mut self, wishes: Vec<Wish>) -> Option<Request> {
        if wishes == self.wishes {
            return None;
        }
        self.wishes = wishes;
        self.forget();
        Some(Request {
            wishes: self.wishes.clone(),
            shown: self.shown.values().map(|(wish, _)| *wish).collect(),
        })
    }

    /// Forgets what is not needed, except the pages nearest to those in
    /// sight.
    fn forget(&mut self) {
        let needed: BTreeSet<(usize, bool)> = self
            .wishes
            .iter()
            .map(|wish| (wish.page, wish.slot() == Slot::Detail))
            .collect();
        let center = self.wishes.first().map_or(0, |wish| wish.page);
        let mut spare: Vec<(usize, Slot)> = Vec::new();
        self.shown.retain(|&(page, slot), _| {
            let is_needed = needed.contains(&(page, slot == Slot::Detail));
            if !is_needed && slot != Slot::Detail {
                spare.push((page, slot));
            }
            is_needed || slot != Slot::Detail
        });
        spare.sort_by_key(|(page, _)| page.abs_diff(center));
        let mut pixels = 0;
        for key in spare {
            pixels += self.shown.get(&key).map_or(0, |(_, shown)| shown.pixels());
            if pixels > MAX_KEPT_PIXELS {
                self.shown.remove(&key);
            }
        }
    }

    /// What these pages have and ReadIT cannot draw yet.
    pub fn missing(&self, pages: impl Iterator<Item = usize>) -> BTreeSet<Skipped> {
        pages
            .filter_map(|page| self.shown.get(&(page, Slot::Whole)))
            .flat_map(|(_, shown)| match shown {
                Shown::Page(_, missing, _) => missing.as_slice(),
                Shown::Problem(_) => &[],
            })
            .copied()
            .collect()
    }

    /// The links of a page, if it is drawn.
    pub fn links(&self, page: usize) -> &[Link] {
        match self.shown.get(&(page, Slot::Whole)) {
            Some((_, Shown::Page(_, _, links))) => links,
            _ => &[],
        }
    }

    /// Paints a page of `size` points at `corner`: white until it is drawn,
    /// and stretched while it has another zoom.
    pub fn paint_page(&self, painter: &Painter, page: usize, corner: Pos2, size: Vec2) {
        let whole = Rect::from_min_size(corner, size);
        match self.shown.get(&(page, Slot::Whole)) {
            Some((_, Shown::Page(texture, ..))) => {
                let exact = texture.resolution_vec2() / painter.pixels_per_point();
                let is_exact = (exact - size).abs().max_elem() * painter.pixels_per_point() <= 1.0;
                let area = if is_exact { exact } else { size };
                paint_texture(painter, texture, Rect::from_min_size(corner, area));
            }
            Some((_, Shown::Problem(problem))) => {
                painter.rect_filled(whole, 0.0, Color32::WHITE);
                painter.text(
                    whole.center(),
                    Align2::CENTER_CENTER,
                    format!("No se puede dibujar esta página: {problem}"),
                    FontId::default(),
                    Color32::DARK_RED,
                );
            }
            None => {
                painter.rect_filled(whole, 0.0, Color32::WHITE);
            }
        }
    }

    /// Paints over a page the part drawn apart, if there is one. `zoom` are
    /// the points of the window in one of the document.
    pub fn paint_detail(&self, painter: &Painter, page: usize, corner: Pos2, zoom: f64) {
        let Some((wish, Shown::Page(texture, ..))) = self.shown.get(&(page, Slot::Detail)) else {
            return;
        };
        let Part::Detail(area) = wish.part else {
            return;
        };
        let points = |pixels: f64| (pixels / wish.scale * zoom) as f32;
        let corner = corner + Vec2::new(points(area.left.into()), points(area.top.into()));
        let size = Vec2::new(points(area.width.into()), points(area.height.into()));
        paint_texture(painter, texture, Rect::from_min_size(corner, size));
    }

    pub fn paint_thumbnail(&self, painter: &Painter, page: usize, area: Rect) {
        match self.shown.get(&(page, Slot::Thumbnail)) {
            Some((_, Shown::Page(texture, ..))) => paint_texture(painter, texture, area),
            _ => {
                painter.rect_filled(area, 0.0, Color32::WHITE);
            }
        }
    }

    #[cfg(test)]
    pub fn wishes(&self) -> &[Wish] {
        &self.wishes
    }

    /// The drawing of a page and its size in pixels.
    #[cfg(test)]
    pub fn drawn(&self, page: usize, slot: Slot) -> Option<(Wish, [usize; 2])> {
        match self.shown.get(&(page, slot))? {
            (wish, Shown::Page(texture, ..)) => Some((*wish, texture.resolution())),
            (wish, Shown::Problem(_)) => Some((*wish, [0; 2])),
        }
    }
}

fn paint_texture(painter: &Painter, texture: &TextureHandle, area: Rect) {
    let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.image(texture.id(), area, whole, Color32::WHITE);
}

pub fn name(skipped: Skipped) -> &'static str {
    match skipped {
        Skipped::Text => "texto",
        Skipped::Fonts => "tipografías exactas",
        Skipped::Images => "imágenes",
        Skipped::Shadings => "degradados",
        Skipped::Patterns => "patrones",
        Skipped::Colors => "colores exactos",
        Skipped::BlendModes => "modos de fusión",
        Skipped::SoftMasks => "máscaras",
        Skipped::Rest => "el resto de una página demasiado compleja",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::ColorImage;
    use readit_render::rasterizer::Area;

    fn wish(page: usize, scale: f64, part: Part) -> Wish {
        Wish { page, scale, part }
    }

    fn drawing(side: usize) -> Result<Drawing, String> {
        Ok(Drawing {
            image: ColorImage::filled([side, side], Color32::WHITE),
            missing: Vec::new(),
            links: Vec::new(),
        })
    }

    const DETAIL: Part = Part::Detail(Area {
        left: 0,
        top: 0,
        width: 9,
        height: 9,
    });

    #[test]
    fn the_nearest_pages_are_kept_and_the_details_are_not() {
        let ctx = Context::default();
        let mut drawings = Drawings::default();
        // Each takes 4 of the 32 million pixels.
        for page in 0..12 {
            let _ = drawings.need(vec![wish(page, 1.0, Part::Whole), wish(page, 9.0, DETAIL)]);
            drawings.receive(&ctx, wish(page, 1.0, Part::Whole), drawing(2048));
            drawings.receive(&ctx, wish(page, 9.0, DETAIL), drawing(9));
        }
        let request = drawings.need(vec![wish(11, 1.0, Part::Whole)]);
        let request = request.expect("the needs changed");
        let mut pages: Vec<usize> = request.shown.iter().map(|wish| wish.page).collect();
        pages.sort_unstable();
        assert_eq!(pages, [3, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert!(request.shown.iter().all(|wish| wish.part == Part::Whole));
        assert!(drawings.need(vec![wish(11, 1.0, Part::Whole)]).is_none());
    }

    #[test]
    fn a_late_drawing_does_not_replace_the_right_one() {
        let ctx = Context::default();
        let mut drawings = Drawings::default();
        let _ = drawings.need(vec![wish(0, 2.0, Part::Whole)]);
        // Something is better than nothing.
        drawings.receive(&ctx, wish(0, 1.0, Part::Whole), drawing(1));
        assert_eq!(drawings.drawn(0, Slot::Whole).expect("drawn").1, [1, 1]);
        drawings.receive(&ctx, wish(0, 2.0, Part::Whole), drawing(2));
        drawings.receive(&ctx, wish(0, 3.0, Part::Whole), drawing(3));
        assert_eq!(drawings.drawn(0, Slot::Whole).expect("drawn").1, [2, 2]);
        drawings.receive(&ctx, wish(5, 2.0, Part::Whole), drawing(2));
        assert_eq!(drawings.drawn(5, Slot::Whole), None);
    }

    #[test]
    fn each_kind_of_missing_drawing_has_its_name() {
        use Skipped::*;
        let all = [
            Text, Fonts, Images, Shadings, Patterns, Colors, BlendModes, SoftMasks, Rest,
        ];
        let names: BTreeSet<&str> = all.into_iter().map(name).collect();
        assert_eq!(names.len(), all.len());
        assert!(names.iter().all(|name| !name.is_empty()));
    }
}
