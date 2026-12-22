//! The window: a bar with the controls, the thumbnails and the document.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::{
    self, Align, Align2, Area, CentralPanel, Color32, Context, FontId, Frame, Grid, Id, Key,
    Layout as Direction, Margin, Modal, Order, Panel, Pos2, Rect, RichText, Stroke, TextEdit, Ui,
    UiBuilder, Vec2, ViewportCommand,
};

use crate::command::{Command, HELP, command};
use crate::icon::{self, BUTTON, Icon};
use crate::layout::Layout;
use crate::open_file::{ACTUAL_SIZE, OpenFile, THUMBNAILS_WIDTH, Zoom, canvas};
use crate::theme::BAR;
use crate::worker::{Event, Worker};

/// The width of the controls in the middle of the bar.
const MIDDLE: f32 = 316.0;
const PAGE_FIELD: f32 = 56.0;

#[derive(Default)]
pub struct Viewer {
    state: State,
    /// Where the dialog to choose a file leaves it, while it is open.
    dialog: Option<Receiver<Option<PathBuf>>>,
    shows_thumbnails: bool,
    shows_help: bool,
    is_full_screen: bool,
    page_field: PageField,
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Opening(String, Worker),
    Open(Box<OpenFile>),
    Failed(String),
}

/// The number of the page in the bar, which can be changed.
#[derive(Default)]
enum PageField {
    #[default]
    Idle,
    /// It must take the keyboard in the next frame.
    Called,
    Editing(String),
}

impl Viewer {
    pub fn open(&mut self, path: PathBuf, ctx: &Context) {
        let name = path.file_name().unwrap_or(path.as_os_str());
        let name = name.to_string_lossy().into_owned();
        ctx.send_viewport_cmd(ViewportCommand::Title(format!("{name} – ReadIT")));
        let ctx = ctx.clone();
        let worker = Worker::open(path, move || ctx.request_repaint());
        self.state = State::Opening(name, worker);
        self.page_field = PageField::Idle;
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.receive_file(ui.ctx());
        self.receive_events(ui.ctx());
        self.receive_keys(ui);
        if !self.is_full_screen {
            self.show_panels(ui);
        }
        let frame = Frame::new().fill(canvas(ui));
        CentralPanel::no_frame()
            .frame(frame)
            .show(ui, |ui| self.show_document(ui));
        if self.is_full_screen {
            self.show_floating_bar(ui);
        }
        if self.shows_help {
            self.show_help(ui.ctx());
        }
        show_drop_hint(ui);
    }

