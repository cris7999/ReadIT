//! The window: a bar with the controls and the pages below.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Align, Color32, ColorImage, Context, Key, Layout as Direction, Modifiers, Pos2, Rect,
    ScrollArea, TextureHandle, TextureOptions, Ui, Vec2,
};
use readit_render::display_list::Skipped;

use crate::layout::{Layout, Position, zoomed_offset};
use crate::worker::{Drawing, Event, Wish, Worker};

/// Points of the window in a point of the document at 100 %: a point is
/// 1/72 of an inch, and those of the window 1/96.
const ACTUAL_SIZE: f64 = 96.0 / 72.0;
const MIN_ZOOM: f64 = 0.1 * ACTUAL_SIZE;
const MAX_ZOOM: f64 = 16.0 * ACTUAL_SIZE;
const ZOOM_STEP: f64 = 1.25;
/// Most pixels in a side of a visible page; more zoom only stretches it.
const MAX_SIDE: f64 = 8192.0;
/// The same for the pages drawn before they are seen.
const MAX_HIDDEN_SIDE: f64 = 2048.0;

#[derive(Default)]
pub struct Viewer {
    state: State,
    /// Where the dialog to choose a file leaves it, while it is open.
    dialog: Option<Receiver<Option<PathBuf>>>,
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Opening(String, Worker),
    Open(Box<OpenFile>),
    Failed(String),
}

impl Viewer {
    pub fn open(&mut self, path: PathBuf, ctx: &Context) {
        let name = path.file_name().unwrap_or(path.as_os_str());
        let name = name.to_string_lossy().into_owned();
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} – ReadIT")));
        let ctx = ctx.clone();
        let worker = Worker::open(path, move || ctx.request_repaint());
        self.state = State::Opening(name, worker);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.receive_file(ui.ctx());
        self.receive_events(ui.ctx());
        egui::Panel::top("bar").show(ui, |ui| {
            ui.horizontal(|ui| self.show_bar(ui));
        });
        egui::CentralPanel::no_frame().show(ui, |ui| match &mut self.state {
            State::Empty => message(ui, "Arrastra aquí un PDF o pulsa Abrir"),
            State::Opening(name, _) => message(ui, &format!("Abriendo {name}…")),
            State::Failed(problem) => message(ui, problem),
            State::Open(file) => file.show(ui),
        });
    }

    /// A file dropped on the window or chosen in the dialog.
    fn receive_file(&mut self, ctx: &Context) {
        let dropped = ctx.input(|input| {
            let files = &input.raw.dropped_files;
            files.first().map(|file| file.path().to_path_buf())
        });
        let chosen = self.dialog.as_ref().map(|dialog| dialog.try_recv());
        if let Some(Ok(_) | Err(std::sync::mpsc::TryRecvError::Disconnected)) = chosen {
            self.dialog = None;
        }
        let chosen = chosen.and_then(Result::ok).flatten();
        if let Some(path) = dropped.or(chosen) {
            self.open(path, ctx);
        }
    }

    fn receive_events(&mut self, ctx: &Context) {
        if let State::Opening(name, worker) = &self.state {
            match worker.events.try_recv() {
                Ok(Event::Opened(pages)) => {
                    let State::Opening(_, worker) = std::mem::take(&mut self.state) else {
                        return;
                    };
                    self.state = State::Open(Box::new(OpenFile::new(worker, Layout::new(pages))));
                }
                Ok(Event::Failed(problem)) => {
                    self.state = State::Failed(format!("No se puede abrir {name}: {problem}"));
                }
                _ => {}
            }
        }
        if let State::Open(file) = &mut self.state {
            file.receive_drawings(ctx);
        }
    }

    fn show_bar(&mut self, ui: &mut Ui) {
        let shortcut = ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::O));
        if (ui.button("Abrir…").clicked() || shortcut) && self.dialog.is_none() {
            self.dialog = Some(choose_file(ui.ctx().clone()));
        }
        if let State::Open(file) = &mut self.state {
            ui.separator();
            file.show_controls(ui);
        }
    }
}

/// Asks for a file in another thread, so that the window keeps drawing.
fn choose_file(ctx: Context) -> Receiver<Option<PathBuf>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf", "PDF"]);
        // The window may be gone by now.
        let _ = sender.send(dialog.pick_file());
        ctx.request_repaint();
    });
    receiver
}

