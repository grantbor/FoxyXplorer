//! Bounded, language-specific cache of sanitized Wikimapia data.
use super::{Bbox, Details, Place, MAX_VERTICES, MAX_PAGES, PAGE_SIZE};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::HashSet, fs, io::{Read, Write}, path::{Path, PathBuf}, time::{SystemTime, UNIX_EPOCH}};

const DAY: u64 = 86_400;
const FRESH: u64 = 14 * DAY;
const RETENTION: u64 = 90 * DAY;
const LIMIT: u64 = 500 * 1024 * 1024;
const MAX_FILE: u64 = 12 * 1024 * 1024;

pub(super) fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Stored<T> { pub saved: u64, pub value: T }
impl<T> Stored<T> {
    pub fn new(value: T) -> Self { Self { saved: now(), value } }
    pub fn age(&self) -> u64 { now().saturating_sub(self.saved) }
    pub fn fresh(&self) -> bool { self.age() < FRESH }
    pub fn expired(&self) -> bool { self.saved > now()+300 || self.age() >= RETENTION }
    pub fn days(&self) -> u64 { self.age() / DAY }
}

// Round the padded viewport outward on a regular power-of-two grid. A
// fine grid keeps the API area close to the requested area even in cities.
// A cached block of any size can cover a later viewport, without stitching
// together potentially inconsistent paginated results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Region { level: u8, x0: i32, y0: i32, x1: i32, y1: i32 }
impl Region {
    fn step(level: u8) -> f64 { 360.0 / 2_f64.powi(i32::from(level)) }
    pub fn bbox(self) -> Bbox {
        let s = Self::step(self.level);
        Bbox { west: (-180.0 + f64::from(self.x0)*s).max(-180.0),
            east: (-180.0 + f64::from(self.x1)*s).min(180.0),
            south: (-90.0 + f64::from(self.y0)*s).max(-85.05112878),
            north: (-90.0 + f64::from(self.y1)*s).min(85.05112878) }
    }
    pub fn for_view(view: Bbox) -> Self {
        let b=view.expanded();
        let span=(b.east-b.west).min(b.north-b.south);
        let level=(2880.0/span).log2().ceil().clamp(0.0,24.0) as u8;
        let s=Self::step(level);
        Self {level,x0:((b.west+180.0)/s).floor() as i32,
            y0:((b.south+90.0)/s).floor() as i32,
            x1:((b.east+180.0)/s).ceil() as i32,
            y1:((b.north+90.0)/s).ceil() as i32}
    }
    fn name(self, lang: &str) -> String {
        format!("area-{lang}-{}-{}-{}-{}-{}.json",self.level,self.x0,self.y0,self.x1,self.y1)
    }
    fn from_name(name:&str,lang:&str)->Option<Self> {
        let prefix=format!("area-{lang}-");
        let mut v=name.strip_prefix(prefix.as_str())?.strip_suffix(".json")?.split('-');
        let r=Self{level:v.next()?.parse().ok()?,x0:v.next()?.parse().ok()?,y0:v.next()?.parse().ok()?,
            x1:v.next()?.parse().ok()?,y1:v.next()?.parse().ok()?};
        if v.next().is_some() || r.level>24 {return None;}
        let max=1_i32<<r.level;
        if r.x0<0 || r.y0<0 || r.x0>=r.x1 || r.y0>=r.y1 || r.x1>max || r.y1>max {return None;}
        Some(r)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Area {
    region: [i64;5], lang: String, data: Stored<Vec<Place>>,
    // Existing v1 records were written only for complete responses.
    #[serde(default = "complete_area")]
    complete: bool,
}
fn complete_area() -> bool { true }
#[derive(Serialize, Deserialize)]
struct Info { id: u64, lang: String, data: Stored<Details> }

pub(super) struct Cache { root: Option<PathBuf>, last_cleanup: Option<u64>, total: u64 }
impl Default for Cache {
    fn default() -> Self {
        Self { root: if cfg!(test) { None } else { dirs::cache_dir().map(|p| p.join("foxy/wikimapia/v1")) }, last_cleanup: None, total: 0 }
    }
}
fn language(lang: &str) -> Option<&str> { match lang { "ru" | "en" => Some(lang), _ => None } }
fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    if !fs::symlink_metadata(path).ok()?.is_file() { return None; }
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE+1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE { return None; }
    serde_json::from_slice(&bytes).ok()
}
fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}
fn write<T: Serialize>(root: &Path, path: &Path, value: &T) -> Option<()> {
    let bytes = serde_json::to_vec(value).ok()?;
    if bytes.len() as u64 > MAX_FILE { return None; }
    fs::create_dir_all(root).ok()?;
    let mut file = tempfile::NamedTempFile::new_in(root).ok()?;
    file.write_all(&bytes).ok()?;
    file.as_file().sync_all().ok()?;
    file.persist(path).ok()?;
    Some(())
}
fn region_id(r: Region) -> [i64;5] { [r.level.into(),r.x0.into(),r.y0.into(),r.x1.into(),r.y1.into()] }
fn valid_places(places: &mut [Place]) -> bool {
    let limit = std::f64::consts::PI * crate::util::geo::R;
    let mut ids = std::collections::HashSet::new();
    places.len() <= MAX_PAGES*PAGE_SIZE && places.iter().map(|p|p.polygon.len()).sum::<usize>() <= MAX_VERTICES
        && places.iter_mut().all(|p| {
            if !ids.insert(p.id) || p.polygon.len()<3 || p.name.chars().count()>200 { return false; }
            let (mut w,mut s)=p.polygon[0]; let (mut e,mut n)=(w,s);
            for &(x,y) in &p.polygon {
                if !x.is_finite() || !y.is_finite() || x.abs()>limit+1.0 || y.abs()>limit+1.0 {return false;}
                w=w.min(x); s=s.min(y); e=e.max(x); n=n.max(y);
            }
            if w>=e || s>=n || e-w>limit {return false;}
            // Recompute derived values rather than trusting cached floats.
            p.bounds=(w,s,e,n); p.area=(e-w)*(n-s); true
        })
}
impl Cache {
    fn prepare(&mut self) -> Option<PathBuf> {
        let root = self.root.clone()?;
        self.maintain(); Some(root)
    }
    pub fn maintain(&mut self) {
        let time=now();
        if self.last_cleanup.is_none_or(|t|time.saturating_sub(t)>=300) {
            if let Some(root)=&self.root {self.total=cleanup(root,LIMIT,time);}
            self.last_cleanup=Some(time);
        }
    }
    fn store<T:Serialize>(&mut self,root:&Path,path:&Path,data:&T) -> bool {
        let old=fs::metadata(path).map_or(0,|m|m.len());
        if write(root,path,data).is_some() {
            self.total=self.total.saturating_sub(old).saturating_add(fs::metadata(path).map_or(0,|m|m.len()));
            if self.total>LIMIT { self.last_cleanup=None; }
            self.maintain();
            true
        } else {false}
    }
    pub fn area(&mut self, view: Bbox, lang: &str) -> Option<(Region,Stored<Vec<Place>>)> {
        let root=self.prepare()?; let lang=language(lang)?;
        let mut candidates=Vec::new(); let time=now();
        for entry in fs::read_dir(&root).ok()?.flatten() {
            let name=entry.file_name();
            let Some(region)=Region::from_name(&name.to_string_lossy(),lang) else {continue;};
            if !region.bbox().contains(view) || !entry.file_type().is_ok_and(|t|t.is_file()) {continue;}
            let path=entry.path(); let Some(saved)=saved_at(&path) else {continue;};
            let age=time.saturating_sub(saved);
            if saved>time+300 || age>=RETENTION {continue;}
            candidates.push((age>=FRESH,region,path,saved));
        }
        // Prefer a fresh area; among fresh areas prefer the smallest. For
        // stale areas prefer the most recently downloaded complete result.
        candidates.sort_by(|a,b| a.0.cmp(&b.0).then_with(|| if a.0 {b.3.cmp(&a.3)} else {
            a.1.bbox().area().total_cmp(&b.1.bbox().area())}));
        for (_,region,path,_) in candidates {
            let Some(mut item)=read::<Area>(&path) else { continue; };
            if !item.complete || item.region!=region_id(region) || item.lang!=lang || item.data.expired() || !valid_places(&mut item.data.value) { continue; }
            item.data.value.sort_by(|a,b| b.area.total_cmp(&a.area));
            touch(&path); return Some((region,item.data));
        }
        None
    }
    pub fn save_area(&mut self, region: Region, lang: &str, data: &Stored<Vec<Place>>) {
        let Some(root)=self.prepare() else { return; }; let Some(lang)=language(lang) else { return; };
        let path=root.join(region.name(lang));
        if self.store(&root,&path,&Area {region:region_id(region),lang:lang.into(),data:data.clone(),complete:true}) {
            let partial=root.join(format!("partial-{}",region.name(lang)));
            let len=fs::metadata(&partial).map_or(0,|m|m.len());
            if fs::remove_file(partial).is_ok() {self.total=self.total.saturating_sub(len);}
        }
    }
    /// Best-effort union of cached regions intersecting the requested area.
    /// This never certifies full coverage, even if several regions overlap.
    pub fn overlapping(&mut self, view: Bbox, lang: &str) -> Option<Stored<Vec<Place>>> {
        let root=self.prepare()?; let lang=language(lang)?;
        let mut candidates=Vec::new(); let time=now();
        for entry in fs::read_dir(&root).ok()?.flatten() {
            let name=entry.file_name(); let name=name.to_string_lossy();
            let Some(region)=Region::from_name(name.strip_prefix("partial-").unwrap_or(&name),lang) else {continue;};
            if !region.bbox().intersects(view) || !entry.file_type().is_ok_and(|t|t.is_file()) {continue;}
            let path=entry.path(); let Some(saved)=saved_at(&path) else {continue;};
            if saved>time+300 || time.saturating_sub(saved)>=RETENTION {continue;}
            candidates.push((saved,region,path));
        }
        // Newest representation of each object wins. Keep original polygons.
        candidates.sort_by(|a,b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
        let (w,s)=crate::util::geo::merc_of(view.west,view.south);
        let (e,n)=crate::util::geo::merc_of(view.east,view.north);
        let mut places=Vec::new(); let mut ids=HashSet::new();
        let mut saved=time; let mut vertices=0;
        for (_,region,path) in candidates {
            let Some(mut item)=read::<Area>(&path) else {continue;};
            if item.region!=region_id(region) || item.lang!=lang || item.data.expired()
                || !valid_places(&mut item.data.value) {continue;}
            let mut used=false;
            for place in item.data.value {
                let (pw,ps,pe,pn)=place.bounds;
                if pe<w || pw>e || pn<s || ps>n || ids.contains(&place.id) {continue;}
                if places.len()>=MAX_PAGES*PAGE_SIZE || vertices+place.polygon.len()>MAX_VERTICES {continue;}
                ids.insert(place.id); vertices+=place.polygon.len(); places.push(place); used=true;
            }
            if used { saved=saved.min(item.data.saved); touch(&path); }
            if places.len()>=MAX_PAGES*PAGE_SIZE || vertices>=MAX_VERTICES {break;}
        }
        if places.is_empty() {return None;}
        places.sort_by(|a,b| b.area.total_cmp(&a.area));
        Some(Stored{saved,value:places})
    }
    /// Preserve useful pages of an incomplete request without replacing an
    /// existing complete response or claiming that the whole area is cached.
    pub fn save_partial(&mut self, region: Region, lang: &str, places: &[Place]) {
        if places.is_empty() {return;}
        let Some(root)=self.prepare() else {return;}; let Some(lang)=language(lang) else {return;};
        let complete=root.join(region.name(lang));
        if let Some(mut old)=read::<Area>(&complete) {
            if old.complete && old.region==region_id(region) && old.lang==lang
                && !old.data.expired() && valid_places(&mut old.data.value) {return;}
        }
        // Separate name: an older build must never treat a partial file as complete.
        let path=root.join(format!("partial-{}",region.name(lang)));
        let mut data=places.to_vec();
        if !valid_places(&mut data) {return;}
        let mut saved=now();
        if let Some(mut old)=read::<Area>(&path) {
            if old.region==region_id(region) && old.lang==lang && !old.data.expired()
                && valid_places(&mut old.data.value) {
                if old.complete {return;}
                // Keep previously retrieved objects not present in the new
                // partial response; never renew their original retention age.
                let mut ids:HashSet<_>=data.iter().map(|p|p.id).collect();
                let mut vertices:usize=data.iter().map(|p|p.polygon.len()).sum();
                for p in old.data.value {
                    if data.len()>=MAX_PAGES*PAGE_SIZE || vertices+p.polygon.len()>MAX_VERTICES
                        || !ids.insert(p.id) {continue;}
                    saved=saved.min(old.data.saved); vertices+=p.polygon.len(); data.push(p);
                }
            }
        }
        self.store(&root,&path,&Area {region:region_id(region),lang:lang.into(),data:Stored{saved,value:data},complete:false});
    }
    pub fn details(&mut self, id:u64, lang:&str) -> Option<Stored<Details>> {
        let root=self.prepare()?; let lang=language(lang)?;
        let path=root.join(format!("info-{lang}-{id}.json"));
        let item:Info=read(&path)?;
        let d=&item.data.value;
        if item.id!=id || item.lang!=lang || item.data.expired()
            || d.title.chars().count()>200 || d.description.chars().count()>60_000
            || d.address.chars().count()>1010 || d.categories.len()>100
            || d.categories.iter().any(|c|c.chars().count()>200) { return None; }
        touch(&path); Some(item.data)
    }
    pub fn save_details(&mut self, id:u64, lang:&str, data:&Details) {
        let Some(root)=self.prepare() else {return;}; let Some(lang)=language(lang) else {return;};
        let path=root.join(format!("info-{lang}-{id}.json"));
        self.store(&root,&path,&Info{id,lang:lang.into(),data:Stored::new(data.clone())});
    }
}

// Read only the timestamp prefix (the writer emits it before the payload).
// Last access is the file mtime, not the timestamp of the source data.
fn saved_at(path: &Path) -> Option<u64> {
    let mut prefix=String::new();
    // Use bytes: a UTF-8 character may straddle the read boundary.
    let mut bytes=Vec::new(); fs::File::open(path).ok()?.take(512).read_to_end(&mut bytes).ok()?;
    prefix.push_str(&String::from_utf8_lossy(&bytes));
    let tail=prefix.split_once("\"saved\":")?.1;
    let n=tail.split(|c:char| !c.is_ascii_digit()).next()?.parse().ok()?;
    Some(n)
}
fn cleanup(root:&Path, limit:u64, time:u64) -> u64 {
    let Ok(entries)=fs::read_dir(root) else { return 0; };
    let mut files=Vec::new(); let mut total=0_u64;
    for entry in entries.flatten() {
        let path=entry.path(); let name=entry.file_name(); let name=name.to_string_lossy();
        if !(name.starts_with("area-") || name.starts_with("partial-area-") || name.starts_with("info-")) || !name.ends_with(".json") {continue;}
        let Ok(meta)=fs::symlink_metadata(&path) else {continue;};
        if !meta.is_file() {continue;}
        let expired=saved_at(&path).is_none_or(|saved|saved>time+300 || time.saturating_sub(saved)>=RETENTION);
        if (expired || meta.len()>MAX_FILE) && fs::remove_file(&path).is_ok() {continue;}
        total=total.saturating_add(meta.len());
        files.push((meta.modified().unwrap_or(UNIX_EPOCH),path,meta.len()));
    }
    files.sort_by_key(|f| f.0);
    for (_,path,len) in files {
        if total<=limit {break;}
        if fs::remove_file(path).is_ok() {total=total.saturating_sub(len);}
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view()->Bbox {Bbox{west:82.90,south:54.95,east:82.92,north:54.97}}
    #[test] fn grid_covers_view_and_reuses_region() {
        let b=view(); let r=Region::for_view(b); assert!(r.bbox().contains(b));
        let inner=Bbox{west:82.905,east:82.915,..b}; assert!(r.bbox().contains(inner)); assert_eq!(Region::from_name(&r.name("ru"),"ru"),Some(r));
        for b in [Bbox{west:179.98,east:180.,south:84.99,north:85.05112878},Bbox{west:-180.,east:-179.98,south:-85.05112878,north:-84.99}] {assert!(Region::for_view(b).bbox().contains(b));}
    }
    #[test] fn area_and_details_roundtrip_language_and_age() {
        let tmp=tempfile::tempdir().unwrap(); let mut c=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let r=Region::for_view(view()); let mut data=Stored::new(Vec::new());
        c.save_area(r,"ru",&data); assert!(c.area(view(),"ru").unwrap().1.fresh()); assert!(c.area(view(),"en").is_none());
        data.saved=now()-15*DAY; c.save_area(r,"ru",&data); assert!(!c.area(view(),"ru").unwrap().1.fresh());
        let info=Details{title:"test".into(),description:String::new(),address:String::new(),categories:vec![]};
        c.save_details(55,"en",&info); assert_eq!(c.details(55,"en").unwrap().value.title,"test"); assert!(c.details(55,"ru").is_none());
        data.saved=now()-91*DAY; c.save_area(r,"ru",&data); assert!(c.area(view(),"ru").is_none());
    }
    #[test] fn cached_geometry_roundtrip_and_smaller_view() {
        let tmp=tempfile::tempdir().unwrap(); let mut c=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let r=Region::for_view(b);
        let page=super::super::parse_page(br#"{"folder":[{"id":"55","name":"test","polygon":[{"x":82.91,"y":54.96},{"x":82.911,"y":54.96},{"x":82.91,"y":54.961}]}],"page":1,"count":100,"found":"1"}"#,1).unwrap();
        c.save_area(r,"ru",&Stored::new(page.places));
        let b=Bbox{west:82.905,east:82.915,..b}; let (cached_r,cached)=c.area(b,"ru").unwrap();
        assert_eq!(cached_r,r); assert_eq!(cached.value[0].id,55);
        assert!(cached.value[0].contains(crate::util::geo::merc_of(82.9101,54.9601)));
    }
    #[test] fn stale_area_survives_partial_or_failed_refresh() {
        use super::super::{State,DEBOUNCE,INTERVAL};
        use std::time::Instant;
        let tmp=tempfile::tempdir().unwrap(); let mut s=State::default();
        s.cache=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let r=Region::for_view(b);
        let page=super::super::parse_page(br#"{"folder":[{"id":"55","name":"old","polygon":[{"x":82.91,"y":54.96},{"x":82.911,"y":54.96},{"x":82.91,"y":54.961}]}],"page":1,"count":100,"found":"1"}"#,1).unwrap();
        let mut data=Stored::new(page.places); data.saved=now()-15*DAY; s.cache.save_area(r,"en",&data);
        let t=Instant::now(); s.enable("test".into()); s.observe(Some(b),"en",t);
        let generation=s.begin(t+DEBOUNCE).unwrap().0;
        assert_eq!(s.data.as_ref().unwrap().visible()[0].name,"old");
        let partial=super::super::parse_page(br#"{"folder":[],"page":1,"count":100,"found":"1001"}"#,1).unwrap();
        s.complete(generation,Ok(partial),t+DEBOUNCE);
        assert_eq!(s.data.as_ref().unwrap().visible()[0].name,"old");
        assert_eq!(s.cache.area(b,"en").unwrap().1.saved,data.saved);
        let t=t+std::time::Duration::from_secs(301); let generation=s.begin(t).unwrap().0;
        s.complete(generation,Err("wm_network_error"),t+INTERVAL);
        assert_eq!(s.data.as_ref().unwrap().visible()[0].name,"old");
        s.disable(); s.enable(String::new()); s.observe(Some(b),"en",t+INTERVAL);
        assert!(s.begin(t+INTERVAL+DEBOUNCE).is_none());
        assert_eq!(s.data.as_ref().unwrap().visible()[0].name,"old");
    }
    #[test] fn fresh_cache_skips_network_and_successful_refresh_replaces_stale() {
        use super::super::{State,DEBOUNCE};
        use std::time::Instant;
        let tmp=tempfile::tempdir().unwrap(); let mut s=State::default();
        s.cache=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let r=Region::for_view(b);
        let mut data=Stored::new(Vec::new()); s.cache.save_area(r,"en",&data);
        let t=Instant::now(); s.enable("test".into()); s.observe(Some(b),"en",t);
        assert!(s.begin(t+DEBOUNCE).is_none());
        assert!(s.data.as_ref().unwrap().done);
        data.saved=now()-15*DAY; s.cache.save_area(r,"en",&data);
        s.disable(); s.enable("test".into()); s.observe(Some(b),"en",t);
        let generation=s.begin(t+DEBOUNCE).unwrap().0;
        let page=super::super::parse_page(br#"{"folder":[{"id":"55","name":"new","polygon":[{"x":82.91,"y":54.96},{"x":82.911,"y":54.96},{"x":82.91,"y":54.961}]}],"page":1,"count":100,"found":"1"}"#,1).unwrap();
        s.complete(generation,Ok(page),t+DEBOUNCE);
        let saved=s.cache.area(b,"en").unwrap().1;
        assert!(saved.fresh()); assert_eq!(saved.value[0].name,"new");
    }
    fn test_place(id:u64, name:&str, lon:f64, lat:f64) -> Place {
        let (w,s)=crate::util::geo::merc_of(lon,lat);
        let (e,n)=crate::util::geo::merc_of(lon+0.001,lat+0.001);
        Place{id,name:name.into(),polygon:vec![(w,s),(e,s),(w,n)],bounds:(w,s,e,n),area:(e-w)*(n-s)}
    }
    #[test] fn overlapping_regions_are_reused_without_duplicate_ids() {
        let tmp=tempfile::tempdir().unwrap();
        let mut c=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let a=Region::for_view(b);
        let b2=Bbox{west:b.west+0.02,east:b.east+0.02,..b}; let r=Region::for_view(b2);
        assert_ne!(a,r);
        let ab=a.bbox(); let rb=r.bbox();
        let wide=Bbox{west:ab.west.min(rb.west),east:ab.east.max(rb.east),
            south:ab.south.min(rb.south),north:ab.north.max(rb.north)};
        let p=test_place(55,"old",82.91,54.96);
        let q=test_place(55,"new",82.91,54.96);
        let other=test_place(56,"other",82.93,54.96);
        let mut old=Stored::new(vec![p]); old.saved=now()-15*DAY;
        c.save_area(a,"en",&old); c.save_area(r,"en",&Stored::new(vec![q,other]));
        assert!(c.area(wide,"en").is_none());
        let data=c.overlapping(wide,"en").unwrap();
        assert_eq!(data.value.len(),2);
        assert_eq!(data.value.iter().find(|p|p.id==55).unwrap().name,"new");
        assert!(c.overlapping(wide,"ru").is_none());
    }
    #[test] fn partial_records_never_certify_coverage_or_replace_complete_data() {
        let tmp=tempfile::tempdir().unwrap();
        let mut c=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let r=Region::for_view(b);
        let p=test_place(55,"partial",82.91,54.96);
        c.save_partial(r,"en",&[p.clone()]);
        assert!(c.area(b,"en").is_none());
        assert_eq!(c.overlapping(b,"en").unwrap().value[0].name,"partial");
        c.save_partial(r,"en",&[test_place(56,"second",82.915,54.96)]);
        assert_eq!(c.overlapping(b,"en").unwrap().value.len(),2);
        c.save_area(r,"en",&Stored::new(vec![test_place(55,"complete",82.91,54.96)]));
        c.save_partial(r,"en",&[p]);
        assert_eq!(c.area(b,"en").unwrap().1.value[0].name,"complete");
        // A v1 record without the new flag must still be readable.
        let path=tmp.path().join(r.name("en"));
        let mut legacy:serde_json::Value=serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("complete");
        fs::write(&path,serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(c.area(b,"en").unwrap().1.value[0].name,"complete");
    }
    #[test] fn rate_limit_preserves_partial_pages_across_key_switch_and_offline_restart() {
        use super::super::{State,DEBOUNCE,INTERVAL,Page};
        use std::time::Instant;
        let tmp=tempfile::tempdir().unwrap(); let mut s=State::default();
        s.cache=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let t=Instant::now();
        s.enable("app".into()); s.observe(Some(b),"en",t);
        let sent=t+DEBOUNCE; let generation=s.begin(sent).unwrap().0;
        s.complete(generation,Ok(Page{places:vec![test_place(55,"cached",82.91,54.96)],found:2,count:1,raw_count:1}),sent);
        let generation=s.begin(sent+INTERVAL).unwrap().0;
        s.complete(generation,Err("wm_rate_error"),sent+INTERVAL);
        assert_eq!(s.data.as_ref().unwrap().visible().len(),1);
        assert!(s.cache.area(b,"en").is_none());
        s.change_key("personal".into()); s.observe(Some(b),"en",sent+INTERVAL);
        let t=sent+INTERVAL*2; let generation=s.begin(t).unwrap().0;
        assert_eq!(s.data.as_ref().unwrap().visible()[0].id,55);
        s.complete(generation,Err("wm_network_error"),t);
        assert_eq!(s.data.as_ref().unwrap().visible()[0].id,55);
        s.change_key("app".into()); s.observe(Some(b),"en",t);
        assert!(s.begin(t+INTERVAL).is_none());
        assert_eq!(s.data.as_ref().unwrap().visible()[0].id,55);
        let mut reopened=State::default();
        reopened.cache=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        reopened.enable(String::new()); reopened.observe(Some(b),"en",t);
        assert!(reopened.begin(t+DEBOUNCE).is_none());
        assert_eq!(reopened.data.as_ref().unwrap().visible()[0].id,55);
    }
    #[test] fn cache_lookup_does_not_wait_for_an_unrelated_network_request() {
        use super::super::{State,DEBOUNCE};
        use std::time::Instant;
        let tmp=tempfile::tempdir().unwrap(); let mut s=State::default();
        s.cache=Cache{root:Some(tmp.path().into()),last_cleanup:None,total:0};
        let b=view(); let r=Region::for_view(b);
        s.cache.save_area(r,"en",&Stored::new(vec![test_place(55,"cached",82.91,54.96)]));
        let other=Bbox{west:83.0,east:83.02,..b}; let t=Instant::now();
        s.enable("test".into()); s.observe(Some(other),"en",t);
        let generation=s.begin(t+DEBOUNCE).unwrap().0;
        s.observe(Some(b),"en",t+DEBOUNCE);
        assert!(s.begin(t+DEBOUNCE*2).is_none());
        assert_eq!(s.data.as_ref().unwrap().visible()[0].id,55);
        s.complete(generation,Err("wm_network_error"),t+DEBOUNCE*2);
        assert_eq!(s.data.as_ref().unwrap().visible()[0].id,55);
    }
    #[test] fn cleanup_evicts_oldest_access_and_expired() {
        let tmp=tempfile::tempdir().unwrap(); let root=tmp.path();
        let a=root.join("info-en-1.json"); let b=root.join("info-en-2.json"); let e=root.join("info-en-3.json");
        for (path,saved) in [(&a,now()),(&b,now()),(&e,now()-91*DAY)] {fs::write(path,format!("{{\"saved\":{saved}}}")).unwrap();}
        fs::OpenOptions::new().write(true).open(&a).unwrap().set_modified(UNIX_EPOCH).unwrap();
        cleanup(root,fs::metadata(&b).unwrap().len(),now()); assert!(!a.exists()&&!e.exists()&&b.exists());
    }
}
