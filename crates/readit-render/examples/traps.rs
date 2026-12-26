//! What a page made to be slow costs: `traps NAME` prints the milliseconds to
//! read and to draw it, and the most memory that was used, in megabytes. Each
//! one needs a process of its own, because of the memory. Without a name, it
//! prints the names. Only Linux tells the memory; others print 0.

use std::time::Instant;

use readit_core::document::Document;
use readit_core::test_pdf::pdf;
use readit_render::display_list;
use readit_render::rasterizer::Rasterizer;
use readit_render::vello::VelloCpu;

/// The name, the content of a form, and how many times it is drawn.
type Trap = (&'static str, fn() -> String, usize);

/// How many groups `nested` has, one inside another.
const NESTED: usize = 20;

const TRAPS: [Trap; 11] = [
    ("letters", letters, 500),
    ("large-letters", large_letters, 200),
    ("lines", lines, 250),
    ("long-path", long_path, 500),
    ("huge-path", huge_path, 1),
    ("curves", curves, 50),
    ("clips", clips, 500),
    ("nested-clips", nested_clips, 1),
    ("group", group, 1),
    ("mixed", mixed, 1),
    ("nested", nested, 1),
];

fn main() {
    let Some(name) = std::env::args().nth(1) else {
        TRAPS.iter().for_each(|(name, ..)| println!("{name}"));
        return;
    };
    let trap = TRAPS.iter().find(|(known, ..)| *known == name);
    let (_, content, times) = trap.expect("a name of the list");
    let form = content();
    let calls = "/X Do ".repeat(*times);
    let font = "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>";
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R \
             /Resources << {font} /XObject << /X 5 0 R >> >> >>"
        ),
        stream("", &calls),
        stream(
            &format!(
                "/Subtype /Form /BBox [0 0 595 842] /Resources << {font} \
                 /ExtGState << /Half << /ca 0.5 >> /Darken << /BM /Darken >> >> \
                 /XObject << /Group 6 0 R /Lines 7 0 R /Nested 8 0 R >> >>"
            ),
            &form,
        ),
        stream(
            "/Subtype /Form /Group << /S /Transparency >> \
             /Resources << /XObject << /Lines 7 0 R >> >>",
            &"/Lines Do ".repeat(250),
        ),
        stream("/Subtype /Form", &lines()),
    ];
    let lines = "/Lines Do ".repeat(10);
    for next in 9..9 + NESTED {
        let resources = format!(
            "/Subtype /Form /Group << /S /Transparency >> /Resources << \
             /ExtGState << /Half << /ca 0.5 >> >> /XObject << /Lines 7 0 R /Next {next} 0 R >> >>"
        );
        objects.push(stream(&resources, &format!("{lines} /Half gs /Next Do")));
    }
    objects.push(stream("/Subtype /Form", ""));
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let doc = Document::from_bytes(pdf(&objects)).expect("a good file");
    let pages = doc.pages().expect("good pages");
    let start = Instant::now();
    let list = display_list(&doc, &pages[0]).expect("good content");
    let read = start.elapsed();
    let start = Instant::now();
    let image = VelloCpu::default().render(&list, 2.0);
    let draw = start.elapsed();
    assert!(image.is_ok(), "it should be drawn");
    let [read, draw] = [read, draw].map(|time| time.as_millis());
    println!("{name} {read} {draw} {}", most_memory());
}

fn most_memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let kilobytes = line.and_then(|line| line.split_whitespace().next()?.parse().ok());
    kilobytes.unwrap_or(0u64) / 1024
}

fn stream(entries: &str, data: &str) -> String {
    let length = data.len();
    format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
}

/// Places that look random, always the same.
fn places(count: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..count).map(|i| (i * 7919 % 595, i * 6101 % 842))
}

fn letters() -> String {
    let lines = places(20).map(|(x, y)| format!("1 0 0 1 {x} {y} Tm ({}) Tj ", "sea".repeat(30)));
    format!("BT /F 5 Tf {} ET", lines.collect::<String>())
}

fn large_letters() -> String {
    let letters = places(100).map(|(x, y)| format!("1 0 0 1 {x} {y} Tm (&@) Tj "));
    format!("BT /F 700 Tf {} ET", letters.collect::<String>())
}

fn lines() -> String {
    let lines = places(1000).map(|(x, y)| format!("{x} {y} m {y} {x} l S "));
    lines.collect()
}

fn long_path() -> String {
    let lines = places(1000).map(|(x, y)| format!("{x} {y} l "));
    format!("0 0 m {} f", lines.collect::<String>())
}

/// A single line that goes everywhere.
fn huge_path() -> String {
    let lines = places(100_000).map(|(x, y)| format!("{x} {y} l "));
    format!("0 0 m {} S", lines.collect::<String>())
}

fn curves() -> String {
    let curves = places(1000).map(|(x, y)| format!("0 0 m {x} {y} {y} {x} 595 842 c S "));
    curves.collect()
}

fn clips() -> String {
    let clips =
        places(50).map(|(x, y)| format!("q {x} {y} m 595 0 l 0 842 l W n 0 0 595 842 re f Q "));
    clips.collect()
}

/// Clips inside clips, all with edges everywhere.
fn nested_clips() -> String {
    let bars = (0..595).map(|x| format!("{x} 0 .5 842 re "));
    let clip = format!("{} W n ", bars.collect::<String>());
    format!("{} 0 0 595 842 re f", clip.repeat(300))
}

/// The same as `lines`, in a group.
fn group() -> String {
    "/Half gs /Group Do".into()
}

/// The same as `lines`, but each one mixes with those below.
fn mixed() -> String {
    "/Darken gs /Lines Do ".repeat(250)
}

/// Groups inside groups, all with lines.
fn nested() -> String {
    "/Half gs /Nested Do".into()
}
