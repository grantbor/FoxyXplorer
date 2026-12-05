//! Read-only AlpineQuest TRK import. Modern MultiTrack v1 follows the public
//! Psyberia landmark specification (update 10, 2023-05-20):
//! https://psyberia.net/res/specs/psyberia_landmarks_files_specs.pdf
//! Legacy v2/v3 layout cross-checked against the published format descriptions
//! in apq2gpx and alp2gpx (linked from the AlpineQuest FAQ).
//! WGS84 ellipsoidal heights are retained as recorded, not converted to MSL.

use crate::{GeoData, GeoError, Track, TrackPoint, Waypoint};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version { Legacy2, Legacy3, Multi1 }

fn invalid(reason: impl Into<String>) -> GeoError {
    GeoError::WrongFormat(format!("AlpineQuest TRK: {}", reason.into()))
}

// A reader is always bounded by its containing structure. Never allocate
// storage based solely on a file-supplied count or length.
struct Reader<'a> { remaining: &'a [u8] }
impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { remaining: bytes } }
    fn take(&mut self, n: usize) -> Result<&'a [u8], GeoError> {
        if n > self.remaining.len() { return Err(invalid("truncated structure")); }
        let (head, tail) = self.remaining.split_at(n);
        self.remaining = tail;
        Ok(head)
    }
    fn int(&mut self) -> Result<i32, GeoError> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn long(&mut self) -> Result<i64, GeoError> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn length(&mut self) -> Result<usize, GeoError> {
        usize::try_from(self.int()?).map_err(|_| invalid("negative length"))
    }
    fn count(&mut self, min_size: usize, absent: bool) -> Result<usize, GeoError> {
        let n = self.int()?;
        if absent && n == -1 { return Ok(0); }
        let n = usize::try_from(n).map_err(|_| invalid("negative count"))?;
        if n > self.remaining.len() / min_size { return Err(invalid("count exceeds available data")); }
        Ok(n)
    }
    fn string(&mut self, size: usize) -> Result<&'a str, GeoError> {
        std::str::from_utf8(self.take(size)?).map_err(|_| invalid("invalid UTF-8 metadata"))
    }
    fn sized_string(&mut self) -> Result<&'a str, GeoError> {
        let size = self.length()?;
        self.string(size)
    }
    fn finish(&self) -> Result<(), GeoError> {
        if self.remaining.is_empty() { Ok(()) } else { Err(invalid("unexpected trailing data")) }
    }
}

#[derive(Default)]
struct Metadata { name: String, description: String }

// Metadata entries contain a UTF-8 key, a type/length, and the payload.
// Return whether a content block is present (as opposed to the -1 marker).
fn metadata_content(r: &mut Reader<'_>, modern: bool, out: &mut Metadata) -> Result<bool, GeoError> {
    let n = r.int()?;
    if n == -1 { return Ok(false); }
    let n = usize::try_from(n).map_err(|_| invalid("negative metadata count"))?;
    if n > r.remaining.len() / 8 { return Err(invalid("metadata count exceeds available data")); }
    for _ in 0..n {
        let key = r.sized_string()?;
        match r.int()? {
            -1 => { r.take(1)?; }
            -2 | -3 => { r.take(8)?; }
            -4 => { let size = r.length()?; r.take(size)?; }
            size if size >= 0 => {
                let text = r.string(size as usize)?;
                match key {
                    "name" => out.name = text.to_owned(),
                    "desc" | "description" | "file_desc" if out.description.is_empty() => {
                        out.description = text.to_owned();
                    }
                    _ => {}
                }
            }
            _ => return Err(invalid("unsupported metadata type")),
        }
    }
    if modern { r.int()?; } // content revision
    Ok(true)
}

fn metadata(r: &mut Reader<'_>, version: Version) -> Result<Metadata, GeoError> {
    let mut out = Metadata::default();
    let present = metadata_content(r, version == Version::Multi1, &mut out)?;
    if version == Version::Legacy3 {
        // Legacy v3 carries a separate extension count even for empty metadata.
        // Non-empty legacy extensions are not documented by the available
        // reference implementations; reject rather than guess their layout.
        if !matches!(r.int()?, -1 | 0) {
            return Err(invalid("unsupported legacy metadata extensions"));
        }
    } else if version == Version::Multi1 && present {
        let n = r.count(8, true)?;
        for _ in 0..n {
            r.sized_string()?;
            metadata_content(r, true, &mut Metadata::default())?;
        }
    }
    Ok(out)
}

