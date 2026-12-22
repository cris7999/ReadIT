//! `readit info`: a summary of a document, in the style of `pdfinfo`.

use readit_core::document::Document;
use readit_core::object::Object;

use crate::date::format_pdf_date;

/// The `/Info` entries shown, in this order; dates are reformatted.
const METADATA: [&str; 8] = [
    "Title",
    "Author",
    "Subject",
    "Keywords",
    "Creator",
    "Producer",
    "CreationDate",
    "ModDate",
];
const DATES: [&str; 2] = ["CreationDate", "ModDate"];

/// Millimetres in a point: a point is 1/72 inch, an inch 25.4 mm.
const MM_PER_POINT: f64 = 25.4 / 72.0;

/// The lines `readit info` prints for `doc`. A part that cannot be read
/// shows its error instead, so one broken entry does not hide the rest.
pub fn report(doc: &Document) -> String {
    let mut out = String::new();
    let version = doc.version();
    line(
        &mut out,
        "PDF version",
        format!("{}.{}", version.major, version.minor),
    );
    let encrypted = doc.is_encrypted();
    line(
        &mut out,
        "Encrypted",
        if encrypted {
            "yes (metadata not shown)"
        } else {
            "no"
        },
    );
    match doc.pages() {
        Ok(pages) => {
            line(&mut out, "Pages", pages.len());
            if let Some(first) = pages.first() {
                let (width, height) = (first.crop_box.width(), first.crop_box.height());
                let size = format!(
                    "{} x {} pt ({} x {} mm)",
                    trimmed(width, 2),
                    trimmed(height, 2),
                    trimmed(width * MM_PER_POINT, 1),
                    trimmed(height * MM_PER_POINT, 1)
                );
                line(&mut out, "Page size", size);
                line(&mut out, "Page rotation", first.rotation.degrees());
            }
        }
        Err(error) => line(&mut out, "Pages", format!("error: {error}")),
    }
    if !encrypted {
        metadata(doc, &mut out);
    }
    out
}

/// The text entries of `/Info`; empty ones and those that are not strings are skipped.
fn metadata(doc: &Document, out: &mut String) {
    let info = match doc.info() {
        Ok(info) => info,
        Err(error) => return line(out, "Info", format!("error: {error}")),
    };
    for key in METADATA {
        let Some(Ok(Object::String(value))) = info.get(key).map(|value| doc.resolve(value)) else {
            continue;
        };
        let text = value.to_text();
        if text.is_empty() {
            continue;
        }
        let shown = match DATES.contains(&key) {
            true => format_pdf_date(&text).unwrap_or(text),
            false => text,
        };
        line(out, key, printable(&shown));
    }
}

/// `text` without the characters a file could use to control the terminal,
/// forge lines of the report or reorder them. Line breaks and tabs become
/// spaces.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            // Bidirectional overrides and isolates.
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => char::REPLACEMENT_CHARACTER,
            c if c.is_control() => char::REPLACEMENT_CHARACTER,
            c => c,
        })
        .collect()
}

/// `label:` padded to a column, then `value`.
fn line(out: &mut String, label: &str, value: impl std::fmt::Display) {
    out.push_str(&format!("{:<16}{value}\n", format!("{label}:")));
}

/// `value` with at most `decimals` decimals and no trailing zeros.
fn trimmed(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.').to_string(),
        false => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use readit_core::test_pdf::{pdf, pdf_with_trailer};

    const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";

    fn report_of(bytes: Vec<u8>) -> String {
        report(&Document::from_bytes(bytes).expect("should open"))
    }

    #[test]
    fn shows_version_pages_size_and_metadata() {
        let bytes = pdf_with_trailer(
            &[
                CATALOG,
                "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
                "<< /Type /Page /MediaBox [0 0 595.276 841.89] /Rotate 90 >>",
                "<< /Type /Page >>",
                "<< /Title <FEFF0049006E0066006F0072006D0065> /Author (Ana) \
                 /CreationDate (D:20231215103000+01'00') /Custom (x) >>",
            ],
            "/Info 5 0 R",
        );
        assert_eq!(
            report_of(bytes),
            "PDF version:    1.7\n\
             Encrypted:      no\n\
             Pages:          2\n\
             Page size:      595.28 x 841.89 pt (210 x 297 mm)\n\
             Page rotation:  90\n\
             Title:          Informe\n\
             Author:         Ana\n\
             CreationDate:   2023-12-15 10:30:00 +01:00\n"
        );
    }

    #[test]
    fn a_date_that_cannot_be_read_is_shown_as_written() {
        let bytes = pdf_with_trailer(
            &[
                CATALOG,
                "<< /Type /Pages /Kids [] >>",
                "<< /ModDate (ayer) /Producer 5 /Title () >>",
            ],
            "/Info 3 0 R",
        );
        let report = report_of(bytes);
        assert!(report.contains("Pages:          0\n"), "{report}");
        assert!(!report.contains("Page size"), "{report}");
        assert!(report.contains("ModDate:        ayer\n"), "{report}");
        assert!(!report.contains("Producer"), "{report}");
        assert!(
            !report.contains("Title"),
            "empty values are skipped: {report}"
        );
    }

    #[test]
    fn errors_are_shown_in_place() {
        let report = report_of(pdf_with_trailer(&["<< /Type /Catalog >>"], "/Info 7"));
        assert!(
            report.contains("Pages:          error: InvalidPageTree"),
            "{report}"
        );
        assert!(
            report.contains("Info:           error: InvalidInfo"),
            "{report}"
        );
    }

    #[test]
    fn metadata_cannot_control_the_terminal_or_forge_lines() {
        // ESC [31m, then a line break and a right-to-left override.
        let bytes = pdf_with_trailer(
            &[
                CATALOG,
                "<< /Type /Pages /Kids [] >>",
                "<< /Title <FEFF001B005B00330031006D0041000D000A0042202E0043> \
                 /ModDate (a\\nb) >>",
            ],
            "/Info 3 0 R",
        );
        let report = report_of(bytes);
        assert!(
            report.contains("Title:          \u{FFFD}[31mA  B\u{FFFD}C\n"),
            "{report:?}"
        );
        assert!(report.contains("ModDate:        a b\n"), "{report:?}");
    }

    #[test]
    fn metadata_of_an_encrypted_file_is_not_shown() {
        let bytes = pdf_with_trailer(
            &[
                CATALOG,
                "<< /Type /Pages /Kids [] >>",
                "<< /Title (secret) >>",
            ],
            "/Info 3 0 R /Encrypt 3 0 R",
        );
        let report = report_of(bytes);
        assert!(
            report.contains("Encrypted:      yes (metadata not shown)\n"),
            "{report}"
        );
        assert!(!report.contains("secret"), "{report}");
    }

    #[test]
    fn whole_numbers_print_without_decimals() {
        let report = report_of(pdf(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R] >>",
            "<< /Type /Page >>",
        ]));
        assert!(
            report.contains("Page size:      612 x 792 pt (215.9 x 279.4 mm)\n"),
            "{report}"
        );
    }
}
