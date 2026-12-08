use crate::{Img, invalid, unsupported, i24_at, u16_at, u24_at, u32_at};
use std::{io, ops::Range};

const MAX_TABLE: u32 = 32 * 1024 * 1024;

/// Conversion from signed 24-bit Garmin map units to degrees.
pub fn degrees(units: i32) -> f64 { f64::from(units) * (360.0 / 16_777_216.0) }

/// Coordinates in Garmin units, before conversion to geographic degrees.
/// Longitudes may wrap at the antimeridian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub north: i32,
    pub east: i32,
    pub south: i32,
    pub west: i32,
}

#[derive(Debug)]
pub struct Level {
    pub number: u8,
    pub inherited: bool,
    pub bits: u8,
    /// Indices into Tre::subdivisions (zero-based).
    pub subdivisions: Range<usize>,
}

#[derive(Debug)]
pub struct Subdivision {
    pub level: u8,
    pub bits: u8,
    pub center_lon: i32,
    pub center_lat: i32,
    pub half_width: u16,
    pub half_height: u16,
    pub last_in_chain: bool,
    pub object_flags: u8,
    /// Byte range relative to the beginning of the standard RGN data section.
    pub rgn: Range<u32>,
    /// Raw one-based subdivision index for the next level, if present.
    pub next_level: Option<u16>,
}

impl Subdivision {
    /// Nominal TRE rectangle, not yet validated against decoded geometry.
    pub fn bounds(&self) -> Bounds {
        let shift = 24u8.saturating_sub(self.bits).min(15);
        let dx = i32::from(self.half_width) << shift;
        let dy = i32::from(self.half_height) << shift;
        Bounds { north: self.center_lat.saturating_add(dy), east: self.center_lon.saturating_add(dx),
            south: self.center_lat.saturating_sub(dy), west: self.center_lon.saturating_sub(dx) }
    }
}

#[derive(Debug)]
pub struct Tre {
    pub name: String,
    pub bounds: Bounds,
    pub levels: Vec<Level>,
    pub subdivisions: Vec<Subdivision>,
    /// Absolute byte range of the standard geometry within the RGN subfile.
    pub rgn_data: Range<u32>,
    /// TRE7 offset table, when present. Its records are not decoded yet.
    pub extended_offsets: Option<(Range<u32>, u16)>,
}

pub(crate) fn extent(offset: u32, length: u32, size: u32, header: u32) -> io::Result<Range<u32>> {
    let end = offset.checked_add(length).ok_or_else(|| invalid("section length overflow"))?;
    if offset < header || end > size { return Err(invalid("section outside subfile")); }
    Ok(offset..end)
}

pub(crate) fn read_table(img: &mut Img, name: &str, range: Range<u32>) -> io::Result<Vec<u8>> {
    let length = range.end - range.start;
    if length > MAX_TABLE { return Err(unsupported("TRE table exceeds inspection limit")); }
    let mut result = vec![0; length as usize];
    img.read_range(name, u64::from(range.start), &mut result)?;
    Ok(result)
}

pub(crate) fn header(img: &mut Img, name: &str, kind: &[u8; 10], minimum: u16) -> io::Result<Vec<u8>> {
    let mut base = [0; 21];
    img.read_range(name, 0, &mut base)?;
    if &base[2..12] != kind { return Err(invalid("unexpected Garmin subfile signature")); }
    if base[13] != 0 { return Err(unsupported("locked or unsupported Garmin subfile")); }
    let len = u16_at(&base, 0);
    if len < minimum { return Err(invalid("short Garmin subfile header")); }
    let mut result = vec![0; usize::from(len)];
    img.read_range(name, 0, &mut result)?;
    Ok(result)
}

