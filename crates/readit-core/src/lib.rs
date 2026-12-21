//! PDF file model: lexer, objects, cross-reference table, streams and filters.
//!
//! This crate knows nothing about windows or graphics. Untrusted bytes are
//! parsed once at its boundary; everything inside works on validated types.

pub mod document;
pub mod error;
mod filter;
mod lexer;
pub mod object;
mod object_stream;
pub mod page;
mod page_tree;
pub mod parser;
#[cfg(test)]
mod test_pdf;
mod text;
mod xref;