    /// A file dropped on the window or chosen in the dialog.
    fn receive_file(&mut self, ctx: &Context) {
        let dropped = ctx.input(|input| {
            let files = &input.raw.dropped_files;
            files.first().map(|file| file.path().to_path_buf())
        });
        let chosen = self.dialog.as_ref().map(|dialog| dialog.try_recv());
        if let Some(Ok(_) | Err(TryRecvError::Disconnected)) = chosen {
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

    fn receive_keys(&mut self, ui: &mut Ui) {
        // Arrows and spaces are of the field or button that has the keyboard.
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let pressed = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
        if let Some(command) = command(pressed) {
            self.run(command, ui.ctx());
        }
    }

    fn run(&mut self, command: Command, ctx: &Context) {
        match command {
            Command::Open => {
                if self.dialog.is_none() {
                    self.dialog = Some(choose_file(ctx.clone()));
                }
            }
            Command::ChoosePage => self.page_field = PageField::Called,
            Command::Thumbnails => self.shows_thumbnails = !self.shows_thumbnails,
            Command::FullScreen => self.set_full_screen(!self.is_full_screen, ctx),
            Command::Leave if self.shows_help => self.shows_help = false,
            Command::Leave => self.set_full_screen(false, ctx),
            Command::Help => self.shows_help = !self.shows_help,
            _ => {
                if let State::Open(file) = &mut self.state {
                    file.run(command);
                }
            }
        }
    }

    fn set_full_screen(&mut self, is_full_screen: bool, ctx: &Context) {
        if self.is_full_screen != is_full_screen {
            self.is_full_screen = is_full_screen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(is_full_screen));
        }
    }

    fn show_panels(&mut self, ui: &mut Ui) {
        let fill = ui.visuals().panel_fill;
        let bar = Frame::new()
            .fill(fill)
            .inner_margin(Margin::symmetric(8, 0));
        Panel::top("bar")
            .frame(bar)
            .exact_size(BAR)
            .show(ui, |ui| self.show_bar(ui));
        let State::Open(file) = &mut self.state else {
            return;
        };
        Panel::left("thumbnails")
            .frame(Frame::new().fill(fill))
            .resizable(false)
            .exact_size(THUMBNAILS_WIDTH)
            .show_collapsible(ui, &mut self.shows_thumbnails, |ui| {
                file.show_thumbnails(ui);
            });
    }

    /// In full screen the bar comes when the pointer goes to the top.
    fn show_floating_bar(&mut self, ui: &mut Ui) {
        let screen = ui.ctx().content_rect();
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let is_near = pointer.is_some_and(|pointer| pointer.y < screen.top() + BAR * 1.5);
        if !is_near && matches!(self.page_field, PageField::Idle) {
            return;
        }
        Area::new(Id::unique("floating bar"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .show(ui.ctx(), |ui| {
                let fill = ui.visuals().panel_fill;
                let frame = Frame::new()
                    .fill(fill)
                    .inner_margin(Margin::symmetric(8, 0));
                frame.show(ui, |ui| {
                    ui.set_width(screen.width() - 16.0);
                    ui.set_height(BAR);
                    self.show_bar(ui);
                });
            });
    }

    fn show_bar(&mut self, ui: &mut Ui) {
        let bar = ui.max_rect();
        let is_open = matches!(self.state, State::Open(_));
        let mut asked = None;
        let mut control = |ui: &mut Ui, icon, tip, is_on, command| {
            if icon::button(ui, icon, tip, is_on).clicked() {
                asked = Some(command);
            }
        };
        let row = |left: f32, right: f32, direction: Direction| {
            let area = Rect::from_x_y_ranges(left..=right.max(left), bar.y_range());
            UiBuilder::new().max_rect(area).layout(direction)
        };
        let to_right = Direction::left_to_right(Align::Center);
        let to_left = Direction::right_to_left(Align::Center);
        let left = ui.scope_builder(row(bar.left(), bar.right(), to_right), |ui| {
            if is_open {
                let is_on = self.shows_thumbnails;
                control(
                    ui,
                    Icon::Thumbnails,
                    "Miniaturas (F4)",
                    is_on,
                    Command::Thumbnails,
                );
            }
            control(ui, Icon::Open, "Abrir (Ctrl+O)", false, Command::Open);
        });
        if let State::Open(file) = &mut self.state {
            let start = (bar.center().x - MIDDLE / 2.0).max(left.response.rect.right() + 8.0);
            let page_field = &mut self.page_field;
            ui.scope_builder(row(start, bar.right(), to_right), |ui| {
                control(
                    ui,
                    Icon::Previous,
                    "Página anterior (flecha izquierda)",
                    false,
                    Command::PreviousPage,
                );
                page_field.show(ui, file);
                control(
                    ui,
                    Icon::Next,
                    "Página siguiente (flecha derecha)",
                    false,
                    Command::NextPage,
                );
                ui.add_space(16.0);
                control(ui, Icon::Minus, "Alejar (Ctrl −)", false, Command::ZoomOut);
                let zoom = format!("{:.0} %", file.view.zoom / ACTUAL_SIZE * 100.0);
                let size = Vec2::new(PAGE_FIELD, BUTTON);
                ui.add_sized(size, egui::Label::new(zoom).selectable(false));
                control(ui, Icon::Plus, "Acercar (Ctrl +)", false, Command::ZoomIn);
            });
        }
        let is_full_screen = self.is_full_screen;
        let start = bar.right() - 6.0 * BUTTON;
        ui.scope_builder(row(start, bar.right(), to_left), |ui| {
            control(ui, Icon::Help, "Ayuda (F1)", false, Command::Help);
            let State::Open(file) = &self.state else {
                return;
            };
            let tip = "Pantalla completa (F11)";
            control(
                ui,
                Icon::FullScreen,
                tip,
                is_full_screen,
                Command::FullScreen,
            );
            let is_on = file.zoom == Zoom::FitPage;
            control(
                ui,
                Icon::FitPage,
                "Página entera (Ctrl+0)",
                is_on,
                Command::FitPage,
            );
            let is_on = file.zoom == Zoom::FitWidth;
            control(
                ui,
                Icon::FitWidth,
                "Ajustar al ancho (Ctrl+2)",
                is_on,
                Command::FitWidth,
            );
            if let Some(missing) = file.missing() {
                show_warning(ui, &format!("Sin dibujar todavía: {missing}"));
            }
        });
        if let Some(command) = asked {
            self.run(command, ui.ctx());
        }
    }

    fn show_document(&mut self, ui: &mut Ui) {
        let mut wants_file = false;
        match &mut self.state {
            State::Empty => {
                wants_file = show_welcome(ui, "Arrastra aquí un PDF o elígelo tú");
            }
            State::Failed(problem) => wants_file = show_welcome(ui, problem),
            State::Opening(name, _) => {
                ui.centered_and_justified(|ui| ui.label(format!("Abriendo {name}…")));
            }
            State::Open(file) => file.show(ui),
        }
        if wants_file {
            self.run(Command::Open, ui.ctx());
        }
    }

    fn show_help(&mut self, ctx: &Context) {
        let help = Modal::new(Id::unique("help"));
        let frame = Frame::popup(&ctx.global_style()).inner_margin(Margin::same(22));
        let help = help.frame(frame).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Teclas").size(17.0).strong());
            ui.add_space(8.0);
            let grid = Grid::new("keys").num_columns(2).spacing([24.0, 9.0]);
            grid.show(ui, |ui| {
                for (keys, action) in HELP {
                    ui.label(RichText::new(keys).strong());
                    ui.label(action);
                    ui.end_row();
                }
            });
        });
        if help.should_close() {
            self.shows_help = false;
        }
    }
}

impl PageField {
    /// Shows the current page and goes to the one that is written.
    fn show(&mut self, ui: &mut Ui, file: &mut OpenFile) {
        let count = file.layout.page_count();
        let current = if count == 0 {
            0
        } else {
            file.current_page() + 1
        };
        let mut text = match self {
            PageField::Editing(text) => std::mem::take(text),
            _ => current.to_string(),
        };
        let field = TextEdit::singleline(&mut text)
            .id(Id::unique("page field"))
            .align(Align2::CENTER_CENTER)
            .desired_width(PAGE_FIELD - 8.0);
        let mut output = field.show(ui);
        let response = &output.response.response;
        let is_called = matches!(self, PageField::Called);
        if is_called {
            response.request_focus();
        }
        if is_called || response.gained_focus() {
            // What is written replaces the number.
            let all = egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(text.chars().count()),
            );
            output.state.cursor.set_char_range(Some(all));
            output.state.store(ui.ctx(), response.id);
        }
        *self = if response.lost_focus() {
            let is_accepted = ui.input(|input| input.key_pressed(Key::Enter));
            if let Some(page) = written_page(&text, count).filter(|_| is_accepted) {
                file.go_to_page(page);
            }
            PageField::Idle
        } else if is_called || response.has_focus() {
            PageField::Editing(text)
        } else {
            PageField::Idle
        };
        ui.add(egui::Label::new(format!("/ {count}")).selectable(false));
    }
}

