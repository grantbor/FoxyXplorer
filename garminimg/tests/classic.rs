use garminimg::{Img, Tre, degrees};
use std::{fs::{self, OpenOptions}, io::Write, path::PathBuf, sync::atomic::{AtomicU64, Ordering}};

const BLOCK: usize = 512;
static COUNTER: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new(bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("garminimg-{}-{}.img", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
        let mut file = OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        file.write_all(bytes).unwrap();
        Self(path)
    }
    fn open(&self) -> std::io::Result<Img> { Img::open(&self.0) }
}
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
}
fn put16(b: &mut [u8], p: usize, n: u16) { b[p..p+2].copy_from_slice(&n.to_le_bytes()); }
fn put32(b: &mut [u8], p: usize, n: u32) { b[p..p+4].copy_from_slice(&n.to_le_bytes()); }
fn put24(b: &mut [u8], p: usize, n: i32) { b[p..p+3].copy_from_slice(&n.to_le_bytes()[..3]); }
fn entry(b: &mut [u8], name: &[u8; 11], size: u32, part: u16, blocks: &[u16]) {
    b.fill(0);
    b[0] = 1;
    b[1..12].copy_from_slice(name);
    put32(b, 12, size);
    put16(b, 17, part);
    b[32..].fill(0xff);
    for (i, &v) in blocks.iter().enumerate() { put16(b, 32+i*2, v); }
}
fn sector(b: &mut [u8], n: usize) -> &mut [u8] { &mut b[n*BLOCK..(n+1)*BLOCK] }
fn disk() -> Vec<u8> {
    let mut b = vec![0; 10*BLOCK];
    b[16..23].copy_from_slice(b"DSKIMG\0");
    b[0x41..0x47].copy_from_slice(b"GARMIN");
    b[0x40] = 2;
    b[0x61] = 9;
    entry(sector(&mut b, 2), b"           ", 6*512, 0, &[0,1,2,3,4,5]);
    b[2*BLOCK+16] = 3;
    entry(sector(&mut b, 3), b"A       TRE", 91, 0, &[6]);
    entry(sector(&mut b, 4), b"A       RGN", 41, 0, &[8]);
    entry(sector(&mut b, 5), b"STYLE   TYP", 3, 0, &[9]);
    let t = sector(&mut b, 6);
    put16(t, 0, 49);
    t[2..12].copy_from_slice(b"GARMIN TRE");
    put24(t, 21, 1000); put24(t, 24, 2000); put24(t, 27, -1000); put24(t, 30, -2000);
    put32(t, 33, 49); put32(t, 37, 8);
    put32(t, 41, 57); put32(t, 45, 34);
    t[49..57].copy_from_slice(&[0x81, 22, 1, 0, 0, 24, 1, 0]);
    t[60] = 0x40; put24(t, 61, -12); put24(t, 64, 34);
    put16(t, 67, 0x8005); put16(t, 69, 6); put16(t, 71, 2);
    put24(t, 73, 4); t[76] = 0x80;
    put32(t, 87, 12);
    let r = sector(&mut b, 8);
    put16(r, 0, 29); r[2..12].copy_from_slice(b"GARMIN RGN");
    put32(r, 21, 29); put32(r, 25, 12);
    sector(&mut b, 9)[..3].copy_from_slice(b"typ");
    b
}

#[test]
fn inspect_classic_tre() {
    let fixture = Fixture::new(&disk());
    let mut img = fixture.open().unwrap();
    assert_eq!(img.files().count(), 3);
    assert_eq!(img.block_size(), 512);
    let t = Tre::read(&mut img, "a.tre").unwrap();
    assert_eq!(t.levels.len(), 2);
    assert!(t.levels[0].inherited);
    assert_eq!(t.subdivisions.len(), 2);
    assert_eq!(t.bounds.west, -2000);
    assert_eq!(t.rgn_data, 29..41);
    assert_eq!(t.subdivisions[0].rgn, 0..4);
    assert_eq!(t.subdivisions[1].rgn, 4..12);
    assert_eq!(t.subdivisions[0].next_level, Some(2));
    assert_eq!(t.subdivisions[0].bounds().west, -32);
    assert_eq!(t.subdivisions[0].bounds().north, 58);
    assert!(t.subdivisions[0].last_in_chain);
    assert_eq!(degrees(-4_194_304), -90.0);
}