fn elevation(raw: i32) -> Option<f64> {
    (raw != -999_999_999).then_some(raw as f64 / 1000.0)
}
fn timestamp(raw: i64) -> Option<f64> {
    (raw != 0).then_some(raw as f64 / 1000.0)
}

fn location(r: &mut Reader<'_>, version: Version) -> Result<TrackPoint, GeoError> {
    let size = r.length()?;
    let mut p = Reader::new(r.take(size)?);
    let lon = p.int()? as f64 / 10_000_000.0;
    let lat = p.int()? as f64 / 10_000_000.0;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Err(invalid("coordinates outside WGS84 range"));
    }
    let mut point = TrackPoint { lat, lon, ele_m: None, time: None, hdop: None, speed_m_s: None };
    if version == Version::Multi1 {
        while !p.remaining.is_empty() {
            match p.take(1)?[0] {
                b'e' => point.ele_m = elevation(p.int()?),
                b't' => point.time = timestamp(p.long()?),
                // Accuracy is in metres, not HDOP. Do not mix the quantities.
                b'a' | b'p' | b'v' => { p.take(4)?; }
                b'b' => { p.take(1)?; }
                b'n' => { p.take(2)?; }
                b's' => { p.take(8)?; }
                tag => return Err(invalid(format!("unknown location value 0x{tag:02x}"))),
            }
        }
    } else {
        if !matches!(size, 20 | 24 | 28) { return Err(invalid("unsupported legacy location size")); }
        point.ele_m = elevation(p.int()?);
        point.time = timestamp(p.long()?);
        if size >= 24 { p.take(4)?; } // horizontal accuracy
        if size >= 28 { p.take(4)?; } // pressure
    }
    p.finish()?;
    Ok(point)
}

