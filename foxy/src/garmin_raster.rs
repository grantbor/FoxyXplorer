//! Draw the prepared Foxy Search geometry straight into the target pixmap.
//! Text is drawn separately by garmin_map.
use std::collections::BTreeMap;
use garminimg::{Bitmap, Rgb, Surface, SEARCH_BACKGROUND, render::{Item, Key, Scene, clip}};
use resvg::tiny_skia::{FillRule, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder,
    Pattern, Pixmap, PixmapPaint, Rect, SpreadMode, Stroke, Transform};

fn paint<'a>(Rgb(r,g,b): Rgb) -> Paint<'a> {
    let mut p = Paint::default();
    p.anti_alias = true;
    p.set_color_rgba8(r,g,b,255);
    p
}

fn bitmap(b: &Bitmap) -> Result<Pixmap, String> {
    let mut pix = Pixmap::new(u32::from(b.width),u32::from(b.height))
        .ok_or_else(|| "Cannot allocate Garmin symbol".to_owned())?;
    if pix.data().len()/4 != b.pixels.len() { return Err("Invalid Garmin symbol dimensions".into()); }
    // tiny-skia expects premultiplied RGBA; TYP provides straight alpha.
    for (dst, &[r,g,b,a]) in pix.data_mut().chunks_exact_mut(4).zip(&b.pixels) {
        let mul = |c:u8| ((u16::from(c)*u16::from(a)+127)/255) as u8;
        dst.copy_from_slice(&[mul(r),mul(g),mul(b),a]);
    }
    Ok(pix)
}

fn path(item: &Item, close: bool) -> Option<Path> {
    let (x,y) = *item.xy.first()?;
    let mut pb = PathBuilder::new();
    pb.move_to(x as f32,y as f32);
    for &(x,y) in &item.xy[1..] { pb.line_to(x as f32,y as f32); }
    if close { pb.close(); }
    pb.finish()
}

fn stroke(pix: &mut Pixmap, item: &Item, c: Rgb, width: u8, ts: Transform) {
    if width == 0 { return; }
    if let Some(path) = path(item,false) {
        pix.stroke_path(&path,&paint(c),&Stroke {
            width:f32::from(width),line_cap:LineCap::Round,line_join:LineJoin::Round,
            ..Default::default()
        },ts,None);
    }
}

fn patterned_line(pix: &mut Pixmap, item: &Item, tile: &Pixmap, scene: &Scene, sx:f32, sy:f32) {
    let (w,h) = (f64::from(tile.width()),f64::from(tile.height()));
    let mut phase = 0.0;
    let mut p = Paint::default();
    p.anti_alias = true;
    p.shader = Pattern::new(tile.as_ref(),SpreadMode::Repeat,FilterQuality::Nearest,1.0,
        Transform::from_translate(0.0,-h as f32/2.0));
    for pair in item.xy.windows(2) {
        let (a,z) = (pair[0],pair[1]);
        let (dx,dy) = (z.0-a.0,z.1-a.1);
        let len = dx.hypot(dy);
        if len == 0.0 { continue; }
        if let Some((lo,hi)) = clip(a,z,scene.width,scene.height,h) {
            let x = (phase+lo*len).rem_euclid(w);
            let length = (hi-lo)*len;
            if let Some(rect) = Rect::from_xywh(x as f32,-h as f32/2.0,length as f32,h as f32) {
                // Match the diagnostic SVG's along-line phase and segment strips.
                let (c,s) = (dx/len,dy/len);
                let tx = a.0+dx*lo-c*x;
                let ty = a.1+dy*lo-s*x;
                let ts = Transform::from_row(sx*c as f32,sy*s as f32,-sx*s as f32,sy*c as f32,
                    sx*tx as f32,sy*ty as f32);
                pix.fill_rect(rect,&p,ts,None);
            }
        }
        phase = (phase+len).rem_euclid(w);
    }
}

