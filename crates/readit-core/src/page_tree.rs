//! Walks the page tree into a flat list of pages (ISO 32000-2 §7.7.3).

use std::collections::HashSet;

use crate::document::Document;
use crate::error::{Error, ErrorKind, Result};
use crate::object::{Dictionary, Object, ObjectId};
use crate::page::{Page, Rect, Rotation};

/// Attributes a node passes down to its kids (ISO 32000-2 §7.7.3.4).
#[derive(Debug, Clone, Default)]
struct Inherited {
    media_box: Option<Rect>,
    crop_box: Option<Rect>,
    rotation: Option<Rotation>,
    /// Kept unresolved, usually a cheap reference, until a leaf needs it.
    resources: Option<Object>,
}

/// Every page of `doc`, in order, with inherited attributes applied.
///
/// The walk keeps its own stack instead of recursing, so a hostile tree
/// tens of thousands of levels deep cannot overflow the thread's stack.
pub(crate) fn collect_pages(doc: &Document) -> Result<Vec<Page>> {
    let mut pages = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = vec![(root(doc)?, Inherited::default())];
    while let Some((id, inherited)) = pending.pop() {
        let node = visit(doc, &mut visited, id)?;
        let attributes = inherit(doc, id, inherited, &node)?;
        match node.get("Kids") {
            Some(kids) => {
                let kids = kid_ids(doc, id, kids)?;
                pending.extend(kids.into_iter().rev().map(|kid| (kid, attributes.clone())));
            }
            None => {
                let contents = node.get("Contents").cloned().unwrap_or(Object::Null);
                pages.push(leaf(doc, id, attributes, contents)?);
            }
        }
    }
    Ok(pages)
}

/// The root of the page tree: the reference in the catalog's `/Pages`.
fn root(doc: &Document) -> Result<ObjectId> {
    match doc.catalog()?.get("Pages") {
        Some(Object::Reference(id)) => Ok(*id),
        _ => Err(Error::new(0, ErrorKind::InvalidPageTree)),
    }
}

/// The dictionary of node `id`, the first time the walk reaches it.
fn visit(doc: &Document, visited: &mut HashSet<ObjectId>, id: ObjectId) -> Result<Dictionary> {
    if !visited.insert(id) {
        return Err(doc.error_at(id, ErrorKind::PageTreeCycle));
    }
    match doc.resolve(&Object::Reference(id))? {
        Object::Dictionary(node) => Ok(node),
        _ => Err(doc.error_at(id, ErrorKind::InvalidPageTree)),
    }
}

/// The ids in `/Kids`, which must all be references.
fn kid_ids(doc: &Document, node: ObjectId, kids: &Object) -> Result<Vec<ObjectId>> {
    let invalid = || doc.error_at(node, ErrorKind::InvalidPageTree);
    let Object::Array(kids) = doc.resolve(kids)? else {
        return Err(invalid());
    };
    kids.iter()
        .map(|kid| match kid {
            Object::Reference(id) => Ok(*id),
            _ => Err(invalid()),
        })
        .collect()
}

/// `inherited`, with every attribute `node` sets itself replacing it.
fn inherit(
    doc: &Document,
    id: ObjectId,
    inherited: Inherited,
    node: &Dictionary,
) -> Result<Inherited> {
    Ok(Inherited {
        media_box: own_rect(doc, id, node, "MediaBox")?.or(inherited.media_box),
        crop_box: own_rect(doc, id, node, "CropBox")?.or(inherited.crop_box),
        rotation: own_rotation(doc, id, node)?.or(inherited.rotation),
        resources: node.get("Resources").cloned().or(inherited.resources),
    })
}

/// The box `node` sets itself at `key`, if any; malformed is InvalidPage.
fn own_rect(doc: &Document, id: ObjectId, node: &Dictionary, key: &str) -> Result<Option<Rect>> {
    let Some(object) = node.get(key) else {
        return Ok(None);
    };
    let rect = rect(doc, object)?.ok_or_else(|| doc.error_at(id, ErrorKind::InvalidPage))?;
    Ok(Some(rect))
}

