//! Functions given by a table of their values (ISO 32000-2 §7.10.2).

use readit_core::document::Document;
use readit_core::object::{Dictionary, Object};

use super::{Range, carry, ranges};
use crate::dict::{entry, number_array};

const MAX_SAMPLES: usize = 1 << 22;
/// The work of a call doubles with each one.
const MAX_INPUTS: usize = 12;

#[derive(Debug, PartialEq)]
pub(super) struct Sampled {
    /// For each input, how many samples there are, and which ones the ends of
    /// its domain take.
    inputs: Vec<(usize, Range)>,
    outputs: usize,
    /// The outputs of each sample together; the first input changes fastest.
    samples: Vec<f32>,
}

impl Sampled {
    pub(super) fn read(
        doc: &Document,
        dict: &Dictionary,
        data: &[u8],
        domain: &[Range],
        range: &[Range],
    ) -> Option<Self> {
        let sizes = number_array(doc, &entry(doc, dict, "Size"))?;
        if range.is_empty() || sizes.len() != domain.len() || sizes.len() > MAX_INPUTS {
            return None;
        }
        let sizes: Vec<usize> = sizes.iter().map(|size| *size as usize).collect();
        let count = sizes
            .iter()
            .try_fold(range.len(), |count, size| count.checked_mul(*size))
            .filter(|count| (1..=MAX_SAMPLES).contains(count))?;
        let whole = |size: &usize| (0.0, (size - 1) as f32);
        let encode = ranges(doc, dict, "Encode").filter(|encode| encode.len() == sizes.len());
        let encode = encode.unwrap_or_else(|| sizes.iter().map(whole).collect());
        let decode = ranges(doc, dict, "Decode").filter(|decode| decode.len() == range.len());
        let decode = decode.as_deref().unwrap_or(range);
        let bits = match entry(doc, dict, "BitsPerSample") {
            Object::Integer(bits @ (1 | 2 | 4 | 8 | 12 | 16 | 24 | 32)) => bits as usize,
            _ => return None,
        };
        if data.len() < (count * bits).div_ceil(8) {
            return None;
        }
        let most = ((1_u64 << bits) - 1) as f32;
        let sample = |i: usize| {
            let (from, to) = decode[i % decode.len()];
            from + bits_at(data, i * bits, bits) as f32 / most * (to - from)
        };
        Some(Self {
            inputs: sizes.into_iter().zip(encode).collect(),
            outputs: range.len(),
            samples: (0..count).map(sample).collect(),
        })
    }

    /// Each of `inputs` is in its `domain`.
    pub(super) fn call(&self, inputs: &[f32], domain: &[Range]) -> Vec<f32> {
        // Which sample is before each input, and how far it is from there.
        let place = |((input, domain), (size, encode)): ((&f32, &Range), &(usize, Range))| {
            let last = (size - 1) as f32;
            let at = carry(*input, *domain, *encode).max(0.0).min(last);
            (at as usize, at.fract())
        };
        let places: Vec<(usize, f32)> = inputs
            .iter()
            .zip(domain)
            .zip(&self.inputs)
            .map(place)
            .collect();
        let mut outputs = vec![0.0; self.outputs];
        for corner in 0..1_usize << places.len() {
            let (mut index, mut step, mut weight) = (0, 1, 1.0);
            for (i, ((before, far), (size, _))) in places.iter().zip(&self.inputs).enumerate() {
                let is_next = corner >> i & 1;
                index += (before + is_next) * step;
                step *= size;
                weight *= if is_next == 1 { *far } else { 1.0 - far };
            }
            // This also skips what is after the last sample.
            if weight > 0.0 {
                let sample = &self.samples[index * self.outputs..];
                for (output, part) in outputs.iter_mut().zip(sample) {
                    *output += weight * part;
                }
            }
        }
        outputs
    }
}

/// The number written in `count` bits, at most 32, from the bit `start`.
fn bits_at(data: &[u8], start: usize, count: usize) -> u64 {
    let end = start + count;
    let bytes = &data[start / 8..end.div_ceil(8)];
    let value = bytes
        .iter()
        .fold(0, |value, byte| value << 8 | u64::from(*byte));
    value >> (end.next_multiple_of(8) - end) & ((1 << count) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_may_start_anywhere_in_a_byte() {
        let data = [0xAB, 0xCD, 0xEF, 0x01, 0x23];
        assert_eq!(bits_at(&data, 0, 1), 1);
        assert_eq!(bits_at(&data, 4, 4), 0xB);
        assert_eq!(bits_at(&data, 12, 12), 0xDEF);
        assert_eq!(bits_at(&data, 8, 16), 0xCDEF);
        assert_eq!(bits_at(&data, 8, 32), 0xCDEF_0123);
    }
}
