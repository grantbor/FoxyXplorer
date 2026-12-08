//! Visual check of a TYP dictionary (not a geographic map).
use garminimg::{Img, Typ, Bitmap, Surface, Rgb};
use std::{env,io::{self,Write},process::ExitCode};

fn color(Rgb(r,g,b):Rgb)->String {format!("#{r:02x}{g:02x}{b:02x}")}
fn rect(out:&mut impl Write,x:usize,y:usize,w:usize,h:usize,c:Rgb,a:u8)->io::Result<()> {
    if a==0 || w==0 || h==0 {return Ok(());}
    writeln!(out,"<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"{}\" fill-opacity=\"{:.3}\"/>",color(c),f64::from(a)/255.0)
}
fn bitmap(out:&mut impl Write,b:&Bitmap,x:usize,y:usize,repeat:bool)->io::Result<()> {
    let (w,h)=(usize::from(b.width),usize::from(b.height));
    let (width,height)=if repeat {(64,32)} else {(w.min(64),h.min(32))};
    for row in 0..height {
        let mut col=0;
        while col<width {
            let p=b.pixels[(row%h)*w+col%w];
            let mut end=col+1;
            while end<width && b.pixels[(row%h)*w+end%w]==p {end+=1;}
            rect(out,x+col,y+row,end-col,1,Rgb(p[0],p[1],p[2]),p[3])?;
            col=end;
        }
    }
    Ok(())
}
fn surface(out:&mut impl Write,s:&Surface,x:usize,y:usize,night:bool,line:bool)->io::Result<()> {
    let bg=if night {Rgb(48,48,48)} else {Rgb(255,255,230)};
    rect(out,x,y,64,32,bg,255)?;
    match s {
        Surface::Solid(c)=>rect(out,x,y,64,32,*c,255),
        Surface::Pattern(b) if line=>{
            let h=usize::from(b.height);
            for row in 0..h.min(32) {for col in 0..64 {let p=b.pixels[row*32+col%32];rect(out,x+col,y+(32-h.min(32))/2+row,1,1,Rgb(p[0],p[1],p[2]),p[3])?;}}
            Ok(())
        },
        Surface::Pattern(b)=>bitmap(out,b,x,y,true),
        Surface::Icon(b)=>bitmap(out,b,x+(64-usize::from(b.width).min(64))/2,y+(32-usize::from(b.height).min(32))/2,false),
        Surface::Stroke{color,width,casing}=>{
            if let Some((c,w))=casing {let w=usize::from(*w).min(32);rect(out,x,y+(32-w)/2,64,w,*c,255)?;}
            let w=usize::from(*width).min(32);rect(out,x,y+(32-w)/2,64,w,*color,255)
        }
    }
}
fn run()->io::Result<()> {
    let mut args=env::args_os().skip(1);
    let path=args.next().filter(|_|args.next().is_none()).ok_or_else(||io::Error::new(io::ErrorKind::InvalidInput,"Usage: style_atlas <map.img>"))?;
    let mut img=Img::open(path)?;
    let names:Vec<_>=img.files().filter(|f| f.name.ends_with(".TYP")).map(|f|f.name.clone()).collect();
    if names.len()!=1 {return Err(io::Error::new(io::ErrorKind::InvalidInput,"expected one embedded TYP"));}
    let typ=Typ::read(&mut img,&names[0])?;
    let mut entries=Vec::new();
    for (kind,records) in [("Polygon",&typ.polygons),("Line",&typ.lines),("Point",&typ.points)] {
        for (code,r) in records {
            let s=match kind {"Polygon"=>r.decode_polygon(typ.code_page),"Line"=>r.decode_line(typ.code_page),_=>r.decode_point(typ.code_page)}
                .map_err(|e|io::Error::new(e.kind(),format!("{kind} {code:05X}: {e}")))?;
            entries.push((kind,*code,s));
        }
    }
    let night=entries.iter().filter(|e|e.2.night.is_some()).count();
    let descriptions=entries.iter().filter(|e|!e.2.metadata.descriptions.is_empty()).count();
    // Five columns, two swatches per entry. Pixel symbols are not resampled.
    let height=40+70*entries.len().div_ceil(5);
    let mut out=io::BufWriter::new(io::stdout().lock());
    writeln!(out,"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"900\" height=\"{height}\" viewBox=\"0 0 900 {height}\"><rect width=\"100%\" height=\"100%\" fill=\"white\"/><g font-family=\"sans-serif\" font-size=\"11\" fill=\"#202020\"><text x=\"12\" y=\"23\">TYP style atlas - day (left) / night (right)</text>")?;
    for (i,(kind,code,s)) in entries.iter().enumerate() {
        let x=12+(i%5)*180;let y=40+(i/5)*70;
        writeln!(out,"<text x=\"{x}\" y=\"{}\">{kind} {code:05X}</text>",y+11)?;
        surface(&mut out,&s.day,x,y+18,false,*kind=="Line")?;
        surface(&mut out,s.night.as_ref().unwrap_or(&s.day),x+70,y+18,true,*kind=="Line")?;
    }
    writeln!(out,"</g></svg>")?;out.flush()?;
    eprintln!("Decoded TYP: styles={}, explicit night={}, localized={}",entries.len(),night,descriptions);
    Ok(())
}
fn main()->ExitCode {match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("style_atlas: {e}");ExitCode::FAILURE}}}
