//! What takes long goes in another thread, so that the window keeps drawing.

use std::sync::mpsc::{Receiver, channel};

use eframe::egui::Context;

pub fn in_a_thread<T: Send + 'static>(
    ctx: Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        // The window may be gone by now.
        let _ = sender.send(work());
        ctx.request_repaint();
    });
    receiver
}
