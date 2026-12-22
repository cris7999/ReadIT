//! PDF file model: lexer, objects, cross-reference table, streams and filters.
//!
//! This crate knows nothing about windows or graphics. Untrusted bytes are
//! parsed once at its boundary; everything inside works on validated types.

pub mod annotations;
mod ascii;
pub mod content;
pub mod document;
mod encryption;
pub mod error;
mod file_writer;
mod filter;
pub mod image;
mod lexer;
pub mod lookup;
pub mod mark;
pub mod moment;
pub mod navigation;
pub mod object;
mod object_stream;
pub mod page;
mod page_tree;
pub mod parser;
mod protect;
mod rebuild;
mod run_length;
pub mod signature;
/// Builders of small valid PDFs for tests, also for other crates' tests.
#[cfg(any(test, feature = "test-pdf"))]
pub mod test_pdf;
mod text;
mod update;
mod write;
mod xref;

pub use encryption::Password;
