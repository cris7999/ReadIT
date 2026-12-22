//! Writes objects as PDF files have them (ISO 32000-2 §7.3).

use crate::lexer::is_regular;
use crate::object::{Dictionary, Name, Object};

/// Adds `object` to `out`. Entries go by name, so that the same object is
/// always written alike.
pub(crate) fn write_object(out: &mut Vec<u8>, object: &Object) {
    match object {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Boolean(value) => out.extend_from_slice(value.to_string().as_bytes()),
        Object::Integer(value) => out.extend_from_slice(value.to_string().as_bytes()),
        Object::Real(value) => write_real(out, *value),
        Object::String(string) => write_string(out, string.as_bytes()),
        Object::Name(name) => write_name(out, name),
        Object::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_object(out, item);
            }
            out.push(b']');
        }
        Object::Dictionary(dict) => write_dictionary(out, dict),
        Object::Reference(id) => {
            out.extend_from_slice(format!("{} {} R", id.number, id.generation).as_bytes());
        }
    }
}

pub(crate) fn write_dictionary(out: &mut Vec<u8>, dict: &Dictionary) {
    let mut entries: Vec<(&Name, &Object)> = dict.iter().collect();
    entries.sort_unstable_by_key(|(name, _)| *name);
    out.extend_from_slice(b"<<");
    for (name, value) in entries {
        write_name(out, name);
        out.push(b' ');
        write_object(out, value);
    }
    out.extend_from_slice(b">>");
}

/// PDF has no exponents. A real without decimals is still a real.
fn write_real(out: &mut Vec<u8>, value: f64) {
    let mut text = value.to_string();
    if !text.contains('.') {
        text.push_str(".0");
    }
    out.extend_from_slice(text.as_bytes());
}

pub(crate) fn write_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => out.extend_from_slice(&[b'\\', *byte]),
            // Alone, it would be read as an end of line.
            b'\r' => out.extend_from_slice(b"\\r"),
            _ => out.push(*byte),
        }
    }
    out.push(b')');
}

fn write_name(out: &mut Vec<u8>, name: &Name) {
    out.push(b'/');
    for byte in name.as_bytes() {
        if is_regular(*byte) && *byte != b'#' && byte.is_ascii_graphic() {
            out.push(*byte);
        } else {
            out.extend_from_slice(format!("#{byte:02X}").as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::PdfString;
    use crate::parser::parse_object;

    fn written(object: &Object) -> Vec<u8> {
        let mut out = Vec::new();
        write_object(&mut out, object);
        out
    }

    #[test]
    fn objects_are_written_as_the_format_says() {
        for text in [
            "null",
            "true",
            "-12",
            "0.5",
            "-3.0",
            "/Name",
            "/A#20B#23#2F",
            "[1 2.5 (a) [/B] 3 0 R]",
            "<</A 1/B <</C null>>/D (x)>>",
            "[]",
            "<<>>",
            "(a\\(b\\)\\\\\\r)",
        ] {
            let object = parse_object(text.as_bytes()).expect("a valid object");
            assert_eq!(String::from_utf8_lossy(&written(&object)), text);
        }
    }

    #[test]
    fn what_is_written_is_read_the_same() {
        let every_byte: Vec<u8> = (0..=255).collect();
        for object in [
            Object::String(PdfString::new(every_byte.clone())),
            Object::Name(Name::new(every_byte)),
            Object::Real(1e-9),
            Object::Real(-1.0e20),
            Object::Real(0.1 + 0.2),
            Object::Integer(i64::MIN + 1),
        ] {
            assert_eq!(parse_object(&written(&object)), Ok(object));
        }
    }
}
