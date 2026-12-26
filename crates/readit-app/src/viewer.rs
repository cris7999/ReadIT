//! The window: a bar with the controls, the thumbnails and the document.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui::{
    self, Align, Align2, Area, Button, CentralPanel, Color32, Context, FontId, Frame, Grid, Id,
    Key, Layout as Direction, Margin, Modal, Modifiers, Order, Panel, Popup, Pos2, Rect, RichText,
    Stroke, TextEdit, Ui, UiBuilder, Vec2, ViewportCommand,
};

use crate::command::{Command, HELP, command};
use crate::dialogs::{Answer, Lock, Notice, Protect, centered, main_button};
use crate::icon::{self, BUTTON, Icon};
use crate::layout::Layout;
use crate::open_file::{ACTUAL_SIZE, OpenFile, Zoom, canvas};
use crate::search::Search;
use crate::signing::{self, Ink, Signing};
use crate::theme::BAR;
use crate::waiting::in_a_thread;
use crate::worker::{Event, Worker};

/// The width of the controls in the middle of the bar.
const MIDDLE: f32 = 316.0;
const PAGE_FIELD: f32 = 56.0;

#[derive(Default)]
pub struct Viewer {
    state: State,
    /// Where the dialog to choose a file leaves it, while it is open.
    dialog: Option<Receiver<Option<PathBuf>>>,
    /// The file in the window.
    path: PathBuf,
    protect: Option<Protect>,
    signing: Option<Signing>,
    /// What the user drew to sign, for the next time.
    ink: Ink,
    /// The copy, and the dialog to choose where to save it.
    saving: Option<(Copy, Receiver<Option<PathBuf>>)>,
    copy_dialog: CopyDialog,
    /// The page to show when the file opens.
    first_page: Option<usize>,
    notice: Option<Notice>,
    shows_side: bool,
    side: Side,
    /// The field to search must take the keyboard in the next frame.
    calls_search: bool,
    shows_help: bool,
    is_full_screen: bool,
    page_field: PageField,
}

/// What a copy of the file has that the file does not.
enum Copy {
    /// This password.
    Protected(String),
    /// The signature that is in its place.
    Signed,
}

/// Asks where to save a copy of a file, which adds a word to its name.
struct CopyDialog(fn(&Path, &str, Context) -> Receiver<Option<PathBuf>>);

impl Default for CopyDialog {
    fn default() -> Self {
        Self(choose_copy)
    }
}

/// What the panel on the left shows.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Side {
    #[default]
    Thumbnails,
    Outline,
}

impl Side {
    fn width(self) -> f32 {
        match self {
            Side::Thumbnails => 176.0,
            Side::Outline => 270.0,
        }
    }

