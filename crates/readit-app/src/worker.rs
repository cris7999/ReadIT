//! The thread that opens a file and draws its pages, so that the window
//! never waits. Both sides only exchange messages.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use eframe::egui::ColorImage;
use readit_core::Password;
use readit_core::document::Document;
use readit_core::error::{Error, ErrorKind};
use readit_core::moment::Moment;
use readit_core::navigation::Navigator;
use readit_core::page::Page;
use readit_core::signature::{SignError, Signature, Signer};
use readit_render::display_list::{DisplayList, Skipped};
use readit_render::page_text::{PageText, Query};
use readit_render::rasterizer::{Area, NoImage, Rasterizer, Stop};
use readit_render::vello::VelloCpu;
use readit_render::{Cache, area_in_page, page_size};

use crate::guide::{self, Heading, Link};
use crate::search::Match;
use crate::selection::Selection;
use crate::stamp::Stamp;
use crate::view::{Part, Wish};

/// Most letters of the pages kept to use them again: 130 MB.
const MAX_KEPT_LETTERS: usize = 4 << 20;

/// What the window asks for. Each kind replaces the one before. Some have
/// passwords, which are not for logs.
enum Order {
    /// Another password to open the file.
    Unlock(String),
    Draw(Request),
    /// `None` to stop.
    Search(Option<SearchOrder>),
    Copy(Selection),
    Protect(Protection),
    /// To save a copy with a signature.
    Sign(Box<Stamp>, PathBuf),
}

/// A copy with a password, and where to save it.
struct Protection {
    password: String,
    path: PathBuf,
}

#[derive(Debug)]
pub struct SearchOrder {
    pub id: u64,
    pub query: Query,
    /// The first page to look at.
    pub start: usize,
}

/// What the window needs and what it already has.
#[derive(Debug)]
pub struct Request {
    /// The most urgent first.
    pub wishes: Vec<Wish>,
    pub shown: Vec<Wish>,
}

impl Request {
    /// The pages that are in the window, or almost, and not only as
    /// thumbnails.
    fn open_pages(&self) -> impl Iterator<Item = usize> {
        let wishes = self.wishes.iter();
        let open = wishes.filter(|wish| wish.part != Part::Thumbnail);
        open.map(|wish| wish.page)
    }

    pub fn has_open(&self, page: usize) -> bool {
        self.open_pages().any(|open| open == page)
    }
}

#[derive(Debug)]
pub enum Event {
    /// The file is open; the width and height of each page, in points.
    Opened(Vec<(f64, f64)>),
    /// Once, after opening, if the document has one.
    Outline(Vec<Heading>),
    /// What the search with this number found in a page.
    Searched(u64, usize, Vec<Match>),
    /// The text of an open page, once for each time it is opened.
    Read(usize, Arc<PageText>),
    /// The text that was asked for, to copy it.
    Copied(String),
    /// The file needs a password; `is_retry` if the one given is not right.
    Locked {
        is_retry: bool,
    },
    /// Whether the copy with a password was saved.
    Protected(Result<(), String>),
    /// Where the copy with a signature was saved.
    Signed(Result<PathBuf, String>),
    /// The file cannot be read; nothing else will come.
    Failed(String),
    Drawn(Wish, Result<Drawing, String>),
}

#[derive(Debug)]
pub struct Drawing {
    pub image: ColorImage,
    pub missing: Vec<Skipped>,
    /// Only with whole pages.
    pub links: Vec<Link>,
}

/// The window's end. The thread finishes when it is dropped.
#[derive(Debug)]
pub struct Worker {
    pub events: Receiver<Event>,
    orders: Sender<Order>,
    /// Whether there is a request that the thread has not seen.
    has_request: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The thread does not have to finish what it draws.
        self.ask(Request {
            wishes: Vec::new(),
            shown: Vec::new(),
        });
    }
}

