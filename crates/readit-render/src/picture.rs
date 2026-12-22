//! Pictures ready to be drawn, and how they shrink.

use std::borrow::Cow;

use rayon::prelude::*;

/// Fewer pixels than this are not worth another thread.
pub(crate) const PIXELS_TOGETHER: usize = 1 << 14;

/// Rows that a thread resizes at once.
const ROWS_TOGETHER: usize = 16;

/// Rows of pixels from the top, each with `N` bytes. Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster<const N: usize> {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

/// The pixels of an image, without the space around them that a mask hides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub colors: Colors,
    /// How opaque each part is, which may have more or less detail than the
    /// colors. `None` if everything is opaque.
    pub alpha: Option<Raster<1>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Colors {
    Gray(Raster<1>),
    /// Red, green and blue in sRGB.
    Rgb(Raster<3>),
}

impl Picture {
    /// The width and height with all the detail there is.
    pub fn size(&self) -> (usize, usize) {
        let (width, height) = match &self.colors {
            Colors::Gray(raster) => raster.size(),
            Colors::Rgb(raster) => raster.size(),
        };
        let (alpha_width, alpha_height) = self.alpha.as_ref().map_or((1, 1), Raster::size);
        (width.max(alpha_width), height.max(alpha_height))
    }

    /// The bytes it takes in memory.
    pub(crate) fn len(&self) -> usize {
        let colors = match &self.colors {
            Colors::Gray(raster) => raster.bytes.len(),
            Colors::Rgb(raster) => raster.bytes.len(),
        };
        colors + self.alpha.as_ref().map_or(0, |alpha| alpha.bytes.len())
    }
}

