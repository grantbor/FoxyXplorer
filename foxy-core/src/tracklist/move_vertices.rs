//! Transactional translation of original track vertices, independent of GUI.
use std::{collections::HashSet, sync::Arc};
use crate::{domain::{FileSource, Track, TrackPoint, recompute_track_stats},
    map::{hit::VertexRef, xyz::{Camera, project_world}, XyzView}, selection::Selection};
use super::TrackListEditError;

/// The selected rows of the active track at drag start. Other tracks are
/// deliberately outside the scope of a TrackList gesture. Nothing is changed
/// until the caller validates the gesture and installs the prepared result.
pub struct VertexMove {
    source: Arc<Track>,
    initial: HashSet<VertexRef>,
    hit: VertexRef,
    keep: bool,
}

impl VertexMove {
    pub fn new(source: Arc<Track>, selection: &Selection, hit: VertexRef, ctrl: bool)
        -> Result<Self, TrackListEditError> {
        use TrackListEditError::*;
        if source.area.is_some() || matches!(&source.source, FileSource::Synced { .. }) {
            return Err(ProtectedTrack);
        }
        if !source.visible || hit.resolve(&source).is_none() { return Err(StaleGeometry); }
        let mut initial = HashSet::new();
        for &key in &selection.points {
            if key.0 != source.id { continue; }
            let vertex = VertexRef::from(key);
            if vertex.resolve(&source).is_none() { return Err(InvalidSelection); }
            initial.insert(vertex);
        }
        let keep = ctrl || initial.contains(&hit);
        Ok(Self { source, initial, hit, keep })
    }

    pub fn source(&self) -> &Arc<Track> { &self.source }
    pub fn hit(&self) -> VertexRef { self.hit }
    pub fn contains(&self, vertex: VertexRef) -> bool {
        vertex == self.hit || (self.keep && self.initial.contains(&vertex))
    }
    pub fn vertices(&self) -> impl Iterator<Item=VertexRef> + '_ {
        // The dragged vertex comes first, even for a very large selection.
        std::iter::once(self.hit).chain(self.initial.iter().copied().take(if self.keep { self.initial.len() } else { 0 })
            .filter(|&v| v != self.hit))
    }
    pub fn len(&self) -> usize {
        if self.keep { self.initial.len() + (!self.initial.contains(&self.hit)) as usize } else { 1 }
    }
    pub fn matches_source(&self, current: &Arc<Track>) -> bool {
        Arc::ptr_eq(&self.source, current) && current.visible && current.area.is_none()
            && !matches!(&current.source, FileSource::Synced { .. })
    }

    fn matches_selection(&self, selection: &Selection) -> bool {
        let mut count = 0;
        for &key in &selection.points {
            if key.0 != self.source.id { continue; }
            if !self.initial.contains(&VertexRef::from(key)) { return false; }
            count += 1;
        }
        count == self.initial.len()
    }

    /// Proposed (latitude, longitude) of the dragged hit, using the same
    /// full-precision conversion as the release transaction.
    pub fn proposed_hit_coordinates(&self, delta: (f64,f64)) -> Option<(f64,f64)> {
        self.proposed_vertex_coordinates(self.hit,delta)
    }

    /// Exact render-only coordinate for any vertex in this captured move.
    /// Reuse the release transaction's world conversion without cloning the
    /// source or recomputing statistics during a pointer gesture.
    pub fn proposed_vertex_coordinates(&self, vertex: VertexRef, delta: (f64,f64)) -> Option<(f64,f64)> {
        if vertex.track_id != self.source.id || !self.contains(vertex) {return None;}
        translated_coordinates(vertex.resolve(&self.source)?,delta)
    }

    /// Delta in normalized Mercator world coordinates, not latitude degrees
    /// or physical pixels. Translate every vertex from its original snapshot
    /// exactly once, so mouse sampling does not accumulate roundoff. Reject
    /// the entire operation on a stale source/selection or an invalid fix.
    /// No history, selection or source object is modified here.
    pub fn prepare(&self, current: &Arc<Track>, selection: &Selection, delta: (f64,f64))
        -> Result<Track, TrackListEditError> {
        use TrackListEditError::*;
        if current.area.is_some() || matches!(&current.source, FileSource::Synced { .. }) {
            return Err(ProtectedTrack);
        }
        if !self.matches_source(current) { return Err(StaleGeometry); }
        if !self.matches_selection(selection) { return Err(InvalidSelection); }
        if !delta.0.is_finite() || !delta.1.is_finite() { return Err(InvalidSelection); }
        if delta == (0.0,0.0) { return Err(NoEffect); }
        let mut result = current.as_ref().clone();
        // COW detaches the geometry just once, only on the release path.
        let mut changed = false;
        for vertex in self.vertices() {
            let original = vertex.resolve(current).ok_or(InvalidSelection)?;
            let (lat,lon) = translated_coordinates(original,delta).ok_or(InvalidSelection)?;
            let p = &mut result.segments[vertex.segment].points[vertex.point];
            changed |= p.lat != lat || p.lon != lon;
            p.lat=lat; p.lon=lon;
        }
        if !changed { return Err(NoEffect); }
        recompute_track_stats(&mut result);
        Ok(result)
    }

    /// Called only after the prepared coordinate-only edit is installed.
    /// Source row identities have not changed. Keep unrelated selections.
    pub fn publish_selection(&self, selection: &mut Selection) {
        if !self.keep { selection.points.retain(|&(id,_,_)| id != self.source.id); }
        selection.points.insert(self.hit.into());
        selection.tracks.insert(self.source.id);
    }
}

