//! Foxy Search: calm built-in palette with TYP as the authoritative source
//! of specialized symbols, patterns and polygon draw order. Ordinary land
//! cover and roads use the shared palette whether or not a TYP is present. Family-specific
//! overrides are restricted to recognized LizaAlert maps.
use crate::{DecodedStyle, Kind, Rgb, Surface};
use crate::universal::{built_in_surface, resize_typ_icon, polygon_color as palette_color, RELIEF};

pub const SEARCH_BACKGROUND: Rgb = Rgb(248, 246, 237);
pub const SEARCH_TEXT: Rgb = Rgb(48, 53, 49);

fn mix(a: Rgb, b: Rgb, weight: u16) -> Rgb {
    let c = |x: u8, y: u8| ((u16::from(x)*(100-weight)+u16::from(y)*weight+50)/100) as u8;
    Rgb(c(a.0,b.0),c(a.1,b.1),c(a.2,b.2))
}

fn polygon_color(code: u32, original: Rgb, liza: bool, patterned: bool) -> Rgb {
    if liza {
        if let Some(target) = palette_color(code,true) {
            // Retain every original pattern pixel and its alpha. Keeping some
            // of the original color also preserves the two-color contrast.
            return if patterned { mix(target,original,14) } else { target };
        }
    }
    mix(original,SEARCH_BACKGROUND,65)
}

fn line_color(code: u32, original: Rgb, liza: bool) -> Rgb {
    let Rgb(r,g,b) = original;
    let low = r.min(g).min(b);
    let high = r.max(g).max(b);
    if liza {
        // Relief symbols remain brown rather than disappearing into grey.
        if matches!(code,0x10107 | 0x10108 | 0x11507) && (high-low>45 || high<170) {
            return mix(RELIEF,original,18);
        }
        // Dark minor roads and tracks are readable but no longer black.
        if matches!(code,0x07 | 0x0a | 0x0e | 0x10 | 0x12 | 0x13 | 0x16 |
            0x10f18 | 0x10f19 | 0x11501..=0x11505 | 0x11509) && high<180 {
            return mix(original,Rgb(139,122,98),65);
        }
        // Do not recolor white gaps or dark casings to the same hue as the road.
        if high-low > 45 {
            let target = match code {
                0x18|0x1f|0x26|0x1001e|0x1001f|0x10f1d|0x11508 => Some(Rgb(87,151,188)),
                0x20..=0x22 => Some(Rgb(170,139,104)),
                0x01..=0x04|0x06|0x09|0x11 => Some(Rgb(231,199,139)),
                0x29 => Some(Rgb(160,129,167)),
                _ => None,
            };
            if let Some(target) = target { return target; }
        }
    }
    // Keep dark roads/rails/paths distinct and preserve light gaps in patterns.
    mix(original,Rgb(224,220,210),if high-low>45 {48} else {38})
}

/// Produce a light Foxy Search variant of an already decoded TYP style.
/// The original is never mutated. `liza_family` enables the tested map's
/// semantic palette; callers should opt in only for that family of maps.
pub fn search_style(kind: Kind, code: u32, original: &DecodedStyle, liza_family: bool) -> DecodedStyle {
    let mut result = original.clone();
    let replacement = if liza_family {
        match kind {
            // Ordinary land cover uses the *same* palette even when the
            // original TYP used a bright opaque texture. Keep specialized
            // patterns (restricted areas, cemeteries, intermittent water,
            // peat works, etc.) as such, rather than flattening every area.
            Kind::Polygon if matches!(code,0x15 | 0x17 | 0x18 | 0x50 | 0x51 |
                0x10100 | 0x10101 | 0x10f00) => built_in_surface(kind,code,true),
            Kind::Polygon if matches!(&result.day,Surface::Solid(_)) => built_in_surface(kind,code,true),
            // The TYP uses black bitmap strokes for many everyday paths.
            // Replace those too, not just solid strokes. Special structures
            // (bridges, cliffs, rail banks, power lines, etc.) keep their TYP
            // geometry and transparency with the quieter color treatment.
            Kind::Line if matches!(code,0x01..=0x07 | 0x09..=0x0e | 0x11 | 0x14 | 0x16 | 0x10f05 | 0x10f13 |
                0x11501..=0x11505 | 0x11509) &&
                !matches!(&result.day,Surface::Stroke{width:0,..}) => built_in_surface(kind,code,true),
            _ => None,
        }
    } else { None };
    if let Some(surface)=replacement { result.day=surface; }
    else { match &mut result.day {
        Surface::Solid(c) => *c=polygon_color(code,*c,liza_family,false),
        Surface::Stroke{color,width:_,casing} => {
            *color=line_color(code,*color,liza_family);
            // Casings retain their separate contrast, even if they are saturated.
            if let Some((c,_))=casing { *c=line_color(code,*c,false); }
        }
        Surface::Pattern(bitmap) => {
            for p in &mut bitmap.pixels {
                if p[3]==0 {continue;}
                let c=Rgb(p[0],p[1],p[2]);
                let Rgb(r,g,b)=if kind==Kind::Polygon {polygon_color(code,c,liza_family,true)} else {mix(line_color(code,c,liza_family),c,20)};
                *p=[r,g,b,p[3]];
            }
        }
        Surface::Icon(_) => {}, // retain recognizable safety and navigation symbols
    }}
    // LIZAALER.TYP 0x11507 (cliff): the teeth currently lie on the
    // wrong side of the directed line in our map renderer. Mirror only
    // the transverse axis of this symbol; do not reverse the path or
    // change the along-line phase. Keep other relief symbols untouched.
    if liza_family && kind==Kind::Line && code==0x11507 {
        if let Surface::Pattern(b)=&mut result.day {
            let (w,h)=(usize::from(b.width),usize::from(b.height));
            for y in 0..h/2 {
                for x in 0..w { b.pixels.swap(y*w+x,(h-1-y)*w+x); }
            }
        }
    }
    resize_typ_icon(kind,code,liza_family,&mut result.day);
    result.night=None;
    result.metadata.day_text=Some(SEARCH_TEXT);
    result.metadata.night_text=None;
    result
}

