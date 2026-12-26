//! The rasterizer that draws with `vello_cpu`.

mod pictures;

use std::collections::HashSet;
use std::collections::hash_map::{Entry, HashMap};
use std::ops::Range;
use std::sync::Arc;

use rayon::prelude::*;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, PathEl, Rect, Shape as _, Stroke};
use vello_cpu::peniko::{Fill, ImageSampler, Mix};
use vello_cpu::{
    ImageSource, Pixmap, PixmapMut, RasterizerSettings, RenderContext, ResetOptions, Resources,
    TargetInit,
};

use crate::display_list::{
    Blend, Color, DisplayList, FillRule, Item, LineCap, LineJoin, Shape, StrokeStyle,
};
use crate::geometry::{Matrix, Path, Point, Segment};
use crate::rasterizer::{Area, Image, ImageTooLarge, Rasterizer};
use crate::vello::pictures::{PixmapKey, Place, Source};

/// Lines are never thinner than this, in pixels, so that they do not fade
/// away when the page is small.
const MIN_THICKNESS: f64 = 1.0;
/// Dashes that repeat in less than this, in pixels, cannot be told apart.
const MIN_DASH_PERIOD: f64 = 0.25;
/// Most dashes drawn one by one in a page.
const MAX_DASHES: f64 = 1e6;
/// Points stay within this distance, in pixels: vello_cpu runs out of
/// memory splitting longer curves, and its numbers, of 32 bits, have lost
/// their shape anyway.
const MAX_COORDINATE: f64 = 1e9;
/// Strokes stretched more than this times are flat, and not drawn.
const MAX_STRETCH: f64 = 1e4;

/// Most pixels of the pictures of a page, each at the size it is drawn: 1 GB.
const MAX_PICTURE_PIXELS: usize = 256 << 20;

/// The page is drawn in bands, each in a thread, if they have at least this
/// many rows. It is a multiple of the 4 rows that vello_cpu draws at once.
const MIN_BAND: usize = 64;
/// Fewer items than this are not worth another thread.
const MIN_ITEMS: usize = 256;
/// A page that needs more memory than this is painted little by little: that
/// is slower, so it is much more than what real pages need.
const BATCH: usize = 256 << 20;
/// A page with more items than this is split before they are prepared.
const MAX_WHOLE: usize = 64 << 10;
/// The memory that painting takes, about, as measured: for each item, for each
/// segment of its path, and for each pixel that the path goes through.
const ITEM_BYTES: usize = 400;
const SEGMENT_BYTES: usize = 50;
const PIXEL_BYTES: f64 = 10.0;

/// Keeps its memory from one page to the next.
#[derive(Default)]
pub struct VelloCpu {
    bands: Vec<Option<Band>>,
}

/// What draws a band. It shares nothing with the others.
struct Band {
    context: RenderContext,
    resources: Resources,
}

impl Rasterizer for VelloCpu {
    fn render_area(
        &mut self,
        list: &DisplayList,
        scale: f64,
        area: Area,
    ) -> Result<Image, ImageTooLarge> {
        self.render_in_batches(list, scale, area, BATCH)
    }
}

impl VelloCpu {
    /// Draws `area` in batches that take about `batch` bytes.
    fn render_in_batches(
        &mut self,
        list: &DisplayList,
        scale: f64,
        area: Area,
        batch: usize,
    ) -> Result<Image, ImageTooLarge> {
        if !area.can_be_drawn(scale) {
            return Err(ImageTooLarge);
        }
        let Area { width, height, .. } = area;
        let page = Matrix([
            scale,
            0.0,
            0.0,
            scale,
            -f64::from(area.left),
            -f64::from(area.top),
        ]);
        let plan = Plan::new(list, page, (width, height));
        let rows = usize::from(height)
            // With more bands than threads, what is in several costs more.
            .div_ceil(rayon::current_num_threads())
            .next_multiple_of(4)
            .max(MIN_BAND);
        let row = usize::from(width) * 4;
        let mut rgba = vec![0; row * usize::from(height)];
        let count = usize::from(height).div_ceil(rows);
        if self.bands.len() < count {
            self.bands.resize_with(count, || None);
        }
        let mut paint = |steps: &[Step], below: TargetInit| {
            let bands = self
                .bands
                .par_iter_mut()
                .zip(rgba.par_chunks_mut(row * rows));
            bands.enumerate().for_each(|(i, (band, pixels))| {
                // Both fit, since they are at most the height.
                let height = (pixels.len() / row) as u16;
                let band = band.get_or_insert_with(|| Band {
                    context: RenderContext::new(width, height),
                    resources: Resources::default(),
                });
                let top = (i * rows) as f64;
                band.paint(steps, top, (width, height), pixels, below);
            });
        };
        let white = TargetInit::Clear(AlphaColor::WHITE);
        // Almost every page is painted at once. To weigh the items while they
        // are prepared costs less than to do it before.
        let whole = (list.items.len() <= MAX_WHOLE)
            .then(|| plan.steps(list, &Batch::whole(&list.items)))
            .filter(|steps| steps.iter().map(|step| step.weight).sum::<usize>() <= batch);
        if let Some(steps) = whole {
            paint(&steps, white);
        } else {
            let mut below = white;
            for batch in plan.batches(&list.items, batch) {
                paint(&plan.steps(list, &batch), below);
                below = TargetInit::SrcOver;
            }
        }
        Ok(Image {
            width,
            height,
            rgba,
        })
    }
}

impl Band {
    /// Draws what falls in the band that starts at the row `top`, over what
    /// is `below`.
    fn paint(
        &mut self,
        steps: &[Step],
        top: f64,
        size: (u16, u16),
        pixels: &mut [u8],
        below: TargetInit,
    ) {
        let (width, height) = size;
        self.context.reset_with(ResetOptions {
            size: Some(size),
            ..ResetOptions::default()
        });
        let area = Rect::new(0.0, top, width.into(), top + f64::from(height));
        let mut rest = steps.iter();
        while let Some(step) = rest.next() {
            if step.touches(&area) {
                self.context.set_blend_mode(mix(step.blend).into());
                self.take(&step.action, Affine::translate((0.0, -top)));
            } else if let Action::Clip { steps, .. } = step.action {
                // Nothing of what it clips is seen.
                rest = rest.as_slice()[steps..].iter();
            }
        }
        let Some(target) = PixmapMut::new(width, height, pixels) else {
            return;
        };
        self.context.flush();
        let settings = RasterizerSettings {
            target_init: below,
            ..RasterizerSettings::default()
        };
        self.context
            .render_with(target, &mut self.resources, settings);
    }

