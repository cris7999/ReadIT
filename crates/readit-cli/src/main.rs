//! `readit`: command-line tool for inspecting and rendering PDFs.

mod date;
mod info;

use std::process::ExitCode;

use readit_core::document::Document;

const USAGE: &str = "usage: readit info <file.pdf>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [command, path] if command == "info" => info_command(path),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn info_command(path: &str) -> ExitCode {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("readit: cannot read {path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    match Document::from_bytes(bytes) {
        Ok(doc) => {
            print!("{}", info::report(&doc));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("readit: {path} is not a readable PDF: {error}");
            ExitCode::FAILURE
        }
    }
}
