//! An open document: where the user is in it and how it is shown.

mod selecting;
mod side;
mod stamping;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    Color32, Context, CursorIcon, InputState, OpenUrl, Painter, Pos2, Rect, ScrollArea, Sense, Ui,
    Vec2, scroll_area::ScrollSource,
};
use readit_render::page_text::{Area, PageText, Query};

use crate::command::Command;
use crate::drawings::{Drawings, name};
use crate::guide::{Goal, Heading, Spot};
use crate::layout::{GAP, Layout, Position, zoomed_offset};
use crate::search::Search;
use crate::selection::Selection;
use crate::stamp::Stamp;
use crate::theme::{FOUND, FOUND_CURRENT, LINK, PAGE_SHADOW};
use crate::view::{Screen, View, Wish};
use crate::worker::{Event, SearchOrder, Worker};

/// Points of the window in a point of the document at 100 %: a point is
/// 1/72 of an inch, and those of the window 1/96.
pub const ACTUAL_SIZE: f64 = 96.0 / 72.0;
pub const MIN_ZOOM: f64 = 0.1 * ACTUAL_SIZE;
const MAX_ZOOM: f64 = 16.0 * ACTUAL_SIZE;
pub const ZOOM_STEP: f64 = 1.25;
/// How far the up and down keys move, in points of the window.
const LINE: f64 = 60.0;

/// Most places to go back to.
const MAX_HISTORY: usize = 100;
/// What is found stays this far from the sides of the window, in its points:
/// the search box is over the top.
const MARGIN: f64 = 72.0;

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
    /// The place to go to once the zoom is known.
    target_spot: Option<Spot>,
    /// Where the user was before each jump, in points of the document.
    back: Vec<Position>,
    /// Where the user was before going back.
    forward: Vec<Position>,
    outline: Vec<Heading>,
    pub search: Option<Search>,
    pub drawings: Drawings,
    /// Of the pages in sight, once they are read.
    texts: HashMap<usize, Arc<PageText>>,
    pub selection: Option<Selection>,
    /// What the user must know of what was done.
    pub news: Option<String>,
    /// A copy that was signed, to see it.
    pub signed: Option<PathBuf>,
    /// The signature that looks for its place.
    stamp: Option<Stamp>,
    /// Where the pointer was pressed to give it a size.
    stamp_start: Option<Pos2>,
    /// The pointer is choosing text.
    is_selecting: bool,
    /// The thumbnails in sight in this frame.
    thumbnail_wishes: Vec<Wish>,
    /// The page that the thumbnails show as the current one.
    marked_page: Option<usize>,
}

impl OpenFile {
    pub fn new(worker: Worker, layout: Layout) -> Self {
        Self {
            worker,
            thumbnails: side::thumbnails(&layout),
            layout,
            zoom: Zoom::FitWidth,
            view: View {
                offset: Position { x: 0.0, y: 0.0 },
                size: Vec2::ZERO,
                zoom: ACTUAL_SIZE,
            },
            target: None,
            target_spot: None,
            back: Vec::new(),
            forward: Vec::new(),
            outline: Vec::new(),
            search: None,
            drawings: Drawings::default(),
            texts: HashMap::new(),
            selection: None,
            news: None,
            signed: None,
            stamp: None,
            stamp_start: None,
            is_selecting: false,
            thumbnail_wishes: Vec::new(),
            marked_page: None,
        }
    }

    pub fn receive_events(&mut self, ctx: &Context) {
        let mut finds_first = false;
        for event in self.worker.events.try_iter() {
            match event {
                Event::Drawn(wish, result) => self.drawings.receive(ctx, wish, result),
                Event::Outline(outline) => self.outline = outline,
                Event::Read(page, text) => {
                    self.texts.insert(page, text);
                }
                Event::Copied(text) => ctx.copy_text(text),
                Event::Protected(result) => {
                    self.news = Some(match result {
                        Ok(()) => "Copia protegida guardada".into(),
                        Err(problem) => format!("No se ha guardado la copia: {problem}"),
                    });
                }
                Event::Signed(Ok(path)) => self.signed = Some(path),
                Event::Signed(Err(problem)) => {
                    self.news = Some(format!("No se ha podido firmar: {problem}"));
                }
                Event::Searched(id, page, matches) => {
                    if let Some(search) = &mut self.search {
                        finds_first |= search.receive(id, page, matches);
                    }
                }
                // Only while the file opens.
                Event::Opened(_) | Event::Locked { .. } | Event::Failed(_) => {}
            }
        }
        if finds_first {
            self.show_match();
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
            self.target_spot = Some(Spot {
                page,
                x: 0.0,
                y: 0.0,
            });
        }
    }