fn message(ui: &mut Ui, text: &str) {
    ui.centered_and_justified(|ui| ui.label(text));
}

#[derive(Clone, Copy, PartialEq)]
enum Zoom {
    /// The widest page fills the window.
    FitWidth,
    Fixed(f64),
}

struct OpenFile {
    worker: Worker,
    layout: Layout,
    zoom: Zoom,
    /// What was seen in the last frame.
    view: View,
    /// Where to go in the next frame, if not where the user scrolls.
    target: Option<Position>,
    drawings: HashMap<usize, Shown>,
    wishes: Vec<Wish>,
}

/// The part of the document in the window. Offset and size in points of the
/// window, from the left top corner of the content.
#[derive(Clone, Copy)]
struct View {
    offset: Position,
    size: Vec2,
    zoom: f64,
}

/// The last drawing of a page.
enum Shown {
    Page(TextureHandle, Vec<Skipped>),
    Problem(String),
}

impl OpenFile {
    fn new(worker: Worker, layout: Layout) -> Self {
        Self {
            worker,
            layout,
            zoom: Zoom::FitWidth,
            view: View {
                offset: Position { x: 0.0, y: 0.0 },
                size: Vec2::ZERO,
                zoom: ACTUAL_SIZE,
            },
            target: None,
            drawings: HashMap::new(),
            wishes: Vec::new(),
        }
    }

    fn receive_drawings(&mut self, ctx: &Context) {
        for event in self.worker.events.try_iter() {
            let Event::Drawn(wish, result) = event else {
                continue;
            };
            // It may have gone out of sight in the meantime.
            if self.wishes.iter().any(|wished| wished.page == wish.page) {
                let shown = match result {
                    Ok(drawing) => load(ctx, wish.page, drawing),
                    Err(problem) => Shown::Problem(problem),
                };
                self.drawings.insert(wish.page, shown);
            }
        }
    }

    fn current_page(&self) -> usize {
        let middle = self.view.offset.y + f64::from(self.view.size.y) / 2.0;
        self.layout.page_at(middle / self.view.zoom)
    }

    fn show_controls(&mut self, ui: &mut Ui) {
        let count = self.layout.page_count();
        if count > 0 {
            let mut number = self.current_page() + 1;
            let field = egui::DragValue::new(&mut number).range(1..=count);
            if ui.add(field).changed() {
                self.go_to_page(number - 1);
            }
        }
        ui.label(format!("de {count}"));
        ui.separator();
        if ui.button("−").clicked() {
            self.zoom_by(1.0 / ZOOM_STEP, None);
        }
        ui.label(format!("{:.0} %", self.view.zoom / ACTUAL_SIZE * 100.0));
        if ui.button("+").clicked() {
            self.zoom_by(ZOOM_STEP, None);
        }
        let fits = self.zoom == Zoom::FitWidth;
        if ui.selectable_label(fits, "Ajustar al ancho").clicked() {
            self.zoom = Zoom::FitWidth;
        }
        ui.with_layout(Direction::right_to_left(Align::Center), |ui| {
            if let Some(missing) = self.missing() {
                ui.weak(format!("Sin dibujar todavía: {missing}"));
            }
        });
    }

    /// What the pages in sight have and ReadIT cannot draw yet.
    fn missing(&self) -> Option<String> {
        let pages = self.visible_pages();
        let shown = pages.filter_map(|page| self.drawings.get(&page));
        let missing: BTreeSet<Skipped> = shown
            .flat_map(|shown| match shown {
                Shown::Page(_, missing) => missing.as_slice(),
                Shown::Problem(_) => &[],
            })
            .copied()
            .collect();
        let names: Vec<&str> = missing.into_iter().map(name).collect();
        (!names.is_empty()).then(|| names.join(", "))
    }

    fn visible_pages(&self) -> Range<usize> {
        let View { offset, size, zoom } = self.view;
        let bottom = offset.y + f64::from(size.y);
        self.layout.visible(offset.y / zoom, bottom / zoom)
    }

