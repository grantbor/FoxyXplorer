//! Name index for classic IMG maps.
//!
//! The builder visits
//! all levels (including inherited ones), never reads TYP, and retains
//! search anchors and bounds. Points and polygons are processed within one
//! TRE; named lines can also be joined across TRE boundaries before matching.
use crate::{Coord, ExtendedRgn, Feature, Img, Kind, LabelRef, Labels, Tre, display_label, invalid, unsupported};
use std::{collections::{BTreeMap, HashMap}, io, mem::size_of, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};

pub mod cache;
pub mod classification;
pub mod grouping;
pub mod geometry;
pub mod ranking;

fn check_cancelled(cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "IMG indexing cancelled"));
    }
    Ok(())
}
mod dedup;
mod lines;
mod polygons;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexOptions {
    pub deduplicate: bool,
    /// Join named line fragments before inter-level matching. Ignored in raw mode.
    pub merge_lines: bool,
    /// Compare generalized line geometry after joining fragments.
    /// Ignored without inter-level deduplication and line merging.
    pub generalized_lines: bool,
    /// Join proven polygon seams and compare generalized polygon boundaries
    /// within one TRE. Ignored in raw mode.
    pub merge_polygons: bool,
    /// Enable the observed LizaAlert water-line code equivalence.
    pub liza_water_codes: bool,
}
impl Default for IndexOptions {
    fn default() -> Self { Self { deduplicate: true, merge_lines: true, generalized_lines: true, merge_polygons: true, liza_water_codes: false } }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DedupStatistics {
    pub points: u64,
    pub lines: u64,
    pub polygons: u64,
    pub cross_type: u64,
    /// Line removals that directly required ordered corridor coverage.
    pub generalized_lines: u64,
    /// Of generalized_lines, removals matched to a chain of finer fragments.
    pub multi_fragment_lines: u64,
    /// Polygon removals requiring the relaxed boundary comparison.
    pub generalized_polygons: u64,
    pub polygon_coverage_limited_groups: u64,
    /// Coarse-level comparisons retained because a coverage budget was exceeded.
    pub coverage_limited_groups: u64,
    /// Candidate associations left unresolved by non-unique matches.
    pub ambiguous: u64,
    /// Name/type/level groups left unchanged due to comparison limits.
    pub limited_groups: u64,
    pub skipped_sections: u64,
    pub skipped_associations: u64,
    /// Time spent matching and compacting; excludes collecting geometry.
    pub matching_time: Duration,
}
impl DedupStatistics {
    pub fn removed(&self) -> u64 { self.points + self.lines + self.polygons }
}

/// Counts describe name associations, not necessarily distinct real objects.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LineStatistics {
    pub input_vertices: u64,
    pub removed: u64,
    pub merged_paths: u64,
    pub cross_section_joins: u64,
    pub approximate_joins: u64,
    pub ambiguous_endpoints: u64,
    pub cycle_fragments: u64,
    pub limited_groups: u64,
    /// Associations skipped by joining when a geometry/group budget was exceeded.
    pub skipped_associations: u64,
    pub geometry_limit: bool,
    /// Entire line processing phase, including inter-level matching.
    pub processing_time: Duration,
}

/// Polygon seam joining is section-local; all counts refer to name associations.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PolygonStatistics {
    pub input_vertices: u64,
    pub removed: u64,
    pub merged_components: u64,
    pub ambiguous_groups: u64,
    pub rejected_components: u64,
    pub limited_groups: u64,
    pub skipped_sections: u64,
    pub skipped_associations: u64,
    pub processing_time: Duration,
}

// Prototype limits, not limits of the Garmin format. Exceeding any limit
// fails explicitly rather than producing a silently incomplete index.
const MAX_ENTRIES: usize = 16_000_000;
const MAX_NAMES: usize = 4_000_000;
const MAX_TEXT_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Name {
    /// Cleaned display label, without Garmin control characters.
    pub text: String,
    pub normalized: String,
}

