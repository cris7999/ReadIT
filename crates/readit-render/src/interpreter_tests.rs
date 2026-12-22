use super::*;
use crate::display_list::{Color, FillRule, Item, LineCap, LineJoin, Shape, Skipped, StrokeStyle};
use crate::geometry::Segment;
use readit_core::test_pdf::pdf;

/// The drawing of a 100 × 200 page. `others` are objects 5, 6...
fn draw_page(page: &str, content: &str, others: &[&str]) -> DisplayList {
    let page =
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Contents 4 0 R {page} >>");
    let content = stream("", content);
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &page,
        &content,
    ];
    objects.extend(others);
    let doc = Document::from_bytes(pdf(&objects)).expect("should open");
    let pages = doc.pages().expect("should have a page");
    display_list(&doc, &pages[0]).expect("should be drawn")
}

fn stream(entries: &str, data: &str) -> String {
    let length = data.len();
    format!("<< {entries} /Length {length} >>\nstream\n{data}\nendstream")
}

fn draw(content: &str) -> DisplayList {
    draw_page("", content, &[])
}

/// The items, with their points on the page, as short texts.
fn sketch(list: &DisplayList) -> Vec<String> {
    list.items.iter().map(sketch_item).collect()
}

fn sketch_item(item: &Item) -> String {
    match item {
        Item::Fill { shape, rule, color } => {
            format!("fill{} {} {}", mark(*rule), paint(color), points(shape))
        }
        Item::Stroke { shape, color, .. } => {
            format!("stroke {} {}", paint(color), points(shape))
        }
        Item::Clip { shape, rule } => format!("clip{} {}", mark(*rule), points(shape)),
        Item::Unclip => "unclip".into(),
        Item::Group { alpha } => format!("group {alpha}"),
        Item::EndGroup => "end".into(),
    }
}

fn mark(rule: FillRule) -> &'static str {
    match rule {
        FillRule::NonZero => "",
        FillRule::EvenOdd => "*",
    }
}

fn paint(color: &Color) -> String {
    let Color {
        red,
        green,
        blue,
        alpha,
    } = color;
    format!("{red},{green},{blue},{alpha}")
}

fn points(shape: &Shape) -> String {
    let at = |point| {
        let point = shape.transform.apply(point);
        format!("{},{}", point.x, point.y)
    };
    let segments = shape.path.segments().iter().map(|segment| match segment {
        Segment::Move(p) => format!("M{}", at(*p)),
        Segment::Line(p) => format!("L{}", at(*p)),
        Segment::Curve(a, b, c) => format!("C{} {} {}", at(*a), at(*b), at(*c)),
        Segment::Close => "Z".into(),
    });
    segments.collect::<Vec<_>>().join(" ")
}

const BLACK: &str = "0,0,0,1";

#[test]
fn paths_are_placed_from_the_top_left_corner() {
    let list = draw("10 20 m 30 20 l 1 2 3 4 5 6 c 7 8 9 10 v 11 12 13 14 y h f");
    assert_eq!((list.width, list.height), (100.0, 200.0));
    assert_eq!(
        sketch(&list),
        [format!(
            "fill {BLACK} M10,180 L30,180 C1,198 3,196 5,194 C5,194 7,192 9,190 \
             C11,188 13,186 13,186 Z"
        )]
    );
    assert!(list.skipped.is_empty());
}

#[test]
fn the_page_is_cropped_and_turned() {
    let corner = |rotate: i32| {
        let page = format!("/CropBox [10 20 90 180] /Rotate {rotate}");
        let list = draw_page(&page, "10 20 m 11 22 l S", &[]);
        ((list.width, list.height), sketch(&list)[0].clone())
    };
    let line = |points: &str| format!("stroke {BLACK} {points}");
    assert_eq!(corner(0), ((80.0, 160.0), line("M0,160 L1,158")));
    assert_eq!(corner(90), ((160.0, 80.0), line("M0,0 L2,1")));
    assert_eq!(corner(180), ((80.0, 160.0), line("M80,0 L79,2")));
    assert_eq!(corner(270), ((160.0, 80.0), line("M160,80 L158,79")));
}

