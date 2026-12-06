//! Read-only, opt-in Wikimapia overlay. No data or credentials in sessions.
use std::{collections::{HashMap, HashSet}, time::{Duration, Instant}};
use serde::{Deserialize, Serialize};
mod cache;
use cache::{Cache, Region, Stored};
use crate::util::geo::{lonlat_of, merc_of};

const INTERVAL: Duration = Duration::from_millis(3200);
const DEBOUNCE: Duration = Duration::from_millis(800);
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 10;
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_VERTICES: usize = 100_000;

fn entry() -> Result<keyring::Entry, &'static str> {
    keyring::Entry::new("FoxyXplorer.Wikimapia", "api-key")
        .map_err(|_| crate::t!("wm_key_error"))
}
pub fn save_key(key: &str) -> Result<(), &'static str> {
    entry()?.set_password(key).map_err(|_| crate::t!("wm_key_error"))
}
/// Build-time application credential. It is not secret in the distributed
/// executable. Never commit the value or include it in diagnostic messages.
fn application_key() -> Option<&'static str> {
    option_env!("FOXY_WIKIMAPIA_API_KEY").map(str::trim).filter(|key| !key.is_empty())
}

pub fn has_application_key() -> bool { application_key().is_some() }

fn personal_key() -> Result<Option<String>, &'static str> {
    match entry()?.get_password() {
        Ok(key) if !key.trim().is_empty() => Ok(Some(key)),
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(crate::t!("wm_key_error")),
    }
}

// None migrates existing installations: prefer their saved personal key.
// A new installation (or one without a working keyring) can use the app key.
pub fn prefer_application_key(preference: Option<bool>) -> bool {
    has_application_key() && preference.unwrap_or_else(||
        !matches!(personal_key(), Ok(Some(_))))
}

pub fn load_key(preference: Option<bool>) -> Result<String, &'static str> {
    if let Some(key) = application_key() {
        match preference {
            Some(true) => return Ok(key.to_owned()),
            None => return Ok(personal_key().ok().flatten().unwrap_or_else(|| key.to_owned())),
            Some(false) => {}
        }
    }
    personal_key()?.ok_or_else(|| crate::t!("wm_key_missing"))
}

pub fn has_personal_key() -> Result<bool, &'static str> {
    personal_key().map(|key| key.is_some())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bbox { west: f64, south: f64, east: f64, north: f64 }
impl Bbox {
    fn contains(self, other: Self) -> bool {
        self.west <= other.west && self.east >= other.east
            && self.south <= other.south && self.north >= other.north
    }
    fn intersects(self, other: Self) -> bool {
        self.west <= other.east && self.east >= other.west
            && self.south <= other.north && self.north >= other.south
    }
    fn expanded(self) -> Self {
        let dx = (self.east - self.west) * 0.15;
        let dy = (self.north - self.south) * 0.15;
        Self { west: (self.west-dx).max(-180.0), east: (self.east+dx).min(180.0),
            south: (self.south-dy).max(-85.05112878), north: (self.north+dy).min(85.05112878) }
    }
    fn area(self) -> f64 { (self.east-self.west)*(self.north-self.south) }
    fn query(self) -> String { format!("{:.8},{:.8},{:.8},{:.8}", self.west, self.south, self.east, self.north) }
}

pub fn viewport(app: &crate::App) -> Option<Bbox> {
    let size = app.last_bounds.get();
    // Native Web Mercator scale (not the ground-distance scale).
    if !(0.0..=156543.03392 / 16384.0).contains(&app.scale) || app.scale == 0.0
        || size.width <= 0.0 || size.height <= 0.0 { return None; }
    let (west, south) = lonlat_of(app.cx - f64::from(size.width)*app.scale/2.0,
        app.cy - f64::from(size.height)*app.scale/2.0);
    let (east, north) = lonlat_of(app.cx + f64::from(size.width)*app.scale/2.0,
        app.cy + f64::from(size.height)*app.scale/2.0);
    if ![west,south,east,north].iter().all(|v| v.is_finite())
        || west < -180.0 || east > 180.0 || south < -85.05112878 || north > 85.05112878
        || west >= east || south >= north { return None; }
    Some(Bbox { west, south, east, north })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Place {
    pub id: u64,
    pub name: String,
    pub polygon: Vec<(f64,f64)>, // Web Mercator
    pub bounds: (f64,f64,f64,f64),
    pub area: f64,
}
impl Place {
    /// Even-odd point-in-polygon in the same projected coordinates as drawing.
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        let (w, s, e, n) = self.bounds;
        if x < w || x > e || y < s || y > n || self.polygon.len() < 3 { return false; }
        let mut inside = false;
        let mut a = *self.polygon.last().unwrap();
        for &b in &self.polygon {
            let (dx, dy) = (b.0-a.0, b.1-a.1);
            let (px, py) = (x-a.0, y-a.1);
            let len = dx.hypot(dy);
            if len > 0.0 && (px*dy-py*dx).abs() <= 1e-7*len
                && px*dx+py*dy >= 0.0 && px*dx+py*dy <= len*len { return true; }
            if (a.1 > y) != (b.1 > y) && x < a.0 + (y-a.1)*dx/dy {
                inside = !inside;
            }
            a = b;
        }
        inside
    }
}

