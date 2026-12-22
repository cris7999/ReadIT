//! Reads the images of a content before it draws them, all at once: each one
//! takes a thread for a while.

use std::collections::{HashMap, HashSet};

use rayon::prelude::*;
use readit_core::document::Document;
use readit_core::object::{Name, Object, ObjectId, Stream};

use crate::dict::entry;
use crate::image::Image;
use crate::resources::Resources;

/// The images that `content` draws and are not `known`, if there are several.
/// They have at most `limit` samples together: what goes over it is left out,
/// as what is broken is, to be read when it is drawn.
pub(crate) fn read_ahead(
    doc: &Document,
    content: &[u8],
    resources: &Resources,
    limit: usize,
    known: impl Fn(&ObjectId) -> bool,
) -> HashMap<ObjectId, Image> {
    // Finding out takes a while in long contents.
    if resources.xobjects.len() < 2 {
        return HashMap::new();
    }
    let drawn: HashSet<ObjectId> = drawn_names(content)
        .filter_map(|name| resources.xobjects.get(&Name::new(name)))
        .filter(|id| !known(id))
        .copied()
        .collect();
    let images: Vec<(ObjectId, Stream)> = drawn
        .into_iter()
        .filter_map(|id| Some((id, plain_image(doc, id)?)))
        .collect();
    if images.len() < 2 {
        return HashMap::new();
    }
    let limit = limit / images.len();
    let spaces = &resources.color_spaces;
    let read =
        |(id, stream): (ObjectId, Stream)| Some((id, Image::read(doc, &stream, spaces, limit)?));
    images.into_par_iter().filter_map(read).collect()
}

/// The image `id`, if it is one and is not in a layer.
fn plain_image(doc: &Document, id: ObjectId) -> Option<Stream> {
    let stream = doc.stream(&Object::Reference(id)).ok()??;
    let is_image = matches!(
        entry(doc, &stream.dict, "Subtype"),
        Object::Name(name) if name.as_bytes() == b"Image"
    );
    (is_image && stream.dict.get("OC").is_none()).then_some(stream)
}

/// What goes before each `Do`. There may be some that are not operators, as in
/// a string.
fn drawn_names(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    let ends = content.windows(3).enumerate();
    let ends = ends.filter(|(_, bytes)| bytes[0].is_ascii_whitespace() && bytes[1..] == *b"Do");
    ends.filter_map(|(end, _)| {
        let before = content[..end].trim_ascii_end();
        // Names are not longer.
        let last = &before[before.len().saturating_sub(128)..];
        let start = last.iter().rposition(|byte| *byte == b'/')?;
        Some(&last[start + 1..])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::Layers;
    use readit_core::parser::parse_object;
    use readit_core::test_pdf::pdf;

    #[test]
    fn names_go_before_their_operator() {
        let names: Vec<&[u8]> = drawn_names(b"/A Do q /B1  \n Do/C Do (Do) /D gs Do").collect();
        assert_eq!(names, [&b"A"[..], b"B1", b"C", b"D gs"]);
        assert_eq!(drawn_names(b" Do Do").count(), 0);
    }

    #[test]
    fn only_new_images_that_are_drawn_are_read() {
        let image = |entries: &str| {
            format!(
                "<< /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray {entries} /Length 1 >>\nstream\nA\nendstream"
            )
        };
        let objects = [
            "<< /Type /Catalog >>".into(),
            image(""),
            image(""),
            image(""),
            image("/OC 1 0 R"),
            image("/Width 99"),
            "<< /Subtype /Form /Length 0 >>\nstream\n\nendstream".into(),
            image(""),
        ];
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let doc = Document::from_bytes(pdf(&objects)).expect("should open");
        let names = b"<< /XObject << /A 2 0 R /B 3 0 R /Known 4 0 R /Layer 5 0 R \
            /Large 6 0 R /Form 7 0 R /Unused 8 0 R >> >>";
        let Ok(Object::Dictionary(names)) = parse_object(names) else {
            panic!("valid dictionary");
        };
        let resources = Resources::read(&doc, &Layers::read(&doc), &names);
        let read = |content: &[u8]| {
            let known = |id: &ObjectId| id.number == 4;
            let images = read_ahead(&doc, content, &resources, 100, known);
            let mut numbers: Vec<u32> = images.keys().map(|id| id.number).collect();
            numbers.sort_unstable();
            numbers
        };
        let content = b"/A Do /B Do /B Do /Known Do /Layer Do /Large Do /Form Do /None Do";
        assert_eq!(read(content), [2, 3]);
        // One alone would not be faster.
        assert!(read(b"/A Do /Form Do").is_empty());
    }
}
