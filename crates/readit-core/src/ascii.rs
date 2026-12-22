//! The filters that write binary data as text (ISO 32000-2 §7.4.2, §7.4.3).
//! Like other readers, they skip what is not a digit and end at `>` or `~`.

use crate::lexer::hex_value;

/// ASCIIHexDecode: two digits for each byte; a last one alone counts as `x0`.
pub(crate) fn decode_hex(data: &[u8]) -> Vec<u8> {
    let data = data.iter().take_while(|byte| **byte != b'>');
    let digits: Vec<u8> = data.filter_map(|byte| hex_value(*byte)).collect();
    digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
        .collect()
}

/// ASCII85Decode: five digits for each four bytes, or `z` if they are zero.
/// `None` if the result is longer than `max_output`.
pub(crate) fn decode_85(data: &[u8], max_output: usize) -> Option<Vec<u8>> {
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let mut output = Vec::new();
    let mut digits = Vec::with_capacity(5);
    for byte in data.iter().take_while(|byte| **byte != b'~') {
        match byte {
            b'!'..=b'u' => digits.push(byte - b'!'),
            b'z' if digits.is_empty() => output.extend([0; 4]),
            _ => {}
        }
        if digits.len() == 5 {
            output.extend(group_85(&digits));
            digits.clear();
        }
        if output.len() > max_output {
            return None;
        }
    }
    if let Some(bytes) = digits.len().checked_sub(1) {
        // Filled with the last digit, so that the bytes that count are right.
        digits.resize(5, 84);
        output.extend(&group_85(&digits)[..bytes]);
    }
    (output.len() <= max_output).then_some(output)
}

/// The four bytes that five `digits` write.
fn group_85(digits: &[u8]) -> [u8; 4] {
    let add = |value: u32, digit: &u8| value.wrapping_mul(85).wrapping_add(u32::from(*digit));
    digits.iter().fold(0, add).to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexadecimal_digits_go_in_pairs_until_the_mark() {
        assert_eq!(decode_hex(b"48 65\n6C6c6F>21"), b"Hello");
        assert_eq!(decode_hex(b"4a7"), [0x4a, 0x70]);
        assert_eq!(decode_hex(b">"), []);
    }

    #[test]
    fn base_85_gives_four_bytes_for_five_digits() {
        // Written with the base64 module of Python.
        assert_eq!(
            decode_85(b"87cUR\nD]i,\"E bo80~>more", 100).as_deref(),
            Some(&b"Hello World!"[..])
        );
        assert_eq!(
            decode_85(b"<~87cURDZ~>", 100).as_deref(),
            Some(&b"Hello"[..])
        );
        assert_eq!(decode_85(b"z!!", 100).as_deref(), Some(&[0; 5][..]));
        // One digit alone says nothing, and too large a group wraps around.
        assert_eq!(decode_85(b"87cUR8", 100).as_deref(), Some(&b"Hell"[..]));
        assert_eq!(decode_85(b"uuuuu", 100).map(|bytes| bytes.len()), Some(4));
    }

    #[test]
    fn base_85_stops_at_the_limit() {
        assert_eq!(decode_85(b"zz", 8).as_deref(), Some(&[0; 8][..]));
        assert_eq!(decode_85(b"zz", 7), None);
    }
}
