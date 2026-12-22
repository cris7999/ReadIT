//! Ways to move through a document: its outline, its links and the places
//! they lead to (ISO 32000-2 §12.3 and §12.5.6.5). What is broken is left
//! out: a wrong link is not a reason to refuse a page.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use crate::document::Document;
use crate::object::{Dictionary, Object, ObjectId};
use crate::page::{Page, Rect};
use crate::page_tree::rect;

/// Most headings, names or links read, so that a hostile file cannot fill
/// the memory.
const MAX_ENTRIES: usize = 200_000;
/// Bit of `/F` in an annotation: it is not shown.
const HIDDEN: i64 = 1 << 1;

/// Where a link or a heading leads.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Place(Place),
    /// An address safe to give to a browser: `http`, `https` or `mailto`.
    Web(String),
}

/// A place in the document, in the coordinates of its page. What is `None`
/// is up to the reader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// From 0.
    pub page: usize,
    pub left: Option<f64>,
    pub top: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub area: Rect,
    pub target: Target,
}

/// One line of the outline.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub title: String,
    pub target: Option<Target>,
    /// How many headings it is inside of.
    pub depth: usize,
    /// Whether the headings inside it are shown at first.
    pub is_open: bool,
}

/// Finds places by the page or the name that the file gives.
#[derive(Debug)]
pub struct Navigator {
    pages: HashMap<ObjectId, usize>,
    /// The places with a name, read the first time that one is needed.
    names: OnceCell<HashMap<Vec<u8>, Object>>,
}

impl Navigator {
    pub fn new(pages: &[Page]) -> Self {
        let numbered = pages.iter().enumerate();
        Self {
            pages: numbered.map(|(number, page)| (page.id, number)).collect(),
            names: OnceCell::new(),
        }
    }

    /// The outline, in reading order; empty if there is none.
    pub fn outline(&self, doc: &Document) -> Vec<Heading> {
        let mut headings = Vec::new();
        let mut visited = HashSet::new();
        let outlines = sub_dictionary(doc, &catalog(doc), "Outlines");
        let mut pending: Vec<(Object, usize)> = Vec::new();
        pending.extend(outlines.get("First").map(|first| (first.clone(), 0)));
        while let Some((object, depth)) = pending.pop() {
            let Object::Reference(id) = object else {
                continue;
            };
            if !visited.insert(id) || visited.len() > MAX_ENTRIES {
                continue;
            }
            let Object::Dictionary(item) = resolve(doc, &object) else {
                continue;
            };
            let title = match entry(doc, &item, "Title") {
                Object::String(title) => clean_title(&title.to_text()),
                _ => String::new(),
            };
            headings.push(Heading {
                title,
                target: self.target(doc, &item),
                depth,
                is_open: !matches!(entry(doc, &item, "Count"), Object::Integer(..0)),
            });
            // The last one goes first: those inside before those after.
            pending.extend(item.get("Next").map(|next| (next.clone(), depth)));
            pending.extend(item.get("First").map(|first| (first.clone(), depth + 1)));
        }
        headings
    }

    /// The links of `page`, from the lowest to the highest.
    pub fn links(&self, doc: &Document, page: &Page) -> Vec<Link> {
        let Object::Dictionary(dict) = resolve(doc, &Object::Reference(page.id)) else {
            return Vec::new();
        };
        let Object::Array(annotations) = entry(doc, &dict, "Annots") else {
            return Vec::new();
        };
        let annotations = annotations.iter().take(MAX_ENTRIES);
        annotations
            .filter_map(|annotation| self.link(doc, annotation))
            .collect()
    }

    fn link(&self, doc: &Document, annotation: &Object) -> Option<Link> {
        let Object::Dictionary(dict) = resolve(doc, annotation) else {
            return None;
        };
        if !is_name(&entry(doc, &dict, "Subtype"), b"Link") {
            return None;
        }
        if matches!(entry(doc, &dict, "F"), Object::Integer(flags) if flags & HIDDEN != 0) {
            return None;
        }
        Some(Link {
            area: rect(doc, dict.get("Rect")?).ok()??,
            target: self.target(doc, &dict)?,
        })
    }

