//! Asks how to sign: with a drawing, with a certificate or with both.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::SystemTime;

use eframe::egui::{
    Align2, Button, Color32, ColorImage, Context, Event, FontId, Frame, Id, Margin, Modal, Rect,
    Response, RichText, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use readit_core::mark::{Drawing, Mark, Picture, Strokes};
use readit_core::moment::Moment;
use readit_sign::card::Card;
use readit_sign::{Identity, Problem};

use crate::dialogs::{is_entered, main_button, password_field};
use crate::photo;
use crate::stamp::{INK, Stamp};
use crate::waiting::in_a_thread;

const WIDTH: f32 = 420.0;
/// Where to draw.
const PAPER: Vec2 = Vec2::new(WIDTH, 140.0);
/// The width of the lines, in points of the window.
const PEN: f32 = 2.4;
/// The space around a picture.
const PAPER_MARGIN: f32 = 10.0;

/// What the user signs with by hand.
#[derive(Clone)]
pub enum Ink {
    /// Drawn with the pointer, in points of the paper.
    Lines(Vec<Vec<(f64, f64)>>),
    Picture(Picture, TextureHandle),
}

impl Default for Ink {
    fn default() -> Self {
        Ink::Lines(Vec::new())
    }
}

/// Where a certificate is.
#[derive(Debug, Clone, PartialEq)]
enum Place {
    /// `None` until one is chosen.
    File(Option<PathBuf>),
    Card,
}

/// The certificate, if the user wants one.
#[derive(Default)]
enum Proof {
    #[default]
    None,
    Locked(Place, Lock),
    Opening(Place, Receiver<Result<Identity, Refusal>>),
    Ready(Place, Box<Identity>),
}

/// What opens a certificate, while it is written.
#[derive(Default)]
struct Lock {
    password: String,
    /// Why the last one did not open it.
    note: Option<String>,
    /// The user knows that another wrong one locks the card.
    knows_risk: bool,
}

/// Why a certificate cannot be used.
#[derive(Debug, PartialEq)]
enum Refusal {
    Problem(Problem),
    /// The file cannot be read.
    Unreadable(String),
    /// Nothing was tried: a wrong password would lock the card.
    LastTry,
    /// It is too late or too early for it.
    Expired(String),
}

type Read = Result<Picture, String>;

#[derive(Default)]
pub struct Signing {
    ink: Ink,
    proof: Proof,
    /// Why the picture chosen cannot be used.
    note: Option<String>,
    /// The dialogs of the system, while they are open.
    picture: Option<Receiver<Option<Read>>>,
    file: Option<Receiver<Option<PathBuf>>>,
}

/// What the user does with [`Signing`].
pub enum Answer {
    Cancel,
    /// To choose where in the page. The ink is for the next time.
    Place(Box<Stamp>, Ink),
}

impl Signing {
    /// With what was drawn the last time.
    pub fn new(ink: Ink) -> Self {
        Self {
            ink,
            ..Self::default()
        }
    }

    pub fn show(&mut self, ctx: &Context) -> Option<Answer> {
        self.receive(ctx);
        let frame = Frame::popup(&ctx.global_style()).inner_margin(Margin::same(22));
        let modal = Modal::new(Id::unique("signing")).frame(frame);
        let shown = modal.show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.label(RichText::new("Firmar").size(17.0).strong());
            ui.add_space(4.0);
            self.show_paper(ui);
            self.show_ink_buttons(ui);
            ui.add_space(6.0);
            self.show_proof(ui);
            ui.add_space(10.0);
            self.show_answers(ui)
        });
        let is_closed = shown.should_close().then_some(Answer::Cancel);
        shown.inner.or(is_closed)
    }

    /// What the other threads and the dialogs of the system give.
    fn receive(&mut self, ctx: &Context) {
        if let Some(chosen) = received(&mut self.picture) {
            self.use_picture(chosen, ctx);
        }
        if let Some(path) = received(&mut self.file) {
            self.proof = Proof::Locked(Place::File(Some(path)), Lock::default());
        }
        self.proof = match std::mem::take(&mut self.proof) {
            Proof::Opening(place, opening) => match opening.try_recv() {
                Ok(Ok(identity)) => Proof::Ready(place, Box::new(identity)),
                Ok(Err(refusal)) => {
                    let lock = Lock::refused(&refusal, &place);
                    Proof::Locked(place, lock)
                }
                Err(TryRecvError::Empty) => Proof::Opening(place, opening),
                Err(TryRecvError::Disconnected) => Proof::Locked(place, Lock::default()),
            },
            proof => proof,
        };
    }

    /// As if the user chose it in the dialog of the system.
    #[cfg(test)]
    pub fn choose_file(&mut self, path: PathBuf) {
        self.proof = Proof::Locked(Place::File(Some(path)), Lock::default());
    }

    fn use_picture(&mut self, read: Read, ctx: &Context) {
        match read {
            Ok(picture) => {
                let image = ColorImage::from_rgba_unmultiplied(picture.size(), &picture.rgba());
                let texture = ctx.load_texture("signature", image, TextureOptions::LINEAR);
                self.ink = Ink::Picture(picture, texture);
                self.note = None;
            }
            Err(problem) => self.note = Some(format!("No se puede usar la imagen: {problem}")),
        }
    }

    /// White as the pages, whatever the colors of the window.
    fn show_paper(&mut self, ui: &mut Ui) {
        let (paper, response) = ui.allocate_exact_size(PAPER, Sense::drag());
        let painter = ui.painter_at(paper);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.rect(paper, 7.0, Color32::WHITE, line, StrokeKind::Inside);
        self.draw(ui, &response, paper);
        match &self.ink {
            Ink::Lines(lines) if lines.is_empty() => {
                let font = FontId::proportional(14.0);
                let text = "Dibuja aquí tu firma";
                let color = Color32::from_gray(150);
                painter.text(paper.center(), Align2::CENTER_CENTER, text, font, color);
            }
            Ink::Lines(lines) => {
                for line in lines {
                    let place = |(x, y): &(f64, f64)| paper.min + Vec2::new(*x as f32, *y as f32);
                    let points = line.iter().map(place).collect();
                    painter.add(Shape::line(points, Stroke::new(PEN, INK)));
                }
            }
            Ink::Picture(_, texture) => {
                let room = PAPER - Vec2::splat(2.0 * PAPER_MARGIN);
                let size = texture.resolution_vec2();
                let size = size * (room.x / size.x).min(room.y / size.y);
                let whole = Rect::from_min_max([0.0, 0.0].into(), [1.0, 1.0].into());
                let area = Rect::from_center_size(paper.center(), size);
                painter.image(texture.id(), area, whole, Color32::WHITE);
            }
        }
    }

    /// Adds to the lines where the pointer goes while it is pressed.
    fn draw(&mut self, ui: &Ui, response: &Response, paper: Rect) {
        if response.drag_started() {
            let start = ui.input(|input| input.pointer.press_origin());
            if !matches!(self.ink, Ink::Lines(_)) {
                self.ink = Ink::default();
            }
            self.note = None;
            if let (Ink::Lines(lines), Some(start)) = (&mut self.ink, start) {
                lines.push(vec![on_paper(start - paper.min)]);
            }
        }
        let Ink::Lines(lines) = &mut self.ink else {
            return;
        };
        if let Some(line) = lines.last_mut().filter(|_| response.dragged()) {
            // All of them, and not only the last one of each frame: a fast
            // hand would draw corners.
            ui.input(|input| {
                line.extend(input.events.iter().filter_map(|event| match event {
                    Event::PointerMoved(place) => Some(on_paper(*place - paper.min)),
                    _ => None,
                }));
            });
        }
    }

    fn show_ink_buttons(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("Usar una imagen…").clicked() && self.picture.is_none() {
                self.picture = Some(choose_picture(ui.ctx()));
            }
            let has_ink = self.drawing().is_some();
            if ui.add_enabled(has_ink, Button::new("Borrar")).clicked() {
                self.ink = Ink::default();
            }
        });
        if let Some(note) = &self.note {
            show_problem(ui, note);
        }
    }

    /// Lets the user choose where the certificate is.
    fn show_places(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let place = self.proof.place();
            let is_file = matches!(place, Some(Place::File(_)));
            let is_card = matches!(place, Some(Place::Card));
            if ui.selectable_label(place.is_none(), "Ninguno").clicked() {
                self.proof = Proof::None;
            }
            if ui.selectable_label(is_file, "Archivo").clicked() && !is_file {
                self.proof = Proof::Locked(Place::File(None), Lock::default());
            }
            if ui.selectable_label(is_card, "DNIe").clicked() && !is_card {
                self.proof = Proof::Locked(Place::Card, Lock::default());
            }
        });
    }

    fn show_proof(&mut self, ui: &mut Ui) {
        ui.separator();
        ui.label(RichText::new("Certificado digital").strong());
        self.show_places(ui);
        let wants_file = match &mut self.proof {
            Proof::None => {
                show_note(
                    ui,
                    "Sin certificado, la firma es solo un dibujo: no demuestra quién firma.",
                );
                false
            }
            Proof::Locked(place, lock) => {
                let asked = lock.show(ui, place);
                if asked == Some(Asked::Open) {
                    let place = place.clone();
                    let opening = open(&place, std::mem::take(lock), ui.ctx());
                    self.proof = Proof::Opening(place, opening);
                }
                asked == Some(Asked::File)
            }
            Proof::Opening(..) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Abriendo el certificado…");
                });
                false
            }
            Proof::Ready(_, identity) => {
                let certificate = identity.certificate();
                ui.label(RichText::new(certificate.name()).strong());
                let end = written_date(certificate.expires());
                let issuer = certificate.issuer();
                show_note(ui, &format!("Emitido por {issuer}. Caduca el {end}."));
                false
            }
        };
        if wants_file && self.file.is_none() {
            self.file = Some(choose_certificate(ui.ctx()));
        }
    }

    fn show_answers(&mut self, ui: &mut Ui) -> Option<Answer> {
        let is_ready = match &self.proof {
            Proof::None => self.drawing().is_some(),
            Proof::Ready(..) => true,
            Proof::Locked(..) | Proof::Opening(..) => false,
        };
        let row = ui.horizontal(|ui| {
            let place = ui.add_enabled_ui(is_ready, |ui| main_button(ui, "Colocar en la página"));
            let cancel = ui.add(Button::new("Cancelar").min_size(Vec2::new(90.0, 34.0)));
            (place.inner.clicked(), cancel.clicked())
        });
        let (is_placed, is_cancelled) = row.inner;
        if is_placed {
            let stamp = self.stamp(SystemTime::now());
            return stamp
                .map(|stamp| Answer::Place(Box::new(stamp), std::mem::take(&mut self.ink)));
        }
        is_cancelled.then_some(Answer::Cancel)
    }

    fn drawing(&self) -> Option<Drawing> {
        Some(match &self.ink {
            Ink::Lines(lines) => Drawing::Strokes(Strokes::new(lines.clone(), PEN.into())?),
            Ink::Picture(picture, _) => Drawing::Picture(picture.clone()),
        })
    }

    /// What goes in the page. The certificate leaves the dialog with it.
    fn stamp(&mut self, now: SystemTime) -> Option<Stamp> {
        let signer = match std::mem::take(&mut self.proof) {
            Proof::Ready(_, identity) => Some(identity),
            _ => None,
        };
        let lines = signer.as_ref().map(|signer| {
            let name = signer.certificate().name().to_string();
            let title = "Firmado digitalmente por".to_string();
            vec![title, name, written_moment(now)]
        });
        let mark = Mark::new(self.drawing(), lines.unwrap_or_default())?;
        let texture = match &self.ink {
            Ink::Picture(_, texture) => Some(texture.clone()),
            Ink::Lines(_) => None,
        };
        Some(Stamp::new(mark, texture, signer))
    }
}

