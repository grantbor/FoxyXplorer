//! Classic LBL1 strings, LBL6 POI names and NET1 road names.
//! Header layout: OSM Map On Garmin/LBL Subfile Format and NET descriptions.
//! Only byte-oriented labels are supported at this stage; no address/routing data.
use crate::{Img, LabelRef, Tre, invalid, unsupported, u16_at, u24_at, u32_at};
use crate::tre::{extent, header};
use std::io;

const MAX_TABLE: u32 = 32 * 1024 * 1024;
const MAX_LABEL: usize = 65536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding { Cp1251, Cp1252, Utf8, Ascii }

#[derive(Debug)]
struct Table { bytes: Vec<u8>, shift: u8 }
impl Table {
    fn new(bytes: Vec<u8>, shift: u8) -> io::Result<Self> {
        if shift > 15 { return Err(unsupported("unsupported label offset shift")); }
        Ok(Self { bytes, shift })
    }
    fn at(&self, offset: u32) -> io::Result<&[u8]> {
        let p = u64::from(offset) << self.shift;
        if p >= self.bytes.len() as u64 { return Err(invalid("label reference outside table")); }
        Ok(&self.bytes[p as usize..])
    }
    fn read(img: &mut Img, name: &str, h: &[u8], p: usize, shift: u8) -> io::Result<Self> {
        let len = u32_at(h,p+4);
        if len > MAX_TABLE { return Err(unsupported("label table exceeds 32 MiB limit")); }
        if len == 0 { return Self::new(Vec::new(),shift); }
        let size = img.subfile(name).ok_or_else(|| invalid("missing label subfile"))?.size;
        let r = extent(u32_at(h,p),len,size,h.len() as u32)?;
        let mut bytes = vec![0;len as usize];
        img.read_range(name,u64::from(r.start),&mut bytes)?;
        Self::new(bytes,shift)
    }
}

/// The label tables of one classic map section. The compressed geometry remains
/// on disk; only these bounded tables are resident. References are section-local.
#[derive(Debug)]
pub struct Labels {
    encoding: Encoding,
    code_page: u16,
    strings: Table,
    poi: Table,
    roads: Option<Table>,
}
impl Labels {
    pub fn read(img: &mut Img, tre: &Tre) -> io::Result<Self> {
        let stem = tre.name.strip_suffix(".TRE").ok_or_else(|| invalid("invalid TRE name"))?;
        let lbl = format!("{stem}.LBL");
        let h = header(img,&lbl,b"GARMIN LBL", 96)?;
        let code_page = if h.len() >= 172 { u16_at(&h,170) } else { 0 };
        let encoding = match (h[30],code_page) {
            (9,1251) => Encoding::Cp1251,
            (9,1252) => Encoding::Cp1252,
            (9,0 | 20127) => Encoding::Ascii,
            (9 | 10,65001) => Encoding::Utf8,
            _ => return Err(unsupported(format!("unsupported LBL encoding {} / code page {code_page}",h[30]))),
        };
        let strings = Table::read(img,&lbl,&h,21,h[29])?;
        let poi = Table::read(img,&lbl,&h,87,h[95])?;
        let net = format!("{stem}.NET");
        let roads = if img.subfile(&net).is_some() {
            let nh = header(img,&net,b"GARMIN NET",30)?;
            Some(Table::read(img,&net,&nh,21,nh[29])?)
        } else { None };
        Ok(Self { encoding,code_page,strings,poi,roads })
    }
    pub fn code_page(&self) -> u16 { self.code_page }
    /// Resolve a direct LBL reference. Garmin offset zero denotes no text.
    /// Original non-NUL control characters (e.g. road shield markers) are preserved.
    pub fn text(&self, offset: u32) -> io::Result<Option<String>> {
        if offset == 0 { return Ok(None); }
        let bytes = self.strings.at(offset)?;
        let n = bytes.iter().take(MAX_LABEL+1).position(|&b| b == 0)
            .ok_or_else(|| invalid("unterminated or oversized LBL string"))?;
        let text = decode(&bytes[..n],self.encoding)?;
        Ok((!text.is_empty()).then_some(text))
    }
    /// Resolve names of a geometry object. NET records can contain up to four
    /// names. An empty vector denotes a valid reference without a name.
    pub fn resolve(&self, reference: LabelRef) -> io::Result<Vec<String>> {
        let mut offsets = Vec::new();
        match reference {
            LabelRef::None => {},
            LabelRef::Lbl(n) => offsets.push(n),
            LabelRef::Poi(n) => {
                let bytes = self.poi.at(n)?;
                if bytes.len() < 3 { return Err(invalid("truncated POI name reference")); }
                offsets.push(u24_at(bytes,0) & 0x3f_ffff);
            },
            LabelRef::Net(n) => {
                let roads = self.roads.as_ref().ok_or_else(|| invalid("NET reference without NET subfile"))?;
                let bytes = roads.at(n)?;
                let mut ended = false;
                for i in 0..4 {
                    let p = 3*i;
                    if bytes.len() < p+3 { return Err(invalid("truncated NET name list")); }
                    let word = u24_at(bytes,p);
                    if word & 0x40_0000 != 0 { return Err(unsupported("segmented NET road reference")); }
                    offsets.push(word & 0x3f_ffff);
                    if word & 0x80_0000 != 0 { ended = true; break; }
                }
                if !ended { return Err(invalid("unterminated NET name list")); }
            },
        }
        let mut names = Vec::new();
        for offset in offsets {
            if let Some(name) = self.text(offset)? { names.push(name); }
        }
        Ok(names)
    }
}