impl Worker {
    /// Opens `path` in another thread. `notify` is called after each event.
    pub fn open(path: PathBuf, notify: impl Fn() + Send + 'static) -> Self {
        let (event_sender, events) = channel();
        let (orders, order_receiver) = channel();
        let has_request = Arc::new(AtomicBool::new(false));
        let inbox_has_request = Arc::clone(&has_request);
        std::thread::spawn(move || {
            // Whether the window still listens.
            let tell = move |event| {
                let listens = event_sender.send(event).is_ok();
                notify();
                listens
            };
            if let Some(artist) = unlock(&path, &order_receiver, &tell) {
                artist.work(Inbox::new(order_receiver, inbox_has_request), tell);
            }
        });
        Self {
            events,
            orders,
            has_request,
        }
    }

    /// Asks for drawings, instead of those of the last request.
    pub fn ask(&self, request: Request) {
        // It fails only if the thread ended, and then nothing can be drawn.
        let _ = self.orders.send(Order::Draw(request));
        self.has_request.store(true, Ordering::Release);
    }

    /// Searches in every page, when there is nothing to draw.
    pub fn search(&self, search: Option<SearchOrder>) {
        let _ = self.orders.send(Order::Search(search));
    }

    /// Tries another password.
    pub fn unlock(&self, password: String) {
        let _ = self.orders.send(Order::Unlock(password));
    }

    /// Saves in `path` a copy that needs `password`.
    pub fn protect(&self, password: String, path: PathBuf) {
        let _ = self
            .orders
            .send(Order::Protect(Protection { password, path }));
    }

    /// Saves in `path` a copy with `stamp` in its place.
    pub fn sign(&self, stamp: Stamp, path: PathBuf) {
        let _ = self.orders.send(Order::Sign(Box::new(stamp), path));
    }

    /// Asks for the text chosen.
    pub fn copy(&self, selection: Selection) {
        let _ = self.orders.send(Order::Copy(selection));
    }
}

/// The orders that the thread has not obeyed.
struct Inbox {
    orders: Receiver<Order>,
    /// Those that came during a drawing.
    waiting: Vec<Order>,
    /// Whether there may be a request in `orders`: it is much faster to look
    /// here.
    has_request: Arc<AtomicBool>,
}

impl Inbox {
    fn new(orders: Receiver<Order>, has_request: Arc<AtomicBool>) -> Self {
        Self {
            orders,
            waiting: Vec::new(),
            has_request,
        }
    }

    /// Waits until there is an order. `false` if there will be no more.
    fn wait(&mut self) -> bool {
        if self.waiting.is_empty() {
            self.waiting.extend(self.orders.recv());
        }
        !self.waiting.is_empty()
    }

    /// All the orders there are, from the first one.
    fn take(&mut self) -> Vec<Order> {
        let mut orders = std::mem::take(&mut self.waiting);
        orders.extend(self.orders.try_iter());
        orders
    }
}

/// What there is to draw.
#[derive(Debug, Clone, Default)]
struct Agenda {
    /// What was drawn of the last request. The window may not have it yet.
    drawn: Vec<Wish>,
    /// What is left of the last request.
    pending: VecDeque<Wish>,
}

impl Agenda {
    fn follow(&mut self, Request { wishes, shown }: &Request) {
        self.drawn.retain(|wish| wishes.contains(wish));
        let is_left = |wish: &&Wish| !self.drawn.contains(wish) && !shown.contains(wish);
        self.pending = wishes.iter().filter(is_left).copied().collect();
    }

    /// Whether to leave `wish` half drawn: another page goes first, or the
    /// window would not take it. With another zoom it does, until it has the
    /// right one: if not, nothing would be seen while the zoom changes.
    fn leaves(&self, wish: &Wish) -> bool {
        let is_first = self.pending.front().map(|first| first.page) == Some(wish.page);
        let key = |wish: &Wish| (wish.page, wish.slot());
        !is_first || !self.pending.iter().any(|left| key(left) == key(wish))
    }
}

