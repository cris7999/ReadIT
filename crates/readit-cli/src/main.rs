//! `readit`: command-line tool for inspecting and rendering PDFs.

mod date;
mod info;
mod render;

use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::ExitCode;

use readit_core::document::Document;
use readit_core::error::ErrorKind as PdfError;

const USAGE: &str = "\
usage: readit info <file.pdf>
       readit render <file.pdf> <page> <image.png> [dpi]";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some(command) = Command::parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match command.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("readit: {error}");
            ExitCode::FAILURE
        }
    }
}

enum Command<'a> {
    Info(&'a Path),
    Render(render::Request),
}

impl<'a> Command<'a> {
    fn parse(args: &'a [OsString]) -> Option<Self> {
        match args {
            [command, path] if command == "info" => Some(Command::Info(Path::new(path))),
            [command, rest @ ..] if command == "render" => {
                render::Request::parse(rest).map(Command::Render)
            }
            _ => None,
        }
    }

    fn run(&self) -> Result<(), String> {
        match self {
            Command::Info(path) => print_report(&info::report(&open(path)?)),
            Command::Render(request) => {
                if let Some(note) = request.run(&open(&request.pdf)?)? {
                    eprintln!("readit: {note}");
                }
                Ok(())
            }
        }
    }
}

fn open(path: &Path) -> Result<Document, String> {
    let shown = path.display();
    let bytes = std::fs::read(path).map_err(|error| format!("cannot read {shown}: {error}"))?;
    Document::from_bytes(bytes).map_err(|error| match error.kind {
        PdfError::PasswordNeeded => format!("{shown} needs a password: open it with the window"),
        _ => format!("{shown} is not a readable PDF: {error}"),
    })
}

/// Writes `report` to the standard output. A reader that stops early, such
/// as `head`, is not an error.
fn print_report(report: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    match out.write_all(report.as_bytes()).and_then(|()| out.flush()) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write the report: {error}"))
        }
        _ => Ok(()),
    }
}