pub(crate) fn draw(pix: &mut Pixmap, scene: &Scene) -> Result<(),String> {
    let sx = pix.width() as f32/scene.width as f32;
    let sy = pix.height() as f32/scene.height as f32;
    let ts = Transform::from_scale(sx,sy);
    // Rasterize each TYP texture and icon once per frame, not once per feature.
    let mut tiles = BTreeMap::<Key,Pixmap>::new();
    for (&k,s) in &scene.styles {
        if let Surface::Pattern(b)|Surface::Icon(b) = &s.day { tiles.insert(k,bitmap(b)?); }
    }
    let get = |k:Key| scene.styles.get(&k).map(|s|&s.day);
    // Scene order is shared with the SVG exporter, including the TYP draw levels.
    for i in scene.items.iter().filter(|i|i.key.0==0) {
        let Some(path) = path(i,true) else { continue; };
        let mut p = match get(i.key) {
            Some(Surface::Solid(c)) => paint(*c),
            _ if i.key.1==0x4a => paint(SEARCH_BACKGROUND),
            _ => paint(Rgb(234,230,220)),
        };
        if let Some(Surface::Pattern(_)) = get(i.key) {
            let tile = &tiles[&i.key];
            p.shader = Pattern::new(tile.as_ref(),SpreadMode::Repeat,FilterQuality::Nearest,1.0,Transform::identity());
        }
        pix.fill_path(&path,&p,FillRule::EvenOdd,ts,None);
    }
    let lines:Vec<_> = scene.items.iter().filter(|i|i.key.0==1).collect();
    for group in lines.chunk_by(|a,b|a.key==b.key) {
        let k = group[0].key;
        let style = get(k);
        // All casings of the same type before their interiors, as in SVG.
        if let Some(Surface::Stroke{casing:Some((c,w)),..}) = style {
            for i in group { stroke(pix,i,*c,*w,ts); }
        }
        for i in group {
            match style {
                Some(Surface::Stroke{color,width,..}) => stroke(pix,i,*color,*width,ts),
                Some(Surface::Pattern(_)) => patterned_line(pix,i,&tiles[&k],scene,sx,sy),
                _ => stroke(pix,i,Rgb(130,125,115),1,ts),
            }
        }
    }
    for i in scene.items.iter().filter(|i|i.key.0==2) {
        let (x,y) = i.xy[0];
        if let Some(Surface::Icon(_)) = get(i.key) {
            let tile = &tiles[&i.key];
            let (x,y) = (x as f32-tile.width() as f32/2.0,y as f32-tile.height() as f32/2.0);
            pix.draw_pixmap(0,0,tile.as_ref(),&PixmapPaint::default(),
                Transform::from_row(sx,0.0,0.0,sy,sx*x,sy*y),None);
        } else if let Some(path) = PathBuilder::from_circle(x as f32,y as f32,2.0) {
            pix.fill_path(&path,&paint(Rgb(136,136,136)),FillRule::Winding,ts,None);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use garminimg::{DecodedStyle, FontStyle, StyleMetadata, render::RenderedSvg};
    use std::time::Duration;

    #[test]
    fn typ_bitmap_premultiplies_alpha() {
        let b = Bitmap {width:2,height:1,pixels:vec![[200,100,50,128],[255,128,64,0]]};
        assert_eq!(bitmap(&b).unwrap().data(),&[100,50,25,128,0,0,0,0]);
    }

    #[test]
    fn direct_geometry_preserves_layer_order_and_opaque_background() {
        let style = |day| DecodedStyle {day,night:None,metadata:StyleMetadata {
            descriptions:vec![],font:FontStyle::Default,day_text:None,night_text:None},line_orientation:false};
        let polygon = |k,x1,y1,x2,y2| Item {key:(0,k),xy:vec![(x1,y1),(x2,y1),(x2,y2),(x1,y2)],name:String::new()};
        let scene = Scene {width:32.0,height:32.0,
            items:vec![polygon(1,2.0,2.0,30.0,30.0),polygon(2,8.0,8.0,24.0,24.0)],
            styles:BTreeMap::from([((0,1),style(Surface::Solid(Rgb(255,0,0)))),
                ((0,2),style(Surface::Solid(Rgb(0,255,0))))]),
            placed_labels:vec![],text:RenderedSvg{svg:vec![],features:2,vertices:8,skipped:0,labels:0,styles:2,
                fallback:0,fallback_types:vec![],subdivisions:1,collect_time:Duration::ZERO,svg_time:Duration::ZERO}};
        let mut pix = Pixmap::new(32,32).unwrap();
        pix.fill(resvg::tiny_skia::Color::from_rgba8(248,246,237,255));
        draw(&mut pix,&scene).unwrap();
        let pixel = |x:usize,y:usize| &pix.data()[(y*32+x)*4..(y*32+x)*4+4];
        assert_eq!(pixel(0,0),&[248,246,237,255]);
        assert_eq!(pixel(4,4),&[255,0,0,255]);
        assert_eq!(pixel(16,16),&[0,255,0,255]);
    }
    #[test]
    fn patterned_line_keeps_phase_and_transparency_when_rotated() {
        let tile = bitmap(&Bitmap {width:2,height:2,pixels:vec![[255,0,0,255],[0,0,0,0],
            [255,0,0,255],[0,0,0,0]]}).unwrap();
        let scene = Scene {width:32.0,height:32.0,items:vec![],styles:BTreeMap::new(),
            placed_labels:vec![],text:RenderedSvg{svg:vec![],features:0,vertices:0,skipped:0,labels:0,styles:0,
                fallback:0,fallback_types:vec![],subdivisions:0,collect_time:Duration::ZERO,svg_time:Duration::ZERO}};
        let mut pix = Pixmap::new(32,32).unwrap();
        pix.fill(resvg::tiny_skia::Color::from_rgba8(255,255,255,255));
        let line = Item {key:(1,1),xy:vec![(4.0,8.0),(28.0,8.0)],name:String::new()};
        patterned_line(&mut pix,&line,&tile,&scene,1.0,1.0);
        let line = Item {key:(1,1),xy:vec![(16.0,4.0),(16.0,28.0)],name:String::new()};
        patterned_line(&mut pix,&line,&tile,&scene,1.0,1.0);
        let pixel = |x:usize,y:usize| &pix.data()[(y*32+x)*4..(y*32+x)*4+4];
        assert_eq!(pixel(4,7),&[255,0,0,255]);
        assert_eq!(pixel(5,7),&[255,255,255,255]);
        assert_eq!(pixel(15,4),&[255,0,0,255]);
        assert_eq!(pixel(15,5),&[255,255,255,255]);
    }

}
