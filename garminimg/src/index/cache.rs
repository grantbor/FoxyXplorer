//! Versioned, disposable IMG search-index sidecar. No native Rust layouts,
//! pointers or platform-specific paths are serialized. See docs/img-index.md.
use super::{Counts, DedupStatistics, Entry, IndexOptions, LineStatistics, MAX_ENTRIES,
    MAX_NAMES, MAX_TEXT_BYTES, Name, PolygonStatistics, SearchIndex, Statistics, normalize, check_cancelled};
use crate::{Coord, Img, Kind, invalid, unsupported};
use std::{fs::{self, File, OpenOptions}, io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf}, sync::atomic::{AtomicBool, AtomicU64, Ordering}, time::Duration};

const MAGIC: &[u8; 8] = b"FOXYIDX\0";
const FORMAT_VERSION: u32 = 1;
// Bump whenever index construction, normalization or code matching changes.
const BUILD_REVISION: u32 = 1;
const MAX_FILE: u64 = 1024 * 1024 * 1024;
const MAX_SECTIONS: usize = 65_536;
const MAX_STRING: usize = 1024 * 1024;
const MAX_LEVELS: usize = 16 * 16;
const ENTRY_SIZE: usize = 40;
const BUFFER: usize = 128 * 1024;
const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes { *hash = (*hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME); }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp { size: u64, hash: u64 }

fn stamp(file: &mut File, cancel: Option<&AtomicBool>) -> io::Result<Stamp> {
    check_cancelled(cancel)?;
    let before = file.metadata()?;
    if !before.is_file() { return Err(invalid("IMG is not a regular file")); }
    let mut buffer = vec![0u8; BUFFER];
    let mut hash = FNV_OFFSET;
    let mut size = 0u64;
    file.seek(SeekFrom::Start(0))?;
    // Bound the read by the initial length even if another process appends.
    let mut remaining = before.len();
    while remaining != 0 {
        check_cancelled(cancel)?;
        let count = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..count])?;
        hash_bytes(&mut hash, &buffer[..count]);
        size += count as u64;
        remaining -= count as u64;
    }
    check_cancelled(cancel)?;
    let after = file.metadata()?;
    if size != after.len() || before.modified().ok() != after.modified().ok() {
        return Err(invalid("IMG changed while computing its fingerprint"));
    }
    Ok(Stamp { size, hash })
}

/// The exact opened IMG, shared sequentially between fingerprinting and decoding.
/// No path or timestamp participates in cache identity, so the pair is portable.
/// Use a separate Source per worker; its methods are intentionally sequential.
pub struct Source { file: File, stamp: Stamp, sidecar: PathBuf }
impl Source {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_inner(path.as_ref(), None)
    }
    pub fn open_cancellable(path: impl AsRef<Path>, cancel: &AtomicBool) -> io::Result<Self> {
        Self::open_inner(path.as_ref(), Some(cancel))
    }
    fn open_inner(path: &Path, cancel: Option<&AtomicBool>) -> io::Result<Self> {
        check_cancelled(cancel)?;
        if !fs::metadata(path)?.is_file() { return Err(invalid("IMG path is not a regular file")); }
        Self::from_file_inner(File::open(path)?, sidecar_path(path), cancel)
    }
    /// SAF and other document providers give an open file, not a local
    /// path. The caller chooses a private cache location; its contents
    /// are still validated against the exact opened IMG fingerprint.
    pub fn from_file_cancellable(file: File, sidecar: PathBuf, cancel: &AtomicBool) -> io::Result<Self> {
        Self::from_file_inner(file, sidecar, Some(cancel))
    }
    fn from_file_inner(mut file: File, sidecar: PathBuf, cancel: Option<&AtomicBool>) -> io::Result<Self> {
        let stamp = stamp(&mut file, cancel)?;
        Ok(Self { file, stamp, sidecar })
    }
    pub fn size(&self) -> u64 { self.stamp.size }
    /// Identity of the source used by the index, for subsequent geometry reads.
    pub fn fingerprint(&self) -> (u64,u64) { (self.stamp.size,self.stamp.hash) }
    /// A clone of the same handle, not a second lookup of the path. Do not use
    /// concurrently: cloned file handles may share their cursor.
    pub fn reader(&self) -> io::Result<Img> { Img::from_file(self.file.try_clone()?) }
    pub fn cache_path(&self) -> &Path { &self.sidecar }
    pub fn load(&self, options: IndexOptions) -> io::Result<SearchIndex> {
        load_file(&self.sidecar, self.stamp, options, None)
    }
    pub fn load_cancellable(&self, options: IndexOptions, cancel: &AtomicBool) -> io::Result<SearchIndex> {
        load_file(&self.sidecar, self.stamp, options, Some(cancel))
    }
    /// Recheck the source after the caller has built the index. The index is
    /// tied to this Source and these options by the caller, not by the type.
    pub fn save(&mut self, options: IndexOptions, index: &SearchIndex) -> io::Result<()> {
        self.save_inner(options, index, None)
    }
    pub fn save_cancellable(&mut self, options: IndexOptions, index: &SearchIndex, cancel: &AtomicBool) -> io::Result<()> {
        self.save_inner(options, index, Some(cancel))
    }
    /// Distinguish an unwritable sidecar from a changed source when the
    /// caller wants to keep a valid in-memory index after a save failure.
    pub fn check_unchanged_cancellable(&mut self, cancel: &AtomicBool) -> io::Result<()> {
        self.check_unchanged(Some(cancel))
    }
    fn check_unchanged(&mut self, cancel: Option<&AtomicBool>) -> io::Result<()> {
        if stamp(&mut self.file, cancel)? != self.stamp { return Err(invalid("IMG changed during indexing; cache not saved")); }
        Ok(())
    }
    fn save_inner(&mut self, options: IndexOptions, index: &SearchIndex, cancel: Option<&AtomicBool>) -> io::Result<()> {
        self.check_unchanged(cancel)?;
        save_file(&self.sidecar, self.stamp, options, index, cancel)
    }
}

