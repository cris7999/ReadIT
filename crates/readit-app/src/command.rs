//! What the user can ask for, and its keys.

use eframe::egui::{Key, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Open,
    NextPage,
    PreviousPage,
    /// To where the user was before a jump.
    Back,
    Forward,
    Search,
    NextMatch,
    PreviousMatch,
    /// Copies the text chosen.
    Copy,
    SelectAll,
    /// To write the number of a page.
    ChoosePage,
    FirstPage,
    End,
    ScreenDown,
    ScreenUp,
    LineDown,
    LineUp,
    ZoomIn,
    ZoomOut,
    ActualSize,
    FitWidth,
    FitPage,
    Thumbnails,
    Outline,
    FullScreen,
    /// To save a copy with a password.
    Protect,
    /// To sign a copy.
    Sign,
    /// Leaves the search, the text chosen or the full screen.
    Leave,
    Help,
}

/// Those with more modifiers go first: egui accepts a key with Shift as if
/// it had none. The keys to copy are not here: the system tells them apart.
const KEYS: [(Modifiers, Key, Command); 32] = [
    (Modifiers::COMMAND, Key::O, Command::Open),
    (Modifiers::COMMAND, Key::G, Command::ChoosePage),
    (Modifiers::COMMAND, Key::Plus, Command::ZoomIn),
    (Modifiers::COMMAND, Key::Equals, Command::ZoomIn),
    (Modifiers::COMMAND, Key::Minus, Command::ZoomOut),
    (Modifiers::COMMAND, Key::Num0, Command::FitPage),
    (Modifiers::COMMAND, Key::Num1, Command::ActualSize),
    (Modifiers::COMMAND, Key::Num2, Command::FitWidth),
    (Modifiers::COMMAND, Key::Home, Command::FirstPage),
    (Modifiers::COMMAND, Key::End, Command::End),
    (Modifiers::COMMAND, Key::F, Command::Search),
    (Modifiers::COMMAND, Key::A, Command::SelectAll),
    (Modifiers::ALT, Key::ArrowLeft, Command::Back),
    (Modifiers::ALT, Key::ArrowRight, Command::Forward),
    (Modifiers::SHIFT, Key::F3, Command::PreviousMatch),
    (Modifiers::NONE, Key::F3, Command::NextMatch),
    (Modifiers::SHIFT, Key::Space, Command::ScreenUp),
    (Modifiers::NONE, Key::Space, Command::ScreenDown),
    (Modifiers::NONE, Key::ArrowRight, Command::NextPage),
    (Modifiers::NONE, Key::ArrowLeft, Command::PreviousPage),
    (Modifiers::NONE, Key::ArrowDown, Command::LineDown),
    (Modifiers::NONE, Key::ArrowUp, Command::LineUp),
    (Modifiers::NONE, Key::PageDown, Command::ScreenDown),
    (Modifiers::NONE, Key::PageUp, Command::ScreenUp),
    (Modifiers::NONE, Key::Home, Command::FirstPage),
    (Modifiers::NONE, Key::End, Command::End),
    (Modifiers::NONE, Key::F1, Command::Help),
    (Modifiers::NONE, Key::F4, Command::Thumbnails),
    (Modifiers::NONE, Key::F5, Command::Outline),
    (Modifiers::NONE, Key::F11, Command::FullScreen),
    (Modifiers::NONE, Key::F, Command::FullScreen),
    (Modifiers::NONE, Key::Escape, Command::Leave),
];

/// What the help says. The font of the window has no arrows.
pub const HELP: [(&str, &str); 17] = [
    ("Derecha  Izquierda", "Página siguiente y anterior"),
    ("Abajo  Arriba", "Bajar y subir un poco"),
    ("Espacio  Mayús+Espacio", "Bajar y subir una pantalla"),
    ("Inicio  Fin", "Principio y final del documento"),
    ("Ctrl+G", "Ir a una página"),
    ("Alt+Izquierda", "Volver a donde estabas"),
    ("Ctrl+F", "Buscar"),
    ("F3  Mayús+F3", "Resultado siguiente y anterior"),
    ("Ctrl+C  Ctrl+A", "Copiar y seleccionar todo"),
    ("Ctrl +  Ctrl −", "Acercar y alejar (o Ctrl y la rueda)"),
    ("Ctrl+0", "Página entera"),
    ("Ctrl+1", "Tamaño real"),
    ("Ctrl+2", "Ajustar al ancho"),
    ("F4  F5", "Miniaturas e índice"),
    ("F11  F", "Pantalla completa (Esc para salir)"),
    ("Ctrl+O", "Abrir otro archivo"),
    ("F1", "Esta ayuda"),
];

/// Whether a field may use the key: to write, or to move in the text or
/// choose it.
fn is_for_fields(modifiers: Modifiers, key: Key) -> bool {
    let is_function = matches!(key, Key::F1 | Key::F3 | Key::F4 | Key::F5 | Key::F11);
    let is_of_text = matches!(key, Key::Home | Key::End | Key::A);
    !is_function && (modifiers != Modifiers::COMMAND || is_of_text)
}

/// The command whose keys were pressed. A field or a button that has the
/// keyboard keeps the keys that mean something to it.
pub fn command(
    has_keyboard: bool,
    mut pressed: impl FnMut(Modifiers, Key) -> bool,
) -> Option<Command> {
    KEYS.into_iter()
        .filter(|(modifiers, key, _)| has_keyboard || !is_for_fields(*modifiers, *key))
        .find_map(|(modifiers, key, command)| pressed(modifiers, key).then_some(command))
}