#[derive(Deserialize)]
struct Vertex { x: f64, y: f64 }
#[derive(Deserialize)]
struct RawPlace { id: String, #[serde(default)] name: String, polygon: Vec<Vertex> }
#[derive(Deserialize)]
struct RawPage { folder: Vec<RawPlace>, page: usize, count: usize, found: String }
#[derive(Debug, Clone)]
pub struct Page { places: Vec<Place>, found: usize, count: usize, raw_count: usize }

// Diagnostic output deliberately excludes URLs, query parameters, arbitrary
// server strings and raw response bodies: any of them may contain credentials.
fn debug_enabled() -> bool {
    std::env::var_os("FOXY_WIKIMAPIA_DEBUG").is_some_and(|v| v == "1")
}

fn json_kind(value: Option<&serde_json::Value>) -> &'static str {
    use serde_json::Value;
    match value {
        None => "missing", Some(Value::Null) => "null", Some(Value::Bool(_)) => "bool",
        Some(Value::Number(_)) => "number", Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array", Some(Value::Object(_)) => "object",
    }
}

fn field_shape(value: &serde_json::Value, fields: &[&str]) -> String {
    fields.iter().map(|field| format!("{}={}", field, json_kind(value.get(*field))))
        .collect::<Vec<_>>().join(" ")
}

fn api_error_hint(value: &serde_json::Value) -> &'static str {
    // Classify known kinds of error text, but never print the text itself.
    let mut texts = Vec::new();
    for field in ["error", "message", "description", "debug", "err", "errors"] {
        if let Some(v) = value.get(field) {
            if let Some(s) = v.as_str() { texts.push(s); }
            for sub in ["message", "error", "description", "text", "reason"] {
                if let Some(s) = v.get(sub).and_then(|v| v.as_str()) { texts.push(s); }
            }
        }
    }
    let text = texts.join(" ").to_ascii_lowercase();
    if ["rate limit", "too many", "quota", "request limit", "limit exceeded", "requests limit", "key limit has been reached"]
        .iter().any(|&needle| text.contains(needle)) { "possible_rate_limit" }
    else if ["api key", "apikey", "invalid key", "wrong key", "access key", "key is"]
        .iter().any(|&needle| text.contains(needle)) { "possible_key_error" }
    else if ["forbidden", "denied", "unauthorized", "blocked"].iter().any(|&needle| text.contains(needle)) { "possible_access_error" }
    else if ["bbox", "bounding box", "parameter", "argument"].iter().any(|&needle| text.contains(needle)) { "possible_parameter_error" }
    else if ["internal", "unavailable", "maintenance", "overload"].iter().any(|&needle| text.contains(needle)) { "possible_server_error" }
    else { "unknown" }
}

// Wikimapia may report an API failure in a successful HTTP response.
fn api_error_code(value: &serde_json::Value) -> Option<i64> {
    let number = |v: &serde_json::Value| v.as_i64().or_else(|| v.as_str()?.parse().ok());
    value.get("debug").and_then(|v| v.get("code")).and_then(number)
        .or_else(|| value.get("error").and_then(|v| v.get("code")).and_then(number))
        .or_else(|| value.get("code").and_then(number))
}

fn report_schema_error(bytes: &[u8], method: &'static str, error: &serde_json::Error) -> &'static str {
    eprintln!("[Wikimapia] {}: JSON decode failed: category={:?} line={} column={} bytes={}",
        method, error.classify(), error.line(), error.column(), bytes.len());
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        let first = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
        eprintln!("[Wikimapia] {}: body_kind={}", method, match first {
            Some(b'<') => "html_or_xml", Some(b'{' | b'[') => "malformed_json",
            None => "empty", _ => "other",
        });
        return "wm_response_error";
    };
    eprintln!("[Wikimapia] {}: root={} {}", method, json_kind(Some(&value)),
        field_shape(&value, &["error", "errors", "message", "code", "status", "debug"]));
    if value.get("error").is_some() || value.get("errors").is_some() || value.get("message").is_some()
        || value.get("debug").is_some() || value.get("code").is_some() {
        let code = api_error_code(&value);
        let hint = api_error_hint(&value);
        eprintln!("[Wikimapia] {}: error_code={:?} hint={}", method, code, hint);
        if code == Some(1004) || hint == "possible_rate_limit" {
            eprintln!("[Wikimapia] {}: API rate limit; requests paused for 300 seconds", method);
            return "wm_rate_error";
        }
    }
    if method == "box" {
        eprintln!("[Wikimapia] box: {}", field_shape(&value, &["folder", "page", "count", "found"]));
        if let Some(folder) = value.get("folder").and_then(|v| v.as_array()) {
            for (index, place) in folder.iter().enumerate() {
                if serde_json::from_value::<RawPlace>(place.clone()).is_err() {
                    eprintln!("[Wikimapia] box: invalid folder[{}]: {}", index,
                        field_shape(place, &["id", "name", "polygon"]));
                    if let Some(vertices) = place.get("polygon").and_then(|v| v.as_array()) {
                        if let Some((i, vertex)) = vertices.iter().enumerate()
                            .find(|(_, v)| serde_json::from_value::<Vertex>((**v).clone()).is_err()) {
                            eprintln!("[Wikimapia] box: invalid polygon[{}]: {}", i,
                                field_shape(vertex, &["x", "y"]));
                        }
                    }
                    break;
                }
            }
        }
    } else {
        eprintln!("[Wikimapia] place.getbyid: {}", field_shape(&value,
            &["id", "is_deleted", "title", "description", "tags", "location"]));
    }
    "wm_response_error"
}

