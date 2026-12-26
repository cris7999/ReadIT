//! Fonts whose letters are pieces of content (Type 3, ISO 32000-2 §9.6.4).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Name, Object, ObjectId};

use super::names::Encoding;
use crate::dict::{entry, number, number_array, sub_dictionary};
use crate::geometry::{Matrix, Point};
use crate::layers::Layers;
use crate::resources::Resources;

pub(crate) struct DrawnFont {
    /// From the coordinates of the letters to parts of the size of the text.
    pub(crate) matrix: Matrix,
    /// `None` if it uses those of the content that shows the text.
    pub(crate) resources: Option<Resources>,
    letters: HashMap<u8, ObjectId>,
    first: i64,
    widths: Vec<f64>,
    /// The content of the letters used so far.
    contents: RefCell<HashMap<ObjectId, Rc<Vec<u8>>>>,
}

impl DrawnFont {
    pub(crate) fn read(doc: &Document, layers: &Layers, dict: &Dictionary) -> Option<Self> {
        let matrix = number_array(doc, &entry(doc, dict, "FontMatrix"))?;
        let encoding = Encoding::read(doc, &entry(doc, dict, "Encoding"));
        let contents = sub_dictionary(doc, dict, "CharProcs");
        let letter = |code: u8| {
            let name = Name::from(encoding.name(code)?);
            let content = contents.iter().find(|(known, _)| **known == name)?;
            match content.1 {
                Object::Reference(id) => Some((code, *id)),
                _ => None,
            }
        };
        let resources = match entry(doc, dict, "Resources") {
            Object::Dictionary(resources) => Some(Resources::read(doc, layers, &resources)),
            _ => None,
        };
        let first = number(&entry(doc, dict, "FirstChar")).unwrap_or(0.0);
        Some(Self {
            matrix: Matrix(matrix.try_into().ok()?),
            resources,
            letters: (0..=u8::MAX).filter_map(letter).collect(),
            first: first as i64,
            widths: number_array(doc, &entry(doc, dict, "Widths")).unwrap_or_default(),
            contents: RefCell::default(),
        })
    }

    /// In parts of the size of the text.
    pub(crate) fn advance(&self, code: u8) -> f64 {
        let index = usize::try_from(i64::from(code).saturating_sub(self.first));
        let width = index.ok().and_then(|index| self.widths.get(index));
        let end = Point::new(width.copied().unwrap_or(0.0), 0.0);
        self.matrix.apply(end).x - self.matrix.0[4]
    }

    /// The bytes it takes, about, apart from what every font has.
    pub(super) fn size(&self) -> usize {
        let contents = self.contents.borrow();
        let contents: usize = contents.values().map(|content| content.len()).sum();
        let resources = self.resources.as_ref().map_or(0, Resources::size);
        contents + resources + size_of_val(&*self.widths)
    }

    /// What draws the letter of `code`.
    pub(crate) fn content(&self, doc: &Document, code: u8) -> Option<(ObjectId, Rc<Vec<u8>>)> {
        let id = *self.letters.get(&code)?;
        let read = || {
            let stream = doc.stream(&Object::Reference(id)).ok()??;
            doc.decode_stream(&stream).ok()
        };
        let mut contents = self.contents.borrow_mut();
        let content = contents
            .entry(id)
            .or_insert_with(|| Rc::new(read().unwrap_or_default()));
        Some((id, content.clone()))
    }
}
