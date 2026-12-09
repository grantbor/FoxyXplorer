//! Built-in Foxy Search palette and symbols. Standard type meanings follow
//! the cGPSmapper tables and mkgmap's default style. Family-specific symbols
//! are separate: a custom type is not a universal Garmin semantic code.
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
        0x4c => (8, Rgb(137,184,192)),
        0x51 => (8, WETLAND),
        0x3c..=0x44 | 0x46..=0x49 => (9, Rgb(151,200,222)),
        0x4d => (9, Rgb(213,233,238)),
        0x13 => (10, Rgb(174,158,143)),
        _ => return None,
    })
}

// Only the confirmed family gets these additional area types. The palette
// is shared with the TYP-based profile; unknown types keep their fallback.
fn liza_polygon(code: u32) -> Option<(u16, Rgb)> {
    Some(match code {
        0x10100 => (6, PINE), // pine forest in the supplied map
        0x10101 => (6, Rgb(188,214,177)),
        0x53..=0x55 => (3, SEARCH_BACKGROUND), // transparent geographic outlines in LIZAALER.TYP
        0x21 | 0x10c02 | 0x10f00 => (6, Rgb(220,230,197)),
        0x10102 | 0x10909 | 0x10f03 | 0x10f10 => (7, Rgb(210,205,202)),
        0x10f01 => (8, Rgb(137,184,192)), // reeds
        0x40 | 0x10f02 => (9, Rgb(151,200,222)), // intermittent water
        0x10c06 | 0x10f12 | 0x10f13 => (5, Rgb(234,216,181)),
        0x10f14..=0x10f17 => (6, Rgb(205,186,153)),
        _ => return None,
    })
}

fn polygon_info(code: u32, liza: bool) -> Option<(u16, Rgb)> {
    if liza { liza_polygon(code).or_else(|| polygon(code)) } else { polygon(code) }
}

pub(crate) fn polygon_color(code: u32, liza: bool) -> Option<Rgb> {
    polygon_info(code,liza).map(|(_, color)| color)
}

pub(crate) fn polygon_order(code: u32, liza: bool) -> u16 {
    polygon_info(code,liza).map_or(1, |(order, _)| order)
}

pub(crate) const WETLAND: Rgb = Rgb(196,220,217);
pub(crate) const PINE: Rgb = Rgb(180,209,171);
pub(crate) const RELIEF: Rgb = Rgb(158,105,82);

