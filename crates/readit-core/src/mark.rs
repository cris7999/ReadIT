//! What a signature looks like: a drawing, some lines of text or both.

/// The color of what is drawn by hand, in red, green and blue: that of a pen.
pub const INK: [u8; 3] = [13, 26, 102];

/// Most dots on each side of a picture: more are not seen in a signature.
const MAX_SIDE: usize = 1200;
/// Points between lines of text, for each point of their size.
const LEADING: f64 = 1.25;
/// The part of the height for the text, if there is also a drawing.
const TEXT_SHARE: f64 = 0.38;

/// How a signature is seen in the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    drawing: Option<Drawing>,
    lines: Vec<String>,
}

/// Where the parts of a mark go, from the top left corner of its box and with
/// `y` growing downwards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Places {
    pub drawing: Option<DrawingPlace>,
    pub text: Option<TextPlace>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawingPlace {
    pub left: f64,
    pub top: f64,
    /// Points for each unit of the drawing.
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextPlace {
    pub top: f64,
    pub size: f64,
    /// From each line to the next.
    pub leading: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Drawing {
    Strokes(Strokes),
    Picture(Picture),
}

/// Lines drawn by hand, in a box from `(0, 0)` to `(width, height)` with `y`
/// growing downwards.
#[derive(Debug, Clone, PartialEq)]
pub struct Strokes {
    lines: Vec<Vec<(f64, f64)>>,
    width: f64,
    height: f64,
    /// How thick the pen is.
    pen: f64,
}

/// A picture whose paper is transparent.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) rgb: Vec<u8>,
    pub(crate) alpha: Vec<u8>,
}

impl Mark {
    /// `None` if there is nothing to see.
    pub fn new(drawing: Option<Drawing>, lines: Vec<String>) -> Option<Self> {
        let is_seen = drawing.is_some() || lines.iter().any(|line| !line.trim().is_empty());
        is_seen.then_some(Self { drawing, lines })
    }

    pub fn drawing(&self) -> Option<&Drawing> {
        self.drawing.as_ref()
    }

    /// The width for each point of height that suits it.
    pub fn aspect(&self) -> f64 {
        let drawing = self.drawing.as_ref().map(|drawing| {
            let (width, height) = drawing.size();
            width / height
        });
        let aspect = match (drawing, self.lines.is_empty()) {
            (Some(aspect), true) => aspect,
            (Some(aspect), false) => (aspect * (1.0 - TEXT_SHARE)).max(1.8),
            (None, _) => 3.5,
        };
        aspect.clamp(0.2, 8.0)
    }

    /// Where its parts go in a box of `width` × `height` points.
    pub fn places(&self, width: f64, height: f64) -> Places {
        let text_height = match (&self.drawing, self.lines.is_empty()) {
            (_, true) => 0.0,
            (Some(_), false) => height * TEXT_SHARE,
            (None, false) => height,
        };
        let room = height - text_height;
        let drawing = self.drawing.as_ref().map(|drawing| {
            let (own_width, own_height) = drawing.size();
            let scale = (width / own_width).min(room / own_height);
            DrawingPlace {
                left: (width - own_width * scale) / 2.0,
                top: (room - own_height * scale) / 2.0,
                scale,
            }
        });
        let widest = self.lines.iter().map(|line| text_width(line));
        let widest = widest.fold(1.0, f64::max);
        let count = self.lines.len() as f64;
        let text = (!self.lines.is_empty()).then(|| {
            let size = (text_height / (count * LEADING)).min(width / widest);
            TextPlace {
                top: room + (text_height - count * LEADING * size) / 2.0,
                size,
                leading: LEADING * size,
            }
        });
        Places { drawing, text }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The content that draws it in a box of `width` × `height` points. It
    /// uses the font `/F` and the picture `/P`.
    pub(crate) fn content(&self, width: f64, height: f64) -> Vec<u8> {
        let places = self.places(width, height);
        let mut content = Vec::new();
        if let (Some(drawing), Some(place)) = (&self.drawing, places.drawing) {
            let DrawingPlace { left, top, scale } = place;
            // From now on `y` grows downwards, as in the drawing.
            let bottom = height - top;
            content.extend(format!("q {scale} 0 0 {} {left} {bottom} cm\n", -scale).bytes());
            drawing.write(&mut content);
            content.extend(b"Q\n");
        }
        if let Some(TextPlace { top, size, leading }) = places.text {
            content.extend(format!("BT 0 g /F {size} Tf {leading} TL\n").bytes());
            content.extend(format!("0 {} Td\n", height - top - size).bytes());
            for line in &self.lines {
                let bytes: Vec<u8> = line.chars().map(latin).collect();
                crate::write::write_string(&mut content, &bytes);
                content.extend(b" Tj T*\n");
            }
            content.extend(b"ET\n");
        }
        content
    }
}

impl Drawing {
    /// The width and the height, in its own units.
    pub fn size(&self) -> (f64, f64) {
        match self {
            Drawing::Strokes(strokes) => (strokes.width, strokes.height),
            Drawing::Picture(picture) => (picture.width as f64, picture.height as f64),
        }
    }

    fn write(&self, content: &mut Vec<u8>) {
        match self {
            Drawing::Strokes(strokes) => strokes.write(content),
            Drawing::Picture(Picture { width, height, .. }) => {
                content.extend(format!("{width} 0 0 -{height} 0 {height} cm /P Do\n").bytes());
            }
        }
    }
}

impl Strokes {
    /// `lines` drawn with a pen of a thickness, without the empty space
    /// around them. `None` if there is no line.
    pub fn new(lines: Vec<Vec<(f64, f64)>>, pen: f64) -> Option<Self> {
        let is_good = |(x, y): &(f64, f64)| x.is_finite() && y.is_finite();
        let lines = lines.into_iter().map(|line| {
            let points = line.into_iter().filter(is_good);
            points.collect::<Vec<_>>()
        });
        let lines: Vec<Vec<(f64, f64)>> = lines.filter(|line| !line.is_empty()).collect();
        let points = || lines.iter().flatten();
        let least = |of: fn(&(f64, f64)) -> f64| points().map(of).fold(f64::INFINITY, f64::min);
        let most = |of: fn(&(f64, f64)) -> f64| points().map(of).fold(-f64::INFINITY, f64::max);
        let (left, right) = (least(|point| point.0) - pen, most(|point| point.0) + pen);
        let (top, bottom) = (least(|point| point.1) - pen, most(|point| point.1) + pen);
        let move_line = |line: &Vec<(f64, f64)>| {
            let points = line.iter().map(|(x, y)| (x - left, y - top));
            points.collect()
        };
        (!lines.is_empty() && pen > 0.0).then(|| Self {
            lines: lines.iter().map(move_line).collect(),
            width: right - left,
            height: bottom - top,
            pen,
        })
    }

    pub fn lines(&self) -> &[Vec<(f64, f64)>] {
        &self.lines
    }

    pub fn pen(&self) -> f64 {
        self.pen
    }

    fn write(&self, content: &mut Vec<u8>) {
        // The blue of a pen, dark enough to be printed in black.
        let [red, green, blue] = INK.map(|part| f64::from(part) / 255.0);
        content.extend(format!("{red} {green} {blue} RG 1 J 1 j {} w\n", self.pen).bytes());
        for line in &self.lines {
            let (x, y) = line[0];
            content.extend(format!("{x:.2} {y:.2} m\n").bytes());
            for [(x1, y1), (x2, y2), (x, y)] in smooth(line) {
                let curve = format!("{x1:.2} {y1:.2} {x2:.2} {y2:.2} {x:.2} {y:.2} c\n");
                content.extend(curve.bytes());
            }
            content.extend(b"S\n");
        }
    }
}

/// Curves that go through every point: two control points and the end of
/// each. A single point is a dot.
fn smooth(line: &[(f64, f64)]) -> Vec<[(f64, f64); 3]> {
    if let [point] = line {
        return vec![[*point; 3]];
    }
    let at = |index: usize| line[index.min(line.len() - 1)];
    let curves = (0..line.len() - 1).map(|index| {
        let (before, from) = (at(index.saturating_sub(1)), at(index));
        let (to, after) = (at(index + 1), at(index + 2));
        let first = (
            from.0 + (to.0 - before.0) / 6.0,
            from.1 + (to.1 - before.1) / 6.0,
        );
        let second = (
            to.0 - (after.0 - from.0) / 6.0,
            to.1 - (after.1 - from.1) / 6.0,
        );
        [first, second, to]
    });
    curves.collect()
}

impl Picture {
    /// A picture from its pixels: red, green, blue and opacity. If all of it
    /// is opaque, as in the photo of a paper, only the ink is kept. `None` if
    /// nothing is seen or the size is not that of the pixels.
    pub fn new(width: usize, height: usize, rgba: &[u8]) -> Option<Self> {
        if width == 0 || height == 0 || rgba.len() != width.checked_mul(height)?.checked_mul(4)? {
            return None;
        }
        let (width, height, mut pixels) = shrink(width, height, rgba.as_chunks().0);
        if pixels.iter().all(|pixel| pixel[3] == 255) {
            remove_paper(&mut pixels);
        }
        // Without the empty space around.
        let is_seen = |x: usize, y: usize| pixels[y * width + x][3] > 8;
        let columns: Vec<usize> = (0..width)
            .filter(|x| (0..height).any(|y| is_seen(*x, y)))
            .collect();
        let rows: Vec<usize> = (0..height)
            .filter(|y| (0..width).any(|x| is_seen(x, *y)))
            .collect();
        let (left, right) = (*columns.first()?, *columns.last()?);
        let (top, bottom) = (*rows.first()?, *rows.last()?);
        let seen = (top..=bottom).flat_map(|y| &pixels[y * width + left..=y * width + right]);
        let (mut rgb, mut alpha) = (Vec::new(), Vec::new());
        for [red, green, blue, opacity] in seen {
            rgb.extend([red, green, blue]);
            alpha.push(*opacity);
        }
        Some(Self {
            width: right - left + 1,
            height: bottom - top + 1,
            rgb,
            alpha,
        })
    }

    pub fn size(&self) -> [usize; 2] {
        [self.width, self.height]
    }

    /// Its pixels: red, green, blue and opacity.
    pub fn rgba(&self) -> Vec<u8> {
        let colors = self.rgb.as_chunks::<3>().0.iter().zip(&self.alpha);
        colors
            .flat_map(|([red, green, blue], alpha)| [*red, *green, *blue, *alpha])
            .collect()
    }
}

/// The average of each block of pixels, as large as needed to fit in
/// [`MAX_SIDE`].
fn shrink(width: usize, height: usize, pixels: &[[u8; 4]]) -> (usize, usize, Vec<[u8; 4]>) {
    let block = width.max(height).div_ceil(MAX_SIDE);
    if block == 1 {
        return (width, height, pixels.to_vec());
    }
    let (small_width, small_height) = (width.div_ceil(block), height.div_ceil(block));
    let average = |index: usize| {
        let (x, y) = (index % small_width * block, index / small_width * block);
        let rows = y..(y + block).min(height);
        let inside = rows.flat_map(|y| &pixels[y * width + x..y * width + (x + block).min(width)]);
        let (mut sums, mut count) = ([0u32; 4], 0);
        for pixel in inside {
            count += 1;
            for (sum, value) in sums.iter_mut().zip(pixel) {
                *sum += u32::from(*value);
            }
        }
        sums.map(|sum| (sum / count) as u8)
    };
    let small = (0..small_width * small_height).map(average).collect();
    (small_width, small_height, small)
}

/// Makes transparent what is as light as paper, whatever its light. Left as
/// it is if most of it is not paper, as in a logo.
fn remove_paper(pixels: &mut [[u8; 4]]) {
    let light = |[red, green, blue, _]: &[u8; 4]| {
        (f64::from(*red) * 0.3 + f64::from(*green) * 0.59 + f64::from(*blue) * 0.11) / 255.0
    };
    let mut lights: Vec<f64> = pixels.iter().map(light).collect();
    lights.sort_unstable_by(f64::total_cmp);
    let paper = lights[lights.len() * 9 / 10];
    let opacity = |light: f64| ((0.85 * paper - light) / (0.35 * paper)).clamp(0.0, 1.0);
    let ink = lights.iter().filter(|light| opacity(**light) > 0.5).count();
    if paper < 0.3 || ink * 2 > lights.len() {
        return;
    }
    for pixel in pixels {
        pixel[3] = (opacity(light(pixel)) * 255.0).round() as u8;
    }
}

/// The byte of a letter in the text of a signature; `?` for what is not in
/// the languages of western Europe.
fn latin(letter: char) -> u8 {
    match u32::from(letter) {
        code @ (0x20..0x7F | 0xA0..=0xFF) => code as u8,
        _ => b'?',
    }
}

/// How wide a text is, for each point of its size, in Helvetica.
fn text_width(text: &str) -> f64 {
    let width = |letter: char| match latin(letter) {
        b'i' | b'j' | b'l' | b'\'' => 0.222,
        b' ' | b'!' | b',' | b'.' | b'/' | b':' | b';' | b'I' | b'f' | b't' => 0.278,
        b'(' | b')' | b'-' | b'r' | b'`' => 0.333,
        b'J' | b'c' | b'k' | b's' | b'v' | b'x'..=b'z' => 0.5,
        b'm' | b'M' => 0.833,
        b'w' | b'C' | b'D' | b'H' | b'N' | b'R' | b'U' => 0.722,
        b'G' | b'O' | b'Q' => 0.778,
        b'W' | b'%' => 0.944,
        b'@' => 1.015,
        b'A'..=b'Z' => 0.667,
        0xC0..=0xDF => 0.778,
        _ => 0.584,
    };
    text.chars().map(width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(mark: &Mark, width: f64, height: f64) -> String {
        String::from_utf8_lossy(&mark.content(width, height)).into_owned()
    }

    #[test]
    fn strokes_are_drawn_without_the_space_around() {
        let lines = vec![
            vec![(100.0, 50.0), (130.0, 60.0)],
            vec![],
            vec![(110.0, 58.0)],
        ];
        let strokes = Strokes::new(lines, 1.0).expect("lines");
        let drawing = Drawing::Strokes(strokes);
        assert_eq!(drawing.size(), (32.0, 12.0));
        let mark = Mark::new(Some(drawing), Vec::new()).expect("something");
        let content = text(&mark, 64.0, 64.0);
        // Twice as large, and centered.
        assert!(content.starts_with("q 2 0 0 -2 0 44 cm\n"), "{content}");
        assert!(content.contains("1.00 1.00 m\n"), "{content}");
        assert!(content.contains(" 31.00 11.00 c\nS\n"), "{content}");
        assert!(content.contains("11.00 9.00 m\n11.00 9.00 11.00 9.00 11.00 9.00 c"));
        for nothing in [vec![], vec![vec![]], vec![vec![(f64::NAN, 1.0)]]] {
            assert_eq!(Strokes::new(nothing, 1.0), None);
        }
        assert_eq!(Mark::new(None, vec![" ".into()]), None);
    }

    #[test]
    fn text_fits_in_its_box() {
        let lines = vec!["Firmado por".into(), "PEÑA (ANA) 漢".into()];
        let mark = Mark::new(None, lines).expect("something");
        let wide = text(&mark, 1000.0, 25.0);
        assert!(wide.contains("/F 10 Tf 12.5 TL\n0 15 Td"), "{wide}");
        assert!(
            mark.content(9.0, 9.0)
                .windows(17)
                .any(|part| part == b"(PE\xD1A \\(ANA\\) ?) ")
        );
        let narrow = text(&mark, 50.0, 1000.0);
        let size = narrow.split(' ').nth(4).expect("a size");
        let size: f64 = size.parse().expect("a number");
        assert!((5.0..8.0).contains(&size), "{narrow}");
    }

    #[test]
    fn the_paper_of_a_photo_is_transparent() {
        // A gray paper, with a line of blue ink in the middle.
        let (paper, ink) = ([200, 198, 190, 255], [30, 40, 120, 255]);
        let mut pixels = vec![paper; 100];
        pixels[42] = ink;
        pixels[43] = ink;
        let picture = Picture::new(10, 10, pixels.as_flattened()).expect("seen");
        assert_eq!(picture.size(), [2, 1]);
        assert_eq!(picture.rgba(), [ink, ink].as_flattened());
        assert_eq!(Picture::new(10, 10, [paper; 100].as_flattened()), None);
        assert_eq!(Picture::new(10, 11, pixels.as_flattened()), None);
        assert_eq!(Picture::new(0, 0, &[]), None);
        // Those that are already transparent, and logos, stay as they are.
        let mut clear = vec![[255, 255, 255, 0]; 100];
        clear[0] = [250, 250, 250, 255];
        let picture = Picture::new(10, 10, clear.as_flattened()).expect("seen");
        assert_eq!(picture.rgba(), [250, 250, 250, 255]);
        let mut logo = vec![[200, 0, 0, 255]; 100];
        logo[..20].fill([255; 4]);
        let picture = Picture::new(10, 10, logo.as_flattened()).expect("seen");
        assert_eq!(picture.size(), [10, 10]);
    }

    #[test]
    fn large_pictures_are_made_smaller() {
        let mut pixels = vec![[0, 0, 0, 255]; 2400 * 3];
        pixels[0] = [100, 40, 0, 254];
        let picture = Picture::new(2400, 3, pixels.as_flattened()).expect("seen");
        assert_eq!(picture.size(), [1200, 2]);
        assert_eq!(picture.rgba()[..4], [25, 10, 0, 254]);
    }
}
