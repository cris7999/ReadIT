//! Layers that can be hidden, "optional content" in the standard
//! (ISO 32000-2 §8.11), as the file says they are at first.

use std::collections::HashSet;

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object, ObjectId};

use crate::dict::{entry, sub_dictionary};

#[derive(Debug)]
pub(crate) struct Layers {
    /// Whether layers are on, except for `exceptions`.
    on: bool,
    exceptions: HashSet<ObjectId>,
}

impl Layers {
    pub(crate) fn read(doc: &Document) -> Self {
        let catalog = doc.catalog().unwrap_or_default();
        let properties = sub_dictionary(doc, &catalog, "OCProperties");
        let config = sub_dictionary(doc, &properties, "D");
        let on = !is_name(&entry(doc, &config, "BaseState"), b"OFF");
        let exceptions = references(entry(doc, &config, if on { "OFF" } else { "ON" }));
        Self {
            on,
            exceptions: exceptions.into_iter().collect(),
        }
    }

    /// Whether to draw what belongs to `layer`: a layer, or a group of them
    /// with a rule. Anything else is drawn.
    pub(crate) fn shows(&self, doc: &Document, layer: &Object) -> bool {
        match (doc.resolve(layer), layer) {
            (Ok(Object::Dictionary(group)), _) if group.has_type("OCMD") => {
                self.shows_group(doc, &group)
            }
            (_, Object::Reference(id)) => self.is_on(id),
            _ => true,
        }
    }

    fn shows_group(&self, doc: &Document, group: &Dictionary) -> bool {
        let layers = match (entry(doc, group, "OCGs"), group.get("OCGs")) {
            (Object::Dictionary(_), Some(Object::Reference(id))) => vec![*id],
            (several, _) => references(several),
        };
        if layers.is_empty() {
            return true;
        }
        let mut layers = layers.iter();
        match entry(doc, group, "P") {
            policy if is_name(&policy, b"AllOn") => layers.all(|id| self.is_on(id)),
            policy if is_name(&policy, b"AnyOff") => layers.any(|id| !self.is_on(id)),
            policy if is_name(&policy, b"AllOff") => layers.all(|id| !self.is_on(id)),
            _ => layers.any(|id| self.is_on(id)),
        }
    }

    fn is_on(&self, id: &ObjectId) -> bool {
        self.on != self.exceptions.contains(id)
    }
}

/// The references in an array.
fn references(object: Object) -> Vec<ObjectId> {
    let Object::Array(items) = object else {
        return Vec::new();
    };
    let reference = |item| match item {
        Object::Reference(id) => Some(id),
        _ => None,
    };
    items.into_iter().filter_map(reference).collect()
}

fn is_name(object: &Object, name: &[u8]) -> bool {
    matches!(object, Object::Name(found) if found.as_bytes() == name)
}
