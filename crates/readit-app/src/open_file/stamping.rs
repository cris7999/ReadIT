//! Choosing where a signature goes.

use std::path::PathBuf;

use eframe::egui::{CursorIcon, PointerButton, Pos2, Rect, Sense, Ui, Vec2};
use readit_render::page_text::Area;

use super::{OpenFile, placed};
use crate::stamp::Stamp;

impl OpenFile {
    /// Lets the pointer choose the place of `stamp`.
    pub fn place(&mut self, stamp: Stamp) {
        self.selection = None;
        self.stamp = Some(stamp);
    }

    /// Whether there was a signature without a place, or not saved.
    pub fn drop_stamp(&mut self) -> bool {
        self.stamp.take().is_some()
    }

    pub fn has_stamp(&self) -> bool {
        self.stamp.is_some()
    }

    /// Whether it only waits to be saved.
    pub fn has_placed_stamp(&self) -> bool {
        let stamp = self.stamp.as_ref();
        stamp.is_some_and(|stamp| stamp.place.is_some())
    }

    /// Lets the user choose its place again.
    pub fn lift_stamp(&mut self) {
        if let Some(stamp) = &mut self.stamp {
            stamp.place = None;
        }
    }

    /// Saves a copy with the signature in its place.
    pub fn sign(&mut self, path: PathBuf) {
        if let Some(stamp) = self.stamp.take() {
            self.news = Some("Firmando…".into());
            self.worker.sign(stamp, path);
        }
    }

    /// Shows the signature where the pointer would leave it.
    pub(super) fn show_stamp(&mut self, ui: &Ui, pages: &[(usize, Rect)]) {
        let Some(stamp) = &mut self.stamp else {
            return;
        };
        let window = ui.clip_rect();
        let zoom = self.view.zoom as f32;
        let corner = |page| pages.iter().find(|(number, _)| *number == page);
        if let Some((page, area)) = &stamp.place {
            if let Some((_, page)) = corner(*page) {
                stamp.paint(ui.painter(), placed(area, page.min, self.view.zoom), zoom);
            }
            return;
        }
        let id = ui.scope_id().with("stamp");
        let response = ui.interact(window, id, Sense::CLICK | Sense::DRAG);
        let (pointer, start, is_down) = ui.input(|input| {
            let pointer = &input.pointer;
            let start = pointer.press_origin();
            (pointer.latest_pos(), start, pointer.primary_down())
        });
        let is_dragged = response.dragged_by(PointerButton::Primary);
        let is_left = response.drag_stopped_by(PointerButton::Primary) || response.clicked();
        if is_dragged && is_down && self.stamp_start.is_none() {
            self.stamp_start = start;
        }
        let Some(pointer) = pointer.filter(|pointer| window.contains(*pointer) || is_left) else {
            return;
        };
        let from = self.stamp_start.unwrap_or(pointer);
        if is_left {
            self.stamp_start = None;
        }
        let Some((page, whole)) = pages.iter().find(|(_, area)| area.contains(from)) else {
            return;
        };
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let inside = |place: Pos2| -> Vec2 { (place - whole.min) / zoom };
        let area: Area = stamp.area(whole.size() / zoom, inside(from), inside(pointer));
        stamp.paint(ui.painter(), placed(&area, whole.min, self.view.zoom), zoom);
        if is_left {
            stamp.place = Some((*page, area));
        }
    }
}
