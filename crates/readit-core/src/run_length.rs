//! The filter of runs of equal bytes (ISO 32000-2 §7.4.5).

/// Ends the data.
const END: u8 = 128;

/// What `data` stands for, or `None` if it is more than `max_output` bytes.
/// Data cut short gives what there is.
pub(crate) fn decode(data: &[u8], max_output: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    while let [length, after @ ..] = rest
        && *length != END
    {
        if *length < END {
            let count = (usize::from(*length) + 1).min(after.len());
            out.extend_from_slice(&after[..count]);
            rest = &after[count..];
        } else {
            let Some((byte, after)) = after.split_first() else {
                break;
            };
            out.resize(out.len() + 257 - usize::from(*length), *byte);
            rest = after;
        }
        if out.len() > max_output {
            return None;
        }
    }
    Some(out)
}
