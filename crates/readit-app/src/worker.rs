//! The thread that opens a file and draws its pages, so that the window
//! never waits. Both sides only exchange messages.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use readit_core::document::Document;
use readit_core::page::Page;
use readit_render::display_list::{DisplayList, Skipped};
use readit_render::rasterizer::{Image, Rasterizer};
use readit_render::vello::VelloCpu;
use readit_render::{display_list, page_size};

/// A page to draw, with so many pixels per point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wish {
    pub page: usize,
    pub scale: f64,
}

#[derive(Debug)]
pub enum Event {
    /// The file is open; the width and height of each page, in points.
    Opened(Vec<(f64, f64)>),
    /// The file cannot be read; nothing else will come.
    Failed(String),
    Drawn(Wish, Result<Drawing, String>),
}

#[derive(Debug)]
pub struct Drawing {
    pub image: Image,
    pub missing: Vec<Skipped>,
}

/// The window's end. The thread finishes when it is dropped.
#[derive(Debug)]
pub struct Worker {
    pub events: Receiver<Event>,
    wishes: Sender<Vec<Wish>>,
}

impl Worker {
    /// Opens `path` in another thread. `notify` is called after each event.
    pub fn open(path: PathBuf, notify: impl Fn() + Send + 'static) -> Self {
        let (event_sender, events) = channel();
        let (wishes, wish_receiver) = channel();
        std::thread::spawn(move || {
            // Whether the window still listens.
            let tell = move |event| {
                let listens = event_sender.send(event).is_ok();
                notify();
                listens
            };
            match Artist::open(&path) {
                Ok(artist) => artist.work(&wish_receiver, tell),
                Err(problem) => {
                    tell(Event::Failed(problem));
                }
            }
        });
        Self { events, wishes }
    }

    /// The pages needed now, the most urgent first. What was not in the last
    /// list is forgotten, and drawn again when it comes back.
    pub fn wish(&self, wishes: Vec<Wish>) {
        // It fails only if the thread ended, and then nothing can be drawn.
        let _ = self.wishes.send(wishes);
    }
}

/// What the thread keeps.
struct Artist {
    doc: Document,
    pages: Vec<Page>,
    rasterizer: VelloCpu,
    /// The content of the pages in the last list, already interpreted.
    lists: HashMap<usize, DisplayList>,
    /// The scale of the last drawing of each page in the last list.
    drawn: HashMap<usize, f64>,
    /// What is left of the last list.
    pending: VecDeque<Wish>,
}

impl Artist {
    fn open(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        let doc = Document::from_bytes(bytes).map_err(|error| error.to_string())?;
        if doc.is_encrypted() {
            return Err("está cifrado, y ReadIT todavía no lee archivos cifrados".into());
        }
        let pages = doc.pages().map_err(|error| error.to_string())?;
        Ok(Self {
            doc,
            pages,
            rasterizer: VelloCpu::default(),
            lists: HashMap::new(),
            drawn: HashMap::new(),
            pending: VecDeque::new(),
        })
    }

    /// Draws what is wished until the window closes its end.
    fn work(mut self, wishes: &Receiver<Vec<Wish>>, tell: impl Fn(Event) -> bool) {
        let mut listens = tell(Event::Opened(self.pages.iter().map(page_size).collect()));
        while listens {
            if self.pending.is_empty() {
                let Ok(list) = wishes.recv() else {
                    return;
                };
                self.plan(list);
            }
            // Every list counts, since each one tells what to forget.
            wishes.try_iter().for_each(|list| self.plan(list));
            if let Some(wish) = self.pending.pop_front() {
                self.drawn.insert(wish.page, wish.scale);
                listens = tell(Event::Drawn(wish, self.draw(wish)));
            }
        }
    }

    fn plan(&mut self, list: Vec<Wish>) {
        let wished = |page: &usize| list.iter().any(|wish| wish.page == *page);
        self.lists.retain(|page, _| wished(page));
        self.drawn.retain(|page, _| wished(page));
        self.pending = list.into();
        self.pending
            .retain(|wish| self.drawn.get(&wish.page) != Some(&wish.scale));
    }

    fn draw(&mut self, wish: Wish) -> Result<Drawing, String> {
        let list = match self.lists.remove(&wish.page) {
            Some(list) => list,
            None => {
                let page = self.pages.get(wish.page).ok_or("no existe")?;
                display_list(&self.doc, page).map_err(|error| error.to_string())?
            }
        };
        let list = self.lists.entry(wish.page).or_insert(list);
        let image = self
            .rasterizer
            .render(list, wish.scale)
            .map_err(|error| error.to_string())?;
        Ok(Drawing {
            image,
            missing: list.skipped.iter().copied().collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_file::TestFile;
    use std::time::Duration;

    fn next(worker: &Worker) -> Event {
        let event = worker.events.recv_timeout(Duration::from_secs(20));
        event.expect("an event in time")
    }

    /// The page and size of the next drawing, and what it misses.
    fn next_drawing(worker: &Worker) -> (usize, (u16, u16), Vec<Skipped>) {
        match next(worker) {
            Event::Drawn(wish, Ok(Drawing { image, missing })) => {
                (wish.page, (image.width, image.height), missing)
            }
            other => panic!("not a drawing: {other:?}"),
        }
    }

    fn wish(page: usize, scale: f64) -> Wish {
        Wish { page, scale }
    }

    #[test]
    fn pages_are_drawn_in_the_order_they_are_wished() {
        let file = TestFile::with_pages(3);
        let (notify, notified) = channel();
        let worker = Worker::open(file.path(), move || {
            let _ = notify.send(());
        });
        let Event::Opened(sizes) = next(&worker) else {
            panic!("should open");
        };
        assert_eq!(sizes, [(100.0, 200.0), (101.0, 200.0), (102.0, 200.0)]);
        worker.wish(vec![wish(2, 1.0), wish(0, 2.0)]);
        assert_eq!(next_drawing(&worker), (2, (102, 200), vec![Skipped::Text]));
        assert_eq!(next_drawing(&worker), (0, (200, 400), vec![Skipped::Text]));
        assert_eq!(notified.iter().take(3).count(), 3);
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let file = TestFile::with_pages(3);
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        worker.wish(vec![wish(0, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 0);
        // Page 0 is already drawn at this scale.
        worker.wish(vec![wish(0, 1.0), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 1);
        worker.wish(vec![wish(0, 1.5), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).1, (150, 300));
        // Page 0 is forgotten when it is not in a list.
        worker.wish(vec![wish(1, 1.0)]);
        worker.wish(vec![wish(0, 1.5), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 0);
        worker.wish(vec![wish(1, 1.0), wish(2, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 2);
    }

    #[test]
    fn problems_are_told() {
        let missing = Worker::open("/definitely/not/here.pdf".into(), || {});
        assert!(matches!(next(&missing), Event::Failed(_)));
        let not_pdf = TestFile::new(b"hello, not a pdf");
        let worker = Worker::open(not_pdf.path(), || {});
        assert!(matches!(next(&worker), Event::Failed(_)));
        let file = TestFile::with_pages(1);
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        worker.wish(vec![wish(0, 1e9), wish(7, 1.0)]);
        assert!(matches!(next(&worker), Event::Drawn(_, Err(_))));
    }
}
