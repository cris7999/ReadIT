//! `readit`: command-line tool for inspecting and rendering PDFs.

mod date;
mod info;

use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::ExitCode;

use readit_core::document::Document;

const USAGE: &str = "usage: readit info <file.pdf>";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, path] if command == "info" => info_command(Path::new(path)),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn info_command(path: &Path) -> ExitCode {
    let shown = path.display();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("readit: cannot read {shown}: {error}");
            return ExitCode::FAILURE;
        }
    };
    match Document::from_bytes(bytes) {
        Ok(doc) => print_report(&info::report(&doc)),
        Err(error) => {
            eprintln!("readit: {shown} is not a readable PDF: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Writes `report` to the standard output. A reader that stops early, such
/// as `head`, is not an error.
fn print_report(report: &str) -> ExitCode {
    let mut out = std::io::stdout().lock();
    match out.write_all(report.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            eprintln!("readit: cannot write the report: {error}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    }
}
