//! Shared Web Mercator scene preparation and diagnostic SVG renderer.
//! Coordinates and symbol sizes are in viewport units.
use crate::{Bitmap, Coord, DecodedStyle, ExtendedRgn, Feature, FontStyle, Img, Kind, Labels, Rgb, Surface, Tre, Typ, SEARCH_BACKGROUND, SEARCH_TEXT, degrees, display_label, search_style, text_halo};
use crate::universal::{polygon_order, settlement_point, universal_style};
use std::{collections::{BTreeMap, BTreeSet}, io::{self, Write}, path::Path, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};

const MAX_LAT: f64 = 85.0511287798066;
// Match the projected metres/logical pixel shown in Foxy's diagnostics.
const MERCATOR_RADIUS: f64 = 6_378_137.0;
const MINOR_ROADS_MAX_SCALE: f64 = 15.0;
const STATIONS_MAX_SCALE: f64 = 10.30;
const MAX_FEATURES: usize = 100_000;
const MAX_VERTICES: usize = 2_000_000;
// Bound repeated long labels independently of geometry. A corrupt file can
// otherwise refer to the same 64 KiB string from every point.
const MAX_NAME_BYTES: usize = 16 * 1024 * 1024;
/// Maximum raster/SVG side, including the interactive pan reserve.
pub const MAX_RENDER_SIDE: u32 = 2560;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile { Day, Night, Foxy }
impl Profile {
    fn night(self)->bool { self==Self::Night }
    fn foxy(self)->bool { self==Self::Foxy }
    fn background(self)->Rgb { match self {Self::Day=>Rgb(255,255,230),Self::Night=>Rgb(48,48,48),Self::Foxy=>SEARCH_BACKGROUND} }
}
// Numeric building/address labels should not displace named roads and places.
fn address_like(i:&Item)->bool {
    i.key.0!=1 && i.name.chars().next().is_some_and(|c|c.is_ascii_digit())
        && i.name.chars().count()<=12
        && i.name.chars().filter(|c|c.is_alphabetic()).count()<=3
}
fn label_rank(i:&Item)->u8 {
    if address_like(i) {0} else {match i.key.0 {1=>3,2=>2,_=>1}}
}
// Settlement polygons are often split into dozens of RGN pieces. Only
// deduplicate their names and corresponding settlement points, never roads,
// house numbers, bodies of water or ordinary POIs.
fn settlement_label(key: Key) -> bool {
    (key.0==0 && matches!(key.1,0x01..=0x03)) || (key.0==2 && settlement_point(key.1))
}
pub type XY = (f64, f64);
/// (0 = polygon, 1 = line, 2 = point; original Garmin type code).
pub type Key = (u8, u32);
fn key(kind: Kind, code: u32) -> Key {
    (match kind { Kind::Polygon => 0, Kind::Line => 1, _ => 2 }, code)
}
fn error(msg: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidInput, msg) }
fn check_cancelled(cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted,"Garmin job cancelled"));
    }
    Ok(())
}
fn reserve_name_bytes(total: &mut usize, bytes: usize) -> io::Result<()> {
    let next=total.checked_add(bytes).filter(|&n|n<=MAX_NAME_BYTES)
        .ok_or_else(||error("Garmin scene label byte limit exceeded; choose a smaller area"))?;
    *total=next;
    Ok(())
}
fn merc(lat: f64) -> f64 { lat.clamp(-MAX_LAT, MAX_LAT).to_radians().tan().asinh() }
pub struct View { west: f64, south: f64, east: f64, north: f64, scale: f64, width: f64, height: f64, fine_lod: bool, road_detail: bool, feature_tooltips: Option<bool> }
impl View {
    pub fn new(west: f64, south: f64, east: f64, north: f64, max_side: f64) -> io::Result<Self> {
        if !(-180.0..=180.0).contains(&west) || !(-180.0..=180.0).contains(&east)
            || !(-MAX_LAT..=MAX_LAT).contains(&south) || !(-MAX_LAT..=MAX_LAT).contains(&north)
            || west >= east || south >= north { return Err(error("invalid local Web Mercator bounds")); }
        let dx = (east-west).to_radians(); let dy = merc(north)-merc(south);
        if !max_side.is_finite() || !(1.0..=f64::from(MAX_RENDER_SIDE)).contains(&max_side) { return Err(error("invalid render size")); }
        let scale = max_side/dx.max(dy);
        let (width,height) = (dx*scale,dy*scale);
        if !scale.is_finite() || width.min(height)<1.0 { return Err(error("view aspect ratio too extreme")); }
        Ok(Self { west,south,east,north,scale,width,height,fine_lod:false,road_detail:true,feature_tooltips:None })
    }
    /// Use the previous, conservative automatic LOD policy for comparison.
    /// Explicit diagnostic levels are unaffected.
    pub fn with_fine_lod(mut self, enabled: bool) -> Self {
        self.fine_lod = enabled;
        self
    }
    /// Enable the supplemental LizaAlert road level in automatic Foxy mode.
    pub fn with_road_detail(mut self, enabled: bool) -> Self {
        self.road_detail=enabled; self
    }
    /// Move selected labels to hover in the interactive map.
    /// Extended road, transport and address codes are family-specific.
    pub fn with_feature_tooltips(mut self, liza: bool) -> Self {
        self.feature_tooltips=Some(liza); self
    }
    fn project(&self, c: Coord) -> XY {
        ((c.longitude()-self.west).to_radians()*self.scale, (merc(self.north)-merc(c.latitude()))*self.scale)
    }
    fn intersects(&self,w:f64,s:f64,e:f64,n:f64)->bool {
        w<=self.east && e>=self.west && s<=self.north && n>=self.south
    }
    fn visible(&self,(x,y):XY)->bool { x>=0.0 && y>=0.0 && x<=self.width && y<=self.height }
}
fn feature_intersects(v:&View,f:&Feature)->bool {
    let (mut w,mut s,mut e,mut n)=(f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY);
    for c in &f.vertices { w=w.min(c.longitude()); e=e.max(c.longitude()); s=s.min(c.latitude()); n=n.max(c.latitude()); }
    v.intersects(w,s,e,n)
}
fn valid(f:&Feature)->bool {
    if f.vertices.iter().any(|c| !(-180.0..=180.0).contains(&c.longitude()) || !(-MAX_LAT..=MAX_LAT).contains(&c.latitude())) {return false;}
    match f.kind {
        Kind::Point|Kind::IndexedPoint=>!f.vertices.is_empty(),
        Kind::Line=>f.vertices.len()>=2,
        Kind::Polygon=>{
            let Some(a)=f.vertices.first() else{return false;};
            let Some(b)=f.vertices.iter().find(|c|*c!=a) else{return false;};
            f.vertices.iter().any(|c|c!=a && c!=b)
        }
    }
}
#[derive(Debug)]
pub struct Item { pub key: Key, pub xy: Vec<XY>, pub name: String }
fn color(Rgb(r,g,b):Rgb)->String {format!("#{r:02x}{g:02x}{b:02x}")}
fn xml(s:&str)->String {
    let mut out=String::new();
    for c in s.chars() { match c {
        '&'=>out.push_str("&amp;"), '<'=>out.push_str("&lt;"), '>'=>out.push_str("&gt;"),
        '"'=>out.push_str("&quot;"), '\''=>out.push_str("&apos;"),
        c if c.is_control() || matches!(c,'\u{fffe}'|'\u{ffff}')=>out.push(' '), c=>out.push(c),
    }} out
}
/// A label accepted by the shared collision/layout pass. Its baseline and
/// anchor are in viewport units; its appearance is independent of position.
#[derive(Debug, Clone)]
pub struct PlacedLabel {
    pub name: String,
    pub x: f64,
    pub baseline: f64,
    pub size: u8,
    pub color: Rgb,
    pub halo: Rgb,
}
impl PlacedLabel {
    /// The same text element is used for the diagnostic SVG and cached sprites.
    pub fn write_svg_at(&self, out: &mut impl Write, x: f64, baseline: f64) -> io::Result<()> {
        writeln!(out,"<text x=\"{x:.3}\" y=\"{baseline:.3}\" text-anchor=\"middle\" font-family=\"sans-serif\" font-size=\"{}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"2\" stroke-linejoin=\"round\" paint-order=\"stroke\">{}</text>",self.size,color(self.color),color(self.halo),xml(&self.name))
    }
}
fn id((kind,code):Key)->String { format!("s{kind}_{code:x}") }
fn surface(s:&DecodedStyle,night:bool)->&Surface { if night {s.night.as_ref().unwrap_or(&s.day)} else {&s.day} }
fn bitmap(out:&mut impl Write,b:&Bitmap)->io::Result<()> {
    let (w,h)=(usize::from(b.width),usize::from(b.height));
    for y in 0..h {
        let mut x=0;
        while x<w {
            let p=b.pixels[y*w+x]; let mut end=x+1;
            while end<w && b.pixels[y*w+end]==p {end+=1;}
            if p[3]!=0 {writeln!(out,"<rect x=\"{x}\" y=\"{}\" width=\"{}\" height=\"1\" fill=\"{}\" fill-opacity=\"{:.5}\"/>",y,end-x,color(Rgb(p[0],p[1],p[2])),f64::from(p[3])/255.0)?;}
            x=end;
        }
    } Ok(())
}
fn defs(out:&mut impl Write,styles:&BTreeMap<Key,DecodedStyle>,night:bool,view:&View)->io::Result<()> {
    writeln!(out,"<defs><clipPath id=\"view\"><rect width=\"{:.6}\" height=\"{:.6}\"/></clipPath>",view.width,view.height)?;
    for (&k,s) in styles {
        let id=id(k);
        match surface(s,night) {
            Surface::Pattern(b)=>{
                let y=if k.0==1 {-f64::from(b.height)/2.0} else {0.0};
                // Pattern contents are relative to the tile origin.
                writeln!(out,"<pattern id=\"{id}\" patternUnits=\"userSpaceOnUse\" x=\"0\" y=\"{y}\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">",b.width,b.height,b.width,b.height)?;
                bitmap(out,b)?; writeln!(out,"</pattern>")?;
            },
            Surface::Icon(b)=>{writeln!(out,"<g id=\"{id}\">")?;bitmap(out,b)?;writeln!(out,"</g>")?;},
            _=>{},
        }
    } writeln!(out,"</defs>")
}
fn path(out:&mut impl Write,xy:&[XY],close:bool)->io::Result<()> {
    for (i,(x,y)) in xy.iter().enumerate() {write!(out,"{}{x:.3} {y:.3}",if i==0 {"M"} else {" L"})?;}
    if close {write!(out," Z")?;} Ok(())
}
fn stroke(out:&mut impl Write,item:&Item,c:Rgb,w:f64)->io::Result<()> {
    if w==0.0 {return Ok(());}
    write!(out,"<path fill=\"none\" stroke=\"{}\" stroke-width=\"{w}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"",color(c))?;
    path(out,&item.xy,false)?;writeln!(out,"\"/>")
}
// Liang-Barsky clipping, to avoid large offscreen strip rectangles and find visible labels.
pub fn clip(a:XY,b:XY,w:f64,h:f64,pad:f64)->Option<(f64,f64)> {
    let (dx,dy)=(b.0-a.0,b.1-a.1); let (mut lo,mut hi)=(0.0_f64,1.0_f64);
    for (p,q) in [(-dx,a.0+pad),(dx,w+pad-a.0),(-dy,a.1+pad),(dy,h+pad-a.1)] {
        if p==0.0 {if q<0.0{return None;}} else {
            let r=q/p; if p<0.0 {lo=lo.max(r);} else {hi=hi.min(r);}
            if lo>hi{return None;}
        }
    } Some((lo,hi))
}
fn patterned_line(out:&mut impl Write,item:&Item,b:&Bitmap,v:&View)->io::Result<()> {
    let h=f64::from(b.height); let w=f64::from(b.width); let mut phase=0.0;
    let id=id(item.key);
    for p in item.xy.windows(2) {
        let (a,z)=(p[0],p[1]); let (dx,dy)=(z.0-a.0,z.1-a.1); let len=dx.hypot(dy);
        if len==0.0 {continue;}
        if let Some((lo,hi))=clip(a,z,v.width,v.height,h) {
            let start=lo*len; let length=(hi-lo)*len;
            let x=(phase+start).rem_euclid(w); let angle=dy.atan2(dx).to_degrees();
            // Along-line phase is continuous across vertices, even offscreen.
            // Segment strips have butt ends; joins are an approximation.
            writeln!(out,"<g transform=\"translate({:.3} {:.3}) rotate({angle:.5}) translate({:.3} 0)\"><rect x=\"{x:.3}\" y=\"{}\" width=\"{length:.3}\" height=\"{h}\" fill=\"url(#{id})\"/></g>",a.0+dx*lo,a.1+dy*lo,-x,-h/2.0)?;
        }
        phase=(phase+len).rem_euclid(w);
    } Ok(())
}
fn line_width(s:Option<&Surface>)->u8 {match s {Some(Surface::Stroke{width,casing,..})=>casing.map_or(*width,|(_,w)|w),Some(Surface::Pattern(b))=>b.height,_=>1}}
fn anchor(i:&Item,v:&View)->Option<XY> {
    match i.key.0 {
        2=>v.visible(i.xy[0]).then_some(i.xy[0]),
        1=>{
            let mut best=0.0;let mut pos=None;
            for p in i.xy.windows(2) {if let Some((a,b))=clip(p[0],p[1],v.width,v.height,0.0) {
                let (dx,dy)=(p[1].0-p[0].0,p[1].1-p[0].1);let len=dx.hypot(dy)*(b-a);
                if len>best {best=len;pos=Some((p[0].0+dx*(a+b)/2.0,p[0].1+dy*(a+b)/2.0));}
            }} pos
        },
        _=>{
            let (mut w,mut e,mut s,mut n)=(f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY,f64::INFINITY);
            for &(x,y) in &i.xy {w=w.min(x);e=e.max(x);s=s.max(y);n=n.min(y);}
            let p=((w.max(0.0)+e.min(v.width))/2.0,(n.max(0.0)+s.min(v.height))/2.0);
            // Do not place a bounding-box center outside a concave polygon.
            let mut inside=false;
            for (a,b) in i.xy.iter().zip(i.xy.iter().cycle().skip(1)) {
                if (a.1>p.1)!=(b.1>p.1) && p.0<(b.0-a.0)*(p.1-a.1)/(b.1-a.1)+a.0 {inside=!inside;}
            } (inside && v.visible(p)).then_some(p)
        },
    }
}
struct Occupancy { cols:usize, rows:usize, cells:Vec<bool> }
impl Occupancy {
    fn new(v:&View)->Self {let cols=(v.width/4.0).ceil() as usize;let rows=(v.height/4.0).ceil() as usize;Self{cols,rows,cells:vec![false;cols*rows]}}
    fn bounds(&self,x:f64,y:f64,w:f64,h:f64)->Option<(usize,usize,usize,usize)> {
        if x<0.0||y<0.0||x+w>self.cols as f64*4.0||y+h>self.rows as f64*4.0{return None;}
        Some(((x/4.0).floor() as usize,(y/4.0).floor() as usize,((x+w)/4.0).ceil() as usize,((y+h)/4.0).ceil() as usize))
    }
    fn claim(&mut self,x:f64,y:f64,w:f64,h:f64)->bool {
        let Some((a,b,c,d))=self.bounds(x,y,w,h) else{return false;};
        for row in b..d {if self.cells[row*self.cols+a..row*self.cols+c].iter().any(|v|*v){return false;}}
        for row in b..d {self.cells[row*self.cols+a..row*self.cols+c].fill(true);} true
    }
    fn reserve(&mut self,v:&View,x:f64,y:f64,w:f64,h:f64) {
        let a=x.max(0.0);let b=y.max(0.0);let c=(x+w).min(v.width);let d=(y+h).min(v.height);
        if c<=a||d<=b{return;}
        if let Some((a,b,c,d))=self.bounds(a,b,c-a,d-b) {for row in b..d {self.cells[row*self.cols+a..row*self.cols+c].fill(true);}}
    }
}
fn sort_items(items:&mut [Item],styles:&BTreeMap<Key,DecodedStyle>,typ:Option<&Typ>,profile:Profile,stripped_liza:bool) {
    let get=|k:Key| styles.get(&k).map(|s|surface(s,profile.night()));
    // Stable order also matters for separately rasterized geometry tiles.
    items.sort_by_key(|i| (i.key.0,match i.key.0 {0 if i.key.1==0x4a=>0,0=>match typ {Some(t)=>1+u32::from(*t.draw_order.get(&i.key.1).unwrap_or(&0)),None=>u32::from(polygon_order(i.key.1,stripped_liza))},1=>u32::from(line_width(get(i.key))),_=>0},i.key.1));
}
fn render(out:&mut impl Write,items:&mut [Item],styles:&BTreeMap<Key,DecodedStyle>,typ:Option<&Typ>,v:&View,profile:Profile,geometry:bool,stripped_liza:bool)->io::Result<Vec<PlacedLabel>> {
    let night=profile.night();
    let get=|k:Key| styles.get(&k).map(|s|surface(s,night));
    sort_items(items,styles,typ,profile,stripped_liza);
    let bg=color(profile.background());
    writeln!(out,"<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{:.6}\" height=\"{:.6}\" viewBox=\"0 0 {:.6} {:.6}\">",v.width,v.height,v.width,v.height)?;
    if geometry {
        defs(out,styles,night,v)?;
        writeln!(out,"<g clip-path=\"url(#view)\"><rect width=\"100%\" height=\"100%\" fill=\"{bg}\"/>")?;
        for i in items.iter().filter(|i|i.key.0==0) {
            let fill=match get(i.key) {Some(Surface::Solid(c))=>color(*c),Some(Surface::Pattern(_))=>format!("url(#{})",id(i.key)),_ if i.key.1==0x4a=>bg.clone(),_=>if night {"#454545".into()} else if profile.foxy() {"#eae6dc".into()} else {"#e6e1d7".into()}};
            write!(out,"<path fill=\"{fill}\" fill-rule=\"evenodd\" d=\"")?;path(out,&i.xy,true)?;writeln!(out,"\"/>")?;
        }
        // Draw casings then interiors per type; road junctions within a type remain continuous.
        let lines:Vec<_>=items.iter().filter(|i|i.key.0==1).collect();
        for group in lines.chunk_by(|a,b|a.key==b.key) {
            let s=get(group[0].key);
            if let Some(Surface::Stroke{casing:Some((c,w)),..})=s {for i in group {stroke(out,i,*c,f64::from(*w))?;}}
            for i in group {match s {
                Some(Surface::Stroke{color,width,..})=>stroke(out,i,*color,f64::from(*width))?,
                Some(Surface::Pattern(b))=>patterned_line(out,i,b,v)?,
                _=>stroke(out,i,if night{Rgb(160,160,160)}else{Rgb(130,125,115)},1.0)?,
            }}
        }
    }
    let mut occupied=Occupancy::new(v);
    for i in items.iter().filter(|i|i.key.0==2) {
        let (x,y)=i.xy[0];
        match get(i.key) {
            Some(Surface::Icon(b))=>{
                let (w,h)=(f64::from(b.width),f64::from(b.height));
                if geometry { writeln!(out,"<use xlink:href=\"#{}\" x=\"{:.3}\" y=\"{:.3}\"/>",id(i.key),x-w/2.0,y-h/2.0)?; }
                occupied.reserve(v,x-w/2.0,y-h/2.0,w,h);
            },
            _=>{if geometry { writeln!(out,"<circle cx=\"{x:.3}\" cy=\"{y:.3}\" r=\"2\" fill=\"#888888\"/>")?; } occupied.reserve(v,x-2.0,y-2.0,4.0,4.0);},
        }
    }
    // Original profile: point labels first. Foxy: named roads and places
    // precede numeric addresses; larger fonts win within a class.
    let mut labels:Vec<_>=items.iter().filter(|i|!i.name.is_empty() &&
        !v.feature_tooltips.is_some_and(|liza| hide_label_for_tooltip(i,liza))).collect();
    let font=|k:Key| -> u8 {match styles.get(&k).map(|s|s.metadata.font).unwrap_or(FontStyle::Default) {FontStyle::Hidden=>0,FontStyle::Small=>16,FontStyle::Large=>21,_=>18}};
    if profile.foxy() {
        labels.sort_by_key(|i|(std::cmp::Reverse(label_rank(i)),std::cmp::Reverse(font(i.key))));
    } else {
        labels.sort_by_key(|i|(std::cmp::Reverse(i.key.0),std::cmp::Reverse(font(i.key))));
    }
    let mut placed=Vec::new();
    let mut settlements=BTreeSet::<String>::new();
    for i in labels {
        let settlement=if profile.foxy() && settlement_label(i.key) {
            Some(i.name.trim().to_lowercase())
        } else {None};
        // Do not merge two distinct, same-named villages represented by
        // separate point objects. Their duplicate area labels are suppressed.
        if i.key.0==0 && settlement.as_ref().is_some_and(|name|settlements.contains(name)) {continue;}
        let size=f64::from(font(i.key));if size==0.0{continue;}
        let Some((x,y))=anchor(i,v) else{continue;};
        // Conservative estimated width (not a font shaping engine).
        let w=i.name.chars().count() as f64*size*0.85+6.0;let h=size*1.4+4.0;
        let icon=match get(i.key){Some(Surface::Icon(b))=>f64::from(b.height)/2.0,_=>2.0};
        let top=if i.key.0==2 {y+icon+4.0} else {y-h/2.0};let left=x-w/2.0;
        if left<0.0||top<0.0||left+w>v.width||top+h>v.height||!occupied.claim(left,top,w,h){continue;}
        let c=styles.get(&i.key).and_then(|s|if night {s.metadata.night_text.or(s.metadata.day_text)} else{s.metadata.day_text}).unwrap_or(if night{Rgb(235,235,235)}else if profile.foxy(){SEARCH_TEXT}else{Rgb(35,35,35)});
        let halo=if night||profile.foxy(){text_halo(c)}else{profile.background()};
        let label=PlacedLabel{name:i.name.clone(),x,baseline:top+size+2.0,size:size as u8,color:c,halo};
        label.write_svg_at(out,label.x,label.baseline)?;
        placed.push(label);
        if let Some(name)=settlement {settlements.insert(name);}
    }
    if geometry { writeln!(out,"</g>")?; }
    writeln!(out,"</svg>")?;Ok(placed)
}
/// Reuse the parsed container and spatial indexes across viewport renders.
#[derive(Debug)]
pub struct MapRenderer {
    img: Img,
    sections: Vec<Tre>,
    typ: Option<Typ>,
    liza: bool,
    // Only the known no-TYP sample gets the family-specific palette. This
    // flag does not change the existing Liza LOD policy.
    stripped_liza: bool,
    osm: bool,
    bounds: [f64; 4],
}

#[derive(Debug)]
pub struct RenderedSvg {
    pub svg: Vec<u8>,
    pub features: usize,
    pub vertices: usize,
    pub skipped: usize,
    pub labels: usize,
    pub styles: usize,
    pub fallback: usize,
    pub fallback_types: Vec<(u8, u32)>,
    pub subdivisions: usize,
    pub collect_time: Duration,
    pub svg_time: Duration,
}

/// Prepared, ordered geometry and its transparent text-only SVG. The same
/// style and collision rules are used by the full SVG diagnostic renderer.
#[derive(Debug)]
pub struct Scene {
    pub items: Vec<Item>,
    pub styles: BTreeMap<Key, DecodedStyle>,
    pub width: f64,
    pub height: f64,
    pub text: RenderedSvg,
    pub placed_labels: Vec<PlacedLabel>,
}

// Choose the coarsest non-inherited level whose coordinate unit is not
// larger than 3.75 logical pixels at the center latitude (1.5 in fine mode).
// The previous 3-pixel threshold is advanced by one 1.25x Foxy zoom step.
// Coordinate precision is only a proxy for visual detail: use the map's
// authored levels rather than dropping individual search-related features.
// Garmin zoom conventions vary between map families.
fn select_level(tre: &Tre, explicit: Option<u8>, v: &View) -> Option<u8> {
    if let Some(level) = explicit {
        return tre.levels.iter().any(|l| l.number == level && !l.inherited).then_some(level);
    }
    let max_unit_pixels = if v.fine_lod { 1.5 } else { 3.75 };
    let target = max_unit_pixels * (1.0 / v.scale) * ((v.north + v.south) / 2.0).to_radians().cos();
    let mut levels = tre.levels.iter().filter(|l| !l.inherited).collect::<Vec<_>>();
    levels.sort_by_key(|l| l.bits);
    levels.iter().find(|l| std::f64::consts::TAU / (1_u64 << l.bits) as f64 <= target)
        .or_else(|| levels.last()).map(|l| l.number)
}

// The extended type codes below are specific to LIZAALER.TYP (FID 777,
// PID 1). Do not apply this policy to unrelated maps or explicit exports.
fn road_class(kind: Kind, code: u32) -> bool {
    kind == Kind::Line && matches!(code,
        0x01..=0x07 | 0x09..=0x0a | 0x0c..=0x0e | 0x10..=0x13 | 0x16 | 0x1b |
        0x10f16 | 0x10f18..=0x10f1a | 0x11501..=0x11505 | 0x11509)
}

/// Only road-like lines are moved to hover; names of rivers, contours,
/// polygons and points remain in the ordinary label pass.
pub fn road_label_class(key: Key, liza: bool) -> bool {
    key.0==1 && road_class(Kind::Line,key.1) && (liza || key.1<0x10000)
}

// Verified against LIZAALER.TYP (FID 777, PID 1): public transport,
// subway, both railway-station codes, and police. Keep the point icons;
// move their names to hover. Rail crossings and other safety POIs retain
// their normal labels.
fn poi_tooltip_class(key: Key, liza: bool) -> bool {
    key.0==2 && (matches!(key.1,0x2f08 | 0x2f17) ||
        (liza && matches!(key.1,0x11017 | 0x1150f | 0x11606 | 0x11607 | 0x11601 | 0x3001)))
}
fn house_number_class(key: Key, liza: bool) -> bool {
    liza && key==(2,0x2c01)
}
/// All named roads, selected POIs and house-number points can
/// be queried, including house numbers that remain permanently labelled.
pub fn tooltip_label_class(key: Key, liza: bool) -> bool {
    road_label_class(key,liza) || poi_tooltip_class(key,liza) || house_number_class(key,liza)
}
// Numeric anchors, not a count of physical buildings: an increment of ten
// selects every fifth number in each parity sequence. Use the leading
// numeric part of compound numbers (e.g. 15A, 20/1). Leave unfamiliar
// address formats alone rather than suppressing them by guessing.
fn house_number_anchor(name: &str) -> bool {
    let last_digit=name.trim_start().bytes().take_while(|b|b.is_ascii_digit()).last();
    last_digit.is_none_or(|b|matches!(b,b'0' | b'5'))
}
fn hide_label_for_tooltip(item: &Item, liza: bool) -> bool {
    road_label_class(item.key,liza) || poi_tooltip_class(item.key,liza) ||
        (house_number_class(item.key,liza) && !house_number_anchor(&item.name))
}

/// Pick exactly one finer authored level on intermediate scales only.
/// At regional scales (base precision below 19 bits) keep normal LOD.
fn road_level(tre: &Tre, base: u8, enabled: bool) -> Option<u8> {
    if !enabled { return None; }
    let bits = tre.levels.iter().find(|l| l.number == base && !l.inherited)?.bits;
    if bits < 19 { return None; }
    tre.levels.iter().filter(|l| !l.inherited && l.bits > bits)
        .min_by_key(|l| l.bits).map(|l| l.number)
}

// LIZAALER.TYP descriptions: alley, track, cutline, winter/ice road,
// bad pavement, footway, foot bridge, extended tracks/paths/cutlines.
// Keep paved residential streets, ordinary roads and major connections.
fn minor_road_class(kind: Kind, code: u32) -> bool {
    kind == Kind::Line && matches!(code,
        0x07 | 0x0a | 0x0e | 0x10 | 0x12 | 0x13 | 0x16 | 0x10f18 |
        0x11501..=0x11505 | 0x11509)
}

fn show_minor_roads(v: &View, policy: bool) -> bool {
    // Tolerate rounding from converting aligned Mercator bounds to degrees.
    !policy || MERCATOR_RADIUS / v.scale <= MINOR_ROADS_MAX_SCALE * (1.0 + 1e-12)
}

// Compare the projected metres/pixel at the precision displayed by Foxy.
// A zoom step displayed as 10.30 can be slightly greater than 10.30 before
// rounding. Use the same parent viewport for labels, geometry and tiles.
fn show_stations(v: &View) -> bool {
    MERCATOR_RADIUS / v.scale < STATIONS_MAX_SCALE + 0.005
}

fn station_class(kind: Kind, code: u32, liza: bool) -> bool {
    matches!(kind,Kind::Point | Kind::IndexedPoint) &&
        (code==0x2f17 || (liza && matches!(code,0x11601 | 0x1150f)))
    // LIZAALER.TYP: 0x11017 is an entrance, not a subway station.
}

fn keep_feature(f: &Feature, supplemental: bool, mixed: bool, minor_roads: bool) -> bool {
    (minor_roads || !minor_road_class(f.kind, f.type_code)) &&
        (!mixed || road_class(f.kind, f.type_code) == supplemental)
}

struct LimitedSvg(Vec<u8>);
impl Write for LimitedSvg {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > (64 * 1024 * 1024usize).saturating_sub(self.0.len()) {
            return Err(error("rendered SVG exceeds 64 MiB limit"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

// GMapTool can remove the TYP and reset the family ID in MPS. Recognize
// the particular supplied Novosibirsk map by its eight TRE names and sizes,
// plus the original FID 777 index files. Never infer a custom vocabulary
// from an arbitrary extended code or a file name supplied by the user.
const STRIPPED_LIZA_TRE: [(&str,u32);8] = [
    ("81390001.TRE",89475),("81390002.TRE",69959),
    ("81390003.TRE",69027),("81390004.TRE",64156),
    ("81390005.TRE",64569),("81390006.TRE",65284),
    ("81390007.TRE",59621),("81390008.TRE",59840),
];
fn stripped_liza_signature(tre_count:usize, size:impl Fn(&str)->Option<u32>)->bool {
    tre_count==STRIPPED_LIZA_TRE.len() &&
        size("00000777.MDR")==Some(3604261) && size("00000777.SRT")==Some(890) &&
        STRIPPED_LIZA_TRE.iter().all(|&(name,expected)|size(name)==Some(expected))
}

impl MapRenderer {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_inner(path,None)
    }
    /// Check for cancellation between sections without changing ordinary CLI callers.
    pub fn open_cancellable(path: impl AsRef<Path>, cancel: &AtomicBool) -> io::Result<Self> {
        Self::open_inner(path,Some(cancel))
    }
    fn open_inner(path: impl AsRef<Path>, cancel: Option<&AtomicBool>) -> io::Result<Self> {
        check_cancelled(cancel)?;
        Self::from_img(Img::open(path)?, cancel)
    }
    /// Open an already authorized file without resolving or reopening its path.
    pub fn from_file_cancellable(file: std::fs::File, cancel: &AtomicBool) -> io::Result<Self> {
        check_cancelled(Some(cancel))?;
        Self::from_img(Img::from_file(file)?, Some(cancel))
    }
    fn from_img(mut img: Img, cancel: Option<&AtomicBool>) -> io::Result<Self> {
        check_cancelled(cancel)?;
        let names: Vec<_> = img.files().filter(|f| f.name.ends_with(".TRE")).map(|f| f.name.clone()).collect();
        let typs: Vec<_> = img.files().filter(|f| f.name.ends_with(".TYP")).map(|f| f.name.clone()).collect();
        if names.is_empty() || typs.len() > 1 { return Err(error("expected classic TRE sections and at most one embedded TYP")); }
        // Missing TYP is valid; a present but invalid TYP still reports its error.
        let typ = typs.first().map(|name| Typ::read(&mut img, name)).transpose()?;
        let liza = typ.as_ref().is_some_and(|t| t.family_id == 777 && t.product_id == 1 && typs[0].eq_ignore_ascii_case("LIZAALER.TYP"));
        let stripped_liza = typ.is_none() && stripped_liza_signature(names.len(),|name|img.subfile(name).map(|f|f.size));
        let mut sections = Vec::new();
        let mut osm = false;
        let mut bounds = [180.0_f64, 90.0_f64, -180.0_f64, -90.0_f64];
        for name in names {
            check_cancelled(cancel)?;
            let tre = Tre::read(&mut img, &name)?;
            // mkgmap map-info strings precede the level table. Recognize an
            // explicit OSM credit, rather than assuming every IMG is OSM.
            if !osm {
                let h = crate::tre::header(&mut img, &name, b"GARMIN TRE", 49)?;
                let start = h.len() as u32;
                let end = crate::u32_at(&h, 33);
                if end >= start && end - start <= 16 * 1024 {
                    let info = crate::tre::read_table(&mut img, &name, start..end)?;
                    let lower = String::from_utf8_lossy(&info).to_ascii_lowercase();
                    osm = lower.contains("openstreetmap and its contributors")
                        || lower.contains("openstreetmap contributors");
                }
            }
            let b = tre.bounds;
            if b.west >= b.east || b.south >= b.north || degrees(b.south) < -MAX_LAT || degrees(b.north) > MAX_LAT {
                return Err(error("map bounds outside supported local Web Mercator region"));
            }
            bounds[0] = bounds[0].min(degrees(b.west)); bounds[1] = bounds[1].min(degrees(b.south));
            bounds[2] = bounds[2].max(degrees(b.east)); bounds[3] = bounds[3].max(degrees(b.north));
            sections.push(tre);
        }
        check_cancelled(cancel)?;
        Ok(Self { img, sections, typ, liza, stripped_liza, osm, bounds })
    }
    /// [west, south, east, north] in degrees.
    pub fn bounds(&self) -> [f64; 4] { self.bounds }
    pub fn osm_credit(&self) -> bool { self.osm }
    pub fn liza_style(&self) -> bool { self.liza }
    /// Both copies of the recognized map share the same label/hover classes.
    /// Do not alter the separate, historically TYP-only road LOD policy.
    pub fn liza_tooltips(&self) -> bool { self.liza || self.stripped_liza }
    /// An explicit level preserves the diagnostic CLI behavior; None selects LOD per section.
    pub fn render_svg(&mut self, v: &View, level: Option<u8>, profile: Profile) -> io::Result<RenderedSvg> {
        Ok(self.prepare(v,level,profile,true,false,v,None)?.text)
    }
    /// Geometry is returned in draw order, with only text serialized to SVG.
    pub fn render_scene(&mut self, v: &View, level: Option<u8>, profile: Profile) -> io::Result<Scene> {
        self.prepare(v,level,profile,false,false,v,None)
    }
    /// Full SVG comparison path with the same scene available for hit testing.
    pub fn render_full_scene(&mut self, v: &View, level: Option<u8>, profile: Profile) -> io::Result<Scene> {
        self.prepare(v,level,profile,true,false,v,None)
    }
    /// LOD identity for a viewport, including sections not currently visible.
    pub fn lod_signature(&self, reference: &View) -> Vec<Option<u8>> {
        self.sections.iter().map(|t|select_level(t,None,reference)).collect()
    }
    pub fn road_lod_signature(&self, reference: &View) -> Vec<Option<u8>> {
        self.sections.iter().map(|t|select_level(t,None,reference).and_then(|b|road_level(t,b,self.liza && reference.road_detail && !reference.fine_lod))).collect()
    }
    /// Tile identity includes the supplemental road LOD of each section.
    /// Keep the ordinary signature for the existing base-LOD diagnostic.
    pub fn geometry_lod_signature(&self, reference: &View) -> Vec<Option<u8>> {
        let policy = self.liza && reference.road_detail && !reference.fine_lod;
        self.lod_signature(reference).into_iter().zip(self.road_lod_signature(reference))
            .flat_map(|(base,roads)|[base,roads])
            // A visibility change can occur within the same pair of TRE levels.
            .chain(std::iter::once(Some(u8::from(show_minor_roads(reference, policy)))))
            .chain(std::iter::once(Some(u8::from(show_stations(reference)))))
            .collect()
    }
    /// Geometry-only tiles use the same per-section LOD as the parent view.
    /// No label lookup, layout or SVG serialization is needed here.
    pub fn render_geometry_scene(&mut self, v: &View, reference: &View, profile: Profile) -> io::Result<Scene> {
        self.prepare(v,None,profile,false,true,reference,None)
    }
    /// Cooperative cancellation for an interactive background job. Never
    /// publish a partial scene; ordinary diagnostic methods remain unchanged.
    pub fn render_scene_cancellable(&mut self, v: &View, profile: Profile, cancel: &AtomicBool) -> io::Result<Scene> {
        self.prepare(v,None,profile,false,false,v,Some(cancel))
    }
    pub fn render_geometry_scene_cancellable(&mut self, v: &View, reference: &View, profile: Profile, cancel: &AtomicBool) -> io::Result<Scene> {
        self.prepare(v,None,profile,false,true,reference,Some(cancel))
    }
    fn prepare(&mut self, v: &View, level: Option<u8>, profile: Profile, geometry: bool, geometry_only: bool, reference: &View, cancel: Option<&AtomicBool>) -> io::Result<Scene> {
        check_cancelled(cancel)?;
        let started=Instant::now();
        let mut subdivisions=0usize;
        let road_policy = self.liza && profile.foxy() && level.is_none() && reference.road_detail && !reference.fine_lod;
        let minor_roads = show_minor_roads(reference, road_policy);
        let stations = !profile.foxy() || show_stations(reference);
        let liza_stations = self.liza_tooltips();
        let mut items=Vec::new();let mut styles=BTreeMap::new();let mut missing=BTreeSet::new();let mut fallback=0;let mut skipped=0;let mut vertices=0usize;let mut matched_level=false;
        let mut name_bytes=0usize;
        for tre in &self.sections {
            check_cancelled(cancel)?;
            let Some(base) = select_level(tre, level, reference) else { continue; };
            let roads=road_level(tre,base,road_policy);
            matched_level=true;
            let b=tre.bounds;
            if !v.intersects(degrees(b.west),degrees(b.south),degrees(b.east),degrees(b.north)){continue;}
            let extended=ExtendedRgn::read(&mut self.img,tre)?;let labels=if geometry_only {None} else {Some(Labels::read(&mut self.img,tre)?)};
            for (index,s) in tre.subdivisions.iter().enumerate() {
                if index%256==0 {check_cancelled(cancel)?;}
                let supplemental=roads==Some(s.level);
                if s.level!=base && !supplemental{continue;}let b=s.bounds();let m=degrees(1<<(24-s.bits));
                if !v.intersects(degrees(b.west)-m,degrees(b.south)-m,degrees(b.east)+m,degrees(b.north)+m){continue;}
                check_cancelled(cancel)?;
                subdivisions+=1;
                let standard=if supplemental {tre.standard_lines(&mut self.img,index)?} else {tre.standard_features(&mut self.img,index)?};
                let extra=if supplemental {extended.lines(&mut self.img,tre,index)?} else {extended.features(&mut self.img,tre,index)?};
                for (i,f) in standard.into_iter().chain(extra).enumerate() {
                    if i%256==0 {check_cancelled(cancel)?;}
                    if !keep_feature(&f,supplemental,roads.is_some(),minor_roads){continue;}
                    // Exclude the whole feature, including its label and hover
                    // entry, rather than hiding only its rendered bitmap.
                    if !stations && station_class(f.kind,f.type_code,liza_stations){continue;}
                    if !feature_intersects(&v,&f){continue;}if !valid(&f){skipped+=1;continue;}
                    vertices+=f.vertices.len();if vertices>MAX_VERTICES||items.len()>=MAX_FEATURES{return Err(error("diagnostic view too large; choose a smaller area or coarser level"));}
                    let k=key(f.kind,f.type_code);
                    if !styles.contains_key(&k)&&!missing.contains(&k) {
                        if let Some(typ)=&self.typ {
                            if let Some(r)=typ.style(f.kind,f.type_code) {
                                let decoded=match f.kind{Kind::Polygon=>r.decode_polygon(typ.code_page),Kind::Line=>r.decode_line(typ.code_page),_=>r.decode_point(typ.code_page)}
                                    .map_err(|e|io::Error::new(e.kind(),format!("TYP {:?} {:05X}: {e}",f.kind,f.type_code)))?;
                                let decoded=if profile.foxy(){search_style(f.kind,f.type_code,&decoded,self.liza)}else{decoded};
                                styles.insert(k,decoded);
                            } else {missing.insert(k);}
                        } else if let Some(mut decoded)=universal_style(f.kind,f.type_code,self.stripped_liza) {
                            if profile==Profile::Day && k.0==0 && matches!(k.1,0x4a | 0x4b) {
                                decoded.day=Surface::Solid(profile.background());
                            }
                            styles.insert(k,decoded);
                        } else {missing.insert(k);}
                    }
                    if missing.contains(&k){fallback+=1;}
                    let name=if let Some(labels)=&labels {labels.resolve(f.label)?.iter().map(|s|display_label(s)).find(|s|!s.is_empty()).unwrap_or_default()} else {String::new()};
                    reserve_name_bytes(&mut name_bytes,name.len())?;
                    items.push(Item{key:k,xy:f.vertices.iter().map(|c|v.project(*c)).collect(),name});
                }
            }
        }
        check_cancelled(cancel)?;
        if !matched_level{return Err(error("requested non-inherited level absent from map"));}
        let collect_time=started.elapsed();
        let started=Instant::now();
        let mut out = LimitedSvg(Vec::new());
        let placed_labels = if geometry_only {
            sort_items(&mut items,&styles,self.typ.as_ref(),profile,self.stripped_liza);
            Vec::new()
        } else {render(&mut out,&mut items,&styles,self.typ.as_ref(),v,profile,geometry,self.stripped_liza)?};
        check_cancelled(cancel)?;
        let text = RenderedSvg { svg:out.0, features:items.len(), vertices, skipped, labels:placed_labels.len(),
            styles:styles.len(), fallback, fallback_types:missing.into_iter().collect(),
            subdivisions, collect_time, svg_time:started.elapsed() };
        Ok(Scene { items, styles, width:v.width, height:v.height, text, placed_labels })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cumulative_name_budget_is_bounded() {
        let mut bytes=MAX_NAME_BYTES-1;
        reserve_name_bytes(&mut bytes,1).unwrap();
        assert_eq!(bytes,MAX_NAME_BYTES);
        assert!(reserve_name_bytes(&mut bytes,1).is_err());
        assert_eq!(bytes,MAX_NAME_BYTES);
        assert!(reserve_name_bytes(&mut bytes,usize::MAX).is_err());
    }
    #[test]
    fn automatic_lod_ignores_inherited_level() {
        let level = |number, bits, inherited| crate::Level { number, bits, inherited, subdivisions:0..1 };
        let tre = Tre { name:"TEST.TRE".into(), bounds:crate::Bounds {north:1,east:1,south:0,west:0},
            levels:vec![level(6,16,true),level(5,17,false),level(2,21,false),level(0,24,false)],
            subdivisions:vec![],rgn_data:0..0,extended_offsets:None };
        let near=View::new(82.90,55.02,82.94,55.04,1200.0).unwrap();
        let far=View::new(74.0,53.0,86.0,58.0,1200.0).unwrap();
        assert_eq!(select_level(&tre,None,&near),Some(0));
        assert_eq!(select_level(&tre,None,&far),Some(5));
        assert_eq!(select_level(&tre,Some(2),&near),Some(2));
        assert_eq!(select_level(&tre,Some(6),&far),None);
    }
    #[test]
    fn automatic_lod_switches_earlier_at_overview_scales() {
        let level = |number, bits, inherited| crate::Level { number, bits, inherited, subdivisions:0..1 };
        let tre = Tre { name:"TEST.TRE".into(), bounds:crate::Bounds {north:1,east:1,south:0,west:0},
            levels:vec![level(6,16,true),level(5,17,false),level(4,18,false),level(3,19,false),
                level(2,21,false),level(1,22,false),level(0,24,false)],
            subdivisions:vec![],rgn_data:0..0,extended_offsets:None };
        // 1500 pixels across at the projected metre-per-pixel scale used by Foxy.
        for (scale, normal, fine) in [(1.12_f64,0,0),(1.40,0,0),(3.43,0,0),
            (4.44,0,0),(4.46,1,0),(8.88,1,0),(8.90,2,0),
            (10.46,2,0),(20.43,2,1),(35.55,2,2),(35.58,3,2)] {
            let dx = (1500.0 * scale / 6_378_137.0).to_degrees();
            let view = || View::new(82.92-dx/2.0,55.03-dx/8.0,82.92+dx/2.0,55.03+dx/8.0,1500.0).unwrap();
            assert_eq!(select_level(&tre,None,&view()),Some(normal));
            assert_eq!(select_level(&tre,None,&view().with_fine_lod(true)),Some(fine));
            assert_eq!(select_level(&tre,Some(0),&view()),Some(0));
        }
    }
    #[test]
    fn roads_use_one_finer_non_inherited_level() {
        let level=|number,bits,inherited| crate::Level { number,bits,inherited,subdivisions:0..0 };
        let tre=Tre { name:"TEST.TRE".into(),bounds:crate::Bounds{north:1,east:1,south:0,west:0},
            levels:vec![level(6,16,true),level(4,18,false),level(3,19,false),level(2,21,false),level(1,22,false),level(0,24,false)],
            subdivisions:vec![],rgn_data:0..0,extended_offsets:None };
        assert_eq!(road_level(&tre,0,true),None);
        assert_eq!(road_level(&tre,1,true),Some(0));
        assert_eq!(road_level(&tre,2,true),Some(1));
        assert_eq!(road_level(&tre,3,true),Some(2));
        assert_eq!(road_level(&tre,4,true),None);
        assert_eq!(road_level(&tre,2,false),None);
        assert_eq!(road_level(&tre,6,true),None);
    }
    #[test]
    fn mixed_lod_filters_road_classes_without_double_drawing() {
        for (kind,code,road) in [(Kind::Line,0x0a,true),(Kind::Line,0x0e,true),
            (Kind::Line,0x11505,true),(Kind::Line,0x11509,true),(Kind::Line,0x10f18,true),
            (Kind::Line,0x20,false),(Kind::Line,0x11508,false),(Kind::Line,0x1010d,false),
            (Kind::Polygon,0x0a,false),(Kind::Point,0x11505,false)] {
            let f=Feature{kind,type_code:code,label:crate::LabelRef::None,one_way:false,vertices:vec![]};
            assert_eq!(keep_feature(&f,true,true,true),road);
            assert_eq!(keep_feature(&f,false,true,true),!road);
            assert!(keep_feature(&f,false,false,true));
        }
    }
    #[test]
    fn minor_roads_threshold_uses_projected_metres_per_pixel() {
        for (scale, visible) in [(10.46_f64,true),(14.99,true),(15.0,true),(15.01,false),(20.43,false)] {
            let dx = (1500.0 * scale / MERCATOR_RADIUS).to_degrees();
            for lat in [0.0,55.03,70.0] {
                let view = View::new(82.92-dx/2.0,lat-dx/16.0,82.92+dx/2.0,lat+dx/16.0,1500.0).unwrap();
                assert_eq!(show_minor_roads(&view,true),visible);
                assert!(show_minor_roads(&view,false));
            }
        }
    }
    #[test]
    fn station_threshold_matches_displayed_zoom() {
        for (scale,visible) in [(8.24_f64,true),(10.30,true),(10.304,true),
            (10.306,false),(12.87,false),(20.0,false),(61.41,false)] {
            let dx=(1500.0*scale/MERCATOR_RADIUS).to_degrees();
            for lat in [0.0,55.03,70.0] {
                let view=View::new(82.92-dx/2.0,lat-dx/16.0,82.92+dx/2.0,lat+dx/16.0,1500.0).unwrap();
                assert_eq!(show_stations(&view),visible,"scale {scale}, latitude {lat}");
            }
        }
    }
    #[test]
    fn only_station_points_are_subject_to_zoom_limit() {
        for kind in [Kind::Point,Kind::IndexedPoint] {
            assert!(station_class(kind,0x2f17,false));
            for code in [0x11601,0x1150f] {
                assert!(station_class(kind,code,true));
                assert!(!station_class(kind,code,false));
            }
            for code in [0x11017,0x2f08,0x11606,0x11607,0x6400,0x3002,0x0500] {
                assert!(!station_class(kind,code,true),"type {code:05X}");
            }
        }
        assert!(!station_class(Kind::Line,0x14,true));
        assert!(!station_class(Kind::Line,0x1150f,true));
        assert!(!station_class(Kind::Polygon,0x11601,true));
    }
    #[test]
    fn minor_roads_filtered_at_both_levels_but_main_roads_retained() {
        for (kind,code,minor) in [
            (Kind::Line,0x07,true),(Kind::Line,0x0a,true),(Kind::Line,0x0e,true),
            (Kind::Line,0x10,true),(Kind::Line,0x12,true),(Kind::Line,0x13,true),
            (Kind::Line,0x16,true),(Kind::Line,0x10f18,true),(Kind::Line,0x11501,true),
            (Kind::Line,0x11502,true),(Kind::Line,0x11503,true),(Kind::Line,0x11504,true),
            (Kind::Line,0x11505,true),(Kind::Line,0x11509,true),
            (Kind::Line,0x01,false),(Kind::Line,0x06,false),(Kind::Line,0x0d,false),
            (Kind::Line,0x11,false),(Kind::Line,0x10f16,false),(Kind::Line,0x10f1a,false),
            (Kind::Line,0x18,false),(Kind::Line,0x29,false),(Kind::Line,0x11508,false),
            (Kind::Polygon,0x0a,false),(Kind::Point,0x11505,false)] {
            let f=Feature{kind,type_code:code,label:crate::LabelRef::None,one_way:false,vertices:vec![]};
            assert_eq!(minor_road_class(kind,code),minor);
            let road = road_class(kind,code);
            if minor { assert!(road); }
            assert_eq!(keep_feature(&f,false,false,false),!minor);
            assert_eq!(keep_feature(&f,false,true,false),!minor && !road);
            assert_eq!(keep_feature(&f,true,true,false),!minor && road);
            assert!(keep_feature(&f,false,false,true));
        }
    }
    #[test]
    fn view_size_is_bounded() {
        assert!(View::new(1.0,1.0,2.0,2.0,f64::from(MAX_RENDER_SIDE)).is_ok());
        assert!(View::new(1.0,1.0,2.0,2.0,f64::from(MAX_RENDER_SIDE)+1.0).is_err());
        assert!(View::new(1.0,1.0,2.0,2.0,f64::NAN).is_err());
    }
    #[test] fn address_labels_have_lower_priority() {
        let item=|kind,name:&str| Item{key:(kind,0),xy:vec![],name:name.into()};
        assert!(label_rank(&item(1,"Main Street"))>label_rank(&item(0,"52/3")));
        assert!(label_rank(&item(2,"Hospital"))>label_rank(&item(2,"12A")));
        assert!(!address_like(&item(1,"1905")));
    }
    #[test] fn projection_preserves_local_scale(){let v=View::new(82.90,55.02,82.94,55.04,1200.0).unwrap();assert!((v.width/v.height-1.146).abs()<0.01);assert!(View::new(1.0,90.0,2.0,91.0,1200.0).is_err());}
    #[test] fn xml_escape(){assert_eq!(xml("a<&\"'\u{1}b"),"a&lt;&amp;&quot;&apos; b");}
    #[test] fn segment_clip(){assert_eq!(clip((-5.0,5.0),(15.0,5.0),10.0,10.0,0.0),Some((0.25,0.75)));assert_eq!(clip((-5.0,15.0),(15.0,15.0),10.0,10.0,0.0),None);}
    #[test] fn label_collision(){let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap();let mut o=Occupancy::new(&v);assert!(o.claim(10.0,10.0,20.0,10.0));assert!(!o.claim(20.0,12.0,20.0,10.0));assert!(o.claim(40.0,40.0,10.0,10.0));assert!(!o.claim(-1.0,0.0,10.0,10.0));}
    #[test]
    fn universal_polygon_order_keeps_background_below_features() {
        let v=View::new(0.0,0.0,1.0,1.0,800.0).unwrap();
        let codes=[0x13,0x50,0x4b,0x3f,0x10f01,0x04,0x4a];
        let mut items=codes.iter().map(|&code|Item {
            key:(0,code), xy:vec![(20.0,20.0),(100.0,20.0),(100.0,100.0)],name:String::new()
        }).collect::<Vec<_>>();
        let styles=codes.iter().filter_map(|&code|universal_style(Kind::Polygon,code,false).map(|s|((0,code),s))).collect();
        sort_items(&mut items,&styles,None,Profile::Foxy,false);
        let expected=vec![0x4a,0x4b,0x10f01,0x04,0x50,0x3f,0x13];
        assert_eq!(items.iter().map(|i|i.key.1).collect::<Vec<_>>(),expected);
        items.reverse();
        let mut svg=Vec::new();
        render(&mut svg,&mut items,&styles,None,&v,Profile::Foxy,true,false).unwrap();
        assert_eq!(items.iter().map(|i|i.key.1).collect::<Vec<_>>(),expected);
    }

    #[test]
    fn stripped_liza_signature_requires_all_original_sections() {
        let mut sizes=BTreeMap::from(STRIPPED_LIZA_TRE);
        sizes.insert("00000777.MDR",3604261);
        sizes.insert("00000777.SRT",890);
        assert!(stripped_liza_signature(8,|name|sizes.get(name).copied()));
        assert!(!stripped_liza_signature(9,|name|sizes.get(name).copied()));
        sizes.remove("81390001.TRE");
        assert!(!stripped_liza_signature(8,|name|sizes.get(name).copied()));
    }
    #[test]
    fn stripped_liza_forest_and_marsh_draw_above_urban_background() {
        let codes=[0x10100,0x51,0x4b,0x13,0x02,0x50,0x3f];
        let mut items=codes.iter().map(|&code|Item {
            key:(0,code), xy:vec![(20.0,20.0),(100.0,20.0),(100.0,100.0)],name:String::new()
        }).collect::<Vec<_>>();
        let styles=codes.iter().filter_map(|&code|universal_style(Kind::Polygon,code,true).map(|s|((0,code),s))).collect();
        sort_items(&mut items,&styles,None,Profile::Foxy,true);
        assert_eq!(items.iter().map(|i|i.key.1).collect::<Vec<_>>(),vec![0x4b,0x02,0x50,0x10100,0x51,0x3f,0x13]);
    }

    #[test]
    fn svg_layer_order_and_hidden_label() {
        let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap();
        let typ=Typ {code_page:1251,family_id:0,product_id:0,points:BTreeMap::new(),lines:BTreeMap::new(),polygons:BTreeMap::new(),draw_order:BTreeMap::from([(1,2),(2,1)]),draw_levels:2};
        let meta=crate::StyleMetadata{descriptions:vec![],font:FontStyle::Hidden,day_text:None,night_text:None};
        let style=|c|DecodedStyle{day:Surface::Solid(c),night:None,metadata:meta.clone(),line_orientation:false};
        let styles=BTreeMap::from([((0,1),style(Rgb(255,0,0))),((0,2),style(Rgb(0,255,0)))]);
        let xy=vec![(20.0,20.0),(100.0,20.0),(100.0,100.0)];
        let mut items=vec![Item{key:(0,1),xy:xy.clone(),name:"hidden".into()},Item{key:(0,2),xy,name:String::new()}];
        let mut out=Vec::new();assert_eq!(render(&mut out,&mut items,&styles,Some(&typ),&v,Profile::Day,true,false).unwrap().len(),0);
        let svg=String::from_utf8(out).unwrap();
        assert!(svg.find("#00ff00").unwrap()<svg.find("#ff0000").unwrap());assert!(!svg.contains("hidden"));
        items.reverse();
        let mut text=Vec::new();
        assert_eq!(render(&mut text,&mut items,&styles,Some(&typ),&v,Profile::Day,false,false).unwrap().len(),0);
        let text=String::from_utf8(text).unwrap();
        assert!(text.contains("<svg"));assert!(!text.contains("<path"));assert!(!text.contains("<rect"));
        assert_eq!(items.iter().map(|i|i.key.1).collect::<Vec<_>>(),vec![2,1]);
    }

    #[test]
    fn road_tooltips_only_suppress_road_names() {
        let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap();
        let typ=Typ {code_page:1251,family_id:0,product_id:0,points:BTreeMap::new(),lines:BTreeMap::new(),polygons:BTreeMap::new(),draw_order:BTreeMap::new(),draw_levels:0};
        let mut items=vec![
            Item{key:(1,0x06),xy:vec![(100.0,100.0),(300.0,100.0)],name:"Street".into()},
            Item{key:(1,0x11501),xy:vec![(100.0,250.0),(300.0,250.0)],name:"Track".into()},
            Item{key:(1,0x18),xy:vec![(100.0,400.0),(300.0,400.0)],name:"River".into()},
            Item{key:(2,1),xy:vec![(300.0,600.0)],name:"Town".into()},
        ];
        let mut out=Vec::new();
        let placed=render(&mut out,&mut items,&BTreeMap::new(),Some(&typ),&v,Profile::Foxy,false,false).unwrap();
        assert_eq!(placed.len(),4);
        let v=v.with_feature_tooltips(true);
        let placed=render(&mut Vec::new(),&mut items,&BTreeMap::new(),Some(&typ),&v,Profile::Foxy,false,false).unwrap();
        assert_eq!(placed.len(),2);
        assert!(placed.iter().any(|p|p.name=="River"));
        assert!(placed.iter().any(|p|p.name=="Town"));
        assert!(items.iter().any(|p|p.name=="Street"));
        assert!(road_label_class((1,0x06),false));
        assert!(!road_label_class((1,0x11501),false));
        assert!(!road_label_class((2,0x06),true));
    }

    #[test]
    fn selected_pois_and_house_numbers_keep_only_numeric_anchors() {
        let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap().with_feature_tooltips(true);
        let typ=Typ {code_page:1251,family_id:0,product_id:0,points:BTreeMap::new(),lines:BTreeMap::new(),polygons:BTreeMap::new(),draw_order:BTreeMap::new(),draw_levels:0};
        let cases=[(0x2f08,"Bus stop",false),(0x11017,"Metro entrance",false),
            (0x1150f,"Metro",false),(0x11606,"Stop 2",false),(0x11607,"Stop 3",false),
            (0x2f17,"Railway",false),(0x11601,"Station",false),(0x3001,"Police",false),
            (0x2c01,"11",false),(0x2c01,"15A",true),(0x2c01,"20/1",true),
            (0x2c01,"23",false),(0x2c01,"Unusual",true),
            (0x6400,"Crossing",true),(0x3002,"Hospital",true),(0x3008,"Fire dept",true)];
        let mut items=cases.iter().enumerate().map(|(i,&(code,name,_))|Item {
            key:(2,code), xy:vec![(200.0+350.0*(i%3) as f64,100.0+200.0*(i/3) as f64)],name:name.into()
        }).collect::<Vec<_>>();
        let placed=render(&mut Vec::new(),&mut items,&BTreeMap::new(),Some(&typ),&v,Profile::Foxy,false,false).unwrap();
        for (code,name,visible) in cases {
            assert_eq!(placed.iter().any(|p|p.name==name),visible,"{name}");
            assert_eq!(tooltip_label_class((2,code),true),!matches!(code,0x6400 | 0x3002 | 0x3008));
            assert_eq!(tooltip_label_class((2,code),false),matches!(code,0x2f08 | 0x2f17));
        }
        assert_eq!(items.len(),cases.len());
    }

    #[test]
    fn settlement_fragments_share_one_label_but_addresses_and_other_places_do_not() {
        let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap();
        let square=|x:f64,y:f64|vec![(x-90.0,y-50.0),(x+90.0,y-50.0),(x+90.0,y+50.0),(x-90.0,y+50.0)];
        let mut items=vec![
            Item{key:(0,0x02),xy:square(200.0,150.0),name:"Town".into()},
            Item{key:(0,0x02),xy:square(600.0,150.0),name:"Town".into()},
            Item{key:(2,0x0500),xy:vec![(600.0,350.0)],name:"Town".into()},
            Item{key:(0,0x02),xy:square(900.0,150.0),name:"Other town".into()},
            Item{key:(2,0x2c01),xy:vec![(200.0,650.0)],name:"15".into()},
            Item{key:(2,0x2c01),xy:vec![(600.0,650.0)],name:"15".into()},
            Item{key:(0,0x51),xy:square(200.0,850.0),name:"Town".into()},
        ];
        let placed=render(&mut Vec::new(),&mut items,&BTreeMap::new(),None,&v,Profile::Foxy,false,true).unwrap();
        assert_eq!(placed.iter().filter(|p|p.name=="Town").count(),2); // one town + unrelated marsh
        assert!(placed.iter().any(|p|p.name=="Town" && p.x==600.0));
        assert_eq!(placed.iter().filter(|p|p.name=="15").count(),2);
        assert!(placed.iter().any(|p|p.name=="Other town"));
        items.retain(|i|i.key!=(2,0x0500) && i.key!=(0,0x51));
        let placed=render(&mut Vec::new(),&mut items,&BTreeMap::new(),None,&v,Profile::Foxy,false,true).unwrap();
        assert_eq!(placed.iter().filter(|p|p.name=="Town").count(),1); // fallback to one polygon label
    }

    #[test]
    fn text_only_scene_matches_full_svg_labels() {
        let v=View::new(0.0,0.0,1.0,1.0,1200.0).unwrap();
        let typ=Typ {code_page:1251,family_id:0,product_id:0,points:BTreeMap::new(),lines:BTreeMap::new(),polygons:BTreeMap::new(),draw_order:BTreeMap::new(),draw_levels:0};
        let mut items=vec![Item{key:(2,1),xy:vec![(300.0,300.0)],name:"Test & place".into()}];
        let mut full=Vec::new();let mut text=Vec::new();
        assert_eq!(render(&mut full,&mut items,&BTreeMap::new(),Some(&typ),&v,Profile::Foxy,true,false).unwrap().len(),1);
        assert_eq!(render(&mut text,&mut items,&BTreeMap::new(),Some(&typ),&v,Profile::Foxy,false,false).unwrap().len(),1);
        let full=String::from_utf8(full).unwrap();let text=String::from_utf8(text).unwrap();
        assert_eq!(full.lines().find(|s|s.starts_with("<text ")),text.lines().find(|s|s.starts_with("<text ")));
        assert!(text.contains("Test &amp; place"));assert!(!text.contains("<circle"));
        assert!(text.contains("font-size=\"18\""));
        for (font,size) in [(FontStyle::Small,16),(FontStyle::Normal,18),(FontStyle::Large,21)] {
            let metadata=crate::StyleMetadata{descriptions:vec![],font,day_text:None,night_text:None};
            let style=DecodedStyle{day:Surface::Solid(Rgb(0,0,0)),night:None,metadata,line_orientation:false};
            let styles=BTreeMap::from([((2,1),style)]);
            let mut out=Vec::new();
            let placed=render(&mut out,&mut items,&styles,Some(&typ),&v,Profile::Foxy,false,false).unwrap();
            assert_eq!(placed.len(),1);
            assert_eq!(placed[0].size,size);
        }
    }

}
