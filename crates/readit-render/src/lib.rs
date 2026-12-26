//! Page content interpreter, display list and rasterizer interface.
//!
//! Content streams become a display list; a rasterizer behind a trait turns
//! the display list into pixels, so the backend can be swapped.

mod cmyk;
mod color;
mod dict;
pub mod display_list;
mod font;
mod function;
pub mod geometry;
mod image;
mod interpreter;
mod kept;
mod layers;
pub mod page_text;
pub mod picture;
pub mod rasterizer;
mod resources;
mod state;
mod text;
pub mod vello;

pub use interpreter::{Cache, area_in_page, display_list, page_size, page_text, shown_area};
