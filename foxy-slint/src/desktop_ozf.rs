//! D4.2b local raster adapter. One bounded decoder, no Slint image on the
//! worker thread, no writes to the kit. Cache entries are scoped to a kit.
use crate::{DesktopTile, DesktopWindow, desktop_view::{ViewRows,replace_rows}};
use foxy_core::map::xyz::{Camera,Viewport};
use foxy_services::{local_kit::Layer,local_raster::{BlockId,BlockPixels,RasterInfo,RasterPlan,decode_block}};
use slint::{Image,Rgba8Pixel,SharedPixelBuffer,VecModel};
use std::{collections::{HashMap,HashSet},io,sync::mpsc::{self,Receiver,SyncSender,TryRecvError},thread};

const MAX_BYTES:usize=128*1024*1024;
const MAX_ENTRIES:usize=2048;
// A bounded batch reduces the timer round trips without publishing partial views.
const BATCH:usize=32;

type Reply=(u64,Vec<(BlockId,Result<BlockPixels,String>)>);
struct Request { generation:u64, ids:Vec<BlockId> }
struct Entry { image:Option<Image>, bytes:usize, failed:bool, touched:u64 }

pub(crate) struct LocalCache {
    infos:Vec<RasterInfo>,
    original_indices:Vec<usize>,
    original_count:usize,
    style_names:Vec<String>,
    tx:SyncSender<Request>,
    rx:Receiver<Reply>,
    pending:bool,
    disconnected:bool,
    generation:u64,
    previous:Option<(usize,Viewport,Camera)>,
    plan:RasterPlan,
    entries:HashMap<BlockId,Entry>,
    shown:Option<ViewRows>,
    clock:u64,
}

impl LocalCache {
    // Reject invalid calibrations before replacing the current kit. Returning
    // names in exactly the same order as the worker's layers keeps the model
    // index, placement keys and decoder indices aligned.
    pub(crate) fn new(layers:Vec<Layer>) -> io::Result<(Self,Vec<String>)> {
        let mut valid=Vec::new();
        let mut infos=Vec::new();
        let mut names=Vec::new();
        let mut style_names=Vec::new();
        let original_count=layers.len();
        let mut original_indices=Vec::new();
        for (original_index,layer) in layers.into_iter().enumerate() {
            let Some(info)=RasterInfo::from_layer(&layer) else {
                eprintln!("[desktop-ozf] invalid calibration: {}",layer.name);
                continue;
            };
            style_names.push(layer.name.clone());
            names.push(if layer.name.is_empty() { layer.kit_name.clone() } else { layer.name.clone() });
            infos.push(info);
            original_indices.push(original_index);
            valid.push(layer);
        }
        if valid.is_empty() { return Err(io::Error::other("no usable OZF calibration")); }
        let (tx,requests)=mpsc::sync_channel::<Request>(1);
        let (replies,rx)=mpsc::channel::<Reply>();
        // Dropping the cache closes both channels. The old worker can finish
        // at most one batch, never publish into a replacement kit.
        thread::Builder::new().name("foxy-desktop-ozf".into()).spawn(move || {
            while let Ok(request)=requests.recv() {
                let pixels=request.ids.into_iter().map(|id| {
                    let result=valid.get(id.layer).ok_or_else(|| "invalid layer".to_owned()).and_then(|layer| decode_block(layer,id));
                    (id,result)
                }).collect();
                if replies.send((request.generation,pixels)).is_err() { break; }
            }
        })?;
        Ok((Self { infos,original_indices,original_count,style_names,tx,rx,pending:false,disconnected:false,generation:0,previous:None,
            plan:RasterPlan::default(),entries:HashMap::new(),shown:None,clock:0 },names))
    }

    pub(crate) fn fit_camera(&self,index:usize,v:Viewport) -> Option<Camera> {
        self.infos.get(index)?.fit_camera(v)
    }

    pub(crate) fn valid_index(&self,index:i32) -> Option<usize> {
        usize::try_from(index).ok().filter(|&i| i<self.infos.len())
    }

    // Iced persists the original kit layer slot; its online fallback is
    // one past the last local layer. Slint may omit invalid calibrations.
    pub(crate) fn session_layer(&self,index:i32) -> usize {
        self.valid_index(index).map_or(self.original_count, |i|self.original_indices[i])
    }

    // Inverse mapping for an Iced v3 session. An online fallback slot or
    // a rejected calibration must not select an unrelated raster.
    pub(crate) fn index_for_session_layer(&self, slot: usize) -> Option<usize> {
        index_for_slot(&self.original_indices, slot)
    }

    pub(crate) fn grid_name(&self,index:i32) -> Option<&str> {
        self.valid_index(index).map(|i| self.style_names[i].as_str())
    }

    fn poll(&mut self) -> bool {
        if self.disconnected { return false; }
        match self.rx.try_recv() {
            Ok((generation,blocks)) => {
                self.pending=false;
                if generation!=self.generation { return false; }
                for (id,result) in blocks {
                    self.clock+=1;
                    let entry=match result {
                        Ok(block) => {
                            let mut pixels=SharedPixelBuffer::<Rgba8Pixel>::new(block.width,block.height);
                            pixels.make_mut_bytes().copy_from_slice(&block.rgba);
                            Entry { image:Some(Image::from_rgba8(pixels)),bytes:block.rgba.len(),failed:block.failed_tiles>0,touched:self.clock }
                        }
                        Err(e) => {
                            eprintln!("[desktop-ozf] {id:?}: {e}");
                            Entry { image:None,bytes:0,failed:true,touched:self.clock }
                        }
                    };
                    self.entries.insert(id,entry);
                }
                true
            }
            Err(TryRecvError::Empty)=>false,
            Err(TryRecvError::Disconnected)=>{
                self.pending=false;
                self.disconnected=true;
                eprintln!("[desktop-ozf] decoder stopped");
                true
            }
        }
    }

