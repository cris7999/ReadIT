//! The resources a content stream names (ISO 32000-2 §7.8.3), and the
//! external objects among them.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Name, Object, ObjectId, Stream};
use readit_core::page::Rect;

use crate::color::ColorSpace;
use crate::dict::{entry, number_array, sub_dictionary};
use crate::font::Font;
use crate::geometry::Matrix;
use crate::image::Image;
use crate::layers::Layers;

/// The color spaces with a name.
#[derive(Debug, Default)]
pub(crate) struct ColorSpaces(HashMap<Name, ColorSpace>);

impl ColorSpaces {
    /// The color space called `name`, by the page or by the format.
    pub(crate) fn named(&self, name: &Name) -> ColorSpace {
        let known = self.0.get(name).cloned();
        known.unwrap_or_else(|| ColorSpace::named(name.as_bytes()))
    }
}

/// Read once, before the content that uses them.
pub(crate) struct Resources {
    pub(crate) color_spaces: ColorSpaces,
    pub(crate) states: HashMap<Name, Dictionary>,
    pub(crate) xobjects: HashMap<Name, ObjectId>,
    pub(crate) fonts: HashMap<Name, FontEntry>,
    /// The names of the layers that are not drawn.
    pub(crate) hidden_layers: HashSet<Name>,
}

impl Resources {
    pub(crate) fn read(doc: &Document, layers: &Layers, resources: &Dictionary) -> Self {
        let color_space = |object: &Object| Some(ColorSpace::read(doc, object));
        let state = |object: &Object| match doc.resolve(object) {
            Ok(Object::Dictionary(state)) => Some(state),
            _ => None,
        };
        let xobject = |object: &Object| match object {
            Object::Reference(id) => Some(*id),
            _ => None,
        };
        let hidden = |object: &Object| (!layers.shows(doc, object)).then_some(());
        let category = |key| sub_dictionary(doc, resources, key);
        Self {
            color_spaces: ColorSpaces(named(&category("ColorSpace"), color_space)),
            states: named(&category("ExtGState"), state),
            xobjects: named(&category("XObject"), xobject),
            fonts: named(&category("Font"), |object| Some(FontEntry::new(object))),
            hidden_layers: named(&category("Properties"), hidden).into_keys().collect(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.color_spaces.0.len()
            + self.states.len()
            + self.xobjects.len()
            + self.fonts.len()
            + self.hidden_layers.len()
    }
}

/// A font, read when it is first used.
pub(crate) enum FontEntry {
    /// Other resources may name the same one.
    Shared(ObjectId),
    Own(Object, OnceCell<Option<Rc<Font>>>),
}

impl FontEntry {
    pub(crate) fn new(object: &Object) -> Self {
        match object {
            Object::Reference(id) => FontEntry::Shared(*id),
            _ => FontEntry::Own(object.clone(), OnceCell::new()),
        }
    }
}

fn named<T>(category: &Dictionary, read: impl Fn(&Object) -> Option<T>) -> HashMap<Name, T> {
    category
        .iter()
        .filter_map(|(name, object)| Some((name.clone(), read(object)?)))
        .collect()
}

#[derive(Clone)]
pub(crate) enum XObject {
    Form(Rc<Form>),
    Image(Image),
    /// An image that cannot be read.
    BrokenImage,
    /// Missing, broken, hidden or of an unknown kind: draws nothing.
    Nothing,
}

/// A piece of content drawn as a unit (ISO 32000-2 §8.10).
pub(crate) struct Form {
    pub(crate) content: Vec<u8>,
    pub(crate) matrix: Matrix,
    pub(crate) bbox: Option<Rect>,
    /// `None` if it uses those of the content that draws it.
    pub(crate) resources: Option<Resources>,
    pub(crate) is_group: bool,
}

impl XObject {
    /// The object `id`. An image may use the `resources` of the content that
    /// draws it, and has at most `limit` samples.
    pub(crate) fn read(
        doc: &Document,
        layers: &Layers,
        id: ObjectId,
        resources: &Resources,
        limit: usize,
    ) -> Self {
        let Ok(Some(stream)) = doc.stream(&Object::Reference(id)) else {
            return XObject::Nothing;
        };
        let layer = stream.dict.get("OC");
        if layer.is_some_and(|layer| !layers.shows(doc, layer)) {
            return XObject::Nothing;
        }
        match entry(doc, &stream.dict, "Subtype") {
            Object::Name(name) if name.as_bytes() == b"Image" => {
                Image::read(doc, &stream, &resources.color_spaces, limit)
                    .map_or(XObject::BrokenImage, XObject::Image)
            }
            Object::Name(name) if name.as_bytes() == b"Form" => Form::read(doc, layers, &stream)
                .map_or(XObject::Nothing, |form| XObject::Form(Rc::new(form))),
            _ => XObject::Nothing,
        }
    }
}

impl Form {
    fn read(doc: &Document, layers: &Layers, stream: &Stream) -> Option<Self> {
        let content = doc.decode_stream(stream).ok()?;
        let numbers = |key| number_array(doc, &entry(doc, &stream.dict, key));
        let matrix = numbers("Matrix").and_then(|values| values.try_into().ok());
        let bbox = numbers("BBox").and_then(|corners| match corners[..] {
            [x0, y0, x1, y1] => Rect::from_corners(x0, y0, x1, y1),
            _ => None,
        });
        let resources = match entry(doc, &stream.dict, "Resources") {
            Object::Dictionary(resources) => Some(Resources::read(doc, layers, &resources)),
            _ => None,
        };
        Some(Self {
            content,
            matrix: matrix.map_or(Matrix::IDENTITY, Matrix),
            bbox,
            resources,
            is_group: !sub_dictionary(doc, &stream.dict, "Group").is_empty(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use readit_core::parser::parse_object;
    use readit_core::test_pdf::pdf;

    #[test]
    fn the_length_counts_every_resource() {
        let config = "<< /BaseState /OFF >>";
        let catalog = format!("<< /Type /Catalog /OCProperties << /D {config} >> >>");
        let doc = Document::from_bytes(pdf(&[&catalog])).expect("should open");
        let resources = b"<< /ColorSpace << /A /DeviceRGB /B /DeviceRGB >> \
            /ExtGState << /A << >> /B << >> /C << >> >> \
            /XObject << /A 7 0 R /B 7 0 R /C 7 0 R /D 7 0 R >> \
            /Font << /A 7 0 R /B 7 0 R /C 7 0 R /D 7 0 R /E 7 0 R /F << >> >> \
            /Properties << /A 7 0 R /B 7 0 R /C 7 0 R /D 7 0 R /E 7 0 R >> >>";
        let Ok(Object::Dictionary(resources)) = parse_object(resources) else {
            panic!("valid dictionary");
        };
        let resources = Resources::read(&doc, &Layers::read(&doc), &resources);
        assert_eq!(resources.len(), 2 + 3 + 4 + 5 + 6);
    }
}