fn parse_page(bytes: &[u8], expected: usize) -> Result<Page, &'static str> {
    let raw: RawPage = serde_json::from_slice(bytes).map_err(|e| {
        report_schema_error(bytes, "box", &e)
    })?;
    let found = raw.found.parse::<usize>().map_err(|_| {
        eprintln!("[Wikimapia] box: found is not an unsigned integer"); "wm_response_error"
    })?;
    if raw.page != expected || raw.count == 0 || raw.count > PAGE_SIZE
        || raw.folder.len() > raw.count {
        eprintln!("[Wikimapia] box: invalid pagination: expected_page={} actual_page={} count={} folder_len={} found={}",
            expected, raw.page, raw.count, raw.folder.len(), found);
        return Err("wm_response_error");
    }
    let raw_count = raw.folder.len();
    let mut places = Vec::new();
    let mut total = 0;
    for raw in raw.folder {
        total += raw.polygon.len();
        if total > MAX_VERTICES {
            eprintln!("[Wikimapia] box: vertex limit exceeded: {} > {}", total, MAX_VERTICES);
            return Err("wm_response_error");
        }
        if raw.polygon.len() < 3 || raw.polygon.iter().any(|p| {
            !(-180.0..=180.0).contains(&p.x) || !(-85.05112878..=85.05112878).contains(&p.y)
        }) { continue; }
        let Ok(id) = raw.id.parse::<u64>() else { continue; };
        let mut polygon: Vec<_> = raw.polygon.iter().map(|p| merc_of(p.x,p.y)).collect();
        polygon.dedup();
        if polygon.len() < 3 { continue; }
        let (mut w, mut s, mut e, mut n) = (polygon[0].0, polygon[0].1, polygon[0].0, polygon[0].1);
        for &(x,y) in &polygon { w=w.min(x); s=s.min(y); e=e.max(x); n=n.max(y); }
        // Do not draw a line all the way around the world across the dateline.
        if e-w > std::f64::consts::PI * crate::util::geo::R { continue; }
        let area = (e-w)*(n-s);
        if area <= 0.0 { continue; }
        let name = raw.name.chars().filter(|c| !c.is_control()).take(200).collect();
        places.push(Place { id, name, polygon, bounds:(w,s,e,n), area });
    }
    Ok(Page { places, found, count: raw.count, raw_count })
}

async fn fetch_bytes(query: &[(&str, &str)]) -> Result<Vec<u8>, &'static str> {
    let method = if query.iter().any(|&(k,v)| k == "function" && v == "box") { "box" } else { "place.getbyid" };
    // Never log reqwest errors: their URL may contain the API key.
    let client = reqwest::Client::builder().https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(25)).connect_timeout(Duration::from_secs(8))
        .user_agent(concat!("FoxyXplorer/",env!("CARGO_PKG_VERSION")))
        .build().map_err(|_| "wm_network_error")?;
    let mut response = client.get("https://api.wikimapia.org/")
        .query(query)
        .send().await.map_err(|_| "wm_network_error")?;
    let status = response.status();
    let content_type = response.headers().get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok()).map(|v| v.to_ascii_lowercase());
    let content_kind = match content_type.as_deref() {
        Some(v) if v.contains("json") => "json",
        Some(v) if v.contains("html") => "html",
        Some(v) if v.starts_with("text/") => "text",
        Some(_) => "other", None => "missing",
    };
    if debug_enabled() || !status.is_success() {
        eprintln!("[Wikimapia] {}: HTTP {} content_type={} content_length={:?}",
            method, status.as_u16(), content_kind, response.content_length());
    }
    if status.as_u16() == 429 { return Err("wm_rate_error"); }
    if !status.is_success() { return Err("wm_network_error"); }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "wm_network_error")? {
        if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
            eprintln!("[Wikimapia] {}: body limit exceeded: {} bytes", method, MAX_BODY);
            return Err("wm_response_error");
        }
        bytes.extend_from_slice(&chunk);
    }
    if debug_enabled() {
        eprintln!("[Wikimapia] {}: received {} bytes", method, bytes.len());
    }
    Ok(bytes)
}

