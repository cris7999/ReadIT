//! Choosing text with the pointer. Dragging from text chooses it; dragging
//! from anywhere else moves the document.

use eframe::egui::{CursorIcon, Painter, PointerButton, Pos2, Rect, Response, Sense, Ui, Vec2};
use readit_render::page_text::PageText;

use super::{OpenFile, placed};
use crate::command::Command;
use crate::layout::Position;
use crate::selection::{Place, Selection};
use crate::theme::SELECTED;

/// This near to the top or the bottom, choosing moves the document.
const EDGE: f32 = 16.0;
/// How many times in a second it moves what the pointer is past the edge.
const PULL: f32 = 12.0;

impl OpenFile {
    /// Asks for what is chosen, to copy it.
    pub(super) fn copy(&self) {
        if let Some(selection) = self.selection {
            self.worker.copy(selection);
        }
    }

    pub(super) fn select_all(&mut self) {
        let start = Place { page: 0, letter: 0 };
        self.selection = self.layout.page_count().checked_sub(1).map(|page| {
            let letter = usize::MAX;
            Selection::new(start, Place { page, letter })
        });
    }

    /// Whether there was something chosen.
    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    /// Lets the pointer choose in the pages that are in these places.
    pub(super) fn select(&mut self, ui: &Ui, pages: &[(usize, Rect)]) {
        let window = ui.clip_rect();
        let hover = ui.input(|input| input.pointer.hover_pos());
        let hover = hover.filter(|_| ui.rect_contains_pointer(window));
        let is_over = hover.is_some_and(|pointer| self.is_over_text(pointer, pages));
        // What does not sense drags leaves them to the document.
        let sense = if is_over || self.is_selecting {
            Sense::CLICK | Sense::DRAG
        } else {
            Sense::CLICK
        };
        let response = ui.interact(window, ui.scope_id().with("text"), sense);
        if is_over || self.is_selecting {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        self.select_by_clicks(ui, &response, is_over, pages);
        self.select_by_dragging(ui, &response, pages);
        self.show_menu(&response);
    }

    /// Two clicks choose a word, and three a line.
    fn select_by_clicks(
        &mut self,
        ui: &Ui,
        response: &Response,
        is_over: bool,
        pages: &[(usize, Rect)],
    ) {
        let choose = if response.triple_clicked() {
            PageText::line_at
        } else {
            PageText::word_at
        };
        let Some(pointer) = response
            .interact_pointer_pos()
            .filter(|_| response.clicked())
        else {
            return;
        };
        let extends = ui.input(|input| input.modifiers.shift);
        if response.double_clicked() || response.triple_clicked() {
            let place = self.page_at(pointer, pages).filter(|_| is_over);
            self.selection = place.and_then(|(page, x, y)| {
                let letters = choose(self.texts.get(&page)?, x, y);
                Some(Selection::of_page(page, letters))
            });
        } else if let Some(selection) = self.selection.as_mut().filter(|_| extends) {
            let mut selection = *selection;
            if let Some(place) = self.place_at(pointer, pages) {
                selection.reach(place);
            }
            self.selection = Some(selection);
        } else {
            self.selection = None;
        }
    }

    fn select_by_dragging(&mut self, ui: &Ui, response: &Response, pages: &[(usize, Rect)]) {
        if response.drag_started_by(PointerButton::Primary) {
            let start = ui.input(|input| input.pointer.press_origin());
            let start = start.and_then(|start| self.place_at(start, pages));
            self.selection = start.map(|start| Selection::new(start, start));
            self.is_selecting = true;
            // The keys are for the document, and not for a field.
            ui.memory_mut(|memory| {
                if let Some(field) = memory.focused() {
                    memory.surrender_focus(field);
                }
            });
        }
        if !self.is_selecting {
            return;
        }
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let place = pointer.and_then(|pointer| self.place_at(pointer, pages));
        if let (Some(selection), Some(place)) = (&mut self.selection, place) {
            selection.reach(place);
        }
        if ui.input(|input| input.pointer.primary_down()) {
            self.pull(ui, pointer);
        } else {
            self.is_selecting = false;
            self.selection = self.selection.filter(|selection| !selection.is_empty());
        }
    }

    /// Moves the document while the pointer is past the edges of the window.
    fn pull(&mut self, ui: &Ui, pointer: Option<Pos2>) {
        let window = ui.clip_rect().shrink2(Vec2::new(0.0, EDGE));
        let past = pointer.map_or(Vec2::ZERO, |pointer| pointer - window.clamp(pointer));
        if past == Vec2::ZERO {
            return;
        }
        let step = past * PULL * ui.input(|input| input.stable_dt.min(0.1));
        let offset = self.view.offset;
        self.target = Some(Position {
            x: (offset.x + f64::from(step.x)).max(0.0),
            y: (offset.y + f64::from(step.y)).max(0.0),
        });
        ui.ctx().request_repaint();
    }

    fn show_menu(&mut self, response: &Response) {
        let mut asked = None;
        response.context_menu(|ui| {
            for (name, command, is_possible) in [
                ("Copiar", Command::Copy, self.selection.is_some()),
                ("Seleccionar todo", Command::SelectAll, true),
            ] {
                if ui
                    .add_enabled_ui(is_possible, |ui| ui.button(name))
                    .inner
                    .clicked()
                {
                    asked = Some(command);
                }
            }
        });
        if let Some(command) = asked {
            self.run(command);
        }
    }

    pub(super) fn paint_selection(&self, painter: &Painter, page: usize, corner: Pos2) {
        if let (Some(selection), Some(text)) = (&self.selection, self.texts.get(&page)) {
            for area in text.boxes(selection.in_page(page)) {
                painter.rect_filled(placed(&area, corner, self.view.zoom), 0.0, SELECTED);
            }
        }
    }

    fn is_over_text(&self, pointer: Pos2, pages: &[(usize, Rect)]) -> bool {
        let is_over = |(page, x, y)| Some(self.texts.get(&page)?.is_over(x, y));
        self.page_at(pointer, pages).and_then(is_over) == Some(true)
    }

    /// The place between letters nearest to the pointer. Pages without text
    /// have one too, to go on to the next ones.
    fn place_at(&self, pointer: Pos2, pages: &[(usize, Rect)]) -> Option<Place> {
        let (page, x, y) = self.page_at(pointer, pages)?;
        let text = self.texts.get(&page);
        let letter = text.and_then(|text| text.place_at(x, y)).unwrap_or(0);
        Some(Place { page, letter })
    }

    /// The page nearest to the pointer, and where the pointer is in it.
    fn page_at(&self, pointer: Pos2, pages: &[(usize, Rect)]) -> Option<(usize, f32, f32)> {
        let distance = |area: &Rect| (area.top() - pointer.y).max(pointer.y - area.bottom());
        let nearest = pages
            .iter()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)));
        let (page, area) = nearest?;
        let place = (pointer - area.min) / self.view.zoom as f32;
        Some((*page, place.x, place.y))
    }
}

#[cfg(test)]
impl OpenFile {
    pub fn has_text(&self, page: usize) -> bool {
        self.texts.contains_key(&page)
    }

    pub fn chosen_text(&self, page: usize) -> Option<String> {
        let text = self.texts.get(&page)?;
        Some(text.written(self.selection?.in_page(page)).to_string())
    }
}