/// Opens a file, with the passwords that the window gives if it needs one.
/// `None` if it cannot, or if the window is gone.
fn unlock(path: &Path, orders: &Receiver<Order>, tell: &impl Fn(Event) -> bool) -> Option<Artist> {
    let mut password = None;
    loop {
        let problem = match Artist::open(path, password.as_deref().unwrap_or_default()) {
            Ok(artist) => return Some(artist),
            Err(problem) => problem,
        };
        let is_retry = password.is_some();
        let event = match problem {
            Problem::Locked => Event::Locked { is_retry },
            Problem::Other(problem) => {
                tell(Event::Failed(problem));
                return None;
            }
        };
        if !tell(event) {
            return None;
        }
        password = orders.iter().find_map(|order| match order {
            Order::Unlock(password) => Some(password),
            _ => None,
        });
        password.as_ref()?;
    }
}

/// Why a file does not open.
enum Problem {
    /// It needs another password.
    Locked,
    Other(String),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        match error.kind {
            ErrorKind::PasswordNeeded => Problem::Locked,
            ErrorKind::UnsupportedEncryption => {
                Problem::Other("está cifrado de una forma que ReadIT no conoce".into())
            }
            _ => Problem::Other(error.to_string()),
        }
    }
}

/// Why a copy cannot be made.
fn explain(error: &Error) -> String {
    match error.kind {
        ErrorKind::PasswordNeeded => "tiene adjuntos cifrados con otra contraseña".into(),
        _ => format!("una parte del archivo está dañada ({error})"),
    }
}

/// The text chosen, while it is gathered page by page.
struct Copying {
    selection: Selection,
    next_page: usize,
    text: String,
}

/// What the thread keeps.
struct Artist {
    doc: Document,
    /// The one that opens the file, to check the copies.
    password: String,
    pages: Vec<Page>,
    navigator: Navigator,
    rasterizer: VelloCpu,
    /// What the pages share.
    cache: Cache,
    /// The content of the pages in the last request, already interpreted.
    lists: HashMap<usize, DisplayList>,
    agenda: Agenda,
    /// What to search for and how many pages are done.
    search: Option<(SearchOrder, usize)>,
    /// The open pages whose text the window does not have, and those that it
    /// has.
    unread: VecDeque<usize>,
    read: HashSet<usize>,
    copying: Option<Copying>,
    protection: Option<Protection>,
    signing: Option<(Box<Stamp>, PathBuf)>,
    texts: HashMap<usize, Arc<PageText>>,
    /// How many more letters may be kept.
    letters_left: usize,
}

impl Artist {
    fn open(path: &Path, password: &str) -> Result<Self, Problem> {
        let bytes = std::fs::read(path).map_err(|error| Problem::Other(error.to_string()))?;
        let doc = Document::open(bytes, password)?;
        let pages = doc.pages()?;
        Ok(Self {
            doc,
            password: password.to_string(),
            navigator: Navigator::new(&pages),
            pages,
            rasterizer: VelloCpu::default(),
            cache: Cache::default(),
            lists: HashMap::new(),
            agenda: Agenda::default(),
            search: None,
            unread: VecDeque::new(),
            read: HashSet::new(),
            copying: None,
            protection: None,
            signing: None,
            texts: HashMap::new(),
            letters_left: MAX_KEPT_LETTERS,
        })
    }

    /// Does what is asked until the window closes its end.
    fn work(mut self, mut inbox: Inbox, tell: impl Fn(Event) -> bool) {
        let mut listens = tell(Event::Opened(self.pages.iter().map(page_size).collect()));
        let outline = guide::outline(&self.navigator, &self.doc, &self.pages);
        if !outline.is_empty() {
            listens = listens && tell(Event::Outline(outline));
        }
        while listens {
            if self.is_idle() && !inbox.wait() {
                return;
            }
            // Every order counts, since each one tells what to forget.
            inbox.take().into_iter().for_each(|order| self.obey(order));
            if let Some(wish) = self.agenda.pending.pop_front() {
                if let Some(drawing) = self.draw(wish, &mut inbox) {
                    self.agenda.drawn.push(wish);
                    listens = tell(Event::Drawn(wish, drawing));
                }
            } else if let Some(protection) = self.protection.take() {
                listens = tell(Event::Protected(self.protect(&protection)));
            } else if let Some((stamp, path)) = self.signing.take() {
                let signed = self.sign(&stamp, &path);
                listens = tell(Event::Signed(signed.map(|()| path)));
            } else if let Some(event) = self.use_text() {
                listens = tell(event);
            }
        }
    }