#[test]
fn each_painting_operator_fills_strokes_and_closes_as_it_should() {
    let open = "M1,199 L2,198";
    let closed = "M1,199 L2,198 Z";
    let cases = [
        ("f", vec![format!("fill {BLACK} {open}")]),
        ("F", vec![format!("fill {BLACK} {open}")]),
        ("f*", vec![format!("fill* {BLACK} {open}")]),
        ("S", vec![format!("stroke {BLACK} {open}")]),
        ("s", vec![format!("stroke {BLACK} {closed}")]),
        (
            "B",
            vec![
                format!("fill {BLACK} {open}"),
                format!("stroke {BLACK} {open}"),
            ],
        ),
        (
            "B*",
            vec![
                format!("fill* {BLACK} {open}"),
                format!("stroke {BLACK} {open}"),
            ],
        ),
        (
            "b",
            vec![
                format!("fill {BLACK} {closed}"),
                format!("stroke {BLACK} {closed}"),
            ],
        ),
        (
            "b*",
            vec![
                format!("fill* {BLACK} {closed}"),
                format!("stroke {BLACK} {closed}"),
            ],
        ),
        ("n", vec![]),
    ];
    for (operator, expected) in cases {
        // The second operator has no path left to paint.
        let list = draw(&format!("1 1 m 2 2 l {operator} {operator}"));
        assert_eq!(sketch(&list), expected, "{operator}");
    }
}

#[test]
fn matrices_add_up_and_come_back_with_the_state() {
    let list = draw("q 2 0 0 2 10 10 cm 1 0 0 1 5 0 cm 0 0 m 1 1 l S Q Q 0 0 m 1 1 l S");
    assert_eq!(
        sketch(&list),
        [
            format!("stroke {BLACK} M20,190 L22,188"),
            format!("stroke {BLACK} M0,200 L1,199"),
        ]
    );
}

#[test]
fn a_clip_works_after_its_path_is_painted_and_until_its_state_ends() {
    let list = draw("q 0 0 1 1 re W f q 0 0 2 1 re W* n Q 5 5 m S Q 0 0 m W");
    let rect = |right| format!("M0,200 L{right},200 L{right},199 L0,199 Z");
    assert_eq!(
        sketch(&list),
        [
            format!("fill {BLACK} {}", rect(1)),
            format!("clip {}", rect(1)),
            format!("clip* {}", rect(2)),
            "unclip".into(),
            format!("stroke {BLACK} M5,195"),
            "unclip".into(),
        ]
    );
}

#[test]
fn clips_left_open_are_closed_at_the_end() {
    let list = draw("0 0 1 1 re W n q 0 0 1 1 re W n W n");
    let [first, second, third, rest @ ..] = &sketch(&list)[..] else {
        panic!("three clips");
    };
    assert!(first.starts_with("clip M") && second.starts_with("clip M"));
    assert_eq!(third, "clip ", "a clip without a path hides everything");
    assert_eq!(rest, ["unclip", "unclip", "unclip"]);
}

fn colors(resources: &str, content: &str, others: &[&str]) -> (Vec<String>, Vec<Skipped>) {
    let page = format!("/Resources << {resources} >>");
    let list = draw_page(&page, &format!("{content} 0 0 m 1 1 l B"), others);
    let color = |item: &Item| match item {
        Item::Fill { color, .. } | Item::Stroke { color, .. } => paint(color),
        other => panic!("not painted: {other:?}"),
    };
    (
        list.items.iter().map(color).collect(),
        list.skipped.into_iter().collect(),
    )
}

