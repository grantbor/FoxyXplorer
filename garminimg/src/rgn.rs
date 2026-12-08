//! Standard (RGN1) geometry of separate, unlocked classic IMG sections.
//! Binary layout references: Cartoload vector IMG reference and GPXSee's
//! public description/implementation of RGN records and delta fields.
use crate::{Img, Tre, Subdivision, invalid, unsupported, u16_at, u24_at, degrees};
use crate::bitstream::{Axis, Bits};
use std::io;

pub(crate) const MAX_VERTICES: usize = 1_000_000;

/// Coordinates in signed Garmin map units. Longitude is kept continuous
/// across the antimeridian rather than independently wrapping each vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coord {
    pub lon: i32,
    pub lat: i32,
}
impl Coord {
    pub fn longitude(self) -> f64 { degrees(self.lon) }
    pub fn latitude(self) -> f64 { degrees(self.lat) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Point, IndexedPoint, Line, Polygon }

/// Section-local label references; POI and NET offsets can be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelRef { None, Lbl(u32), Poi(u32), Net(u32) }

#[derive(Debug)]
pub struct Feature {
    pub kind: Kind,
    /// Points: type in high byte, subtype in low byte. Lines/polygons:
    /// the standard Garmin type in its original numeric range. Extended types
    /// use 0x10000 | (type << 8) | subtype for all geometry kinds.
    pub type_code: u32,
    pub label: LabelRef,
    pub one_way: bool,
    /// Consecutive identical coordinates are omitted. Polygon rings are
    /// implicitly closed; a closing vertex may already be present.
    pub vertices: Vec<Coord>,
}

pub(crate) fn i16_at(b: &[u8], p: usize) -> i16 { u16_at(b, p) as i16 }
pub(crate) fn coordinate(s: &Subdivision, x: i64, y: i64) -> io::Result<Coord> {
    let shift = 24u8.checked_sub(s.bits).filter(|n| *n <= 15).ok_or_else(|| invalid("invalid coordinate precision"))?;
    let scale = 1i64 << shift;
    let convert = |base: i32, delta: i64| -> io::Result<i32> {
        let v = delta.checked_mul(scale).and_then(|v| v.checked_add(i64::from(base))).ok_or_else(|| invalid("RGN coordinate overflow"))?;
        i32::try_from(v).map_err(|_| invalid("RGN coordinate overflow"))
    };
    let lon = convert(s.center_lon, x)?;
    let lat = convert(s.center_lat, y)?;
    if !(-4_194_304..=4_194_304).contains(&lat) || !(-16_777_216..=16_777_216).contains(&lon) {
        return Err(invalid("RGN coordinate outside geographic range"));
    }
    Ok(Coord { lon, lat })
}
pub(crate) fn label_ref(raw: u32, point: bool) -> LabelRef {
    let offset = raw & 0x3f_ffff;
    if point && raw & 0x40_0000 != 0 { LabelRef::Poi(offset) }
    else if !point && raw & 0x80_0000 != 0 { LabelRef::Net(offset) }
    else if offset == 0 { LabelRef::None }
    else { LabelRef::Lbl(offset) }
}

fn decode_record(s: &Subdivision, kind: Kind, b: &[u8], budget: usize) -> io::Result<(Feature, usize)> {
    if b.len() < 8 { return Err(invalid("short RGN object header")); }
    if budget == 0 { return Err(unsupported("RGN subdivision vertex limit exceeded")); }
    let raw = u24_at(b, 1);
    let mut x = i64::from(i16_at(b, 4));
    let mut y = i64::from(i16_at(b, 6));
    let mut vertices = vec![coordinate(s, x, y)?];
    let point = matches!(kind, Kind::Point | Kind::IndexedPoint);
    let (type_code, length) = if point {
        let n = 8 + usize::from(raw & 0x80_0000 != 0);
        if b.len() < n { return Err(invalid("missing RGN point subtype")); }
        ((u16::from(b[0]) << 8) | if n == 9 { u16::from(b[8]) } else { 0 }, n)
    } else {
        let n = if b[0] & 0x80 != 0 { 2 } else { 1 };
        if b.len() < 9 + n { return Err(invalid("short RGN line/polygon header")); }
        let length = if n == 2 { usize::from(u16_at(b, 8)) } else { usize::from(b[8]) };
        let info = b[8 + n];
        let end = 9 + n + length;
        let data = b.get(9+n..end).ok_or_else(|| invalid("RGN bitstream outside object group"))?;
        let mut bits = Bits::new(data);
        let lon = Axis::read(&mut bits, info & 15)?;
        let lat = Axis::read(&mut bits, info >> 4)?;
        let extra = raw & 0x40_0000 != 0;
        let pair_width = usize::from(lon.width() + lat.width() + u8::from(extra));
        while bits.remaining() >= pair_width {
            let dx = lon.delta(&mut bits, extra)?;
            let dy = lat.delta(&mut bits, false)?;
            if dx == 0 && dy == 0 { continue; } // includes zero padding
            if vertices.len() >= budget { return Err(unsupported("RGN subdivision vertex limit exceeded")); }
            x = x.checked_add(dx).ok_or_else(|| invalid("RGN longitude delta overflow"))?;
            y = y.checked_add(dy).ok_or_else(|| invalid("RGN latitude delta overflow"))?;
            vertices.push(coordinate(s, x, y)?);
        }
        let mask = if kind == Kind::Line { 0x3f } else { 0x7f };
        (u16::from(b[0] & mask), end)
    };
    Ok((Feature { kind, type_code: u32::from(type_code), label: label_ref(raw, point), one_way: kind == Kind::Line && b[0] & 0x40 != 0, vertices }, length))
}

#[cfg(test)]
fn decode(s: &Subdivision, data: &[u8]) -> io::Result<Vec<Feature>> {
    decode_groups(s,data,false)
}

fn decode_groups(s: &Subdivision, data: &[u8], lines_only: bool) -> io::Result<Vec<Feature>> {
    let groups: Vec<_> = [(0x10, Kind::Point), (0x20, Kind::IndexedPoint), (0x40, Kind::Line), (0x80, Kind::Polygon)]
        .into_iter().filter_map(|(flag, kind)| (s.object_flags & flag != 0).then_some(kind)).collect();
    if groups.is_empty() {
        return if data.is_empty() { Ok(Vec::new()) } else { Err(invalid("RGN data without known object flags")) };
    }
    let first = 2 * (groups.len() - 1);
    if data.len() < first { return Err(invalid("truncated RGN group table")); }
    let mut offsets = vec![first];
    for p in (0..first).step_by(2) { offsets.push(usize::from(u16_at(data, p))); }
    offsets.push(data.len());
    if offsets.windows(2).any(|p| p[0] > p[1]) { return Err(invalid("unordered or out-of-range RGN group offsets")); }
    let mut features = Vec::new();
    let mut budget = MAX_VERTICES;
    for (kind, range) in groups.into_iter().zip(offsets.windows(2)) {
        if lines_only && kind != Kind::Line { continue; }
        let mut tail = &data[range[0]..range[1]];
        while !tail.is_empty() {
            let (feature, used) = decode_record(s, kind, tail, budget)?;
            budget -= feature.vertices.len();
            features.push(feature);
            tail = &tail[used..];
        }
    }
    Ok(features)
}

impl Tre {
    /// Decode only one subdivision of standard RGN1 geometry. No extended
    /// RGN2/3/4 objects, labels, styles or routing are decoded here.
    /// Errors include the subdivision and section to aid diagnostics.
    pub fn standard_features(&self, img: &mut Img, index: usize) -> io::Result<Vec<Feature>> {
        self.standard_features_filtered(img,index,false)
    }