    /// Where an annotation or a heading leads: by `/Dest` or by its action.
    fn target(&self, doc: &Document, dict: &Dictionary) -> Option<Target> {
        if let Some(place) = dict.get("Dest") {
            return self.place(doc, place).map(Target::Place);
        }
        let action = sub_dictionary(doc, dict, "A");
        let kind = entry(doc, &action, "S");
        if is_name(&kind, b"GoTo") {
            return self.place(doc, action.get("D")?).map(Target::Place);
        }
        match entry(doc, &action, "URI") {
            Object::String(address) if is_name(&kind, b"URI") => {
                web_address(&address.to_text()).map(Target::Web)
            }
            _ => None,
        }
    }

    /// A place written as an array or as a name.
    fn place(&self, doc: &Document, object: &Object) -> Option<Place> {
        let named = match resolve(doc, object) {
            Object::Array(place) => return self.explicit_place(doc, &place),
            Object::Name(name) => name.as_bytes().to_vec(),
            Object::String(name) => name.as_bytes().to_vec(),
            _ => return None,
        };
        let names = self.names.get_or_init(|| named_places(doc));
        let place = match resolve(doc, names.get(&named)?) {
            Object::Dictionary(dict) => entry(doc, &dict, "D"),
            place => place,
        };
        match place {
            Object::Array(place) => self.explicit_place(doc, &place),
            _ => None,
        }
    }

    /// `[page kind numbers...]`.
    fn explicit_place(&self, doc: &Document, place: &[Object]) -> Option<Place> {
        let page = match place.first()? {
            Object::Reference(id) => *self.pages.get(id)?,
            // Only for other files, but some use it for their own.
            Object::Integer(number) => usize::try_from(*number).ok()?,
            _ => return None,
        };
        if page >= self.pages.len() {
            return None;
        }
        let number = |index: usize| match resolve(doc, place.get(index)?) {
            Object::Integer(number) => Some(number as f64),
            Object::Real(number) if number.is_finite() => Some(number),
            _ => None,
        };
        let kind = place.get(1).map(|kind| resolve(doc, kind));
        let (left, top) = match &kind {
            Some(Object::Name(kind)) => match kind.as_bytes() {
                b"XYZ" => (number(2), number(3)),
                b"FitH" | b"FitBH" => (None, number(2)),
                b"FitV" | b"FitBV" => (number(2), None),
                b"FitR" => (number(2), number(5)),
                _ => (None, None),
            },
            _ => (None, None),
        };
        Some(Place { page, left, top })
    }
}

/// `/Dests` of the catalog, and the tree under `/Names` that replaced it.
fn named_places(doc: &Document) -> HashMap<Vec<u8>, Object> {
    let catalog = catalog(doc);
    let mut names: HashMap<Vec<u8>, Object> = sub_dictionary(doc, &catalog, "Dests")
        .iter()
        .map(|(name, place)| (name.as_bytes().to_vec(), place.clone()))
        .collect();
    let mut visited = HashSet::new();
    let mut pending = Vec::new();
    pending.extend(sub_dictionary(doc, &catalog, "Names").get("Dests").cloned());
    while let Some(node) = pending.pop() {
        if let Object::Reference(id) = node
            && !visited.insert(id)
        {
            continue;
        }
        let Object::Dictionary(node) = resolve(doc, &node) else {
            continue;
        };
        if let Object::Array(kids) = entry(doc, &node, "Kids") {
            pending.extend(kids);
        }
        if let Object::Array(pairs) = entry(doc, &node, "Names") {
            for [name, place] in pairs.as_chunks().0 {
                if let Object::String(name) = resolve(doc, name) {
                    names.insert(name.as_bytes().to_vec(), place.clone());
                }
            }
        }
        if names.len() > MAX_ENTRIES || pending.len() > MAX_ENTRIES {
            break;
        }
    }
    names
}