#[test]
fn fill_and_stroke_have_their_own_color() {
    let cases = [
        ("0.5 g", ["0.5,0.5,0.5,1", BLACK]),
        ("0.5 G", [BLACK, "0.5,0.5,0.5,1"]),
        ("1 0 0.5 rg", ["1,0,0.5,1", BLACK]),
        ("1 0 0.5 RG", [BLACK, "1,0,0.5,1"]),
        ("0 1 0 0 k", ["1,0,1,1", BLACK]),
        ("0 1 0 0 K", [BLACK, "1,0,1,1"]),
        ("/DeviceRGB cs 1 0 1 sc", ["1,0,1,1", BLACK]),
        ("/DeviceRGB CS 1 0 1 SC", [BLACK, "1,0,1,1"]),
        ("/Named cs 0 1 1 scn", ["0,1,1,1", BLACK]),
        ("/Named CS 0 1 1 SCN", [BLACK, "0,1,1,1"]),
        ("1 g /DeviceCMYK cs", [BLACK, BLACK]),
        ("q 1 g Q", [BLACK, BLACK]),
        ("1 0 rg /Text g", [BLACK, BLACK]),
        ("1 g cs", ["1,1,1,1", BLACK]),
    ];
    for (content, expected) in cases {
        let resources = "/ColorSpace << /Named [/CalRGB << >>] >>";
        let (colors, skipped) = colors(resources, content, &[]);
        assert_eq!(colors, expected, "{content}");
        assert_eq!(skipped, [], "{content}");
    }
}

#[test]
fn colors_that_are_not_exact_are_reported() {
    let resources = "/ColorSpace << /Gold [/Separation /Gold /DeviceCMYK 9 0 R] >>";
    let (colors_drawn, skipped) = colors(resources, "/Gold cs 0.25 scn", &[]);
    assert_eq!(colors_drawn, ["0.75,0.75,0.75,1", BLACK]);
    assert_eq!(skipped, [Skipped::Colors]);
    let (colors_drawn, _) = colors(resources, "1 g /Gold cs", &[]);
    assert_eq!(colors_drawn, [BLACK, BLACK], "full ink at first");
}

#[test]
fn patterns_are_not_painted_but_reported() {
    for content in [
        "/Pattern cs /P1 scn",
        "/Pattern cs",
        "/DeviceRGB cs /P1 scn",
    ] {
        let (colors, skipped) = colors("", content, &[]);
        assert_eq!(colors, [BLACK], "only the stroke: {content}");
        assert_eq!(skipped, [Skipped::Patterns]);
    }
}

fn stroke_style(resources: &str, content: &str) -> StrokeStyle {
    let page = format!("/Resources << {resources} >>");
    let list = draw_page(&page, &format!("{content} 0 0 m 1 1 l S"), &["[3 4]"]);
    let [Item::Stroke { style, .. }] = &list.items[..] else {
        panic!("one stroke");
    };
    StrokeStyle::clone(style)
}

#[test]
fn line_styles_are_read_from_operators() {
    let default = StrokeStyle::default();
    assert_eq!(stroke_style("", ""), default);
    let style = stroke_style("", "3 w 1 J 2 j 4 M [2 1] 5 d");
    let expected = StrokeStyle {
        width: 3.0,
        cap: LineCap::Round,
        join: LineJoin::Bevel,
        miter_limit: 4.0,
        dashes: vec![2.0, 1.0],
        dash_phase: 5.0,
    };
    assert_eq!(style, expected);
    let style = stroke_style("", "-3 w 2 J 1 j [2 1] 5 d [] 0 d");
    let expected = StrokeStyle {
        width: 3.0,
        cap: LineCap::Square,
        join: LineJoin::Round,
        ..default.clone()
    };
    assert_eq!(style, expected);
    assert_eq!(stroke_style("", "1 J 0 J 1 j 0 j 9 J 9 j q 7 w Q"), default);
    for bad_dash in ["[0 0]", "[-1 2]", "[/A]", "7"] {
        let style = stroke_style("", &format!("{bad_dash} 5 d"));
        assert_eq!(style, default, "{bad_dash}");
    }
    assert_eq!(stroke_style("", "[0 2] 0 d").dashes, [0.0, 2.0]);
}

