//! An open document: where the user is in it and how it is shown.

use eframe::egui::{
    Align2, Color32, Context, CursorIcon, FontId, InputState, Rect, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, Vec2, scroll_area::ScrollSource,
};

use crate::command::Command;
use crate::drawings::{Drawings, name};
use crate::layout::{GAP, Layout, Position, zoomed_offset};
use crate::theme::PAGE_SHADOW;
use crate::view::{Part, Screen, View, Wish};
use crate::worker::{Event, Worker};

/// Points of the window in a point of the document at 100 %: a point is
/// 1/72 of an inch, and those of the window 1/96.
pub const ACTUAL_SIZE: f64 = 96.0 / 72.0;
pub const MIN_ZOOM: f64 = 0.1 * ACTUAL_SIZE;
const MAX_ZOOM: f64 = 16.0 * ACTUAL_SIZE;
pub const ZOOM_STEP: f64 = 1.25;
/// How far the up and down keys move, in points of the window.
const LINE: f64 = 60.0;

/// The largest size of a thumbnail, and the space for its number.
const THUMBNAIL: Vec2 = Vec2::new(112.0, 150.0);
const NUMBER: f64 = 18.0;
/// The width of the panel of thumbnails.
pub const THUMBNAILS_WIDTH: f32 = 152.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Zoom {
    /// The widest page fills the window.
    FitWidth,
    /// The largest page fits in the window.
    FitPage,
    Fixed(f64),
}

pub struct OpenFile {
    worker: Worker,
    pub layout: Layout,
    /// Of the thumbnails, each with its number below.
    thumbnails: Layout,
    pub zoom: Zoom,
    /// What was seen in the last frame.
    pub view: View,
    /// Where to go in the next frame, if not where the user scrolls.
    target: Option<Position>,
    /// The page to go to once the zoom is known.
    target_page: Option<usize>,
    pub drawings: Drawings,
    /// The thumbnails in sight in this frame.
    thumbnail_wishes: Vec<Wish>,
    /// The page that the thumbnails show as the current one.
    marked_page: Option<usize>,
}

impl OpenFile {
    pub fn new(worker: Worker, layout: Layout) -> Self {
        let sizes = (0..layout.page_count()).map(|page| {
            let (width, height) = layout.page_size(page);
            let scale = thumbnail_scale(width, height);
            (width * scale, height * scale + NUMBER)
        });
        Self {
            worker,
            thumbnails: Layout::new(sizes.collect()),
            layout,
            zoom: Zoom::FitWidth,
            view: View {
                offset: Position { x: 0.0, y: 0.0 },
                size: Vec2::ZERO,
                zoom: ACTUAL_SIZE,
            },
            target: None,
            target_page: None,
            drawings: Drawings::default(),
            thumbnail_wishes: Vec::new(),
            marked_page: None,
        }
    }

    pub fn receive_drawings(&mut self, ctx: &Context) {
        for event in self.worker.events.try_iter() {
            if let Event::Drawn(wish, result) = event {
                self.drawings.receive(ctx, wish, result);
            }
        }
    }

    pub fn current_page(&self) -> usize {
        self.view.current_page(&self.layout)
    }

    /// What the pages in sight have and ReadIT cannot draw yet.
    pub fn missing(&self) -> Option<String> {
        let missing = self.drawings.missing(self.view.visible_pages(&self.layout));
        let names: Vec<&str> = missing.into_iter().map(name).collect();
        (!names.is_empty()).then(|| names.join(", "))
    }

    pub fn go_to_page(&mut self, page: usize) {
        if page < self.layout.page_count() {
            self.target_page = Some(page);
        }
    }