/// Append rather than replace the suffix, preserving non-Unicode paths.
pub fn sidecar_path(img: impl AsRef<Path>) -> PathBuf {
    let mut path = img.as_ref().as_os_str().to_os_string();
    path.push(".idx");
    PathBuf::from(path)
}

fn flags(o: IndexOptions) -> u32 {
    (o.deduplicate as u32) | ((o.merge_lines as u32) << 1)
        | ((o.generalized_lines as u32) << 2) | ((o.merge_polygons as u32) << 3)
        | ((o.liza_water_codes as u32) << 4)
}

struct Encoder<W> { inner: W, hash: u64 }
impl<W: Write> Encoder<W> {
    fn new(inner: W) -> Self { Self { inner, hash: FNV_OFFSET } }
    fn bytes(&mut self, b: &[u8]) -> io::Result<()> {
        self.inner.write_all(b)?;
        hash_bytes(&mut self.hash, b);
        Ok(())
    }
    fn u32(&mut self, n: u32) -> io::Result<()> { self.bytes(&n.to_le_bytes()) }
    fn u64(&mut self, n: u64) -> io::Result<()> { self.bytes(&n.to_le_bytes()) }
    fn duration(&mut self, d: Duration) -> io::Result<()> {
        self.u64(u64::try_from(d.as_nanos()).map_err(|_| invalid("index timing overflow"))?)
    }
    fn string(&mut self, s: &str) -> io::Result<()> {
        if s.len() > MAX_STRING { return Err(unsupported("index string limit exceeded")); }
        self.u32(s.len() as u32)?;
        self.bytes(s.as_bytes())
    }
    fn finish(mut self) -> io::Result<W> {
        self.inner.write_all(&self.hash.to_le_bytes())?;
        Ok(self.inner)
    }
}

