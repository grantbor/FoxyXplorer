//! Classic TYP directory, polygon draw order and basic style payloads.
//! Header reference: https://www.pinns.co.uk/osm/typformat.html
//! Packed bitmap bytes are retained verbatim; pixel interpretation is separate.
use crate::{Img, Kind, invalid, unsupported, u16_at, u32_at};
use std::{collections::BTreeMap, io};

const MAX_TYP: u32 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Colors in file order. For patterned styles the original one-bit bitmap is
/// kept intact; do not assume a bit-to-color mapping until rasterization.
#[derive(Debug, PartialEq, Eq)]
pub struct Paint<'a> {
    pub colors: Vec<Rgb>,
    pub bitmap: Option<&'a [u8]>,
    pub bitmap_height: u8,
    pub widths: Option<(u8, Option<u8>)>,
    /// Uninterpreted suffix (localized descriptions and font options).
    pub metadata: &'a [u8],
}

#[derive(Debug)]
pub struct TypRecord {
    pub type_code: u32,
    pub bytes: Vec<u8>,
}

fn colors(b: &[u8], n: usize) -> io::Result<Vec<Rgb>> {
    let data = b.get(..3*n).ok_or_else(|| invalid("truncated TYP colors"))?;
    Ok(data.chunks_exact(3).map(|p| Rgb(p[2],p[1],p[0])).collect())
}

impl TypRecord {
    /// Decode the classic day-only polygon modes found in the initial sample.
    /// Other modes are reported as unsupported, not approximated.
    pub fn polygon_paint(&self) -> io::Result<Paint<'_>> {
        let (&flags, rest) = self.bytes.split_first().ok_or_else(|| invalid("empty TYP polygon"))?;
        let (n, height) = match flags & 15 {
            6 => (1,0), 8 => (2,32), 14 => (1,32),
            _ => return Err(unsupported("unsupported TYP polygon color mode")),
        };
        let colors = colors(rest,n)?;
        let end = n*3 + usize::from(height)*4;
        let metadata = rest.get(end..).ok_or_else(|| invalid("truncated TYP polygon bitmap"))?;
        let bitmap = (height != 0).then(|| &rest[n*3..end]);
        Ok(Paint { colors, bitmap, bitmap_height:height, widths:None, metadata })
    }

    /// Decode classic day-only line colors, width fields or a packed 32-pixel
    /// repeating strip. Widths are stored as given by the TYP file.
    pub fn line_paint(&self) -> io::Result<Paint<'_>> {
        let flags = *self.bytes.first().ok_or_else(|| invalid("empty TYP line"))?;
        let rest = self.bytes.get(2..).ok_or_else(|| invalid("truncated TYP line header"))?;
        let n = match flags & 7 {
            0 => 2, 6 => 1,
            _ => return Err(unsupported("unsupported TYP line color mode")),
        };
        let colors = colors(rest,n)?;
        let height = flags >> 3;
        let start = 3*n;
        let len = if height == 0 { n } else { usize::from(height)*4 };
        let data = rest.get(start..start+len).ok_or_else(|| invalid("truncated TYP line paint"))?;
        let widths = if height == 0 { Some((data[0], if n == 2 { Some(data[1]) } else { None })) } else { None };
        Ok(Paint { colors, bitmap:(height != 0).then_some(data), bitmap_height:height, widths, metadata:&rest[start+len..] })
    }

    /// Dimensions only; point palette modes and day/night images remain raw.
    pub fn point_dimensions(&self) -> io::Result<(u8,u8)> {
        let d = self.bytes.get(1..3).ok_or_else(|| invalid("truncated TYP point dimensions"))?;
        if d[0] == 0 || d[1] == 0 { return Err(invalid("empty TYP point image")); }
        Ok((d[0],d[1]))
    }
}

#[derive(Debug)]
pub struct Typ {
    pub code_page: u16,
    pub family_id: u16,
    pub product_id: u16,
    pub points: BTreeMap<u32,TypRecord>,
    pub lines: BTreeMap<u32,TypRecord>,
    pub polygons: BTreeMap<u32,TypRecord>,
    /// Higher levels are drawn on top. Missing types have no explicit order.
    pub draw_order: BTreeMap<u32,u16>,
    pub draw_levels: u16,
}