    pub fn run(&mut self, command: Command) {
        let View { offset, size, zoom } = self.view;
        let screen = f64::from(size.y) * 0.9;
        let top = offset.y / zoom;
        let middle = top + f64::from(size.y) / 2.0 / zoom;
        match command {
            Command::NextPage => {
                if let Some(page) = self.layout.page_after(top) {
                    self.go_to_page(page);
                }
            }
            Command::PreviousPage => self.go_to_page(self.layout.page_before(top, middle)),
            Command::FirstPage => self.scroll_to(0.0),
            Command::End => self.scroll_to(self.layout.height() * zoom),
            Command::ScreenDown => self.scroll_to(offset.y + screen),
            Command::ScreenUp => self.scroll_to(offset.y - screen),
            Command::LineDown => self.scroll_to(offset.y + LINE),
            Command::LineUp => self.scroll_to(offset.y - LINE),
            Command::ZoomIn => self.zoom_by(ZOOM_STEP, None),
            Command::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP, None),
            Command::ActualSize => self.zoom_by(ACTUAL_SIZE / zoom, None),
            Command::FitWidth => self.zoom = Zoom::FitWidth,
            Command::FitPage => {
                self.zoom = Zoom::FitPage;
                self.go_to_page(self.current_page());
            }
            // These are of the window.
            Command::Open
            | Command::ChoosePage
            | Command::Thumbnails
            | Command::FullScreen
            | Command::Leave
            | Command::Help => {}
        }
    }

    fn scroll_to(&mut self, y: f64) {
        self.target = Some(Position {
            x: self.view.offset.x,
            y: y.max(0.0),
        });
    }

    /// Changes the zoom around `fixed`, a place in the window, or its center.
    fn zoom_by(&mut self, factor: f64, fixed: Option<Position>) {
        let zoom = (self.view.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.zoom = Zoom::Fixed(zoom);
        self.change_zoom(zoom, fixed);
    }

    fn change_zoom(&mut self, zoom: f64, fixed: Option<Position>) {
        let View { offset, size, .. } = self.view;
        let center = Position {
            x: f64::from(size.x) / 2.0,
            y: f64::from(size.y) / 2.0,
        };
        self.target = Some(zoomed_offset(
            self.target.unwrap_or(offset),
            fixed.unwrap_or(center),
            (self.view.zoom, zoom),
            self.layout.width(),
            size.x.into(),
        ));
        self.view.zoom = zoom;
    }

    /// Changes the zoom if the window did and the pages must fit in it.
    fn fit(&mut self, window: Vec2, bar: f32) {
        let width = f64::from(window.x - bar) / self.layout.width();
        let height = f64::from(window.y) / (self.layout.tallest_page() + 2.0 * GAP);
        let zoom = match self.zoom {
            Zoom::FitWidth => width,
            Zoom::FitPage => width.min(height),
            Zoom::Fixed(_) => return,
        };
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom != self.view.zoom {
            self.change_zoom(zoom, Some(Position { x: 0.0, y: 0.0 }));
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let window = ui.available_rect_before_wrap();
        self.zoom_with_pointer(ui, window);
        self.fit(window.size(), ui.spacing().scroll.allocated_width());
        if let Some(page) = self.target_page.take() {
            self.scroll_to((self.layout.corner(page).y - GAP) * self.view.zoom);
        }
        let mut area = ScrollArea::both()
            .auto_shrink(false)
            .scroll_source(ScrollSource::ALL)
            .on_drag_cursor(CursorIcon::Grabbing);
        if let Some(target) = self.target.take() {
            // Past the end, egui would come back bouncing.
            let end = |length: f64, size: f32| (length * self.view.zoom - f64::from(size)).max(0.0);
            let x = target.x.min(end(self.layout.width(), window.width()));
            let y = target.y.min(end(self.layout.height(), window.height()));
            area = area.scroll_offset(Vec2::new(x as f32, y as f32));
        }
        let output = area.show_viewport(ui, |ui, view| self.show_pages(ui, view));
        self.view.size = output.inner_rect.size();
        let screen = Screen {
            pixels_per_point: ui.ctx().pixels_per_point().into(),
            max_side: ui.input(|input| input.max_texture_side) as f64,
        };
        let mut wishes = self.view.wishes(&self.layout, screen);
        wishes.append(&mut self.thumbnail_wishes);
        if let Some(request) = self.drawings.need(wishes) {
            self.worker.ask(request);
        }
    }

    fn zoom_with_pointer(&mut self, ui: &Ui, window: Rect) {
        let factor = ui.input(InputState::zoom_delta);
        if factor == 1.0 {
            return;
        }
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let fixed = pointer.map(|pointer| Position {
            x: (pointer.x - window.min.x).into(),
            y: (pointer.y - window.min.y).into(),
        });
        self.zoom_by(factor.into(), fixed);
    }

    /// Paints the pages in `view`, in points of the content.
    fn show_pages(&mut self, ui: &mut Ui, view: Rect) {
        let zoom = self.view.zoom;
        self.view.size = view.size();
        self.view.offset = Position {
            x: view.min.x.into(),
            y: view.min.y.into(),
        };
        ui.set_width(self.view.content_width(&self.layout) as f32);
        ui.set_height((self.layout.height() * zoom) as f32);
        let origin = ui.min_rect().min;
        let pixels_per_point = ui.ctx().pixels_per_point();
        // On whole pixels, so that lines stay sharp.
        let snap = |value: f32| (value * pixels_per_point).round() / pixels_per_point;
        let painter = ui.painter();
        for page in self.view.visible_pages(&self.layout) {
            let corner = self.view.page_corner(&self.layout, page);
            let corner = origin + Vec2::new(corner.x as f32, corner.y as f32);
            let corner = corner.to_vec2();
            let corner = Vec2::new(snap(corner.x), snap(corner.y)).to_pos2();
            let (width, height) = self.layout.page_size(page);
            let size = Vec2::new((width * zoom) as f32, (height * zoom) as f32);
            let area = Rect::from_min_size(corner, size);
            painter.add(PAGE_SHADOW.as_shape(area, 0.0));
            self.drawings.paint_page(painter, page, corner, size);
            self.drawings.paint_detail(painter, page, corner, zoom);
        }
    }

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
            self.go_to_page(page);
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
}

/// How much smaller the thumbnail of a page is.
fn thumbnail_scale(width: f64, height: f64) -> f64 {
    let fit = |most: f32, size: f64| f64::from(most) / size.max(1.0);
    fit(THUMBNAIL.x, width).min(fit(THUMBNAIL.y, height))
}

/// The color behind the pages.
pub fn canvas(ui: &Ui) -> Color32 {
    ui.visuals().extreme_bg_color
}