#[test]
fn line_styles_are_read_from_a_state_dictionary() {
    let state = "/ExtGState << /S << /LW 3 /LC 1 /LJ 2 /ML 4 /D [5 0 R 7] >> >>";
    let expected = StrokeStyle {
        width: 3.0,
        cap: LineCap::Round,
        join: LineJoin::Bevel,
        miter_limit: 4.0,
        dashes: vec![3.0, 4.0],
        dash_phase: 7.0,
    };
    assert_eq!(stroke_style(state, "/S gs"), expected);
    assert_eq!(stroke_style(state, "/Other gs gs"), StrokeStyle::default());
}

#[test]
fn a_state_dictionary_sets_the_opacity() {
    let states = "/ExtGState << /S << /ca 0.5 /CA 7 /BM /Normal /SMask /None >> \
                  /T << /CA 0.25 /BM [/Compatible] >> >>";
    let (colors, skipped) = colors(states, "/S gs /T gs 1 g", &[]);
    assert_eq!(colors, ["1,1,1,0.5", "0,0,0,0.25"]);
    assert_eq!(skipped, []);
}

#[test]
fn what_cannot_be_drawn_yet_is_reported() {
    let resources = "/ExtGState << /B << /BM /Multiply >> /M << /SMask << >> >> >> \
                     /XObject << /I 5 0 R >>";
    let image = stream("/Subtype /Image", "");
    let page = format!("/Resources << {resources} >>");
    let cases = [
        ("(a) Tj", Skipped::Text),
        ("[(a)] TJ", Skipped::Text),
        ("(a) '", Skipped::Text),
        ("1 1 (a) \"", Skipped::Text),
        ("/I Do", Skipped::Images),
        ("BI /W 1 ID a EI", Skipped::Images),
        ("/Sh sh", Skipped::Shadings),
        ("/B gs", Skipped::BlendModes),
        ("/M gs", Skipped::SoftMasks),
    ];
    for (content, expected) in cases {
        let list = draw_page(&page, content, &[&image]);
        assert_eq!(list.items, [], "{content}");
        assert_eq!(list.skipped.into_iter().collect::<Vec<_>>(), [expected]);
    }
    let list = draw_page(&page, "/Missing Do Do BT ET 5 Tr", &[&image]);
    assert!(list.skipped.is_empty());
}

#[test]
fn a_form_draws_with_its_matrix_box_and_resources() {
    let form = stream(
        "/Subtype /Form /Matrix [2 0 0 2 0 0] /BBox [0 0 9 9] \
         /Resources << /ColorSpace << /C /DeviceRGB >> >>",
        "/C cs 1 0 0 sc 1 1 m 2 2 l f q q Q Q Q Q 0 0 m",
    );
    let page = "/Resources << /XObject << /F 5 0 R >> >>";
    let list = draw_page(page, "1 0 0 1 10 0 cm /F Do 0 0 m 1 1 l S", &[&form]);
    assert_eq!(
        sketch(&list),
        [
            "clip M10,200 L28,200 L28,182 L10,182 Z".to_string(),
            "fill 1,0,0,1 M12,198 L14,196".into(),
            "unclip".into(),
            format!("stroke {BLACK} M10,200 L11,199"),
        ]
    );
}

#[test]
fn a_form_without_resources_uses_those_of_the_page() {
    let form = stream("/Subtype /Form", "/C cs 1 0 0 sc 1 1 m 2 2 l f");
    let page = "/Resources << /XObject << /F 5 0 R >> /ColorSpace << /C /DeviceRGB >> >>";
    let list = draw_page(page, "/F Do", &[&form]);
    assert_eq!(sketch(&list), ["fill 1,0,0,1 M1,199 L2,198"]);
}