impl Proof {
    fn place(&self) -> Option<&Place> {
        match self {
            Proof::None => None,
            Proof::Locked(place, _) | Proof::Opening(place, _) | Proof::Ready(place, _) => {
                Some(place)
            }
        }
    }
}

/// What the user asks for before the certificate opens.
#[derive(Debug, PartialEq)]
enum Asked {
    /// To choose the file.
    File,
    Open,
}

impl Lock {
    fn refused(refusal: &Refusal, place: &Place) -> Self {
        Self {
            password: String::new(),
            note: Some(explain(refusal, place)),
            knows_risk: *refusal == Refusal::LastTry,
        }
    }

    fn show(&mut self, ui: &mut Ui, place: &Place) -> Option<Asked> {
        let (hint, has_place) = match place {
            Place::File(path) => {
                let name = path.as_deref().and_then(Path::file_name);
                let text = match name {
                    Some(name) => name.to_string_lossy().into_owned(),
                    None => "Elegir archivo .p12 o .pfx…".into(),
                };
                if ui.button(text).clicked() {
                    return Some(Asked::File);
                }
                ("Contraseña del certificado", path.is_some())
            }
            Place::Card => {
                show_note(
                    ui,
                    "Mete el DNIe en el lector. Si fallas el PIN varias veces, se bloquea.",
                );
                ("PIN del DNIe", true)
            }
        };
        let mut is_asked = false;
        if has_place {
            ui.horizontal(|ui| {
                let field = password_field(ui, "key password", hint, 240.0, &mut self.password);
                // A file may have none, but never a card.
                let is_possible = !self.password.is_empty() || *place != Place::Card;
                let open = ui.add_enabled(is_possible, Button::new("Usar"));
                is_asked = is_possible && (open.clicked() || is_entered(ui, &field));
            });
        }
        if let Some(note) = &self.note {
            show_problem(ui, note);
        }
        is_asked.then_some(Asked::Open)
    }
}