// Two-color, opaque area tiles: sparse blue-green strokes for marshes,
// small tree silhouettes for pine forest. Both are distinct from solid water.
fn area_pattern(base: Rgb, ink: Rgb, rows: &[&str]) -> Surface {
    Surface::Pattern(Bitmap { width:rows[0].len() as u8, height:rows.len() as u8,
        pixels:rows.iter().flat_map(|row| row.bytes().map(move |b| rgba(if b==b'#' {ink} else {base}))).collect() })
}
fn wetland() -> Surface {
    area_pattern(WETLAND,Rgb(121,160,157),&[
        "###.........", "............", "......###...", "............",
        "...###......", "............", ".........###", "............",
    ])
}
fn pine() -> Surface {
    area_pattern(PINE,Rgb(105,143,96),&[
        "...#............", "..###...........", "...#............", ".#####..........",
        "...#............", "................", "...........#....", "..........###...",
        "...........#....", ".........#####..", "...........#....", "................",
    ])
}
fn deciduous() -> Surface {
    area_pattern(Rgb(188,214,177),Rgb(119,153,108),&[
        "................", "...##...........", "..####..........", "..####..........",
        "...##...........", "...##...........", "................", "...........##...",
        "..........####..", "..........####..", "...........##...", "...........##...",
    ])
}
fn polygon_surface(code: u32, liza: bool) -> Option<Surface> {
    if code==0x51 { return Some(wetland()); }
    if liza {
        match code {
            0x10100 => return Some(pine()),
            0x10101 => return Some(deciduous()),
            // These are not land-cover polygons in the supplied TYP. Their
            // area must not obscure the actual underlying terrain.
            0x53..=0x55 => return Some(Surface::Pattern(Bitmap{width:1,height:1,pixels:vec![[0;4]]})),
            _ => {},
        }
    }
    polygon_info(code,liza).map(|(_, color)|Surface::Solid(color))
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
        0x06 | 0x0c | 0x0d => road(Rgb(255,253,245),2,4),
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

// A center line with short perpendicular hachures on its right side,
// matching the corrected LizaAlert cliff symbol in the Foxy profile.
fn hachures() -> Surface {
    let (w,h)=(8usize,5usize);
    let mut pixels=vec![[0;4];w*h];
    for x in 0..w {
        pixels[2*w+x]=rgba(RELIEF);
        if x==1 || x==5 {
            for y in 3..h { pixels[y*w+x]=rgba(RELIEF); }
        }
    }
    Surface::Pattern(Bitmap{width:w as u8,height:h as u8,pixels})
}
fn rail_bank(lower: bool) -> Surface {
    let (w,h)=(8usize,9usize);
    let mut pixels=vec![[0;4];w*h];
    let (base,tip)=if lower {(7,8)} else {(1,0)};
    for x in 0..w {
        pixels[base*w+x]=rgba(RELIEF);
        if x==1 || x==5 { pixels[tip*w+x]=rgba(RELIEF); }
    }
    // Leave the central railway strip transparent when either bank is drawn.
    Surface::Pattern(Bitmap{width:w as u8,height:h as u8,pixels})
}
fn liza_line(code: u32) -> Option<Surface> {
    Some(match code {
        // Match the corrected TYP cliff's side on the directed geometry.
        // No elevation or slope inference is attempted here.
        0x11507 => hachures(), // cliff / steep bank
        0x11506 => { // culvert, not a cliff (verified TYP description)
            Surface::Pattern(Bitmap {width:8,height:5,pixels:(0..40).map(|i| {
                if i/8==2 || ((i%8==1 || i%8==6) && (1..=3).contains(&(i/8))) {
                    rgba(Rgb(112,142,153))
                } else { [0;4] }
            }).collect()})
        },
        0x10107 => rail_bank(false),
        0x10108 => rail_bank(true),
        0x10f05 | 0x10f13 => railway(),
        // 0x0b is abandoned railway in this family, not a road.
        0x0b => Surface::Pattern(Bitmap {width:12,height:3,pixels:(0..36).map(|i| {
            if i%12<8 && (i/12==1 || i%12==1 || i%12==6) { rgba(Rgb(139,122,107)) } else {[0;4]}
        }).collect()}),
        0x05 => dashed(Rgb(154,133,117),6,3), // unknown road surface
        // Road/path classes already identified by the existing Liza LOD policy.
        0x0e | 0x10 | 0x12 | 0x13 => dashed(Rgb(132,115,91),5,3),
        0x11 => road(Rgb(239,217,169),3,5),
        0x10f16 => road(Rgb(255,253,245),4,6), // bridge
        0x10f18 => road(Rgb(255,253,245),2,4), // foot bridge
        0x10f19 => dashed(Rgb(160,129,167),4,3), // road under repair
        0x11501..=0x11505 | 0x11509 => dashed(Rgb(104,95,79),4,3),
        0x1001e | 0x1001f | 0x10f1d | 0x11508 => stroke(Rgb(87,151,188),1),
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
    let bus=[".#######.","##+++++##","#+++++++#","#+#####+#","#+#####+#","#+++++++#","##+++++##",".##...##.",".##...##."];
    let train=["..#####..",".##+++##.",".#+++++#.",".#+++++#.",".#+++++#.",".##+++##.","..#####..","...#.#...","..##.##.."];

    Some(match code {
        0x0100..=0x0b00 if code & 0xff == 0 => symbol(SEARCH_TEXT,&dot),
        0x3002 | 0x6408 => symbol(Rgb(163,64,61),&cross),
        0x3001 | 0x3008 => symbol(Rgb(163,64,61),&square),
        0x5000 | 0x6414 | 0x6500..=0x6513 | 0x6603 => symbol(Rgb(67,125,164),&diamond),
        0x2f01 | 0x2f16 => symbol(Rgb(128,99,63),&square),
        0x2f08 => symbol(Rgb(62,115,163),&bus),
        0x2f17 => symbol(Rgb(77,83,91),&train),
        0x2f04 => symbol(Rgb(90,107,132),&square),
        0x6400..=0x6416 | 0x6600..=0x6618 => symbol(Rgb(101,114,83),&diamond),
        0x2a00..=0x2f1f | 0x3000..=0x3009 => symbol(Rgb(127,114,101),&dot),
        _ => return None,
    })
}

fn liza_point(code: u32) -> Option<Surface> {
    Some(match code {
        // Original TYP contains tiny anchor/placeholder records as well as
        // real pictograms. They must not become oversized black squares.
        0x2c01 | 0x3302 | 0x11511 => symbol(SEARCH_TEXT,&["##","##"]),
        0x2c0b | 0x10601 => symbol(SEARCH_TEXT,&["#"]),
        // Meanings verified against the supplied LIZAALER.TYP descriptions.
        0x11603 => point(0x2f01)?, // fuel
        0x11604 => symbol(Rgb(101,114,83),&[
            "...#...","..#+#..","..#+#..",".#+++#.",".#+++#.","#+++++#","#######",
        ]), // triangulation point
        0x11605 => symbol(Rgb(132,112,94),&[
            "#.....#","##...##","##...##","##.#.##","#######","##...##","#######",
        ]), // ruins
        0x11701 => symbol(Rgb(111,88,68),&[
            "...#...","..###..","...#...","..###..",".#####.",".#+#.#.",".#+#.#.",".#####.","#######",
        ]), // church
        0x2b05 | 0x1151b => symbol(Rgb(67,125,164),&[
            ".#####.",".#+++#.",".#####.","..#.#..","..###..","..#.#..",".#...#.",".#...#.",
        ]), // water tower
        0x2b06 | 0x1151a => symbol(Rgb(132,112,94),&[
            "...##..","...##..","...##..","..###..","..#.#..","..#.#..",".##.##.","#######",
        ]), // chimney
        0x6400 => symbol(Rgb(118,87,68),&[
            "#.....#","##...##",".##.##.","..###..",".##.##.","##...##","#.....#",
        ]), // level crossing
        0x2f12 | 0x11705 => symbol(Rgb(62,115,163),&[
            "#######","##++++#","#+#+++#","#+##++#","#++##+#","#++++##","#######",
        ]), // emergency telephone
        0x11606 | 0x11607 => point(0x2f08)?,
        0x11601 => point(0x2f17)?,
        0x11017 | 0x1150f => symbol(Rgb(168,72,76),&[
            ".#######.","##+++++##","#+#+++#+#","#+##+##+#","#+##+##+#",
            "#+#+++#+#","#+#+++#+#","##+++++##",".#######.",
        ]),
        _ => return None,
    })
}

// Settlement marks and address anchors are not POI pictograms: enlarging
// them would blanket residential areas and obstruct ordinary labels.
pub(crate) fn settlement_point(code: u32) -> bool {
    (0x0100..=0x0b00).contains(&code) && code & 0xff == 0
}
fn point_anchor(code: u32, liza: bool) -> bool {
    settlement_point(code) || (liza && matches!(code,0x2c01 | 0x2c0b | 0x3302 | 0x10601 | 0x11511))
}

/// Nearest-neighbor resizing keeps the original palette and transparent
/// pixels. The longest side is set to the target, preserving proportions.
fn resize_icon(surface: &mut Surface, target: u8) {
    let Surface::Icon(b)=surface else {return;};
    let longest=b.width.max(b.height);
    if longest==0 || target==0 || longest==target {return;}
    let (w,h)=(usize::from(b.width),usize::from(b.height));
    if w==0 || h==0 || b.pixels.len()!=w*h {return;}
    let longest=usize::from(longest);
    let scaled=|n:usize| ((n*usize::from(target)+longest/2)/longest).max(1);
    let (nw,nh)=(scaled(w),scaled(h));
    let mut pixels=Vec::with_capacity(nw*nh);
    for y in 0..nh {for x in 0..nw {pixels.push(b.pixels[(y*h/nh)*w+x*w/nw]);}}
    *b=Bitmap{width:nw as u8,height:nh as u8,pixels};
}

// Minimum longest side used by the previous (13.1) Foxy style.
fn previous_symbol_target(code: u32, liza: bool) -> u8 {
    if point_anchor(code,liza) {return 0;}
    let source=if liza {liza_point(code).or_else(||point(code))} else {point(code)};
    match source {
        Some(Surface::Icon(b)) => b.width.max(b.height).saturating_mul(3),
        // An original TYP icon without a built-in counterpart keeps its
        // artwork, but is no smaller than our ordinary 15 px pictograms.
        _ => 15,
    }
}

pub(crate) fn resize_typ_icon(kind: Kind, code: u32, liza: bool, surface: &mut Surface) {
    if !matches!(kind,Kind::Point | Kind::IndexedPoint) || point_anchor(code,liza) {return;}
    if let Surface::Icon(b)=surface {
        // Previously a larger authored icon was never reduced. Halve its
        // actual previous displayed size, not just the built-in minimum.
        let target=b.width.max(b.height).max(previous_symbol_target(code,liza)).div_ceil(2);
        resize_icon(surface,target);
    }
}

pub(crate) fn built_in_surface(kind: Kind, code: u32, liza: bool) -> Option<Surface> {
    match kind {
        Kind::Polygon => polygon_surface(code,liza),
        Kind::Line => if liza { liza_line(code).or_else(||line(code)) } else {line(code)},
        Kind::Point | Kind::IndexedPoint => {
            let mut symbol=if liza {liza_point(code).or_else(||point(code))} else {point(code)}?;
            if !point_anchor(code,liza) {
                if let Surface::Icon(b)=&symbol {
                    let target=b.width.max(b.height).saturating_mul(3).div_ceil(2);
                    resize_icon(&mut symbol,target);
                }
            }
            Some(symbol)
        },
    }
}

// The application uses the Foxy profile. The diagnostic night profile also
// gets a dark variant rather than bright day polygons on a dark background.
fn night_color(c: Rgb, area: bool) -> Rgb {
    if c==SEARCH_BACKGROUND { return Rgb(48,48,48); }
    let channel=|v: u8| if area { 28+v/4 } else { 80+v/2 };
    Rgb(channel(c.0),channel(c.1),channel(c.2))
}
fn night_surface(day: &Surface, kind: Kind) -> Surface {
    let mut night=day.clone();
    match &mut night {
        Surface::Solid(c) => *c=night_color(*c,true),
        Surface::Stroke{color,casing,..} => {
            *color=night_color(*color,false);
            if let Some((c,_))=casing { *c=night_color(*c,true); }
        }
        Surface::Pattern(b) | Surface::Icon(b) => for p in &mut b.pixels {
            if p[3]!=0 { let Rgb(r,g,b)=night_color(Rgb(p[0],p[1],p[2]),kind==Kind::Polygon); *p=[r,g,b,p[3]]; }
        },
    }
    night
}

pub(crate) fn universal_style(kind: Kind, code: u32, liza: bool) -> Option<DecodedStyle> {
    let day=built_in_surface(kind,code,liza)?;
    let font=if kind==Kind::Polygon && matches!(code,0x4a | 0x4b) { FontStyle::Hidden } else { FontStyle::Default };
    Some(DecodedStyle { night:Some(night_surface(&day,kind)), day,
        metadata:StyleMetadata { descriptions:vec![], font, day_text:Some(SEARCH_TEXT), night_text:Some(Rgb(235,235,235)) },
        line_orientation:false })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standard_palette_and_unknown_types() {
        let style=|code|universal_style(Kind::Polygon,code,false).unwrap().day;
        assert_eq!(style(0x4b),Surface::Solid(SEARCH_BACKGROUND));
        assert_eq!(style(0x50),Surface::Solid(Rgb(188,214,177)));
        assert_eq!(style(0x40),Surface::Solid(Rgb(151,200,222))); // standard lake, not custom swamp
        assert_ne!(style(0x40),style(0x51));
        for (kind,code) in [(Kind::Polygon,0x10f01),(Kind::Line,0x11501),(Kind::Point,0x11601)] {
            assert!(universal_style(kind,code,false).is_none());
        }
    }
    #[test]
    fn restored_landmarks_are_distinct_and_family_scoped() {
        let get=|kind,code,liza|universal_style(kind,code,liza).unwrap().day;
        assert!(matches!(get(Kind::Polygon,0x51,false),Surface::Pattern(_)));
        assert_ne!(get(Kind::Polygon,0x51,false),get(Kind::Polygon,0x3f,false));
        assert!(matches!(get(Kind::Polygon,0x10100,true),Surface::Pattern(_)));
        assert!(universal_style(Kind::Polygon,0x10100,false).is_none());
        assert_ne!(get(Kind::Line,0x10107,true),get(Kind::Line,0x10108,true));
        for code in [0x10107,0x10108] {
            let Surface::Pattern(b)=get(Kind::Line,code,true) else {panic!("bank pattern")};
            let w=usize::from(b.width);
            assert!(b.pixels[3*w..6*w].iter().all(|p|p[3]==0));
        }
        assert_ne!(get(Kind::Point,0x11606,true),get(Kind::Point,0x11601,true));
        assert_ne!(get(Kind::Point,0x11017,true),get(Kind::Point,0x11606,true));
        for (kind,code) in [(Kind::Polygon,0x10100),(Kind::Polygon,0x51),
            (Kind::Line,0x11507),(Kind::Line,0x10107),(Kind::Line,0x10108),
            (Kind::Point,0x11606),(Kind::Point,0x11017),(Kind::Point,0x11601)] {
            let style=universal_style(kind,code,true).unwrap();
            for surface in [style.day,style.night.unwrap()] {
                let (Surface::Icon(b)|Surface::Pattern(b))=surface else {panic!("expected bitmap")};
                assert_eq!(b.pixels.len(),usize::from(b.width)*usize::from(b.height));
                assert!(b.pixels.windows(2).any(|p|p[0]!=p[1]));
            }
        }
    }
    #[test]
    fn poi_icons_are_half_previous_size_but_anchors_are_unchanged() {
        for (code,liza,expected) in [(0x2f08,false,14),(0x2f17,true,14),(0x11017,true,14),(0x1150f,true,14),
            (0x11601,true,14),(0x3002,true,11),(0x2f01,false,8),(0x0100,true,5),(0x2c01,true,2),
            (0x11701,true,14),(0x6400,true,11),(0x11604,true,11),(0x2c0b,true,1)] {
            let Surface::Icon(b)=built_in_surface(Kind::Point,code,liza).unwrap() else {panic!("point icon")};
            assert_eq!(b.width.max(b.height),expected);
            assert_eq!(b.pixels.len(),usize::from(b.width)*usize::from(b.height));
        }
        let mut b=Surface::Icon(Bitmap{width:2,height:1,pixels:vec![[1,2,3,255],[0;4]]});
        resize_icon(&mut b,6);
        let Surface::Icon(b)=b else {panic!()};
        assert_eq!((b.width,b.height),(6,3));
        assert_eq!(&b.pixels[..6],&[[1,2,3,255],[1,2,3,255],[1,2,3,255],[0;4],[0;4],[0;4]]);
    }
    #[test]
    fn authored_typ_icons_halve_actual_previous_size() {
        for (code,w,h,expected) in [
            (0x2f17,16,16,(14,14)), // previous 27 px minimum
            (0x11601,40,20,(20,10)), // original was already larger than minimum
            (0x2f01,10,5,(8,4)),
            (0x1ffff,32,16,(16,8)), // unknown authored POI
            (0x2c01,2,2,(2,2)), // address anchor unchanged
            (0x0500,5,5,(5,5)), // settlement anchor unchanged
        ] {
            let mut surface=Surface::Icon(Bitmap{width:w,height:h,pixels:vec![[1,2,3,255];usize::from(w)*usize::from(h)]});
            resize_typ_icon(Kind::Point,code,true,&mut surface);
            let Surface::Icon(b)=surface else {panic!("expected icon")};
            assert_eq!((b.width,b.height),expected,"type {code:05X}");
            assert_eq!(b.pixels.len(),usize::from(b.width)*usize::from(b.height));
        }
        // Downsampling retains transparent and colored areas.
        let mut surface=Surface::Icon(Bitmap{width:4,height:2,pixels:vec![
            [1,2,3,255],[1,2,3,255],[0;4],[0;4],
            [1,2,3,255],[1,2,3,255],[0;4],[0;4],
        ]});
        resize_icon(&mut surface,2);
        let Surface::Icon(b)=surface else {panic!()};
        assert_eq!((b.width,b.height),(2,1));
        assert_eq!(b.pixels,vec![[1,2,3,255],[0;4]]);
    }
    #[test]
    fn stripped_liza_cliff_has_teeth_on_one_side_only() {
        let style=universal_style(Kind::Line,0x11507,true).unwrap();
        for surface in [style.day,style.night.unwrap()] {
            let Surface::Pattern(b)=surface else {panic!("expected cliff pattern")};
            let w=usize::from(b.width);
            assert!(b.pixels[..2*w].iter().all(|p|p[3]==0));
            assert!(b.pixels[2*w..3*w].iter().all(|p|p[3]==255));
            for row in b.pixels[3*w..].chunks_exact(w) {
                assert_eq!(row.iter().filter(|p|p[3]!=0).count(),2);
            }
        }
    }
    #[test]
    fn original_typ_distinguishes_culverts_from_cliffs_and_rail_from_roads() {
        assert_ne!(built_in_surface(Kind::Line,0x11506,true),built_in_surface(Kind::Line,0x11507,true));
        assert!(matches!(built_in_surface(Kind::Line,0x0b,true),Some(Surface::Pattern(_))));
        assert!(matches!(built_in_surface(Kind::Polygon,0x55,true),Some(Surface::Pattern(b)) if b.pixels.iter().all(|p|p[3]==0)));
    }
    #[test]
    fn distinct_line_symbols_and_valid_bitmaps() {
        let s=|code|universal_style(Kind::Line,code,false).unwrap().day;
        assert_ne!(s(1),s(6)); assert_ne!(s(0x16),s(0x0a)); assert_ne!(s(0x14),s(0x29));
        for (kind,code) in [(Kind::Line,0x16),(Kind::Line,0x14),(Kind::Point,0x3002),(Kind::IndexedPoint,0x5000)] {
            let style=universal_style(kind,code,false).unwrap();
            for surface in [style.day,style.night.unwrap()] {
                let (Surface::Icon(b)|Surface::Pattern(b))=surface else {panic!("expected bitmap")};
                assert_eq!(b.pixels.len(),usize::from(b.width)*usize::from(b.height));
                assert!(b.pixels.iter().any(|p|p[3]==0));
                assert!(b.pixels.iter().any(|p|p[3]==255));
            }
        }
    }
}
