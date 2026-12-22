//! Reading values out of dictionaries: what is missing or broken is null.

use readit_core::document::Document;
pub(crate) use readit_core::lookup::{entry, sub_dictionary};
use readit_core::object::Object;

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
