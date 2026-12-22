use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;
use crate::display_list::{Color, FillRule, Item, LineCap, Shape, StrokeStyle};
use crate::geometry::{Matrix, Path, Point};

fn page(items: Vec<Item>) -> DisplayList {
    DisplayList {
        width: 20.0,
        height: 10.0,
        items,
        skipped: Default::default(),
    }
}

fn render(items: Vec<Item>, scale: f64) -> Image {
    VelloCpu::default()
        .render(&page(items), scale)
        .expect("small image")
}

/// Red, green and blue at column `x` and row `y`.
fn pixel(image: &Image, x: usize, y: usize) -> [u8; 3] {
    let start = (y * usize::from(image.width) + x) * 4;
    let [red, green, blue, 255] = image.rgba[start..start + 4] else {
        panic!("not opaque at {x},{y}");
    };
    [red, green, blue]
}

const BLACK: Color = Color {
    red: 0.0,
    green: 0.0,
    blue: 0.0,
    alpha: 1.0,
};
const WHITE_PIXEL: [u8; 3] = [255; 3];
const BLACK_PIXEL: [u8; 3] = [0; 3];

fn shape(draw: impl FnOnce(&mut Path)) -> Shape {
    let mut path = Path::default();
    draw(&mut path);
    Shape {
        path: Arc::new(path),
        transform: Matrix::IDENTITY,
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Shape {
    shape(|path| path.rectangle(Point::new(x, y), width, height))
}

fn line(from: (f64, f64), to: (f64, f64)) -> Shape {
    shape(|path| {
        path.move_to(Point::new(from.0, from.1));
        path.line_to(Point::new(to.0, to.1));
    })
}

fn fill(shape: Shape, color: Color) -> Item {
    Item::Fill {
        shape,
        rule: FillRule::NonZero,
        color,
    }
}

fn stroke(shape: Shape, style: StrokeStyle) -> Item {
    Item::Stroke {
        shape,
        style: Arc::new(style),
        color: BLACK,
    }
}

fn wide(width: f64) -> StrokeStyle {
    StrokeStyle {
        width,
        ..StrokeStyle::default()
    }
}

fn assert_near(found: [u8; 3], expected: [u8; 3]) {
    let near = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 2;
    let all_near = found.iter().zip(&expected).all(near);
    assert!(all_near, "{found:?} is not {expected:?}");
}

#[test]
fn fills_go_where_they_should_at_any_scale() {
    let color = Color {
        red: 1.0,
        green: 0.5,
        blue: 0.0,
        alpha: 1.0,
    };
    let image = render(vec![fill(rect(2.0, 3.0, 4.0, 5.0), color)], 2.0);
    assert_eq!((image.width, image.height), (40, 20));
    assert_near(pixel(&image, 4, 6), [255, 128, 0]);
    assert_near(pixel(&image, 11, 15), [255, 128, 0]);
    for (x, y) in [(3, 6), (4, 5), (12, 15), (11, 16)] {
        assert_eq!(pixel(&image, x, y), WHITE_PIXEL);
    }
}

#[test]
fn one_rasterizer_draws_pages_of_different_sizes() {
    let list = page(vec![fill(rect(0.0, 0.0, 1.0, 1.0), BLACK)]);
    let mut rasterizer = VelloCpu::default();
    for scale in [3.0, 1.0, 5.0, 5.0] {
        let image = rasterizer.render(&list, scale).expect("small image");
        assert_eq!(f64::from(image.width), 20.0 * scale);
        assert_eq!(pixel(&image, 0, 0), BLACK_PIXEL);
        assert_eq!(pixel(&image, 6, 0), WHITE_PIXEL);
    }
    let too_large = rasterizer.render(&list, 1e9);
    assert_eq!(too_large, Err(ImageTooLarge));
}

#[test]
fn the_fill_rule_decides_what_is_a_hole() {
    let twice = || {
        shape(|path| {
            path.rectangle(Point::new(0.0, 0.0), 10.0, 10.0);
            path.rectangle(Point::new(2.0, 2.0), 6.0, 6.0);
        })
    };
    for (rule, middle) in [
        (FillRule::NonZero, BLACK_PIXEL),
        (FillRule::EvenOdd, WHITE_PIXEL),
    ] {
        let filled = Item::Fill {
            shape: twice(),
            rule,
            color: BLACK,
        };
        let shape = twice();
        let clipped = vec![
            Item::Clip { shape, rule },
            fill(rect(0.0, 0.0, 20.0, 10.0), BLACK),
            Item::Unclip,
        ];
        for items in [vec![filled], clipped] {
            let image = render(items, 1.0);
            assert_eq!(pixel(&image, 0, 0), BLACK_PIXEL);
            assert_eq!(pixel(&image, 5, 5), middle, "{rule:?}");
            assert_eq!(pixel(&image, 15, 5), WHITE_PIXEL);
        }
    }
}

#[test]
fn clips_add_up_until_they_are_removed() {
    let clip = |shape| Item::Clip {
        shape,
        rule: FillRule::NonZero,
    };
    let everything = || fill(rect(0.0, 0.0, 20.0, 10.0), BLACK);
    let image = render(
        vec![
            clip(rect(0.0, 0.0, 10.0, 10.0)),
            clip(rect(5.0, 0.0, 10.0, 5.0)),
            everything(),
            Item::Unclip,
            clip(shape(|_| {})),
            everything(),
            Item::Unclip,
            fill(rect(0.0, 8.0, 20.0, 2.0), BLACK),
            Item::Unclip,
            fill(rect(18.0, 0.0, 2.0, 1.0), BLACK),
        ],
        1.0,
    );
    for (x, y) in [(5, 0), (9, 4), (0, 9), (9, 9), (18, 0)] {
        assert_eq!(pixel(&image, x, y), BLACK_PIXEL, "{x},{y}");
    }
    for (x, y) in [(4, 0), (10, 0), (5, 5), (10, 9), (17, 0)] {
        assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
    }
}

#[test]
fn a_group_is_translucent_as_a_whole() {
    let half = Color {
        alpha: 0.5,
        ..BLACK
    };
    let overlapped = |color| {
        vec![
            fill(rect(0.0, 0.0, 6.0, 6.0), color),
            fill(rect(4.0, 0.0, 6.0, 6.0), color),
        ]
    };
    let image = render(overlapped(half), 1.0);
    assert_near(pixel(&image, 1, 1), [128; 3]);
    assert_near(pixel(&image, 5, 1), [64; 3]);
    let mut items = vec![
        Item::Clip {
            shape: rect(0.0, 0.0, 20.0, 5.0),
            rule: FillRule::NonZero,
        },
        Item::Group { alpha: 0.5 },
    ];
    items.extend(overlapped(BLACK));
    items.extend([Item::EndGroup, Item::Unclip]);
    let image = render(items, 1.0);
    assert_near(pixel(&image, 1, 1), [128; 3]);
    assert_near(pixel(&image, 5, 1), [128; 3]);
    assert_eq!(pixel(&image, 5, 5), WHITE_PIXEL);
}

#[test]
fn strokes_grow_with_the_scale_but_never_vanish() {
    let horizontal = || line((0.0, 5.0), (20.0, 5.0));
    let image = render(vec![stroke(horizontal(), wide(2.0))], 2.0);
    assert_eq!(pixel(&image, 5, 8), BLACK_PIXEL);
    assert_eq!(pixel(&image, 5, 11), BLACK_PIXEL);
    assert_eq!(pixel(&image, 5, 7), WHITE_PIXEL);
    assert_eq!(pixel(&image, 5, 12), WHITE_PIXEL);
    // One pixel of ink, whatever rows it falls on.
    for width in [0.0, 0.01] {
        let image = render(vec![stroke(horizontal(), wide(width))], 1.0);
        let ink: i32 = (0..10)
            .map(|y| 255 - i32::from(pixel(&image, 5, y)[0]))
            .sum();
        assert!((250..=260).contains(&ink), "{ink}");
    }
}

#[test]
fn the_matrix_deforms_the_line_of_a_stroke() {
    let stretched = |from, to| Shape {
        transform: Matrix([1.0, 0.0, 0.0, 4.0, 0.0, 0.0]),
        ..line(from, to)
    };
    let image = render(
        vec![
            stroke(stretched((0.0, 1.0), (10.0, 1.0)), wide(1.0)),
            stroke(stretched((15.0, 0.0), (15.0, 9.0)), wide(2.0)),
        ],
        1.0,
    );
    let black = |x, y| pixel(&image, x, y) == BLACK_PIXEL;
    assert_eq!(
        (0..10).filter(|y| black(5, *y)).collect::<Vec<_>>(),
        [2, 3, 4, 5]
    );
    assert_eq!(
        (11..20).filter(|x| black(*x, 5)).collect::<Vec<_>>(),
        [14, 15]
    );
}

#[test]
fn curves_are_as_smooth_on_a_turned_page() {
    let scale = 40.0;
    let arc = |transform| Shape {
        transform,
        ..shape(|path| {
            path.move_to(Point::new(0.02, 0.0));
            path.curve_to(
                Point::new(0.02, 0.2),
                Point::new(0.2, 0.2),
                Point::new(0.2, 0.02),
            );
        })
    };
    let draw = |matrix| render(vec![stroke(arc(Matrix(matrix)), wide(0.01))], scale);
    let straight = draw([40.0, 0.0, 0.0, 40.0, 0.0, 0.0]);
    let turned = draw([0.0, 40.0, 40.0, 0.0, 0.0, 0.0]);
    for y in 0..400 {
        for x in 0..400 {
            let (a, b) = (pixel(&straight, x, y)[0], pixel(&turned, y, x)[0]);
            assert!(a.abs_diff(b) < 40, "{x},{y}: {a} and {b}");
        }
    }
}

fn dashed(dashes: &[f64], dash_phase: f64) -> StrokeStyle {
    StrokeStyle {
        dashes: dashes.to_vec(),
        dash_phase,
        ..wide(10.0)
    }
}

#[test]
fn dashes_follow_their_lengths_and_phase() {
    let ink = |style| {
        let image = render(vec![stroke(line((0.0, 5.0), (12.0, 5.0)), style)], 1.0);
        (0..12)
            .map(|x| match pixel(&image, x, 5) {
                BLACK_PIXEL => '#',
                WHITE_PIXEL => '.',
                other => panic!("neither black nor white: {other:?}"),
            })
            .collect::<String>()
    };
    assert_eq!(ink(dashed(&[3.0, 1.0], 0.0)), "###.###.###.");
    assert_eq!(ink(dashed(&[3.0, 1.0], 2.0)), "#.###.###.##");
    assert_eq!(ink(dashed(&[3.0, 1.0], 4002.0)), "#.###.###.##");
    assert_eq!(ink(dashed(&[3.0, 1.0], -1.0)), ".###.###.###");
    assert_eq!(ink(dashed(&[2.0], 0.0)), "##..##..##..");
    assert_eq!(ink(dashed(&[2.0], 2.0)), "..##..##..##");
}

#[test]
fn dashes_too_small_to_see_become_their_average() {
    let start = Instant::now();
    let shade = |style, end| {
        let image = render(vec![stroke(line((0.0, 5.0), (end, 5.0)), style)], 1.0);
        pixel(&image, 5, 5)
    };
    assert_near(shade(dashed(&[1e-6, 3e-6], 0.0), 20.0), [191; 3]);
    assert_near(shade(dashed(&[1e-6], 0.0), 20.0), [128; 3]);
    let round = StrokeStyle {
        cap: LineCap::Round,
        ..dashed(&[0.0, 1e-6], 0.0)
    };
    assert_eq!(shade(round, 20.0), BLACK_PIXEL);
    // Visible dashes, but too many: the line goes far beyond the page.
    assert_near(shade(dashed(&[1.0, 1.0], 0.0), 1e12), [128; 3]);
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn extreme_coordinates_neither_hang_nor_crash() {
    let start = Instant::now();
    for size in [1e5, 1e9, 1e20, 1e38, 1e200, 1e308] {
        let curve = || {
            shape(|path| {
                path.move_to(Point::new(-size, -size));
                path.curve_to(
                    Point::new(size, -size),
                    Point::new(-size, size),
                    Point::new(size, size),
                );
            })
        };
        let grown = Shape {
            transform: Matrix([size, 0.0, 0.0, size, 0.0, 0.0]),
            ..curve()
        };
        let flat = Shape {
            transform: Matrix([0.0; 6]),
            ..curve()
        };
        for shape in [curve(), grown, flat] {
            for style in [wide(1.0), wide(size), dashed(&[size, 1.0], size)] {
                render(
                    vec![fill(shape.clone(), BLACK), stroke(shape.clone(), style)],
                    1.0,
                );
            }
        }
    }
    assert!(start.elapsed() < Duration::from_secs(10));
}