/// The page whose number is `text`, or the nearest one there is.
fn written_page(text: &str, count: usize) -> Option<usize> {
    let number: usize = text.trim().parse().ok()?;
    Some(number.clamp(1, count.max(1)) - 1)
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

/// The window without a document. Whether the user wants to choose one.
fn show_welcome(ui: &mut Ui, text: &str) -> bool {
    let center = ui.max_rect().center();
    let stroke = Stroke::new(2.0, ui.visuals().text_color().gamma_multiply(0.6));
    icon::sheet(ui.painter(), center - Vec2::new(0.0, 76.0), 76.0, stroke);
    let area = Rect::from_center_size(
        center + Vec2::new(0.0, 40.0),
        Vec2::new(ui.available_width().min(460.0), 110.0),
    );
    let content = UiBuilder::new()
        .max_rect(area)
        .layout(Direction::top_down(Align::Center));
    let button = ui.scope_builder(content, |ui| {
        ui.label(RichText::new(text).size(15.0));
        ui.add_space(10.0);
        let accent = ui.visuals().selection.stroke.color;
        let text = RichText::new("Abrir PDF")
            .size(14.0)
            .color(ui.visuals().panel_fill);
        ui.add(
            egui::Button::new(text)
                .fill(accent)
                .min_size(Vec2::new(120.0, 34.0)),
        )
    });
    button.inner.clicked()
}

/// What the document has and is not shown, without calling for attention.
fn show_warning(ui: &mut Ui, text: &str) {
    let size = Vec2::splat(BUTTON);
    let (area, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let stroke = Stroke::new(1.5, ui.visuals().warn_fg_color);
    let icon = Rect::from_center_size(area.center(), Vec2::splat(15.0));
    icon::draw(ui.painter(), Icon::Warning, icon, stroke);
    response.on_hover_text(text);
}

/// Says that a file dragged over the window can be dropped.
fn show_drop_hint(ui: &Ui) {
    if ui.input(|input| input.raw.hovered_files.is_empty()) {
        return;
    }
    let screen = ui.ctx().content_rect();
    let layer = egui::LayerId::new(Order::Foreground, Id::unique("drop"));
    let painter = ui.ctx().layer_painter(layer);
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(140));
    let center: Pos2 = screen.center();
    let font = FontId::proportional(22.0);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        "Suelta para abrir",
        font,
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::GAP;
    use crate::open_file::{MIN_ZOOM, ZOOM_STEP};
    use crate::test_file::TestFile;
    use crate::view::{Part, Slot, Wish};
    use eframe::egui::{Modifiers, PointerButton, RawInput, Shape, epaint::ClippedShape};
    use std::time::{Duration, Instant};

    /// The viewer in a window of 700 × 500 points that nobody sees.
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
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0))),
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

        fn click(&mut self, place: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(place)]);
            for pressed in [true, false] {
                self.frame(vec![egui::Event::PointerButton {
                    pos: place,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }]);
            }
            self.wait(Self::is_drawn);
        }

        /// Every way to fit the pages, without waiting for drawings.
        fn press_zoom_modes(&mut self) {
            for command in [Command::FitPage, Command::FitWidth, Command::ActualSize] {
                let ctx = self.ctx.clone();
                self.viewer.run(command, &ctx);
                self.frame(Vec::new());
            }
        }

        /// The page whose start is at the start of the window.
        fn top_page(&self) -> Option<usize> {
            let file = self.file();
            let top = file.view.offset.y / file.view.zoom + GAP;
            let is_there = |page: &usize| (file.layout.corner(*page).y - top).abs() < 0.1;
            (0..file.layout.page_count()).find(is_there)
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
            let wishes = file.drawings.wishes();
            let is_drawn = |wish: &Wish| {
                let drawn = file.drawings.drawn(wish.page, wish.slot());
                drawn.is_some_and(|(drawn, _)| drawn == *wish)
            };
            !wishes.is_empty() && wishes.iter().all(is_drawn)
        }

        fn text(&self) -> String {
            let texts = self.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            });
            texts.collect::<Vec<_>>().join("|")
        }
    }

    const NONE: Modifiers = Modifiers::NONE;
    const CTRL: Modifiers = Modifiers::COMMAND;

    #[test]
    fn a_file_opens_with_its_first_page_as_wide_as_the_window() {
        let window = Window::drawn(&TestFile::with_pages(5));
        let text = window.text();
        assert!(text.contains("/ 5"), "{text}");
        let file = window.file();
        assert_eq!(file.missing().as_deref(), Some("texto"));
        let width = file.layout.width() * file.view.zoom;
        assert!((680.0..=700.0).contains(&width), "{width}");
        assert_eq!(file.current_page(), 0);
        let (_, [width, _]) = file.drawings.drawn(0, Slot::Whole).expect("drawn");
        assert!((width as f64 - 100.0 * file.view.zoom).abs() <= 1.0);
    }

    #[test]
    fn left_and_right_turn_the_pages() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        for page in [1, 2, 3] {
            window.press(NONE, Key::ArrowRight);
            assert_eq!(window.top_page(), Some(page));
        }
        window.press(NONE, Key::ArrowLeft);
        assert_eq!(window.top_page(), Some(2));
        // From the middle of a page too.
        window.press(NONE, Key::ArrowDown);
        assert_eq!(window.top_page(), None);
        window.press(NONE, Key::ArrowRight);
        assert_eq!(window.top_page(), Some(3));
        for _ in 0..9 {
            window.press(NONE, Key::ArrowRight);
        }
        assert_eq!(window.file().current_page(), 4);
        for _ in 0..9 {
            window.press(NONE, Key::ArrowLeft);
        }
        assert_eq!(window.top_page(), Some(0));
    }

    #[test]
    fn the_keys_move_through_the_document() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(NONE, Key::End);
        assert_eq!(window.file().current_page(), 4);
        let view = window.file().view;
        let bottom = view.offset.y + f64::from(view.size.y);
        let height = window.file().layout.height() * view.zoom;
        assert!((bottom - height).abs() < 0.1, "{bottom} of {height}");
        let y = |window: &Window| (window.file().view.offset.y * 10.0).round() / 10.0;
        window.press(NONE, Key::Home);
        assert_eq!(y(&window), 0.0);
        window.press(NONE, Key::PageDown);
        assert!((350.0..450.0).contains(&y(&window)), "{}", y(&window));
        window.press(NONE, Key::PageUp);
        assert_eq!(y(&window), 0.0);
        window.press(NONE, Key::Space);
        window.press(Modifiers::SHIFT, Key::Space);
        assert_eq!(y(&window), 0.0);
        window.press(NONE, Key::ArrowDown);
        assert_eq!(y(&window), 60.0);
        window.press(NONE, Key::ArrowUp);
        assert_eq!(y(&window), 0.0);
    }

    #[test]
    fn a_page_is_chosen_by_its_number() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        for (written, page) in [("4", 3), ("99", 4), ("0", 0), ("x", 0)] {
            window.press(CTRL, Key::G);
            window.frame(vec![egui::Event::Text(written.into())]);
            window.press(NONE, Key::Enter);
            assert_eq!(window.file().current_page(), page, "{written}");
        }
        // The keyboard is back in the document.
        window.press(NONE, Key::ArrowRight);
        assert_eq!(window.top_page(), Some(1));
    }

    #[test]
    fn zooming_keeps_the_place_and_draws_again() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(NONE, Key::End);
        let (fit, page) = (window.file().view.zoom, window.file().current_page());
        for _ in 0..3 {
            window.press(CTRL, Key::Minus);
        }
        window.press(CTRL, Key::Plus);
        let zoom = window.file().view.zoom;
        assert!((zoom - fit / ZOOM_STEP.powi(2)).abs() < 1e-9, "{zoom}");
        assert_eq!(window.file().current_page(), page);
        assert_eq!(window.file().drawings.wishes()[0].scale, zoom);
        window.press(CTRL, Key::Num2);
        assert_eq!(window.file().view.zoom, fit);
        window.press(CTRL, Key::Num1);
        assert!((window.file().view.zoom - ACTUAL_SIZE).abs() < 1e-9);
        for _ in 0..40 {
            window.press(CTRL, Key::Minus);
        }
        assert_eq!(window.file().view.zoom, MIN_ZOOM);
    }

    #[test]
    fn a_whole_page_fits_in_the_window() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(NONE, Key::ArrowRight);
        window.press(CTRL, Key::Num0);
        assert_eq!(window.top_page(), Some(1));
        let view = window.file().view;
        let height = (200.0 + 2.0 * GAP) * view.zoom;
        assert!((height - f64::from(view.size.y)).abs() < 0.1, "{height}");
        window.press(NONE, Key::ArrowRight);
        assert_eq!(window.top_page(), Some(2));
    }

    #[test]
    fn a_very_enlarged_page_is_drawn_in_parts() {
        let mut window = Window::drawn(&TestFile::with_pages(2));
        for _ in 0..6 {
            window.press(CTRL, Key::Plus);
        }
        let file = window.file();
        let (wish, [width, height]) = file.drawings.drawn(0, Slot::Detail).expect("drawn");
        assert_eq!(wish.scale, file.view.zoom);
        assert!(matches!(wish.part, Part::Detail(_)));
        assert!(width >= 700 && height >= 450, "{width} x {height}");
    }

    #[test]
    fn the_thumbnails_go_to_their_page() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        assert!(window.file().drawings.drawn(2, Slot::Thumbnail).is_none());
        window.press(NONE, Key::F4);
        window.wait(|window| window.file().drawings.drawn(2, Slot::Thumbnail).is_some());
        // They come from the left, little by little.
        window.wait(|window| window.file().view.size.x < 550.0);
        window.click(Pos2::new(THUMBNAILS_WIDTH / 2.0, 300.0));
        assert_eq!(window.top_page(), Some(1));
        // The arrows still turn pages after a click.
        window.press(NONE, Key::ArrowRight);
        assert_eq!(window.top_page(), Some(2));
        window.press(NONE, Key::F4);
        window.wait(|window| window.file().view.size.x > 690.0);
    }

    #[test]
    fn the_buttons_do_what_they_say() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        let y = BAR / 2.0;
        window.click(Pos2::new(8.0 + BUTTON / 2.0, y));
        assert!(window.viewer.shows_thumbnails);
        window.click(Pos2::new(8.0 + BUTTON / 2.0, y));
        window.click(Pos2::new(
            350.0 - MIDDLE / 2.0 + BUTTON * 1.5 + PAGE_FIELD,
            y,
        ));
        window.frame(vec![egui::Event::Text("3".into())]);
        window.press(NONE, Key::Enter);
        window.click(Pos2::new(692.0 - BUTTON / 2.0, y));
        assert!(window.viewer.shows_help);
        window.press(NONE, Key::Escape);
        assert!(!window.viewer.shows_help);
    }

    #[test]
    fn full_screen_shows_only_the_document() {
        let mut window = Window::drawn(&TestFile::with_pages(5));
        window.press(NONE, Key::F11);
        assert_eq!(window.file().view.size.y, 500.0);
        assert!(!window.text().contains("/ 5"), "{}", window.text());
        window.frame(vec![egui::Event::PointerMoved(Pos2::new(300.0, 5.0))]);
        window.wait(|window| window.text().contains("/ 5"));
        window.press(NONE, Key::Escape);
        assert!(window.file().view.size.y < 500.0);
    }

    #[test]
    fn the_help_tells_the_keys() {
        let mut window = Window::drawn(&TestFile::with_pages(1));
        window.press(NONE, Key::F1);
        window.wait(|window| window.text().contains("Página siguiente y anterior"));
        window.press(NONE, Key::F1);
        window.frame(Vec::new());
        assert!(!window.text().contains("Página siguiente"));
    }

    #[test]
    fn the_font_has_every_letter_of_the_help() {
        let window = Window::drawn(&TestFile::with_pages(1));
        for (keys, action) in HELP {
            for text in [keys, action] {
                let has_all = window
                    .ctx
                    .fonts_mut(|fonts| fonts.has_glyphs(&FontId::default(), text));
                assert!(has_all, "{text}");
            }
        }
    }

    #[test]
    fn a_file_that_is_not_a_pdf_says_so() {
        let file = TestFile::new(b"hello, not a pdf");
        let mut window = Window::open(&file);
        window.wait(|window| window.text().contains("No se puede abrir"));
        assert!(window.text().contains("InvalidHeader"), "{}", window.text());
        assert!(window.text().contains("Abrir PDF"));
        let mut empty = Window {
            viewer: Viewer::default(),
            ctx: Context::default(),
            shapes: Vec::new(),
        };
        empty.frame(Vec::new());
        empty.frame(Vec::new());
        assert!(empty.text().contains("Arrastra aquí un PDF"));
    }

    #[test]
    fn a_document_without_pages_opens() {
        let file = TestFile::with_pages(0);
        let mut window = Window::open(&file);
        window.wait(|window| window.text().contains("/ 0"));
        for key in [Key::ArrowRight, Key::ArrowLeft, Key::End, Key::F4] {
            window.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: NONE,
            }]);
        }
        window.press_zoom_modes();
        assert!(window.file().drawings.wishes().is_empty());
    }
}
