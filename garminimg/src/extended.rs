//! Classic extended vector records (RGN2 polygons, RGN3 lines, RGN4 points).
//! Layout references: Cartoload TRE7/RGN documentation and mkgmap format
//! observations, checked against an actual classic mkgmap-generated IMG.
//! NT dictionaries, raster records and additional class fields are not supported.
use crate::{Feature, Img, Kind, LabelRef, Subdivision, Tre, invalid, unsupported, u16_at, u24_at, u32_at};
use crate::bitstream::{Axis, Bits};
use crate::rgn::{MAX_VERTICES, coordinate, i16_at, label_ref};
use crate::tre::{extent, header, read_table};
use std::{io, ops::Range};

const KINDS: [Kind; 3] = [Kind::Polygon, Kind::Line, Kind::Point];
const MAX_BYTES: u32 = 16 * 1024 * 1024;

/// Separate index for the extended geometry of a classic TRE section.
/// Keeps only the offsets in memory; object bytes are read on demand.
#[derive(Debug)]
pub struct ExtendedRgn {
    name: String,
    sections: [Range<u32>; 3],
    offsets: Vec<[u32; 3]>,
}

fn parse_offsets(data: &[u8], stride: usize, mask: u32, count: usize, sizes: [u32; 3]) -> io::Result<Vec<[u32; 3]>> {
    let fields = (mask & 7).count_ones() as usize * 4;
    if fields == 0 || (stride != fields && stride != fields + 1) {
        return Err(unsupported("unsupported classic TRE7 record layout"));
    }
    let rows = count.checked_add(1).ok_or_else(|| invalid("TRE7 count overflow"))?;
    if rows.checked_mul(stride) != Some(data.len()) {
        return Err(unsupported("TRE7 must contain one entry per subdivision and a terminal entry"));
    }
    let mut previous = [0; 3];
    let mut result = Vec::with_capacity(rows);
    for (i, row) in data.chunks_exact(stride).enumerate() {
        let mut offsets = [0; 3];
        let mut p = 0;
        for k in 0..3 {
            if mask & (1 << k) != 0 { offsets[k] = u32_at(row,p); p += 4; }
            if offsets[k] < previous[k] || offsets[k] > sizes[k] || (i == 0 && offsets[k] != 0) {
                return Err(invalid("invalid or decreasing TRE7 geometry offset"));
            }
        }
        result.push(offsets);
        previous = offsets;
    }
    if previous != sizes { return Err(invalid("TRE7 terminal offsets do not match RGN sections")); }
    Ok(result)
}

impl ExtendedRgn {
    pub fn read(img: &mut Img, tre: &Tre) -> io::Result<Self> {
        let stem = tre.name.strip_suffix(".TRE").ok_or_else(|| invalid("invalid TRE name"))?;
        let name = format!("{stem}.RGN");
        let size = img.subfile(&name).ok_or_else(|| invalid("missing RGN"))?.size;
        let rh = header(img, &name, b"GARMIN RGN", 29)?;
        let mut sections = [0..0, 0..0, 0..0];
        for (k, p) in [29,57,85].into_iter().enumerate() {
            if rh.len() < p + 8 { continue; }
            let length = u32_at(&rh,p+4);
            if length == 0 { continue; }
            sections[k] = extent(u32_at(&rh,p), length, size, rh.len() as u32)?;
            if rh.len() >= p+28 && rh[p+8..p+28].iter().any(|b| *b != 0) {
                return Err(unsupported("extended RGN class fields/dictionaries not supported"));
            }
        }
        let sizes = std::array::from_fn(|k| sections[k].end - sections[k].start);
        let mut ranges = Vec::new();
        if !tre.rgn_data.is_empty() { ranges.push(tre.rgn_data.clone()); }
        ranges.extend(sections.iter().filter(|r| !r.is_empty()).cloned());
        ranges.sort_by_key(|r| r.start);
        if ranges.windows(2).any(|p| p[0].end > p[1].start) { return Err(invalid("overlapping RGN sections")); }
        let offsets = if let Some((range, stride)) = &tre.extended_offsets {
            let th = header(img, &tre.name, b"GARMIN TRE", 138)?;
            let data = read_table(img, &tre.name, range.clone())?;
            parse_offsets(&data, usize::from(*stride), u32_at(&th,0x86), tre.subdivisions.len(), sizes)?
        } else if sizes == [0;3] {
            vec![[0;3]; tre.subdivisions.len()+1]
        } else { return Err(invalid("extended RGN without TRE7")); };
        Ok(Self { name, sections, offsets })
    }

