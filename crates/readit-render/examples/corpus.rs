//! Draws the first pages of every PDF of a folder: `corpus FOLDER`. For each
//! one it prints the file, the page, a number that changes if a pixel or a
//! letter does, and the milliseconds it took to read, draw and find its text.
//! `scripts/corpus.sh` compares them with another version.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use readit_core::document::Document;
use readit_render::rasterizer::Rasterizer;
use readit_render::vello::VelloCpu;
use readit_render::{Cache, page_text};

const PAGES: usize = 3;
const SCALE: f64 = 2.0;

fn main() {
    let folder = std::env::args_os().nth(1).expect("a folder with PDF files");
    let files = std::fs::read_dir(folder).expect("a folder that can be read");
    let mut files: Vec<PathBuf> = files.flatten().map(|file| file.path()).collect();
    files.retain(|file| file.extension().is_some_and(|extension| extension == "pdf"));
    files.sort();
    for file in files {
        // One that fails must not hide the others.
        if catch_unwind(AssertUnwindSafe(|| measure(&file))).is_err() {
            println!("{} - panic 0 0 0", name(&file));
        }
    }
}

fn name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    name.replace(char::is_whitespace, "_")
}

fn measure(file: &Path) {
    let name = name(file);
    let bytes = std::fs::read(file).expect("a file that can be read");
    let opened = Document::from_bytes(bytes).and_then(|doc| Ok((doc.pages()?, doc)));
    let Ok((pages, doc)) = opened else {
        println!("{name} - closed 0 0 0");
        return;
    };
    let mut rasterizer = VelloCpu::default();
    let mut cache = Cache::default();
    for (number, page) in (1..).zip(pages.iter().take(PAGES)) {
        let mut hasher = DefaultHasher::new();
        let (list, read) = timed(|| cache.display_list(&doc, page));
        let (image, draw) = timed(|| rasterizer.render(list.as_ref().ok()?, SCALE).ok());
        // What is missing counts too: a limit may hide it.
        if let Ok(list) = &list {
            format!("{:?}", list.skipped).hash(&mut hasher);
        }
        if let Some(image) = image {
            (image.width, image.height, image.rgba).hash(&mut hasher);
        }
        let (text, find) = timed(|| page_text(&doc, page));
        format!("{text:?}").hash(&mut hasher);
        let [read, draw, find] = [read, draw, find].map(|time| time.as_secs_f64() * 1e3);
        let hash = hasher.finish();
        println!("{name} {number} {hash:016x} {read:.3} {draw:.3} {find:.3}");
    }
}

fn timed<T>(work: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let result = work();
    (result, start.elapsed())
}