/// Opens a certificate in another thread: it may take seconds.
fn open(place: &Place, lock: Lock, ctx: &Context) -> Receiver<Result<Identity, Refusal>> {
    let place = place.clone();
    in_a_thread(ctx.clone(), move || {
        let identity = match place {
            Place::File(path) => read_file(&path.unwrap_or_default(), &lock.password)?,
            Place::Card => read_card(&lock)?,
        };
        check_dates(identity, SystemTime::now())
    })
}

fn read_file(path: &Path, password: &str) -> Result<Identity, Refusal> {
    let bytes = std::fs::read(path).map_err(|error| Refusal::Unreadable(error.to_string()))?;
    Identity::from_file(&bytes, password).map_err(Refusal::Problem)
}

fn read_card(lock: &Lock) -> Result<Identity, Refusal> {
    let card = Card::find().map_err(Refusal::Problem)?;
    if card.is_last_try() && !lock.knows_risk {
        return Err(Refusal::LastTry);
    }
    card.unlock(&lock.password).map_err(Refusal::Problem)
}

/// Nobody would accept what an expired certificate signs.
fn check_dates(identity: Identity, now: SystemTime) -> Result<Identity, Refusal> {
    if identity.certificate().is_valid_at(now) {
        Ok(identity)
    } else {
        let end = written_date(identity.certificate().expires());
        Err(Refusal::Expired(end))
    }
}