    fn command(self) -> Command {
        match self {
            Side::Thumbnails => Command::Thumbnails,
            Side::Outline => Command::Outline,
        }
    }
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Opening(String, Worker),
    /// It needs a password.
    Locked(String, Worker, Lock),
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
        self.path.clone_from(&path);
        let worker = Worker::open(path, move || ctx.request_repaint());
        self.state = State::Opening(name, worker);
        // They were about the file that is gone.
        self.protect = None;
        self.signing = None;
        self.saving = None;
        self.first_page = None;
        self.page_field = PageField::Idle;
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.receive_file(ui.ctx());
        self.receive_copy();
        self.receive_events(ui.ctx());
        self.receive_keys(ui);
        if !self.is_full_screen {
            self.show_panels(ui);
        }
        let frame = Frame::new().fill(canvas(ui));
        let document = CentralPanel::no_frame()
            .frame(frame)
            .show(ui, |ui| self.show_document(ui));
        self.show_search(ui, document.response.rect);
        if self.is_full_screen {
            self.show_floating_bar(ui);
        }
        if self.shows_help {
            self.show_help(ui.ctx());
        }
        self.show_protect(ui.ctx());
        self.show_signing(ui.ctx());
        self.save_signed(ui.ctx());
        self.show_notice(ui.ctx(), document.response.rect);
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
        self.state = match std::mem::take(&mut self.state) {
            State::Opening(name, worker) => match worker.events.try_recv() {
                Ok(Event::Opened(pages)) => {
                    let mut file = OpenFile::new(worker, Layout::new(pages));
                    if let Some(page) = self.first_page.take() {
                        file.go_to_page(page);
                    }
                    State::Open(Box::new(file))
                }
                Ok(Event::Locked { is_retry }) => {
                    let mut lock = Lock::default();
                    if is_retry {
                        lock.reject();
                    }
                    State::Locked(name, worker, lock)
                }
                Ok(Event::Failed(problem)) => {
                    State::Failed(format!("No se puede abrir {name}: {problem}"))
                }
                _ => State::Opening(name, worker),
            },
            state => state,
        };
        if let State::Open(file) = &mut self.state {
            file.receive_events(ctx);
            if let Some(path) = file.signed.take() {
                let page = file.current_page();
                self.open(path, ctx);
                self.first_page = Some(page);
                self.notice = Some(Notice::new("Copia firmada guardada".into()));
            }
        }
    }

    fn receive_keys(&mut self, ui: &mut Ui) {
        let has_keyboard = !ui.ctx().egui_wants_keyboard_input();
        let pressed = |modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
        let command = command(has_keyboard, pressed);
        let copies = ui.input(|input| input.events.contains(&egui::Event::Copy));
        let copy = (has_keyboard && copies).then_some(Command::Copy);
        if let Some(command) = command.or(copy) {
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
            Command::Thumbnails => self.toggle_side(Side::Thumbnails),
            Command::Outline => self.toggle_side(Side::Outline),
            Command::Search => self.open_search(),
            Command::FullScreen => self.set_full_screen(!self.is_full_screen, ctx),
            Command::Protect => {
                if matches!(self.state, State::Open(_)) {
                    self.protect = Some(Protect::default());
                }
            }
            Command::Sign => {
                if let State::Open(file) = &mut self.state {
                    file.drop_stamp();
                    self.signing = Some(Signing::new(self.ink.clone()));
                }
            }
            Command::Leave => self.leave(ctx),
            Command::Help => self.shows_help = !self.shows_help,
            _ => {
                if let State::Open(file) = &mut self.state {
                    file.run(command);
                }
            }
        }
    }

    /// Closes what was opened last, one thing each time.
    fn leave(&mut self, ctx: &Context) {
        if self.shows_help {
            self.shows_help = false;
        } else if self.protect.is_some() {
            self.protect = None;
        } else if self.signing.is_some() {
            self.signing = None;
        } else if !self.drop_stamp() && !self.close_search() && !self.clear_selection() {
            self.set_full_screen(false, ctx);
        }
    }

    fn toggle_side(&mut self, side: Side) {
        self.shows_side = !self.shows_side || self.side != side;
        self.side = side;
    }

    fn open_search(&mut self) {
        if let State::Open(file) = &mut self.state {
            file.open_search();
            self.calls_search = true;
        }
    }

    /// Whether there was one to close.
    fn close_search(&mut self) -> bool {
        match &mut self.state {
            State::Open(file) => file.close_search(),
            _ => false,
        }
    }

    /// Whether there was something chosen.
    fn clear_selection(&mut self) -> bool {
        match &mut self.state {
            State::Open(file) => file.clear_selection(),
            _ => false,
        }
    }

    /// Whether there was a signature without saving.
    fn drop_stamp(&mut self) -> bool {
        match &mut self.state {
            State::Open(file) => file.drop_stamp(),
            _ => false,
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
        let side = &mut self.side;
        Panel::left("side")
            .frame(Frame::new().fill(fill))
            .resizable(false)
            .exact_size(side.width())
            .show_collapsible(ui, &mut self.shows_side, |ui| {
                show_tabs(ui, side);
                match side {
                    Side::Thumbnails => file.show_thumbnails(ui),
                    Side::Outline => file.show_outline(ui),
                }
            });
    }

    /// The search goes over the document, so that it does not move.
    fn show_search(&mut self, ui: &Ui, document: Rect) {
        let State::Open(file) = &mut self.state else {
            return;
        };
        let pages = file.layout.page_count();
        let Some(search) = &mut file.search else {
            return;
        };
        let is_called = std::mem::take(&mut self.calls_search);
        let area = Area::new(Id::unique("search"))
            .order(Order::Middle)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(document.right_top() + Vec2::new(-16.0, 12.0));
        let shown = area.show(ui.ctx(), |ui| {
            let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(8, 5));
            let row = |ui: &mut Ui| show_search_box(ui, search, pages, is_called);
            frame.show(ui, |ui| ui.horizontal(row).inner).inner
        });
        let (is_new, asked) = shown.inner;
        if is_new {
            file.restart_search();
        }
        if let Some(command) = asked {
            self.run(command, ui.ctx());
        }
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
        let row = |left: f32, direction: Direction| {
            let area = Rect::from_x_y_ranges(left..=bar.right(), bar.y_range());
            UiBuilder::new().max_rect(area).layout(direction)
        };
        let to_right = Direction::left_to_right(Align::Center);
        let to_left = Direction::right_to_left(Align::Center);
        let left = ui.scope_builder(row(bar.left(), to_right), |ui| self.show_left(ui));
        let right = ui.scope_builder(row(bar.left(), to_left), |ui| self.show_right(ui));
        // In the center, if there is space.
        let end = right.response.rect.left() - MIDDLE - 8.0;
        let start = (bar.center().x - MIDDLE / 2.0).min(end);
        let start = start.max(left.response.rect.right() + 8.0);
        let middle = ui.scope_builder(row(start, to_right), |ui| self.show_middle(ui));
        let asked = left.inner.or(middle.inner).or(right.inner);
        if let Some(command) = asked {
            self.run(command, ui.ctx());
        }
    }

    /// The panel and the file.
    fn show_left(&self, ui: &mut Ui) -> Option<Command> {
        let State::Open(file) = &self.state else {
            return control(ui, Command::Open, false);
        };
        let side = control(ui, self.side.command(), self.shows_side);
        let open = control(ui, Command::Open, false);
        let back = file
            .can_go_back()
            .then(|| control(ui, Command::Back, false))
            .flatten();
        side.or(open).or(back)
    }

    /// The page and the zoom.
    fn show_middle(&mut self, ui: &mut Ui) -> Option<Command> {
        let State::Open(file) = &mut self.state else {
            return None;
        };
        let previous = control(ui, Command::PreviousPage, false);
        self.page_field.show(ui, file);
        let next = control(ui, Command::NextPage, false);
        ui.add_space(16.0);
        let out = control(ui, Command::ZoomOut, false);
        let zoom = format!("{:.0} %", file.view.zoom / ACTUAL_SIZE * 100.0);
        let size = Vec2::new(PAGE_FIELD, BUTTON);
        ui.add_sized(size, egui::Label::new(zoom).selectable(false));
        let closer = control(ui, Command::ZoomIn, false);
        previous.or(next).or(out).or(closer)
    }

    /// How to see the document, from the right.
    fn show_right(&self, ui: &mut Ui) -> Option<Command> {
        let menu = show_menu(ui, matches!(self.state, State::Open(_)));
        let State::Open(file) = &self.state else {
            return menu;
        };
        let asked = [
            (Command::FullScreen, self.is_full_screen),
            (Command::FitPage, file.zoom == Zoom::FitPage),
            (Command::FitWidth, file.zoom == Zoom::FitWidth),
            (Command::Search, file.search.is_some()),
        ]
        .map(|(command, is_on)| control(ui, command, is_on));
        if let Some(missing) = file.missing() {
            show_warning(ui, &format!("Sin dibujar todavía: {missing}"));
        }
        asked.into_iter().flatten().next().or(menu)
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
            State::Locked(name, _, lock) => {
                if let Some(password) = lock.show(ui, name) {
                    self.unlock(password);
                }
            }
            State::Open(file) => file.show(ui),
        }
        if wants_file {
            self.run(Command::Open, ui.ctx());
        }
    }

    fn unlock(&mut self, password: String) {
        self.state = match std::mem::take(&mut self.state) {
            State::Locked(name, worker, _) => {
                worker.unlock(password);
                State::Opening(name, worker)
            }
            state => state,
        };
    }

    /// Asks for the password of a copy, and then where to save it.
    fn show_protect(&mut self, ctx: &Context) {
        let answer = self.protect.as_mut().and_then(|protect| protect.show(ctx));
        let Some(answer) = answer else {
            return;
        };
        self.protect = None;
        if let Answer::Password(password) = answer {
            self.save_copy(Copy::Protected(password), "protegido", ctx);
        }
    }

    fn save_copy(&mut self, copy: Copy, word: &str, ctx: &Context) {
        let CopyDialog(ask) = self.copy_dialog;
        self.saving = Some((copy, ask(&self.path, word, ctx.clone())));
    }

    /// Asks how to sign, and then where in the page.
    fn show_signing(&mut self, ctx: &Context) {
        let answer = self.signing.as_mut().and_then(|signing| signing.show(ctx));
        let Some(answer) = answer else {
            return;
        };
        self.signing = None;
        if let (signing::Answer::Place(stamp, ink), State::Open(file)) = (answer, &mut self.state) {
            self.ink = ink;
            file.place(*stamp);
        }
    }

    /// Asks where to save the copy once the signature is in its place, and
    /// says how to put it there until then.
    fn save_signed(&mut self, ctx: &Context) {
        let State::Open(file) = &self.state else {
            return;
        };
        if file.has_placed_stamp() {
            if self.saving.is_none() {
                self.save_copy(Copy::Signed, "firmado", ctx);
            }
        } else if file.has_stamp() {
            show_hint(
                ctx,
                "Haz clic donde quieras la firma, o arrastra para darle tamaño. Esc cancela.",
            );
        }
    }

    /// Saves the copy once its place is chosen.
    fn receive_copy(&mut self) {
        let Some((copy, dialog)) = self.saving.take() else {
            return;
        };
        match (dialog.try_recv(), &mut self.state) {
            (Ok(Some(path)), State::Open(file)) => match copy {
                Copy::Protected(password) => file.protect(password, path),
                Copy::Signed => file.sign(path),
            },
            (Err(TryRecvError::Empty), _) => self.saving = Some((copy, dialog)),
            // The user does not want it any more, or in another place.
            (_, State::Open(file)) => file.lift_stamp(),
            _ => {}
        }
    }

    fn show_notice(&mut self, ctx: &Context, window: Rect) {
        if let State::Open(file) = &mut self.state
            && let Some(news) = file.news.take()
        {
            self.notice = Some(Notice::new(news));
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| notice.show(ctx, window))
        {
            self.notice = None;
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

/// The button of `command`, which is asked if it is clicked.
fn control(ui: &mut Ui, command: Command, is_on: bool) -> Option<Command> {
    let (icon, tip) = match command {
        Command::Open => (Icon::Open, "Abrir (Ctrl+O)"),
        Command::Thumbnails | Command::Outline => {
            (Icon::Thumbnails, "Miniaturas e índice (F4 y F5)")
        }
        Command::Back => (Icon::Back, "Volver a donde estabas (Alt+Izquierda)"),
        Command::PreviousPage => (Icon::Previous, "Página anterior (Izquierda)"),
        Command::NextPage => (Icon::Next, "Página siguiente (Derecha)"),
        Command::ZoomOut => (Icon::Minus, "Alejar (Ctrl −)"),
        Command::ZoomIn => (Icon::Plus, "Acercar (Ctrl +)"),
        Command::Search => (Icon::Search, "Buscar (Ctrl+F)"),
        Command::PreviousMatch => (Icon::Up, "Anterior (Mayús+F3)"),
        Command::NextMatch => (Icon::Down, "Siguiente (F3)"),
        Command::Leave => (Icon::Close, "Cerrar (Esc)"),
        Command::FitWidth => (Icon::FitWidth, "Ajustar al ancho (Ctrl+2)"),
        Command::FitPage => (Icon::FitPage, "Página entera (Ctrl+0)"),
        Command::FullScreen => (Icon::FullScreen, "Pantalla completa (F11)"),
        _ => (Icon::Menu, "Más opciones"),
    };
    icon::button(ui, icon, tip, is_on)
        .clicked()
        .then_some(command)
}

/// What is used less, in a menu. What the user chose.
fn show_menu(ui: &mut Ui, has_file: bool) -> Option<Command> {
    let button = icon::button(ui, Icon::Menu, "Más opciones", false);
    let menu = Popup::menu(&button).show(|ui| {
        ui.set_min_width(230.0);
        let item = |ui: &mut Ui, text: &str, keys: &str, command: Command, is_possible: bool| {
            let button = Button::new(text).shortcut_text(keys);
            let is_chosen = ui.add_enabled(is_possible, button).clicked();
            is_chosen.then_some(command)
        };
        let open = item(ui, "Abrir…", "Ctrl+O", Command::Open, true);
        let protect = item(
            ui,
            "Proteger con contraseña…",
            "",
            Command::Protect,
            has_file,
        );
        let sign = item(ui, "Firmar…", "", Command::Sign, has_file);
        ui.separator();
        let help = item(ui, "Teclas", "F1", Command::Help, true);
        open.or(protect).or(sign).or(help)
    });
    menu.and_then(|menu| menu.inner)
}

/// Lets the user choose what the panel shows.
fn show_tabs(ui: &mut Ui, side: &mut Side) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.selectable_value(side, Side::Thumbnails, "Páginas");
        ui.selectable_value(side, Side::Outline, "Índice");
    });
    ui.add_space(4.0);
}