    fn is_idle(&self) -> bool {
        self.agenda.pending.is_empty()
            && self.unread.is_empty()
            && self.copying.is_none()
            && self.protection.is_none()
            && self.signing.is_none()
            && self.search.is_none()
    }

    /// Saves a copy with a password.
    fn protect(&self, Protection { password, path }: &Protection) -> Result<(), String> {
        let new = Password::new(password).ok_or("la contraseña está vacía")?;
        let bytes = self.doc.protected(&new).map_err(|error| explain(&error))?;
        self.save(bytes, password, path)
    }

    /// Saves a copy with a signature.
    fn sign(&self, stamp: &Stamp, path: &Path) -> Result<(), String> {
        let (page, area) = stamp.place.as_ref().ok_or("no tiene un sitio")?;
        let page = self.pages.get(*page).ok_or("la página no existe")?;
        let signature = Signature {
            mark: &stamp.mark,
            page,
            area: area_in_page(page, area).ok_or("la página no tiene tamaño")?,
            moment: Moment::from(SystemTime::now()),
            signer: stamp.signer.as_deref().map(|signer| signer as &dyn Signer),
        };
        let bytes = self.doc.signed(&signature).map_err(|error| match error {
            SignError::Document(error) => explain(&error),
            SignError::Forbidden => "quien lo hizo no permite añadir firmas".into(),
            SignError::Signer(problem) => format!("el certificado no responde ({problem})"),
        })?;
        self.save(bytes, &self.password, path)
    }

    /// Saves a copy. It takes the place of another file only when it is
    /// whole, and once it is known that it opens.
    fn save(&self, bytes: Vec<u8>, password: &str, path: &Path) -> Result<(), String> {
        let copy = Document::open(bytes.clone(), password);
        let pages = copy.and_then(|copy| copy.pages());
        if pages.map_err(|error| explain(&error))?.len() != self.pages.len() {
            return Err("la copia no tiene las mismas páginas".into());
        }
        let mut unfinished = path.to_path_buf().into_os_string();
        unfinished.push(".part");
        let saved =
            std::fs::write(&unfinished, bytes).and_then(|()| std::fs::rename(&unfinished, path));
        saved.map_err(|error| {
            // It may not even exist.
            let _ = std::fs::remove_file(&unfinished);
            error.to_string()
        })
    }

    /// Does a piece of what needs the text of the pages, which waits for the
    /// drawings.
    fn use_text(&mut self) -> Option<Event> {
        if let Some(page) = self.unread.pop_front() {
            return self
                .read
                .insert(page)
                .then(|| Event::Read(page, self.text(page)));
        }
        if let Some(copying) = self.copying.take() {
            return self.copy_page(copying);
        }
        self.search_page()
    }

    /// Adds a page to the text, which is told when it is whole.
    fn copy_page(&mut self, mut copying: Copying) -> Option<Event> {
        let page = copying.next_page;
        if page >= self.pages.len() || page > copying.selection.last_page() {
            return (!copying.text.is_empty()).then_some(Event::Copied(copying.text));
        }
        let text = self.text(page);
        let chosen = text.written(copying.selection.in_page(page));
        if !chosen.is_empty() && !copying.text.is_empty() {
            copying.text.push('\n');
        }
        copying.text.push_str(chosen);
        copying.next_page += 1;
        self.copying = Some(copying);
        None
    }