// Shared by preview and commit. Avoid roundtripping an axis on which the
// cursor did not move. No clamping of an invalid proposed position.
fn translated_coordinates(original: &TrackPoint, delta: (f64,f64)) -> Option<(f64,f64)> {
    let (x,y) = project_world(original.lat,original.lon)?;
    let translated = Camera::from_xyz(XyzView { x:x+delta.0, y:y+delta.1, zoom:0.0 })?;
    let (lat,lon) = translated.lat_lon();
    Some((if delta.1 == 0.0 { original.lat } else { lat },
        if delta.0 == 0.0 { original.lon } else { lon }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{TrackSegment, new_drawn_track};
    fn fixture() -> Arc<Track> {
        let point = |lon| TrackPoint { lon, lat:55.123456789, ele:Some(12.5), time:Some(1000.25),
            hdop:Some(0.75), speed_m_s:Some(2.5) };
        let mut t=new_drawn_track(42,"move".into(),[10,20,30],vec![point(83.0),point(83.01)]);
        t.segments.push(TrackSegment{points:vec![]});
        t.segments.push(TrackSegment{points:vec![point(83.02)]});
        recompute_track_stats(&mut t);
        Arc::new(t)
    }
    #[test]
    fn selected_group_moves_in_mercator_and_keeps_source_fields() {
        let t=fixture();
        let mut s=Selection::default(); s.points.extend([(42,0,0),(42,2,0),(9,0,0)]);
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((42,0,0)),false).unwrap();
        assert_eq!(plan.len(),2);
        let moved=plan.prepare(&t,&s,(0.00001,-0.00002)).unwrap();
        for vertex in plan.vertices() {
            let old=vertex.resolve(&t).unwrap(); let p=vertex.resolve(&moved).unwrap();
            let a=project_world(old.lat,old.lon).unwrap(); let b=project_world(p.lat,p.lon).unwrap();
            assert!((b.0-a.0-0.00001).abs()<1e-12 && (b.1-a.1+0.00002).abs()<1e-12);
            assert_eq!((p.ele,p.time,p.hdop,p.speed_m_s),(old.ele,old.time,old.hdop,old.speed_m_s));
        }
        assert_eq!(moved.segments[0].points[1].lon,t.segments[0].points[1].lon);
        assert!(moved.segments[1].points.is_empty());
        assert_eq!((moved.id,&moved.name,&moved.props),(t.id,&t.name,&t.props));
        assert_eq!(t.segments[0].points[0].lon,83.0);
        plan.publish_selection(&mut s);
        assert_eq!(s.points,HashSet::from([(42,0,0),(42,2,0),(9,0,0)]));
    }
    #[test]
    fn unselected_press_replaces_or_adds_only_in_current_track() {
        let t=fixture();
        for ctrl in [false,true] {
            let mut s=Selection::default(); s.points.extend([(42,0,0),(9,0,0)]);
            let plan=VertexMove::new(t.clone(),&s,VertexRef::from((42,0,1)),ctrl).unwrap();
            assert_eq!(plan.len(),if ctrl {2} else {1});
            let moved=plan.prepare(&t,&s,(0.00001,0.0)).unwrap();
            assert_eq!(moved.segments[0].points[0].lon!=83.0,ctrl);
            assert_eq!(moved.segments[0].points[1].lat,t.segments[0].points[1].lat);
            assert_eq!(s.points.len(),2);
            plan.publish_selection(&mut s);
            assert!(s.points.contains(&(9,0,0)) && s.points.contains(&(42,0,1)));
            assert_eq!(s.points.contains(&(42,0,0)),ctrl);
        }
    }
    #[test]
    fn table_coordinate_rebuild_keeps_row_identity_and_last_click() {
        use crate::tracklist::{TrackTable,TrackListSelection};
        let t=fixture(); let table=TrackTable::new(t.clone());
        let mut s=Selection::default();
        let mut view=TrackListSelection::from_selection(&table,&s);
        view.map_click(&table,&mut s,Some(0),false,false).unwrap();
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((42,2,0)),true).unwrap();
        let moved=Arc::new(plan.prepare(&t,&s,(0.00001,0.0)).unwrap());
        let replacement=TrackTable::new(moved);
        plan.publish_selection(&mut s);
        view.reconcile_coordinates(&replacement,&s);
        assert!(view.contains(0) && view.contains(2));
        assert_eq!(view.anchor(),Some(0));
        assert_eq!(view.len(),2);
        assert_ne!(replacement.source_track().segments[0].points[0].lon,83.0);
    }
    #[test]
    fn stale_invalid_and_protected_moves_are_atomic() {
        use TrackListEditError::*;
        let t=fixture(); let mut s=Selection::default();
        let hit=VertexRef::from((42,0,0));
        let plan=VertexMove::new(t.clone(),&s,hit,false).unwrap();
        assert_eq!(plan.prepare(&t,&s,(0.0,0.0)).unwrap_err(),NoEffect);
        assert_eq!(plan.prepare(&t,&s,(1.0,0.0)).unwrap_err(),InvalidSelection);
        assert_eq!(plan.prepare(&t,&s,(f64::NAN,0.0)).unwrap_err(),InvalidSelection);
        let mut changed=t.clone(); Arc::make_mut(&mut changed).name="changed".into();
        assert_eq!(plan.prepare(&changed,&s,(0.0001,0.0)).unwrap_err(),StaleGeometry);
        s.points.insert((42,0,1));
        assert_eq!(plan.prepare(&t,&s,(0.0001,0.0)).unwrap_err(),InvalidSelection);
        Arc::make_mut(&mut changed).source=FileSource::Synced{path:"managed.plt".into()};
        assert!(matches!(VertexMove::new(changed,&s,hit,false),Err(ProtectedTrack)));
        assert_eq!(t.segments[0].points[0].lon,83.0);
    }
}
