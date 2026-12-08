//! Decode classic TYP raster symbols into straight-alpha RGBA, independently of
//! the renderer. Format facts: TYP-FORMAT-SPEC.md (typconv), Garmin TYP format
//! notes (pinns.co.uk), and comparison against actual classic TYP records.
use crate::{Rgb, TypRecord, invalid, unsupported};
use crate::labels::decode_code_page;
use std::io;

pub type Rgba = [u8; 4];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u8,
    pub height: u8,
    /// Row-major pixels, first row as stored in the TYP file.
    pub pixels: Vec<Rgba>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    Solid(Rgb),
    Pattern(Bitmap),
    Stroke { color: Rgb, width: u8, casing: Option<(Rgb, u8)> },
    Icon(Bitmap),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle { Default, Hidden, Small, Normal, Large }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleMetadata {
    pub descriptions: Vec<(u8, String)>,
    pub font: FontStyle,
    pub day_text: Option<Rgb>,
    pub night_text: Option<Rgb>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedStyle {
    pub day: Surface,
    /// None means reuse the day surface.
    pub night: Option<Surface>,
    pub metadata: StyleMetadata,
    /// Raw TYP line orientation flag, for the future line renderer.
    pub line_orientation: bool,
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    let (a,b) = input.split_at_checked(n).ok_or_else(|| invalid("truncated TYP style"))?;
    *input=b;
    Ok(a)
}
fn byte(input: &mut &[u8]) -> io::Result<u8> { Ok(take(input,1)?[0]) }
fn rgb(input: &mut &[u8]) -> io::Result<Rgb> {
    let b=take(input,3)?;
    Ok(Rgb(b[2],b[1],b[0]))
}
fn rgba(Rgb(r,g,b): Rgb) -> Rgba { [r,g,b,255] }
fn read_metadata(mut data: &[u8], localized: bool, font: bool, cp: u16) -> io::Result<StyleMetadata> {
    let mut m=StyleMetadata { descriptions:Vec::new(),font:FontStyle::Default,day_text:None,night_text:None };
    if localized {
        let first=byte(&mut data)?;
        let len=if first&1!=0 { usize::from(first>>1) } else {
            if first&3!=2 { return Err(unsupported("unsupported TYP description length")); }
            usize::from(u16::from_le_bytes([first,byte(&mut data)?])>>2)
        };
        let mut strings=take(&mut data,len)?;
        while !strings.is_empty() {
            let lang=byte(&mut strings)?;
            let end=strings.iter().position(|&b|b==0).ok_or_else(||invalid("unterminated TYP description"))?;
            let text=decode_code_page(take(&mut strings,end)?,cp)?;
            byte(&mut strings)?;
            m.descriptions.push((lang,text));
        }
    }
    if font {
        let flags=byte(&mut data)?;
        if flags&0xe0!=0 { return Err(unsupported("unsupported TYP font flags")); }
        m.font=match flags&7 {0=>FontStyle::Default,1=>FontStyle::Hidden,2=>FontStyle::Small,3=>FontStyle::Normal,4=>FontStyle::Large,_=>return Err(unsupported("unsupported TYP font size"))};
        if flags&8!=0 { m.day_text=Some(rgb(&mut data)?); }
        if flags&16!=0 { m.night_text=Some(rgb(&mut data)?); }
    }
    if !data.is_empty() { return Err(unsupported("unrecognized TYP style suffix")); }
    Ok(m)
}

fn bitmap_indices(data: &mut &[u8], w: u8,h: u8,bits: usize) -> io::Result<Vec<u8>> {
    let stride=(usize::from(w)*bits).div_ceil(8);
    let raw=take(data,stride*usize::from(h))?;
    let mut pixels=Vec::with_capacity(usize::from(w)*usize::from(h));
    for row in raw.chunks_exact(stride) {
        for x in 0..usize::from(w) {
            let bit=x*bits;
            pixels.push((row[bit/8]>>(bit%8)) & ((1u16<<bits)-1) as u8);
        }
    }
    Ok(pixels)
}
fn indexed(w:u8,h:u8,indices:&[u8],palette:&[Rgba]) -> io::Result<Bitmap> {
    let pixels=indices.iter().map(|&i|palette.get(usize::from(i)).copied().ok_or_else(||invalid("TYP pixel outside palette"))).collect::<io::Result<Vec<_>>>()?;
    Ok(Bitmap { width:w,height:h,pixels })
}

// A one-bit pattern selects the first stored color when set, the second
// when clear. The absent second color means a transparent background.
fn pattern_palette(data: &mut &[u8], two:bool) -> io::Result<[Rgba;2]> {
    let fg=rgba(rgb(data)?);
    let bg=if two {rgba(rgb(data)?)} else {[0;4]};
    Ok([bg,fg])
}
fn icon_palette(data:&mut &[u8]) -> io::Result<(Vec<Rgba>,usize)> {
    let n=usize::from(byte(data)?);
    let mode=byte(data)?;
    let bits=match (mode,n) {
        (0,1)=>1,(0,2..=3)=>2,(0,4..=15)=>4,(0,16..=255)=>8,
        (0x10,0)=>1,(0x10,1..=2)=>2,(0x10,3..=14)=>4,(0x10,15..=255)=>8,
        (0x20,1)=>1,(0x20,2..=3)=>2,(0x20,4..=15)=>4,(0x20,16..=255)=>8,
        _=>return Err(unsupported("unsupported TYP point palette mode")),
    };
    let mut palette=Vec::with_capacity(1<<bits);
    if mode==0x20 {
        // BGR and four inverse-alpha bits, packed continuously, LSB first.
        let raw=take(data,(n*28).div_ceil(8))?;
        for i in 0..n {
            let bit=i*28;
            let mut v=0u32;
            for k in 0..28 { v|=u32::from((raw[(bit+k)/8]>>((bit+k)%8))&1)<<k; }
            palette.push([(v>>16) as u8,(v>>8) as u8,v as u8,255-((v>>24) as u8)*17]);
        }
    } else {
        for _ in 0..n { palette.push(rgba(rgb(data)?)); }
    }
    if mode!=0 { palette.resize(1<<bits,[0;4]); }
    Ok((palette,bits))
}

impl TypRecord {
    pub fn decode_point(&self, cp:u16) -> io::Result<DecodedStyle> {
        let mut data=self.bytes.as_slice();
        let flags=byte(&mut data)?;
        if flags&0xf0!=0 { return Err(unsupported("unsupported TYP point flags")); }
        let w=byte(&mut data)?; let h=byte(&mut data)?;
        if w==0 || h==0 { return Err(unsupported("zero-size TYP point")); }
        let (palette,bits)=icon_palette(&mut data)?;
        let indices=bitmap_indices(&mut data,w,h,bits)?;
        let day=Surface::Icon(indexed(w,h,&indices,&palette)?);
        let night=match flags&3 {
            2|3=>{
                let (p,b)=icon_palette(&mut data)?;
                let night_indices=if flags&3==3 {bitmap_indices(&mut data,w,h,b)?} else {indices};
                Some(Surface::Icon(indexed(w,h,&night_indices,&p)?))
            }, _=>None,
        };
        Ok(DecodedStyle {day,night,metadata:read_metadata(data,flags&4!=0,flags&8!=0,cp)?,line_orientation:false})
    }
    pub fn decode_polygon(&self,cp:u16) -> io::Result<DecodedStyle> {
        let mut data=self.bytes.as_slice(); let flags=byte(&mut data)?;
        if flags&0xc0!=0 { return Err(unsupported("unsupported TYP polygon flags")); }
        let (day,night)=match flags&15 {
            6|7=>{
                let day=Surface::Solid(rgb(&mut data)?);
                let night=if flags&15==7 {Some(Surface::Solid(rgb(&mut data)?))} else {None};
                (day,night)
            },
            mode @ (8|9|11|13|14|15)=>{
                let p=pattern_palette(&mut data,matches!(mode,8|9|13))?;
                let n=if mode&1!=0 {Some(pattern_palette(&mut data,matches!(mode,9|11))?)} else {None};
                let indices=bitmap_indices(&mut data,32,32,1)?;
                (Surface::Pattern(indexed(32,32,&indices,&p)?),n.map(|p|indexed(32,32,&indices,&p).map(Surface::Pattern)).transpose()?)
            }, _=>return Err(unsupported("unsupported TYP polygon color mode")),
        };
        Ok(DecodedStyle {day,night,metadata:read_metadata(data,flags&16!=0,flags&32!=0,cp)?,line_orientation:false})
    }
    pub fn decode_line(&self,cp:u16) -> io::Result<DecodedStyle> {
        let mut data=self.bytes.as_slice(); let header=byte(&mut data)?; let flags=byte(&mut data)?;
        if flags&0xf8!=0 { return Err(unsupported("unsupported TYP line flags")); }
        let mode=header&7; let h=header>>3;
        if !matches!(mode,0|1|3|5|6|7) { return Err(unsupported("unsupported TYP line color mode")); }
        let day_two=matches!(mode,0|1|5); let night_two=matches!(mode,1|3);
        let p=pattern_palette(&mut data,day_two)?;
        let n=if mode&1!=0 {Some(pattern_palette(&mut data,night_two)?)} else {None};
        let (day,night)=if h>0 {
            let indices=bitmap_indices(&mut data,32,h,1)?;
            (Surface::Pattern(indexed(32,h,&indices,&p)?),n.map(|p|indexed(32,h,&indices,&p).map(Surface::Pattern)).transpose()?)
        } else {
            let w=byte(&mut data)?;
            let total=if day_two||night_two {Some(byte(&mut data)?)} else {None};
            let stroke=|p:[Rgba;2]| {
                let c=|v:Rgba|Rgb(v[0],v[1],v[2]);
                Surface::Stroke { color:c(p[1]),width:w,casing:total.filter(|&t|p[0][3]!=0 && t>w).map(|t|(c(p[0]),t)) }
            };
            (stroke(p),n.map(stroke))
        };
        Ok(DecodedStyle {day,night,metadata:read_metadata(data,flags&1!=0,flags&4!=0,cp)?,line_orientation:flags&2!=0})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record(bytes:Vec<u8>)->TypRecord {TypRecord{type_code:1,bytes}}
    #[test]
    fn transparent_polygon_pattern() {
        let mut b=vec![14,0x33,0x22,0x11]; b.extend([0;128]); b[4]=5;
        let s=record(b).decode_polygon(1251).unwrap();
        let Surface::Pattern(p)=s.day else {panic!("expected pattern")};
        assert_eq!(&p.pixels[..4],&[[17,34,51,255],[0;4],[17,34,51,255],[0;4]]);
        assert_eq!(p.pixels.len(),1024);
    }
    #[test]
    fn day_night_polygon_colors() {
        let s=record(vec![7,1,2,3,4,5,6]).decode_polygon(1251).unwrap();
        assert_eq!(s.day,Surface::Solid(Rgb(3,2,1)));
        assert_eq!(s.night,Some(Surface::Solid(Rgb(6,5,4))));
    }
    #[test]
    fn line_casing_and_font() {
        let s=record(vec![0,7,0,0,255,255,0,0,3,5,7,0x19,0xc0,0,0x0a,1,2,3]).decode_line(1251).unwrap();
        assert_eq!(s.day,Surface::Stroke{color:Rgb(255,0,0),width:3,casing:Some((Rgb(0,0,255),5))});
        assert_eq!(s.metadata.descriptions,vec![(0x19,"\u{410}".into())]);
        assert_eq!(s.metadata.font,FontStyle::Small);
        assert_eq!(s.metadata.day_text,Some(Rgb(3,2,1)));
        assert!(s.line_orientation);
    }
    #[test]
    fn icon_row_padding_and_transparency() {
        let s=record(vec![1,3,2,2,0x10,0,0,255,0,255,0,0x24,0x15]).decode_point(1251).unwrap();
        let Surface::Icon(b)=s.day else {panic!("expected icon")};
        assert_eq!(b.pixels,vec![[255,0,0,255],[0,255,0,255],[0;4],[0,255,0,255],[0,255,0,255],[0,255,0,255]]);
    }
    #[test]
    fn separate_night_icon() {
        let s=record(vec![3,1,1,1,0,0,0,255,0,1,0,255,0,0,0]).decode_point(1251).unwrap();
        assert_eq!(s.night,Some(Surface::Icon(Bitmap{width:1,height:1,pixels:vec![[0,0,255,255]]})));
    }
    #[test]
    fn shared_night_palette() {
        let s=record(vec![2,1,1,1,0,0,0,255,0,1,0,255,0,0]).decode_point(1251).unwrap();
        assert_eq!(s.night,Some(Surface::Icon(Bitmap{width:1,height:1,pixels:vec![[0,0,255,255]]})));
    }
    #[test]
    fn packed_alpha_palette() {
        let s=record(vec![1,1,1,1,0x20,0x11,0x22,0x33,0x08,0]).decode_point(1251).unwrap();
        assert_eq!(s.day,Surface::Icon(Bitmap{width:1,height:1,pixels:vec![[0x33,0x22,0x11,119]]}));
    }
    #[test]
    fn rejects_bad_pixels_and_truncation() {
        assert!(record(vec![1,1,1,1,0,0,0,255,1]).decode_point(1251).is_err());
        assert!(record(vec![1,1,1,1,0,0,0,255]).decode_point(1251).is_err());
        assert!(record(vec![0x16,1,2,3,7,4]).decode_polygon(1251).is_err());
        assert!(record(vec![0x26,1,2,3,0x08]).decode_polygon(1251).is_err());
    }
}