    fn go_to_page(&mut self, page: usize) {
        if page < self.layout.page_count() {
            let top = self.layout.corner(page).y - crate::layout::GAP;
            self.target = Some(Position {
                x: self.view.offset.x,
                y: top * self.view.zoom,
            });
        }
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

    fn show(&mut self, ui: &mut Ui) {
        let window = ui.available_rect_before_wrap();
        self.handle_input(ui, window);
        if self.zoom == Zoom::FitWidth {
            let bar = ui.spacing().scroll.allocated_width();
            let zoom = f64::from(window.width() - bar) / self.layout.width();
            let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
            if zoom != self.view.zoom {
                let top = Position { x: 0.0, y: 0.0 };
                self.change_zoom(zoom, Some(top));
            }
        }
        let mut area = ScrollArea::both().auto_shrink(false);
        if let Some(target) = self.target.take() {
            // Past the end, egui would come back bouncing.
            let end = |length: f64, size: f32| (length * self.view.zoom - f64::from(size)).max(0.0);
            let x = target.x.min(end(self.layout.width(), self.view.size.x));
            let y = target.y.min(end(self.layout.height(), self.view.size.y));
            area = area.scroll_offset(Vec2::new(x as f32, y as f32));
        }
        let output = area.show_viewport(ui, |ui, view| self.show_pages(ui, view));
        self.view.size = output.inner_rect.size();
        self.update_wishes(ui.ctx().pixels_per_point().into());
    }

    fn handle_input(&mut self, ui: &mut Ui, window: Rect) {
        let factor = ui.input(egui::InputState::zoom_delta);
        let pointer = ui.input(|input| input.pointer.hover_pos());
        if factor != 1.0 {
            let fixed = pointer.map(|pointer| pointer - window.min);
            let fixed = fixed.map(|place| Position {
                x: place.x.into(),
                y: place.y.into(),
            });
            self.zoom_by(factor.into(), fixed);
        }
        let pressed = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
        if let Some(command) = command(pressed) {
            self.run(command);
        }
    }

    fn run(&mut self, command: Command) {
        let scroll = |offset: Position, y: f64| Some(Position { x: offset.x, y });
        let View { offset, size, zoom } = self.view;
        let screen = f64::from(size.y) * 0.9;
        match command {
            Command::ZoomIn => self.zoom_by(ZOOM_STEP, None),
            Command::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP, None),
            Command::FitWidth => self.zoom = Zoom::FitWidth,
            Command::Down => self.target = scroll(offset, offset.y + screen),
            Command::Up => self.target = scroll(offset, (offset.y - screen).max(0.0)),
            Command::Start => self.target = scroll(offset, 0.0),
            Command::End => self.target = scroll(offset, self.layout.height() * zoom),
        }
    }

    /// Paints the pages in `view`, in points of the content.
    fn show_pages(&mut self, ui: &mut Ui, view: Rect) {
        let zoom = self.view.zoom;
        let width = (self.layout.width() * zoom).max(view.width().into());
        ui.set_width(width as f32);
        ui.set_height((self.layout.height() * zoom) as f32);
        self.view.offset = Position {
            x: view.min.x.into(),
            y: view.min.y.into(),
        };
        self.view.size = view.size();
        let origin = ui.min_rect().min;
        for page in self.visible_pages() {
            let corner = self.layout.corner(page);
            let (page_width, page_height) = self.layout.page_size(page);
            let left = width / 2.0 + corner.x * zoom;
            let corner = origin + Vec2::new(left as f32, (corner.y * zoom) as f32);
            let size = Vec2::new((page_width * zoom) as f32, (page_height * zoom) as f32);
            paint_page(ui, self.drawings.get(&page), corner, size);
        }
    }

    /// Asks for the pages in sight and then for those around them.
    fn update_wishes(&mut self, pixels_per_point: f64) {
        let visible = self.visible_pages();
        let scale = |page: usize, max_side: f64| {
            let (width, height) = self.layout.page_size(page);
            let max_scale = max_side / width.max(height).max(1.0);
            (self.view.zoom * pixels_per_point).min(max_scale)
        };
        let mut wishes: Vec<Wish> = visible
            .clone()
            .map(|page| Wish {
                page,
                scale: scale(page, MAX_SIDE),
            })
            .collect();
        let after = (visible.end < self.layout.page_count()).then_some(visible.end);
        let around = [after, visible.start.checked_sub(1)];
        wishes.extend(around.into_iter().flatten().map(|page| Wish {
            page,
            scale: scale(page, MAX_HIDDEN_SIDE),
        }));
        if wishes != self.wishes {
            self.drawings
                .retain(|page, _| wishes.iter().any(|wish| wish.page == *page));
            self.worker.wish(wishes.clone());
            self.wishes = wishes;
        }
    }
}