impl Tre {
    /// Read one classic TRE and validate its standard geometry offsets against RGN.
    pub fn read(img: &mut Img, name: &str) -> io::Result<Self> {
        let name = name.to_ascii_uppercase();
        let stem = name.strip_suffix(".TRE").ok_or_else(|| invalid("expected .TRE subfile"))?;
        let rgn_name = format!("{stem}.RGN");
        let size = img.subfile(&name).ok_or_else(|| invalid("missing TRE"))?.size;
        let rgn_size = img.subfile(&rgn_name).ok_or_else(|| invalid("missing RGN"))?.size;
        let h = header(img, &name, b"GARMIN TRE", 49)?;
        let rh = header(img, &rgn_name, b"GARMIN RGN", 29)?;
        let rgn_data = extent(u32_at(&rh, 21), u32_at(&rh, 25), rgn_size, rh.len() as u32)?;
        let levels_range = extent(u32_at(&h, 33), u32_at(&h, 37), size, h.len() as u32)?;
        let sub_range = extent(u32_at(&h, 41), u32_at(&h, 45), size, h.len() as u32)?;
        if levels_range.start < sub_range.end && sub_range.start < levels_range.end {
            return Err(invalid("overlapping TRE tables"));
        }
        if !(4..=64).contains(&(levels_range.end - levels_range.start)) || (levels_range.end - levels_range.start) % 4 != 0 {
            return Err(invalid("invalid TRE level table size"));
        }
        let raw_levels = read_table(img, &name, levels_range)?;
        let mut levels = Vec::new();
        let mut count = 0usize;
        let mut expected = 4usize; // terminal RGN pointer
        let level_count = raw_levels.len() / 4;
        for (i, row) in raw_levels.chunks_exact(4).enumerate() {
            let number = row[0] & 15;
            let bits = row[1];
            // Low precision levels outside this range are not supported yet.
            if !(9..=24).contains(&bits) { return Err(unsupported("unsupported TRE coordinate precision")); }
            if let Some(previous) = levels.last() {
                let previous: &Level = previous;
                if previous.number <= number || previous.bits > bits { return Err(invalid("unordered TRE levels")); }
            }
            let n = usize::from(u16_at(row, 2));
            let start = count;
            count += n;
            expected += n * if i + 1 == level_count { 14 } else { 16 };
            levels.push(Level { number, inherited: row[0] & 0x80 != 0, bits, subdivisions: start..count });
        }
        if expected as u32 != sub_range.end - sub_range.start { return Err(unsupported("unexpected TRE subdivision table layout")); }
        let raw = read_table(img, &name, sub_range)?;
        let mut subdivisions: Vec<Subdivision> = Vec::with_capacity(count);
        let mut p = 0;
        for (i, level) in levels.iter().enumerate() {
            let leaf = i + 1 == levels.len();
            for _ in level.subdivisions.clone() {
                let start = u24_at(&raw, p);
                if let Some(prev) = subdivisions.last_mut() {
                    if start < prev.rgn.start { return Err(invalid("decreasing RGN offsets")); }
                    prev.rgn.end = start;
                }
                let w = u16_at(&raw, p + 10);
                subdivisions.push(Subdivision {
                    level: level.number, bits: level.bits,
                    center_lon: i24_at(&raw, p + 4), center_lat: i24_at(&raw, p + 7),
                    half_width: w & 0x7fff, half_height: u16_at(&raw, p + 12),
                    last_in_chain: w & 0x8000 != 0, object_flags: raw[p + 3],
                    rgn: start..start,
                    next_level: if leaf { None } else { Some(u16_at(&raw, p + 14)) },
                });
                p += if leaf { 14 } else { 16 };
            }
        }
        let terminal = u32_at(&raw, p);
        if terminal > rgn_data.end - rgn_data.start { return Err(invalid("TRE terminal offset outside RGN")); }
        if let Some(last) = subdivisions.last_mut() {
            if terminal < last.rgn.start { return Err(invalid("invalid terminal RGN offset")); }
            last.rgn.end = terminal;
        }
        let bounds = Bounds { north: i24_at(&h, 21), east: i24_at(&h, 24), south: i24_at(&h, 27), west: i24_at(&h, 30) };
        if bounds.north < bounds.south || bounds.north > 4_194_304 || bounds.south < -4_194_304 { return Err(invalid("invalid TRE latitude bounds")); }
        let extended_offsets = if h.len() >= 0x86 && u32_at(&h, 0x80) != 0 {
            let record_size = u16_at(&h, 0x84);
            let range = extent(u32_at(&h, 0x7c), u32_at(&h, 0x80), size, h.len() as u32)?;
            if record_size == 0 || (range.end - range.start) % u32::from(record_size) != 0 { return Err(invalid("invalid TRE7 record size")); }
            Some((range, record_size))
        } else { None };
        Ok(Self { name, bounds, levels, subdivisions, rgn_data, extended_offsets })
    }
}