/// A plain-text version suitable for diagnostic display. The raw name remains
/// available for future road-shield and typography support.
pub fn display_label(raw: &str) -> String {
    raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>()
        .split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn decode_code_page(bytes: &[u8], code_page: u16) -> io::Result<String> {
    let encoding = match code_page {
        1251 => Encoding::Cp1251,
        1252 => Encoding::Cp1252,
        65001 => Encoding::Utf8,
        0 | 20127 => Encoding::Ascii,
        _ => return Err(unsupported("unsupported TYP code page")),
    };
    decode(bytes, encoding)
}

fn decode(bytes: &[u8], encoding: Encoding) -> io::Result<String> {
    match encoding {
        Encoding::Utf8 => String::from_utf8(bytes.to_vec()).map_err(|_| invalid("invalid UTF-8 LBL string")),
        Encoding::Ascii => {
            if !bytes.is_ascii() { return Err(unsupported("non-ASCII label without known code page")); }
            Ok(bytes.iter().map(|&b| char::from(b)).collect())
        },
        Encoding::Cp1251 | Encoding::Cp1252 => {
            let table = if encoding == Encoding::Cp1251 { &CP1251 } else { &CP1252 };
            Ok(bytes.iter().map(|&b| if b < 128 { char::from(b) } else { table[usize::from(b-128)] }).collect())
        },
    }
}

const CP1251: [char; 128] = [
    '\u{402}', '\u{403}', '\u{201a}', '\u{453}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{20ac}', '\u{2030}', '\u{409}', '\u{2039}', '\u{40a}', '\u{40c}', '\u{40b}', '\u{40f}',
    '\u{452}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{fffd}', '\u{2122}', '\u{459}', '\u{203a}', '\u{45a}', '\u{45c}', '\u{45b}', '\u{45f}',
    '\u{a0}', '\u{40e}', '\u{45e}', '\u{408}', '\u{a4}', '\u{490}', '\u{a6}', '\u{a7}',
    '\u{401}', '\u{a9}', '\u{404}', '\u{ab}', '\u{ac}', '\u{ad}', '\u{ae}', '\u{407}',
    '\u{b0}', '\u{b1}', '\u{406}', '\u{456}', '\u{491}', '\u{b5}', '\u{b6}', '\u{b7}',
    '\u{451}', '\u{2116}', '\u{454}', '\u{bb}', '\u{458}', '\u{405}', '\u{455}', '\u{457}',
    '\u{410}', '\u{411}', '\u{412}', '\u{413}', '\u{414}', '\u{415}', '\u{416}', '\u{417}',
    '\u{418}', '\u{419}', '\u{41a}', '\u{41b}', '\u{41c}', '\u{41d}', '\u{41e}', '\u{41f}',
    '\u{420}', '\u{421}', '\u{422}', '\u{423}', '\u{424}', '\u{425}', '\u{426}', '\u{427}',
    '\u{428}', '\u{429}', '\u{42a}', '\u{42b}', '\u{42c}', '\u{42d}', '\u{42e}', '\u{42f}',
    '\u{430}', '\u{431}', '\u{432}', '\u{433}', '\u{434}', '\u{435}', '\u{436}', '\u{437}',
    '\u{438}', '\u{439}', '\u{43a}', '\u{43b}', '\u{43c}', '\u{43d}', '\u{43e}', '\u{43f}',
    '\u{440}', '\u{441}', '\u{442}', '\u{443}', '\u{444}', '\u{445}', '\u{446}', '\u{447}',
    '\u{448}', '\u{449}', '\u{44a}', '\u{44b}', '\u{44c}', '\u{44d}', '\u{44e}', '\u{44f}',
];

const CP1252: [char; 128] = [
    '\u{20ac}', '\u{fffd}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{fffd}', '\u{17d}', '\u{fffd}',
    '\u{fffd}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{fffd}', '\u{17e}', '\u{178}',
    '\u{a0}', '\u{a1}', '\u{a2}', '\u{a3}', '\u{a4}', '\u{a5}', '\u{a6}', '\u{a7}',
    '\u{a8}', '\u{a9}', '\u{aa}', '\u{ab}', '\u{ac}', '\u{ad}', '\u{ae}', '\u{af}',
    '\u{b0}', '\u{b1}', '\u{b2}', '\u{b3}', '\u{b4}', '\u{b5}', '\u{b6}', '\u{b7}',
    '\u{b8}', '\u{b9}', '\u{ba}', '\u{bb}', '\u{bc}', '\u{bd}', '\u{be}', '\u{bf}',
    '\u{c0}', '\u{c1}', '\u{c2}', '\u{c3}', '\u{c4}', '\u{c5}', '\u{c6}', '\u{c7}',
    '\u{c8}', '\u{c9}', '\u{ca}', '\u{cb}', '\u{cc}', '\u{cd}', '\u{ce}', '\u{cf}',
    '\u{d0}', '\u{d1}', '\u{d2}', '\u{d3}', '\u{d4}', '\u{d5}', '\u{d6}', '\u{d7}',
    '\u{d8}', '\u{d9}', '\u{da}', '\u{db}', '\u{dc}', '\u{dd}', '\u{de}', '\u{df}',
    '\u{e0}', '\u{e1}', '\u{e2}', '\u{e3}', '\u{e4}', '\u{e5}', '\u{e6}', '\u{e7}',
    '\u{e8}', '\u{e9}', '\u{ea}', '\u{eb}', '\u{ec}', '\u{ed}', '\u{ee}', '\u{ef}',
    '\u{f0}', '\u{f1}', '\u{f2}', '\u{f3}', '\u{f4}', '\u{f5}', '\u{f6}', '\u{f7}',
    '\u{f8}', '\u{f9}', '\u{fa}', '\u{fb}', '\u{fc}', '\u{fd}', '\u{fe}', '\u{ff}',
];

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Labels {
        // LBL offsets are measured in units of two bytes.
        Labels { encoding: Encoding::Cp1251, code_page:1251,
            strings: Table::new(vec![0,0,0xcc,0xe8,0xf0,0, b'A',0],1).unwrap(),
            poi: Table::new(vec![1,0,0x80],0).unwrap(),
            roads: Some(Table::new(vec![1,0,0,3,0,0x80],0).unwrap()) }
    }
    #[test]
    fn cyrillic_and_shifted_offset() {
        let l = fixture();
        assert_eq!(l.text(1).unwrap().as_deref(),Some("Мир"));
        assert_eq!(l.text(0).unwrap(),None);
        assert_eq!(l.code_page(),1251);
    }
    #[test]
    fn poi_zero_is_valid() {
        assert_eq!(fixture().resolve(LabelRef::Poi(0)).unwrap(),vec![String::from("Мир")]);
        assert_eq!(crate::rgn::label_ref(0x400000,true),LabelRef::Poi(0));
    }
    #[test]
    fn net_zero_and_multiple_names() {
        assert_eq!(fixture().resolve(LabelRef::Net(0)).unwrap(),vec![String::from("Мир"),String::from("A")]);
        assert_eq!(crate::rgn::label_ref(0x800000,false),LabelRef::Net(0));
    }
    #[test]
    fn invalid_reference_and_unterminated_string() {
        let mut l = fixture();
        assert!(l.text(u32::MAX).is_err());
        l.strings.bytes.pop();
        assert!(l.text(3).is_err());
        assert!(l.resolve(LabelRef::Poi(1)).is_err());
    }
    #[test]
    fn malformed_net_list() {
        let mut l = fixture();
        l.roads.as_mut().unwrap().bytes[5] = 0;
        assert!(l.resolve(LabelRef::Net(0)).is_err());
        l.roads = None;
        assert!(l.resolve(LabelRef::Net(0)).is_err());
    }
    #[test]
    fn encodings_and_display_controls() {
        assert_eq!(decode(&[0x80,0xe9],Encoding::Cp1252).unwrap(),"€é");
        assert_eq!(decode("Ёж".as_bytes(),Encoding::Utf8).unwrap(),"Ёж");
        assert!(decode(&[0xff],Encoding::Utf8).is_err());
        assert!(decode(&[0xff],Encoding::Ascii).is_err());
        assert_eq!(display_label("\u{5}Р-254\u{1f}Иртыш"),"Р-254 Иртыш");
    }
}
