//! `readit render`: one page as a PNG file.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use readit_core::document::Document;
use readit_render::display_list;
use readit_render::display_list::DisplayList;
use readit_render::rasterizer::{Image, Rasterizer};
use readit_render::vello::VelloCpu;

const DEFAULT_DPI: f64 = 150.0;
const POINTS_PER_INCH: f64 = 72.0;

/// What to render: `<file.pdf> <page> <image.png> [dpi]`.
pub struct Request {
    pub pdf: PathBuf,
    /// From 1.
    page: usize,
    image: PathBuf,
    dpi: f64,
}

impl Request {
    /// `None` if the arguments are not as they should.
    pub fn parse(args: &[OsString]) -> Option<Self> {
        let (pdf, page, image, dpi) = match args {
            [pdf, page, image] => (pdf, page, image, DEFAULT_DPI),
            [pdf, page, image, dpi] => (pdf, page, image, number(dpi)?),
            _ => return None,
        };
        let page = number(page)?;
        (page > 0 && dpi > 0.0 && dpi.is_finite()).then(|| Self {
            pdf: pdf.into(),
            page,
            image: image.into(),
            dpi,
        })
    }

    /// Writes the image; gives a note for the user if something is missing.
    pub fn run(&self, doc: &Document) -> Result<Option<String>, String> {
        let number = self.page;
        let pdf = self.pdf.display();
        if doc.is_encrypted() {
            return Err(format!("{pdf} is encrypted, which is not supported yet"));
        }
        let pages = doc
            .pages()
            .map_err(|error| format!("cannot read the pages of {pdf}: {error}"))?;
        let page = pages
            .get(number - 1)
            .ok_or_else(|| format!("{pdf} has no page {number}, only {}", pages.len()))?;
        let list = display_list(doc, page)
            .map_err(|error| format!("cannot read page {number} of {pdf}: {error}"))?;
        let image = VelloCpu::default()
            .render(&list, self.dpi / POINTS_PER_INCH)
            .map_err(|error| format!("cannot draw page {number} of {pdf}: {error}"))?;
        write_png(&self.image, &image)
            .map_err(|error| format!("cannot write {}: {error}", self.image.display()))?;
        Ok(missing(&list).map(|missing| format!("page {number}: not drawn yet: {missing}")))
    }
}

fn number<T: FromStr>(argument: &OsStr) -> Option<T> {
    argument.to_str()?.parse().ok()
}

fn missing(list: &DisplayList) -> Option<String> {
    let names: Vec<String> = list.skipped.iter().map(ToString::to_string).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

fn write_png(path: &Path, image: &Image) -> Result<(), png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width.into(), image.height.into());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_compression(png::Compression::Fast);
    encoder.write_header()?.write_image_data(&image.rgba)?;
    Ok(std::fs::write(path, bytes)?)
}
