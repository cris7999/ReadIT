//! What the panel on the left shows: small pages or the outline.

use eframe::egui::{
    Align, Align2, CursorIcon, FontId, Label, Layout as Direction, Pos2, Rect, RichText,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};

use super::OpenFile;
use crate::guide::{Goal, Heading};
use crate::layout::{GAP, Layout};
use crate::view::{Part, Wish};

/// The largest size of a thumbnail, and the space for its number.
const THUMBNAIL: Vec2 = Vec2::new(112.0, 150.0);
const NUMBER: f64 = 18.0;
/// The height of a line of the outline, and how much each level moves it.
const ROW: f32 = 28.0;
const INDENT: f32 = 14.0;
/// The space for the arrow that shows what is inside.
const ARROW: f32 = 20.0;

/// The places of the thumbnails, each with its number below.
pub(super) fn thumbnails(layout: &Layout) -> Layout {
    let sizes = (0..layout.page_count()).map(|page| {
        let (width, height) = layout.page_size(page);
        let scale = thumbnail_scale(width, height);
        (width * scale, height * scale + NUMBER)
    });
    Layout::new(sizes.collect())
}

impl OpenFile {
    /// Small pages to move through the document.
    pub fn show_thumbnails(&mut self, ui: &mut Ui) {
        let area = ScrollArea::vertical().auto_shrink(false);
        area.show_viewport(ui, |ui, view| self.show_thumbnails_in(ui, view));
    }

    fn show_thumbnails_in(&mut self, ui: &mut Ui, view: Rect) {
        ui.set_width(ui.available_width());
        ui.set_height(self.thumbnails.height() as f32);
        let content = ui.min_rect();
        let current = self.current_page();
        let cell = |page: usize| {
            let (width, height) = self.thumbnails.page_size(page);
            let corner = self.thumbnails.corner(page);
            let corner = Vec2::new(content.width() / 2.0 + corner.x as f32, corner.y as f32);
            Rect::from_min_size(content.min + corner, Vec2::new(width as f32, height as f32))
        };
        if self.marked_page != Some(current) && current < self.thumbnails.page_count() {
            let around = cell(current).expand(GAP as f32);
            ui.scroll_to_rect(around, None);
        }
        let mut chosen = None;
        let visible = self
            .thumbnails
            .visible(view.min.y.into(), view.max.y.into());
        for page in visible.clone() {
            let cell = cell(page);
            let mut sheet = cell;
            sheet.max.y -= NUMBER as f32;
            let response = ui.interact(cell, ui.scope_id().with(page), Sense::click());
            if response.clicked() {
                chosen = Some(page);
            }
            let painter = ui.painter();
            self.drawings.paint_thumbnail(painter, page, sheet);
            let visuals = ui.visuals();
            let is_current = page == current;
            let (outline, color) = if is_current {
                let accent = visuals.selection.stroke.color;
                (Stroke::new(2.0, accent), accent)
            } else if response.hovered() {
                let color = visuals.widgets.hovered.fg_stroke.color;
                (Stroke::new(1.0, color), color)
            } else {
                (visuals.window_stroke, visuals.text_color())
            };
            painter.rect_stroke(sheet, 2.0, outline, StrokeKind::Outside);
            let below = sheet.center_bottom() + Vec2::new(0.0, 5.0);
            let number = (page + 1).to_string();
            let font = FontId::proportional(11.0);
            painter.text(below, Align2::CENTER_TOP, number, font, color);
        }
        self.marked_page = Some(current);
        if let Some(page) = chosen {
            self.jump_to_page(page);
        }
        let pixels_per_point = f64::from(ui.ctx().pixels_per_point());
        self.thumbnail_wishes = visible
            .map(|page| {
                let (width, height) = self.layout.page_size(page);
                Wish {
                    page,
                    scale: thumbnail_scale(width, height) * pixels_per_point,
                    part: Part::Thumbnail,
                }
            })
            .collect();
    }

