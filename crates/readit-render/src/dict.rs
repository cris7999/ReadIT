//! Reading values out of dictionaries: what is missing or broken is null.

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

/// The value of `key`, with references followed.
pub(crate) fn entry(doc: &Document, dict: &Dictionary, key: &str) -> Object {
    dict.get(key)
        .and_then(|value| doc.resolve(value).ok())
        .unwrap_or(Object::Null)
}

/// The dictionary under `key`; empty if there is none.
pub(crate) fn sub_dictionary(doc: &Document, dict: &Dictionary, key: &str) -> Dictionary {
    match entry(doc, dict, key) {
        Object::Dictionary(found) => found,
        _ => Dictionary::new(),
    }
}

/// The value of a finite number.
pub(crate) fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(n) => Some(*n as f64),
        Object::Real(x) => x.is_finite().then_some(*x),
        _ => None,
    }
}

/// An array of finite numbers, which may be references.
pub(crate) fn number_array(doc: &Document, object: &Object) -> Option<Vec<f64>> {
    let Object::Array(items) = object else {
        return None;
    };
    items
        .iter()
        .map(|item| number(&doc.resolve(item).ok()?))
        .collect()
}