/// The field, how many matches there are and the buttons. Whether the text
/// changed, and what was asked.
fn show_search_box(
    ui: &mut Ui,
    search: &mut Search,
    pages: usize,
    is_called: bool,
) -> (bool, Option<Command>) {
    let field = TextEdit::singleline(&mut search.text)
        .id(Id::unique("search field"))
        .hint_text("Buscar")
        .frame(Frame::NONE)
        .desired_width(190.0)
        .min_size(Vec2::new(0.0, BUTTON))
        .align(Align2::LEFT_CENTER)
        // It keeps the keyboard, to go on to the next match.
        .return_key(None);
    let mut output = field.show(ui);
    let response = output.response.response.clone();
    if is_called {
        response.request_focus();
        select_all(ui, &mut output, &search.text);
    }
    let is_new = response.changed();
    let has_keyboard = response.has_focus() || response.lost_focus();
    let keys = [
        (Modifiers::NONE, Key::Escape, Command::Leave),
        (Modifiers::SHIFT, Key::Enter, Command::PreviousMatch),
        (Modifiers::NONE, Key::Enter, Command::NextMatch),
    ];
    let asked = keys.into_iter().find_map(|(modifiers, key, command)| {
        let is_asked = has_keyboard && ui.input_mut(|input| input.consume_key(modifiers, key));
        is_asked.then_some(command)
    });
    let status = egui::Label::new(search_status(search, pages)).selectable(false);
    ui.add_sized(Vec2::new(96.0, BUTTON), status);
    let buttons = [Command::PreviousMatch, Command::NextMatch, Command::Leave]
        .map(|command| control(ui, command, false));
    (is_new, asked.or(buttons.into_iter().flatten().next()))
}