    /// Goes to a page that may be far, to come back later.
    pub fn jump_to_page(&mut self, page: usize) {
        self.leave();
        self.go_to_page(page);
    }

    /// Goes where a link leads.
    fn follow(&mut self, goal: Goal, ctx: &Context) {
        match goal {
            Goal::Spot(spot) => {
                self.leave();
                self.target_spot = Some(spot);
            }
            Goal::Web(address) => ctx.open_url(OpenUrl::new_tab(address)),
        }
    }

    fn here(&self) -> Position {
        let View { offset, zoom, .. } = self.view;
        Position {
            x: offset.x / zoom,
            y: offset.y / zoom,
        }
    }

    /// Remembers this place, since the user goes to another one.
    fn leave(&mut self) {
        let here = self.here();
        if self.back.last() != Some(&here) {
            self.back.push(here);
        }
        if self.back.len() > MAX_HISTORY {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// Goes to where the user was before a jump, or before coming back.
    fn retrace(&mut self, goes_back: bool) {
        let here = self.here();
        let (from, to) = if goes_back {
            (&mut self.back, &mut self.forward)
        } else {
            (&mut self.forward, &mut self.back)
        };
        if let Some(place) = from.pop() {
            to.push(here);
            let zoom = self.view.zoom;
            self.target = Some(Position {
                x: place.x * zoom,
                y: place.y * zoom,
            });
        }
    }

    /// Saves a copy that needs a password.
    pub fn protect(&mut self, password: String, path: PathBuf) {
        self.news = Some("Guardando la copia protegida…".into());
        self.worker.protect(password, path);
    }

    /// Opens the search, if it is not.
    pub fn open_search(&mut self) {
        if self.search.is_none() {
            self.leave();
            self.search = Some(Search::new(self.current_page()));
        }
    }

    /// Whether there was one to close.
    pub fn close_search(&mut self) -> bool {
        self.worker.search(None);
        self.search.take().is_some()
    }

    /// Searches again, since the text changed.
    pub fn restart_search(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.restart();
        self.worker
            .search(Query::new(&search.text).map(|query| SearchOrder {
                id: search.id,
                query,
                start: search.start,
            }));
    }

    fn choose_match(&mut self, choose: fn(&mut Search)) {
        if let Some(search) = &mut self.search {
            choose(search);
        }
        self.show_match();
    }

    /// Moves so that the match chosen is seen.
    fn show_match(&mut self) {
        let found = self.search.as_ref().and_then(Search::current);
        let Some((page, [first, ..])) = found.map(|(page, found)| (page, found.as_slice())) else {
            return;
        };
        let View { offset, size, zoom } = self.view;
        let corner = self.view.page_corner(&self.layout, page);
        let place = |offset: f64, size: f32, start: f64, from: f32, to: f32| {
            let (from, to) = (start + f64::from(from) * zoom, start + f64::from(to) * zoom);
            let size = f64::from(size);
            let is_seen = from >= offset + MARGIN && to <= offset + size - MARGIN;
            // Above the middle, to see more of what follows.
            if is_seen {
                offset
            } else {
                (from - size * 0.4).max(0.0)
            }
        };
        self.target = Some(Position {
            x: if self.layout.width() * zoom > f64::from(size.x) {
                place(offset.x, size.x, corner.x, first.left, first.right)
            } else {
                offset.x
            },
            y: place(offset.y, size.y, corner.y, first.top, first.bottom),
        });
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
            Command::FirstPage => {
                self.leave();
                self.scroll_to(0.0);
            }
            Command::End => {
                self.leave();
                self.scroll_to(self.layout.height() * zoom);
            }
            Command::Back => self.retrace(true),
            Command::Forward => self.retrace(false),
            Command::Copy => self.copy(),
            Command::SelectAll => self.select_all(),
            Command::NextMatch => self.choose_match(Search::next),
            Command::PreviousMatch => self.choose_match(Search::previous),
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
            | Command::Search
            | Command::Thumbnails
            | Command::Outline
            | Command::FullScreen
            | Command::Protect
            | Command::Sign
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
        if let Some(spot) = self.target_spot.take() {
            self.scroll_to((self.layout.corner(spot.page).y + spot.y - GAP) * self.view.zoom);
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
            self.texts.retain(|page, _| request.has_open(*page));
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
        let place = |page: usize| {
            let corner = self.view.page_corner(&self.layout, page);
            let corner = origin + Vec2::new(corner.x as f32, corner.y as f32);
            let corner = corner.to_vec2();
            let corner = Vec2::new(snap(corner.x), snap(corner.y)).to_pos2();
            let (width, height) = self.layout.page_size(page);
            let size = Vec2::new((width * zoom) as f32, (height * zoom) as f32);
            (page, Rect::from_min_size(corner, size))
        };
        let pages: Vec<(usize, Rect)> = self.view.visible_pages(&self.layout).map(place).collect();
        // Under the links, which take their clicks.
        if self.stamp.is_none() {
            self.select(ui, &pages);
        }
        let mut goal = None;
        for (page, area) in pages.iter().copied() {
            let (corner, size) = (area.min, area.size());
            let painter = ui.painter();
            painter.add(PAGE_SHADOW.as_shape(area, 0.0));
            self.drawings.paint_page(painter, page, corner, size);
            self.drawings.paint_detail(painter, page, corner, zoom);
            self.paint_matches(painter, page, corner);
            self.paint_selection(painter, page, corner);
            if self.stamp.is_none() {
                goal = self.show_link(ui, page, corner).or(goal);
            }
        }
        self.show_stamp(ui, &pages);
        if let Some(goal) = goal {
            self.follow(goal, ui.ctx());
        }
    }

    fn paint_matches(&self, painter: &Painter, page: usize, corner: Pos2) {
        let Some(search) = &self.search else {
            return;
        };
        for (found, is_current) in search.in_page(page) {
            let color = if is_current { FOUND_CURRENT } else { FOUND };
            for area in found {
                let area = placed(area, corner, self.view.zoom).expand(1.0);
                painter.rect_filled(area, 2.0, color);
            }
        }
    }

    /// The link under the pointer; where it leads if it is clicked.
    fn show_link(&self, ui: &Ui, page: usize, corner: Pos2) -> Option<Goal> {
        let links = self.drawings.links(page);
        let pointer = ui.input(|input| input.pointer.latest_pos())?;
        let place = |area: &Area| placed(area, corner, self.view.zoom);
        // The last one is over the others.
        let index = links
            .iter()
            .rposition(|link| place(&link.area).contains(pointer))?;
        let link = &links[index];
        let area = place(&link.area);
        let id = ui.scope_id().with((page, index));
        let response = ui.interact(area, id, Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(area, 2.0, LINK);
        }
        let tip = match &link.goal {
            Goal::Spot(spot) => format!("Ir a la página {}", spot.page + 1),
            Goal::Web(address) => address.clone(),
        };
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        let is_clicked = response.clicked();
        response.on_hover_text(tip);
        is_clicked.then(|| link.goal.clone())
    }
}

/// Where a part of a page is in the window, with the page at `corner`.
fn placed(area: &Area, corner: Pos2, zoom: f64) -> Rect {
    let zoom = zoom as f32;
    Rect::from_min_max(
        corner + Vec2::new(area.left, area.top) * zoom,
        corner + Vec2::new(area.right, area.bottom) * zoom,
    )
}

/// The color behind the pages.
pub fn canvas(ui: &Ui) -> Color32 {
    ui.visuals().extreme_bg_color
}
