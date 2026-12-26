//! How long ReadIT takes with pages made to be slow, in milliseconds: the
//! best of several times, which is what changes least from run to run.
//! `scripts/speed.sh` compares it with another version.

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use readit_core::document::Document;
use readit_core::test_pdf::pdf;
use readit_render::rasterizer::Rasterizer;
use readit_render::vello::VelloCpu;
use readit_render::{Cache, display_list, page_text};

/// How long each measure is repeated.
const PATIENCE: Duration = Duration::from_millis(400);
const SCALE: f64 = 2.0;

fn main() {
    for (name, file) in [
        ("letters", letters()),
        ("curves", curves()),
        ("pictures", pictures()),
        ("pages", pages()),
    ] {
        let open = || Document::from_bytes(file.clone()).expect("a good file");
        let doc = open();
        let pages = doc.pages().expect("good pages");
        let page = &pages[0];
        let list = display_list(&doc, page).expect("good content");
        let mut rasterizer = VelloCpu::default();
        report(name, "open", || open().pages());
        report(name, "read", || display_list(&doc, page));
        report(name, "draw", || rasterizer.render(&list, SCALE));
        report(name, "text", || page_text(&doc, page));
    }
    // One page after another, as when somebody reads.
    let doc = Document::from_bytes(shared()).expect("a good file");
    let pages = doc.pages().expect("good pages");
    report("shared", "read", || {
        let mut cache = Cache::default();
        pages
            .iter()
            .for_each(|page| drop(black_box(cache.display_list(&doc, page))))
    });
    report("shared", "text", || {
        let mut cache = Cache::default();
        pages
            .iter()
            .for_each(|page| drop(black_box(cache.page_text(&doc, page))))
    });
}

fn report<T>(name: &str, step: &str, mut work: impl FnMut() -> T) {
    let start = Instant::now();
    let mut best = Duration::MAX;
    while start.elapsed() < PATIENCE {
        let once = Instant::now();
        black_box(work());
        best = best.min(once.elapsed());
    }
    println!("{name}-{step} {:.3}", best.as_secs_f64() * 1e3);
}

/// A file with a page of A4 that has this content and these resources.
fn page(content: &str, resources: &str, others: &[String]) -> Vec<u8> {
    let content = stream("", content);
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R \
         /Resources << {resources} >> >>"
    );
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &page,
        &content,
    ];
    objects.extend(others.iter().map(String::as_str));
    pdf(&objects)
}

fn stream(entries: &str, data: &str) -> String {
    let length = data.len();
    format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
}

/// A page full of small text.
fn letters() -> Vec<u8> {
    let mut content = String::from("BT /F 6 Tf 7 TL 20 830 Td\n");
    for line in 0..115 {
        let words = "The quick brown fox jumps over the lazy dog, and then it sleeps. ";
        let _ = writeln!(content, "({line} {words}{words}{words}) Tj T*");
    }
    content.push_str("ET");
    let font = "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>";
    page(&content, font, &[])
}

/// Many long curves with colors, some of them filled.
fn curves() -> Vec<u8> {
    let mut content = String::new();
    for i in 0..3000 {
        let (x, y) = (i * 37 % 595, i * 53 % 842);
        let (a, b) = (i * 71 % 595, i * 91 % 842);
        let paint = if i % 10 == 0 { "f" } else { "S" };
        let color = i % 10;
        let _ = writeln!(
            content,
            "0.{color} 0.5 0.2 RG 0.{color} 0.7 0.9 rg {x} {y} m {a} {y} {x} {b} {a} {b} c {paint}"
        );
    }
    page(&content, "", &[])
}

/// A large picture and many small ones.
fn pictures() -> Vec<u8> {
    let picture = |side: usize| {
        let samples = (0..side * side * 3).map(|i| char::from(b' ' + (i * 7 % 90) as u8));
        let entries = format!(
            "/Type /XObject /Subtype /Image /Width {side} /Height {side} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8"
        );
        stream(&entries, &samples.collect::<String>())
    };
    let mut content = String::from("q 595 0 0 595 0 247 cm /I5 Do Q\n");
    let mut names = String::from("/I5 5 0 R");
    let mut others = vec![picture(1800)];
    for i in 0..60 {
        let (number, x, y) = (i + 6, i % 12 * 49, i / 12 * 49);
        let _ = writeln!(content, "q 45 0 0 45 {x} {y} cm /I{number} Do Q");
        let _ = write!(names, " /I{number} {number} 0 R");
        others.push(picture(150));
    }
    page(&content, &format!("/XObject << {names} >>"), &others)
}

/// Twenty pages with the same font, that comes in the file, and logo.
fn shared() -> Vec<u8> {
    const COUNT: usize = 20;
    const FONT: &[u8] = include_bytes!("../assets/fonts/FoxitSerif.pfb");
    const SIDE: usize = 600;
    let kids: String = (0..COUNT).map(|i| format!("{} 0 R ", i + 8)).collect();
    let hex = |bytes: &mut dyn Iterator<Item = u8>| {
        bytes.fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
    };
    let logo = hex(&mut (0..SIDE * SIDE * 3).map(|i| (i * 7 % 251) as u8));
    let words = "The quick brown fox jumps over the lazy dog. ";
    let lines = format!("({words}{words}) Tj T* ").repeat(50);
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{kids}] /Count {COUNT} /MediaBox [0 0 595 842] \
             /Resources << /Font << /F 4 0 R >> /XObject << /Logo 7 0 R >> >> >>"
        ),
        stream(
            "",
            &format!("q 60 0 0 60 20 770 cm /Logo Do Q BT /F 11 Tf 14 TL 20 740 Td {lines} ET"),
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Own /FontDescriptor 5 0 R >>".into(),
        "<< /Type /FontDescriptor /FontName /Own /Flags 32 /FontFile 6 0 R >>".into(),
        stream("/Filter /ASCIIHexDecode", &hex(&mut FONT.iter().copied())),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {SIDE} /Height {SIDE} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode"
            ),
            &logo,
        ),
    ];
    let page = "<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>";
    objects.extend(std::iter::repeat_n(page.to_string(), COUNT));
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    pdf(&objects)
}

/// A document with many pages.
fn pages() -> Vec<u8> {
    const COUNT: usize = 5000;
    let kids: String = (0..COUNT).map(|i| format!("{} 0 R ", i + 4)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {COUNT} /MediaBox [0 0 595 842] >>"),
        stream("", "10 10 100 100 re f"),
    ];
    let page = "<< /Type /Page /Parent 2 0 R /Contents 3 0 R >>";
    objects.extend(std::iter::repeat_n(page.to_string(), COUNT));
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    pdf(&objects)
}
