//! Page content interpreter, display list and rasterizer interface.
//!
//! Content streams become a display list; a rasterizer behind a trait turns
//! the display list into pixels, so the backend can be swapped.