/// The `/Rotate` `node` sets itself, if any; malformed is InvalidPage.
fn own_rotation(doc: &Document, id: ObjectId, node: &Dictionary) -> Result<Option<Rotation>> {
    let Some(rotate) = node.get("Rotate") else {
        return Ok(None);
    };
    let rotation = match doc.resolve(rotate)? {
        Object::Integer(degrees) => Rotation::from_degrees(degrees),
        _ => None,
    };
    rotation
        .map(Some)
        .ok_or_else(|| doc.error_at(id, ErrorKind::InvalidPage))
}

/// A rectangle written as an array of four numbers (or references to
/// them), or `None`.
pub(crate) fn rect(doc: &Document, object: &Object) -> Result<Option<Rect>> {
    let Object::Array(items) = doc.resolve(object)? else {
        return Ok(None);
    };
    let numbers = items
        .iter()
        .map(|item| Ok(number(&doc.resolve(item)?)))
        .collect::<Result<Option<Vec<f64>>>>()?;
    Ok(match numbers.as_deref() {
        Some(&[x0, y0, x1, y1]) => Rect::from_corners(x0, y0, x1, y1),
        _ => None,
    })
}

fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// The page `id`, from what it inherited and set itself.
fn leaf(doc: &Document, id: ObjectId, attributes: Inherited, contents: Object) -> Result<Page> {
    let media_box = attributes.media_box.unwrap_or(Rect::US_LETTER);
    // Like other readers, a crop box that shares nothing with the page is
    // ignored.
    let crop_box = attributes
        .crop_box
        .and_then(|crop_box| crop_box.intersection(&media_box))
        .unwrap_or(media_box);
    let resources = match attributes.resources {
        None => Dictionary::new(),
        Some(resources) => match doc.resolve(&resources)? {
            Object::Dictionary(resources) => resources,
            Object::Null => Dictionary::new(),
            _ => return Err(doc.error_at(id, ErrorKind::InvalidPage)),
        },
    };
    let rotation = attributes.rotation.unwrap_or_default();
    Ok(Page {
        id,
        media_box,
        crop_box,
        rotation,
        resources,
        contents,
    })
}

#[cfg(test)]
mod tests {
    use crate::document::Document;
    use crate::error::ErrorKind;
    use crate::object::ObjectId;
    use crate::page::{Page, Rect, Rotation};
    use crate::test_pdf::pdf;

    const CATALOG: &str = "<< /Type /Catalog /Pages 2 0 R >>";

    fn pages(objects: &[&str]) -> Vec<Page> {
        Document::from_bytes(pdf(objects))
            .expect("should open")
            .pages()
            .expect("should have pages")
    }

    fn error(objects: &[&str]) -> ErrorKind {
        Document::from_bytes(pdf(objects))
            .expect("should open")
            .pages()
            .expect_err("should fail")
            .kind
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect::from_corners(x0, y0, x1, y1).expect("finite")
    }