struct Decoder<R> { inner: R, hash: u64, remaining: u64 }
impl<R: Read> Decoder<R> {
    fn new(inner: R, len: u64) -> Self { Self { inner, hash: FNV_OFFSET, remaining: len } }
    fn bytes(&mut self, b: &mut [u8]) -> io::Result<()> {
        // Reserve the final 8 bytes for the checksum, and never allocate
        // storage based on a length that extends outside the input file.
        if b.len() as u64 > self.remaining.saturating_sub(8) { return Err(invalid("truncated index payload")); }
        self.inner.read_exact(b)?;
        self.remaining -= b.len() as u64;
        hash_bytes(&mut self.hash, b);
        Ok(())
    }
    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut b = [0; N]; self.bytes(&mut b)?; Ok(b)
    }
    fn u32(&mut self) -> io::Result<u32> { Ok(u32::from_le_bytes(self.array()?)) }
    fn u64(&mut self) -> io::Result<u64> { Ok(u64::from_le_bytes(self.array()?)) }
    fn duration(&mut self) -> io::Result<Duration> { Ok(Duration::from_nanos(self.u64()?)) }
    fn string(&mut self, limit: usize) -> io::Result<String> {
        let n = self.u32()? as usize;
        if n == 0 || n > limit.min(MAX_STRING) || n as u64 > self.remaining.saturating_sub(8) {
            return Err(invalid("invalid index string length"));
        }
        let mut bytes = allocate(n)?;
        bytes.resize(n, 0);
        self.bytes(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 in index"))
    }
    fn finish(mut self) -> io::Result<()> {
        if self.remaining != 8 { return Err(invalid("unexpected index payload length")); }
        let mut checksum = [0; 8];
        self.inner.read_exact(&mut checksum)?;
        if u64::from_le_bytes(checksum) != self.hash { return Err(invalid("index checksum mismatch")); }
        if self.inner.read(&mut [0u8; 1])? != 0 { return Err(invalid("trailing bytes in index")); }
        Ok(())
    }
}

fn allocate<T>(n: usize) -> io::Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| unsupported("cannot allocate index data"))?;
    Ok(v)
}

fn write_counts<W: Write>(w: &mut Encoder<W>, c: Counts) -> io::Result<()> {
    for n in [c.features, c.vertices, c.named_features, c.associations, c.points, c.lines, c.polygons] { w.u64(n)?; }
    Ok(())
}
fn read_counts<R: Read>(r: &mut Decoder<R>) -> io::Result<Counts> {
    let c = Counts { features: r.u64()?, vertices: r.u64()?, named_features: r.u64()?, associations: r.u64()?,
        points: r.u64()?, lines: r.u64()?, polygons: r.u64()? };
    let named = c.points.checked_add(c.lines).and_then(|n| n.checked_add(c.polygons));
    if named != Some(c.named_features) || c.named_features > c.features || c.named_features > c.associations
        || c.associations > MAX_ENTRIES as u64 { return Err(invalid("invalid index counts")); }
    Ok(c)
}

// Diagnostics are serialized as explicit scalar fields. Durations refer to
// the original construction, not the current load operation.
fn write_statistics<W: Write>(w: &mut Encoder<W>, s: &Statistics) -> io::Result<()> {
    w.u64(s.subdivisions as u64)?;
    write_counts(w, s.all)?; write_counts(w, s.finest)?;
    w.u32(s.levels.len() as u32)?;
    for (&(level, bits), &c) in &s.levels { w.bytes(&[level,bits])?; write_counts(w,c)?; }
    let d = &s.dedup;
    for n in [d.points,d.lines,d.polygons,d.cross_type,d.generalized_lines,d.multi_fragment_lines,
        d.generalized_polygons,d.polygon_coverage_limited_groups,d.coverage_limited_groups,
        d.ambiguous,d.limited_groups,d.skipped_sections,d.skipped_associations] { w.u64(n)?; }
    w.duration(d.matching_time)?;
    let l = &s.line_merge;
    for n in [l.input_vertices,l.removed,l.merged_paths,l.cross_section_joins,l.approximate_joins,
        l.ambiguous_endpoints,l.cycle_fragments,l.limited_groups,l.skipped_associations] { w.u64(n)?; }
    w.bytes(&[u8::from(l.geometry_limit)])?; w.duration(l.processing_time)?;
    let p = &s.polygon_merge;
    for n in [p.input_vertices,p.removed,p.merged_components,p.ambiguous_groups,p.rejected_components,
        p.limited_groups,p.skipped_sections,p.skipped_associations] { w.u64(n)?; }
    w.duration(p.processing_time)
}