    /// Does `action`, with `place` from the page to the band.
    fn take(&mut self, action: &Action, place: Affine) {
        let context = &mut self.context;
        context.set_transform(place);
        match action {
            Action::Fill {
                outline,
                rule,
                color,
            } => {
                context.set_fill_rule(*rule);
                context.set_paint(paint(*color));
                context.fill_path(outline);
            }
            Action::Stroke {
                outline,
                turn,
                stroke,
                color,
            } => {
                context.set_transform(place * *turn);
                context.set_stroke(stroke.clone());
                context.set_paint(paint(*color));
                context.stroke_path(outline);
            }
            Action::Picture {
                place,
                pixmap,
                alpha,
            } => {
                context.set_fill_rule(Fill::NonZero);
                context.set_paint(vello_cpu::Image {
                    image: ImageSource::Pixmap(pixmap.clone()),
                    sampler: ImageSampler {
                        quality: place.quality,
                        alpha: *alpha,
                        ..ImageSampler::default()
                    },
                });
                context.set_paint_transform(place.pixels);
                context.fill_path(&place.outline);
                context.reset_paint_transform();
            }
            Action::Clip { outline, rule, .. } => {
                context.set_fill_rule(*rule);
                context.push_clip_path(outline);
            }
            Action::Unclip => context.pop_clip(),
            Action::Group {
                alpha,
                blend: Blend::Normal,
            } => context.push_opacity_layer(*alpha),
            Action::Group { alpha, blend } => {
                context.push_layer(None, Some(mix(*blend).into()), Some(*alpha), None, None);
            }
            Action::EndGroup => context.pop_layer(),
        }
    }
}

/// Items that are painted together, with their clips balanced.
#[derive(Debug, PartialEq)]
struct Batch {
    /// The clips opened before, that are still open.
    clips: Vec<usize>,
    items: Range<usize>,
    /// How many clips are open at the end.
    open: usize,
}

impl Batch {
    /// All of `items`, that leave no clips open.
    fn whole(items: &[Item]) -> Self {
        Self {
            clips: Vec::new(),
            items: 0..items.len(),
            open: 0,
        }
    }
}

/// The path of an item, if it has one.
fn shape(item: &Item) -> Option<&Shape> {
    match item {
        Item::Fill { shape, .. }
        | Item::Glyph { shape, .. }
        | Item::Stroke { shape, .. }
        | Item::Clip { shape, .. } => Some(shape),
        _ => None,
    }
}

fn segments(shape: &Shape) -> usize {
    shape.path.segments().len()
}

/// Splits `items`, that have these `weights`, in batches of about `size`. There
/// is at least one. What is in a group stays together, and so does a page that
/// mixes colors: in another batch they would not mix with what is below.
fn batches(items: &[Item], weights: &[usize], size: usize) -> Vec<Batch> {
    let mut batches = Vec::new();
    let mut start = 0;
    let mut reopened = Vec::new();
    // The open clips, with their weight, and the weight of them all.
    let mut clips: Vec<(usize, usize)> = Vec::new();
    let mut clips_weight = 0;
    let mut groups = 0usize;
    let mut weight = 0;
    let mut can_split = true;
    for (i, (item, own)) in items.iter().zip(weights).enumerate() {
        // Opening the clips again must not cost more than the rest.
        if groups == 0 && can_split && weight >= size.max(clips_weight) {
            let open: Vec<usize> = clips.iter().map(|(clip, _)| *clip).collect();
            batches.push(Batch {
                clips: std::mem::replace(&mut reopened, open),
                items: start..i,
                open: clips.len(),
            });
            (start, weight) = (i, 0);
        }
        weight += own;
        match item {
            Item::Clip { .. } => {
                clips.push((i, *own));
                clips_weight += own;
            }
            Item::Unclip => clips_weight -= clips.pop().map_or(0, |(_, own)| own),
            Item::Group { blend, .. } => {
                can_split &= groups > 0 || *blend == Blend::Normal;
                groups += 1;
            }
            Item::EndGroup => groups = groups.saturating_sub(1),
            _ => {}
        }
    }
    if !can_split {
        return vec![Batch::whole(items)];
    }
    batches.push(Batch {
        clips: reopened,
        items: start..items.len(),
        open: clips.len(),
    });
    batches
}

/// An item ready to be drawn, in pixels.
struct Step {
    /// Nothing is drawn out of it. `None` for what has no place.
    bounds: Option<Rect>,
    /// About how many bytes painting it takes.
    weight: usize,
    blend: Blend,
    action: Action,
}

impl Step {
    fn touches(&self, area: &Rect) -> bool {
        let Some(bounds) = self.bounds else {
            return true;
        };
        // Written so that what is not a number touches everything.
        let is_apart = bounds.x1 < area.x0
            || bounds.x0 > area.x1
            || bounds.y1 < area.y0
            || bounds.y0 > area.y1;
        !is_apart
    }
}

enum Action {
    Fill {
        outline: BezPath,
        rule: Fill,
        color: Color,
    },
    /// `turn` goes after the outline has its width.
    Stroke {
        outline: BezPath,
        turn: Affine,
        stroke: Stroke,
        color: Color,
    },
    Picture {
        place: Place,
        pixmap: Arc<Pixmap>,
        alpha: f32,
    },
    Clip {
        outline: BezPath,
        rule: Fill,
        /// How many of the next steps it clips, with its `Unclip`.
        steps: usize,
    },
    Unclip,
    Group {
        alpha: f32,
        blend: Blend,
    },
    EndGroup,
}

/// What has to be decided for the page as a whole, before its items are
/// prepared in any order.
struct Plan {
    /// From the page to the pixels.
    page: Matrix,
    /// The width and the height of what is drawn, together: no line goes
    /// through more pixels.
    reach: f64,
    /// The items whose dashes would be too many to be drawn one by one.
    too_dashed: HashSet<usize>,
    /// The pictures of this page, ready to be painted.
    pixmaps: HashMap<PixmapKey, Arc<Pixmap>>,
}

impl Plan {
    fn new(list: &DisplayList, page: Matrix, size: (u16, u16)) -> Self {
        let mut dashes_left = MAX_DASHES;
        let mut too_dashed = HashSet::new();
        let mut pixels_left = MAX_PICTURE_PIXELS;
        let mut sources = HashMap::new();
        for (i, item) in list.items.iter().enumerate() {
            if let Item::Stroke { shape, style, .. } = item {
                let count = count_dashes(shape, style, &page);
                if count <= dashes_left {
                    dashes_left -= count;
                } else {
                    too_dashed.insert(i);
                }
            } else if let Some((source, place)) = placed(item, &page)
                && place.touches(size)
                && let Entry::Vacant(entry) = sources.entry(source.key(place.size))
            {
                let pixels = usize::from(place.size.0) * usize::from(place.size.1);
                if let Some(left) = pixels_left.checked_sub(pixels) {
                    pixels_left = left;
                    entry.insert((source, place.size));
                }
            }
        }
        let pixmap = |(key, (source, size)): (PixmapKey, (Source, (u16, u16)))| {
            (key, Arc::new(source.pixmap(size.0, size.1)))
        };
        Self {
            page,
            reach: f64::from(size.0) + f64::from(size.1),
            too_dashed,
            pixmaps: sources.into_par_iter().map(pixmap).collect(),
        }
    }