    #[test]
    fn leaves_come_in_order_with_inherited_or_own_boxes() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Rotate 90 >>",
        ]);
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].id, ObjectId::new(3, 0));
        assert_eq!(pages[0].media_box, rect(0.0, 0.0, 612.0, 792.0));
        assert_eq!(pages[0].crop_box, pages[0].media_box);
        assert_eq!(pages[0].rotation, Rotation::Deg0);
        assert_eq!(pages[1].id, ObjectId::new(4, 0));
        assert_eq!(pages[1].media_box, rect(0.0, 0.0, 100.0, 200.0));
        assert_eq!(pages[1].rotation, Rotation::Deg90);
    }

    #[test]
    fn attributes_are_inherited_through_several_levels() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Rotate 180 /Resources 6 0 R \
             /MediaBox [0 0 500 500] /CropBox [10 10 490 490] >>",
            "<< /Type /Pages /Kids [4 0 R] /Rotate -90 >>",
            "<< /Type /Page >>",
            "<< /Type /Page /Resources << /Font << >> >> >>",
            "<< /ProcSet [/PDF] >>",
        ]);
        let ids: Vec<u32> = pages.iter().map(|p| p.id.number).collect();
        assert_eq!(ids, [4, 5]);
        assert_eq!(pages[0].rotation, Rotation::Deg270);
        assert_eq!(pages[0].crop_box, rect(10.0, 10.0, 490.0, 490.0));
        assert!(pages[0].resources.get("ProcSet").is_some());
        assert_eq!(pages[1].rotation, Rotation::Deg180);
        assert!(pages[1].resources.get("Font").is_some());
        assert!(pages[1].resources.get("ProcSet").is_none());
    }

    #[test]
    fn a_page_without_media_box_is_us_letter() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R] >>",
            "<< /Type /Page >>",
        ]);
        assert_eq!(pages[0].media_box, rect(0.0, 0.0, 612.0, 792.0));
        assert!(pages[0].resources.is_empty());
    }

    #[test]
    fn resources_pointing_to_a_missing_object_are_empty() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R] >>",
            "<< /Type /Page /Resources 9 0 R >>",
        ]);
        assert!(pages[0].resources.is_empty());
    }

    #[test]
    fn a_very_deep_tree_does_not_overflow_the_stack() {
        const DEPTH: u32 = 50_000;
        let nodes: Vec<String> = (3..DEPTH + 3)
            .map(|n| format!("<< /Type /Pages /Kids [{} 0 R] >>", n + 1))
            .collect();
        let mut objects = vec![CATALOG, "<< /Type /Pages /Kids [3 0 R] >>"];
        objects.extend(nodes.iter().map(String::as_str));
        objects.push("<< /Type /Page >>");
        let pages = pages(&objects);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].id, ObjectId::new(DEPTH + 3, 0));
    }

    #[test]
    fn a_node_visited_twice_is_a_cycle() {
        assert_eq!(
            error(&[
                CATALOG,
                "<< /Type /Pages /Kids [3 0 R] >>",
                "<< /Type /Pages /Kids [2 0 R] >>"
            ]),
            ErrorKind::PageTreeCycle
        );
        assert_eq!(
            error(&[
                CATALOG,
                "<< /Type /Pages /Kids [3 0 R 3 0 R] >>",
                "<< /Type /Page >>"
            ]),
            ErrorKind::PageTreeCycle
        );
    }

    #[test]
    fn malformed_trees_are_rejected() {
        let invalid_tree = [
            vec!["<< /Type /Catalog >>"],
            vec![CATALOG, "(not a node)"],
            vec![CATALOG, "<< /Type /Pages /Kids [<< /Type /Page >>] >>"],
            vec![CATALOG, "<< /Type /Pages /Kids 3 >>"],
        ];
        for objects in invalid_tree {
            assert_eq!(error(&objects), ErrorKind::InvalidPageTree, "{objects:?}");
        }
        let invalid_page = [
            "<< /Type /Page /MediaBox [0 0 1] >>",
            "<< /Type /Page /MediaBox [0 0 1 (x)] >>",
            "<< /Type /Page /MediaBox 7 >>",
            "<< /Type /Page /Rotate 45 >>",
            "<< /Type /Page /Rotate /Foo >>",
            "<< /Type /Page /Resources 5 >>",
        ];
        for page in invalid_page {
            let objects = [CATALOG, "<< /Type /Pages /Kids [3 0 R] >>", page];
            assert_eq!(error(&objects), ErrorKind::InvalidPage, "{page}");
        }
    }

    #[test]
    fn the_numbers_of_a_box_may_be_references() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R] >>",
            "<< /Type /Page /MediaBox [0 0 4 0 R 200] >>",
            "100",
        ]);
        assert_eq!(pages[0].media_box, rect(0.0, 0.0, 100.0, 200.0));
    }

    #[test]
    fn the_crop_box_stays_inside_the_media_box() {
        let crop_box = |crop: &str| {
            let page = format!("<< /Type /Page /MediaBox [0 0 100 200] /CropBox {crop} >>");
            pages(&[CATALOG, "<< /Type /Pages /Kids [3 0 R] >>", &page])[0].crop_box
        };
        assert_eq!(crop_box("[-10 20 50 900]"), rect(0.0, 20.0, 50.0, 200.0));
        let whole = rect(0.0, 0.0, 100.0, 200.0);
        for outside_or_flat in [
            "[100 0 300 200]",
            "[0 200 100 300]",
            "[5 5 5 90]",
            "[5 5 90 5]",
        ] {
            assert_eq!(crop_box(outside_or_flat), whole, "{outside_or_flat}");
        }
    }

    #[test]
    fn a_real_number_box_is_accepted() {
        let pages = pages(&[
            CATALOG,
            "<< /Type /Pages /Kids [3 0 R] >>",
            "<< /Type /Page /MediaBox [0 0 595.5 842.25] >>",
        ]);
        assert_eq!(pages[0].media_box, rect(0.0, 0.0, 595.5, 842.25));
    }
}