fn valid_level(level: u8, bits: u8) -> bool { level < 16 && (9..=24).contains(&bits) }
fn read_statistics<R: Read>(r: &mut Decoder<R>, entries: usize) -> io::Result<Statistics> {
    let subdivisions = usize::try_from(r.u64()?).map_err(|_| invalid("index subdivision count overflow"))?;
    let all = read_counts(r)?;
    let finest = read_counts(r)?;
    let n = r.u32()? as usize;
    if n > MAX_LEVELS { return Err(invalid("too many index levels")); }
    let mut levels = std::collections::BTreeMap::new();
    for _ in 0..n {
        let [level,bits] = r.array()?;
        if !valid_level(level,bits) || levels.insert((level,bits),read_counts(r)?).is_some() {
            return Err(invalid("invalid or duplicate index level"));
        }
    }
    let dedup = DedupStatistics {
        points:r.u64()?, lines:r.u64()?, polygons:r.u64()?, cross_type:r.u64()?, generalized_lines:r.u64()?,
        multi_fragment_lines:r.u64()?, generalized_polygons:r.u64()?, polygon_coverage_limited_groups:r.u64()?,
        coverage_limited_groups:r.u64()?, ambiguous:r.u64()?, limited_groups:r.u64()?,
        skipped_sections:r.u64()?, skipped_associations:r.u64()?, matching_time:r.duration()?,
    };
    let line_merge = LineStatistics {
        input_vertices:r.u64()?, removed:r.u64()?, merged_paths:r.u64()?, cross_section_joins:r.u64()?,
        approximate_joins:r.u64()?, ambiguous_endpoints:r.u64()?, cycle_fragments:r.u64()?,
        limited_groups:r.u64()?, skipped_associations:r.u64()?,
        geometry_limit:match r.array::<1>()?[0] { 0=>false, 1=>true, _=>return Err(invalid("invalid index boolean")) },
        processing_time:r.duration()?,
    };
    let polygon_merge = PolygonStatistics {
        input_vertices:r.u64()?, removed:r.u64()?, merged_components:r.u64()?, ambiguous_groups:r.u64()?,
        rejected_components:r.u64()?, limited_groups:r.u64()?, skipped_sections:r.u64()?,
        skipped_associations:r.u64()?, processing_time:r.duration()?,
    };
    let accounted = [dedup.points,dedup.lines,dedup.polygons,line_merge.removed,polygon_merge.removed]
        .into_iter().try_fold(entries as u64, |sum,n| sum.checked_add(n));
    if accounted != Some(all.associations) { return Err(invalid("inconsistent index association counts")); }
    Ok(Statistics { subdivisions, all, finest, levels, dedup, line_merge, polygon_merge })
}

fn encode_entry(e: &Entry) -> [u8; ENTRY_SIZE] {
    let mut b = [0; ENTRY_SIZE];
    for (i,n) in [e.name_id,e.section_id,e.position.lon as u32,e.position.lat as u32,
        e.bounds[0] as u32,e.bounds[1] as u32,e.bounds[2] as u32,e.bounds[3] as u32,e.type_code].into_iter().enumerate() {
        b[i*4..i*4+4].copy_from_slice(&n.to_le_bytes());
    }
    b[36] = match e.kind { Kind::Point=>0, Kind::IndexedPoint=>1, Kind::Line=>2, Kind::Polygon=>3 };
    b[37] = e.level; b[38] = e.bits;
    b
}
fn decode_entry(b: [u8; ENTRY_SIZE], names: usize, sections: usize) -> io::Result<Entry> {
    let word = |i: usize| u32::from_le_bytes(b[i*4..i*4+4].try_into().unwrap());
    let e = Entry { name_id:word(0), section_id:word(1), position:Coord { lon:word(2) as i32, lat:word(3) as i32 },
        bounds:[word(4) as i32,word(5) as i32,word(6) as i32,word(7) as i32], type_code:word(8),
        kind:match b[36] { 0=>Kind::Point, 1=>Kind::IndexedPoint, 2=>Kind::Line, 3=>Kind::Polygon,
            _=>return Err(invalid("unknown index geometry kind")) }, level:b[37], bits:b[38] };
    let [west,south,east,north] = e.bounds;
    if e.name_id as usize >= names || e.section_id as usize >= sections || !valid_level(e.level,e.bits) || b[39] != 0
        || !(-8_388_608..8_388_608).contains(&e.position.lon)
        || !(-4_194_304..=4_194_304).contains(&e.position.lat)
        || west > east || south > north || west < -16_777_216 || east > 16_777_216
        || south < -4_194_304 || north > 4_194_304
        || !(south..=north).contains(&e.position.lat)
        || ![-16_777_216,0,16_777_216].into_iter().any(|shift| (west..=east).contains(&(e.position.lon+shift))) {
        return Err(invalid("invalid index entry"));
    }
    Ok(e)
}

