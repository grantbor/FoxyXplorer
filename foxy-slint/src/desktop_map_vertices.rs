//! Map editing scope independent of the native TrackList. No table metrics.
use crate::desktop_tracklist::MarkerSource;
use foxy_core::{domain::Track, map::hit::{VertexHit, VertexRef}, selection::Selection,
    tracklist::{VertexMove, TrackListEditError}};
use foxy_render::vertices::VertexMask;
use std::{collections::{HashMap, HashSet}, sync::Arc};

type PointKey = (u64,usize,usize);

struct Source {
    track: Arc<Track>,
    offsets: Vec<usize>,
    count: usize,
    mask: VertexMask,
}

#[derive(Default)]
pub(crate) struct MapVertices {
    sources: Vec<Source>,
    ids: HashSet<u64>,
    revision: u64,
    selection_revision: u64,
    anchor: Option<VertexRef>,
}

impl MapVertices {
    pub fn clear(&mut self) {
        self.sources.clear(); self.ids.clear();
        self.revision=self.revision.wrapping_add(1); self.anchor=None;
    }

    /// Table tokens occupy the even namespace; standalone tokens the odd.
    pub fn token(&self) -> Option<u64> {
        if self.sources.is_empty() { return None; }
        self.revision.checked_mul(2)?.checked_add(1)
    }
    pub fn ids(&self) -> &HashSet<u64> { &self.ids }
    pub fn matches(&self, sources: &[Arc<Track>]) -> bool {
        self.sources.len()==sources.len()
            && self.sources.iter().zip(sources).all(|(a,b)|Arc::ptr_eq(&a.track,b))
    }
    pub fn sync(&mut self, sources: &[Arc<Track>], selection: &Selection) -> bool {
        if self.matches(sources) {return false;}
        self.clear();
        for track in sources {
            let mut offsets=vec![0];
            for seg in &track.segments {
                offsets.push(offsets.last().copied().unwrap_or(0)+seg.points.len());
            }
            self.ids.insert(track.id);
            self.sources.push(Source {track:track.clone(),offsets,count:0,mask:VertexMask::None});
        }
        self.refresh_selection(selection);
        true
    }
    /// A coordinate-only replacement may preserve the last-click source index.
    pub fn sync_coordinate_edit(&mut self, sources:&[Arc<Track>], selection:&Selection) {
        let anchor=self.anchor.filter(|&v|sources.iter().any(|t|v.resolve(t).is_some()));
        self.sync(sources,selection); self.anchor=anchor;
    }
    /// Group once by source, not a scan of all selected points per track.
    /// Called only on source/selection changes, not camera-only ticks.
    pub fn refresh_selection(&mut self, selection:&Selection) {
        if self.sources.is_empty() {return;}
        let mut rows:HashMap<u64,Vec<usize>>=HashMap::new();
        let by_id:HashMap<_,_>=self.sources.iter().map(|s|(s.track.id,s)).collect();
        for &key in &selection.points {
            let Some(s)=by_id.get(&key.0) else {continue;};
            let v=VertexRef::from(key);
            if v.resolve(&s.track).is_some() {
                rows.entry(key.0).or_default().push(s.offsets[key.1]+key.2);
            }
        }
        for s in &mut self.sources {
            let rows=rows.remove(&s.track.id).unwrap_or_default();
            s.count=rows.len();
            s.mask=VertexMask::from_rows(*s.offsets.last().unwrap_or(&0),s.count,rows.into_iter());
        }
        self.selection_revision=self.selection_revision.wrapping_add(1);
    }
    // Structural sync retired every old anchor. The inserted point is now
    // the exact selected key, so Shift-range selection can start from it.
    pub fn anchor_inserted(&mut self, vertex: VertexRef) {
        if self.sources.iter().any(|source| vertex.resolve(&source.track).is_some()) {
            self.anchor = Some(vertex);
        }
    }
    pub fn marker_sources(&self) -> Vec<MarkerSource> {
        let Some(revision)=self.token() else {return Vec::new();};
        self.sources.iter().map(|s|MarkerSource {track:s.track.clone(),revision,
            selection_revision:self.selection_revision,selected_count:s.count,anchor:None}).collect()
    }
    pub fn marker_masks(&self) -> Vec<VertexMask> {
        self.sources.iter().map(|s|s.mask.clone()).collect()
    }