    /// Splits `items` in batches that take about `size` bytes.
    fn batches(&self, items: &[Item], size: usize) -> Vec<Batch> {
        let weights = items.par_iter().with_min_len(MIN_ITEMS);
        let weights: Vec<usize> = weights.map(|item| self.weight(item)).collect();
        batches(items, &weights, size)
    }

    /// About how many bytes painting `item` takes.
    fn weight(&self, item: &Item) -> usize {
        let Some(shape) = shape(item) else {
            return ITEM_BYTES;
        };
        let segments = segments(shape);
        let length = rough_length(&shape.path) * shape.transform.then(&self.page).scale();
        let pixels = length.min(self.reach * segments as f64);
        ITEM_BYTES + segments * SEGMENT_BYTES + (pixels * PIXEL_BYTES) as usize
    }

    fn steps(&self, list: &DisplayList, batch: &Batch) -> Vec<Step> {
        let clips = batch.clips.par_iter().copied();
        let items = clips.chain(batch.items.clone()).with_min_len(MIN_ITEMS);
        let mut steps: Vec<Step> = items
            .filter_map(|i| self.step(i, &list.items[i], lone_blend(&list.items, i)?))
            .collect();
        steps.extend((0..batch.open).map(|_| Step {
            bounds: None,
            weight: ITEM_BYTES,
            blend: Blend::Normal,
            action: Action::Unclip,
        }));
        let mut open = Vec::new();
        for i in 0..steps.len() {
            match steps[i].action {
                Action::Clip { .. } => open.push(i),
                Action::Unclip => {
                    if let Some(start) = open.pop()
                        && let Action::Clip { steps, .. } = &mut steps[start].action
                    {
                        *steps = i - start;
                    }
                }
                _ => {}
            }
        }
        steps
    }

    /// `None` if nothing of the item can be seen.
    fn step(&self, index: usize, item: &Item, blend: Blend) -> Option<Step> {
        let (bounds, action) = match item {
            Item::Fill { shape, rule, color } => self.fill(shape, *rule, *color, thicken),
            Item::Glyph { shape, color } => {
                self.fill(shape, FillRule::NonZero, *color, |outline| outline)
            }
            Item::Stroke {
                shape,
                style,
                color,
            } => self.stroke(index, shape, style, *color)?,
            Item::Picture { alpha, .. } => self.picture(item, *alpha)?,
            Item::Stencil { .. } => self.picture(item, 1.0)?,
            Item::Clip { shape, rule } => {
                let outline = outline(&shape.path, &shape.transform.then(&self.page));
                let bounds = bounds(outline.elements());
                let action = Action::Clip {
                    outline,
                    rule: fill_rule(*rule),
                    steps: 0,
                };
                (bounds, action)
            }
            Item::Unclip => (None, Action::Unclip),
            Item::Group { alpha, blend } => (
                None,
                Action::Group {
                    alpha: *alpha,
                    blend: *blend,
                },
            ),
            Item::EndGroup => (None, Action::EndGroup),
        };
        Some(Step {
            bounds,
            weight: self.weight(item),
            blend,
            action,
        })
    }

    fn fill(
        &self,
        shape: &Shape,
        rule: FillRule,
        color: Color,
        finish: impl Fn(BezPath) -> BezPath,
    ) -> (Option<Rect>, Action) {
        let outline = finish(outline(&shape.path, &shape.transform.then(&self.page)));
        let bounds = bounds(outline.elements());
        let action = Action::Fill {
            outline,
            rule: fill_rule(rule),
            color,
        };
        (bounds, action)
    }

    fn picture(&self, item: &Item, alpha: f32) -> Option<(Option<Rect>, Action)> {
        let (source, place) = placed(item, &self.page)?;
        let pixmap = self.pixmaps.get(&source.key(place.size))?.clone();
        let bounds = place.outline.bounding_box();
        let action = Action::Picture {
            place,
            pixmap,
            alpha,
        };
        Some((Some(bounds), action))
    }

    fn stroke(
        &self,
        index: usize,
        shape: &Shape,
        style: &StrokeStyle,
        mut color: Color,
    ) -> Option<(Option<Rect>, Action)> {
        let matrix = shape.transform.then(&self.page);
        let scale = matrix.scale();
        let width = style.width * scale;
        let (grow, turn) = if width > MIN_THICKNESS {
            split_scale(&matrix, scale)
        } else {
            // The thinnest line is as thin in every direction.
            (matrix, Matrix::IDENTITY)
        };
        let stretch = turn.0[..4]
            .iter()
            .fold(0.0, |most: f64, part| most.max(part.abs()));
        if stretch > MAX_STRETCH {
            return None;
        }
        let width = width.clamp(MIN_THICKNESS, MAX_COORDINATE);
        let mut stroke = pen(style, width);
        if let Some(dashes) = Dashes::new(style, scale) {
            if dashes.can_be_seen() && !self.too_dashed.contains(&index) {
                stroke = stroke.with_dashes(dashes.phase, dashes.lengths);
            } else if style.cap == LineCap::Butt {
                color.alpha *= dashes.ink as f32;
            }
        }
        let outline = outline(&shape.path, &grow);
        let turn = Affine::new(turn.0);
        // The farthest that a corner or an end goes, in any direction.
        let reach = width * style.miter_limit.max(2.0) * stretch;
        let bounds = bounds(outline.elements())
            .map(|bounds| turn.transform_rect_bbox(bounds).inflate(reach, reach));
        let action = Action::Stroke {
            outline,
            turn,
            stroke,
            color,
        };
        Some((bounds, action))
    }
}

/// How the item `index` mixes with what is below. An item alone in a group
/// takes the blend of the group, which then has nothing to do and is `None`.
fn lone_blend(items: &[Item], index: usize) -> Option<Blend> {
    let group_from = |start: usize| match items.get(start..start + 3)? {
        [Item::Group { alpha: 1.0, blend }, item, Item::EndGroup] if item.is_paint() => {
            Some(*blend)
        }
        _ => None,
    };
    let around = |before: usize| group_from(index.checked_sub(before)?);
    match items[index] {
        Item::Group { .. } if around(0).is_some() => None,
        Item::EndGroup if around(2).is_some() => None,
        _ => Some(around(1).unwrap_or(Blend::Normal)),
    }
}