/// One association between a geometry record and a nonempty display name.
/// Different aliases of one record have separate entries in this prototype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub name_id: u32,
    /// TRE containing the representative vertex for an assembled line.
    pub section_id: u32,
    pub position: Coord,
    /// West, south, east, north in continuous Garmin map units.
    /// Longitude bounds can extend beyond the canonical range at the dateline.
    pub bounds: [i32; 4],
    pub type_code: u32,
    pub kind: Kind,
    pub level: u8,
    pub bits: u8,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub features: u64,
    pub vertices: u64,
    pub named_features: u64,
    pub associations: u64,
    /// Named point records, including indexed points.
    pub points: u64,
    pub lines: u64,
    pub polygons: u64,
}
impl Counts {
    fn observe(&mut self, f: &Feature, associations: usize) {
        self.features += 1;
        self.vertices += f.vertices.len() as u64;
        self.associations += associations as u64;
        if associations == 0 { return; }
        self.named_features += 1;
        match f.kind {
            Kind::Point | Kind::IndexedPoint => self.points += 1,
            Kind::Line => self.lines += 1,
            Kind::Polygon => self.polygons += 1,
        }
    }

    fn add(&mut self, other: Self) {
        self.features += other.features;
        self.vertices += other.vertices;
        self.named_features += other.named_features;
        self.associations += other.associations;
        self.points += other.points;
        self.lines += other.lines;
        self.polygons += other.polygons;
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub subdivisions: usize,
    pub all: Counts,
    /// Last nonempty subdivision level of each separate TRE, not a global
    /// precision cutoff. Records on other levels are still indexed.
    pub finest: Counts,
    /// Aggregated by (TRE level number, coordinate precision in bits).
    pub levels: BTreeMap<(u8, u8), Counts>,
    pub dedup: DedupStatistics,
    pub line_merge: LineStatistics,
    pub polygon_merge: PolygonStatistics,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SearchIndex {
    names: Vec<Name>,
    entries: Vec<Entry>,
    sections: Vec<String>,
    pub statistics: Statistics,
}

impl SearchIndex {
    /// Scan a separate classic IMG reader. Any geometry or label decoding
    /// error aborts the prototype so measurement results cannot hide losses.
    pub fn build(img: &mut Img) -> io::Result<Self> {
        Self::build_with_options(img, IndexOptions::default())
    }

    pub fn build_with_options(img: &mut Img, options: IndexOptions) -> io::Result<Self> {
        Self::build_inner(img, options, None)
    }

    /// Cooperative cancellation: never return a partially built index.
    pub fn build_cancellable(img: &mut Img, options: IndexOptions, cancel: &AtomicBool) -> io::Result<Self> {
        Self::build_inner(img, options, Some(cancel))
    }

    fn build_inner(img: &mut Img, options: IndexOptions, cancel: Option<&AtomicBool>) -> io::Result<Self> {
        check_cancelled(cancel)?;
        let sections: Vec<_> = img.files().filter(|f| f.name.ends_with(".TRE")).map(|f| f.name.clone()).collect();
        if sections.is_empty() { return Err(unsupported("no separate TRE sections to index")); }
        let mut builder = Builder::default();
        let mut statistics = Statistics::default();
        let merge_lines = options.deduplicate && options.merge_lines;
        let mut lines = lines::LineCollector::default();
        let merge_polygons = options.deduplicate && options.merge_polygons;
        for (section_id, name) in sections.iter().enumerate() {
            check_cancelled(cancel)?;
            let start = builder.entries.len();
            let mut geometry = dedup::SectionGeometry::default();
            let mut polygons = polygons::PolygonCollector::default();
            let tre = Tre::read(img, name)?;
            let extended = ExtendedRgn::read(img, &tre)?;
            let labels = Labels::read(img, &tre)?;
            let finest = tre.levels.iter().rev().find(|l| !l.subdivisions.is_empty()).map(|l| l.number);
            let section_id = u32::try_from(section_id).map_err(|_| unsupported("too many TRE sections"))?;
            for (i, subdivision) in tre.subdivisions.iter().enumerate() {
                check_cancelled(cancel)?;
                let mut counts = Counts::default();
                // Process one geometry group at a time: do not accumulate
                // standard and extended geometry for the entire section.
                let mut process = |features: Vec<Feature>| -> io::Result<()> {
                    for f in features {
                        check_cancelled(cancel)?;
                        let before = builder.entries.len();
                        if f.label != LabelRef::None {
                            let names = labels.resolve(f.label).map_err(|e| io::Error::new(e.kind(), format!("{name} subdivision {} {:?}: {e}", i+1, f.label)))?;
                            builder.record(&f, names, section_id, subdivision.level, subdivision.bits)?;
                        }
                        let count = builder.entries.len() - before;
                        counts.observe(&f, count);
                        if merge_lines && f.kind == Kind::Line && count != 0 {
                            lines.record(&f.vertices, &builder.entries[before..]);
                            builder.entries.truncate(before);
                        } else if merge_polygons && f.kind == Kind::Polygon && count != 0 {
                            polygons.record(&f.vertices, &builder.entries[before..], i);
                            builder.entries.truncate(before);
                        } else if options.deduplicate {
                            geometry.record(&f.vertices, count);
                        }
                    }
                    Ok(())
                };
                process(tre.standard_features(img, i)?)?;
                process(extended.features(img, &tre, i)?)?;
                statistics.subdivisions += 1;
                statistics.all.add(counts);
                if finest == Some(subdivision.level) { statistics.finest.add(counts); }
                statistics.levels.entry((subdivision.level, subdivision.bits)).or_default().add(counts);
            }
            if options.deduplicate {
                let started = Instant::now();
                geometry.compact(&mut builder.entries, start, options.liza_water_codes, &mut statistics.dedup, cancel)?;
                statistics.dedup.matching_time += started.elapsed();
            }
            if merge_polygons {
                // Release section-local point geometry before polygon processing.
                let rectangles: Vec<_> = tre.subdivisions.iter().map(|s| s.bounds()).collect();
                let started = Instant::now();
                polygons.finish(&mut builder.entries, &rectangles,
                    &mut statistics.polygon_merge, &mut statistics.dedup, cancel)?;
                statistics.polygon_merge.processing_time += started.elapsed();
            }
        }
        if merge_lines {
            let started = Instant::now();
            lines.finish(&mut builder.entries, options.liza_water_codes, options.generalized_lines,
                &mut statistics.line_merge, &mut statistics.dedup, cancel)?;
            statistics.line_merge.processing_time = started.elapsed();
        }
        check_cancelled(cancel)?;
        if options.deduplicate { builder.entries.shrink_to_fit(); }
        builder.finish(sections, statistics, cancel)
    }

    pub fn names(&self) -> &[Name] { &self.names }
    pub fn entries(&self) -> &[Entry] { &self.entries }
    pub fn sections(&self) -> &[String] { &self.sections }

    /// Substring search over the dictionary first, then a single pass through
    /// the entries. Use ranking::Ranker for ordered results.
    pub fn matching_entries<'a>(&'a self, query: &str) -> impl Iterator<Item = &'a Entry> + use<'a> {
        self.matching_entry_ids(query).map(move |id| &self.entries[id])
    }

    /// Stable IDs for the lifetime of this index, not across a rebuild.
    /// Grouping and ranking use these to retain every association.
    pub fn matching_entry_ids<'a>(&'a self, query: &str) -> impl Iterator<Item = usize> + use<'a> {
        let query = search_key(&normalize(&display_label(query))).into_owned();
        let matches: Vec<_> = self.names.iter().map(|n| {
            !query.is_empty() && (n.normalized.contains(&query)
                || (query.contains(' ') && search_key(&n.normalized).contains(&query)))
        }).collect();
        self.entries.iter().enumerate().filter_map(move |(id, e)| matches[e.name_id as usize].then_some(id))
    }

    /// Heap capacity of the retained entry/name/section vectors and their
    /// strings. Excludes allocator overhead, statistics, the IMG reader,
    /// temporary geometry, and the dictionary hash table used during build.
    /// This is NOT a peak RSS or a serialized .idx size.
    pub fn retained_bytes(&self) -> u64 {
        self.entries.capacity() as u64 * size_of::<Entry>() as u64
            + self.names.capacity() as u64 * size_of::<Name>() as u64
            + self.names.iter().map(|n| (n.text.capacity() + n.normalized.capacity()) as u64).sum::<u64>()
            + self.sections.capacity() as u64 * size_of::<String>() as u64
            + self.sections.iter().map(|s| s.capacity() as u64).sum::<u64>()
    }
}

