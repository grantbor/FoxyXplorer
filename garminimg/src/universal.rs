//! Built-in Foxy Search styling for classic maps without an embedded TYP.
//! Standard type meanings follow the cGPSmapper type tables and mkgmap's
//! default style (resources/styles/default). Custom and extended codes are
//! deliberately not interpreted as LizaAlert types.
use crate::{Bitmap, DecodedStyle, FontStyle, Kind, Rgb, StyleMetadata, Surface, SEARCH_BACKGROUND, SEARCH_TEXT};

// The priority and color come from one table so geometry tiles and the SVG
// renderer cannot disagree about which areas cover one another.
fn polygon(code: u32) -> Option<(u16, Rgb)> {
    Some(match code {
        0x4a | 0x4b => (0, SEARCH_BACKGROUND), // coverage/background
        0x32 => (2, Rgb(151,200,222)), // sea, below land/islands
        0x53 => (3, SEARCH_BACKGROUND), // flat land / islands
        0x01..=0x03 | 0x10 => (4, Rgb(231,228,219)),
        0x04 => (4, Rgb(227,211,199)),
        0x14..=0x17 | 0x50 => (5, Rgb(188,214,177)),
        0x18 | 0x19 | 0x1e | 0x4e | 0x4f => (6, Rgb(220,230,197)),
        0x1a => (6, Rgb(192,208,184)),
        0x52 | 0x55 => (5, Rgb(234,216,181)),
        0x05..=0x08 | 0x0a..=0x0c | 0x0e | 0x0f | 0x23 => (7, Rgb(210,205,202)),
        0x4c | 0x51 => (8, Rgb(137,184,192)),
        0x3c..=0x44 | 0x46..=0x49 => (9, Rgb(151,200,222)),
        0x4d => (9, Rgb(213,233,238)),
        0x13 => (10, Rgb(174,158,143)),
        _ => return None,
    })
}

pub(crate) fn polygon_order(code: u32) -> u16 {
    polygon(code).map_or(1, |(order, _)| order)
}

fn stroke(color: Rgb, width: u8) -> Surface {
    Surface::Stroke { color, width, casing: None }
}
fn road(color: Rgb, width: u8, outer: u8) -> Surface {
    Surface::Stroke { color, width, casing: Some((Rgb(153,137,113),outer)) }
}
fn rgba(Rgb(r,g,b): Rgb) -> [u8;4] { [r,g,b,255] }

fn dashed(color: Rgb, on: u8, off: u8) -> Surface {
    Surface::Pattern(Bitmap { width:on+off, height:1,
        pixels:(0..on+off).map(|x| if x<on {rgba(color)} else {[0;4]}).collect() })
}
fn railway() -> Surface {
    Surface::Pattern(Bitmap { width:8, height:3, pixels:(0..24).map(|i| {
        if i/8==1 || i%8<2 { rgba(Rgb(99,99,94)) } else { [0;4] }
    }).collect() })
}
fn line(code: u32) -> Option<Surface> {
    let water=Rgb(87,151,188);
    let contour=Rgb(170,139,104);
    let border=Rgb(160,129,167);
    Some(match code {
        0x01 | 0x0b => road(Rgb(231,199,139),5,7),
        0x02 => road(Rgb(231,199,139),4,6),
        0x03 | 0x04 => road(Rgb(239,217,169),3,5),
        0x05 | 0x08 | 0x09 => road(Rgb(247,237,211),2,4),
        0x06 | 0x0c => road(Rgb(255,253,245),2,4),
        0x07 => stroke(Rgb(151,139,119),2),
        0x0a => dashed(Rgb(143,111,76),6,2), // unpaved road
        0x14 => railway(),
        0x15 | 0x18 => stroke(water,1),
        0x16 => dashed(Rgb(118,101,77),3,3), // track/trail
        0x1a | 0x1b => dashed(water,6,3), // ferry
        0x1c..=0x1e => dashed(border,5,3),
        0x1f => stroke(water,2),
        0x20 | 0x21 => stroke(contour,1),
        0x22 => stroke(contour,2),
        0x23..=0x25 => stroke(Rgb(116,164,188),1), // depth contours
        0x26 => dashed(water,4,3),
        0x27 => stroke(Rgb(116,116,112),3),
        0x28 => dashed(Rgb(139,112,91),5,3), // pipeline
        0x29 => dashed(border,7,3), // power line
        _ => return None,
    })
}

