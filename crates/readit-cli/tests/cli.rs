//! Runs the `readit` binary the way a user does.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use readit_core::test_pdf::pdf;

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