fn normalize(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).map(|c| if c == 'ё' { 'е' } else { c }).collect()
}

// Query equivalence only: don't change persistent dictionary normalization
// or use punctuation folding as evidence of geographic object identity.
fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{2212}')
}
fn search_key(normalized: &str) -> std::borrow::Cow<'_, str> {
    if !normalized.contains(is_dash) { return std::borrow::Cow::Borrowed(normalized); }
    let mut result = String::with_capacity(normalized.len());
    let mut separator = false;
    for c in normalized.chars() {
        if is_dash(c) || c.is_whitespace() {
            separator = !result.is_empty();
        } else {
            if separator { result.push(' '); }
            separator = false;
            result.push(c);
        }
    }
    std::borrow::Cow::Owned(result)
}

fn bounds(vertices: &[Coord]) -> [i32; 4] {
    let p = vertices[0]; // named records have nonempty geometry
    let mut b = [p.lon, p.lat, p.lon, p.lat];
    for p in &vertices[1..] {
        b[0] = b[0].min(p.lon); b[1] = b[1].min(p.lat);
        b[2] = b[2].max(p.lon); b[3] = b[3].max(p.lat);
    }
    b
}

fn representative(f: &Feature) -> io::Result<Coord> {
    // Points: original position. Individual lines: middle stored vertex.
    // Assembled lines choose a real vertex near their length midpoint.
    // Polygons: first boundary vertex, NOT an interior point.
    let i = if f.kind == Kind::Line { f.vertices.len() / 2 } else { 0 };
    let mut p = *f.vertices.get(i).ok_or_else(|| invalid("named feature without geometry"))?;
    // The decoder keeps lines continuous across the antimeridian. Normalize
    // the single search anchor, not individual vertices of the geometry.
    p.lon = ((i64::from(p.lon) + 8_388_608).rem_euclid(16_777_216) - 8_388_608) as i32;
    Ok(p)
}