// Compact symbols, with transparent corners. Never label an unknown code
// with a guessed object name. All text continues to come from LBL/NET.
fn symbol(color: Rgb, rows: &[&str]) -> Surface {
    let width=rows[0].len() as u8;
    Surface::Icon(Bitmap { width, height:rows.len() as u8,
        pixels:rows.iter().flat_map(|row| row.bytes().map(move |p| match p {
            b'#' => rgba(color), b'+' => rgba(SEARCH_BACKGROUND), _ => [0;4],
        })).collect() })
}
fn point(code: u32) -> Option<Surface> {
    let dot=[".###.","#####","#####","#####",".###."];
    let diamond=["..#..",".###.","#####",".###.","..#.."];
    let square=["#####","#+++#","#+++#","#+++#","#####"];
    let cross=["..###..","..#+#..","###+###","#+++++#","###+###","..#+#..","..###.."];
    Some(match code {
        0x0100..=0x0b00 if code & 0xff == 0 => symbol(SEARCH_TEXT,&dot),
        0x3002 | 0x6408 => symbol(Rgb(163,64,61),&cross),
        0x3001 | 0x3008 => symbol(Rgb(163,64,61),&square),
        0x5000 | 0x6414 | 0x6500..=0x6513 | 0x6603 => symbol(Rgb(67,125,164),&diamond),
        0x2f01 | 0x2f16 => symbol(Rgb(128,99,63),&square),
        0x2f08 | 0x2f17 | 0x2f04 => symbol(Rgb(90,107,132),&square),
        0x6400..=0x6416 | 0x6600..=0x6618 => symbol(Rgb(101,114,83),&diamond),
        0x2a00..=0x2f1f | 0x3000..=0x3009 => symbol(Rgb(127,114,101),&dot),
        _ => return None,
    })
}

// The application uses the Foxy profile. The diagnostic night profile also
// gets a dark variant rather than bright day polygons on a dark background.
fn night_color(c: Rgb, area: bool) -> Rgb {
    if c==SEARCH_BACKGROUND { return Rgb(48,48,48); }
    let channel=|v: u8| if area { 28+v/4 } else { 80+v/2 };
    Rgb(channel(c.0),channel(c.1),channel(c.2))
}
fn night_surface(day: &Surface) -> Surface {
    let mut night=day.clone();
    match &mut night {
        Surface::Solid(c) => *c=night_color(*c,true),
        Surface::Stroke{color,casing,..} => {
            *color=night_color(*color,false);
            if let Some((c,_))=casing { *c=night_color(*c,true); }
        }
        Surface::Pattern(b) | Surface::Icon(b) => for p in &mut b.pixels {
            if p[3]!=0 { let Rgb(r,g,b)=night_color(Rgb(p[0],p[1],p[2]),false); *p=[r,g,b,p[3]]; }
        },
    }
    night
}

pub(crate) fn universal_style(kind: Kind, code: u32) -> Option<DecodedStyle> {
    let day=match kind {
        Kind::Polygon => Surface::Solid(polygon(code)?.1),
        Kind::Line => line(code)?,
        Kind::Point | Kind::IndexedPoint => point(code)?,
    };
    let font=if kind==Kind::Polygon && matches!(code,0x4a | 0x4b) { FontStyle::Hidden } else { FontStyle::Default };
    Some(DecodedStyle { night:Some(night_surface(&day)), day,
        metadata:StyleMetadata { descriptions:vec![], font, day_text:Some(SEARCH_TEXT), night_text:Some(Rgb(235,235,235)) },
        line_orientation:false })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_palette_and_unknown_types() {
        let style=|code|universal_style(Kind::Polygon,code).unwrap().day;
        assert_eq!(style(0x4b),Surface::Solid(SEARCH_BACKGROUND));
        assert_eq!(style(0x50),Surface::Solid(Rgb(188,214,177)));
        assert_eq!(style(0x40),Surface::Solid(Rgb(151,200,222))); // standard lake, not custom swamp
        assert_ne!(style(0x40),style(0x51));
        for (kind,code) in [(Kind::Polygon,0x10f01),(Kind::Line,0x11501),(Kind::Point,0x11601)] {
            assert!(universal_style(kind,code).is_none());
        }
    }
    #[test]
    fn distinct_line_symbols_and_valid_bitmaps() {
        let s=|code|universal_style(Kind::Line,code).unwrap().day;
        assert_ne!(s(1),s(6)); assert_ne!(s(0x16),s(0x0a)); assert_ne!(s(0x14),s(0x29));
        for (kind,code) in [(Kind::Line,0x16),(Kind::Line,0x14),(Kind::Point,0x3002),(Kind::IndexedPoint,0x5000)] {
            let style=universal_style(kind,code).unwrap();
            for surface in [style.day,style.night.unwrap()] {
                let (Surface::Icon(b)|Surface::Pattern(b))=surface else {panic!("expected bitmap")};
                assert_eq!(b.pixels.len(),usize::from(b.width)*usize::from(b.height));
                assert!(b.pixels.iter().any(|p|p[3]==0));
                assert!(b.pixels.iter().any(|p|p[3]==255));
            }
        }
    }
}