fn explain(refusal: &Refusal, place: &Place) -> String {
    let problem = match refusal {
        Refusal::Problem(problem) => problem,
        Refusal::Unreadable(problem) => return format!("No se puede leer el archivo: {problem}"),
        Refusal::LastTry => {
            return "Queda un solo intento antes de que el DNIe se bloquee. Escribe el PIN \
                    otra vez solo si estás seguro."
                .into();
        }
        Refusal::Expired(end) => return format!("No está en vigor: caduca el {end}."),
    };
    match (problem, place) {
        (Problem::WrongPassword, Place::Card) => {
            "Ese PIN no es. Cuidado: tras varios fallos, el DNIe se bloquea.".into()
        }
        (Problem::WrongPassword, Place::File(_)) => "Esa contraseña no es.".into(),
        (Problem::NoCertificate, _) => "No tiene ningún certificado para firmar.".into(),
        (Problem::UnknownKey, _) => "Es de un tipo que ReadIT no conoce.".into(),
        (Problem::Broken, _) => "No es un certificado, o está dañado.".into(),
        (Problem::NoCardProgram, _) => {
            "Falta el programa del DNIe. Se descarga gratis en dnielectronico.es.".into()
        }
        (Problem::NoCard, _) => "No se encuentra el DNIe. ¿Está bien metido en el lector?".into(),
        (Problem::LockedCard, _) => {
            "El DNIe está bloqueado por PIN equivocados. Se desbloquea en una comisaría.".into()
        }
        (Problem::Card(problem), _) => format!("El DNIe no responde bien: {problem}"),
    }
}

fn choose_picture(ctx: &Context) -> Receiver<Option<Read>> {
    let dialog = rfd::FileDialog::new().add_filter("Imagen", &["png", "PNG", "jpg", "JPG", "jpeg"]);
    in_a_thread(ctx.clone(), || {
        let path = dialog.pick_file()?;
        let bytes = std::fs::read(path).map_err(|error| error.to_string());
        Some(bytes.and_then(|bytes| photo::read(&bytes)))
    })
}

fn choose_certificate(ctx: &Context) -> Receiver<Option<PathBuf>> {
    let dialog = rfd::FileDialog::new().add_filter("Certificado", &["p12", "P12", "pfx", "PFX"]);
    in_a_thread(ctx.clone(), || dialog.pick_file())
}