    /// Read only RGN1 lines for a supplemental road level.
    pub(crate) fn standard_lines(&self, img: &mut Img, index: usize) -> io::Result<Vec<Feature>> {
        self.standard_features_filtered(img,index,true)
    }

    fn standard_features_filtered(&self, img: &mut Img, index: usize, lines_only: bool) -> io::Result<Vec<Feature>> {
        let s = self.subdivisions.get(index).ok_or_else(|| invalid("unknown TRE subdivision"))?;
        if lines_only && s.object_flags & 0x40 == 0 { return Ok(Vec::new()); }
        let name = self.name.strip_suffix(".TRE").ok_or_else(|| invalid("invalid TRE name"))?;
        let offset = self.rgn_data.start.checked_add(s.rgn.start).ok_or_else(|| invalid("RGN offset overflow"))?;
        let end = self.rgn_data.start.checked_add(s.rgn.end).ok_or_else(|| invalid("RGN offset overflow"))?;
        if end < offset || end > self.rgn_data.end || end - offset > 0x100_0000 {
            return Err(invalid("invalid RGN subdivision range"));
        }
        let mut data = vec![0; (end - offset) as usize];
        img.read_range(&format!("{name}.RGN"), u64::from(offset), &mut data)?;
        decode_groups(s, &data, lines_only).map_err(|e| io::Error::new(e.kind(), format!("{} subdivision {} (level {}): {e}", self.name, index+1, s.level)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn subdivision(flags: u8) -> Subdivision {
        Subdivision { level: 0, bits: 22, center_lon: 100, center_lat: -100,
            half_width: 100, half_height: 100, last_in_chain: true,
            object_flags: flags, rgn: 0..0, next_level: None }
    }
    #[test]
    fn point_subtype_and_poi_reference() {
        let data = [0x2a, 7, 0, 0xc0, 0xfe, 0xff, 3, 0, 0x12];
        let f = decode(&subdivision(0x20), &data).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].kind, Kind::IndexedPoint);
        assert_eq!(f[0].type_code, 0x2a12);
        assert_eq!(f[0].label, LabelRef::Poi(7));
        assert_eq!(f[0].vertices, [Coord { lon: 92, lat: -88 }]);
    }
    #[test]
    fn long_and_short_records_and_group_offsets() {
        // Constant +x, -y, 2-bit magnitude. One vertex delta (2,-1).
        let data = [10,0, 1,0,0,0,0,0,0,0,
            0xc3,9,0,0x80,0,0,0,0,1,0,0,0x6d,
            0x44,0,0,0,0,0,0,0,1,0,0x6d];
        let f = decode(&subdivision(0x50), &data).unwrap();
        assert_eq!(f.len(), 3);
        assert_eq!(f[1].type_code, 3);
        assert!(f[1].one_way);
        assert_eq!(f[1].label, LabelRef::Net(9));
        assert_eq!(f[1].vertices, [Coord {lon:100,lat:-100}, Coord{lon:108,lat:-104}]);
        assert_eq!(f[2].vertices, f[1].vertices);
        let lines=decode_groups(&subdivision(0x50), &data,true).unwrap();
        assert_eq!(lines.len(),2);
        assert_eq!(lines[0].vertices,f[1].vertices);
        assert_eq!(lines[1].vertices,f[2].vertices);
    }
    #[test]
    fn extra_vertex_bit_and_polygon_type() {
        // Constant positive axes, one extra bit before longitude magnitude.
        let f = decode(&subdivision(0x80), &[0x45,1,0,0x40,0,0,0,0,2,0,0x95,0]).unwrap();
        assert_eq!(f[0].type_code, 0x45);
        assert_eq!(f[0].label, LabelRef::Lbl(1));
        assert_eq!(f[0].vertices, [Coord{lon:100,lat:-100}, Coord{lon:100,lat:-96}]);
    }
    #[test]
    fn invalid_group_and_truncated_record() {
        assert!(decode(&subdivision(0x50), &[1,0]).is_err());
        assert!(decode(&subdivision(0x50), &[10,0]).is_err());
        assert!(decode(&subdivision(0x10), &[1,0,0,0x80,0,0,0,0]).is_err());
        assert!(decode(&subdivision(0x40), &[1,0,0,0,0,0,0,0,2,0,0]).is_err());
        assert!(decode(&subdivision(0), &[1]).is_err());
    }
    #[test]
    fn rejects_invalid_coordinate_and_budget() {
        let mut s = subdivision(0x10);
        s.center_lat = 4_194_304;
        assert!(decode(&s, &[1,0,0,0,0,0,1,0]).is_err());
        assert!(decode_record(&s, Kind::Point, &[1,0,0,0,0,0,0,0], 0).is_err());
    }
}