fn encode<W: Write>(inner: W, source: Stamp, options: IndexOptions, index: &SearchIndex, cancel: Option<&AtomicBool>) -> io::Result<W> {
    check_cancelled(cancel)?;
    if index.sections.is_empty() || index.sections.len() > MAX_SECTIONS || index.names.len() > MAX_NAMES
        || index.entries.len() > MAX_ENTRIES || index.statistics.levels.len() > MAX_LEVELS {
        return Err(unsupported("index serialization limits exceeded"));
    }
    let mut w = Encoder::new(inner);
    w.bytes(MAGIC)?; w.u32(FORMAT_VERSION)?; w.u32(BUILD_REVISION)?; w.u32(flags(options))?;
    w.u64(source.size)?; w.u64(source.hash)?;
    w.u32(index.sections.len() as u32)?; w.u32(index.names.len() as u32)?; w.u32(index.entries.len() as u32)?;
    write_statistics(&mut w,&index.statistics)?;
    for s in &index.sections { check_cancelled(cancel)?; w.string(s)?; }
    for n in &index.names { check_cancelled(cancel)?; w.string(&n.text)?; }
    for e in &index.entries { check_cancelled(cancel)?; w.bytes(&encode_entry(e))?; }
    check_cancelled(cancel)?;
    w.finish()
}

fn decode<R: Read>(inner: R, len: u64, source: Stamp, options: IndexOptions, cancel: Option<&AtomicBool>) -> io::Result<SearchIndex> {
    check_cancelled(cancel)?;
    if !(56..=MAX_FILE).contains(&len) { return Err(invalid("invalid index file size")); }
    let mut r = Decoder::new(inner,len);
    if &r.array::<8>()? != MAGIC { return Err(invalid("not a Foxy IMG index")); }
    if r.u32()? != FORMAT_VERSION || r.u32()? != BUILD_REVISION { return Err(unsupported("obsolete IMG index version")); }
    if r.u32()? != flags(options) { return Err(invalid("IMG index options changed")); }
    if (Stamp { size:r.u64()?, hash:r.u64()? }) != source { return Err(invalid("IMG index source changed")); }
    let ns = r.u32()? as usize; let nn = r.u32()? as usize; let ne = r.u32()? as usize;
    if ns == 0 || ns > MAX_SECTIONS || nn > MAX_NAMES || ne > MAX_ENTRIES
        || ns as u64 * 5 + nn as u64 * 5 + ne as u64 * ENTRY_SIZE as u64 > r.remaining.saturating_sub(8) {
        return Err(invalid("invalid index table sizes"));
    }
    let statistics = read_statistics(&mut r,ne)?;
    let mut sections = allocate(ns)?;
    for _ in 0..ns {
        check_cancelled(cancel)?;
        let s = r.string(12)?;
        if !s.ends_with(".TRE") || !s.is_ascii() || s.len() <= 4 { return Err(invalid("invalid index TRE name")); }
        sections.push(s);
    }
    let mut names = allocate(nn)?;
    let mut text_bytes = 0usize;
    for _ in 0..nn {
        check_cancelled(cancel)?;
        let text = r.string(MAX_TEXT_BYTES - text_bytes)?;
        let normalized = normalize(&text);
        text_bytes = text_bytes.checked_add(text.len()).and_then(|n| n.checked_add(normalized.len()))
            .filter(|&n| n <= MAX_TEXT_BYTES).ok_or_else(|| invalid("index text limit exceeded"))?;
        names.push(Name { text, normalized });
    }
    if r.remaining != ne as u64 * ENTRY_SIZE as u64 + 8 { return Err(invalid("invalid index entry table length")); }
    let mut entries = allocate(ne)?;
    for _ in 0..ne { check_cancelled(cancel)?; entries.push(decode_entry(r.array()?,nn,ns)?); }
    r.finish()?;
    check_cancelled(cancel)?;
    Ok(SearchIndex { names, entries, sections, statistics })
}

