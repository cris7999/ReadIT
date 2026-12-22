//! The numbers an image is made of, before they are colors.

use rayon::prelude::*;

use crate::color::ColorSpace;
use crate::picture::{Colors, PIXELS_TOGETHER, Raster};

/// Rows of pixels from the top, each with `components` numbers.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Samples {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) components: usize,
    /// From 1 to 8: numbers go from 0 to 2^bits - 1.
    pub(crate) bits: u32,
    /// One byte for each number, whatever its bits.
    pub(crate) values: Vec<u8>,
}

impl Samples {
    /// Takes the numbers out of `data`, where each row starts in a new byte.
    /// Numbers of 16 bits lose the lower 8. What is missing is 0.
    pub(crate) fn unpack(
        size: (usize, usize),
        components: usize,
        bits: u32,
        data: &[u8],
        limit: usize,
    ) -> Option<Self> {
        let (width, height) = size;
        let row_length = width.checked_mul(components)?;
        let length = row_length
            .checked_mul(height)
            .filter(|n| (1..=limit).contains(n))?;
        let values = match bits {
            8 => {
                let mut values = data[..data.len().min(length)].to_vec();
                values.resize(length, 0);
                values
            }
            16 => {
                let mut values: Vec<u8> = data.iter().step_by(2).take(length).copied().collect();
                values.resize(length, 0);
                values
            }
            1 | 2 | 4 => {
                let mask = (1 << bits) - 1;
                let row_bytes = (row_length * bits as usize).div_ceil(8);
                let together = PIXELS_TOGETHER.div_ceil(row_length);
                let mut values = vec![0; length];
                let rows = values
                    .par_chunks_mut(row_length)
                    .zip(data.par_chunks(row_bytes));
                rows.with_min_len(together).for_each(|(values, row)| {
                    for (values, byte) in values.chunks_mut(8 / bits as usize).zip(row) {
                        let mut byte = u32::from(*byte);
                        for value in values {
                            byte <<= bits;
                            *value = (byte >> 8) as u8 & mask;
                        }
                    }
                });
                values
            }
            _ => return None,
        };
        Some(Self {
            width,
            height,
            components,
            bits: bits.min(8),
            values,
        })
    }

    pub(crate) fn pixels(&self) -> impl IndexedParallelIterator<Item = &[u8]> {
        let pixels = self.values.par_chunks_exact(self.components);
        pixels.with_min_len(PIXELS_TOGETHER)
    }

    /// A raster with what `value` makes of each pixel.
    pub(crate) fn map(&self, value: impl Fn(&[u8]) -> u8 + Sync + Send) -> Option<Raster<1>> {
        Raster::new(self.width, self.height, self.pixels().map(value).collect())
    }

    /// The colors in `space`. `decode` says what the least and the most of
    /// each component stand for.
    pub(crate) fn into_colors(self, space: &ColorSpace, decode: &[(f32, f32)]) -> Option<Colors> {
        let (width, height) = (self.width, self.height);
        let is_plain = self.bits == 8 && decode.iter().all(|range| *range == (0.0, 1.0));
        match space {
            ColorSpace::Gray if is_plain => {
                return Raster::new(width, height, self.values).map(Colors::Gray);
            }
            ColorSpace::Rgb if is_plain => {
                return Raster::new(width, height, self.values).map(Colors::Rgb);
            }
            _ => {}
        }
        let tables: Vec<Vec<f32>> = decode.iter().map(|range| self.table(*range)).collect();
        let color = |parts: &[f32]| space.rgb(parts).map(|rgb| rgb.map(to_byte));
        if let [table] = &tables[..] {
            let colors = table.iter().map(|number| color(&[*number]));
            return self.look_up(&colors.collect::<Option<Vec<_>>>()?);
        }
        let paint = |(samples, bytes): (&[u8], &mut [u8])| {
            // Neighbors often have the same color.
            let mut last: (&[u8], [u8; 3]) = (&[], [0; 3]);
            let mut parts = Vec::new();
            let pixels = samples.chunks_exact(self.components);
            for (pixel, bytes) in pixels.zip(bytes.as_chunks_mut().0) {
                if pixel != last.0 {
                    let numbers = pixel.iter().zip(&tables);
                    parts.clear();
                    parts.extend(numbers.map(|(i, table)| table[usize::from(*i)]));
                    last = (pixel, color(&parts)?);
                }
                *bytes = last.1;
            }
            Some(())
        };
        let mut bytes = vec![0; width * height * 3];
        self.values
            .par_chunks(PIXELS_TOGETHER * self.components)
            .zip(bytes.par_chunks_mut(PIXELS_TOGETHER * 3))
            .try_for_each(paint)?;
        Raster::new(width, height, bytes).map(Colors::Rgb)
    }

