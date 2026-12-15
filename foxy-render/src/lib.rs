//! GUI-independent rendering support for FoxyXplorer.
//!
//! The renderer consumes view parameters and read-only geometry, not session
//! ownership or editing commands. GUI images and event handling belong to the
//! adapters. Camera math currently lives in `foxy_core::map`; this crate does
//! not introduce a second camera or change the session format.

#![forbid(unsafe_code)]

pub mod geometry;
pub mod raster;
pub use raster::Raster;
pub mod scene;
pub mod tiles;
pub mod replay;
pub mod background;
pub mod layers;

pub mod vertices;

pub mod drawing;

pub mod areas;