    // Stop issuing work when an online layer is selected. Retain the kit's
    // useful cached blocks but discard the outstanding obsolete response.
    pub(crate) fn suspend(&mut self) {
        if self.previous.take().is_some() {
            self.generation=self.generation.wrapping_add(1);
            self.plan=RasterPlan::default();
            self.shown=None;
        }
        self.poll();
    }

    pub(crate) fn update(&mut self,ui:&DesktopWindow,rows:&VecModel<DesktopTile>,index:usize,v:Viewport,c:Camera,refresh:bool) {
        let key=(index,v,c);
        let moved=self.previous!=Some(key);
        let switched=self.previous.is_none_or(|(old,_,_)| old!=index);
        if switched || refresh {
            self.generation=self.generation.wrapping_add(1);
            if switched { self.shown=None; }
            if refresh { self.entries.clear(); }
        }
        if moved || refresh {
            self.plan=self.infos[index].plan(index,v,c);
            self.previous=Some(key);
        }
        let completed=self.poll();
        let mut dispatch_failed=false;
        if !self.pending && !self.disconnected {
            let ids:Vec<_>=self.plan.placements.iter().filter(|p| !self.entries.contains_key(&p.id))
                .take(BATCH).map(|p| p.id).collect();
            if !ids.is_empty() {
                match self.tx.try_send(Request { generation:self.generation,ids }) {
                    Ok(())=>self.pending=true,
                    Err(mpsc::TrySendError::Full(_))=>{},
                    Err(mpsc::TrySendError::Disconnected(_))=>{
                        self.disconnected=true;
                        dispatch_failed=true;
                        eprintln!("[desktop-ozf] cannot dispatch to decoder");
                    }
                }
            }
        }
        if moved || refresh || completed || dispatch_failed {
            let visible:HashSet<_>=self.plan.placements.iter().map(|p| p.id).collect();
            for id in &visible {
                if let Some(entry)=self.entries.get_mut(id) { self.clock+=1;entry.touched=self.clock; }
            }
            let mut bytes=self.entries.values().map(|e| e.bytes).sum::<usize>();
            // Visible blocks are protected. The planner already bounds their
            // decoded pixel footprint to 512 * 256 * 256 * 4 bytes.
            while self.entries.len()>MAX_ENTRIES || bytes>MAX_BYTES {
                let victim=self.entries.iter().filter(|(id,_)| !visible.contains(id))
                    .min_by_key(|(_,entry)| entry.touched).map(|(&id,_)| id);
                let Some(victim)=victim else { break; };
                bytes=bytes.saturating_sub(self.entries.remove(&victim).unwrap().bytes);
            }
            let mut images=Vec::new();
            let mut failed=0;
            let mut missing=0;
            for p in &self.plan.placements {
                if let Some(entry)=self.entries.get(&p.id) {
                    if entry.failed { failed+=1; }
                    if let Some(picture)=entry.image.clone() {
                        images.push(DesktopTile { left:p.x,top:p.y,tile_width:p.w,tile_height:p.h,picture });
                    }
                } else { missing+=1; }
            }
            let ready=images.len() as i32;
            if view_complete(missing,self.disconnected) {
                // Publish the entire resolved viewport in a single event-loop
                // callback. Failed blocks are terminal, not an endless wait.
                self.shown=Some(ViewRows::new(v,c,images.clone()));
                replace_rows(rows,images);
            } else if switched {
                // Never retain an image from another map/provider/kit.
                rows.set_vec(Vec::new());
            } else if moved {
                // While a new view is decoded, move the last complete view
                // with the camera. Do not reveal individual new blocks.
                if let Some(shown)=self.shown.as_ref() {
                    replace_rows(rows,shown.reproject(v,c,false));
                }
            }
            // Progress reflects resolved blocks, even when they have not
            // been published yet; a partially corrupt block counts as both.
            ui.set_tile_ready(ready);
            ui.set_tile_total(self.plan.placements.len() as i32);
            ui.set_tile_pending(if self.disconnected { 0 } else { missing });
            ui.set_tile_failed(failed+if self.disconnected { missing } else { 0 });
            ui.set_local_limited(self.plan.limited);
            let (lat,lon)=c.lat_lon();
            let level=self.plan.level.map_or_else(|| "—".to_owned(),|n| n.to_string());
            ui.set_camera_info(format!("{lat:.6}, {lon:.6} · z {:.2} (OZF L{level}) · DPI {:.2}×",c.zoom,v.dpi).into());
        }
    }
}


// A failed decoder must not hold the display forever. Ordinary block errors
// are already stored as resolved entries and excluded from `missing`.
fn view_complete(missing:i32,disconnected:bool)->bool { missing==0 || disconnected }

fn index_for_slot(original_indices: &[usize], slot: usize) -> Option<usize> {
    original_indices.iter().position(|&original| original == slot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_kit_slots_do_not_shift_when_calibrations_are_rejected() {
        assert_eq!(index_for_slot(&[0, 2, 4], 2), Some(1));
        assert_eq!(index_for_slot(&[0, 2, 4], 4), Some(2));
        assert_eq!(index_for_slot(&[0, 2, 4], 1), None);
        assert_eq!(index_for_slot(&[0, 2, 4], 5), None);
        assert_eq!(index_for_slot(&[], 0), None);
    }

    #[test]
    fn publish_only_resolved_view_or_terminal_failure() {
        assert!(!view_complete(1,false));
        assert!(!view_complete(32,false));
        assert!(view_complete(0,false));
        assert!(view_complete(32,true));
    }
}