    /// What each sample stands for, if they go evenly along `range`.
    fn table(&self, (from, to): (f32, f32)) -> Vec<f32> {
        let count = 1_u16 << self.bits;
        let step = (to - from) / f32::from(count - 1);
        (0..count).map(|i| from + f32::from(i) * step).collect()
    }

    /// The color of each sample, when there is one for each pixel.
    fn look_up(&self, colors: &[[u8; 3]]) -> Option<Colors> {
        if colors
            .iter()
            .all(|[red, green, blue]| red == green && green == blue)
        {
            return self
                .map(|pixel| colors[usize::from(pixel[0])][0])
                .map(Colors::Gray);
        }
        let mut bytes = vec![[0; 3]; self.values.len()];
        let pixels = bytes.par_iter_mut().zip(&self.values);
        pixels
            .with_min_len(PIXELS_TOGETHER)
            .for_each(|(color, i)| *color = colors[usize::from(*i)]);
        Raster::new(self.width, self.height, bytes.into_flattened()).map(Colors::Rgb)
    }
}

fn to_byte(part: f32) -> u8 {
    (part * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 100;

    #[test]
    fn numbers_of_any_size_are_unpacked() {
        let unpack = |size, components, bits, data: &[u8]| {
            Samples::unpack(size, components, bits, data, LIMIT).map(|samples| samples.values)
        };
        // Each row starts in a new byte.
        assert_eq!(
            unpack((3, 2), 1, 1, &[0b1010_0000, 0b0110_0000]),
            Some(vec![1, 0, 1, 0, 1, 1])
        );
        assert_eq!(unpack((3, 1), 1, 2, &[0b0001_1011]), Some(vec![0, 1, 2]));
        assert_eq!(unpack((1, 1), 3, 4, &[0x12, 0x3F]), Some(vec![1, 2, 3]));
        assert_eq!(unpack((2, 1), 1, 8, &[7, 9, 11]), Some(vec![7, 9]));
        assert_eq!(unpack((2, 1), 1, 16, &[7, 1, 9, 2]), Some(vec![7, 9]));
        // What is missing is 0.
        assert_eq!(unpack((2, 2), 1, 8, &[7]), Some(vec![7, 0, 0, 0]));
        assert_eq!(unpack((2, 2), 1, 1, &[0xFF]), Some(vec![1, 1, 0, 0]));
        assert_eq!(unpack((2, 1), 1, 3, &[0]), None);
    }

    #[test]
    fn there_is_a_limit() {
        let unpack = |size| Samples::unpack(size, 1, 8, &[], LIMIT);
        assert!(unpack((10, 10)).is_some());
        assert!(unpack((10, 11)).is_none());
        assert!(unpack((usize::MAX, 2)).is_none());
        assert!(unpack((0, 10)).is_none());
    }

    fn colors(
        bits: u32,
        values: &[u8],
        space: &ColorSpace,
        decode: &[(f32, f32)],
    ) -> Option<Colors> {
        let samples = Samples {
            width: values.len() / decode.len(),
            height: 1,
            components: decode.len(),
            bits,
            values: values.to_vec(),
        };
        samples.into_colors(space, decode)
    }

    #[test]
    fn samples_become_colors() {
        let unit = (0.0, 1.0);
        let gray = |bytes: &[u8]| Raster::new(bytes.len(), 1, bytes.to_vec()).map(Colors::Gray);
        let rgb = |bytes: &[u8]| Raster::new(bytes.len() / 3, 1, bytes.to_vec()).map(Colors::Rgb);
        let device = ColorSpace::Gray;
        assert_eq!(colors(8, &[7, 9], &device, &[unit]), gray(&[7, 9]));
        assert_eq!(colors(1, &[0, 1], &device, &[unit]), gray(&[0, 255]));
        assert_eq!(colors(2, &[1, 3], &device, &[(1.0, 0.0)]), gray(&[170, 0]));
        let device = ColorSpace::Rgb;
        assert_eq!(colors(8, &[1, 2, 3], &device, &[unit; 3]), rgb(&[1, 2, 3]));
        assert_eq!(
            colors(4, &[0, 1, 15], &device, &[unit; 3]),
            rgb(&[0, 17, 255])
        );
        let inverted = [(1.0, 0.0); 4];
        assert_eq!(
            colors(
                8,
                &[0, 255, 255, 255, 0, 255, 255, 255],
                &ColorSpace::Cmyk,
                &inverted
            ),
            rgb(&[0, 255, 255, 0, 255, 255])
        );
    }
}
