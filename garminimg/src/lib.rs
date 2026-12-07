//! Read-only inspection of classic Garmin IMG containers.
//! Format references (field layout, not source code):
//! https://wiki.openstreetmap.org/wiki/OSM_Map_On_Garmin/IMG_File_Format
//! https://wiki.openstreetmap.org/wiki/OSM_Map_On_Garmin/TRE_Subfile_Format
//! https://imgforge.garmin.allfabox.fr/en/reference/garmin-img-format/
//! This initial implementation supports contiguous root directories and
//! separate, unlocked TRE/RGN subfiles. It does not decode map geometry yet.

#![forbid(unsafe_code)]

mod img;
mod tre;

pub use img::{Img, Subfile};
pub use tre::{Bounds, Level, Subdivision, Tre, degrees};

use std::io;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

// Callers validate the containing record's length before accessing fields.
fn u16_at(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}
fn u24_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], 0])
}
fn i24_at(b: &[u8], p: usize) -> i32 {
    ((u24_at(b, p) << 8) as i32) >> 8
}
fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}