/// What a dialog gives, once. It is forgotten when it closes.
fn received<T>(dialog: &mut Option<Receiver<Option<T>>>) -> Option<T> {
    match dialog.as_ref()?.try_recv() {
        Err(TryRecvError::Empty) => None,
        closed => {
            *dialog = None;
            closed.ok().flatten()
        }
    }
}

/// A place of the paper; what goes out of it stays in its edge.
fn on_paper(place: Vec2) -> (f64, f64) {
    let place = place.clamp(Vec2::ZERO, PAPER);
    (place.x.into(), place.y.into())
}

fn written_date(time: SystemTime) -> String {
    let Moment {
        year, month, day, ..
    } = Moment::from(time);
    format!("{day:02}/{month:02}/{year}")
}

fn written_moment(time: SystemTime) -> String {
    let Moment { hour, minute, .. } = Moment::from(time);
    format!("{} {hour:02}:{minute:02} UTC", written_date(time))
}

fn show_note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0));
}

fn show_problem(ui: &mut Ui, text: &str) {
    let color = ui.visuals().error_fg_color;
    ui.label(RichText::new(text).size(12.0).color(color));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn certificate() -> PathBuf {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        folder.join("../readit-sign/assets/test/curve.p12")
    }

    #[test]
    fn a_certificate_out_of_its_dates_is_refused() {
        let read = || read_file(&certificate(), "clave ñ").expect("good");
        let now = SystemTime::now();
        assert!(check_dates(read(), now).is_ok());
        let late = now + Duration::from_secs(200 * 365 * 86_400);
        for wrong in [SystemTime::UNIX_EPOCH, late] {
            let refusal = check_dates(read(), wrong).expect_err("refused");
            let text = explain(&refusal, &Place::File(None));
            assert!(text.contains("No está en vigor"), "{text}");
        }
    }

    #[test]
    fn what_goes_wrong_is_explained() {
        let file = Place::File(None);
        let missing = read_file(Path::new("/nothing/here.p12"), "").expect_err("missing");
        assert!(explain(&missing, &file).contains("No se puede leer"));
        let wrong = read_file(&certificate(), "no").expect_err("wrong");
        assert_eq!(explain(&wrong, &file), "Esa contraseña no es.");
        assert!(explain(&wrong, &Place::Card).contains("se bloquea"));
        for (problem, text) in [
            (Problem::NoCertificate, "ningún certificado"),
            (Problem::UnknownKey, "no conoce"),
            (Problem::Broken, "dañado"),
            (Problem::NoCardProgram, "dnielectronico.es"),
            (Problem::NoCard, "lector"),
            (Problem::LockedCard, "comisaría"),
            (Problem::Card("CKR_X".into()), "CKR_X"),
        ] {
            let shown = explain(&Refusal::Problem(problem), &Place::Card);
            assert!(shown.contains(text), "{shown}");
        }
    }

    #[test]
    fn the_last_try_of_a_card_is_asked_twice() {
        let lock = Lock::refused(&Refusal::LastTry, &Place::Card);
        assert!(
            lock.knows_risk
                && lock
                    .note
                    .is_some_and(|note| note.contains("un solo intento"))
        );
        let refusal = Refusal::Problem(Problem::WrongPassword);
        assert!(!Lock::refused(&refusal, &Place::Card).knows_risk);
    }

    #[test]
    fn dates_are_written_as_in_spain() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_000_500);
        assert_eq!(written_moment(time), "23/12/2026 04:35 UTC");
    }

    #[test]
    fn a_picture_takes_the_place_of_the_lines() {
        let ctx = Context::default();
        let mut signing = Signing::new(Ink::Lines(vec![vec![(0.0, 0.0), (9.0, 9.0)]]));
        signing.use_picture(Err("no es una imagen".into()), &ctx);
        assert!(signing.note.is_some() && matches!(signing.ink, Ink::Lines(_)));
        let picture = Picture::new(2, 1, &[0, 0, 0, 255, 0, 0, 0, 255]).expect("seen");
        signing.use_picture(Ok(picture), &ctx);
        assert!(signing.note.is_none() && matches!(signing.ink, Ink::Picture(..)));
        let stamp = signing.stamp(SystemTime::now()).expect("something");
        assert!(matches!(stamp.mark.drawing(), Some(Drawing::Picture(_))));
    }
}
