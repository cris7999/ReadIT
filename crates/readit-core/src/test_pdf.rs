//! Builds small, valid PDF files for tests, with correct byte offsets.

/// A PDF whose object `i + 1` (generation 0) has the body `objects[i]`,
/// with a classic xref table and `/Root 1 0 R`.
pub fn pdf(objects: &[&str]) -> Vec<u8> {
    pdf_with_trailer(objects, "")
}

/// Like [`pdf`], with `extra` entries (such as `/Info 2 0 R`) in the trailer.
pub fn pdf_with_trailer(objects: &[&str], extra: &str) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let numbered: Vec<(u32, &str)> = (1..).zip(objects.iter().copied()).collect();
    let offsets = write_objects(&mut out, &numbered);
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for (_, offset) in offsets {
        write_in_use_row(&mut out, offset);
    }
    write_trailer(&mut out, &format!("/Size {size} /Root 1 0 R {extra}"), xref);
    out
}

/// Appends an incremental update that replaces or adds `objects`,
/// linking back to the previous xref with `/Prev`.
pub fn update(mut base: Vec<u8>, objects: &[(u32, &str)]) -> Vec<u8> {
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

/// A PDF 1.5 file: objects `1..=d` hold `direct`, objects `d+1..=d+p`
/// hold `packed` inside a Flate object stream (object `d+p+1`), and a
/// cross-reference stream (object `d+p+2`) indexes them all, compressed
/// with Flate and the PNG Up predictor, with `/Root 1 0 R`.
pub fn modern_pdf(direct: &[&str], packed: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let numbered: Vec<(u32, &str)> = (1..).zip(direct.iter().copied()).collect();
    let mut rows = vec![[0, 0, 0, 0, 0, 0xFF, 0xFF]];
    for (_, offset) in write_objects(&mut out, &numbered) {
        rows.push(in_use_row(offset));
    }
    let first_packed = u32::try_from(direct.len()).expect("few objects") + 1;
    let object_stream = first_packed + u32::try_from(packed.len()).expect("few objects");
    for index in 0..packed.len() {
        let [i0, i1] = u16::try_from(index).expect("few objects").to_be_bytes();
        let [s0, s1, s2, s3] = object_stream.to_be_bytes();
        rows.push([2, s0, s1, s2, s3, i0, i1]);
    }
    rows.push(in_use_row(out.len()));
    write_object_stream(&mut out, object_stream, first_packed, packed);
    let xref = out.len();
    rows.push(in_use_row(xref));
    let mut predicted = Vec::new();
    let mut previous = [0u8; 7];
    for row in &rows {
        predicted.push(2);
        predicted.extend(row.iter().zip(previous).map(|(b, up)| b.wrapping_sub(up)));
        previous = *row;
    }
    let data = miniz_oxide::deflate::compress_to_vec_zlib(&predicted, 6);
    let dict = format!(
        "/Type /XRef /Size {} /W [1 4 2] /Root 1 0 R /Filter /FlateDecode \
         /DecodeParms << /Predictor 12 /Columns 7 >>",
        rows.len()
    );
    write_stream_object(&mut out, object_stream + 1, &dict, &data);
    out.extend_from_slice(format!("startxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

/// A file made of only an uncompressed cross-reference stream at offset 9,
/// with the dictionary entries `entries` (besides `/Type` and `/Length`)
/// and the rows `data`.
pub fn raw_xref_stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    write_stream_object(&mut out, 1, &format!("/Type /XRef {entries}"), data);
    out.extend_from_slice(b"startxref\n9\n%%EOF\n");
    out
}

fn in_use_row(offset: usize) -> [u8; 7] {
    let [o0, o1, o2, o3] = u32::try_from(offset).expect("small file").to_be_bytes();
    [1, o0, o1, o2, o3, 0, 0]
}

/// Object `number`: an object stream holding `objects`, numbered from `first`.
fn write_object_stream(out: &mut Vec<u8>, number: u32, first: u32, objects: &[&str]) {
    let mut header = String::new();
    let mut body = String::new();
    for (object, text) in (first..).zip(objects) {
        header.push_str(&format!("{object} {} ", body.len()));
        body.push_str(text);
        body.push('\n');
    }
    let data = miniz_oxide::deflate::compress_to_vec_zlib((header.clone() + &body).as_bytes(), 6);
    let dict = format!(
        "/Type /ObjStm /N {} /First {} /Filter /FlateDecode",
        objects.len(),
        header.len()
    );
    write_stream_object(out, number, &dict, &data);
}

fn write_stream_object(out: &mut Vec<u8>, number: u32, entries: &str, data: &[u8]) {
    out.extend_from_slice(
        format!(
            "{number} 0 obj\n<< {entries} /Length {} >>\nstream\n",
            data.len()
        )
        .as_bytes(),
    );
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
}

/// Offset of the last occurrence of `needle` in `bytes`.
pub fn offset_of(bytes: &[u8], needle: &[u8]) -> usize {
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
