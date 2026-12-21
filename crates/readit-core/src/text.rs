//! Text strings: the encodings of strings meant for people (ISO 32000-2 §7.9.2.2).

/// The text a text string holds: UTF-16BE or UTF-8 when it starts with
/// their byte order mark, PDFDocEncoding otherwise. Bytes with no meaning
/// become U+FFFD.
pub(crate) fn decode_text(bytes: &[u8]) -> String {
    if let Some(utf16) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units = utf16.chunks(2).map(|pair| match pair {
            &[high, low] => u16::from_be_bytes([high, low]),
            _ => UNPAIRED_SURROGATE,
        });
        return char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
    }
    if let Some(utf8) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(utf8).into_owned();
    }
    bytes.iter().map(|&b| pdf_doc_char(b)).collect()
}

/// A lone high surrogate: makes a trailing odd byte decode as U+FFFD.
const UNPAIRED_SURROGATE: u16 = 0xD800;

/// PDFDocEncoding (ISO 32000-2 Annex D): Latin-1, except for these bytes.
fn pdf_doc_char(byte: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{FFFD}', '€',
    ];
    match byte {
        0x18..=0x1F => LOW[usize::from(byte - 0x18)],
        0x80..=0xA0 => HIGH[usize::from(byte - 0x80)],
        0x7F | 0xAD => char::REPLACEMENT_CHARACTER,
        _ => char::from(byte),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_with_bom_is_decoded_including_surrogate_pairs() {
        let bytes = [0xFE, 0xFF, 0x00, 0x48, 0x00, 0xED, 0xD8, 0x3D, 0xDE, 0x00];
        assert_eq!(decode_text(&bytes), "Hí😀");
    }

    #[test]
    fn broken_utf16_becomes_replacement_characters() {
        assert_eq!(
            decode_text(&[0xFE, 0xFF, 0xD8, 0x3D, 0x00, 0x41]),
            "\u{FFFD}A"
        );
        assert_eq!(decode_text(&[0xFE, 0xFF, 0x00, 0x41, 0x42]), "A\u{FFFD}");
    }

    #[test]
    fn utf8_with_bom_is_decoded() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFa\xC3\xB1o"), "año");
    }

    #[test]
    fn pdf_doc_encoding_is_latin1_with_its_own_extras() {
        assert_eq!(decode_text(b"Caf\xE9"), "Café");
        assert_eq!(
            decode_text(b"\x18\x1F\x80\x84\x8D\x8E\x93\x9E\xA0"),
            "˘˜•—“”ﬁž€"
        );
        assert_eq!(decode_text(b"\x7F\x9F\xAD"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        assert_eq!(decode_text(b""), "");
    }
}