    /// The text of a page, kept if there is space.
    fn text(&mut self, page: usize) -> Arc<PageText> {
        if let Some(text) = self.texts.get(&page) {
            return Arc::clone(text);
        }
        let text = self.pages.get(page);
        let text = text.map(|page| self.cache.page_text(&self.doc, page));
        // What cannot be read has no text.
        let text = Arc::new(text.and_then(Result::ok).unwrap_or_default());
        if self.letters_left > 0 {
            self.letters_left = self.letters_left.saturating_sub(text.len());
            self.texts.insert(page, Arc::clone(&text));
        }
        text
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Draw(request) => self.plan(request),
            // Only while the file opens.
            Order::Unlock(_) => {}
            Order::Protect(protection) => self.protection = Some(protection),
            Order::Sign(stamp, path) => self.signing = Some((stamp, path)),
            Order::Search(search) => self.search = search.map(|search| (search, 0)),
            Order::Copy(selection) => {
                self.copying = Some(Copying {
                    selection,
                    next_page: selection.first_page(),
                    text: String::new(),
                });
            }
        }
    }

    /// Searches in the next page: from the first one to the end, and then
    /// from the start of the document.
    fn search_page(&mut self) -> Option<Event> {
        let count = self.pages.len();
        let (search, done) = self.search.take()?;
        if done >= count {
            return None;
        }
        let page = (search.start + done) % count;
        let text = self.text(page);
        let event = Event::Searched(search.id, page, text.find(&search.query));
        self.search = Some((search, done + 1));
        Some(event)
    }

    fn plan(&mut self, request: Request) {
        self.lists.retain(|page, _| request.has_open(*page));
        self.read.retain(|page| request.has_open(*page));
        self.unread = request.open_pages().collect();
        self.unread.retain(|page| !self.read.contains(page));
        self.agenda.follow(&request);
    }

    /// `None` if a new request arrived and it is better to leave it.
    fn draw(&mut self, wish: Wish, inbox: &mut Inbox) -> Option<Result<Drawing, String>> {
        let has_request = Arc::clone(&inbox.has_request);
        let news = Mutex::new((self.agenda.clone(), inbox));
        let leaves = || {
            if !has_request.load(Ordering::Relaxed) {
                return false;
            }
            let mut news = news.lock().unwrap_or_else(PoisonError::into_inner);
            let (agenda, inbox) = &mut *news;
            // Before looking, so that no request is missed.
            if !has_request.swap(false, Ordering::Acquire) {
                return false;
            }
            // There may be none, if it was taken before this drawing.
            let mut is_new = false;
            for order in inbox.orders.try_iter() {
                if let Order::Draw(request) = &order {
                    agenda.follow(request);
                    is_new = true;
                }
                inbox.waiting.push(order);
            }
            is_new && agenda.leaves(&wish)
        };
        self.draw_unless(wish, &Stop::new(&leaves)).transpose()
    }

    /// `None` if it stops.
    fn draw_unless(&mut self, wish: Wish, stop: &Stop) -> Result<Option<Drawing>, String> {
        let page = self.pages.get(wish.page).ok_or("no existe")?;
        let known = self.lists.remove(&wish.page);
        // Pages seen only as thumbnails are many, and not worth their memory.
        let is_kept = known.is_some() || wish.part != Part::Thumbnail;
        let list = match known {
            Some(list) => list,
            None => {
                let list = self.cache.display_list(&self.doc, page);
                list.map_err(|error| error.to_string())?
            }
        };
        let area = match wish.part {
            Part::Whole | Part::Thumbnail => Area::whole(&list, wish.scale),
            Part::Detail(area) => Ok(area),
        };
        let rasterizer = &mut self.rasterizer;
        let image = area.and_then(|area| rasterizer.render_unless(&list, wish.scale, area, stop));
        let missing = list.skipped.iter().copied().collect();
        if is_kept {
            self.lists.insert(wish.page, list);
        }
        let image = match image {
            Err(NoImage::Stopped) => return Ok(None),
            image => image.map_err(|error| error.to_string())?,
        };
        let links = match wish.part {
            Part::Whole => guide::links(&self.navigator, &self.doc, &self.pages, page),
            _ => Vec::new(),
        };
        let size = [image.width.into(), image.height.into()];
        Ok(Some(Drawing {
            image: ColorImage::from_rgba_premultiplied(size, &image.rgba),
            missing,
            links,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::Place;
    use crate::test_file::TestFile;
    use std::time::Duration;

    /// The next event, but for the texts of the pages.
    fn next(worker: &Worker) -> Event {
        loop {
            let event = worker.events.recv_timeout(Duration::from_secs(20));
            match event.expect("an event in time") {
                Event::Read(..) => {}
                event => return event,
            }
        }
    }

    /// The page and size of the next drawing, and what it misses.
    fn next_drawing(worker: &Worker) -> (usize, [usize; 2], Vec<Skipped>) {
        match next(worker) {
            Event::Drawn(wish, Ok(Drawing { image, missing, .. })) => {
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
    fn what_is_not_needed_is_left_half_drawn() {
        let detail = |page| Wish {
            part: Part::Detail(Area {
                left: 0,
                top: 0,
                width: 9,
                height: 9,
            }),
            ..wish(page, 9.0)
        };
        let has = Vec::new;
        // While the page 1 is drawn: what is wished, what the window has and
        // whether it is left.
        for (wishes, shown, expected) in [
            (vec![wish(1, 1.0), wish(2, 1.0)], has(), false),
            // Another zoom.
            (vec![wish(1, 2.0)], has(), false),
            (vec![detail(1), wish(1, 2.0)], has(), false),
            (vec![detail(1)], has(), true),
            // The window went back to a zoom that it has.
            (vec![wish(1, 2.0)], vec![wish(1, 2.0)], true),
            // The page 1 is only near.
            (vec![wish(2, 1.0), wish(1, 1.0)], has(), true),
            (vec![wish(2, 1.0), wish(1, 1.0)], vec![wish(2, 1.0)], false),
            (vec![wish(2, 1.0)], has(), true),
            (vec![], has(), true),
        ] {
            let file = TestFile::with_pages(3);
            let Ok(mut artist) = Artist::open(&file.path(), "") else {
                panic!("should open");
            };
            let (orders, receiver) = channel();
            let has_request = Arc::new(AtomicBool::new(true));
            let mut inbox = Inbox::new(receiver, has_request);
            let case = format!("{wishes:?} {shown:?}");
            let draw = Order::Draw(Request { wishes, shown });
            orders.send(draw).expect("an open channel");
            orders.send(Order::Search(None)).expect("an open channel");
            let drawing = artist.draw(wish(1, 1.0), &mut inbox);
            assert_eq!(drawing.is_none(), expected, "{case}");
            // No order is lost, nor obeyed before the others, and nobody waits
            // for more.
            assert!(inbox.wait());
            let orders = inbox.take();
            assert!(matches!(orders[..], [Order::Draw(_), Order::Search(None)]));
        }
    }

    #[test]
    fn a_request_already_seen_stops_nothing() {
        let file = TestFile::with_pages(3);
        let Ok(mut artist) = Artist::open(&file.path(), "") else {
            panic!("should open");
        };
        let (_orders, receiver) = channel();
        let mut inbox = Inbox::new(receiver, Arc::new(AtomicBool::new(true)));
        assert!(artist.draw(wish(1, 1.0), &mut inbox).is_some());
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
        let area = Area {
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
    fn a_search_starts_at_a_page_and_goes_around() {
        let file = TestFile::with_guide();
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        assert!(matches!(next(&worker), Event::Outline(_)));
        for (id, words, times) in [(1, "S", [1, 0, 0, 2, 0, 1]), (2, "x", [0; 6])] {
            let query = Query::new(words).expect("something to search");
            worker.search(Some(SearchOrder {
                id,
                query,
                start: 2,
            }));
            for (expected, times) in [2, 3, 4, 5, 0, 1].into_iter().zip(times) {
                let Event::Searched(found_id, page, matches) = next(&worker) else {
                    panic!("should search");
                };
                assert_eq!((found_id, page, matches.len()), (id, expected, times));
            }
        }
        // It still draws.
        ask(&worker, vec![wish(0, 1.0)]);
        assert_eq!(next_drawing(&worker).0, 0);
    }

    #[test]
    fn the_text_of_open_pages_comes_after_their_drawings() {
        let file = TestFile::with_guide();
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        assert!(matches!(next(&worker), Event::Outline(_)));
        let thumbnail = Wish {
            part: Part::Thumbnail,
            ..wish(4, 0.5)
        };
        let events = |wishes: Vec<Wish>, count: usize| -> Vec<String> {
            ask(&worker, wishes);
            let events = (0..count).map(|_| {
                let event = worker.events.recv_timeout(Duration::from_secs(20));
                match event.expect("an event in time") {
                    Event::Drawn(wish, _) => format!("drawn {}", wish.page),
                    Event::Read(page, text) => format!("{page} {}", text.written(0..99)),
                    other => panic!("not expected: {other:?}"),
                }
            });
            events.collect()
        };
        let first = events(vec![wish(1, 1.0), wish(2, 1.0), thumbnail], 5);
        let expected = ["drawn 1", "drawn 2", "drawn 4", "1 dos", "2 tres Canción"];
        assert_eq!(first, expected);
        // Only again if the page was closed.
        assert_eq!(events(vec![wish(1, 2.0)], 1), ["drawn 1"]);
        let again = events(vec![wish(1, 2.0), wish(2, 1.0)], 2);
        assert_eq!(again, ["drawn 2", "2 tres Canción"]);
    }

    #[test]
    fn the_text_chosen_is_copied_from_every_page() {
        let file = TestFile::with_guide();
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        assert!(matches!(next(&worker), Event::Outline(_)));
        let place = |page, letter| Place { page, letter };
        for (start, end, expected) in [
            (place(1, 1), place(2, 4), "os\ntres"),
            (place(5, 2), place(9, 1), "is"),
        ] {
            // Nothing chosen says nothing.
            worker.copy(Selection::new(start, start));
            worker.copy(Selection::new(start, end));
            let Event::Copied(text) = next(&worker) else {
                panic!("should copy");
            };
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn a_file_with_a_password_opens_with_it() {
        let file = TestFile::with_password();
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Locked { is_retry: false }));
        // What is not a password waits for nothing.
        ask(&worker, vec![wish(0, 1.0)]);
        worker.unlock("no es".into());
        assert!(matches!(next(&worker), Event::Locked { is_retry: true }));
        worker.unlock("dueño".into());
        let Event::Opened(sizes) = next(&worker) else {
            panic!("should open");
        };
        assert_eq!(sizes, [(100.0, 200.0)]);
        // The window may close without giving any.
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Locked { .. }));
    }

    #[test]
    fn a_copy_with_a_password_is_saved_whole_or_not_at_all() {
        let file = TestFile::with_guide();
        let worker = Worker::open(file.path(), || {});
        assert!(matches!(next(&worker), Event::Opened(_)));
        assert!(matches!(next(&worker), Event::Outline(_)));
        let copy = TestFile::new(b"what was there before");
        worker.protect("clave".into(), copy.path());
        assert!(matches!(next(&worker), Event::Protected(Ok(()))));
        let bytes = std::fs::read(copy.path()).expect("the copy");
        assert!(Document::from_bytes(bytes.clone()).is_err());
        let doc = Document::open(bytes, "clave").expect("should open");
        assert_eq!(doc.pages().expect("pages").len(), 6);
        for (password, path) in [("a", "/definitely/not/here.pdf".into()), ("", copy.path())] {
            worker.protect(password.into(), path);
            assert!(matches!(next(&worker), Event::Protected(Err(_))));
        }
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
