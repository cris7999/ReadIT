//! PDF file model: lexer, objects, cross-reference table, streams and filters.
//!
//! This crate knows nothing about windows or graphics. Untrusted bytes are
//! parsed once at its boundary; everything inside works on validated types.

pub mod error;
mod lexer;
pub mod object;
pub mod parser;