#[derive(Default)]
struct Builder {
    ids: HashMap<String, u32>,
    entries: Vec<Entry>,
    original_bytes: usize,
    raw_associations: usize,
}
impl Builder {
    fn record(&mut self, f: &Feature, names: Vec<String>, section_id: u32, level: u8, bits: u8) -> io::Result<()> {
        let start = self.entries.len();
        let mut anchor_and_bounds = None;
        for raw in names {
            let text = display_label(&raw);
            if text.is_empty() { continue; }
            let id = if let Some(&id) = self.ids.get(&text) { id } else {
                if self.ids.len() >= MAX_NAMES || text.len() > MAX_TEXT_BYTES - self.original_bytes {
                    return Err(unsupported("prototype index dictionary limit exceeded"));
                }
                self.original_bytes += text.len();
                let id = self.ids.len() as u32;
                self.ids.insert(text, id);
                id
            };
            if self.entries[start..].iter().any(|e| e.name_id == id) { continue; }
            if self.raw_associations >= MAX_ENTRIES { return Err(unsupported("prototype index entry limit exceeded")); }
            self.raw_associations += 1;
            let (position, bounds) = match anchor_and_bounds {
                Some(pair) => pair,
                None => {
                    let pair = (representative(f)?, bounds(&f.vertices));
                    anchor_and_bounds = Some(pair);
                    pair
                },
            };
            self.entries.push(Entry { name_id: id, section_id, position, bounds, type_code: f.type_code, kind: f.kind, level, bits });
        }
        Ok(())
    }