/// A light or dark halo selected against the actual foreground, rather than
/// the global background (which may be obscured by a polygon).
pub fn text_halo(Rgb(r,g,b): Rgb) -> Rgb {
    let brightness=299*u32::from(r)+587*u32::from(g)+114*u32::from(b);
    if brightness<150_000 {Rgb(255,255,255)} else {Rgb(38,38,38)}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bitmap, FontStyle, StyleMetadata};
    fn original(day: Surface) -> DecodedStyle {
        DecodedStyle{day,night:None,metadata:StyleMetadata{descriptions:vec![],font:FontStyle::Hidden,day_text:None,night_text:None},line_orientation:false}
    }
    #[test]
    fn forest_and_background() {
        let s=original(Surface::Solid(Rgb(0,255,0)));
        assert_eq!(search_style(Kind::Polygon,0x50,&s,true).day,Surface::Solid(Rgb(188,214,177)));
        assert_eq!(search_style(Kind::Polygon,0x4b,&s,true).day,Surface::Solid(SEARCH_BACKGROUND));
        assert_ne!(search_style(Kind::Polygon,0x50,&s,false).day,Surface::Solid(Rgb(188,214,177)));
        assert_eq!(s.day,Surface::Solid(Rgb(0,255,0)));
    }
    #[test]
    fn texture_alpha_and_contrast() {
        let s=original(Surface::Pattern(Bitmap{width:3,height:1,pixels:vec![[0,255,0,255],[0,0,0,128],[0,0,0,0]]}));
        let Surface::Pattern(b)=search_style(Kind::Polygon,0x16,&s,true).day else {panic!()};
        assert_ne!(b.pixels[0][..3],b.pixels[1][..3]);
        assert_eq!(b.pixels.iter().map(|p|p[3]).collect::<Vec<_>>(),vec![255,128,0]);
        assert_eq!((b.width,b.height),(3,1));
    }
    #[test]
    fn roads_and_icons() {
        let s=original(Surface::Stroke{color:Rgb(255,202,0),width:3,casing:Some((Rgb(0,0,0),5))});
        let Surface::Stroke{color,width,casing}=search_style(Kind::Line,1,&s,true).day else {panic!()};
        assert_eq!(color,Rgb(231,199,139));assert_eq!(width,5);
        let (outer,outer_width)=casing.unwrap();assert_eq!(outer_width,7);assert_ne!(outer,color);
        let s=original(Surface::Icon(Bitmap{width:1,height:1,pixels:vec![[200,0,0,255]]}));
        let f=search_style(Kind::Point,0x2c01,&s,true);
        assert_eq!(s.day,f.day);assert_eq!(f.metadata.font,FontStyle::Hidden);
    }
    #[test]
    fn known_areas_and_roads_match_built_in_palette() {
        let s=original(Surface::Solid(Rgb(0,255,0)));
        for code in [0x13,0x50,0x51,0x10100] {
            let rendered=search_style(Kind::Polygon,code,&s,true);
            assert_eq!(rendered.day,built_in_surface(Kind::Polygon,code,true).unwrap());
            assert_eq!(rendered.metadata.font,s.metadata.font);
        }
        let s=original(Surface::Stroke{color:Rgb(0,0,0),width:3,casing:None});
        assert_eq!(search_style(Kind::Line,6,&s,true).day,built_in_surface(Kind::Line,6,true).unwrap());
    }
    #[test]
    fn special_typ_patterns_preserve_shape_alpha_and_metadata() {
        let b=Bitmap{width:3,height:2,pixels:vec![[255,0,0,255],[0,0,0,0],[255,0,0,128],[0,0,0,0],[255,0,0,255],[0,0,0,0]]};
        let mut s=original(Surface::Pattern(b.clone()));
        s.line_orientation=true;
        s.metadata.descriptions.push((0,"relief".into()));
        // Preserve specialized relief and culvert patterns, not ordinary
        // railway patterns (these deliberately use the shared calm style).
        for code in [0x11506,0x10f17,0x10107,0x10108,0x1010a,0x1ffff] {
            let result=search_style(Kind::Line,code,&s,true);
            let Surface::Pattern(p)=result.day else {panic!("lost TYP pattern {code:05X}")};
            assert_eq!((p.width,p.height),(b.width,b.height),"type {code:05X}");
            assert_eq!(p.pixels.iter().map(|p|p[3]).collect::<Vec<_>>(),b.pixels.iter().map(|p|p[3]).collect::<Vec<_>>());
            assert!(result.line_orientation);
            assert_eq!(result.metadata.descriptions,s.metadata.descriptions);
        }
    }
    #[test]
    fn liza_cliff_teeth_are_mirrored_across_the_line_only() {
        // Alpha mask of the 32x9 cliff in the supplied LIZAALER.TYP.
        let rows=[0x30303030u32,0x30303030,0x30303030,u32::MAX,u32::MAX,0,0,0,0];
        let b=Bitmap{width:32,height:9,pixels:rows.iter().flat_map(|&row| {
            (0..32).map(move |x| if row & (1u32<<x)!=0 {[130,70,30,255]} else {[0;4]})
        }).collect()};
        let mut s=original(Surface::Pattern(b.clone()));
        s.line_orientation=true;
        s.metadata.descriptions.push((0,"cliff".into()));
        let fixed=search_style(Kind::Line,0x11507,&s,true);
        let Surface::Pattern(p)=&fixed.day else {panic!("expected cliff pattern")};
        assert_eq!((p.width,p.height),(32,9));
        for (row,expected) in p.pixels.chunks_exact(32).zip(rows.iter().rev()) {
            let mask=row.iter().enumerate().fold(0u32,|mask,(x,p)|mask | (u32::from(p[3]!=0)<<x));
            assert_eq!(mask,*expected);
        }
        assert_eq!(s.day,Surface::Pattern(b.clone()));
        assert!(fixed.line_orientation);
        assert_eq!(fixed.metadata.descriptions,s.metadata.descriptions);
        // The identical private code in an unrelated map is not modified.
        let Surface::Pattern(p)=search_style(Kind::Line,0x11507,&s,false).day else {panic!()};
        assert!(p.pixels.iter().zip(&b.pixels).all(|(a,b)|a[3]==b[3]));
    }
    #[test]
    fn ordinary_typ_patterns_use_same_calm_style_as_stripped_map() {
        let b=Bitmap{width:2,height:2,pixels:vec![[0,255,0,255],[0,255,0,255],[0,0,0,255],[0,0,0,255]]};
        let authored=original(Surface::Pattern(b.clone()));
        for (kind,code) in [(Kind::Polygon,0x15),(Kind::Polygon,0x10100),(Kind::Polygon,0x51),
            (Kind::Line,0x16),(Kind::Line,0x11504),
            (Kind::Line,0x14),(Kind::Line,0x10f05),(Kind::Line,0x10f13)] {
            let result=search_style(kind,code,&authored,true);
            assert_eq!(result.day,built_in_surface(kind,code,true).unwrap(),"type {code:05X}");
            assert_eq!(result.metadata.font,authored.metadata.font);
        }
        let result=search_style(Kind::Line,0x10107,&authored,true);
        assert!(matches!(result.day,Surface::Pattern(ref p) if (p.width,p.height)==(2,2)));
        let ico=original(Surface::Icon(b));
        let result=search_style(Kind::Point,0x2f08,&ico,true);
        assert!(matches!(result.day,Surface::Icon(ref p) if (p.width,p.height)==(14,14)));
    }
    #[test]
    fn halos() {
        assert_eq!(text_halo(Rgb(0,0,0)),Rgb(255,255,255));
        assert_eq!(text_halo(Rgb(240,240,240)),Rgb(38,38,38));
    }
}