fn section(b: &[u8], h: usize, offset: u32, length: u32) -> io::Result<&[u8]> {
    if length == 0 { return Ok(&[]); }
    let start = offset as usize;
    if start < h { return Err(invalid("TYP section overlaps header")); }
    let end = start.checked_add(length as usize).ok_or_else(|| invalid("TYP section overflow"))?;
    b.get(start..end).ok_or_else(|| invalid("TYP section outside file"))
}

fn code(packed: u16, point: bool) -> io::Result<u32> {
    let typ = u32::from(packed >> 5);
    let sub = u32::from(packed & 31);
    match typ {
        0..=255 if point => Ok((typ << 8) | sub),
        0..=255 if sub == 0 => Ok(typ),
        256..=511 => Ok(0x10000 | ((typ-256) << 8) | sub),
        _ => Err(unsupported("unsupported TYP type/subtype")),
    }
}

fn records(b: &[u8], h: usize, data_pos: usize, index_pos: usize, point: bool) -> io::Result<BTreeMap<u32,TypRecord>> {
    let data = section(b,h,u32_at(b,data_pos),u32_at(b,data_pos+4))?;
    let index = section(b,h,u32_at(b,index_pos),u32_at(b,index_pos+6))?;
    let step = usize::from(u16_at(b,index_pos+4));
    if data.is_empty() && index.is_empty() { return Ok(BTreeMap::new()); }
    if !(3..=6).contains(&step) || index.is_empty() || index.len()%step != 0 {
        return Err(invalid("invalid TYP index record size"));
    }
    let mut entries = Vec::new();
    for r in index.chunks_exact(step) {
        let mut offset = [0;4];
        offset[..step-2].copy_from_slice(&r[2..]);
        entries.push((u32::from_le_bytes(offset) as usize,code(u16_at(r,0),point)?));
    }
    entries.sort_unstable();
    if entries[0].0 != 0 { return Err(unsupported("TYP data preceding first definition")); }
    let mut result = BTreeMap::new();
    for (i,&(start,type_code)) in entries.iter().enumerate() {
        let end = entries.get(i+1).map_or(data.len(), |e| e.0);
        if start >= end { return Err(invalid("empty or overlapping TYP definition")); }
        let bytes = data.get(start..end).ok_or_else(|| invalid("TYP definition outside data"))?.to_vec();
        if result.insert(type_code,TypRecord { type_code,bytes }).is_some() { return Err(invalid("duplicate TYP type")); }
    }
    Ok(result)
}

fn order(data: &[u8]) -> io::Result<(BTreeMap<u32,u16>,u16)> {
    if data.len()%5 != 0 { return Err(invalid("invalid TYP draw order length")); }
    let mut levels = BTreeMap::new();
    let mut level = if data.is_empty() {0u16} else {1u16};
    for r in data.chunks_exact(5) {
        let typ = u32::from(r[0]);
        let mask = u32_at(r,1);
        if typ == 0 && mask == 0 {
            level = level.checked_add(1).ok_or_else(|| invalid("too many TYP draw levels"))?;
            continue;
        }
        if mask == 0 {
            if levels.insert(typ,level).is_some() { return Err(invalid("duplicate polygon draw order")); }
        } else {
            for sub in 0..32 {
                if mask & (1u32<<sub) != 0 && levels.insert(0x10000 | (typ<<8) | sub,level).is_some() {
                    return Err(invalid("duplicate extended polygon draw order"));
                }
            }
        }
    }
    Ok((levels,level))
}