/// How the search goes, in a document with `pages`.
fn search_status(search: &Search, pages: usize) -> String {
    if search.text.trim().is_empty() {
        return String::new();
    }
    let is_done = search.pages_read() >= pages;
    match (search.position(), search.count()) {
        (Some(position), count) if is_done => format!("{position} de {count}"),
        (Some(position), count) => format!("{position} de {count}…"),
        (None, _) if is_done => "Sin resultados".into(),
        (None, _) => "Buscando…".into(),
    }
}

/// Selects what a field has, to replace it by writing.
fn select_all(ui: &Ui, output: &mut egui::text_edit::TextEditOutput, text: &str) {
    let start = egui::text::CCursor::new(0);
    let end = egui::text::CCursor::new(text.chars().count());
    let all = egui::text::CCursorRange::two(start, end);
    output.state.cursor.set_char_range(Some(all));
    let id = output.response.response.id;
    output.state.clone().store(ui.ctx(), id);
}

impl PageField {
    /// Shows the current page and goes to the one that is written.
    fn show(&mut self, ui: &mut Ui, file: &mut OpenFile) {
        let count = file.layout.page_count();
        let current = (file.current_page() + 1).min(count);
        let mut text = match self {
            PageField::Editing(text) => std::mem::take(text),
            _ => current.to_string(),
        };
        let field = TextEdit::singleline(&mut text)
            .id(Id::unique("page field"))
            .align(Align2::CENTER_CENTER)
            .desired_width(PAGE_FIELD - 8.0);
        let mut output = field.show(ui);
        let response = output.response.response.clone();
        let is_called = matches!(self, PageField::Called);
        if is_called {
            response.request_focus();
        }
        if is_called || response.gained_focus() {
            // What is written replaces the number.
            select_all(ui, &mut output, &text);
        }
        *self = if response.lost_focus() {
            let is_accepted = ui.input(|input| input.key_pressed(Key::Enter));
            if let Some(page) = written_page(&text, count).filter(|_| is_accepted) {
                file.jump_to_page(page);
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

fn choose_file(ctx: Context) -> Receiver<Option<PathBuf>> {
    let dialog = rfd::FileDialog::new().add_filter("PDF", &["pdf", "PDF"]);
    in_a_thread(ctx, || dialog.pick_file())
}

/// Asks where to save a copy of `original`, with `word` after its name.
fn choose_copy(original: &Path, word: &str, ctx: Context) -> Receiver<Option<PathBuf>> {
    let name = original.file_stem().unwrap_or_default().to_string_lossy();
    let mut dialog = rfd::FileDialog::new()
        .add_filter("PDF", &["pdf", "PDF"])
        .set_file_name(format!("{name} {word}.pdf"));
    if let Some(folder) = original.parent() {
        dialog = dialog.set_directory(folder);
    }
    in_a_thread(ctx, move || {
        let path = dialog.save_file()?;
        let has_extension = path.extension().is_some();
        Some(if has_extension {
            path
        } else {
            path.with_extension("pdf")
        })
    })
}

/// Some words at the top, while the pointer has something to do.
fn show_hint(ctx: &Context, text: &str) {
    let place = ctx.content_rect().center_top() + Vec2::new(0.0, BAR + 12.0);
    Area::new(Id::unique("hint"))
        .order(Order::Foreground)
        .interactable(false)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(place)
        .show(ctx, |ui| {
            let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 10));
            frame.show(ui, |ui| ui.add(egui::Label::new(text).selectable(false)));
        });
}

/// The window without a document. Whether the user wants to choose one.
fn show_welcome(ui: &mut Ui, text: &str) -> bool {
    centered(ui, 110.0, |ui| {
        ui.label(RichText::new(text).size(15.0));
        ui.add_space(10.0);
        main_button(ui, "Abrir PDF").clicked()
    })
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
    use crate::open_file::{ACTUAL_SIZE, MIN_ZOOM, ZOOM_STEP};
    use crate::test_file::TestFile;
    use crate::view::{Part, Slot, Wish};
    use eframe::egui::{PointerButton, RawInput, Shape, epaint::ClippedShape};
    use readit_core::object::{Name, Object};
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    /// The viewer in a window that nobody sees.
    struct Window {
        size: Vec2,
        /// Most pixels of a side of a drawing, if it is not what egui says.
        max_side: Option<usize>,
        viewer: Viewer,
        ctx: Context,
        shapes: Vec<ClippedShape>,
        /// The last text that was copied.
        copied: Option<String>,
    }

    impl Window {
        fn open(file: &TestFile) -> Self {
            Self::open_path(file.path(), Vec2::new(700.0, 500.0))
        }

        fn open_path(path: PathBuf, size: Vec2) -> Self {
            let mut window = Self {
                size,
                max_side: None,
                viewer: Viewer::default(),
                ctx: Context::default(),
                shapes: Vec::new(),
                copied: None,
            };
            window.viewer.open(path, &window.ctx);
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
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                max_texture_side: self.max_side,
                events,
                ..RawInput::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| self.viewer.show(ui));
            output.textures_delta.clear();
            for command in output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    self.copied = Some(text);
                }
            }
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

        /// How many milliseconds pass until all in sight is drawn, after going
        /// to a page.
        fn time_to_go(&mut self, page: usize) -> f64 {
            self.time_after(|viewer, _| {
                if let State::Open(file) = &mut viewer.state {
                    file.go_to_page(page);
                }
            })
        }

        /// The same after a change of what is in sight.
        fn time_after(&mut self, change: impl FnOnce(&mut Viewer, &Context)) -> f64 {
            let start = Instant::now();
            change(&mut self.viewer, &self.ctx);
            // The page moves in this frame.
            self.frame(Vec::new());
            let moving = start.elapsed().as_secs_f64() * 1000.0;
            let time = self.time(|window| window.shows(window.file().current_page()));
            time.map_or(f64::INFINITY, |time| moving + time)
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
            self.drag(place, place);
            self.wait(Self::is_drawn);
        }

        /// Moves the pointer pressed from one place to another.
        fn drag(&mut self, from: Pos2, to: Pos2) {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            // It may be over something else until the next frame.
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            for part in [0.5, 1.0] {
                self.frame(vec![egui::Event::PointerMoved(from.lerp(to, part))]);
            }
            self.frame(vec![button(to, false)]);
        }

        /// A place of a page in the window, by its points.
        fn place(&self, page: usize, x: f64, y: f64) -> Pos2 {
            let file = self.file();
            let corner = file.view.page_corner(&file.layout, page);
            let place = |corner: f64, offset: f64, distance: f64| {
                (corner - offset + distance * file.view.zoom) as f32
            };
            let offset = file.view.offset;
            let (x, y) = (place(corner.x, offset.x, x), place(corner.y, offset.y, y));
            Pos2::new(x, BAR + y)
        }

        /// What `Ctrl+C` copies.
        fn copy(&mut self) -> Option<String> {
            self.copied = None;
            self.frame(vec![egui::Event::Copy]);
            for _ in 0..20 {
                self.frame(Vec::new());
                std::thread::sleep(Duration::from_millis(5));
            }
            self.copied.take()
        }

        /// Clicks on what says `text`, once it is seen.
        fn click_text(&mut self, text: &str) {
            let place = |window: &Self| {
                window.shapes.iter().find_map(|shape| match &shape.shape {
                    Shape::Text(shown) if shown.galley.text() == text => {
                        Some(shown.visual_bounding_rect().center())
                    }
                    _ => None,
                })
            };
            self.wait(|window| place(window).is_some());
            // It may still be moving to its place.
            self.frame(Vec::new());
            let place = place(self).expect("still there");
            self.drag(place, place);
        }

        fn write(&mut self, text: &str) {
            self.frame(vec![egui::Event::Text(text.into())]);
        }

        /// Presses a key, whatever the window shows.
        fn tap(&mut self, key: Key) {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: NONE,
            }]);
            self.frame(Vec::new());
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
            !wishes.is_empty() && wishes.iter().all(|wish| Self::has(file, wish))
        }

        fn has(file: &OpenFile, wish: &Wish) -> bool {
            let drawn = file.drawings.drawn(wish.page, wish.slot());
            drawn.is_some_and(|(drawn, _)| drawn == *wish)
        }

        /// Whether `page` is in sight, and all that is in sight is drawn.
        fn shows(&self, page: usize) -> bool {
            let State::Open(file) = &self.viewer.state else {
                return false;
            };
            let seen = file.view.visible_pages(&file.layout);
            let wishes = file.drawings.wishes().iter();
            let mut wishes = wishes.filter(|wish| seen.contains(&wish.page));
            seen.contains(&page) && wishes.all(|wish| Self::has(file, wish))
        }

        /// How many milliseconds pass until `ready`. `None` if the file does
        /// not open, or if it takes too long.
        fn time(&mut self, ready: impl Fn(&Self) -> bool) -> Option<f64> {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                self.frame(Vec::new());
                if ready(self) {
                    return Some(start.elapsed().as_secs_f64() * 1000.0);
                }
                if let State::Failed(_) | State::Locked(..) = self.viewer.state {
                    return None;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            None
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
        window.click(Pos2::new(Side::Thumbnails.width() / 2.0, 330.0));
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
        assert!(window.viewer.shows_side);
        window.click(Pos2::new(8.0 + BUTTON / 2.0, y));
        window.click(Pos2::new(
            350.0 - MIDDLE / 2.0 + BUTTON * 1.5 + PAGE_FIELD,
            y,
        ));
        window.frame(vec![egui::Event::Text("3".into())]);
        window.press(NONE, Key::Enter);
        window.click(Pos2::new(692.0 - BUTTON / 2.0, y));
        window.click_text("Teclas");
        assert!(window.viewer.shows_help);
        window.press(NONE, Key::Escape);
        assert!(!window.viewer.shows_help);
    }

    #[test]
    fn the_outline_goes_to_its_places() {
        let mut window = Window::drawn(&TestFile::with_guide());
        window.press(NONE, Key::F5);
        window.wait(|window| window.text().contains("Parte|Capítulo"));
        window.wait(|window| window.file().view.size.x < 435.0);
        // The rows start below the bar and the tabs.
        let row = |number: f32| BAR + 40.0 + 28.0 * number;
        window.click(Pos2::new(150.0, row(1.5)));
        assert_eq!(window.top_page(), Some(3));
        // The arrow closes what is inside.
        window.click(Pos2::new(18.0, row(0.5)));
        assert_eq!(window.top_page(), Some(3));
        window.frame(Vec::new());
        assert!(!window.text().contains("Capítulo"), "{}", window.text());
        window.click(Pos2::new(150.0, row(0.5)));
        assert_eq!(window.top_page(), Some(1));
        let mut window = Window::drawn(&TestFile::with_pages(1));
        window.press(NONE, Key::F5);
        window.wait(|window| window.text().contains("no tiene índice"));
    }

    #[test]
    fn links_are_followed_and_there_is_a_way_back() {
        let mut window = Window::drawn(&TestFile::with_guide());
        window.press(NONE, Key::ArrowDown);
        let place = window.file().view.offset;
        assert!(!window.file().can_go_back());
        window.click(Pos2::new(300.0, 300.0));
        let there = window.file().view.offset;
        let expected = window.file().layout.corner(4).y + 100.0 - GAP;
        let y = there.y / window.file().view.zoom;
        assert!((y - expected).abs() < 0.1, "{y} is not {expected}");
        window.press(Modifiers::ALT, Key::ArrowLeft);
        assert!((window.file().view.offset.y - place.y).abs() < 0.1);
        window.press(Modifiers::ALT, Key::ArrowRight);
        assert!((window.file().view.offset.y - there.y).abs() < 0.1);
        // The other pages have no links.
        window.click(Pos2::new(300.0, 300.0));
        assert!((window.file().view.offset.y - there.y).abs() < 0.1);
    }

    #[test]
    fn a_search_goes_from_one_match_to_the_next() {
        let mut window = Window::drawn(&TestFile::with_guide());
        window.press(CTRL, Key::F);
        window.frame(vec![egui::Event::Text("CANCION".into())]);
        window.wait(|window| window.text().contains("1 de 1") && !window.text().contains('…'));
        window.wait(Window::is_drawn);
        assert_eq!(window.file().current_page(), 2);
        // The keyboard stays in the field, and what is written replaces it.
        window.press(CTRL, Key::F);
        window.frame(vec![egui::Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: CTRL,
        }]);
        window.frame(vec![egui::Event::Text("s".into())]);
        // In dos, tres and seis, which has two.
        window.wait(|window| window.text().contains("1 de 4") && !window.text().contains('…'));
        window.wait(Window::is_drawn);
        assert_eq!(window.file().current_page(), 1);
        for (modifiers, status, page) in [
            (NONE, "2 de 4", 2),
            (NONE, "3 de 4", 5),
            (NONE, "4 de 4", 5),
            (NONE, "1 de 4", 1),
            (Modifiers::SHIFT, "4 de 4", 5),
        ] {
            window.press(modifiers, Key::Enter);
            window.frame(Vec::new());
            assert!(window.text().contains(status), "{}", window.text());
            assert_eq!(window.file().current_page(), page, "{status}");
        }
        // Other keys work too while the field has the keyboard.
        window.press(NONE, Key::F3);
        window.frame(Vec::new());
        assert!(window.text().contains("1 de 4"), "{}", window.text());
        window.press(NONE, Key::Escape);
        window.frame(Vec::new());
        assert!(window.file().search.is_none());
        // Back to where the search started.
        window.press(Modifiers::ALT, Key::ArrowLeft);
        assert_eq!(window.top_page(), Some(0));
    }

    #[test]
    fn a_search_without_results_says_so() {
        let mut window = Window::drawn(&TestFile::with_guide());
        window.press(CTRL, Key::F);
        window.frame(vec![egui::Event::Text("nada".into())]);
        window.wait(|window| window.text().contains("Sin resultados"));
        assert_eq!(window.top_page(), Some(0));
    }

    /// The third page of the guide, which says `tres Canción` at its bottom.
    fn at_the_third_page() -> Window {
        let mut window = Window::drawn(&TestFile::with_guide());
        window.press(CTRL, Key::Num0);
        for _ in 0..2 {
            window.press(NONE, Key::ArrowRight);
        }
        window.wait(|window| window.file().has_text(2));
        window
    }

    #[test]
    fn dragging_over_text_chooses_it() {
        let mut window = at_the_third_page();
        let offset = window.file().view.offset.y;
        let (start, end) = (window.place(2, 5.5, 192.0), window.place(2, 90.0, 192.0));
        window.drag(start, end);
        assert_eq!(window.copy().as_deref(), Some("tres Canción"));
        // Backwards too, and the document did not move.
        window.drag(end - Vec2::new(end.x - start.x, 0.0) * 0.3, start);
        assert!(window.file().selection.is_some());
        assert_eq!(window.file().view.offset.y, offset);
        window.press(NONE, Key::Escape);
        assert_eq!(window.copy(), None);
        // From a blank place, it moves.
        window.drag(window.place(2, 50.0, 100.0), window.place(2, 50.0, 60.0));
        assert!(window.file().selection.is_none());
        assert!(window.file().view.offset.y > offset + 10.0);
    }

    #[test]
    fn clicks_choose_words_and_lines() {
        let mut window = at_the_third_page();
        let place = window.place(2, 30.0, 192.0);
        for expected in [None, Some("Canción"), Some("tres Canción")] {
            window.drag(place, place);
            // Only a copy at the end, since the clicks must be quick.
            let chosen = window.file().chosen_text(2);
            assert_eq!(chosen.as_deref(), expected);
        }
        assert_eq!(window.copy().as_deref(), Some("tres Canción"));
        window.click(window.place(2, 50.0, 100.0));
        assert_eq!(window.copy(), None);
    }

    #[test]
    fn a_click_with_shift_reaches_farther() {
        let mut window = at_the_third_page();
        let (start, end) = (window.place(2, 5.5, 192.0), window.place(2, 13.0, 192.0));
        window.drag(start, end);
        let chosen = window.file().chosen_text(2).expect("something chosen");
        assert!(
            "tres".starts_with(&chosen) && !chosen.is_empty(),
            "{chosen}"
        );
        window.frame(vec![egui::Event::ModifiersChanged(Modifiers::SHIFT)]);
        window.click(window.place(2, 95.0, 192.0));
        assert_eq!(window.copy().as_deref(), Some("tres Canción"));
    }

    #[test]
    fn a_file_with_a_password_asks_for_it() {
        let file = TestFile::with_password();
        let mut window = Window::open(&file);
        window.wait(|window| window.text().contains("está protegido con contraseña"));
        // The field has the keyboard, and shows nothing of what is written.
        window.frame(Vec::new());
        window.write("no es");
        assert!(!window.text().contains("no es"), "{}", window.text());
        window.tap(Key::Enter);
        window.wait(|window| window.text().contains("Esa contraseña no es"));
        window.write("abrir");
        window.click_text("Abrir");
        window.wait(Window::is_drawn);
        assert_eq!(window.file().layout.page_count(), 1);
    }

    #[test]
    fn a_copy_with_a_password_is_asked_in_the_menu() {
        let mut window = Window::drawn(&TestFile::with_pages(2));
        window.click(Pos2::new(692.0 - BUTTON / 2.0, BAR / 2.0));
        window.click_text("Proteger con contraseña…");
        window.wait(|window| window.text().contains("Si la olvidas"));
        window.write("uno");
        window.tap(Key::Enter);
        window.write("dos");
        window.frame(Vec::new());
        assert!(
            window.text().contains("no son iguales"),
            "{}",
            window.text()
        );
        window.tap(Key::Enter);
        assert!(window.viewer.protect.is_some());
        window.tap(Key::Escape);
        window.tap(Key::Escape);
        assert!(window.viewer.protect.is_none());
        // The dialog of the system cannot be used here.
        let copy = TestFile::new(b"");
        let (sender, receiver) = channel();
        window.viewer.saving = Some((Copy::Protected("clave".into()), receiver));
        window.frame(Vec::new());
        assert!(window.viewer.saving.is_some());
        sender.send(Some(copy.path())).expect("somebody waits");
        window.wait(|window| window.text().contains("Copia protegida guardada"));
        let bytes = std::fs::read(copy.path()).expect("the copy");
        let copy = readit_core::document::Document::open(bytes, "clave");
        assert_eq!(copy.expect("opens").pages().expect("pages").len(), 2);
    }

    /// Chooses the file itself, so that it is deleted with it.
    fn over_the_original(path: &Path, _: &str, _: Context) -> Receiver<Option<PathBuf>> {
        let (sender, receiver) = channel();
        sender.send(Some(path.to_path_buf())).expect("open");
        receiver
    }

    fn no_place(_: &Path, _: &str, _: Context) -> Receiver<Option<PathBuf>> {
        channel().1
    }

    /// Opens the window to sign in a file and draws something in it.
    fn window_to_sign(file: &TestFile) -> Window {
        let mut window = Window::drawn(file);
        window.viewer.copy_dialog = CopyDialog(over_the_original);
        window.click(Pos2::new(692.0 - BUTTON / 2.0, BAR / 2.0));
        window.click_text("Firmar…");
        window.wait(|window| window.text().contains("Dibuja aquí tu firma"));
        // The paper is in the middle.
        window.frame(Vec::new());
        window.drag(Pos2::new(300.0, 150.0), Pos2::new(400.0, 190.0));
        window
    }

    /// The kinds of annotations in a page of a file.
    fn annotations(file: &TestFile, page: usize) -> Vec<Object> {
        let bytes = std::fs::read(file.path()).expect("the file");
        let doc = readit_core::document::Document::from_bytes(bytes).expect("opens");
        let page = Object::Reference(doc.pages().expect("pages")[page].id);
        let Ok(Object::Dictionary(page)) = doc.resolve(&page) else {
            panic!("no page");
        };
        let list = page.get("Annots").map(|list| doc.resolve(list));
        let Some(Ok(Object::Array(list))) = list else {
            return Vec::new();
        };
        let list = list.iter().map(|one| doc.resolve(one));
        let kinds = list.map(|one| match one {
            Ok(Object::Dictionary(one)) => one.get("Subtype").cloned(),
            _ => None,
        });
        kinds.flatten().collect()
    }

    #[test]
    fn a_drawing_signs_a_copy_where_the_user_clicks() {
        let file = TestFile::with_pages(3);
        let mut window = window_to_sign(&file);
        window.click_text("Colocar en la página");
        window.wait(|window| window.text().contains("Haz clic donde quieras"));
        // The user regrets the place, since nothing is chosen.
        window.viewer.copy_dialog = CopyDialog(no_place);
        let place = window.place(0, 50.0, 40.0);
        window.drag(place, place);
        window.wait(|window| window.text().contains("Haz clic donde quieras"));
        assert_eq!(annotations(&file, 0), []);
        window.viewer.copy_dialog = CopyDialog(over_the_original);
        window.drag(place, place);
        window.wait(|window| window.text().contains("Copia firmada guardada"));
        window.wait(Window::is_drawn);
        let stamp = Object::Name(Name::from("Stamp"));
        assert_eq!(annotations(&file, 0), [stamp]);
        assert!(!window.file().has_stamp());
        // What was drawn is there the next time.
        window.click(Pos2::new(692.0 - BUTTON / 2.0, BAR / 2.0));
        window.click_text("Firmar…");
        window.click_text("Colocar en la página");
        window.wait(|window| window.text().contains("Haz clic donde quieras"));
        window.tap(Key::Escape);
        assert!(!window.file().has_stamp());
    }

    #[test]
    fn a_certificate_signs_with_its_password() {
        let file = TestFile::with_pages(3);
        let mut window = window_to_sign(&file);
        window.click_text("Archivo");
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let certificate = folder.join("../readit-sign/assets/test/curve.p12");
        let signing = window.viewer.signing.as_mut().expect("open");
        signing.choose_file(certificate);
        window.wait(|window| window.text().contains("curve.p12"));
        for (password, answer) in [("mala", "Esa contraseña no es"), ("clave ñ", "Caduca el")] {
            window.click_text("Contraseña del certificado");
            window.write(password);
            window.tap(Key::Enter);
            window.wait(|window| window.text().contains(answer));
        }
        window.click_text("Colocar en la página");
        window.wait(|window| window.text().contains("Haz clic donde quieras"));
        // Another page, and with a size.
        window.press(NONE, Key::ArrowRight);
        let (from, to) = (window.place(1, 20.0, 20.0), window.place(1, 80.0, 30.0));
        window.drag(from, to);
        window.wait(|window| window.text().contains("Copia firmada guardada"));
        window.wait(Window::is_drawn);
        assert_eq!(window.file().current_page(), 1);
        assert_eq!(annotations(&file, 0), []);
        let field = Object::Name(Name::from("Widget"));
        assert_eq!(annotations(&file, 1), [field]);
        let bytes = std::fs::read(file.path()).expect("the copy");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("ETSI.CAdES.detached"));
    }

    #[test]
    fn everything_can_be_copied() {
        let mut window = at_the_third_page();
        window.press(CTRL, Key::A);
        let all = "uno\ndos\ntres Canción\ncuatro\ncinco\nseis";
        assert_eq!(window.copy().as_deref(), Some(all));
        // In the search these keys are for its field.
        window.press(NONE, Key::Escape);
        window.press(CTRL, Key::F);
        window.press(CTRL, Key::A);
        assert!(window.file().selection.is_none());
        let file = TestFile::with_pages(0);
        let mut empty = Window::open(&file);
        empty.wait(|window| window.text().contains("/ 0"));
        empty.press_zoom_modes();
        empty.viewer.run(Command::SelectAll, &empty.ctx.clone());
        assert_eq!(empty.copy(), None);
    }

    #[test]
    fn choosing_past_the_edge_moves_the_document() {
        let mut window = at_the_third_page();
        let offset = window.file().view.offset.y;
        let start = window.place(2, 5.5, 192.0);
        window.frame(vec![egui::Event::PointerMoved(start)]);
        window.frame(vec![egui::Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: NONE,
        }]);
        window.frame(vec![egui::Event::PointerMoved(Pos2::new(350.0, 540.0))]);
        window.wait(|window| window.file().view.offset.y > offset + 300.0);
        let selection = window.file().selection.expect("something chosen");
        assert_eq!((selection.first_page(), selection.last_page()), (2, 3));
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
            size: Vec2::new(700.0, 500.0),
            max_side: None,
            viewer: Viewer::default(),
            ctx: Context::default(),
            shapes: Vec::new(),
            copied: None,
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

    /// Prints the milliseconds until all in sight is drawn, for each file of
    /// the folder `CORPUS`: after opening it, after going to the next page once
    /// the window rests, after going to a page far from it, after going to
    /// each page as soon as the one before is seen, and with more and more zoom
    /// and then moving down the page, without a rest either.
    #[test]
    #[ignore = "it measures real files, for scripts/window.sh"]
    fn times_of_real_files() {
        let folder = std::env::var_os("CORPUS").expect("a folder in CORPUS");
        let files = std::fs::read_dir(folder).expect("a folder in CORPUS");
        let mut paths: Vec<PathBuf> = files.flatten().map(|file| file.path()).collect();
        paths.retain(|path| path.extension().is_some_and(|extension| extension == "pdf"));
        paths.sort();
        for (index, path) in paths.into_iter().enumerate() {
            // So that the disk does not count.
            std::fs::read(&path).expect("a file that can be read");
            let name = path.file_name().unwrap_or_default().to_owned();
            let name = name.to_string_lossy();
            let mut window = Window::open_path(path, Vec2::new(1000.0, 800.0));
            // As in the real window.
            window.max_side = Some(8192);
            let Some(time) = window.time(|window| window.shows(0)) else {
                continue;
            };
            println!("\nopen\t{time:.2}\t{name}");
            let count = window.file().layout.page_count();
            if count > 1 && window.time(Window::is_drawn).is_some() {
                println!("next\t{:.2}\t{name}", window.time_to_go(1));
            }
            if count > 4 && window.time(Window::is_drawn).is_some() {
                println!("far\t{:.2}\t{name}", window.time_to_go(count - 1));
                window.time_to_go(0);
                for page in 1..count.min(50) {
                    println!("hurry\t{:.2}\t{name} {}", window.time_to_go(page), page + 1);
                }
            }
            // It takes longer, so not with all the short files.
            if count > 4 || index % 10 == 0 {
                window.time_to_go(count / 2);
                for (kind, command, times) in [
                    ("zoom", Command::ZoomIn, 6),
                    ("move", Command::ScreenDown, 8),
                ] {
                    for _ in 0..times {
                        let time = window.time_after(|viewer, ctx| viewer.run(command, ctx));
                        let zoom = window.file().view.zoom / ACTUAL_SIZE * 100.0;
                        println!("{kind}\t{time:.2}\t{name} {zoom:.0} %");
                    }
                }
            }
            // The next file does not share the processor with this one.
            window.time(Window::is_drawn);
        }
    }
}