/// `address` if a browser may open it: not a file nor a program.
fn web_address(address: &str) -> Option<String> {
    let address = address.trim();
    if address.is_empty() || address.chars().any(char::is_control) {
        return None;
    }
    let lowercase = address.to_ascii_lowercase();
    let is_safe = |start: &&str| lowercase.starts_with(*start);
    if ["http://", "https://", "mailto:"].iter().any(is_safe) {
        Some(address.to_string())
    } else if lowercase.starts_with("www.") {
        Some(format!("https://{address}"))
    } else {
        None
    }
}

/// In one line, as it is shown.
fn clean_title(title: &str) -> String {
    let words = title.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

fn catalog(doc: &Document) -> Dictionary {
    doc.catalog().unwrap_or_default()
}

fn resolve(doc: &Document, object: &Object) -> Object {
    doc.resolve(object).unwrap_or(Object::Null)
}

fn entry(doc: &Document, dict: &Dictionary, key: &str) -> Object {
    dict.get(key)
        .map_or(Object::Null, |value| resolve(doc, value))
}

fn sub_dictionary(doc: &Document, dict: &Dictionary, key: &str) -> Dictionary {
    match entry(doc, dict, key) {
        Object::Dictionary(found) => found,
        _ => Dictionary::new(),
    }
}

fn is_name(object: &Object, name: &[u8]) -> bool {
    matches!(object, Object::Name(found) if found.as_bytes() == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_pdf::pdf;

    /// A document with two pages, 3 and 4, whose catalog has `extra` and
    /// whose first page has these annotations. `objects` start at 5.
    fn open(extra: &str, annotations: &str, objects: &[&str]) -> (Document, Vec<Page>) {
        let catalog = format!("<< /Type /Catalog /Pages 2 0 R {extra} >>");
        let page = format!("<< /Type /Page /Parent 2 0 R /Annots [{annotations}] >>");
        let mut all = vec![
            catalog.as_str(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 100 200] >>",
            page.as_str(),
            "<< /Type /Page /Parent 2 0 R >>",
        ];
        all.extend(objects);
        let doc = Document::from_bytes(pdf(&all)).expect("should open");
        let pages = doc.pages().expect("should have pages");
        (doc, pages)
    }

    /// The targets of the links of the first page.
    fn targets(extra: &str, annotations: &[&str], objects: &[&str]) -> Vec<Target> {
        let link = |rest: &&str| format!("<< /Subtype /Link /Rect [9 8 1 2] {rest} >>");
        let annotations: Vec<String> = annotations.iter().map(link).collect();
        let (doc, pages) = open(extra, &annotations.join(" "), objects);
        let links = Navigator::new(&pages).links(&doc, &pages[0]);
        assert!(links.iter().all(|link| link.area.left() == 1.0));
        links.into_iter().map(|link| link.target).collect()
    }

    fn place(page: usize, left: Option<f64>, top: Option<f64>) -> Target {
        Target::Place(Place { page, left, top })
    }

    #[test]
    fn links_lead_to_places() {
        let found = targets(
            "",
            &[
                "/Dest [4 0 R /XYZ 10 20.5 0]",
                "/Dest [4 0 R /XYZ null 20 null]",
                "/A << /S /GoTo /D [3 0 R /FitH 30] >>",
                "/Dest [1 /FitR 1 2 3 4]",
                "/Dest [4 0 R /Fit]",
                "/Dest [4 0 R]",
                "/Dest [4 0 R /FitV 7]",
            ],
            &[],
        );
        let expected = [
            place(1, Some(10.0), Some(20.5)),
            place(1, None, Some(20.0)),
            place(0, None, Some(30.0)),
            place(1, Some(1.0), Some(4.0)),
            place(1, None, None),
            place(1, None, None),
            place(1, Some(7.0), None),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn places_may_have_a_name() {
        let extra = "/Dests << /old [4 0 R /Fit] >> /Names << /Dests 5 0 R >>";
        let objects = [
            "<< /Kids [6 0 R 5 0 R 7 0 R] >>",
            "<< /Names [(a) [4 0 R /FitH 1] (b) << /D [3 0 R /FitH 2] >>] >>",
            "<< /Names [(c) 8 0 R (odd)] >>",
            "[4 0 R /FitH 3]",
        ];
        let links = [
            "/Dest /old",
            "/Dest (a)",
            "/A << /S /GoTo /D (b) >>",
            "/Dest (c)",
            "/Dest (none)",
        ];
        let expected = [
            place(1, None, None),
            place(1, None, Some(1.0)),
            place(0, None, Some(2.0)),
            place(1, None, Some(3.0)),
        ];
        assert_eq!(targets(extra, &links, &objects), expected);
    }

    #[test]
    fn only_safe_addresses_are_links() {
        let uri = |address: &str| format!("/A << /S /URI /URI ({address}) >>");
        let addresses = [
            "https://a.org/b?c=d",
            " HTTP://a.org ",
            "www.a.org",
            "mailto:me@a.org",
            "file:///etc/passwd",
            "javascript:alert",
            "calc.exe",
            "https://a.org/\\001",
            "",
        ];
        let links: Vec<String> = addresses.iter().map(|address| uri(address)).collect();
        let links: Vec<&str> = links.iter().map(String::as_str).collect();
        let expected = [
            "https://a.org/b?c=d",
            "HTTP://a.org",
            "https://www.a.org",
            "mailto:me@a.org",
        ];
        let expected = expected.map(|address| Target::Web(address.into()));
        assert_eq!(targets("", &links, &[]), expected);
    }

    #[test]
    fn what_is_not_a_good_link_is_left_out() {
        let annotations = "<< /Subtype /Text /Rect [0 0 1 1] /Dest [3 0 R] >> 9 0 R 7 \
            << /Subtype /Link /Dest [3 0 R] >> \
            << /Subtype /Link /Rect [0 0 1 1] >> \
            << /Subtype /Link /Rect [0 0 1 1] /Dest [9 0 R] >> \
            << /Subtype /Link /Rect [0 0 1 1] /Dest [2 /Fit] >> \
            << /Subtype /Link /Rect [0 0 1 1] /Dest [-1 /Fit] >> \
            << /Subtype /Link /Rect [0 0 1 1] /Dest [] >> \
            << /Subtype /Link /Rect [0 0 1 1] /F 2 /Dest [3 0 R] >> \
            << /Subtype /Link /Rect [0 0 1 1] /A << /S /Launch /F (a.exe) >> >>";
        let (doc, pages) = open("", annotations, &[]);
        let navigator = Navigator::new(&pages);
        assert_eq!(navigator.links(&doc, &pages[0]), []);
        assert_eq!(navigator.links(&doc, &pages[1]), []);
    }

    #[test]
    fn the_outline_goes_in_reading_order() {
        let objects = [
            "<< /First 6 0 R >>",
            "<< /Title (One) /Dest [3 0 R] /First 8 0 R /Next 7 0 R /Count -1 >>",
            "<< /Title (Two\\r\\n  lines) /Next 6 0 R >>",
            "<< /Title <FEFF00F1> /A << /S /GoTo /D [4 0 R /FitH 5] >> /Next 9 0 R >>",
            "<< /Next 8 0 R /Count 3 >>",
        ];
        let (doc, pages) = open("/Outlines 5 0 R", "", &objects);
        let outline = Navigator::new(&pages).outline(&doc);
        let heading = |title: &str, target, depth, is_open| Heading {
            title: title.into(),
            target,
            depth,
            is_open,
        };
        let expected = [
            heading("One", Some(place(0, None, None)), 0, false),
            heading("ñ", Some(place(1, None, Some(5.0))), 1, true),
            heading("", None, 1, true),
            heading("Two lines", None, 0, true),
        ];
        assert_eq!(outline, expected);
        let (doc, pages) = open("", "", &[]);
        assert_eq!(Navigator::new(&pages).outline(&doc), []);
    }
}