#[test]
fn reads_fragmented_xor_encoded_subfile_across_blocks() {
    let mut b = disk();
    // Replace TRE and RGN entries with two FAT parts of a fragmented file.
    entry(sector(&mut b, 3), b"DATA    BIN", 700, 0, &[8]);
    entry(sector(&mut b, 4), b"DATA    BIN", 0, 1, &[6]);
    sector(&mut b, 8).fill(0x12);
    sector(&mut b, 6).fill(0x34);
    for byte in &mut b { *byte ^= 0xa5; }
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    let mut out = [0; 4];
    img.read_range("data.bin", 510, &mut out).unwrap();
    assert_eq!(out, [0x12,0x12,0x34,0x34]);
    assert_eq!(img.xor_byte(), 0xa5);
    assert!(img.read_range("DATA.BIN", 698, &mut out).is_err());
    assert!(img.read_range("DATA.BIN", u64::MAX, &mut out).is_err());
}

#[test]
fn rejects_overlapping_blocks() {
    let mut b = disk();
    put16(sector(&mut b, 4), 32, 6);
    assert!(Fixture::new(&b).open().is_err());
}

#[test]
fn rejects_missing_and_invalid_blocks() {
    let mut b = disk();
    put16(sector(&mut b, 4), 32, u16::MAX);
    assert!(Fixture::new(&b).open().is_err());
    put16(sector(&mut b, 4), 32, 100);
    assert!(Fixture::new(&b).open().is_err());
    put16(sector(&mut b, 4), 32, 2);
    assert!(Fixture::new(&b).open().is_err());
}

#[test]
fn rejects_bad_fat_continuation() {
    let mut b = disk();
    put16(sector(&mut b, 3), 17, 1);
    assert!(Fixture::new(&b).open().is_err());
}

#[test]
fn rejects_out_of_range_tre_table() {
    let mut b = disk();
    put32(sector(&mut b, 6), 41, u32::MAX);
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    assert!(Tre::read(&mut img, "A.TRE").is_err());
}

#[test]
fn rejects_decreasing_and_out_of_range_rgn_offsets() {
    let mut b = disk();
    put24(sector(&mut b, 6), 57, 8);
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    assert!(Tre::read(&mut img, "A.TRE").is_err());
    put24(sector(&mut b, 6), 57, 0);
    put32(sector(&mut b, 6), 87, 13);
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    assert!(Tre::read(&mut img, "A.TRE").is_err());
}