/// Read an AlpineQuest MultiTrack v1 or legacy TRK v2/v3. No writer is provided.
pub fn read(bytes: &[u8]) -> Result<GeoData, GeoError> {
    let mut r = Reader::new(bytes);
    let version = match r.int()? {
        0x5050_0e01 => Version::Multi1,
        2 => Version::Legacy2,
        3 => Version::Legacy3,
        _ => return Err(invalid("unsupported signature or version")),
    };
    let header_size = r.length()?;
    let mut header = Reader::new(r.take(header_size)?);
    let meta = if version == Version::Multi1 {
        metadata(&mut header, version)?; // technical metadata
        let user = metadata(&mut header, version)?;
        header.finish()?;
        user
    } else {
        // Legacy header contains summary statistics; its length is relative to
        // the position after the two initial ints. Use actual locations instead.
        metadata(&mut r, version)?
    };
    let mut data = GeoData::default();
    let n_waypoints = r.count(16, false)?;
    for _ in 0..n_waypoints {
        let meta = metadata(&mut r, version)?;
        let p = location(&mut r, version)?;
        data.waypoints.push(Waypoint {
            name: meta.name, description: meta.description,
            lat: p.lat, lon: p.lon, ele_m: p.ele_m, time: p.time,
            bg_color: [0, 255, 255], text_color: [0, 0, 0],
        });
    }
    let n_segments = r.count(8, false)?;
    let mut track = Track { name: meta.name, ..Default::default() };
    for _ in 0..n_segments {
        if version == Version::Legacy2 { r.int()?; } // reserved segment field
        else { metadata(&mut r, version)?; }
        let n_points = r.count(if version == Version::Multi1 { 12 } else { 24 }, false)?;
        let mut segment = Vec::new();
        for _ in 0..n_points { segment.push(location(&mut r, version)?); }
        track.segments.push(segment);
    }
    r.finish()?;
    if track.segments.iter().any(|s| !s.is_empty()) { data.tracks.push(track); }
    if data.tracks.is_empty() && data.waypoints.is_empty() { return Err(invalid("no geographic data")); }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn int(v: &mut Vec<u8>, n: i32) { v.extend(n.to_be_bytes()); }
    fn text(v: &mut Vec<u8>, s: &str) { int(v, s.len() as i32); v.extend(s.as_bytes()); }
    fn meta(v: &mut Vec<u8>, version: Version, name: &str) {
        int(v, 1); text(v, "name"); text(v, name);
        if version == Version::Multi1 { int(v, 7); }
        if version != Version::Legacy2 { int(v, -1); }
    }
    fn empty_meta(v: &mut Vec<u8>, version: Version) {
        int(v, -1);
        if version == Version::Legacy3 { int(v, -1); }
    }
    fn point(v: &mut Vec<u8>, version: Version, time: i64, lon: i32, alt: i32) {
        let mut p = Vec::new();
        int(&mut p, lon); int(&mut p, 550_000_000);
        if version == Version::Multi1 {
            p.push(b'a'); int(&mut p, 800);
            p.push(b'e'); int(&mut p, alt);
            p.push(b't'); p.extend(time.to_be_bytes());
            p.extend([b'b', 42, b'n', 21, 100, b's', 0, 3, 0, 2, 0, 0, 0, 0]);
            p.push(b'v'); int(&mut p, 1200);
            p.push(b'p'); int(&mut p, 1_000_000);
        } else {
            int(&mut p, alt); p.extend(time.to_be_bytes());
            int(&mut p, 8); int(&mut p, 1_000_000);
        }
        int(v, p.len() as i32); v.extend(p);
    }
    fn fixture(version: Version) -> Vec<u8> {
        let mut v = Vec::new();
        int(&mut v, match version { Version::Legacy2 => 2, Version::Legacy3 => 3, Version::Multi1 => 0x5050_0e01 });
        if version == Version::Multi1 {
            let mut h = Vec::new(); empty_meta(&mut h, version); meta(&mut h, version, "Track");
            int(&mut v, h.len() as i32); v.extend(h);
        } else {
            int(&mut v, 60); v.extend([0; 60]); meta(&mut v, version, "Track");
        }
        int(&mut v, 1); meta(&mut v, version, "Point");
        point(&mut v, version, 1_700_000_000_123, 830_000_000, -999_999_999);
        int(&mut v, 2);
        for (i, n) in [2, 1].into_iter().enumerate() {
            if version == Version::Legacy2 { int(&mut v, 0); } else { empty_meta(&mut v, version); }
            int(&mut v, n);
            for j in 0..n {
                point(&mut v, version, 1_700_000_000_123 + (i as i64 * 10 + j as i64) * 1000,
                      830_000_000 + j * 100, 123_456);
            }
        }
        v
    }
    #[test]
    fn reads_modern_and_legacy_tracks() {
        for version in [Version::Multi1, Version::Legacy2, Version::Legacy3] {
            let d = read(&fixture(version)).unwrap();
            assert_eq!(d.tracks.len(), 1);
            assert_eq!(d.tracks[0].name, "Track");
            assert_eq!(d.tracks[0].segments.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
            let p = &d.tracks[0].segments[0][0];
            assert_eq!((p.lat, p.lon, p.ele_m, p.time), (55.0, 83.0, Some(123.456), Some(1_700_000_000.123)));
            assert_eq!((p.hdop, p.speed_m_s), (None, None));
            assert_eq!(d.waypoints[0].name, "Point");
            assert_eq!(d.waypoints[0].ele_m, None);
        }
    }
    #[test]
    fn truncated_and_invalid_inputs_are_rejected() {
        for version in [Version::Multi1, Version::Legacy2, Version::Legacy3] {
            let bytes = fixture(version);
            for end in 0..bytes.len() { assert!(read(&bytes[..end]).is_err(), "prefix {end}"); }
        }
        let mut bytes = fixture(Version::Multi1);
        bytes[4..8].copy_from_slice(&i32::MAX.to_be_bytes());
        assert!(read(&bytes).is_err());
        assert!(read(b"not a TRK").is_err());
    }
    #[test]
    fn modern_optional_fields_and_metadata_extensions() {
        let mut p = Vec::new();
        int(&mut p, 8); int(&mut p, 830_000_000); int(&mut p, 550_000_000);
        let p = location(&mut Reader::new(&p), Version::Multi1).unwrap();
        assert_eq!((p.ele_m, p.time, p.hdop, p.speed_m_s), (None, None, None, None));
        let mut m = Vec::new();
        int(&mut m, 0); int(&mut m, 1); int(&mut m, 1);
        text(&mut m, "extension"); int(&mut m, 1); text(&mut m, "key");
        int(&mut m, -4); int(&mut m, 3); m.extend([1, 2, 3]); int(&mut m, 1);
        let mut r = Reader::new(&m);
        metadata(&mut r, Version::Multi1).unwrap(); r.finish().unwrap();
    }
    #[test]
    fn rejects_bad_coordinates_and_unknown_value_types() {
        let mut p = Vec::new(); int(&mut p, 8); int(&mut p, 1_900_000_000); int(&mut p, 0);
        assert!(location(&mut Reader::new(&p), Version::Multi1).is_err());
        p.clear(); int(&mut p, 9); int(&mut p, 0); int(&mut p, 0); p.push(b'z');
        assert!(location(&mut Reader::new(&p), Version::Multi1).is_err());
    }
}