pub async fn fetch(key: String, bbox: Bbox, page: usize, lang: &'static str) -> Result<Page, &'static str> {
    let bbox = bbox.query(); let page_str = page.to_string();
    let bytes = fetch_bytes(&[("key",key.as_str()),("function","box"),("bbox",bbox.as_str()),
        ("count","100"),("page",page_str.as_str()),("language",lang),("format","json")]).await?;
    let result = parse_page(&bytes,page);
    if debug_enabled() {
        match &result {
            Ok(p) => eprintln!("[Wikimapia] box: page={} found={} raw_count={} polygons={}",
                page, p.found, p.raw_count, p.places.len()),
            Err(_) => eprintln!("[Wikimapia] box: rejected page={}", page),
        }
    }
    result
}

pub fn place_url(id: u64) -> String { format!("https://wikimapia.org/{id}/") }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Details {
    pub title: String,
    pub description: String,
    pub address: String,
    pub categories: Vec<String>,
}

#[derive(Debug)]
pub enum DetailStatus {
    Pending, Loading, Ready(Details), Error(&'static str),
    Cached { data: Details, days: u64, refresh: DetailRefresh },
}
#[derive(Debug)]
pub enum DetailRefresh { Pending, Loading, Failed(&'static str) }
impl DetailStatus {
    pub fn pending(&self) -> bool {
        matches!(self, Self::Pending | Self::Cached { refresh: DetailRefresh::Pending, .. })
    }
    pub fn loading(&mut self) {
        if let Self::Cached { refresh, .. } = self { *refresh=DetailRefresh::Loading; }
        else { *self=Self::Loading; }
    }
    pub fn error(&mut self, e: &'static str) {
        if let Self::Cached { refresh, .. } = self { *refresh=DetailRefresh::Failed(e); }
        else { *self=Self::Error(e); }
    }
}

pub fn age_label(days:u64) -> String {
    crate::i18n::interpolate("wm_cache_age", &[("days",days.to_string())])
}

#[derive(Deserialize)]
struct RawDetails {
    id: u64,
    #[serde(default)] is_deleted: bool,
    title: Option<String>,
    description: Option<String>,
    tags: Option<Vec<RawTag>>,
    location: Option<RawLocation>,
}
#[derive(Deserialize)]
struct RawTag { title: Option<String> }
#[derive(Deserialize)]
struct RawLocation {
    street: Option<String>, housenumber: Option<String>, city: Option<String>,
    state: Option<String>, country: Option<String>,
}

fn clean_text(value: &str, limit: usize, multiline: bool) -> String {
    value.chars().filter(|c| !c.is_control() || (multiline && *c == '\n'))
        .take(limit).collect::<String>().trim().to_owned()
}

fn parse_details(bytes: &[u8], id: u64) -> Result<Details, &'static str> {
    let raw: RawDetails = serde_json::from_slice(bytes).map_err(|e| {
        report_schema_error(bytes, "place.getbyid", &e)
    })?;
    if raw.id != id || raw.is_deleted {
        eprintln!("[Wikimapia] place.getbyid: id_matches={} deleted={}", raw.id == id, raw.is_deleted);
        return Err("wm_response_error");
    }
    let address = raw.location.map(|loc| {
        let parts = [loc.street, loc.housenumber, loc.city, loc.state, loc.country];
        parts.into_iter().flatten().map(|s| clean_text(&s, 200, false))
            .filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
    }).unwrap_or_default();
    let categories = raw.tags.unwrap_or_default().into_iter().filter_map(|tag| tag.title)
        .map(|s| clean_text(&s, 200, false)).filter(|s| !s.is_empty()).take(100).collect();
    Ok(Details { title: clean_text(raw.title.as_deref().unwrap_or(""), 200, false),
        description: clean_text(raw.description.as_deref().unwrap_or(""), 60_000, true),
        address, categories })
}

pub async fn fetch_details(key: String, id: u64, lang: &'static str) -> Result<Details, &'static str> {
    let id_str = id.to_string();
    let bytes = fetch_bytes(&[("key",key.as_str()),("function","place.getbyid"),
        ("id",id_str.as_str()),("language",lang),("format","json")]).await?;
    parse_details(&bytes,id)
}

struct Dataset {
    region: Region, bbox: Bbox, lang: &'static str, places: Vec<Place>, ids: HashSet<u64>,
    page: usize, found: usize, vertices: usize, done: bool, incomplete: bool,
    error: Option<&'static str>,
    cached: Option<Stored<Vec<Place>>>,
    fallback: Option<Stored<Vec<Place>>>,
    combined: Vec<Place>,
    retry_at: Option<Instant>,
}
impl Dataset {
    fn new(region:Region,lang:&'static str,cached:Option<Stored<Vec<Place>>>,fallback:Option<Stored<Vec<Place>>>) -> Self {
        let done=cached.as_ref().is_some_and(|c|c.fresh());
        let found=cached.as_ref().map_or(0,|c|c.value.len());
        Self { region,bbox:region.bbox(),lang,places:Vec::new(),ids:HashSet::new(),
            page:1,found,vertices:0,done,incomplete:false,error:None,cached,fallback,combined:Vec::new(),retry_at:None }
    }
    fn restart(&mut self) {
        self.places.clear(); self.combined.clear(); self.ids.clear(); self.page=1; self.found=0;
        self.vertices=0; self.done=false; self.incomplete=false; self.error=None; self.retry_at=None;
    }
    fn visible(&self) -> &[Place] {
        if let Some(c)=self.cached.as_ref().filter(|c|!c.expired()) {return &c.value;}
        if let Some(c)=self.fallback.as_ref().filter(|c|!c.expired()) {
            return if self.places.is_empty() {&c.value} else {&self.combined};
        }
        &self.places
    }
    fn merge_fallback(&mut self) {
        self.combined.clear();
        let Some(c)=self.fallback.as_ref().filter(|c|!c.expired()) else {return;};
        if self.places.is_empty() {return;}
        self.combined.extend(self.places.iter().cloned());
        let mut vertices=self.vertices;
        for p in &c.value {
            if self.ids.contains(&p.id) || self.combined.len()>=MAX_PAGES*PAGE_SIZE
                || vertices+p.polygon.len()>MAX_VERTICES {continue;}
            vertices+=p.polygon.len(); self.combined.push(p.clone());
        }
        self.combined.sort_by(|a,b| b.area.total_cmp(&a.area));
    }
}
#[derive(Default)]
pub struct State {
    pub enabled: bool,
    key: String,
    observed: Option<(Bbox, &'static str)>,
    changed: Option<Instant>,
    data: Option<Dataset>,
    generation: u64,
    flight: Option<(u64, String)>,
    detail_flight: Option<(u64, String)>,
    detail_ticket: u64,
    last_request: Option<Instant>,
    blocked_keys: HashMap<String, Instant>,
    cache: Cache,
}
impl State {
    pub fn disable(&mut self) {
        self.enabled = false; self.key.clear(); self.observed = None; self.changed = None;
        self.preserve_partial();
        self.data = None; self.generation = self.generation.wrapping_add(1);
        // Do not reset the in-flight request or the rate limiter.
    }
    fn preserve_partial(&mut self) {
        if let Some(d)=self.data.as_ref().filter(|d| d.cached.is_none() && !d.done) {
            self.cache.save_partial(d.region,d.lang,&d.places);
        }
    }
    pub fn enable(&mut self, key: String) { self.disable(); self.key = key; self.enabled = true; }
    pub fn change_key(&mut self, key: String) {
        if self.enabled && self.key != key { self.enable(key); }
    }
    pub fn observe(&mut self, view: Option<Bbox>, lang: &'static str, now: Instant) {
        let view = view.map(|b|(b,lang));
        if self.observed != view { self.observed = view; self.changed = Some(now); }
    }
    pub fn begin(&mut self, now: Instant) -> Option<(u64,String,Bbox,usize,&'static str)> {
        if !self.enabled || self.changed.is_none_or(|t| now.duration_since(t) < DEBOUNCE) { return None; }
        let (view,lang) = self.observed?;
        self.cache.maintain();
        let reusable = self.data.as_ref().is_some_and(|d| d.lang == lang && d.bbox.contains(view)
            && (!d.incomplete || d.cached.is_some() || view.area() >= d.bbox.area()/4.0
                || Region::for_view(view)==d.region));
        if !reusable {
            self.preserve_partial();
            self.generation = self.generation.wrapping_add(1);
            let (region,cached)=match self.cache.area(view,lang) {
                Some((r,c)) => (r,Some(c)), None => (Region::for_view(view),None),
            };
            let fallback=if cached.is_none() {self.cache.overlapping(region.bbox(),lang)} else {None};
            self.data=Some(Dataset::new(region,lang,cached,fallback));
        }
        let d = self.data.as_mut()?;
        // Cache lookup is independent of request credentials and in-flight slots.
        if self.flight.is_some() || self.detail_flight.is_some() {return None;}
        if d.cached.as_ref().is_some_and(|c|c.expired()) {
            d.cached=None; d.restart();
        }
        if d.fallback.as_ref().is_some_and(|c|c.expired()) {
            d.fallback=None; d.combined.clear();
        }
        if d.done && (d.retry_at.is_some_and(|t|now>=t)
            || (d.retry_at.is_none() && d.cached.as_ref().is_some_and(|c|!c.fresh()))) {
            if d.cached.is_none() {
                // Preserve visible partial results across a retry, even if disk
                // caching is unavailable. Do not extend the age of older data.
                let saved=d.fallback.as_ref().map_or_else(cache::now,|c|c.saved);
                let visible=d.visible().to_vec();
                d.fallback=self.cache.overlapping(d.bbox,d.lang)
                    .or_else(|| (!visible.is_empty()).then_some(Stored{saved,value:visible}));
            }
            d.restart();
        }
        self.blocked_keys.retain(|_, until| now < *until);
        if self.key.is_empty() || d.done || self.last_request.is_some_and(|t| now.duration_since(t) < INTERVAL)
            || self.blocked_keys.contains_key(&self.key) { return None; }
        self.last_request = Some(now); self.flight = Some((self.generation, self.key.clone()));
        Some((self.generation,self.key.clone(),d.bbox,d.page,d.lang))
    }
    pub fn complete(&mut self, generation: u64, result: Result<Page,&'static str>, now: Instant) {
        if self.flight.as_ref().map(|(id, _)| *id) != Some(generation) { return; }
        let (_, request_key) = self.flight.take().unwrap();
        if matches!(&result,Err("wm_rate_error")) {
            self.blocked_keys.insert(request_key, now+Duration::from_secs(300));
        }
        if generation != self.generation || !self.enabled { return; }
        let Some(d) = self.data.as_mut() else { return; };
        match result {
            Err(e) => { d.error=Some(e); d.done=true; d.incomplete=true;
                d.retry_at=Some(now+Duration::from_secs(if e=="wm_rate_error" {300} else {60})); }
            Ok(page) => {
                if d.page > 1 && d.found != page.found { d.incomplete=true; }
                d.found=page.found;
                if page.raw_count != page.places.len() { d.incomplete=true; }
                let mut added=0;
                for place in page.places {
                    if d.ids.contains(&place.id) { continue; }
                    if d.vertices+place.polygon.len()>MAX_VERTICES { d.incomplete=true; d.done=true; break; }
                    d.vertices += place.polygon.len(); d.ids.insert(place.id); d.places.push(place); added+=1;
                }
                d.places.sort_by(|a,b| b.area.total_cmp(&a.area));
                let exhausted = d.page.saturating_mul(page.count) >= page.found;
                if exhausted || d.page>=MAX_PAGES || added==0 || page.raw_count<page.count {
                    d.done=true; d.incomplete |= d.places.len()!=page.found;
                } else { d.page+=1; }
            }
        }
        if d.done && !d.incomplete && d.error.is_none() {
            let data=Stored::new(std::mem::take(&mut d.places));
            self.cache.save_area(d.region,d.lang,&data);
            d.cached=Some(data); d.fallback=None; d.combined.clear();
        } else {
            d.merge_fallback();
            if d.done && d.cached.is_none() {
                self.cache.save_partial(d.region,d.lang,&d.places);
            }
            if d.done && d.retry_at.is_none() {
                d.retry_at=Some(now+Duration::from_secs(300));
            }
        }
    }
    pub fn cached_details(&mut self,id:u64,lang:&str) -> DetailStatus {
        match self.cache.details(id,lang) {
            Some(c) if c.fresh() => DetailStatus::Ready(c.value),
            Some(c) => DetailStatus::Cached { days:c.days(),data:c.value,refresh:DetailRefresh::Pending },
            None => DetailStatus::Pending,
        }
    }
    pub fn save_details(&mut self,id:u64,lang:&str,data:&Details) { self.cache.save_details(id,lang,data); }
    pub fn new_detail_ticket(&mut self) -> u64 {
        self.detail_ticket = self.detail_ticket.wrapping_add(1);
        self.detail_ticket
    }
    /// Both request types share one in-flight slot and the same quota clock.
    pub fn begin_details(&mut self, ticket: u64, now: Instant) -> Result<Option<String>, &'static str> {
        if !self.enabled || self.key.is_empty() { return Err("wm_key_missing"); }
        self.blocked_keys.retain(|_, until| now < *until);
        if self.blocked_keys.contains_key(&self.key) { return Err("wm_rate_error"); }
        if self.flight.is_some() || self.detail_flight.is_some()
            || self.last_request.is_some_and(|t| now.duration_since(t) < INTERVAL) { return Ok(None); }
        self.last_request = Some(now);
        self.detail_flight = Some((ticket, self.key.clone()));
        Ok(Some(self.key.clone()))
    }
    pub fn complete_details(&mut self, ticket: u64, result: &Result<Details, &'static str>, now: Instant) -> bool {
        if self.detail_flight.as_ref().map(|(id, _)| *id) != Some(ticket) { return false; }
        let (_, key) = self.detail_flight.take().unwrap();
        if matches!(result, Err("wm_rate_error")) {
            self.blocked_keys.insert(key, now + Duration::from_secs(300));
        }
        true
    }
    pub fn places(&self, view: Option<Bbox>) -> &[Place] {
        if !self.enabled || view.is_none() { return &[]; }
        self.data.as_ref().filter(|d| d.lang==crate::i18n::current_lang())
            .map_or(&[],Dataset::visible)
    }
    pub fn status(&self, view: Option<Bbox>) -> String {
        let Some(view) = view else { return crate::t!("wm_zoom").into(); };
        let blocked=self.blocked_keys.get(&self.key).is_some_and(|t| Instant::now()<*t);
        let Some(d) = self.data.as_ref().filter(|d| d.bbox.contains(view) && d.lang==crate::i18n::current_lang())
            else { return crate::t!("wm_loading").into(); };
        let error=if self.key.is_empty() {Some("wm_key_missing")} else if blocked {Some("wm_rate_error")} else {d.error};
        if let Some(c)=d.cached.as_ref().filter(|c|!c.expired()) {
            if c.fresh() { return format!("{}: {}",crate::t!("wm_objects"),c.value.len()); }
            let note=if let Some(e)=error {crate::i18n::translate(e)} else if d.done && d.incomplete {crate::t!("wm_partial")} else {crate::t!("wm_loading")};
            return format!("{}: {} | {}",age_label(c.days()),c.value.len(),note);
        }
        if let Some(c)=d.fallback.as_ref().filter(|c|!c.expired()) {
            let note=error.map(crate::i18n::translate).unwrap_or_else(|| crate::t!("wm_partial"));
            return format!("{}: {} | {}",age_label(c.days()),d.visible().len(),note);
        }
        if let Some(e)=error {
            if !d.places.is_empty() {
                return format!("{}: {} | {}",crate::t!("wm_partial"),d.places.len(),crate::i18n::translate(e));
            }
            return crate::i18n::translate(e).into();
        }
        let label=if !d.done { crate::t!("wm_loading") } else if d.incomplete { crate::t!("wm_partial") } else { crate::t!("wm_objects") };
        format!("{}: {}/{}",label,d.places.len(),d.found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str=r#"{"folder":[{"id":"55","name":"test","polygon":[{"x":2.0,"y":48.0},{"x":2.1,"y":48.0},{"x":2.0,"y":48.1}]}],"page":1,"count":100,"found":"1"}"#;
    #[test]
    fn diagnostics_classify_error_envelopes_without_exposing_text() {
        let v = serde_json::json!({"error":{"code":42,"message":"Rate limit exceeded; secret"}});
        assert_eq!(api_error_hint(&v), "possible_rate_limit");
        assert_eq!(field_shape(&v, &["error", "folder"]), "error=object folder=missing");
        let v = serde_json::json!({"message":"Invalid API key: secret"});
        assert_eq!(api_error_hint(&v), "possible_key_error");
        assert_eq!(api_error_hint(&serde_json::json!({"message":"secret"})), "unknown");
    }
    #[test]
    fn nested_debug_rate_limit_is_not_a_schema_error() {
        let body = br#"{"debug":{"code":1004,"message":"Key limit has been reached"}}"#;
        assert_eq!(body.len(), 62);
        assert_eq!(parse_page(body, 1).unwrap_err(), "wm_rate_error");
        assert_eq!(parse_details(body, 55).err(), Some("wm_rate_error"));
        let value: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(api_error_code(&value), Some(1004));
        assert_eq!(api_error_hint(&value), "possible_rate_limit");
        assert_eq!(parse_page(br#"{"debug":{"code":"1004"}}"#, 1).unwrap_err(), "wm_rate_error");
        assert_eq!(parse_page(br#"{"debug":{"code":9999,"message":"unknown"}}"#, 1).unwrap_err(), "wm_response_error");
    }
    #[test]
    fn diagnostic_paths_preserve_rejection() {
        assert!(parse_page(b"<html>temporary error</html>", 1).is_err());
        assert!(parse_page(br#"{"error":{"code":42,"message":"quota exceeded"}}"#, 1).is_err());
        assert!(parse_page(br#"{"folder":[],"page":1,"count":100,"found":0}"#, 1).is_err());
        assert!(parse_page(br#"{"folder":[{"id":"55","polygon":null}],"page":1,"count":100,"found":"1"}"#, 1).is_err());
        assert!(parse_page(SAMPLE.as_bytes(), 2).is_err());
    }
    #[test]
    fn details_schema_and_optional_fields() {
        let d = parse_details(br#"{"id":55,"title":"Tower","description":"First\nSecond","tags":[{"title":"tower"},{"title":null}],"location":{"street":"Champ de Mars","housenumber":"5","city":"Paris"},"photos":[],"comments":[]}"#, 55).unwrap();
        assert_eq!(d.title, "Tower");
        assert_eq!(d.description, "First\nSecond");
        assert_eq!(d.address, "Champ de Mars, 5, Paris");
        assert_eq!(d.categories, vec!["tower".to_owned()]);
        let empty = parse_details(br#"{"id":55,"description":null}"#, 55).unwrap();
        assert!(empty.description.is_empty() && empty.categories.is_empty());
        assert_eq!(place_url(55), "https://wikimapia.org/55/");
    }
    #[test]
    fn details_reject_wrong_or_deleted_object() {
        assert!(parse_details(br#"{"id":56}"#, 55).is_err());
        assert!(parse_details(br#"{"id":55,"is_deleted":true}"#, 55).is_err());
        assert!(parse_details(b"[]", 55).is_err());
    }
    #[test]
    fn details_and_pages_share_rate_limiter() {
        let now = Instant::now();
        let b = Bbox { west: 2., south: 48., east: 2.1, north: 48.1 };
        let mut s = State::default(); s.enable("test".into()); s.observe(Some(b), "en", now);
        let sent = now + DEBOUNCE;
        let generation = s.begin(sent).unwrap().0;
        let ticket = s.new_detail_ticket();
        assert!(s.begin_details(ticket, sent + INTERVAL).unwrap().is_none());
        s.complete(generation, parse_page(SAMPLE.as_bytes(), 1), sent + INTERVAL);
        assert!(s.begin_details(ticket, sent + INTERVAL).unwrap().is_some());
        let other = Bbox { west: 3., east: 3.1, ..b };
        s.observe(Some(other), "en", sent + INTERVAL);
        assert!(s.begin(sent + INTERVAL * 2).is_none());
        assert!(!s.complete_details(ticket + 1, &Err("wm_network_error"), sent + INTERVAL * 2));
        assert!(s.complete_details(ticket, &Err("wm_network_error"), sent + INTERVAL * 2));
        assert!(s.begin(sent + INTERVAL * 2).is_some());
    }
    #[test]
    fn detail_rate_error_blocks_only_request_key() {
        let now = Instant::now(); let mut s = State::default(); s.enable("app".into());
        let ticket = s.new_detail_ticket();
        assert!(s.begin_details(ticket, now).unwrap().is_some());
        s.change_key("personal".into());
        assert!(s.complete_details(ticket, &Err("wm_rate_error"), now));
        let ticket = s.new_detail_ticket();
        assert!(s.begin_details(ticket, now + INTERVAL).unwrap().is_some());
        assert!(s.complete_details(ticket, &Err("wm_network_error"), now + INTERVAL));
        s.change_key("app".into());
        let ticket = s.new_detail_ticket();
        assert_eq!(s.begin_details(ticket, now + INTERVAL * 2), Err("wm_rate_error"));
    }
    #[test] fn box_schema() { let p=parse_page(SAMPLE.as_bytes(),1).unwrap(); assert_eq!(p.places[0].id,55); assert_eq!(p.found,1); }
    #[test] fn malformed_and_wrong_page() { assert!(parse_page(b"[]",1).is_err()); assert!(parse_page(SAMPLE.as_bytes(),2).is_err()); }
    #[test]
    fn hover_uses_polygon_not_bounding_box() {
        let p = Place { id: 1, name: "triangle".into(), polygon: vec![(0.,0.),(10.,0.),(0.,10.)],
            bounds: (0.,0.,10.,10.), area: 100. };
        assert!(p.contains((2.,2.)));
        assert!(p.contains((5.,5.)));
        assert!(p.contains((0.,0.)));
        assert!(!p.contains((8.,8.)));
        assert!(!p.contains((-1.,2.)));
    }
    #[test]
    fn hover_handles_concave_polygons_and_repeated_vertices() {
        let p = Place { id: 1, name: "L".into(),
            polygon: vec![(0.,0.),(4.,0.),(4.,1.),(4.,1.),(1.,1.),(1.,4.),(0.,4.),(0.,0.)],
            bounds: (0.,0.,4.,4.), area: 16. };
        assert!(p.contains((0.5,3.)));
        assert!(p.contains((3.,0.5)));
        assert!(!p.contains((2.,2.)));
    }
    #[test]
    fn switching_keys_does_not_inherit_rate_limit_cooldown() {
        let now=Instant::now(); let b=Bbox{west:2.0,south:48.0,east:2.1,north:48.1};
        let mut s=State::default(); s.enable("app".into()); s.observe(Some(b),"en",now);
        let sent=now+DEBOUNCE;
        let id=s.begin(sent).unwrap().0;
        s.change_key("personal".into()); s.observe(Some(b),"en",sent);
        s.complete(id,Err("wm_rate_error"),sent);
        let next=sent+INTERVAL;
        let id=s.begin(next).unwrap().0;
        s.complete(id,parse_page(SAMPLE.as_bytes(),1),next);
        s.change_key("app".into()); s.observe(Some(b),"en",next);
        assert!(s.begin(next+INTERVAL).is_none());
        assert!(s.begin(sent+Duration::from_secs(300)).is_some());
    }
    #[test] fn limiter_and_stale_response() {
        let now=Instant::now(); let b=Bbox{west:2.0,south:48.0,east:2.1,north:48.1};
        let mut s=State::default(); s.enable("test".into()); s.observe(Some(b),"en",now);
        assert!(s.begin(now).is_none()); let id=s.begin(now+DEBOUNCE).unwrap().0;
        s.disable(); s.enable("test2".into()); s.observe(Some(b),"en",now+DEBOUNCE);
        s.complete(id,parse_page(SAMPLE.as_bytes(),1),now+DEBOUNCE);
        assert!(s.data.is_none()); assert!(s.begin(now+DEBOUNCE*2).is_none());
        assert!(s.begin(now+DEBOUNCE+INTERVAL).is_some());
    }
}
