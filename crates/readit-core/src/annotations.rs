//! What is put over a page: stamps, signatures, filled fields and marks
//! (ISO 32000-2 §12.5). Only those that bring their own drawing.

use crate::document::Document;
use crate::lookup::{entry, sub_dictionary};
use crate::object::{Dictionary, Object, ObjectId};
use crate::page::{Page, Rect};
use crate::page_tree::rect;

/// Most annotations read in a page, so that a hostile file cannot fill the
/// memory.
const MAX_ANNOTATIONS: usize = 200_000;
/// Bits of `/F`: it is never shown, or only when printed.
pub(crate) const HIDDEN: i64 = 1 << 1;
const NO_VIEW: i64 = 1 << 5;
/// It stays upright, around its top left corner, when its page is turned.
const NO_ROTATE: i64 = 1 << 4;

/// The drawing of an annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct Appearance {
    /// The form with the drawing.
    pub form: ObjectId,
    /// Where it goes in the page.
    pub area: Rect,
    /// It darkens what is below instead of hiding it, as a marker does.
    pub is_highlight: bool,
    /// It does not turn with its page, but around its top left corner.
    pub is_upright: bool,
    /// The layer it belongs to, if any.
    pub layer: Option<Object>,
}

/// What is seen over `page`, from the lowest to the highest.
pub fn appearances(doc: &Document, page: &Page) -> Vec<Appearance> {
    let annotations = annotations(doc, page).into_iter();
    annotations
        .filter_map(|annotation| appearance(doc, &annotation))
        .collect()
}

/// The annotations of `page`; what is not one is left out.
pub(crate) fn annotations(doc: &Document, page: &Page) -> Vec<Dictionary> {
    let Ok(Object::Dictionary(dict)) = doc.resolve(&Object::Reference(page.id)) else {
        return Vec::new();
    };
    let Object::Array(annotations) = entry(doc, &dict, "Annots") else {
        return Vec::new();
    };
    let annotations = annotations.iter().take(MAX_ANNOTATIONS);
    let read = |annotation| match doc.resolve(annotation) {
        Ok(Object::Dictionary(annotation)) => Some(annotation),
        _ => None,
    };
    annotations.filter_map(read).collect()
}

/// The bits of `/F`.
pub(crate) fn flags(doc: &Document, annotation: &Dictionary) -> i64 {
    match entry(doc, annotation, "F") {
        Object::Integer(flags) => flags,
        _ => 0,
    }
}

fn appearance(doc: &Document, annotation: &Dictionary) -> Option<Appearance> {
    let subtype = entry(doc, annotation, "Subtype");
    let is =
        |kind: &str| matches!(&subtype, Object::Name(name) if name.as_bytes() == kind.as_bytes());
    // The window of a note is only seen when the note is opened.
    let flags = flags(doc, annotation);
    if flags & (HIDDEN | NO_VIEW) != 0 || is("Popup") {
        return None;
    }
    let drawings = sub_dictionary(doc, annotation, "AP");
    let form = match drawings.get("N")? {
        Object::Reference(id) if matches!(doc.stream(&Object::Reference(*id)), Ok(Some(_))) => *id,
        _ => state(doc, annotation, &sub_dictionary(doc, &drawings, "N"))?,
    };
    let area = rect(doc, annotation.get("Rect")?).ok()??;
    let has_area = area.width() > 0.0 && area.height() > 0.0;
    has_area.then(|| Appearance {
        form,
        area,
        is_highlight: is("Highlight"),
        is_upright: flags & NO_ROTATE != 0,
        layer: annotation.get("OC").cloned(),
    })
}

/// The drawing of the state an annotation is in, such as a box that is
/// checked or not.
fn state(doc: &Document, annotation: &Dictionary, states: &Dictionary) -> Option<ObjectId> {
    let Object::Name(state) = entry(doc, annotation, "AS") else {
        return None;
    };
    let mut states = states.iter();
    match states.find(|(name, _)| **name == state)?.1 {
        Object::Reference(id) => Some(*id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pdf::pdf;

    /// Which forms are seen over a page with `annotations`, separated by
    /// spaces. Objects 4 and 5 are forms.
    fn forms(annotations: &str) -> Vec<u32> {
        let page = format!("<< /Type /Page /Parent 2 0 R /Annots [{annotations}] >>");
        let form = "<< /Length 0 >>\nstream\n\nendstream";
        let doc = Document::from_bytes(pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            &page,
            form,
            form,
        ]));
        let doc = doc.expect("should open");
        let pages = doc.pages().expect("pages");
        let appearances = appearances(&doc, &pages[0]);
        appearances.iter().map(|shown| shown.form.number).collect()
    }

    #[test]
    fn what_can_be_seen_has_its_drawing() {
        let stamp = |extra: &str| {
            format!("<< /Subtype /Stamp /Rect [0 0 9 9] /AP << /N 4 0 R >> {extra} >>")
        };
        assert_eq!(forms(&stamp("")), [4]);
        assert_eq!(forms(&stamp("/F 4")), [4]);
        for unseen in ["/F 2", "/F 32", "/F 36"] {
            assert_eq!(forms(&stamp(unseen)), [0; 0], "{unseen}");
        }
        let popup = stamp("").replace("Stamp", "Popup");
        assert_eq!(forms(&popup), [0; 0]);
        let flat = stamp("").replace("0 0 9 9", "0 5 9 5");
        assert_eq!(forms(&flat), [0; 0]);
        // What is broken does not hide the rest.
        let broken = "7 null 9 0 R << >> << /Rect [0 0 9 9] /AP << /N 3 0 R >> >>";
        assert_eq!(forms(&format!("{broken} {}", stamp(""))), [4]);
    }

    #[test]
    fn a_box_is_drawn_as_its_state_says() {
        let checkbox = |state: &str| {
            format!(
                "<< /Subtype /Widget /Rect [0 0 9 9] /AP << /N << /Yes 4 0 R /Off 5 0 R >> >> \
                 {state} >>"
            )
        };
        assert_eq!(forms(&checkbox("/AS /Yes")), [4]);
        assert_eq!(forms(&checkbox("/AS /Off")), [5]);
        assert_eq!(forms(&checkbox("/AS /Other")), [0; 0]);
        assert_eq!(forms(&checkbox("")), [0; 0]);
    }
}
