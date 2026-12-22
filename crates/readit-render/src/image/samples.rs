//! The numbers an image is made of, before they are colors.

use crate::color::ColorSpace;
use crate::picture::{Colors, Raster};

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
        let mut values = Vec::with_capacity(length);
        match bits {
            8 => values.extend_from_slice(&data[..data.len().min(length)]),
            16 => values.extend(data.iter().step_by(2).take(length)),
            1 | 2 | 4 => {
                let mask = (1 << bits) - 1;
                let row_bytes = (row_length * bits as usize).div_ceil(8);
                for row in data.chunks(row_bytes).take(height) {
                    let numbers = row.iter().flat_map(|byte| {
                        let shifts = (0..8 / bits).rev();
                        shifts.map(move |i| (byte >> (i * bits)) & mask)
                    });
                    values.extend(numbers.take(row_length));
                }
            }
            _ => return None,
        }
        values.resize(length, 0);
        Some(Self {
            width,
            height,
            components,
            bits: bits.min(8),
            values,
        })
    }

    pub(crate) fn pixels(&self) -> impl Iterator<Item = &[u8]> {
        self.values.chunks_exact(self.components)
    }

    /// A raster with what `value` makes of each pixel.
    pub(crate) fn map(&self, value: impl FnMut(&[u8]) -> u8) -> Option<Raster<1>> {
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
        let color = |numbers: &mut dyn Iterator<Item = f32>| {
            let parts: Vec<f32> = numbers.collect();
            space.rgb(&parts).map(|rgb| rgb.map(to_byte))
        };
        if let [table] = &tables[..] {
            let colors = table
                .iter()
                .map(|number| color(&mut std::iter::once(*number)));
            return self.look_up(&colors.collect::<Option<Vec<_>>>()?);
        }
        let mut bytes = Vec::with_capacity(width * height * 3);
        // Neighbors often have the same color.
        let mut last: (&[u8], [u8; 3]) = (&[], [0; 3]);
        for pixel in self.pixels() {
            if pixel != last.0 {
                let mut numbers = pixel
                    .iter()
                    .zip(&tables)
                    .map(|(i, table)| table[usize::from(*i)]);
                last = (pixel, color(&mut numbers)?);
            }
            bytes.extend_from_slice(&last.1);
        }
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
        let bytes = self.values.iter().flat_map(|i| colors[usize::from(*i)]);
        Raster::new(self.width, self.height, bytes.collect()).map(Colors::Rgb)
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
