//! Inspect embedded style dictionaries and their supported paint records.
use garminimg::{Img, Typ};
use std::{env,io,process::ExitCode};
fn run() -> io::Result<()> {
    let mut args=env::args_os().skip(1);
    let path=args.next().filter(|_|args.next().is_none()).ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Usage: styles <map.img>"))?;
    let mut img=Img::open(path)?;
    let names:Vec<_>=img.files().filter(|f| f.name.ends_with(".TYP")).map(|f|f.name.clone()).collect();
    if names.is_empty() { println!("No embedded TYP"); }
    for name in names {
        let t=Typ::read(&mut img,&name)?;
        println!("{name}: code page {}, FID {}, PID {}",t.code_page,t.family_id,t.product_id);
        let mut polygons=[0,0]; let mut lines=[0,0];
        for (code,r) in &t.polygons {
            let p=r.polygon_paint()?;
            polygons[p.bitmap.is_some() as usize]+=1;
            println!("polygon {code:05X}: {:?}, pattern {}, order {:?}",p.colors,p.bitmap_height,t.draw_order.get(code));
        }
        for (code,r) in &t.lines {
            let p=r.line_paint()?;
            lines[p.bitmap.is_some() as usize]+=1;
            println!("line {code:05X}: {:?}, pattern {}, widths {:?}",p.colors,p.bitmap_height,p.widths);
        }
        for (code,r) in &t.points { let (w,h)=r.point_dimensions()?; println!("point {code:05X}: {w}x{h}"); }
        println!("TYP: points={}, lines={} (solid={}, patterned={}), polygons={} (solid={}, patterned={}), draw levels={}, ordered types={}",t.points.len(),t.lines.len(),lines[0],lines[1],t.polygons.len(),polygons[0],polygons[1],t.draw_levels,t.draw_order.len());
    }
    Ok(())
}
fn main()->ExitCode { match run() { Ok(())=>ExitCode::SUCCESS, Err(e)=>{eprintln!("styles: {e}");ExitCode::FAILURE} } }
