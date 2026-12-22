//! Runs the `readit` binary the way a user does.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use readit_core::test_pdf::{pdf, pdf_with_trailer};

fn readit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_readit"))
        .args(args)
        .output()
        .expect("readit should run")
}

/// A file in the system temp folder, unique to this test, holding `bytes`.
fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
    let path = std::env::temp_dir().join(format!("readit-cli-{}-{name}", std::process::id()));
    std::fs::write(&path, bytes).expect("temp file should be writable");
    path
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn info_prints_the_report_of_a_pdf() {
    let bytes = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /MediaBox [0 0 612 792] >>",
    ]);
    let path = temp_file("ok.pdf", &bytes);
    let output = readit(&["info", path.to_str().expect("UTF-8 temp path")]);
    std::fs::remove_file(&path).expect("temp file should be removable");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.starts_with("PDF version:    1.7\n"), "{stdout}");
    assert!(stdout.contains("Pages:          1\n"), "{stdout}");
}

#[test]
fn wrong_arguments_print_the_usage_and_exit_2() {
    for args in [
        &[][..],
        &["info"],
        &["info", "a", "b"],
        &["frobnicate", "a.pdf"],
        &["frobnicate", "a.pdf", "1", "a.png"],
        &["render", "a.pdf", "1"],
        &["render", "a.pdf", "0", "a.png"],
        &["render", "a.pdf", "one", "a.png"],
        &["render", "a.pdf", "1", "a.png", "0"],
        &["render", "a.pdf", "1", "a.png", "inf"],
        &["render", "a.pdf", "1", "a.png", "72", "more"],
    ] {
        let output = readit(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            text(&output.stderr).contains("usage: readit info"),
            "{args:?}"
        );
    }
}

#[test]
fn a_missing_file_or_a_non_pdf_exits_1() {
    let missing = readit(&["info", "/definitely/not/here.pdf"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("cannot read"));
    let path = temp_file("not.pdf", b"hello, not a pdf");
    let not_pdf = readit(&["info", path.to_str().expect("UTF-8 temp path")]);
    std::fs::remove_file(&path).expect("temp file should be removable");
    assert_eq!(not_pdf.status.code(), Some(1));
    assert!(
        text(&not_pdf.stderr).contains("is not a readable PDF"),
        "{}",
        text(&not_pdf.stderr)
    );
}

fn small_pdf() -> Vec<u8> {
    pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
    ])
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_is_read() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let utf8 = temp_file("bytes.pdf", &small_pdf());
    let mut name = utf8.clone().into_os_string();
    name.push(OsStr::from_bytes(b"\xFF"));
    let path = PathBuf::from(name);
    std::fs::rename(&utf8, &path).expect("temp file should be renamable");
    let output = Command::new(env!("CARGO_BIN_EXE_readit"))
        .arg("info")
        .arg(&path)
        .output()
        .expect("readit should run");
    std::fs::remove_file(&path).expect("temp file should be removable");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    let path = temp_file("pipe.pdf", &small_pdf());
    let mut child = Command::new(env!("CARGO_BIN_EXE_readit"))
        .arg("info")
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("readit should run");
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("readit should end");
    std::fs::remove_file(&path).expect("temp file should be removable");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stderr), "");
}

#[cfg(target_os = "linux")]
#[test]
fn a_report_that_cannot_be_written_exits_1() {
    let path = temp_file("full.pdf", &small_pdf());
    let full = std::fs::File::create("/dev/full").expect("Linux has /dev/full");
    let output = Command::new(env!("CARGO_BIN_EXE_readit"))
        .arg("info")
        .arg(&path)
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .expect("readit should run");
    std::fs::remove_file(&path).expect("temp file should be removable");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("cannot write"),
        "{}",
        text(&output.stderr)
    );
}

/// One page of 72 × 36 points with `content`, plus `trailer` entries.
fn drawing(content: &str, trailer: &str) -> Vec<u8> {
    let content = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /MediaBox [0 0 72 36] /Contents 4 0 R >>",
        &content,
    ];
    pdf_with_trailer(&objects, trailer)
}

/// Runs `readit render` on `pdf`; gives its output and the PNG, if any.
fn render(name: &str, pdf: &[u8], page: &str, dpi: &[&str]) -> (Output, Option<Vec<u8>>) {
    let input = temp_file(&format!("{name}.pdf"), pdf);
    let image = input.with_extension("png");
    let paths = [&input, &image].map(|path| path.to_str().expect("UTF-8 temp path"));
    let output = readit(&[&["render", paths[0], page, paths[1]], dpi].concat());
    let png = std::fs::read(&image).ok();
    std::fs::remove_file(&input).expect("temp file should be removable");
    if png.is_some() {
        std::fs::remove_file(&image).expect("temp file should be removable");
    }
    (output, png)
}

#[test]
fn render_writes_a_page_as_png() {
    let pdf = drawing("1 0 0 rg 0 0 36 36 re f", "");
    for (dpi, width, height) in [(&[][..], 150, 75), (&["72"], 72, 36), (&["36"], 36, 18)] {
        let (output, image) = render("red", &pdf, "1", dpi);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        assert_eq!(text(&output.stderr), "");
        let image = image.expect("a PNG");
        let mut reader = png::Decoder::new(std::io::Cursor::new(image))
            .read_info()
            .expect("valid PNG");
        let mut pixels = vec![0; reader.output_buffer_size().expect("small")];
        let info = reader.next_frame(&mut pixels).expect("valid PNG");
        assert_eq!((info.width, info.height), (width, height));
        let row = &pixels[..info.line_size];
        assert_eq!(row[..4], [255, 0, 0, 255]);
        assert_eq!(row[row.len() - 4..], [255; 4]);
    }
}

#[test]
fn render_tells_what_it_did_not_draw() {
    let pdf = drawing("BT (a) Tj ET /S sh", "");
    let (output, image) = render("partial", &pdf, "1", &[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(image.is_some());
    let message = text(&output.stderr);
    assert!(
        message.contains("not drawn yet: text, shadings"),
        "{message}"
    );
}

#[test]
fn render_says_why_it_cannot() {
    let plain = drawing("", "");
    let encrypted = include_bytes!("../../readit-core/assets/test/aes_256.pdf").to_vec();
    let cases = [
        ("two", &plain, "2", "150", "has no page 2"),
        ("huge", &plain, "1", "1000000", "too large"),
        ("encrypted", &encrypted, "1", "150", "needs a password"),
    ];
    for (name, pdf, page, dpi, reason) in cases {
        let (output, image) = render(name, pdf, page, &[dpi]);
        assert_eq!(output.status.code(), Some(1), "{name}");
        assert_eq!(image, None);
        let message = text(&output.stderr);
        assert!(message.contains(reason), "{message}");
    }
    let input = temp_file("unwritable.pdf", &plain);
    let path = input.to_str().expect("UTF-8 temp path");
    let output = readit(&["render", path, "1", "/definitely/not/here.png"]);
    std::fs::remove_file(&input).expect("temp file should be removable");
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("cannot write"));
}
