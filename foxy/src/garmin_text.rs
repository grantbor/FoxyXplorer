//! Bounded per-map cache of premultiplied text sprites. Collision/layout is
//! still performed by garminimg for each viewport; only shaping and pixels
//! are reused. The font database is immutable for the life of the process.
use std::{collections::{BTreeMap, HashMap}, time::{Duration, Instant}};
use garminimg::{Rgb, render::PlacedLabel};
use resvg::{tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform}, usvg};

const MAX_ENTRIES: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key { name: String, size: u8, color: [u8;3], halo: [u8;3] }
impl From<&PlacedLabel> for Key {
    fn from(label: &PlacedLabel) -> Self {
        let Rgb(r,g,b)=label.color;let Rgb(hr,hg,hb)=label.halo;
        Self{name:label.name.clone(),size:label.size,color:[r,g,b],halo:[hr,hg,hb]}
    }
}
struct Sprite { pixels: Pixmap, x: i32, y: i32 }
struct Entry { sprite: Sprite, stamp: u64, bytes: usize }

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Stats {
    pub hits: usize, pub misses: usize, pub entries: usize, pub bytes: usize,
}
#[derive(Default)]
pub(crate) struct Cache {
    entries: HashMap<Key,Entry>, order: BTreeMap<u64,Key>, clock:u64, bytes:usize,
}
impl std::fmt::Debug for Cache {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.debug_struct("TextCache").field("entries",&self.entries.len()).field("bytes",&self.bytes).finish()
    }
}
impl Cache {
    fn next_stamp(&mut self)->u64 {
        // Clear rather than permit an order-key collision on wraparound.
        if self.clock==u64::MAX { *self=Self::default(); }
        self.clock+=1;self.clock
    }
    fn get(&mut self,key:&Key)->Option<&Sprite> {
        let stamp=self.next_stamp();
        let entry=self.entries.get_mut(key)?;
        self.order.remove(&entry.stamp);
        entry.stamp=stamp;self.order.insert(stamp,key.clone());
        Some(&entry.sprite)
    }
    fn insert(&mut self,key:Key,sprite:Sprite)->&Sprite {
        // Each admitted label is already bounded by the scene viewport.
        // Account for both copies of the key's heap string as well as pixels.
        let bytes=sprite.pixels.data().len()+key.name.len()*2;
        debug_assert!(bytes<=MAX_BYTES);
        let stamp=self.next_stamp();
        if let Some(old)=self.entries.remove(&key) {
            self.order.remove(&old.stamp);self.bytes-=old.bytes;
        }
        while self.entries.len()>=MAX_ENTRIES || self.bytes+bytes>MAX_BYTES {
            let Some((_,old))=self.order.pop_first() else {break;};
            if let Some(entry)=self.entries.remove(&old) {self.bytes-=entry.bytes;}
        }
        self.bytes+=bytes;
        self.order.insert(stamp,key.clone());
        &self.entries.entry(key).or_insert(Entry{sprite,stamp,bytes}).sprite
    }
    pub(crate) fn draw(&mut self,pixmap:&mut Pixmap,labels:&[PlacedLabel],width:f64,height:f64,
        options:&usvg::Options<'_>)->Result<(Stats,Duration,Duration),String> {
        let started=Instant::now();let mut parse=Duration::ZERO;let mut stats=Stats::default();
        let sx=pixmap.width() as f32/width as f32;let sy=pixmap.height() as f32/height as f32;
        let paint=PixmapPaint{quality:FilterQuality::Bilinear,..Default::default()};
        for label in labels {
            let key=Key::from(label);
            // Make the wrap check before the lookup, so a touch cannot remove
            // a known entry. All accesses occur on the single map worker.
            if self.clock==u64::MAX { *self=Self::default(); }
            let sprite=if self.entries.contains_key(&key) {
                stats.hits+=1;self.get(&key).expect("existing text cache entry")
            } else {
                stats.misses+=1;self.insert(key,make_sprite(label,options,&mut parse)?)
            };
            // Avoid a second antialiasing pass for the ordinary logical-size
            // frame: integer-align the already antialiased sprite. Scaling
            // below is only for unusually small or fractional viewports.
            let x=(label.x as f32*sx).round() as i32;
            let y=(label.baseline as f32*sy).round() as i32;
            if (sx-1.0).abs()<0.01 && (sy-1.0).abs()<0.01 {
                pixmap.draw_pixmap(x+sprite.x,y+sprite.y,sprite.pixels.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
            } else {
                let x=x as f32+sprite.x as f32*sx;
                let y=y as f32+sprite.y as f32*sy;
                pixmap.draw_pixmap(0,0,sprite.pixels.as_ref(),&paint,Transform::from_row(sx,0.0,0.0,sy,x,y),None);
            }
        }
        stats.entries=self.entries.len();stats.bytes=self.bytes;
        Ok((stats,parse,started.elapsed().saturating_sub(parse)))
    }
}

fn make_sprite(label:&PlacedLabel,options:&usvg::Options<'_>,parse:&mut Duration)->Result<Sprite,String> {
    // Generous temporary canvas, then trim transparent margins. The shared
    // layout estimates label width at 0.85 em/character; allow 2 em here
    // to avoid cutting off wide glyphs. Accepted labels fit a <=2560px view.
    let size=u32::from(label.size);
    let width=(label.name.chars().count() as u32).saturating_mul(size*2).saturating_add(16).clamp(16,8192);
    let height=size*4+8;
    let x=width/2;let baseline=size*2+4;
    let mut svg=format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\"> ").into_bytes();
    label.write_svg_at(&mut svg,f64::from(x),f64::from(baseline)).map_err(|e|e.to_string())?;
    svg.extend_from_slice(b"</svg>");
    let started=Instant::now();
    let tree=usvg::Tree::from_data(&svg,options).map_err(|e|e.to_string())?;
    *parse+=started.elapsed();
    let mut pix=Pixmap::new(width,height).ok_or_else(||"Cannot allocate Garmin text sprite".to_owned())?;
    resvg::render(&tree,Transform::identity(),&mut pix.as_mut());
    trim(pix,x,baseline)
}
fn trim(pix:Pixmap,x:u32,baseline:u32)->Result<Sprite,String> {
    let (w,h)=(pix.width(),pix.height());
    let (mut l,mut t,mut r,mut b)=(w,h,0,0);
    for (i,p) in pix.data().chunks_exact(4).enumerate() {
        if p[3]!=0 {let (x,y)=(i as u32%w,i as u32/w);l=l.min(x);t=t.min(y);r=r.max(x+1);b=b.max(y+1);}
    }
    if r<=l || b<=t {
        return Ok(Sprite{pixels:Pixmap::new(1,1).ok_or_else(||"Cannot allocate empty Garmin text sprite".to_owned())?,x:0,y:0});
    }
    // Keep a transparent one-pixel border for bilinear sampling.
    let mut pixels=Pixmap::new(r-l+2,b-t+2).ok_or_else(||"Cannot allocate trimmed Garmin text sprite".to_owned())?;
    let stride=pixels.width() as usize*4;
    for y in t..b {
        let src=(y*w+l) as usize*4;
        let dst=(y-t+1) as usize*stride+4;
        let len=(r-l) as usize*4;
        pixels.data_mut()[dst..dst+len].copy_from_slice(&pix.data()[src..src+len]);
    }
    Ok(Sprite{pixels,x:l as i32-x as i32-1,y:t as i32-baseline as i32-1})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn label(name:&str)->PlacedLabel {PlacedLabel{name:name.into(),x:10.0,baseline:20.0,size:12,color:Rgb(1,2,3),halo:Rgb(255,255,255)}}
    fn sprite()->Sprite {Sprite{pixels:Pixmap::new(1,1).unwrap(),x:0,y:0}}
    #[test] fn key_ignores_position_but_not_appearance() {
        let a=label("Новосибирск");let mut b=a.clone();b.x+=100.0;b.baseline+=10.0;
        assert_eq!(Key::from(&a),Key::from(&b));b.size+=1;assert_ne!(Key::from(&a),Key::from(&b));
        b=a.clone();b.halo=Rgb(0,0,0);assert_ne!(Key::from(&a),Key::from(&b));
        b=a.clone();b.color=Rgb(0,0,0);assert_ne!(Key::from(&a),Key::from(&b));
    }
    #[test] fn cache_evicts_least_recently_used() {
        let mut c=Cache::default();let a=Key::from(&label("a"));let b=Key::from(&label("b"));
        c.insert(a.clone(),sprite());c.insert(b.clone(),sprite());
        for i in 0..MAX_ENTRIES-2 {c.insert(Key::from(&label(&i.to_string())),sprite());}
        assert!(c.get(&a).is_some());c.insert(Key::from(&label("new")),sprite());
        assert!(c.get(&a).is_some());assert!(c.get(&b).is_none());assert_eq!(c.entries.len(),MAX_ENTRIES);
        assert_eq!(c.order.len(),c.entries.len());
    }
    #[test] fn byte_budget_evicts_large_sprites() {
        let mut c=Cache::default();
        for i in 0..5 {c.insert(Key::from(&label(&i.to_string())),Sprite{pixels:Pixmap::new(1024,1024).unwrap(),x:0,y:0});}
        assert!(c.bytes<=MAX_BYTES);assert_eq!(c.entries.len(),3);assert_eq!(c.order.len(),3);
    }
    #[test] fn repeated_label_at_new_position_hits_without_parsing() {
        let mut c=Cache::default();let mut pix=Pixmap::new(100,100).unwrap();
        let options=usvg::Options::default();let a=label("test");let mut b=a.clone();b.x+=25.0;
        let (first,_,_)=c.draw(&mut pix,&[a],100.0,100.0,&options).unwrap();
        assert_eq!((first.hits,first.misses,first.entries),(0,1,1));
        let (second,parse,_)=c.draw(&mut pix,&[b],100.0,100.0,&options).unwrap();
        assert_eq!((second.hits,second.misses,second.entries),(1,0,1));
        assert_eq!(parse,Duration::ZERO);
    }
    #[test] fn trim_keeps_baseline_and_transparent_border() {
        let mut pix=Pixmap::new(8,8).unwrap();pix.data_mut()[(3*8+2)*4..(3*8+2)*4+4].copy_from_slice(&[50,40,30,255]);
        let s=trim(pix,4,5).unwrap();assert_eq!((s.x,s.y),(-3,-3));assert_eq!((s.pixels.width(),s.pixels.height()),(3,3));
        assert_eq!(&s.pixels.data()[16..20],&[50,40,30,255]);
    }
}
