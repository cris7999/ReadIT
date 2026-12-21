//! Builds small, valid PDF files for tests, with correct byte offsets.

/// A PDF whose object `i + 1` (generation 0) has the body `objects[i]`,
/// with a classic xref table and `/Root 1 0 R`.
pub(crate) fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let numbered: Vec<(u32, &str)> = (1..).zip(objects.iter().copied()).collect();
    let offsets = write_objects(&mut out, &numbered);
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for (_, offset) in offsets {
        write_in_use_row(&mut out, offset);
    }
    write_trailer(&mut out, &format!("/Size {size} /Root 1 0 R"), xref);
    out
}

/// Appends an incremental update that replaces or adds `objects`,
/// linking back to the previous xref with `/Prev`.
pub(crate) fn update(mut base: Vec<u8>, objects: &[(u32, &str)]) -> Vec<u8> {
    let prev = last_startxref(&base);
    let offsets = write_objects(&mut base, objects);
    let xref = base.len();
    base.extend_from_slice(b"xref\n");
    for (number, offset) in offsets {
        base.extend_from_slice(format!("{number} 1\n").as_bytes());
        write_in_use_row(&mut base, offset);
    }
    write_trailer(
        &mut base,
        &format!("/Size 100 /Root 1 0 R /Prev {prev}"),
        xref,
    );
    base
}

/// Offset of the last occurrence of `needle` in `bytes`.
pub(crate) fn offset_of(bytes: &[u8], needle: &[u8]) -> usize {
    bytes
        .windows(needle.len())
        .rposition(|w| w == needle)
        .expect("needle present")
}

fn write_objects(out: &mut Vec<u8>, objects: &[(u32, &str)]) -> Vec<(u32, usize)> {
    objects
        .iter()
        .map(|&(number, body)| {
            let offset = out.len();
            out.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
            (number, offset)
        })
        .collect()
}

fn write_in_use_row(out: &mut Vec<u8>, offset: usize) {
    out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
}

fn write_trailer(out: &mut Vec<u8>, entries: &str, xref: usize) {
    out.extend_from_slice(
        format!("trailer\n<< {entries} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
}

fn last_startxref(bytes: &[u8]) -> usize {
    let text = String::from_utf8_lossy(bytes);
    let after = text.rsplit("startxref").next().unwrap_or_default();
    after
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .expect("base PDF has a startxref")
}
