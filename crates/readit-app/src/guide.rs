//! What leads to other places, with those places as the window sees them: in
//! points from the left top corner of the page as shown.

use readit_core::document::Document;
use readit_core::navigation::{Navigator, Place, Target};
use readit_core::page::{Page, Rect};
use readit_render::page_text::Area;
use readit_render::shown_area;

/// A point of a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub page: usize,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Goal {
    Spot(Spot),
    Web(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub area: Area,
    pub goal: Goal,
}

/// A line of the outline.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub title: String,
    pub goal: Option<Goal>,
    pub depth: usize,
    /// Whether what is inside is shown.
    pub is_open: bool,
}

pub fn outline(navigator: &Navigator, doc: &Document, pages: &[Page]) -> Vec<Heading> {
    let headings = navigator.outline(doc).into_iter();
    headings
        .map(|heading| Heading {
            title: heading.title,
            goal: heading.target.and_then(|target| goal(target, pages)),
            depth: heading.depth,
            is_open: heading.is_open,
        })
        .collect()
}

pub fn links(navigator: &Navigator, doc: &Document, pages: &[Page], page: &Page) -> Vec<Link> {
    let links = navigator.links(doc, page).into_iter();
    links
        .filter_map(|link| {
            Some(Link {
                area: shown_area(page, &link.area),
                goal: goal(link.target, pages)?,
            })
        })
        .collect()
}

fn goal(target: Target, pages: &[Page]) -> Option<Goal> {
    match target {
        Target::Place(place) => spot(&place, pages).map(Goal::Spot),
        Target::Web(address) => Some(Goal::Web(address)),
    }
}

/// What the place does not say is the start of its page.
fn spot(place: &Place, pages: &[Page]) -> Option<Spot> {
    let page = pages.get(place.page)?;
    let left = place.left.unwrap_or(page.crop_box.left());
    let top = place.top.unwrap_or(page.crop_box.top());
    let area = shown_area(page, &Rect::from_corners(left, top, left, top)?);
    Some(Spot {
        page: place.page,
        x: area.left.max(0.0).into(),
        y: area.top.max(0.0).into(),
    })
}