fn load(ctx: &Context, page: usize, drawing: Drawing) -> Shown {
    let image = drawing.image;
    let size = [image.width.into(), image.height.into()];
    let image = ColorImage::from_rgba_premultiplied(size, &image.rgba);
    let texture = ctx.load_texture(format!("page {page}"), image, TextureOptions::LINEAR);
    Shown::Page(texture, drawing.missing)
}

/// Paints a page at `corner`: white until it is drawn, and stretched while it
/// has another zoom.
fn paint_page(ui: &Ui, shown: Option<&Shown>, corner: Pos2, size: Vec2) {
    let pixels_per_point = ui.ctx().pixels_per_point();
    let painter = ui.painter();
    // On whole pixels, so that lines stay sharp.
    let snap = |value: f32| (value * pixels_per_point).round() / pixels_per_point;
    let corner = Pos2::new(snap(corner.x), snap(corner.y));
    let mut area = Rect::from_min_size(corner, size);
    match shown {
        Some(Shown::Page(texture, _)) => {
            let exact = texture.resolution_vec2() / pixels_per_point;
            if (exact - size).abs().max_elem() * pixels_per_point <= 1.0 {
                area = Rect::from_min_size(corner, exact);
            }
            let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(texture.id(), area, whole, Color32::WHITE);
        }
        Some(Shown::Problem(problem)) => {
            painter.rect_filled(area, 0.0, Color32::WHITE);
            painter.text(
                area.center(),
                egui::Align2::CENTER_CENTER,
                format!("No se puede dibujar esta página: {problem}"),
                egui::FontId::default(),
                Color32::DARK_RED,
            );
        }
        None => {
            painter.rect_filled(area, 0.0, Color32::WHITE);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Command {
    ZoomIn,
    ZoomOut,
    FitWidth,
    Down,
    Up,
    Start,
    End,
}

/// The command whose keys were pressed.
fn command(mut pressed: impl FnMut(Modifiers, Key) -> bool) -> Option<Command> {
    [
        (Modifiers::COMMAND, Key::Plus, Command::ZoomIn),
        (Modifiers::COMMAND, Key::Equals, Command::ZoomIn),
        (Modifiers::COMMAND, Key::Minus, Command::ZoomOut),
        (Modifiers::COMMAND, Key::Num0, Command::FitWidth),
        (Modifiers::NONE, Key::PageDown, Command::Down),
        (Modifiers::NONE, Key::Space, Command::Down),
        (Modifiers::NONE, Key::PageUp, Command::Up),
        (Modifiers::NONE, Key::Home, Command::Start),
        (Modifiers::NONE, Key::End, Command::End),
    ]
    .into_iter()
    .find_map(|(modifiers, key, command)| pressed(modifiers, key).then_some(command))
}

fn name(skipped: Skipped) -> &'static str {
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
    use crate::test_file::TestFile;
    use eframe::egui::{Modifiers, RawInput, Shape, epaint::ClippedShape};
    use std::time::{Duration, Instant};

    /// The viewer in a window of 400 × 300 points that nobody sees.
    struct Window {
        viewer: Viewer,
        ctx: Context,
        shapes: Vec<ClippedShape>,
    }

    impl Window {
        fn open(file: &TestFile) -> Self {
            let mut window = Self {
                viewer: Viewer::default(),
                ctx: Context::default(),
                shapes: Vec::new(),
            };
            window.viewer.open(file.path(), &window.ctx);
            window
        }

        /// Opens `file` and waits until the pages in sight are drawn.
        fn drawn(file: &TestFile) -> Self {
            let mut window = Self::open(file);
            window.wait(Self::is_drawn);
            window
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
                events,
                ..RawInput::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.viewer.show(ui));
            output.textures_delta.clear();
            self.shapes = output.shapes;
        }

        fn wait(&mut self, ready: impl Fn(&Self) -> bool) {
            let start = Instant::now();
            loop {
                self.frame(Vec::new());
                if ready(self) {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(20), "{}", self.text());
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Presses a key and lets the window settle.
        fn press(&mut self, modifiers: Modifiers, key: Key) {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            self.wait(Self::is_drawn);
        }

        fn file(&self) -> &OpenFile {
            match &self.viewer.state {
                State::Open(file) => file,
                _ => panic!("not open: {}", self.text()),
            }
        }

        fn is_drawn(&self) -> bool {
            let State::Open(file) = &self.viewer.state else {
                return false;
            };
            let mut pages = file.visible_pages();
            !pages.is_empty() && pages.all(|page| file.drawings.contains_key(&page))
        }

        fn text(&self) -> String {
            let texts = self.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            });
            texts.collect::<Vec<_>>().join("|")
        }
    }

    #[test]
    fn a_file_opens_with_its_first_page_as_wide_as_the_window() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.frame(Vec::new());
        let text = window.text();
        assert!(text.contains("de 5"), "{text}");
        assert!(text.contains("Sin dibujar todavía: texto"), "{text}");
        let file = window.file();
        let width = file.layout.width() * file.view.zoom;
        assert!((380.0..=400.0).contains(&width), "{width}");
        assert_eq!(file.visible_pages(), 0..1);
        let Some(Shown::Page(texture, _)) = file.drawings.get(&0) else {
            panic!("page 1 should be drawn");
        };
        let expected = 100.0 * file.view.zoom as f32;
        assert!((texture.resolution_vec2().x - expected).abs() <= 1.0);
    }

    #[test]
    fn the_keys_move_through_the_document() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(Modifiers::NONE, Key::End);
        assert_eq!(window.file().current_page(), 4);
        let View { offset, size, zoom } = window.file().view;
        let bottom = offset.y + f64::from(size.y);
        let height = window.file().layout.height() * zoom;
        assert!((bottom - height).abs() < 0.1, "{bottom} of {height}");
        assert!(!window.file().drawings.contains_key(&0), "out of sight");
        window.press(Modifiers::NONE, Key::Home);
        assert_eq!(window.file().view.offset.y, 0.0);
        window.press(Modifiers::NONE, Key::PageDown);
        let down = window.file().view.offset.y;
        assert!((200.0..300.0).contains(&down), "{down}");
        window.press(Modifiers::NONE, Key::PageUp);
        assert_eq!(window.file().view.offset.y, 0.0);
    }

    #[test]
    fn zooming_keeps_the_place_and_draws_again() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(Modifiers::NONE, Key::End);
        let (fit, page) = (window.file().view.zoom, window.file().current_page());
        for _ in 0..3 {
            window.press(Modifiers::COMMAND, Key::Minus);
        }
        window.press(Modifiers::COMMAND, Key::Plus);
        let zoom = window.file().view.zoom;
        assert!((zoom - fit / ZOOM_STEP.powi(2)).abs() < 1e-9, "{zoom}");
        assert_eq!(window.file().current_page(), page);
        let scale = |window: &Window| window.file().wishes[0].scale;
        assert_eq!(scale(&window), zoom);
        window.press(Modifiers::COMMAND, Key::Num0);
        assert_eq!(window.file().view.zoom, fit);
        for _ in 0..40 {
            window.press(Modifiers::COMMAND, Key::Minus);
        }
        assert_eq!(window.file().view.zoom, MIN_ZOOM);
    }

    #[test]
    fn a_file_that_is_not_a_pdf_says_so() {
        let file = TestFile::new(b"hello, not a pdf");
        let mut window = Window::open(&file);
        window.wait(|window| window.text().contains("No se puede abrir"));
        assert!(window.text().contains("InvalidHeader"), "{}", window.text());
        let mut empty = Window {
            viewer: Viewer::default(),
            ctx: Context::default(),
            shapes: Vec::new(),
        };
        empty.frame(Vec::new());
        assert!(empty.text().contains("Arrastra aquí un PDF"));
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

    #[test]
    fn a_document_without_pages_opens() {
        let file = TestFile::with_pages(0);
        let mut window = Window::open(&file);
        window.wait(|window| window.text().contains("de 0"));
        window.frame(Vec::new());
        assert!(window.file().wishes.is_empty());
    }
}