    fn finish(self, sections: Vec<String>, statistics: Statistics, cancel: Option<&AtomicBool>) -> io::Result<SearchIndex> {
        check_cancelled(cancel)?;
        let mut names = Vec::with_capacity(self.ids.len());
        names.resize_with(self.ids.len(), || Name { text: String::new(), normalized: String::new() });
        let mut text_bytes = self.original_bytes;
        // Move the original strings out of the temporary hash table. The
        // numeric ids were assigned in scan order, not hash iteration order.
        for (text, id) in self.ids {
            check_cancelled(cancel)?;
            let normalized = normalize(&text);
            if normalized.len() > MAX_TEXT_BYTES - text_bytes {
                return Err(unsupported("prototype index combined text limit exceeded"));
            }
            text_bytes += normalized.len();
            names[id as usize] = Name { text, normalized };
        }
        check_cancelled(cancel)?;
        Ok(SearchIndex { names, entries: self.entries, sections, statistics })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(kind: Kind, vertices: Vec<Coord>) -> Feature {
        Feature { kind, type_code: 0x1234, label: LabelRef::Lbl(1), one_way: false, vertices }
    }

    #[test]
    fn dictionary_aliases_and_separate_records() {
        let mut builder = Builder::default();
        let f = feature(Kind::Point, vec![Coord { lon: 12, lat: 34 }]);
        builder.record(&f, vec!["Берёзовка".into(), "Берёзовка\n".into(), "Alt".into(), "\t".into()], 0, 1, 22).unwrap();
        builder.record(&f, vec!["Берёзовка".into()], 0, 0, 24).unwrap();
        let index = builder.finish(vec!["A.TRE".into()], Statistics::default(), None).unwrap();
        assert_eq!(index.names().len(), 2);
        assert_eq!(index.entries().len(), 3);
        assert_eq!(index.entries()[0].name_id, index.entries()[2].name_id);
        assert_eq!(index.matching_entries("  БЕРЕЗ  ").count(), 2);
        assert_eq!(index.matching_entries("alt").count(), 1);
        assert_eq!(index.matching_entries(" ").count(), 0);
        assert_eq!(index.matching_entries("missing").count(), 0);
        assert!(index.retained_bytes() >= 3 * size_of::<Entry>() as u64);
    }

    #[test]
    fn search_classification_preserves_all_associations() {
        use super::classification::{Category, MapFamily, ObjectClass};
        let mut builder = Builder::default();
        for (kind, code) in [(Kind::Point, 0x0500), (Kind::Polygon, 0x03),
            (Kind::Line, 0x1f), (Kind::Point, 0x1ffff)] {
            let mut f = feature(kind, vec![Coord { lon: 12, lat: 34 }]);
            f.type_code = code;
            builder.record(&f, vec!["Ельцовка".into()], 0, 0, 24).unwrap();
        }
        let index = builder.finish(vec!["A.TRE".into()], Statistics::default(), None).unwrap();
        let classes: Vec<_> = index.matching_entries("ельцовка")
            .map(|e| e.object_class(MapFamily::LizaAlert)).collect();
        assert_eq!(classes, vec![ObjectClass::Settlement, ObjectClass::Settlement,
            ObjectClass::Watercourse, ObjectClass::Unknown]);
        assert_eq!(index.matching_entries("ельцовка").filter(|e|
            e.object_class(MapFamily::LizaAlert).category() == Category::Water).count(), 1);
        assert_eq!(index.entries().len(), 4);
        assert_eq!(index.matching_entries("ельцовка").count(), 4);
    }

    #[test]
    fn provisional_anchors_and_wrapped_longitude() {
        let vertices = vec![Coord { lon: 8_388_607, lat: 10 }, Coord { lon: 8_388_609, lat: 20 }, Coord { lon: 8_388_610, lat: 30 }];
        assert_eq!(representative(&feature(Kind::Line, vertices.clone())).unwrap(), Coord { lon: -8_388_607, lat: 20 });
        assert_eq!(representative(&feature(Kind::Polygon, vertices.clone())).unwrap(), vertices[0]);
        assert_eq!(representative(&feature(Kind::Point, vec![vertices[1]])).unwrap().lon, -8_388_607);
        assert!(representative(&feature(Kind::Line, vec![])).is_err());
    }
}
