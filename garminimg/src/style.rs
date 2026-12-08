//! Foxy Search: a light, low-saturation search-map profile derived from TYP.
//! Keep the original symbol shapes, alpha, line widths and draw order. Exact
//! overrides for extended types are specific to the tested LizaAlert family;
//! other maps use a conservative color wash rather than assuming their meaning.
use crate::{DecodedStyle, Kind, Rgb, Surface};

pub const SEARCH_BACKGROUND: Rgb = Rgb(248, 246, 237);
pub const SEARCH_TEXT: Rgb = Rgb(48, 53, 49);

fn mix(a: Rgb, b: Rgb, weight: u16) -> Rgb {
    let c = |x: u8, y: u8| ((u16::from(x)*(100-weight)+u16::from(y)*weight+50)/100) as u8;
    Rgb(c(a.0,b.0),c(a.1,b.1),c(a.2,b.2))
}

// The extended codes are not a universal semantic vocabulary. These overrides
// were checked against the descriptions in LIZAALER.TYP (FID 777, PID 1).
fn polygon_target(code: u32) -> Option<Rgb> {
    Some(match code {
        0x4a|0x4b => SEARCH_BACKGROUND,
        0x01..=0x03|0x10 => Rgb(231,228,219),
        0x13 => Rgb(174,158,143),
        0x0c|0x0f|0x23|0x10102|0x10909|0x10f03|0x10f10 => Rgb(210,205,202),
        0x15..=0x17|0x50|0x10100|0x10101 => Rgb(188,214,177),
        0x18|0x19|0x21|0x4e|0x4f|0x10c02|0x10f00 => Rgb(220,230,197),
        0x1a => Rgb(192,208,184),
        0x32|0x3c|0x3e|0x3f|0x43|0x46 => Rgb(151,200,222),
        0x40|0x51|0x10f01|0x10f02 => Rgb(137,184,192),
        0x4d => Rgb(213,233,238),
        0x52|0x10c06|0x10f12|0x10f13 => Rgb(234,216,181),
        0x10f14|0x10f15|0x10f16|0x10f17 => Rgb(205,186,153),
        _ => return None,
    })
}

fn polygon_color(code: u32, original: Rgb, liza: bool, patterned: bool) -> Rgb {
    if liza {
        if let Some(target) = polygon_target(code) {
            // Preserve a difference between the two colors of a pattern, while
            // using exact colors for solid polygons.
            return if patterned { mix(target,original,28) } else { target };
        }
    }
    mix(original,SEARCH_BACKGROUND,57)
}

fn line_color(code: u32, original: Rgb, liza: bool) -> Rgb {
    let Rgb(r,g,b) = original;
    let low = r.min(g).min(b);
    let high = r.max(g).max(b);
    if liza {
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
    mix(original,Rgb(224,220,210),if high-low>45 {38} else {18})
}

/// Produce a light Foxy Search variant of an already decoded TYP style.
/// The original is never mutated. `liza_family` enables the tested map's
/// semantic palette; callers should opt in only for that family of maps.
pub fn search_style(kind: Kind, code: u32, original: &DecodedStyle, liza_family: bool) -> DecodedStyle {
    let mut result = original.clone();
    let surface = &mut result.day;
    match surface {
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
    }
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
        let Surface::Pattern(b)=search_style(Kind::Polygon,0x50,&s,true).day else {panic!()};
        assert_ne!(b.pixels[0][..3],b.pixels[1][..3]);
        assert_eq!(b.pixels.iter().map(|p|p[3]).collect::<Vec<_>>(),vec![255,128,0]);
        assert_eq!((b.width,b.height),(3,1));
    }
    #[test]
    fn roads_and_icons() {
        let s=original(Surface::Stroke{color:Rgb(255,202,0),width:3,casing:Some((Rgb(0,0,0),5))});
        let Surface::Stroke{color,width,casing}=search_style(Kind::Line,1,&s,true).day else {panic!()};
        assert_eq!(color,Rgb(231,199,139));assert_eq!(width,3);
        let (outer,outer_width)=casing.unwrap();assert_eq!(outer_width,5);assert_ne!(outer,color);
        let s=original(Surface::Icon(Bitmap{width:1,height:1,pixels:vec![[200,0,0,255]]}));
        let f=search_style(Kind::Point,0x2c00,&s,true);
        assert_eq!(s.day,f.day);assert_eq!(f.metadata.font,FontStyle::Hidden);
    }
    #[test]
    fn halos() {
        assert_eq!(text_halo(Rgb(0,0,0)),Rgb(255,255,255));
        assert_eq!(text_halo(Rgb(240,240,240)),Rgb(38,38,38));
    }
}