#[test]
fn a_transparency_group_gets_its_opacity_as_a_whole() {
    let group = stream("/Subtype /Form /Group << /S /Transparency >>", "1 1 m f");
    let plain = stream("/Subtype /Form", "1 1 m f");
    let page = "/Resources << /XObject << /G 5 0 R /F 6 0 R >> \
                /ExtGState << /Half << /ca 0.5 >> >> >>";
    let list = draw_page(page, "/G Do /Half gs /G Do /F Do", &[&group, &plain]);
    assert_eq!(
        sketch(&list),
        [
            "fill 0,0,0,1 M1,199",
            "group 0.5",
            "fill 0,0,0,1 M1,199",
            "end",
            "fill 0,0,0,0.5 M1,199",
        ]
    );
}

#[test]
fn forms_that_draw_themselves_end() {
    let form = stream(
        "/Subtype /Form /Resources << /XObject << /F 5 0 R >> >>",
        "/F Do /F Do 1 1 m f",
    );
    let list = draw_page(
        "/Resources << /XObject << /F 5 0 R >> >>",
        "/F Do",
        &[&form],
    );
    assert_eq!(sketch(&list), [format!("fill {BLACK} M1,199")]);
}

#[test]
fn a_page_that_draws_too_much_is_cut_and_says_so() {
    // Each level draws the next one ten times: 10^9 lines in all.
    let forms: Vec<String> = (5..14)
        .map(|n| {
            let next = format!(
                "/Subtype /Form /Resources << /XObject << /F {} 0 R >> >>",
                n + 1
            );
            stream(&next, &"/F Do ".repeat(10))
        })
        .chain([stream("/Subtype /Form", "0 0 1 1 re W n 1 1 m 2 2 l S")])
        .collect();
    let forms: Vec<&str> = forms.iter().map(String::as_str).collect();
    let list = draw_page("/Resources << /XObject << /F 5 0 R >> >>", "/F Do", &forms);
    assert_eq!(list.skipped.iter().collect::<Vec<_>>(), [&Skipped::Rest]);
    let count = |wanted: fn(&Item) -> bool| list.items.iter().filter(|item| wanted(item)).count();
    assert!(count(|item| matches!(item, Item::Stroke { .. })) > 1000);
    let clips = count(|item| matches!(item, Item::Clip { .. }));
    assert_eq!(clips, count(|item| matches!(item, Item::Unclip)));
}

#[test]
fn numbers_that_are_missing_or_too_large_are_ignored() {
    let huge = "9".repeat(400);
    let list = draw(&format!(
        "1 m {huge}.0 1 m 1 1 m {huge}.0 0 l 2 l 2 2 l \
         1e300 cm 9 0 0 9 0 cm S"
    ));
    assert_eq!(sketch(&list), [format!("stroke {BLACK} M1,199 L2,198")]);
}

#[test]
fn forms_inside_forms_have_a_limit() {
    let chain = |forms: usize| {
        let mut objects: Vec<String> = (6..5 + forms)
            .map(|next| {
                let resources = format!("/Resources << /XObject << /F {next} 0 R >> >>");
                stream(&format!("/Subtype /Form {resources}"), "/F Do")
            })
            .collect();
        objects.push(stream("/Subtype /Form", "1 1 m f"));
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let list = draw_page(
            "/Resources << /XObject << /F 5 0 R >> >>",
            "/F Do",
            &objects,
        );
        (list.items.len(), list.skipped.contains(&Skipped::Rest))
    };
    assert_eq!(chain(MAX_FORM_DEPTH), (1, false));
    assert_eq!(chain(MAX_FORM_DEPTH + 1), (0, true));
}

#[test]
fn saved_states_have_a_limit() {
    let nested = |states: usize| {
        let list = draw(&("q ".repeat(states) + "1 1 m f"));
        (list.items.len(), list.skipped.contains(&Skipped::Rest))
    };
    assert_eq!(nested(MAX_SAVED), (1, false));
    assert_eq!(nested(MAX_SAVED + 1), (0, true));
}