impl Typ {
    /// Read a named embedded TYP; callers choose the appropriate map family.
    pub fn read(img: &mut Img, name: &str) -> io::Result<Self> {
        let size = img.subfile(name).ok_or_else(|| invalid("missing TYP subfile"))?.size;
        if size > MAX_TYP { return Err(unsupported("TYP exceeds 16 MiB limit")); }
        let mut bytes = vec![0;size as usize];
        img.read_range(name,0,&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    /// Also accepts a standalone TYP file. No map data is modified.
    pub fn from_bytes(b: &[u8]) -> io::Result<Self> {
        if b.len() < 0x5b || &b[2..12] != b"GARMIN TYP" { return Err(invalid("invalid TYP header")); }
        if b.len() > MAX_TYP as usize { return Err(unsupported("TYP exceeds 16 MiB limit")); }
        let h = usize::from(u16_at(b,0));
        if h < 0x5b || h > b.len() { return Err(invalid("invalid TYP header size")); }
        let data = section(b,h,u32_at(b,0x51),u32_at(b,0x57))?;
        if !data.is_empty() && u16_at(b,0x55) != 5 { return Err(unsupported("unsupported TYP draw order record size")); }
        let (draw_order,draw_levels) = order(data)?;
        Ok(Self { code_page:u16_at(b,0x15),family_id:u16_at(b,0x2f),product_id:u16_at(b,0x31),
            points:records(b,h,0x17,0x33,true)?,lines:records(b,h,0x1f,0x3d,false)?,
            polygons:records(b,h,0x27,0x47,false)?,draw_order,draw_levels })
    }

    pub fn style(&self, kind: Kind, type_code: u32) -> Option<&TypRecord> {
        match kind { Kind::Point | Kind::IndexedPoint => &self.points, Kind::Line => &self.lines, Kind::Polygon => &self.polygons }.get(&type_code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn type_mapping() {
        assert_eq!(code(0x058b,true).unwrap(),0x2c0b);
        assert_eq!(code(0x0260,false).unwrap(),0x13);
        assert_eq!(code(0x21f8,false).unwrap(),0x10f18);
        assert!(code(0x0021,false).is_err());
    }
    #[test]
    fn draw_levels() {
        let (o,n)=order(&[0x13,0,0,0,0, 0,0,0,0,0, 0x0f,9,0,0,0]).unwrap();
        assert_eq!(n,2); assert_eq!(o[&0x13],1); assert_eq!(o[&0x10f00],2); assert_eq!(o[&0x10f03],2);
        assert!(order(&[1,0]).is_err());
    }
    #[test]
    fn polygon_and_line_payloads() {
        let r=TypRecord {type_code:1,bytes:vec![0x36,0x11,0x22,0x33,1]};
        let p=r.polygon_paint().unwrap(); assert_eq!(p.colors,vec![Rgb(0x33,0x22,0x11)]); assert_eq!(p.metadata,&[1]);
        let r=TypRecord {type_code:1,bytes:vec![0,7,0,0xca,0xff,7,0x16,0x3d,5,9,1]};
        assert_eq!(r.line_paint().unwrap().widths,Some((5,Some(9))));
        let r=TypRecord {type_code:1,bytes:vec![0x16,7,0,0,0]}; assert!(r.line_paint().is_err());
    }
    #[test]
    fn invalid_headers_and_offsets() {
        assert!(Typ::from_bytes(&[0;0x5b]).is_err());
        let mut b=vec![0;0x5b]; b[0]=0x5b; b[2..12].copy_from_slice(b"GARMIN TYP");
        assert!(Typ::from_bytes(&b).unwrap().points.is_empty());
        b[0x57]=5; b[0x55]=5; assert!(Typ::from_bytes(&b).is_err());
    }
    #[test]
    fn directory_matches_geometry_types() {
        let mut b=vec![0;0x5b]; b[0]=0x5b; b[2..12].copy_from_slice(b"GARMIN TYP");
        b[0x27]=0x5b; b[0x2b]=5; b[0x47]=0x60; b[0x4b]=4; b[0x4d]=4;
        b.extend_from_slice(&[0x26,1,2,3,1,0x60,0x02,0,0]);
        let t=Typ::from_bytes(&b).unwrap(); assert_eq!(t.style(Kind::Polygon,0x13).unwrap().bytes.len(),5);
        b[0x62]=6; assert!(Typ::from_bytes(&b).is_err());
    }
}