    pub fn click(&mut self, selection:&mut Selection, hit:Option<&VertexHit>, ctrl:bool, shift:bool)->bool {
        // D may never enlarge the object selection, even if a stale caller
        // retained an old source list after deselecting a track.
        if self.ids.is_empty() || !self.ids.is_subset(&selection.tracks) {return false;}
        let Some(hit)=hit else {
            if !ctrl && !shift {
                selection.points.retain(|&(id,_,_)|!self.ids.contains(&id));
                self.anchor=None; self.refresh_selection(selection);
            }
            return true;
        };
        let Some(s)=self.sources.iter().find(|s|s.track.id==hit.vertex.track_id) else {return false;};
        if hit.resolve_current(&s.track).is_none() {return false;}
        let vertex=hit.vertex; let key:PointKey=vertex.into();
        if ctrl {
            if !selection.points.remove(&key) {selection.points.insert(key);}
        } else if let Some(range)=self.anchor.filter(|_|shift).and_then(|anchor| {
            let sources:Vec<_>=self.sources.iter().map(|s|s.track.clone()).collect();
            foxy_core::map::hit::vertex_range(&sources,&self.ids,anchor,vertex)
        }) {
            selection.points.extend(range.into_iter().map(PointKey::from));
        } else {
            selection.points.retain(|&(id,_,_)|!self.ids.contains(&id));
            selection.points.insert(key);
        }
        self.anchor=Some(vertex); self.refresh_selection(selection); true
    }
    pub fn marquee(&mut self,selection:&mut Selection,hits:&[VertexRef],append:bool,subtract:bool)->bool {
        if self.ids.is_empty() || !self.ids.is_subset(&selection.tracks) {return false;}
        let by_id:HashMap<_,_>=self.sources.iter().map(|s|(s.track.id,&s.track)).collect();
        if hits.iter().any(|&v|by_id.get(&v.track_id).is_none_or(|t|v.resolve(t).is_none())) {return false;}
        if !append && !subtract {selection.points.retain(|&(id,_,_)|!self.ids.contains(&id));}
        for &v in hits {
            foxy_core::selection::apply_marquee_selection(&mut selection.points,v.into(),subtract);
        }
        self.refresh_selection(selection); true
    }
}

/// One gesture may contain several already-tested single-source plans. The
/// complete scoped selection is frozen, and all replacements are prepared
/// before the controller installs any of them or records a history entry.
pub(crate) struct VertexMoveBatch {
    plans: Vec<VertexMove>,
    scope: HashSet<u64>,
    initial: HashMap<u64,Selection>,
    initial_count: usize,
    keep: bool,
}
impl VertexMoveBatch {
    pub fn new(tracks:&[Arc<Track>],scope:HashSet<u64>,selection:&Selection,hit:VertexRef,ctrl:bool,
        protected:impl Fn(u64)->bool)->Result<Self,TrackListEditError> {
        use TrackListEditError::*;
        if !scope.contains(&hit.track_id) {return Err(StaleGeometry);}
        if !scope.is_subset(&selection.tracks) {return Err(InvalidSelection);}
        let mut initial:HashMap<u64,Selection>=HashMap::new();
        let mut initial_count=0;
        for &key in &selection.points {
            if scope.contains(&key.0) {initial.entry(key.0).or_default().points.insert(key);initial_count+=1;}
        }
        let keep=ctrl || selection.points.contains(&PointKey::from(hit));
        let mut plans=Vec::new();
        let primary=tracks.iter().find(|t|t.id==hit.track_id).ok_or(StaleGeometry)?;
        if protected(primary.id) {return Err(ProtectedTrack);}
        plans.push(VertexMove::new(primary.clone(),initial.entry(primary.id).or_default(),hit,ctrl)?);
        if keep {
            for t in tracks {
                if t.id==hit.track_id {continue;}
                let Some(s)=initial.get(&t.id) else {continue;};
                let Some(&key)=s.points.iter().next() else {continue;};
                if protected(t.id) {return Err(ProtectedTrack);}
                plans.push(VertexMove::new(t.clone(),s,VertexRef::from(key),true)?);
            }
        }
        Ok(Self{plans,scope,initial,initial_count,keep})
    }
    pub fn plans(&self)->&[VertexMove] {&self.plans}
    pub fn primary(&self)->&VertexMove {&self.plans[0]}
    pub fn len(&self)->usize {self.plans.iter().map(VertexMove::len).sum()}
    pub fn scope(&self)->&HashSet<u64> {&self.scope}
    pub fn scope_is_selected(&self,selection:&Selection)->bool {
        self.scope.is_subset(&selection.tracks)
    }
    pub fn matches_selection(&self,selection:&Selection)->bool {
        if !self.scope_is_selected(selection) {return false;}
        let mut count=0;
        for key in &selection.points {
            if self.scope.contains(&key.0) {
                if self.initial.get(&key.0).is_none_or(|s|!s.points.contains(key)) {return false;}
                count+=1;
            }
        }
        count==self.initial_count
    }
    pub fn prepare(&self,plan:&VertexMove,current:&Arc<Track>,delta:(f64,f64))->Result<Track,TrackListEditError> {
        plan.prepare(current,self.initial.get(&current.id).ok_or(TrackListEditError::InvalidSelection)?,delta)
    }
    pub fn publish_selection(&self,selection:&mut Selection) {
        if !self.keep {selection.points.retain(|&(id,_,_)|!self.scope.contains(&id));}
        self.primary().publish_selection(selection);
    }
}