    /// Decode extended geometry for a single subdivision of the same TRE.
    pub fn features(&self, img: &mut Img, tre: &Tre, index: usize) -> io::Result<Vec<Feature>> {
        self.features_filtered(img,tre,index,false)
    }

    /// Read only RGN3 lines for a supplemental road level.
    pub(crate) fn lines(&self, img: &mut Img, tre: &Tre, index: usize) -> io::Result<Vec<Feature>> {
        self.features_filtered(img,tre,index,true)
    }

    fn features_filtered(&self, img: &mut Img, tre: &Tre, index: usize, lines_only: bool) -> io::Result<Vec<Feature>> {
        if tre.name.strip_suffix(".TRE") != self.name.strip_suffix(".RGN") || self.offsets.len() != tre.subdivisions.len()+1 {
            return Err(invalid("extended index belongs to a different TRE"));
        }
        let s = tre.subdivisions.get(index).ok_or_else(|| invalid("unknown extended subdivision"))?;
        let mut result = Vec::new();
        let mut budget = MAX_VERTICES;
        for (k, kind) in KINDS.into_iter().enumerate() {
            if lines_only && kind != Kind::Line { continue; }
            let begin = self.offsets[index][k];
            let length = self.offsets[index+1][k] - begin;
            if length == 0 { continue; }
            if length > MAX_BYTES { return Err(unsupported("extended RGN subdivision byte limit exceeded")); }
            let mut data = vec![0;length as usize];
            img.read_range(&self.name, u64::from(self.sections[k].start) + u64::from(begin), &mut data)?;
            let mut p = 0;
            while p < data.len() {
                let (feature, used) = record(s, kind, &data[p..], budget).map_err(|e| io::Error::new(e.kind(), format!("{} RGN{} subdivision {} (level {}), byte {}: {e}", self.name, k+2, index+1, s.level, p)))?;
                p += used;
                budget -= feature.vertices.len();
                result.push(feature);
            }
        }
        Ok(result)
    }
}