#[test]
fn refuses_locked_tre() {
    let mut b = disk();
    sector(&mut b, 6)[13] = 0x80;
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    assert_eq!(Tre::read(&mut img, "A.TRE").unwrap_err().kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn reads_standard_geometry_through_container() {
    let mut b = disk();
    // First subdivision: a single point. Second: one short line.
    let t = sector(&mut b, 6);
    t[60] = 0x10;
    put24(t, 73, 8);
    t[76] = 0x40;
    put32(t, 87, 19);
    put32(sector(&mut b, 4), 12, 48);
    let r = sector(&mut b, 8);
    put32(r, 25, 19);
    r[29..37].copy_from_slice(&[0x01,0,0,0,2,0,3,0]);
    r[37..48].copy_from_slice(&[0x02,0,0,0,0,0,0,0,1,0,0x6d]);
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    let t = Tre::read(&mut img, "A.TRE").unwrap();
    let f = t.standard_features(&mut img, 0).unwrap();
    assert_eq!(f[0].vertices, [garminimg::Coord { lon: -4, lat: 46 }]);
    let f = t.standard_features(&mut img, 1).unwrap();
    assert_eq!(f[0].vertices, [garminimg::Coord {lon:0,lat:0}, garminimg::Coord {lon:2,lat:-1}]);
    assert!(t.standard_features(&mut img, 2).is_err());
}

#[test]
fn extended_point_index_reads_only_requested_subdivision() {
    use garminimg::{ExtendedRgn, Kind};
    let mut b = disk();
    put32(sector(&mut b,3),12,195);
    put32(sector(&mut b,4),12,143);
    let t = sector(&mut b,6);
    t.copy_within(49..91,138);
    t[49..138].fill(0);
    put16(t,0,138);
    put32(t,33,138); put32(t,41,146);
    put32(t,0x7c,180); put32(t,0x80,15); put16(t,0x84,5); put32(t,0x86,4);
    put32(t,190,6); // terminal point offset; first subdivision empty
    let r = sector(&mut b,8);
    put16(r,0,125); put32(r,21,125);
    put32(r,85,137); put32(r,89,6);
    r[137..143].copy_from_slice(&[0x16,1,3,0,4,0]);
    let fixture = Fixture::new(&b);
    let mut img = fixture.open().unwrap();
    let tre = Tre::read(&mut img,"A.TRE").unwrap();
    let index = ExtendedRgn::read(&mut img,&tre).unwrap();
    assert!(index.features(&mut img,&tre,0).unwrap().is_empty());
    let f = index.features(&mut img,&tre,1).unwrap();
    assert_eq!(f.len(),1); assert_eq!(f[0].kind,Kind::Point);
    assert_eq!(f[0].type_code,0x11601);
    assert_eq!((f[0].vertices[0].lon,f[0].vertices[0].lat),(3,4));
    assert!(index.features(&mut img,&tre,2).is_err());
}

// A valid classic map with one town point in the non-inherited level.
fn town_map() -> Vec<u8> {
    let mut b = disk();
    let t = sector(&mut b, 6);
    t[60] = 0x10;
    put24(t, 73, 8);
    t[76] = 0x10;
    put32(t, 87, 16);
    put32(sector(&mut b, 4), 12, 45);
    let r = sector(&mut b, 8);
    put32(r, 25, 16);
    r[29..45].copy_from_slice(&[5,0,0,0,0,0,0,0,5,0,0,0,0,0,0,0]);
    b
}

#[test]
fn renderer_accepts_classic_img_without_typ_and_styles_geometry() {
    use garminimg::{Surface, render::{MapRenderer, Profile, View}};
    let mut b = town_map();
    // Remove only the FAT entry for TYP; the unused block is harmless.
    sector(&mut b, 5).fill(0);
    let fixture = Fixture::new(&b);
    let mut renderer = MapRenderer::open(&fixture.0).unwrap();
    assert!(!renderer.liza_style());
    assert!(!renderer.liza_tooltips());
    let v = View::new(-0.02,-0.01,0.02,0.01,800.0).unwrap();
    let scene = renderer.render_geometry_scene(&v,&v,Profile::Foxy).unwrap();
    assert_eq!(scene.items.len(),1);
    assert_eq!(scene.items[0].key,(2,0x0500));
    assert!(matches!(&scene.styles[&(2,0x0500)].day,Surface::Icon(_)));
    assert_eq!(scene.text.fallback,0);
}

#[test]
fn renderer_with_typ_preserves_family_and_missing_record_policy() {
    use garminimg::render::{MapRenderer, Profile, View};
    let mut b = town_map();
    // A valid but empty TYP with the known LizaAlert identity. Its missing
    // town symbol must retain the old fallback, not the new universal icon.
    entry(sector(&mut b, 5), b"LIZAALERTYP", 0x5b, 0, &[9]);
    let t = sector(&mut b, 9);
    t.fill(0);
    put16(t,0,0x5b);
    t[2..12].copy_from_slice(b"GARMIN TYP");
    put16(t,0x15,1251);
    put16(t,0x2f,777);
    put16(t,0x31,1);
    let fixture = Fixture::new(&b);
    let mut renderer = MapRenderer::open(&fixture.0).unwrap();
    assert!(renderer.liza_style());
    assert!(renderer.liza_tooltips());
    let v = View::new(-0.02,-0.01,0.02,0.01,800.0).unwrap();
    let scene = renderer.render_geometry_scene(&v,&v,Profile::Foxy).unwrap();
    assert_eq!(scene.items.len(),1);
    assert!(scene.styles.is_empty());
    assert_eq!(scene.text.fallback,1);
    assert_eq!(scene.text.fallback_types,vec![(2,0x0500)]);
}

#[test]
fn renderer_does_not_treat_invalid_or_multiple_typs_as_missing() {
    use garminimg::render::MapRenderer;
    let mut b = disk();
    let fixture = Fixture::new(&b);
    assert!(MapRenderer::open(&fixture.0).is_err()); // deliberately truncated TYP
    entry(sector(&mut b, 4), b"OTHER   TYP", 3, 0, &[8]);
    let fixture = Fixture::new(&b);
    let err = MapRenderer::open(&fixture.0).err().unwrap();
    assert!(err.to_string().contains("at most one embedded TYP"));
}

#[test]
fn station_zoom_filters_scene_labels_and_tiles_consistently() {
    use garminimg::render::{MapRenderer, Profile, View};
    let mut b=town_map();
    // Replace the TYP with a minimal LBL table, and the town in the
    // non-inherited level with one railway station and one bus stop.
    let strings=b"\0Station\0Bus\0";
    entry(sector(&mut b,5),b"A       LBL",96+strings.len() as u32,0,&[9]);
    let lbl=sector(&mut b,9);
    lbl.fill(0);
    put16(lbl,0,96);
    lbl[2..12].copy_from_slice(b"GARMIN LBL");
    put32(lbl,21,96);
    put32(lbl,25,strings.len() as u32);
    lbl[30]=9; // byte-oriented ASCII
    lbl[96..96+strings.len()].copy_from_slice(strings);
    put32(sector(&mut b,6),87,26);
    put32(sector(&mut b,4),12,55);
    let r=sector(&mut b,8);
    put32(r,25,26);
    r[37..55].copy_from_slice(&[
        0x2f,1,0,0x80,0,0,0,0,0x17, // railway station
        0x2f,9,0,0x80,100,0,0,0,0x08, // bus stop
    ]);
    let fixture=Fixture::new(&b);
    let mut renderer=MapRenderer::open(&fixture.0).unwrap();
    let view=|scale:f64| {
        let dx=(800.0*scale/6_378_137.0).to_degrees();
        View::new(-dx/2.0,-dx/4.0,dx/2.0,dx/4.0,800.0).unwrap()
    };
    let near=view(10.30);
    let far=view(12.87);
    let station=(2,0x2f17);
    let bus=(2,0x2f08);
    let scene=renderer.render_scene(&near,None,Profile::Foxy).unwrap();
    assert!(scene.items.iter().any(|i|i.key==station && i.name=="Station"));
    assert!(scene.items.iter().any(|i|i.key==bus && i.name=="Bus"));
    let scene=renderer.render_full_scene(&far,None,Profile::Foxy).unwrap();
    assert_eq!(scene.items.len(),1);
    assert_eq!(scene.items[0].key,bus);
    assert!(!scene.styles.contains_key(&station));
    assert!(!scene.placed_labels.iter().any(|l|l.name=="Station"));
    // Tiles use the parent viewport's zoom, even if their own view differs.
    let tile=renderer.render_geometry_scene(&near,&far,Profile::Foxy).unwrap();
    assert_eq!(tile.items.len(),1);
    assert_eq!(tile.items[0].key,bus);
    let tile=renderer.render_geometry_scene(&far,&near,Profile::Foxy).unwrap();
    assert!(tile.items.iter().any(|i|i.key==station));
    assert_eq!(renderer.lod_signature(&near),renderer.lod_signature(&far));
    assert_ne!(renderer.geometry_lod_signature(&near),renderer.geometry_lod_signature(&far));
    // Do not limit the raw Day/Night diagnostic profiles.
    assert!(renderer.render_scene(&far,None,Profile::Day).unwrap().items.iter().any(|i|i.key==station));
}

#[test]
fn rejects_non_regular_img_paths_before_opening() {
    assert_eq!(Img::open(std::env::temp_dir()).unwrap_err().kind(),std::io::ErrorKind::InvalidData);
    #[cfg(unix)]
    assert_eq!(Img::open("/dev/null").unwrap_err().kind(),std::io::ErrorKind::InvalidData);
}

#[test]
fn cancelled_jobs_do_not_poison_the_reader() {
    use garminimg::render::{MapRenderer, Profile, View};
    use std::{io::ErrorKind, sync::atomic::AtomicBool};
    let mut b=town_map();
    // Use a minimal valid LBL so both interactive render paths can run.
    entry(sector(&mut b,5),b"A       LBL",97,0,&[9]);
    let lbl=sector(&mut b,9);
    lbl.fill(0);
    put16(lbl,0,96);
    lbl[2..12].copy_from_slice(b"GARMIN LBL");
    put32(lbl,21,96);
    put32(lbl,25,1);
    lbl[30]=9;
    let fixture=Fixture::new(&b);
    let cancel=AtomicBool::new(true);
    assert_eq!(MapRenderer::open_cancellable(&fixture.0,&cancel).unwrap_err().kind(),ErrorKind::Interrupted);
    cancel.store(false,Ordering::Relaxed);
    let mut renderer=MapRenderer::open_cancellable(&fixture.0,&cancel).unwrap();
    let v=View::new(-0.02,-0.01,0.02,0.01,800.0).unwrap();
    cancel.store(true,Ordering::Relaxed);
    assert_eq!(renderer.render_scene_cancellable(&v,Profile::Foxy,&cancel).unwrap_err().kind(),ErrorKind::Interrupted);
    assert_eq!(renderer.render_geometry_scene_cancellable(&v,&v,Profile::Foxy,&cancel).unwrap_err().kind(),ErrorKind::Interrupted);
    cancel.store(false,Ordering::Relaxed);
    let scene=renderer.render_scene_cancellable(&v,Profile::Foxy,&cancel).unwrap();
    assert_eq!(scene.items.len(),1);
    assert_eq!(scene.items[0].key,(2,0x0500));
    let scene=renderer.render_geometry_scene_cancellable(&v,&v,Profile::Foxy,&cancel).unwrap();
    assert_eq!(scene.items.len(),1);
    assert_eq!(scene.items[0].key,(2,0x0500));
}

// A CP1251 label shared by points on both levels of a classic map.
fn named_town_map() -> Vec<u8> {
    let mut b = town_map();
    let text = [0, 0xc1, 0xe5, 0xf0, 0xb8, 0xe7, 0xee, 0xe2, 0xea, 0xe0, 0];
    entry(sector(&mut b, 5), b"A       LBL", 172 + text.len() as u32, 0, &[9]);
    let lbl = sector(&mut b, 9);
    lbl.fill(0);
    put16(lbl, 0, 172);
    lbl[2..12].copy_from_slice(b"GARMIN LBL");
    put32(lbl, 21, 172);
    put32(lbl, 25, text.len() as u32);
    lbl[30] = 9;
    put16(lbl, 170, 1251);
    lbl[172..172 + text.len()].copy_from_slice(&text);
    let r = sector(&mut b, 8);
    r[30] = 1;
    r[38] = 1;
    b
}

#[test]
fn name_index_reads_both_levels_and_extended_geometry_without_typ() {
    use garminimg::{Coord, index::SearchIndex};
    let mut b = named_town_map();
    // Add a named extended point to the second subdivision, retaining both
    // standard points and their labels from the original fixture.
    put32(sector(&mut b, 3), 12, 195);
    put32(sector(&mut b, 4), 12, 150);
    let t = sector(&mut b, 6);
    t.copy_within(49..91, 138);
    t[49..138].fill(0);
    put16(t, 0, 138);
    put32(t, 33, 138); put32(t, 41, 146);
    put32(t, 0x7c, 180); put32(t, 0x80, 15); put16(t, 0x84, 5); put32(t, 0x86, 4);
    put32(t, 190, 9);
    let r = sector(&mut b, 8);
    r.copy_within(29..45, 125);
    r[29..125].fill(0);
    put16(r, 0, 125); put32(r, 21, 125);
    put32(r, 85, 141); put32(r, 89, 9);
    r[141..150].copy_from_slice(&[0x16, 0x21, 3, 0, 4, 0, 1, 0, 0]);
    let fixture = Fixture::new(&b);
    let index = SearchIndex::build(&mut fixture.open().unwrap()).unwrap();
    assert_eq!(index.sections(), &["A.TRE".to_string()]);
    assert_eq!(index.names().len(), 1);
    assert_eq!(index.names()[0].text, "Берёзовка");
    assert_eq!(index.statistics.subdivisions, 2);
    assert_eq!(index.statistics.all.features, 3);
    assert_eq!(index.statistics.all.named_features, 3);
    assert_eq!(index.statistics.all.associations, 3);
    assert_eq!(index.statistics.finest.named_features, 2);
    assert_eq!(index.statistics.levels[&(1, 22)].named_features, 1);
    assert_eq!(index.statistics.levels[&(0, 24)].named_features, 2);
    assert_eq!(index.matching_entries("БЕРЕЗ").count(), 3);
    assert_eq!(index.entries()[0].position, Coord { lon: -12, lat: 34 });
    assert_eq!(index.entries()[2].position, Coord { lon: 3, lat: 4 });
    assert_eq!(index.entries()[2].type_code, 0x11601);
}

#[test]
fn name_index_counts_unnamed_records_and_rejects_invalid_labels() {
    use garminimg::index::SearchIndex;
    let mut b = named_town_map();
    sector(&mut b, 8)[30] = 0;
    let fixture = Fixture::new(&b);
    let index = SearchIndex::build(&mut fixture.open().unwrap()).unwrap();
    assert_eq!(index.statistics.all.features, 2);
    assert_eq!(index.statistics.all.named_features, 1);
    assert_eq!(index.entries().len(), 1);
    sector(&mut b, 8)[30] = 0xff;
    let fixture = Fixture::new(&b);
    let error = SearchIndex::build(&mut fixture.open().unwrap()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("A.TRE subdivision 1"));
}

#[test]
fn name_index_inter_level_dedup_and_raw_mode() {
    use garminimg::{Coord, index::{IndexOptions, SearchIndex}};
    let mut b = named_town_map();
    // Same named point in both subdivisions; the finer coordinate is
    // two map units away, within the coarser level's quantization step.
    let t = sector(&mut b, 6);
    put24(t, 77, -10);
    put24(t, 80, 34);
    let fixture = Fixture::new(&b);
    let raw = SearchIndex::build_with_options(&mut fixture.open().unwrap(),
        IndexOptions { deduplicate: false, ..IndexOptions::default() }).unwrap();
    let index = SearchIndex::build(&mut fixture.open().unwrap()).unwrap();
    assert_eq!(raw.matching_entries("берез").count(), 2);
    assert_eq!(index.matching_entries("берез").count(), 1);
    assert_eq!(index.entries()[0].position, Coord { lon: -10, lat: 34 });
    assert_eq!(index.entries()[0].level, 0);
    assert_eq!(index.statistics.all, raw.statistics.all);
    assert_eq!(index.statistics.finest, raw.statistics.finest);
    assert_eq!(index.statistics.dedup.points, 1);
    assert_eq!(index.statistics.all.associations, index.entries().len() as u64 + index.statistics.dedup.removed());
}

#[test]
fn name_index_joins_lines_only_in_full_mode_and_preserves_other_geometry() {
    use garminimg::{Coord, Kind, index::{IndexOptions, SearchIndex}};
    let mut b = named_town_map();
    // Coarse subdivision keeps its named point. Replace the fine point
    // with two named line records with delta (2,-1) and a shared endpoint.
    let t = sector(&mut b,6);
    t[76] = 0x40;
    put32(t,87,30);
    put32(sector(&mut b,4),12,59);
    let r = sector(&mut b,8);
    put32(r,25,30);
    r[37..59].copy_from_slice(&[
        0x18,1,0,0,0,0,0,0,1,0,0x6d,
        0x18,1,0,0,2,0,0xff,0xff,1,0,0x6d,
    ]);
    let fixture = Fixture::new(&b);
    for options in [
        IndexOptions { deduplicate: false, ..IndexOptions::default() },
        IndexOptions { merge_lines: false, ..IndexOptions::default() },
    ] {
        let raw = SearchIndex::build_with_options(&mut fixture.open().unwrap(),options).unwrap();
        assert_eq!(raw.entries().len(),3);
        assert_eq!(raw.statistics.line_merge.removed,0);
    }
    let merged = SearchIndex::build(&mut fixture.open().unwrap()).unwrap();
    assert_eq!(merged.statistics.all.associations,3);
    assert_eq!(merged.statistics.line_merge.removed,1);
    assert_eq!(merged.statistics.line_merge.input_vertices,4);
    assert_eq!(merged.statistics.dedup.removed(),0);
    assert_eq!(merged.entries().len(),2);
    let line = merged.entries().iter().find(|e| e.kind==Kind::Line).unwrap();
    assert_eq!(line.bounds,[0,-2,4,0]);
    assert_eq!(line.position,Coord { lon:2,lat:-1 });
    assert!(merged.entries().iter().any(|e| e.kind==Kind::Point));
    assert_eq!(merged.matching_entries("берез").count(),2);
}

#[test]
fn name_index_joins_polygons_at_subdivision_seam_and_can_disable_it() {
    use garminimg::{Kind, index::{IndexOptions, SearchIndex}};
    let mut b=named_town_map();
    // One coarse point plus two fine square polygons on adjacent TRE
    // subdivision rectangles [0,0,4,4] and [4,0,8,4].
    put32(sector(&mut b,3),12,105);
    put32(sector(&mut b,4),12,65);
    let t=sector(&mut b,6);
    put32(t,45,48);
    put16(t,55,2);
    put24(t,61,4); put24(t,64,4);
    put16(t,67,0x8002); put16(t,69,2);
    for (p,offset,x,last) in [(73,8,2,false),(87,22,6,true)] {
        put24(t,p,offset); t[p+3]=0x80;
        put24(t,p+4,x); put24(t,p+7,2);
        put16(t,p+10,if last {0x8002} else {2}); put16(t,p+12,2);
    }
    put32(t,101,36);
    let r=sector(&mut b,8);
    put32(r,25,36);
    // Mixed-sign 4-bit coordinate deltas: (4,0),(0,4),(-4,0).
    let polygon=[3,1,0,0,0xfe,0xff,0xfe,0xff,4,0x11,0x10,0x00,0x31,0x00];
    r[37..51].copy_from_slice(&polygon);
    r[51..65].copy_from_slice(&polygon);
    let fixture=Fixture::new(&b);
    for options in [
        IndexOptions {deduplicate:false,..IndexOptions::default()},
        IndexOptions {merge_polygons:false,..IndexOptions::default()},
    ] {
        let index=SearchIndex::build_with_options(&mut fixture.open().unwrap(),options).unwrap();
        assert_eq!(index.entries().len(),3);
        assert_eq!(index.statistics.polygon_merge.removed,0);
        let mut boxes: Vec<_>=index.entries().iter().filter(|e|e.kind==Kind::Polygon).map(|e|e.bounds).collect();
        boxes.sort(); assert_eq!(boxes,vec![[0,0,4,4],[4,0,8,4]]);
    }
    let index=SearchIndex::build(&mut fixture.open().unwrap()).unwrap();
    assert_eq!(index.statistics.all.associations,3);
    assert_eq!(index.statistics.polygon_merge.removed,1);
    assert_eq!(index.statistics.polygon_merge.input_vertices,8);
    assert_eq!(index.entries().len(),2);
    assert!(index.entries().iter().any(|e|e.kind==Kind::Polygon && e.bounds==[0,0,8,4]));
    assert_eq!(index.matching_entries("берез").count(),2);
}

#[test]
fn name_index_sidecar_roundtrip_and_same_size_img_change() {
    use garminimg::index::{IndexOptions, SearchIndex, cache::{Source, sidecar_path}};
    let original=named_town_map();
    let fixture=Fixture::new(&original);
    let cache=sidecar_path(&fixture.0);
    struct CacheGuard(PathBuf);
    impl Drop for CacheGuard { fn drop(&mut self) { let _=fs::remove_file(&self.0); } }
    let _guard=CacheGuard(cache.clone());
    let mut source=Source::open(&fixture.0).unwrap();
    let options=IndexOptions::default();
    assert_eq!(source.cache_path(),cache.as_path());
    assert_eq!(source.load(options).unwrap_err().kind(),std::io::ErrorKind::NotFound);
    let index=SearchIndex::build_with_options(&mut source.reader().unwrap(),options).unwrap();
    source.save(options,&index).unwrap();
    assert_eq!(fs::read(&fixture.0).unwrap(),original);
    assert_eq!(Source::open(&fixture.0).unwrap().load(options).unwrap(),index);
    let saved=fs::read(&cache).unwrap();
    let mut changed=original.clone();
    // Change a byte in the TYP/unused sector without changing file length.
    let last=changed.len()-1; changed[last]^=1;
    fs::write(&fixture.0,&changed).unwrap();
    assert_eq!(changed.len(),original.len());
    assert!(Source::open(&fixture.0).unwrap().load(options).is_err());
    assert!(source.save(options,&index).is_err());
    assert_eq!(fs::read(&cache).unwrap(),saved);
}

#[test]
fn cancellable_index_api_preserves_cache_and_never_returns_partial_index() {
    use garminimg::index::{IndexOptions, SearchIndex, cache::{Source, sidecar_path}};
    use std::{io::ErrorKind, sync::atomic::{AtomicBool, Ordering}};
    let original = named_town_map();
    let fixture = Fixture::new(&original);
    let cache = sidecar_path(&fixture.0);
    struct CacheGuard(PathBuf);
    impl Drop for CacheGuard { fn drop(&mut self) { let _ = fs::remove_file(&self.0); } }
    let _guard = CacheGuard(cache.clone());
    let options = IndexOptions::default();
    let cancel = AtomicBool::new(true);
    assert!(matches!(Source::open_cancellable(&fixture.0, &cancel), Err(e) if e.kind() == ErrorKind::Interrupted));
    cancel.store(false, Ordering::Relaxed);
    let mut source = Source::open_cancellable(&fixture.0, &cancel).unwrap();
    let mut reader = source.reader().unwrap();
    let index = SearchIndex::build_cancellable(&mut reader, options, &cancel).unwrap();
    source.save_cancellable(options, &index, &cancel).unwrap();
    assert_eq!(source.load_cancellable(options, &cancel).unwrap(), index);
    let saved = fs::read(&cache).unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(SearchIndex::build_cancellable(&mut reader, options, &cancel).unwrap_err().kind(), ErrorKind::Interrupted);
    assert_eq!(source.load_cancellable(options, &cancel).unwrap_err().kind(), ErrorKind::Interrupted);
    assert_eq!(source.save_cancellable(options, &index, &cancel).unwrap_err().kind(), ErrorKind::Interrupted);
    assert_eq!(fs::read(&cache).unwrap(), saved);
    assert_eq!(fs::read(&fixture.0).unwrap(), original);
}