    /// The headings of the document, to go to them.
    pub fn show_outline(&mut self, ui: &mut Ui) {
        if self.outline.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| ui.weak("Este documento no tiene índice"));
            return;
        }
        let rows = visible_rows(&self.outline);
        let page = self.current_page();
        let is_before = |row: &&usize| match &self.outline[**row].goal {
            Some(Goal::Spot(spot)) => spot.page <= page,
            _ => false,
        };
        let current = rows.iter().rev().find(is_before).copied();
        let mut chosen = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ScrollArea::vertical().auto_shrink(false);
        area.show_rows(ui, ROW, rows.len(), |ui, range| {
            for row in &rows[range] {
                let has_more = has_more(&self.outline, *row);
                let is_current = current == Some(*row);
                if let Some(action) = show_heading(ui, &self.outline[*row], has_more, is_current) {
                    chosen = Some((*row, action));
                }
            }
        });
        match chosen {
            Some((row, Action::Toggle)) => {
                self.outline[row].is_open = !self.outline[row].is_open;
            }
            Some((row, Action::Go)) => {
                if let Some(goal) = self.outline[row].goal.clone() {
                    self.follow(goal, ui.ctx());
                }
            }
            None => {}
        }
    }
}

enum Action {
    Go,
    Toggle,
}

fn has_more(outline: &[Heading], row: usize) -> bool {
    let next = outline.get(row + 1);
    next.is_some_and(|next| next.depth > outline[row].depth)
}

/// The headings that are not inside a closed one.
fn visible_rows(outline: &[Heading]) -> Vec<usize> {
    let mut rows = Vec::new();
    // The depth of the closed heading we are in.
    let mut closed = None;
    for (row, heading) in outline.iter().enumerate() {
        if closed.is_some_and(|depth| heading.depth > depth) {
            continue;
        }
        closed = (!heading.is_open).then_some(heading.depth);
        rows.push(row);
    }
    rows
}

/// A line of the outline; what the user did with it.
fn show_heading(
    ui: &mut Ui,
    heading: &Heading,
    has_more: bool,
    is_current: bool,
) -> Option<Action> {
    let size = Vec2::new(ui.available_width(), ROW);
    let (row, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let visuals = ui.style().interact_selectable(&response, is_current);
    let background = row.shrink2(Vec2::new(6.0, 1.0));
    ui.painter()
        .rect_filled(background, visuals.corner_radius, visuals.weak_bg_fill);
    let color = visuals.fg_stroke.color;
    // Very deep ones would leave no space for the text.
    let left = row.left() + 8.0 + INDENT * heading.depth.min(8) as f32;
    let arrow = Rect::from_min_size(Pos2::new(left, row.top()), Vec2::new(ARROW, ROW));
    if has_more {
        let (x, y) = if heading.is_open {
            (4.0, 2.5)
        } else {
            (2.5, 4.0)
        };
        let center = arrow.center();
        let points = if heading.is_open {
            [(-x, -y), (0.0, y), (x, -y)]
        } else {
            [(-x, -y), (x, 0.0), (-x, y)]
        };
        let points = points.map(|(x, y)| center + Vec2::new(x, y));
        let line = Stroke::new(1.5, color);
        ui.painter().add(Shape::line(points.to_vec(), line));
    }
    let text = Rect::from_min_max(
        Pos2::new(arrow.right() + 2.0, row.top()),
        Pos2::new(row.right() - 12.0, row.bottom()),
    );
    let content = UiBuilder::new()
        .max_rect(text)
        .layout(Direction::left_to_right(Align::Center));
    ui.scope_builder(content, |ui| {
        let title = RichText::new(&heading.title).color(color);
        ui.add(Label::new(title).truncate().selectable(false));
    });
    let pointer = response.interact_pointer_pos()?;
    if !response.clicked() {
        None
    } else if has_more && (pointer.x < text.left() || heading.goal.is_none()) {
        Some(Action::Toggle)
    } else {
        Some(Action::Go)
    }
}

/// How much smaller the thumbnail of a page is.
fn thumbnail_scale(width: f64, height: f64) -> f64 {
    let fit = |most: f32, size: f64| f64::from(most) / size.max(1.0);
    fit(THUMBNAIL.x, width).min(fit(THUMBNAIL.y, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_headings_hide_what_is_inside() {
        let heading = |depth, is_open| Heading {
            title: String::new(),
            goal: None,
            depth,
            is_open,
        };
        let mut outline = vec![
            heading(0, true),
            heading(1, false),
            heading(2, true),
            heading(3, true),
            heading(1, true),
            heading(0, true),
        ];
        assert_eq!(visible_rows(&outline), [0, 1, 4, 5]);
        outline[1].is_open = true;
        assert_eq!(visible_rows(&outline), [0, 1, 2, 3, 4, 5]);
        outline[0].is_open = false;
        assert_eq!(visible_rows(&outline), [0, 5]);
        let more: Vec<bool> = (0..6).map(|row| has_more(&outline, row)).collect();
        assert_eq!(more, [true, true, true, false, false, false]);
    }
}
