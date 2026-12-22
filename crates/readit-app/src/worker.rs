//! The thread that opens a file and draws its pages, so that the window
//! never waits. Both sides only exchange messages.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::ColorImage;
use readit_core::document::Document;
use readit_core::page::Page;
use readit_render::display_list::{DisplayList, Skipped};
use readit_render::rasterizer::Rasterizer;
use readit_render::vello::VelloCpu;
use readit_render::{display_list, page_size};

use crate::view::{Part, Wish};

/// What the window needs and what it already has.
#[derive(Debug)]
pub struct Request {
    /// The most urgent first.
    pub wishes: Vec<Wish>,
    pub shown: Vec<Wish>,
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
    pub image: ColorImage,
    pub missing: Vec<Skipped>,
}

/// The window's end. The thread finishes when it is dropped.
#[derive(Debug)]
pub struct Worker {
    pub events: Receiver<Event>,
    requests: Sender<Request>,
}

impl Worker {
    /// Opens `path` in another thread. `notify` is called after each event.
    pub fn open(path: PathBuf, notify: impl Fn() + Send + 'static) -> Self {
        let (event_sender, events) = channel();
        let (requests, request_receiver) = channel();
        std::thread::spawn(move || {
            // Whether the window still listens.
            let tell = move |event| {
                let listens = event_sender.send(event).is_ok();
                notify();
                listens
            };
            match Artist::open(&path) {
                Ok(artist) => artist.work(&request_receiver, tell),
                Err(problem) => {
                    tell(Event::Failed(problem));
                }
            }
        });
        Self { events, requests }
    }

    /// Asks for drawings, instead of those of the last request.
    pub fn ask(&self, request: Request) {
        // It fails only if the thread ended, and then nothing can be drawn.
        let _ = self.requests.send(request);
    }
}

/// What the thread keeps.
struct Artist {
    doc: Document,
    pages: Vec<Page>,
    rasterizer: VelloCpu,
    /// The content of the pages in the last request, already interpreted.
    lists: HashMap<usize, DisplayList>,
    /// What was drawn of the last request. The window may not have it yet.
    drawn: Vec<Wish>,
    /// What is left of the last request.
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
            drawn: Vec::new(),
            pending: VecDeque::new(),
        })
    }

    /// Draws what is asked until the window closes its end.
    fn work(mut self, requests: &Receiver<Request>, tell: impl Fn(Event) -> bool) {
        let mut listens = tell(Event::Opened(self.pages.iter().map(page_size).collect()));
        while listens {
            if self.pending.is_empty() {
                let Ok(request) = requests.recv() else {
                    return;
                };
                self.plan(request);
            }
            // Every request counts, since each one tells what to forget.
            requests.try_iter().for_each(|request| self.plan(request));
            if let Some(wish) = self.pending.pop_front() {
                self.drawn.push(wish);
                listens = tell(Event::Drawn(wish, self.draw(wish)));
            }
        }
    }

    fn plan(&mut self, Request { wishes, shown }: Request) {
        let is_open = |page: &usize| {
            let mut wishes = wishes.iter().filter(|wish| wish.part != Part::Thumbnail);
            wishes.any(|wish| wish.page == *page)
        };
        self.lists.retain(|page, _| is_open(page));
        self.drawn.retain(|wish| wishes.contains(wish));
        self.pending = wishes.into();
        self.pending
            .retain(|wish| !self.drawn.contains(wish) && !shown.contains(wish));
    }

    fn draw(&mut self, wish: Wish) -> Result<Drawing, String> {
        let known = self.lists.remove(&wish.page);
        // Pages seen only as thumbnails are many, and not worth their memory.
        let is_kept = known.is_some() || wish.part != Part::Thumbnail;
        let list = match known {
            Some(list) => list,
            None => {
                let page = self.pages.get(wish.page).ok_or("no existe")?;
                display_list(&self.doc, page).map_err(|error| error.to_string())?
            }
        };
        let image = match wish.part {
            Part::Whole | Part::Thumbnail => self.rasterizer.render(&list, wish.scale),
            Part::Detail(area) => self.rasterizer.render_area(&list, wish.scale, area),
        };
        let missing = list.skipped.iter().copied().collect();
        if is_kept {
            self.lists.insert(wish.page, list);
        }
        let image = image.map_err(|error| error.to_string())?;
        let size = [image.width.into(), image.height.into()];
        Ok(Drawing {
            image: ColorImage::from_rgba_premultiplied(size, &image.rgba),
            missing,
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
    fn next_drawing(worker: &Worker) -> (usize, [usize; 2], Vec<Skipped>) {
        match next(worker) {
            Event::Drawn(wish, Ok(Drawing { image, missing })) => {
                (wish.page, image.resolution(), missing)
            }
            other => panic!("not a drawing: {other:?}"),
        }
    }

    fn wish(page: usize, scale: f64) -> Wish {
        Wish {
            page,
            scale,
            part: Part::Whole,
        }
    }

    /// Asks for drawings without having any.
    fn ask(worker: &Worker, wishes: Vec<Wish>) {
        let shown = Vec::new();
        worker.ask(Request { wishes, shown });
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
        ask(&worker, vec![wish(2, 1.0), wish(0, 2.0)]);
        assert_eq!(next_drawing(&worker), (2, [102, 200], vec![Skipped::Text]));
        assert_eq!(next_drawing(&worker), (0, [200, 400], vec![Skipped::Text]));
        assert_eq!(notified.iter().take(3).count(), 3);
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let file = TestFile::with_pages(3);
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        ask(&worker, vec![wish(0, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 0);
        // Page 0 is already drawn at this scale.
        ask(&worker, vec![wish(0, 1.0), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 1);
        ask(&worker, vec![wish(0, 1.5), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).1, [150, 300]);
        // Page 0 is forgotten when it is not in a list.
        ask(&worker, vec![wish(1, 1.0)]);
        ask(&worker, vec![wish(0, 1.5), wish(1, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 0);
        ask(&worker, vec![wish(1, 1.0), wish(2, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 2);
    }

    #[test]
    fn what_the_window_has_is_not_drawn_again() {
        let file = TestFile::with_pages(3);
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        worker.ask(Request {
            wishes: vec![wish(0, 1.0), wish(1, 1.0), wish(2, 1.0)],
            shown: vec![wish(0, 1.0), wish(1, 3.0)],
        });
        assert_eq!(next_drawing(&worker).0, 1);
        assert_eq!(next_drawing(&worker).0, 2);
    }

    #[test]
    fn parts_and_thumbnails_are_drawn_too() {
        let file = TestFile::with_pages(3);
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        let area = readit_render::rasterizer::Area {
            left: 100,
            top: 0,
            width: 70,
            height: 30,
        };
        let part = |part| Wish {
            part,
            ..wish(1, 50.0)
        };
        let thumbnail = Wish {
            scale: 0.5,
            ..part(Part::Thumbnail)
        };
        ask(&worker, vec![part(Part::Detail(area)), thumbnail]);
        assert_eq!(next_drawing(&worker).1, [70, 30]);
        assert_eq!(next_drawing(&worker).1, [51, 100]);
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
        ask(&worker, vec![wish(0, 1e9), wish(7, 1.0)]);
        assert!(matches!(next(&worker), Event::Drawn(_, Err(_))));
    }
}