fn load_file(path: &Path, source: Stamp, options: IndexOptions, cancel: Option<&AtomicBool>) -> io::Result<SearchIndex> {
    check_cancelled(cancel)?;
    if !fs::metadata(path)?.is_file() { return Err(invalid("index path is not a regular file")); }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() { return Err(invalid("index is not a regular file")); }
    decode(BufReader::with_capacity(BUFFER,file),metadata.len(),source,options,cancel)
}

// Create a unique temp file in the destination directory. Never truncate a
// pre-existing temp file, or delete the previous good cache before rename.
struct Temporary { path: PathBuf, committed: bool }
impl Drop for Temporary {
    fn drop(&mut self) { if !self.committed { let _ = fs::remove_file(&self.path); } }
}
fn temporary(path: &Path) -> io::Result<(Temporary,File)> {
    for _ in 0..32 {
        let mut name = path.as_os_str().to_os_string();
        name.push(format!(".tmp-{}-{}",std::process::id(),TEMP_SEQUENCE.fetch_add(1,Ordering::Relaxed)));
        let name = PathBuf::from(name);
        match OpenOptions::new().write(true).create_new(true).open(&name) {
            Ok(file)=>return Ok((Temporary { path:name, committed:false },file)),
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists,"could not create unique index temp file"))
}
fn save_file(path: &Path, source: Stamp, options: IndexOptions, index: &SearchIndex, cancel: Option<&AtomicBool>) -> io::Result<()> {
    check_cancelled(cancel)?;
    let (mut temp,file) = temporary(path)?;
    let mut writer = encode(BufWriter::with_capacity(BUFFER,file),source,options,index,cancel)?;
    writer.flush()?;
    check_cancelled(cancel)?;
    writer.get_ref().sync_all()?;
    drop(writer); // Close the handle before rename, also on Windows.
    check_cancelled(cancel)?;
    fs::rename(&temp.path,path)?;
    temp.committed = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: Stamp = Stamp { size: 12345, hash: 98765 };
    fn fixture() -> SearchIndex {
        let names = ["Берёзовка", "Alt"].into_iter().map(|text| Name {
            text:text.into(), normalized:normalize(text),
        }).collect();
        let mut entries = Vec::new();
        for (i,kind) in [Kind::Point,Kind::IndexedPoint,Kind::Line,Kind::Polygon].into_iter().enumerate() {
            entries.push(Entry { name_id:(i%2) as u32, section_id:0, position:Coord { lon:12,lat:-34 },
                bounds:[12,-34,12,-34], type_code:0x11601,kind,level:0,bits:24 });
        }
        // A continuous line crossing the dateline has a canonical anchor.
        entries[2].bounds = [8_388_607,-35,8_388_612,-30];
        entries[2].position.lon = -8_388_606;
        let all = Counts { features:5,vertices:10,named_features:4,associations:4,points:2,lines:1,polygons:1 };
        let mut statistics = Statistics { subdivisions:1,all,finest:all,..Statistics::default() };
        statistics.levels.insert((0,24),all);
        statistics.dedup.matching_time = Duration::from_nanos(123);
        statistics.line_merge.geometry_limit = true;
        statistics.line_merge.skipped_associations = 1;
        statistics.polygon_merge.processing_time = Duration::from_nanos(456);
        SearchIndex { names,entries,sections:vec!["A.TRE".into()],statistics }
    }
    fn bytes(index: &SearchIndex) -> Vec<u8> {
        encode(Vec::new(),SOURCE,IndexOptions::default(),index,None).unwrap()
    }
    fn read(b: &[u8]) -> io::Result<SearchIndex> {
        decode(b,b.len() as u64,SOURCE,IndexOptions::default(),None)
    }
    fn repair_checksum(b: &mut [u8]) {
        let end=b.len()-8;
        let mut h=FNV_OFFSET;
        hash_bytes(&mut h,&b[..end]);
        b[end..].copy_from_slice(&h.to_le_bytes());
    }

    #[test]
    fn roundtrip_every_kind_dictionary_bounds_and_diagnostics() {
        let index = fixture();
        let b = bytes(&index);
        let loaded = read(&b).unwrap();
        assert_eq!(loaded,index);
        assert_eq!(loaded.matching_entries("БЕРЕЗ").collect::<Vec<_>>(),index.matching_entries("берёз").collect::<Vec<_>>());
        assert_eq!(loaded.matching_entries("alt").count(),2);
    }
    #[test]
    fn rejects_different_source_options_and_versions() {
        let b=bytes(&fixture());
        assert!(decode(b.as_slice(),b.len() as u64,Stamp { hash:1,..SOURCE },IndexOptions::default(),None).is_err());
        assert!(decode(b.as_slice(),b.len() as u64,SOURCE,IndexOptions { liza_water_codes:true,..IndexOptions::default() },None).is_err());
        for offset in [8,12] {
            let mut changed=b.clone(); changed[offset]^=1; repair_checksum(&mut changed);
            assert!(read(&changed).is_err());
        }
    }
    #[test]
    fn rejects_truncation_trailing_data_and_checksum_errors() {
        let b=bytes(&fixture());
        for end in [0,47,b.len()-8,b.len()-1] { assert!(read(&b[..end]).is_err()); }
        let mut trailing=b.clone(); trailing.push(0); assert!(read(&trailing).is_err());
        let mut changed=b; let last=changed.len()-1; changed[last]^=1;
        assert!(read(&changed).unwrap_err().to_string().contains("checksum"));
    }
    #[test]
    fn rejects_malicious_table_counts_and_invalid_references_even_with_checksum() {
        let b=bytes(&fixture());
        for offset in [36,40,44] {
            let mut changed=b.clone(); changed[offset..offset+4].copy_from_slice(&u32::MAX.to_le_bytes());
            repair_checksum(&mut changed); assert!(read(&changed).is_err());
        }
        let first=b.len()-8-4*ENTRY_SIZE;
        for offset in [0,4,36,37,38,39] {
            let mut changed=b.clone(); changed[first+offset]=255;
            repair_checksum(&mut changed); assert!(read(&changed).is_err());
        }
    }
    #[test]
    fn empty_dictionary_and_index_are_valid() {
        let index=SearchIndex { names:vec![],entries:vec![],sections:vec!["A.TRE".into()],statistics:Statistics::default() };
        assert_eq!(read(&bytes(&index)).unwrap(),index);
    }
    #[test]
    fn cancellation_during_streaming_is_not_a_valid_partial_index() {
        struct CancelWriter<'a>(&'a AtomicBool);
        impl Write for CancelWriter<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.store(true, Ordering::Relaxed);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }
        struct CancelReader<'a> { inner: &'a [u8], cancel: &'a AtomicBool }
        impl Read for CancelReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.inner.read(buf)?;
                self.cancel.store(true, Ordering::Relaxed);
                Ok(n)
            }
        }
        let cancel = AtomicBool::new(false);
        let index = fixture();
        let result = encode(CancelWriter(&cancel), SOURCE, IndexOptions::default(), &index, Some(&cancel));
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Interrupted));
        cancel.store(false, Ordering::Relaxed);
        let b = bytes(&index);
        let reader = CancelReader { inner: &b, cancel: &cancel };
        let result = decode(reader, b.len() as u64, SOURCE, IndexOptions::default(), Some(&cancel));
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::Interrupted));
    }

    #[test]
    fn failed_write_leaves_previous_cache_and_cleans_temp() {
        let path=std::env::temp_dir().join(format!("foxy-index-cache-test-{}-{}",std::process::id(),TEMP_SEQUENCE.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();
        struct Guard(PathBuf);
        impl Drop for Guard { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }
        let _guard=Guard(path.clone());
        let target=path.join("test.img.idx");
        let index=fixture();
        save_file(&target,SOURCE,IndexOptions::default(),&index,None).unwrap();
        let original=fs::read(&target).unwrap();
        let mut bad=fixture(); bad.sections.clear();
        assert!(save_file(&target,SOURCE,IndexOptions::default(),&bad,None).is_err());
        assert_eq!(fs::read(&target).unwrap(),original);
        assert_eq!(fs::read_dir(&path).unwrap().count(),1);
        // Replacing a previous index is also allowed.
        save_file(&target,SOURCE,IndexOptions::default(),&index,None).unwrap();
        assert_eq!(load_file(&target,SOURCE,IndexOptions::default(),None).unwrap(),index);
    }
}
