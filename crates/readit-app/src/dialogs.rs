//! What asks for passwords, and the notices that say how things went.

use std::time::{Duration, Instant};

use eframe::egui::{
    Align, Align2, Area, Button, Color32, Context, Frame, Id, Key, Label, Layout as Direction,
    Margin, Modal, Order, Rect, Response, RichText, Stroke, TextEdit, Ui, UiBuilder, Vec2,
};

use crate::icon;

/// How long a notice is seen.
const NOTICE: Duration = Duration::from_secs(5);

/// Asks for the password of a file, in the place of its pages.
#[derive(Default)]
pub struct Lock {
    password: String,
    /// The last one was not right.
    is_wrong: bool,
    /// The field already has the keyboard.
    is_ready: bool,
}

impl Lock {
    pub fn reject(&mut self) {
        *self = Self {
            is_wrong: true,
            ..Self::default()
        };
    }

    /// The password, once it is written.
    pub fn show(&mut self, ui: &mut Ui, name: &str) -> Option<String> {
        let title = format!("{name} está protegido con contraseña");
        let is_asked = centered(ui, 180.0, |ui| {
            ui.label(RichText::new(title).size(15.0));
            ui.add_space(6.0);
            let field = password_field(ui, "password", "Contraseña", 260.0, &mut self.password);
            let is_first = !std::mem::replace(&mut self.is_ready, true);
            if is_first {
                field.request_focus();
            }
            let is_entered = is_entered(ui, &field);
            let note = if self.is_wrong && self.password.is_empty() {
                "Esa contraseña no es. Prueba otra vez."
            } else {
                ""
            };
            ui.label(RichText::new(note).color(ui.visuals().error_fg_color));
            let button =
                ui.add_enabled_ui(!self.password.is_empty(), |ui| main_button(ui, "Abrir"));
            button.inner.clicked() || is_entered
        });
        let is_asked = is_asked && !self.password.is_empty();
        is_asked.then(|| std::mem::take(&mut self.password))
    }
}

/// Asks for a new password, twice since it cannot be seen.
#[derive(Default)]
pub struct Protect {
    password: String,
    repeated: String,
    is_ready: bool,
}

/// What the user does with [`Protect`].
#[derive(Debug, PartialEq)]
pub enum Answer {
    Cancel,
    Password(String),
}

impl Protect {
    pub fn show(&mut self, ctx: &Context) -> Option<Answer> {
        let frame = Frame::popup(&ctx.global_style()).inner_margin(Margin::same(22));
        let modal = Modal::new(Id::unique("protect")).frame(frame);
        let shown = modal.show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(RichText::new("Proteger con contraseña").size(17.0).strong());
            ui.add_space(4.0);
            ui.label("Se guarda una copia cifrada; el archivo original no cambia.");
            ui.add_space(8.0);
            let first = password_field(ui, "new password", "Contraseña", 320.0, &mut self.password);
            let second = password_field(ui, "repeated", "Repítela", 320.0, &mut self.repeated);
            if !std::mem::replace(&mut self.is_ready, true) {
                first.request_focus();
            }
            if is_entered(ui, &first) {
                second.request_focus();
            }
            let is_same = self.password == self.repeated;
            let is_good = is_same && !self.password.is_empty();
            let note = if is_same || self.repeated.is_empty() {
                "Si la olvidas, nadie podrá abrir la copia."
            } else {
                "Las dos contraseñas no son iguales."
            };
            ui.label(RichText::new(note).size(12.0));
            ui.add_space(10.0);
            let is_entered = is_entered(ui, &second);
            ui.horizontal(|ui| {
                let save = ui.add_enabled_ui(is_good, |ui| main_button(ui, "Guardar copia…"));
                let cancel = ui.add(Button::new("Cancelar").min_size(Vec2::new(90.0, 34.0)));
                if is_good && (save.inner.clicked() || is_entered) {
                    Some(Answer::Password(std::mem::take(&mut self.password)))
                } else {
                    cancel.clicked().then_some(Answer::Cancel)
                }
            })
            .inner
        });
        let is_closed = shown.should_close().then_some(Answer::Cancel);
        shown.inner.or(is_closed)
    }
}

/// Some words over the document that go away alone.
pub struct Notice {
    text: String,
    start: Instant,
}

impl Notice {
    pub fn new(text: String) -> Self {
        Self {
            text,
            start: Instant::now(),
        }
    }

    /// Shows it at the bottom of `window`. Whether it is over.
    pub fn show(&self, ctx: &Context, window: Rect) -> bool {
        let Some(left) = NOTICE.checked_sub(self.start.elapsed()) else {
            return true;
        };
        ctx.request_repaint_after(left);
        Area::new(Id::unique("notice"))
            .order(Order::Foreground)
            .interactable(false)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(window.center_bottom() - Vec2::new(0.0, 24.0))
            .show(ctx, |ui| {
                let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 10));
                frame.show(ui, |ui| ui.add(Label::new(&self.text).selectable(false)));
            });
        false
    }
}

/// The window without pages: `add` goes in its center, below a sheet.
pub fn centered<T>(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui) -> T) -> T {
    let center = ui.max_rect().center();
    let stroke = Stroke::new(2.0, ui.visuals().text_color().gamma_multiply(0.6));
    icon::sheet(ui.painter(), center - Vec2::new(0.0, 76.0), 76.0, stroke);
    let size = Vec2::new(ui.available_width().min(460.0), height);
    let top = center + Vec2::new(-size.x / 2.0, -15.0);
    let content = UiBuilder::new()
        .max_rect(Rect::from_min_size(top, size))
        .layout(Direction::top_down(Align::Center));
    ui.scope_builder(content, add).inner
}

/// The button of what most people want to do.
pub fn main_button(ui: &mut Ui, text: &str) -> Response {
    let accent = ui.visuals().selection.stroke.color;
    let text = RichText::new(text)
        .size(14.0)
        .color(ui.visuals().panel_fill);
    let size = Vec2::new(120.0, 34.0);
    ui.add(Button::new(text).fill(accent).min_size(size))
}

pub fn password_field(
    ui: &mut Ui,
    id: &str,
    hint: &str,
    width: f32,
    password: &mut String,
) -> Response {
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    let frame = Frame::new()
        .fill(Color32::TRANSPARENT)
        .stroke(line)
        .corner_radius(7)
        .inner_margin(Margin::symmetric(10, 7));
    let field = TextEdit::singleline(password)
        .id(Id::unique(id))
        .password(true)
        .hint_text(hint)
        .desired_width(width)
        .frame(frame);
    ui.add(field)
}

/// Whether the user ends writing in a field.
pub fn is_entered(ui: &Ui, field: &Response) -> bool {
    field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
}
