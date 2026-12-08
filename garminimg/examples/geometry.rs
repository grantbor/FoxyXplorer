//! Count standard and extended RGN objects or export a single level and local view.
use garminimg::{ExtendedRgn, Coord, Feature, Img, Kind, LabelRef, Labels, Tre, degrees, display_label};
use std::{env, io::{self, Write}, process::ExitCode};

#[derive(Default)]
struct Counts { points: u64, indexed: u64, lines: u64, polygons: u64, vertices: u64 }
impl Counts {
    fn add(&mut self, f: &Feature) {
        match f.kind {
            Kind::Point => self.points += 1,
            Kind::IndexedPoint => self.indexed += 1,
            Kind::Line => self.lines += 1,
            Kind::Polygon => self.polygons += 1,
        }
        self.vertices += f.vertices.len() as u64;
    }
    fn print(&self, name: &str) {
        println!("{name}: points={}, indexed={}, lines={}, polygons={}, vertices={}", self.points, self.indexed, self.lines, self.polygons, self.vertices);
    }
}

struct View { level: u8, west: f64, south: f64, east: f64, north: f64 }
impl View {
    fn intersects(&self, west: f64, south: f64, east: f64, north: f64) -> bool {
        west <= self.east && east >= self.west && south <= self.north && north >= self.south
    }
    fn feature(&self, f: &Feature) -> bool {
        let mut w = f64::INFINITY; let mut e = f64::NEG_INFINITY;
        let mut s = f64::INFINITY; let mut n = f64::NEG_INFINITY;
        for c in &f.vertices {
            w = w.min(c.longitude()); e = e.max(c.longitude());
            s = s.min(c.latitude()); n = n.max(c.latitude());
        }
        self.intersects(w,s,e,n)
    }
}
fn coord(out: &mut impl Write, c: Coord) -> io::Result<()> {
    write!(out, "[{:.8},{:.8}]", c.longitude(), c.latitude())
}
fn exportable(f: &Feature) -> bool {
    if f.vertices.iter().any(|c| !(-180.0..=180.0).contains(&c.longitude())) { return false; }
    match f.kind {
        Kind::Point | Kind::IndexedPoint => !f.vertices.is_empty(),
        Kind::Line => f.vertices.len() >= 2,
        Kind::Polygon => {
            let Some(first) = f.vertices.first() else { return false; };
            let Some(second) = f.vertices.iter().find(|c| *c != first) else { return false; };
            f.vertices.iter().any(|c| c != first && c != second)
        }
    }
}
fn json_string(out: &mut impl Write, value: &str) -> io::Result<()> {
    write!(out, "\"")?;
    for c in value.chars() {
        match c {
            '"' => write!(out, "\\\"")?,
            '\\' => write!(out, "\\\\")?,
            c if c <= '\u{1f}' => write!(out, "\\u{:04x}", c as u32)?,
            c => write!(out, "{c}")?,
        }
    }
    write!(out, "\"")
}
fn feature_json(out: &mut impl Write, f: &Feature, level: u8, section: &str, names: &[String]) -> io::Result<()> {
    let (label_kind, offset) = match f.label {
        LabelRef::None => ("none", 0), LabelRef::Lbl(n) => ("lbl", n),
        LabelRef::Poi(n) => ("poi", n), LabelRef::Net(n) => ("net", n),
    };
    let geom = match f.kind { Kind::Point | Kind::IndexedPoint => "Point", Kind::Line => "LineString", Kind::Polygon => "Polygon" };
    // FAT names contain only validated ASCII components; no JSON escaping needed.
    write!(out, "{{\"type\":\"Feature\",\"properties\":{{\"section\":\"{section}\",\"level\":{level},\"type_code\":{},\"label_kind\":\"{label_kind}\",\"label_offset\":{offset},\"one_way\":{},\"indexed\":{},\"name\":", f.type_code, f.one_way, f.kind == Kind::IndexedPoint)?;
    let display: Vec<_> = names.iter().map(|n| display_label(n)).filter(|n| !n.is_empty()).collect();
    if let Some(first) = display.first() { json_string(out,first)?; } else { write!(out,"null")?; }
    write!(out, ",\"names\":[")?;
    for (i,name) in display.iter().enumerate() {
        if i != 0 { write!(out,",")?; }
        json_string(out,name)?;
    }
    write!(out, "]}},\"geometry\":{{\"type\":\"{geom}\",\"coordinates\":")?;
    match f.kind {
        Kind::Point | Kind::IndexedPoint => coord(out, f.vertices[0])?,
        Kind::Line | Kind::Polygon => {
            if f.kind == Kind::Polygon { write!(out, "[")?; }
            write!(out, "[")?;
            for (i,c) in f.vertices.iter().enumerate() {
                if i != 0 { write!(out, ",")?; }
                coord(out,*c)?;
            }
            if f.kind == Kind::Polygon && f.vertices.first() != f.vertices.last() {
                write!(out, ",")?; coord(out, f.vertices[0])?;
            }
            write!(out, "]")?;
            if f.kind == Kind::Polygon { write!(out, "]")?; }
        }
    }
    write!(out, "}}}}")
}
fn usage() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Usage: geometry <map.img> [level west south east north] (local, non-antimeridian bounds; GeoJSON to stdout)")
}
fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let path = args.next().ok_or_else(usage)?;
    let rest: Vec<_> = args.collect();
    let view = if rest.is_empty() { None } else {
        if rest.len() != 5 { return Err(usage()); }
        let level: u8 = rest[0].to_str().ok_or_else(usage)?.parse().map_err(|_| usage())?;
        let mut v = [0.0; 4];
        for (i,a) in rest[1..].iter().enumerate() { v[i] = a.to_str().ok_or_else(usage)?.parse::<f64>().map_err(|_| usage())?; }
        let [west,south,east,north] = v;
        if level > 15 || !(-180.0..=180.0).contains(&west) || !(-180.0..=180.0).contains(&east) || !(-90.0..=90.0).contains(&south) || !(-90.0..=90.0).contains(&north) || west >= east || south >= north { return Err(usage()); }
        Some(View { level, west, south, east, north })
    };
    let mut img = Img::open(path)?;
    let names: Vec<_> = img.files().filter(|f| f.name.ends_with(".TRE")).map(|f| f.name.clone()).collect();
    if names.is_empty() { return Err(io::Error::new(io::ErrorKind::Unsupported, "No separate TRE sections")); }
    let mut total = Counts::default();
    let mut total_ext = Counts::default();
    let mut out = io::BufWriter::new(io::stdout());
    let mut written = 0u64;
    let mut skipped = 0u64;
    if view.is_some() { writeln!(out, "{{\"type\":\"FeatureCollection\",\"features\":[")?; }
    for name in names {
        let tre = Tre::read(&mut img, &name)?;
        let extended = ExtendedRgn::read(&mut img, &tre)?;
        let labels = if view.is_some() { Some(Labels::read(&mut img,&tre)?) } else { None };
        let mut section = Counts::default();
        let mut section_ext = Counts::default();
        for (index,s) in tre.subdivisions.iter().enumerate() {
            if let Some(v) = &view {
                if s.level != v.level { continue; }
                let b = s.bounds();
                // Allow one unit of the subdivision's precision for rounding.
                let m = degrees(1 << (24 - s.bits));
                if !v.intersects(degrees(b.west)-m,degrees(b.south)-m,degrees(b.east)+m,degrees(b.north)+m) { continue; }
            }
            let standard = tre.standard_features(&mut img, index)?;
            let extra = extended.features(&mut img, &tre, index)?;
            for f in standard.into_iter().chain(extra) {
                if f.type_code >= 0x10000 { section_ext.add(&f); total_ext.add(&f); }
                else { section.add(&f); total.add(&f); }
                if let Some(v) = &view {
                    if !v.feature(&f) { continue; }
                    if !exportable(&f) { skipped += 1; continue; }
                    if written != 0 { writeln!(out, ",")?; }
                    let names = labels.as_ref().unwrap().resolve(f.label).map_err(|e| io::Error::new(e.kind(),format!("{name} subdivision {} {:?}: {e}",index+1,f.label)))?;
                    feature_json(&mut out,&f,s.level,&name,&names)?;
                    written += 1;
                }
            }
        }
        if view.is_none() { section.print(&name); section_ext.print(&format!("{name} RGN2-4")); }
    }
    if view.is_some() {
        writeln!(out, "\n]}}")?; out.flush()?;
        eprintln!("Exported {written} features, skipped {skipped} degenerate or out-of-range features (RGN1-4)");
    } else { total.print("Total RGN1 (all levels)"); total_ext.print("Total RGN2-4 (all levels)"); }
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("geometry: {e}"); ExitCode::FAILURE }
    }
}