fn mix(blend: Blend) -> Mix {
    match blend {
        Blend::Normal => Mix::Normal,
        Blend::Multiply => Mix::Multiply,
        Blend::Screen => Mix::Screen,
        Blend::Overlay => Mix::Overlay,
        Blend::Darken => Mix::Darken,
        Blend::Lighten => Mix::Lighten,
        Blend::ColorDodge => Mix::ColorDodge,
        Blend::ColorBurn => Mix::ColorBurn,
        Blend::HardLight => Mix::HardLight,
        Blend::SoftLight => Mix::SoftLight,
        Blend::Difference => Mix::Difference,
        Blend::Exclusion => Mix::Exclusion,
        Blend::Hue => Mix::Hue,
        Blend::Saturation => Mix::Saturation,
        Blend::Color => Mix::Color,
        Blend::Luminosity => Mix::Luminosity,
    }
}

/// The picture of an item and where it goes, if it has one that can be seen.
fn placed<'a>(item: &'a Item, page: &Matrix) -> Option<(Source<'a>, Place)> {
    let (source, transform) = match item {
        Item::Picture {
            picture, transform, ..
        } => (Source::Picture(picture), transform),
        Item::Stencil {
            stencil,
            transform,
            color,
        } => (Source::Stencil(stencil, *color), transform),
        _ => return None,
    };
    let place = Place::new(&transform.then(page), source.size())?;
    Some((source, place))
}

/// How many dashes a line has, if they can be told apart.
fn count_dashes(shape: &Shape, style: &StrokeStyle, page: &Matrix) -> f64 {
    let scale = shape.transform.then(page).scale();
    match Dashes::new(style, scale) {
        Some(dashes) if dashes.can_be_seen() => path_length(&shape.path) * scale / dashes.period,
        _ => 0.0,
    }
}

fn fill_rule(rule: FillRule) -> Fill {
    match rule {
        FillRule::NonZero => Fill::NonZero,
        FillRule::EvenOdd => Fill::EvenOdd,
    }
}

/// The dashes of a line, in pixels.
struct Dashes {
    /// Dashes and gaps by turns, always in pairs.
    lengths: Vec<f64>,
    /// The sum of the lengths.
    period: f64,
    /// Where the line starts, from 0 to the period.
    phase: f64,
    /// The part of the line that is not gaps, from 0 to 1.
    ink: f64,
}

impl Dashes {
    /// `None` for a solid line, or one with no length in pixels.
    fn new(style: &StrokeStyle, scale: f64) -> Option<Self> {
        let mut lengths: Vec<f64> = style.dashes.iter().map(|length| length * scale).collect();
        if lengths.len() % 2 == 1 {
            lengths.extend_from_within(..);
        }
        let period: f64 = lengths.iter().sum();
        if period <= 0.0 {
            return None;
        }
        let ink: f64 = lengths.iter().step_by(2).sum();
        Some(Self {
            lengths,
            period,
            phase: (style.dash_phase * scale).rem_euclid(period),
            ink: ink / period,
        })
    }

    fn can_be_seen(&self) -> bool {
        self.period >= MIN_DASH_PERIOD
    }
}

/// A solid line with the ends and corners of `style`.
fn pen(style: &StrokeStyle, width: f64) -> Stroke {
    Stroke::new(width)
        .with_caps(match style.cap {
            LineCap::Butt => Cap::Butt,
            LineCap::Round => Cap::Round,
            LineCap::Square => Cap::Square,
        })
        .with_join(match style.join {
            LineJoin::Miter => Join::Miter,
            LineJoin::Round => Join::Round,
            LineJoin::Bevel => Join::Bevel,
        })
        .with_miter_limit(style.miter_limit)
}

/// Two matrices that make `matrix` together: one that grows by `scale` and
/// another that turns and deforms. The paths of strokes grow before vello_cpu
/// sees them because it takes the precision of a line from the numbers a and
/// d of its matrix, which are 0 in a page turned 90 degrees.
fn split_scale(matrix: &Matrix, scale: f64) -> (Matrix, Matrix) {
    let [a, b, c, d, e, f] = matrix.0;
    let grow = Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]);
    let turn = Matrix([a / scale, b / scale, c / scale, d / scale, e, f]);
    (grow, turn)
}

fn paint(color: Color) -> AlphaColor<Srgb> {
    AlphaColor::new([color.red, color.green, color.blue, color.alpha])
}

/// `path` once `matrix` is applied, without the numbers vello_cpu cannot
/// take.
fn outline(path: &Path, matrix: &Matrix) -> BezPath {
    let at = |point: Point| {
        let Point { x, y } = matrix.apply(point);
        let limit = |value: f64| value.clamp(-MAX_COORDINATE, MAX_COORDINATE);
        (limit(x), limit(y))
    };
    let mut outline = BezPath::with_capacity(path.segments().len());
    for segment in path.segments() {
        match *segment {
            Segment::Move(point) => outline.move_to(at(point)),
            Segment::Line(point) => outline.line_to(at(point)),
            Segment::Curve(a, b, point) => outline.curve_to(at(a), at(b), at(point)),
            Segment::Close => outline.close_path(),
        }
    }
    outline
}

/// Turns the subpaths that are thinner than a line into lines. Many tables
/// are drawn as filled rectangles with almost no height.
fn thicken(outline: BezPath) -> BezPath {
    let is_start = |element: &PathEl| matches!(element, PathEl::MoveTo(_));
    let subpaths = || outline.elements().chunk_by(|_, next| !is_start(next));
    if !subpaths().any(|subpath| thin_box(subpath).is_some()) {
        return outline;
    }
    let mut result = BezPath::new();
    for subpath in subpaths() {
        match thin_box(subpath) {
            Some(line) => result.extend(line.path_elements(0.0)),
            None => result.extend(subpath.iter().copied()),
        }
    }
    result
}

/// The line that shows a subpath too thin to be seen, or `None` if it is
/// thick enough, or only a dot.
fn thin_box(subpath: &[PathEl]) -> Option<Rect> {
    let bounds = bounds(subpath)?;
    let missing_width = (MIN_THICKNESS - bounds.width()) / 2.0;
    let missing_height = (MIN_THICKNESS - bounds.height()) / 2.0;
    match (missing_width > 0.0, missing_height > 0.0) {
        (true, false) => Some(bounds.inflate(missing_width, 0.0)),
        (false, true) => Some(bounds.inflate(0.0, missing_height)),
        _ => None,
    }
}