impl<const N: usize> Raster<N> {
    /// `None` if there are no pixels, or not as many as the size says.
    pub fn new(width: usize, height: usize, bytes: Vec<u8>) -> Option<Self> {
        let expected = width.checked_mul(height)?.checked_mul(N)?;
        (expected > 0 && bytes.len() == expected).then_some(Self {
            width,
            height,
            bytes,
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn pixels(&self) -> &[[u8; N]] {
        self.bytes.as_chunks().0
    }

    /// The same picture with another size, of at least one pixel. Each pixel
    /// is the average of what it covers, so that thin lines do not vanish.
    pub fn resized(&self, width: usize, height: usize) -> Cow<'_, Self> {
        if (width, height) == self.size() {
            return Cow::Borrowed(self);
        }
        let columns = Span::split(self.width, width);
        let rows = Span::split(self.height, height);
        let mut bytes = vec![0; width * height * N];
        let parts = bytes.par_chunks_mut(width * N * ROWS_TOGETHER);
        parts
            .zip(rows.par_chunks(ROWS_TOGETHER))
            .for_each(|(out, rows)| self.shrink_rows(rows, &columns, out));
        Cow::Owned(Self {
            width,
            height,
            bytes,
        })
    }

    /// Writes in `out` some rows of the picture with other columns and rows.
    fn shrink_rows(&self, rows: &[Span], columns: &[Span], out: &mut [u8]) {
        let width = columns.len();
        let mut row = vec![[0.0; N]; width];
        let mut sums = row.clone();
        // The last row of one pixel is often the first of the next one.
        let mut row_number = None;
        for (rows, out) in rows.iter().zip(out.chunks_exact_mut(width * N)) {
            sums.fill([0.0; N]);
            for (y, weight) in rows.weights() {
                if row_number != Some(y) {
                    self.shrink_row(y, columns, &mut row);
                    row_number = Some(y);
                }
                for (sum, pixel) in sums.as_flattened_mut().iter_mut().zip(row.as_flattened()) {
                    *sum += pixel * weight;
                }
            }
            for (byte, sum) in out.iter_mut().zip(sums.as_flattened()) {
                *byte = (sum + 0.5) as u8;
            }
        }
    }

    /// Leaves in `out` the averages of the pixels of a row in each column.
    fn shrink_row(&self, y: usize, columns: &[Span], out: &mut [[f32; N]]) {
        let length = self.width * N;
        let (row, _) = self.bytes[y * length..(y + 1) * length].as_chunks::<N>();
        for (column, average) in columns.iter().zip(out) {
            *average = [0.0; N];
            for (x, weight) in column.weights() {
                for (sum, byte) in average.iter_mut().zip(row[x]) {
                    *sum += f32::from(byte) * weight;
                }
            }
        }
    }
}

/// The old pixels that a new one covers, along one side.
struct Span {
    first: usize,
    last: usize,
    first_weight: f32,
    middle_weight: f32,
    last_weight: f32,
}

impl Span {
    /// Shares `old` pixels between `new` ones.
    fn split(old: usize, new: usize) -> Vec<Self> {
        let size = old as f64 / new as f64;
        let span = |i: usize| {
            // In whole numbers, so that nothing falls outside.
            let (from, to) = (i * old, (i + 1) * old);
            let (first, last) = (from / new, (to - 1) / new);
            let covered = |start: usize, end: usize| (end - start) as f64 / new as f64 / size;
            Self {
                first,
                last,
                first_weight: covered(from, to.min((first + 1) * new)) as f32,
                middle_weight: (1.0 / size) as f32,
                last_weight: covered(last * new, to) as f32,
            }
        };
        (0..new).map(span).collect()
    }

    /// Each old pixel and its part of the new one; all the parts add up to 1.
    fn weights(&self) -> impl Iterator<Item = (usize, f32)> {
        (self.first..=self.last).map(|i| {
            let weight = if i == self.first {
                self.first_weight
            } else if i == self.last {
                self.last_weight
            } else {
                self.middle_weight
            };
            (i, weight)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(width: usize, height: usize, bytes: &[u8]) -> Raster<1> {
        Raster::new(width, height, bytes.to_vec()).expect("as many bytes as pixels")
    }

    #[test]
    fn a_raster_has_as_many_bytes_as_its_size_says() {
        assert!(Raster::<3>::new(2, 1, vec![0; 6]).is_some());
        assert_eq!(Raster::<3>::new(2, 1, vec![0; 5]), None);
        assert_eq!(Raster::<1>::new(0, 1, vec![]), None);
        assert_eq!(Raster::<1>::new(usize::MAX, 2, vec![]), None);
    }

    #[test]
    fn shrinking_averages_what_each_pixel_covers() {
        let four = gray(4, 2, &[0, 100, 200, 200, 0, 100, 0, 0]);
        assert_eq!(*four.resized(2, 1), gray(2, 1, &[50, 100]));
        assert_eq!(*four.resized(4, 2), four);
        // One pixel and a half for each.
        assert_eq!(
            *gray(3, 1, &[0, 90, 240]).resized(2, 1),
            gray(2, 1, &[30, 190])
        );
        let colors = Raster::<3>::new(2, 1, vec![0, 10, 20, 100, 30, 40]).expect("two pixels");
        assert_eq!(*colors.resized(1, 1).bytes(), [50, 20, 30]);
    }

    #[test]
    fn growing_repeats_pixels() {
        let two = gray(2, 1, &[10, 20]);
        assert_eq!(
            *two.resized(4, 2),
            gray(4, 2, &[10, 10, 20, 20, 10, 10, 20, 20])
        );
    }

    #[test]
    fn a_plain_color_does_not_change() {
        for (width, height) in [(7, 5), (1, 1), (31, 3), (99, 101)] {
            let plain = gray(97, 89, &[255; 97 * 89]);
            let plain = plain.resized(width, height);
            assert!(plain.bytes().iter().all(|byte| *byte == 255), "{width}");
        }
    }

    #[test]
    fn a_picture_is_as_large_as_its_largest_part() {
        let picture = Picture {
            colors: Colors::Gray(gray(1, 3, &[0; 3])),
            alpha: Some(gray(2, 1, &[0; 2])),
        };
        assert_eq!(picture.size(), (2, 3));
        assert_eq!(picture.len(), 5);
    }
}