fn record(s: &Subdivision, kind: Kind, b: &[u8], budget: usize) -> io::Result<(Feature,usize)> {
    if b.len() < 6 { return Err(invalid("short extended RGN header")); }
    if budget == 0 { return Err(unsupported("extended RGN vertex limit exceeded")); }
    let flags = b[1];
    if flags & 0xc0 != 0 { return Err(unsupported("extended RGN object has unsupported flags/class fields")); }
    let type_code = 0x10000 | (u32::from(b[0]) << 8) | u32::from(flags & 31);
    let mut x = i64::from(i16_at(b,2));
    let mut y = i64::from(i16_at(b,4));
    let mut vertices = vec![coordinate(s,x,y)?];
    let mut p = 6;
    if kind != Kind::Point {
        let first = *b.get(p).ok_or_else(|| invalid("missing extended RGN stream length"))?;
        let length = if first & 1 != 0 { p += 1; usize::from(first >> 1) }
            else if first & 3 == 2 && b.len() >= p+2 { let n = usize::from(u16_at(b,p) >> 2); p += 2; n }
            else { return Err(unsupported("unsupported extended RGN length encoding")); };
        if length < 2 { return Err(invalid("short extended RGN coordinate stream")); }
        let data = b.get(p..p+length).ok_or_else(|| invalid("extended stream outside object group"))?;
        p += length;
        let mut bits = Bits::new(&data[1..]);
        let lon = Axis::read(&mut bits,data[0]&15)?;
        let lat = Axis::read(&mut bits,data[0]>>4)?;
        if bits.take(1)? != 0 { return Err(unsupported("unsupported extended RGN stream flag")); }
        let pair_width = usize::from(lon.width()+lat.width());
        while bits.remaining() >= pair_width {
            let dx = lon.delta(&mut bits,false)?;
            let dy = lat.delta(&mut bits,false)?;
            if dx == 0 && dy == 0 { continue; }
            if vertices.len() >= budget { return Err(unsupported("extended RGN vertex limit exceeded")); }
            x = x.checked_add(dx).ok_or_else(|| invalid("extended RGN delta overflow"))?;
            y = y.checked_add(dy).ok_or_else(|| invalid("extended RGN delta overflow"))?;
            vertices.push(coordinate(s,x,y)?);
        }
    }
    let label = if flags & 0x20 != 0 {
        if b.len() < p+3 { return Err(invalid("truncated extended RGN label")); }
        let raw = u24_at(b,p); p += 3;
        label_ref(raw,kind == Kind::Point)
    } else { LabelRef::None };
    Ok((Feature { kind,type_code,label,one_way:false,vertices },p))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn subdivision() -> Subdivision { Subdivision { level:0,bits:24,center_lon:100,center_lat:200,half_width:100,half_height:100,last_in_chain:true,object_flags:0,rgn:0..0,next_level:None } }
    #[test]
    fn point_and_label() {
        let (f,n) = record(&subdivision(),Kind::Point,&[0x16,0x21,0xfe,0xff,3,0,9,0,0x40],4).unwrap();
        assert_eq!(n,9); assert_eq!(f.type_code,0x11601); assert_eq!(f.label,LabelRef::Poi(9));
        assert_eq!((f.vertices[0].lon,f.vertices[0].lat),(98,203));
    }
    #[test]
    fn short_and_long_streams() {
        // Positive axes, zero extended flag, delta (2,1): bits 1,0,1,0,0,0,1,1,0.
        for encoded in [vec![5],vec![10,0]] {
            let mut b = vec![0x0f,0x22,0,0,0,0]; b.extend(encoded);
            // Need two stream data bytes after info for the nine bits.
            if b[6]&1 != 0 { b[6]=7; } else { b[6]=14; }
            b.extend([0,0xc5,0,7,0,0]);
            let (f,n) = record(&subdivision(),Kind::Polygon,&b,10).unwrap();
            assert_eq!(n,b.len()); assert_eq!(f.type_code,0x10f02); assert_eq!(f.label,LabelRef::Lbl(7));
            assert_eq!(f.vertices.len(),2); assert_eq!((f.vertices[1].lon,f.vertices[1].lat),(102,201));
        }
    }
    #[test]
    fn rejects_bad_records() {
        for b in [&[1,0,0][..], &[1,0x80,0,0,0,0], &[1,0x20,0,0,0,0]] { assert!(record(&subdivision(),Kind::Point,b,10).is_err()); }
        assert!(record(&subdivision(),Kind::Line,&[1,0,0,0,0,0,7,0,0],10).is_err());
        assert!(record(&subdivision(),Kind::Line,&[1,0,0,0,0,0,5,0,0x15],10).is_err());
        assert!(record(&subdivision(),Kind::Point,&[1,0,0,0,0,0],0).is_err());
    }
    #[test]
    fn tre7_offsets_and_sentinel() {
        let mut data=vec![0;13]; data.extend([4,0,0,0,2,0,0,0,9,0,0,0,0]);
        assert_eq!(parse_offsets(&data,13,7,1,[4,2,9]).unwrap(),vec![[0,0,0],[4,2,9]]);
        assert!(parse_offsets(&data,13,7,1,[5,2,9]).is_err());
        data[0]=5; assert!(parse_offsets(&data,13,7,1,[4,2,9]).is_err());
        assert!(parse_offsets(&data[..13],13,7,1,[4,2,9]).is_err());
    }
}
