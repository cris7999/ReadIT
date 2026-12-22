//! What the user can ask for, and its keys.

use eframe::egui::{Key, Modifiers};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Open,
    NextPage,
    PreviousPage,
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
    FullScreen,
    /// Leaves the full screen.
    Leave,
    Help,
}

/// Those with more modifiers go first: egui accepts a key with Shift as if
/// it had none.
const KEYS: [(Modifiers, Key, Command); 25] = [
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
    (Modifiers::NONE, Key::F11, Command::FullScreen),
    (Modifiers::NONE, Key::F, Command::FullScreen),
    (Modifiers::NONE, Key::Escape, Command::Leave),
];

/// What the help says. The font of the window has no arrows.
pub const HELP: [(&str, &str); 13] = [
    ("Derecha  Izquierda", "Página siguiente y anterior"),
    ("Abajo  Arriba", "Bajar y subir un poco"),
    ("Espacio  Mayús+Espacio", "Bajar y subir una pantalla"),
    ("Inicio  Fin", "Principio y final del documento"),
    ("Ctrl+G", "Ir a una página"),
    ("Ctrl +  Ctrl −", "Acercar y alejar (o Ctrl y la rueda)"),
    ("Ctrl+0", "Página entera"),
    ("Ctrl+1", "Tamaño real"),
    ("Ctrl+2", "Ajustar al ancho"),
    ("F4", "Miniaturas"),
    ("F11  F", "Pantalla completa (Esc para salir)"),
    ("Ctrl+O", "Abrir otro archivo"),
    ("F1", "Esta ayuda"),
];

/// The command whose keys were pressed.
pub fn command(mut pressed: impl FnMut(Modifiers, Key) -> bool) -> Option<Command> {
    KEYS.into_iter()
        .find_map(|(modifiers, key, command)| pressed(modifiers, key).then_some(command))
}
