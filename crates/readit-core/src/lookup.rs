//! Reads dictionaries of any origin: what is missing or broken is as if it
//! were not there.

use crate::document::Document;
use crate::object::{Dictionary, Object};

/// The value of `key`, with references followed.
pub fn entry(doc: &Document, dict: &Dictionary, key: &str) -> Object {
    dict.get(key)
        .and_then(|value| doc.resolve(value).ok())
        .unwrap_or(Object::Null)
}

/// The dictionary under `key`; empty if there is none.
pub fn sub_dictionary(doc: &Document, dict: &Dictionary, key: &str) -> Dictionary {
    match entry(doc, dict, key) {
        Object::Dictionary(found) => found,
        _ => Dictionary::new(),
    }
}