/// The box around the points of a path, also those that control curves.
fn bounds(path: &[PathEl]) -> Option<Rect> {
    let start = path.first()?.end_point()?;
    let points = path.iter().flat_map(|element| match *element {
        PathEl::MoveTo(point) | PathEl::LineTo(point) => [point; 3],
        PathEl::QuadTo(a, point) => [a, point, point],
        PathEl::CurveTo(a, b, point) => [a, b, point],
        PathEl::ClosePath => [start; 3],
    });
    Some(
        points.fold(Rect::from_points(start, start), |bounds, point| {
            bounds.union_pt(point)
        }),
    )
}

/// The columns and rows that a path goes through, but for the lines that close
/// it: something like its length, and much faster.
fn rough_length(path: &Path) -> f64 {
    let mut length = 0.0;
    let mut pen = Point::new(0.0, 0.0);
    for segment in path.segments() {
        let (is_drawn, end) = match *segment {
            Segment::Move(point) => (0.0, point),
            Segment::Line(point) | Segment::Curve(_, _, point) => (1.0, point),
            Segment::Close => continue,
        };
        length += is_drawn * ((end.x - pen.x).abs() + (end.y - pen.y).abs());
        pen = end;
    }
    length
}

/// The length of the lines and of the control lines of the curves: never
/// less than the real length.
fn path_length(path: &Path) -> f64 {
    let distance = |a: Point, b: Point| (b.x - a.x).hypot(b.y - a.y);
    let mut length = 0.0;
    let mut start = Point::new(0.0, 0.0);
    let mut pen = start;
    for segment in path.segments() {
        let end = match *segment {
            Segment::Move(point) => {
                start = point;
                pen = point;
                point
            }
            Segment::Line(point) => point,
            Segment::Curve(a, b, point) => {
                length += distance(pen, a) + distance(a, b);
                pen = b;
                point
            }
            Segment::Close => start,
        };
        length += distance(pen, end);
        pen = end;
    }
    length
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::display_list::{Color, FillRule, Item, LineCap, Shape, StrokeStyle};
    use crate::geometry::{Matrix, Path, Point};
    use crate::picture::{Colors, Picture, Raster};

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
        let list = page(vec![
            fill(rect(0.0, 0.0, 1.0, 1.0), BLACK),
            fill(rect(19.0, 9.0, 1.0, 1.0), BLACK),
        ]);
        let mut rasterizer = VelloCpu::default();
        for scale in [3.0, 1.0, 5.0, 5.0] {
            let image = rasterizer.render(&list, scale).expect("small image");
            assert_eq!(f64::from(image.width), 20.0 * scale);
            assert_eq!(pixel(&image, 0, 0), BLACK_PIXEL);
            assert_eq!(pixel(&image, 6, 0), WHITE_PIXEL);
            let (right, bottom) = (image.width - 1, image.height - 1);
            let corner = pixel(&image, right.into(), bottom.into());
            assert_eq!(corner, BLACK_PIXEL);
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
            Item::Group {
                alpha: 0.5,
                blend: Blend::Normal,
            },
        ];
        items.extend(overlapped(BLACK));
        items.extend([Item::EndGroup, Item::Unclip]);
        let image = render(items, 1.0);
        assert_near(pixel(&image, 1, 1), [128; 3]);
        assert_near(pixel(&image, 5, 1), [128; 3]);
        assert_eq!(pixel(&image, 5, 5), WHITE_PIXEL);
    }

    #[test]
    fn a_group_can_darken_what_is_below() {
        let color = |red, green, blue| Color {
            red,
            green,
            blue,
            alpha: 1.0,
        };
        let items = vec![
            fill(rect(0.0, 0.0, 5.0, 20.0), BLACK),
            Item::Group {
                alpha: 1.0,
                blend: Blend::Multiply,
            },
            fill(rect(0.0, 0.0, 10.0, 10.0), color(1.0, 1.0, 0.0)),
            Item::EndGroup,
        ];
        let image = render(items, 1.0);
        assert_eq!(pixel(&image, 2, 2), BLACK_PIXEL);
        assert_near(pixel(&image, 7, 2), [255, 255, 0]);
        assert_eq!(pixel(&image, 15, 2), WHITE_PIXEL);
    }

    #[test]
    fn each_way_to_mix_has_its_color() {
        let color = |[red, green, blue]: [f32; 3]| Color {
            red,
            green,
            blue,
            alpha: 1.0,
        };
        let mixed = |blend, below, above, pieces: usize| {
            let mut items = vec![fill(rect(0.0, 0.0, 20.0, 20.0), color(below))];
            items.push(Item::Group { alpha: 1.0, blend });
            items.extend(vec![fill(rect(0.0, 0.0, 9.5, 20.0), color(above)); pieces]);
            items.push(Item::EndGroup);
            let image = render(items, 1.0);
            [
                pixel(&image, 3, 3),
                pixel(&image, 9, 3),
                pixel(&image, 12, 3),
            ]
        };
        let grays = [
            (Blend::Normal, 0.6),
            (Blend::Multiply, 0.12),
            (Blend::Screen, 0.68),
            (Blend::Overlay, 0.24),
            (Blend::Darken, 0.2),
            (Blend::Lighten, 0.6),
            (Blend::ColorDodge, 0.5),
            (Blend::ColorBurn, 0.0),
            (Blend::HardLight, 0.36),
            (Blend::SoftLight, 0.25),
            (Blend::Difference, 0.4),
            (Blend::Exclusion, 0.56),
        ];
        let (blue, red) = ([0.4, 0.4, 0.8], [0.6, 0.3, 0.3]);
        let hues = [
            (Blend::Hue, [0.724, 0.324, 0.324]),
            (Blend::Saturation, [0.411, 0.411, 0.711]),
            (Blend::Color, [0.654, 0.354, 0.354]),
            (Blend::Luminosity, [0.346, 0.346, 0.746]),
        ];
        let grays = grays.map(|(blend, gray)| (blend, [0.2; 3], [0.6; 3], [gray; 3]));
        let hues = hues.map(|(blend, expected)| (blend, blue, red, expected));
        for (blend, below, above, expected) in grays.into_iter().chain(hues) {
            let alone = mixed(blend, below, above, 1);
            let expected = expected.map(|part| (part * 255.0_f32).round() as u8);
            assert_near(alone[0], expected);
            assert_near(alone[2], below.map(|part| (part * 255.0_f32).round() as u8));
            // Something alone needs no layer, and looks the same as in one.
            if blend != Blend::Normal {
                let layered = mixed(blend, below, above, 2);
                assert_near(alone[0], layered[0]);
            }
        }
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
        let round = StrokeStyle {
            cap: LineCap::Round,
            ..wide(10.0)
        };
        let needle = Shape {
            transform: Matrix([1e30, 0.0, 0.0, 1e-20, 0.0, 0.0]),
            ..shape(|path| {
                path.move_to(Point::new(-1.0, 0.0));
                path.curve_to(
                    Point::new(1.0, 1e20),
                    Point::new(-1.0, 2e20),
                    Point::new(1.0, 3e20),
                );
            })
        };
        render(vec![stroke(needle, round)], 1.0);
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

    #[test]
    fn a_thin_line_is_as_thin_in_every_direction() {
        let stretched = |from, to| Shape {
            transform: Matrix([1.0, 0.0, 0.0, 0.01, 0.0, 0.0]),
            ..line(from, to)
        };
        let image = render(
            vec![
                stroke(stretched((5.0, 0.0), (5.0, 1000.0)), wide(1.0)),
                stroke(stretched((8.0, 550.0), (20.0, 550.0)), wide(1.0)),
            ],
            1.0,
        );
        let ink = |pixels: &mut dyn Iterator<Item = (usize, usize)>| -> i32 {
            pixels
                .map(|(x, y)| 255 - i32::from(pixel(&image, x, y)[0]))
                .sum()
        };
        let across = ink(&mut (0..8).map(|x| (x, 2)));
        let down = ink(&mut (0..10).map(|y| (12, y)));
        assert!((250..=260).contains(&across), "{across}");
        assert!((250..=260).contains(&down), "{down}");
    }

    #[test]
    fn a_line_of_one_pixel_is_not_deformed() {
        let stretched = Shape {
            transform: Matrix([4.0, 0.0, 0.0, 0.25, 0.0, 0.0]),
            ..line((2.625, 0.0), (2.625, 40.0))
        };
        let image = render(vec![stroke(stretched, wide(1.0))], 1.0);
        assert_eq!(pixel(&image, 10, 5), BLACK_PIXEL);
        assert_eq!(pixel(&image, 9, 5), WHITE_PIXEL);
        assert_eq!(pixel(&image, 11, 5), WHITE_PIXEL);
    }

    #[test]
    fn dashes_are_counted_in_pixels() {
        let shade = |dash: f64, length: f64| {
            let scale = 1e4;
            let line = Shape {
                transform: Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]),
                ..line((0.0, 5.0 / scale), (length / scale, 5.0 / scale))
            };
            let style = StrokeStyle {
                width: 10.0 / scale,
                ..dashed(&[dash / scale], 0.0)
            };
            pixel(&render(vec![stroke(line, style)], 1.0), 5, 5)
        };
        assert_near(shade(1.0, 1e8), [128; 3]);
        assert_eq!(shade(5e3, 1e7), BLACK_PIXEL);
    }

    #[test]
    fn a_line_squeezed_until_flat_is_still_drawn() {
        let flat = Shape {
            transform: Matrix([1.0, 0.0, 0.0, 0.0, 0.0, 5.5]),
            ..line((0.0, 0.0), (20.0, 9.0))
        };
        for style in [wide(1.0), dashed(&[1.0], 0.0)] {
            let image = render(vec![stroke(flat.clone(), style)], 1.0);
            assert_eq!(pixel(&image, 9, 5), BLACK_PIXEL);
            assert_eq!(pixel(&image, 9, 7), WHITE_PIXEL);
        }
    }

    #[test]
    fn fills_without_thickness_are_drawn_as_lines() {
        let grid = shape(|path| {
            path.rectangle(Point::new(2.0, 3.5), 10.0, 0.0);
            path.rectangle(Point::new(15.5, 0.0), 0.0, 9.0);
            path.rectangle(Point::new(0.0, 6.0), 4.0, 4.0);
        });
        let image = render(vec![fill(grid, BLACK)], 1.0);
        for (x, y) in [(2, 3), (11, 3), (15, 0), (15, 8), (0, 6), (3, 9)] {
            assert_eq!(pixel(&image, x, y), BLACK_PIXEL, "{x},{y}");
        }
        for (x, y) in [(1, 3), (12, 3), (5, 2), (5, 4), (14, 5), (16, 5), (4, 7)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
        }
    }

    #[test]
    fn a_curve_is_as_thick_as_it_bulges() {
        let moon = shape(|path| {
            path.move_to(Point::new(2.0, 9.0));
            path.curve_to(
                Point::new(2.0, 0.0),
                Point::new(18.0, 0.0),
                Point::new(18.0, 9.0),
            );
        });
        let image = render(vec![fill(moon, BLACK)], 1.0);
        assert_eq!(pixel(&image, 10, 5), BLACK_PIXEL);
    }

    fn picture(size: (usize, usize), rgb: Vec<u8>, alpha: Option<Vec<u8>>) -> Arc<Picture> {
        let raster = Raster::new(size.0, size.1, rgb).expect("whole pixels");
        Arc::new(Picture {
            colors: Colors::Rgb(raster),
            alpha: alpha.map(|bytes| Raster::new(size.0, size.1, bytes).expect("whole pixels")),
        })
    }

    fn show(picture: Arc<Picture>, transform: [f64; 6], alpha: f32) -> Item {
        Item::Picture {
            picture,
            transform: Matrix(transform),
            alpha,
        }
    }

    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    #[test]
    fn pictures_go_where_they_should_in_any_direction() {
        let halves = picture((2, 1), [RED, BLUE].concat(), None);
        let draw = |transform| render(vec![show(halves.clone(), transform, 1.0)], 2.0);
        let image = draw([10.0, 0.0, 0.0, 4.0, 5.0, 3.0]);
        assert_eq!(pixel(&image, 10, 6), RED);
        assert_eq!(pixel(&image, 29, 13), BLUE);
        for (x, y) in [(9, 6), (30, 6), (10, 5), (10, 14)] {
            assert_eq!(pixel(&image, x, y), WHITE_PIXEL, "{x},{y}");
        }
        // Mirrored, and turned with the left side up.
        let image = draw([-10.0, 0.0, 0.0, 4.0, 15.0, 3.0]);
        assert_eq!((pixel(&image, 10, 6), pixel(&image, 29, 6)), (BLUE, RED));
        let image = draw([0.0, 8.0, -4.0, 0.0, 10.0, 1.0]);
        assert_eq!((pixel(&image, 12, 2), pixel(&image, 19, 17)), (RED, BLUE));
        assert_eq!(pixel(&image, 11, 2), WHITE_PIXEL);
    }

    #[test]
    fn very_enlarged_pictures_show_their_pixels() {
        let halves = picture((2, 1), [RED, BLUE].concat(), None);
        let image = render(
            vec![show(halves, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        assert_eq!((pixel(&image, 9, 5), pixel(&image, 10, 5)), (RED, BLUE));
        // Photos made a bit larger look smooth.
        let columns = (0..10).flat_map(|x| if x < 5 { RED } else { BLUE });
        let photo = picture((10, 1), columns.collect(), None);
        let image = render(
            vec![show(photo, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        let [red, _, blue] = pixel(&image, 9, 5);
        assert!(red > blue && blue > 0, "{red} {blue}");
    }

    #[test]
    fn pictures_mix_with_what_is_below() {
        let see_through = picture((2, 1), [RED, BLUE].concat(), Some(vec![0, 51]));
        let whole = [20.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let image = render(vec![show(see_through, whole, 1.0)], 1.0);
        assert_eq!(pixel(&image, 0, 0), WHITE_PIXEL);
        assert_near(pixel(&image, 19, 9), [204, 204, 255]);
        let opaque = picture((1, 1), RED.to_vec(), None);
        let image = render(vec![show(opaque, whole, 0.2)], 1.0);
        assert_near(pixel(&image, 5, 5), [255, 204, 204]);
    }

    #[test]
    fn small_pictures_average_their_detail() {
        // Black and white columns, ten for each pixel.
        let stripes = (0..200 * 3).map(|i| if i / 3 % 2 == 0 { 0 } else { 255 });
        let stripes = picture((200, 1), stripes.collect(), None);
        let image = render(
            vec![show(stripes, [20.0, 0.0, 0.0, 10.0, 0.0, 0.0], 1.0)],
            1.0,
        );
        for x in 0..20 {
            assert_near(pixel(&image, x, 5), [128; 3]);
        }
    }

    #[test]
    fn pictures_side_by_side_leave_no_gap() {
        let black = picture((1, 1), vec![0; 3], None);
        let strip = |y| show(black.clone(), [20.0, 0.0, 0.0, 2.5, 0.0, y], 1.0);
        let image = render(vec![strip(0.0), strip(2.5), strip(5.0), strip(7.5)], 1.0);
        for y in 0..10 {
            assert_eq!(pixel(&image, 5, y), BLACK_PIXEL, "{y}");
        }
        // One that is thinner than a pixel can still be seen.
        let thin = show(black.clone(), [20.0, 0.0, 0.0, 0.01, 0.0, 4.5], 1.0);
        let image = render(vec![thin], 1.0);
        assert_eq!(pixel(&image, 5, 4), BLACK_PIXEL);
    }

    #[test]
    fn stencils_paint_with_a_color() {
        let stencil = Raster::new(2, 1, vec![255, 0]).expect("two pixels");
        let color = Color {
            red: 1.0,
            alpha: 0.2,
            ..BLACK
        };
        let item = Item::Stencil {
            stencil: Arc::new(stencil),
            transform: Matrix([20.0, 0.0, 0.0, 10.0, 0.0, 0.0]),
            color,
        };
        let image = render(vec![item], 1.0);
        assert_near(pixel(&image, 2, 5), [255, 204, 204]);
        assert_eq!(pixel(&image, 17, 5), WHITE_PIXEL);
    }

    #[test]
    fn pictures_of_any_size_can_be_drawn() {
        let dot = picture((1, 1), RED.to_vec(), None);
        let long = picture((70_000, 1), vec![0; 210_000], None);
        for transform in [
            [1e12, 0.0, 0.0, 1e12, -1e11, -1e11],
            [0.0, 0.0, 0.0, 0.0, 5.0, 5.0],
            [1e-9, 1e-9, 1e-9, 1e-9, 5.0, 5.0],
            [1e300, 1e300, -1e300, 1e300, 0.0, 0.0],
            [70_000.0, 1.0, -1.0, 9.0, -10.0, 0.0],
        ] {
            let items = vec![
                show(dot.clone(), transform, 1.0),
                show(long.clone(), transform, 1.0),
            ];
            render(items, 1.0);
        }
        let image = render(vec![show(dot, [1e6, 0.0, 0.0, 1e6, -1e5, -1e5], 1.0)], 1.0);
        assert_eq!(pixel(&image, 5, 5), RED);
    }

    #[test]
    fn a_part_of_a_page_is_the_same_as_in_the_whole() {
        let picture = Picture {
            colors: Colors::Gray(Raster::new(2, 2, vec![0, 90, 180, 40]).expect("four pixels")),
            alpha: None,
        };
        let list = page(vec![
            Item::Picture {
                picture: Arc::new(picture),
                transform: Matrix([7.3, 0.0, 0.0, 6.1, 1.2, 2.7]),
                alpha: 1.0,
            },
            fill(rect(3.1, 1.3, 9.7, 4.9), BLACK),
            stroke(line((0.0, 9.0), (20.0, 1.0)), wide(0.7)),
            stroke(line((0.0, 5.0), (20.0, 5.0)), wide(0.0)),
        ]);
        let mut rasterizer = VelloCpu::default();
        let whole = rasterizer.render(&list, 9.7).expect("small image");
        let area = Area {
            left: 37,
            top: 21,
            width: 110,
            height: 53,
        };
        let part = rasterizer.render_area(&list, 9.7, area);
        let part = part.expect("small image");
        assert_eq!((part.width, part.height), (110, 53));
        for y in 0..53 {
            for x in 0..110 {
                assert_near(pixel(&part, x, y), pixel(&whole, x + 37, y + 21));
            }
        }
        let empty = Area { width: 0, ..area };
        assert_eq!(
            rasterizer.render_area(&list, 1.0, empty),
            Err(ImageTooLarge)
        );
    }

    #[test]
    fn bands_are_not_seen() {
        let draw = |from, to, width| stroke(line(from, to), wide(width));
        let list = DisplayList {
            width: 40.0,
            height: 300.0,
            items: vec![
                fill(rect(2.0, 0.0, 9.0, 300.0), BLACK),
                Item::Clip {
                    shape: rect(5.0, 60.0, 35.0, 200.0),
                    rule: FillRule::NonZero,
                },
                Item::Group {
                    alpha: 0.5,
                    blend: Blend::Normal,
                },
                draw((0.0, 0.0), (40.0, 280.0), 7.0),
                show(
                    picture((2, 2), vec![250, 0, 0, 0, 250, 0, 0, 0, 250, 9, 9, 9], None),
                    [40.0, 0.0, 9.0, 260.0, 0.0, 3.0],
                    0.5,
                ),
                Item::EndGroup,
                Item::Unclip,
                // Its end reaches the row 128, where a band starts.
                draw((20.0, 120.0), (20.0, 125.0), 9.0),
                draw((0.0, 250.5), (40.0, 270.0), 0.1),
            ],
            skipped: Default::default(),
        };
        let mut rasterizer = VelloCpu::default();
        let whole = rasterizer.render(&list, 1.0).expect("small");
        assert!(usize::from(whole.height) > 4 * MIN_BAND);
        // So low that there is only one band.
        for top in (0..300).step_by(50) {
            let area = Area {
                left: 0,
                top,
                width: 40,
                height: 50,
            };
            let part = rasterizer.render_area(&list, 1.0, area).expect("small");
            let start = top as usize * 40 * 4;
            let expected = &whole.rgba[start..start + part.rgba.len()];
            let difference = part.rgba.iter().zip(expected);
            let most = difference.map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most <= Some(1), "{most:?} from the row {top}");
        }
    }

    fn clip(shape: Shape) -> Item {
        Item::Clip {
            shape,
            rule: FillRule::NonZero,
        }
    }

    fn group(blend: Blend) -> Item {
        Item::Group { alpha: 0.5, blend }
    }

    #[test]
    fn batches_are_not_seen() {
        let half = |red| Color {
            red,
            alpha: 0.4,
            ..BLACK
        };
        let slanted = |x| line((x, 0.0), (x + 7.0, 150.0));
        let photo = picture((2, 2), vec![250, 0, 0, 0, 250, 0, 0, 0, 250, 9, 9, 9], None);
        let items = |blend| {
            vec![
                fill(slanted(1.0), half(0.3)),
                stroke(slanted(3.0), wide(5.3)),
                clip(rect(2.5, 3.5, 30.2, 130.3)),
                fill(rect(1.0, 1.0, 20.5, 90.5), half(1.0)),
                clip(slanted(4.0)),
                clip(rect(5.3, 0.0, 20.0, 99.7)),
                fill(rect(0.0, 0.0, 40.0, 150.0), half(0.8)),
                Item::Unclip,
                Item::Unclip,
                group(blend),
                fill(rect(4.1, 5.2, 9.0, 100.0), half(0.5)),
                clip(rect(5.0, 9.4, 30.0, 50.0)),
                stroke(slanted(9.0), wide(8.1)),
                Item::Unclip,
                Item::EndGroup,
                show(photo.clone(), [30.0, 4.0, 3.0, 70.0, 6.0, 8.0], 0.6),
                fill(rect(10.2, 60.0, 20.0, 80.3), half(0.2)),
                Item::Unclip,
                stroke(slanted(20.0), wide(2.2)),
            ]
        };
        for blend in [Blend::Normal, Blend::Multiply, Blend::Difference] {
            let list = DisplayList {
                width: 40.0,
                height: 150.0,
                items: items(blend),
                skipped: Default::default(),
            };
            let area = Area {
                left: 0,
                top: 0,
                width: 80,
                height: 300,
            };
            let mut rasterizer = VelloCpu::default();
            let mut draw = |batch| rasterizer.render_in_batches(&list, 2.0, area, batch);
            let whole = draw(usize::MAX).expect("small");
            for batch in [1, 4000, 9000] {
                let same = draw(batch).expect("small") == whole;
                assert!(same, "{blend:?} in batches of {batch}");
            }
        }
    }

    #[test]
    fn a_page_is_split_where_nothing_else_changes() {
        let dot = || fill(line((0.0, 0.0), (1.0, 1.0)), BLACK);
        let batch = |clips: &[usize], items, open| Batch {
            clips: clips.to_vec(),
            items,
            open,
        };
        let batches = |items: &[Item], size| {
            let weight = |item: &Item| {
                if matches!(item, Item::Fill { .. }) {
                    3
                } else {
                    1
                }
            };
            let weights: Vec<usize> = items.iter().map(weight).collect();
            super::batches(items, &weights, size)
        };
        assert_eq!(batches(&[], 1), [batch(&[], 0..0, 0)]);
        let dots = [dot(), dot(), dot()];
        assert_eq!(batches(&dots, 9), [batch(&[], 0..3, 0)]);
        assert_eq!(
            batches(&dots, 6),
            [batch(&[], 0..2, 0), batch(&[], 2..3, 0)]
        );

        let clipped = [
            clip(line((0.0, 0.0), (1.0, 1.0))),
            dot(),
            dot(),
            Item::Unclip,
            dot(),
        ];
        let expected = [
            batch(&[], 0..2, 1),
            batch(&[0], 2..3, 1),
            batch(&[0], 3..5, 0),
        ];
        assert_eq!(batches(&clipped, 2), expected);

        let grouped = |blend| [dot(), group(blend), dot(), dot(), Item::EndGroup, dot()];
        let expected = [
            batch(&[], 0..1, 0),
            batch(&[], 1..5, 0),
            batch(&[], 5..6, 0),
        ];
        assert_eq!(batches(&grouped(Blend::Normal), 2), expected);
        assert_eq!(batches(&grouped(Blend::Multiply), 2), [batch(&[], 0..6, 0)]);
        // What is mixed inside a group does not see the page.
        let inside = [
            group(Blend::Normal),
            group(Blend::Multiply),
            Item::EndGroup,
            Item::EndGroup,
            dot(),
        ];
        assert_eq!(batches(&inside, 2).len(), 2);
    }

    #[test]
    fn many_open_clips_are_not_opened_again_and_again() {
        let mut items: Vec<Item> = (0..1000).map(|_| clip(rect(0.0, 0.0, 9.0, 9.0))).collect();
        items.extend((0..1000).map(|_| fill(rect(0.0, 0.0, 9.0, 9.0), BLACK)));
        let batches = batches(&items, &vec![1; items.len()], 10);
        let painted: usize = batches
            .iter()
            .map(|batch| batch.clips.len() + batch.items.len())
            .sum();
        assert!(painted <= 3 * items.len(), "{painted}");
    }
    #[test]
    fn what_crosses_the_page_weighs_more() {
        let list = page(Vec::new());
        let plan = |scale| Plan::new(&list, Matrix([scale, 0.0, 0.0, scale, 0.0, 0.0]), (20, 10));
        let weight = |shape| plan(1.0).weight(&fill(shape, BLACK));
        let short = weight(line((0.0, 0.0), (1.0, 0.0)));
        let long = weight(line((0.0, 0.0), (20.0, 0.0)));
        assert_eq!(short, ITEM_BYTES + 2 * SEGMENT_BYTES + 10);
        assert_eq!(long, short + 190);
        // What is out of the page does not count, nor numbers without sense.
        let endless = weight(line((0.0, 0.0), (1e300, f64::MAX)));
        assert_eq!(endless, ITEM_BYTES + 2 * SEGMENT_BYTES + 600);
        assert_eq!(plan(1.0).weight(&Item::Unclip), ITEM_BYTES);
        let zoomed = plan(3.0).weight(&fill(line((0.0, 0.0), (1.0, 0.0)), BLACK));
        assert_eq!(zoomed, short + 20);
    }
}
