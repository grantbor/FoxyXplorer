//! Diagnostic CLI using the shared SVG renderer.
use garminimg::render::{MapRenderer, Profile, View};
use std::{env, io::{self, Write}, process::ExitCode};
fn error(msg: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidInput,msg) }
fn run()->io::Result<()> {
    let usage=||error("Usage: render <map.img> <level> <west> <south> <east> <north> [day|night|foxy] (SVG to stdout)");
    let mut args=env::args_os().skip(1);let file=args.next().ok_or_else(usage)?;
    let rest=args.map(|a|a.into_string().map_err(|_|usage())).collect::<io::Result<Vec<_>>>()?;
    if !(5..=6).contains(&rest.len()){return Err(usage());}
    let level=rest[0].parse::<u8>().map_err(|_|usage())?;if level>15{return Err(usage());}
    let nums=rest[1..5].iter().map(|s|s.parse::<f64>().map_err(|_|usage())).collect::<io::Result<Vec<_>>>()?;
    let v=View::new(nums[0],nums[1],nums[2],nums[3],1200.0)?;
    let profile=match rest.get(5).map(String::as_str){None|Some("day")=>Profile::Day,Some("night")=>Profile::Night,Some("foxy")=>Profile::Foxy,_=>return Err(usage())};
    let mut map=MapRenderer::open(file)?;
    let result=map.render_svg(&v,Some(level),profile)?;
    let mut out=io::BufWriter::new(io::stdout().lock());
    out.write_all(&result.svg)?;out.flush()?;
    eprintln!("Rendered {} features, vertices={}, skipped={}, labels={}, TYP styles={}, fallback features={}, fallback types={}",result.features,result.vertices,result.skipped,result.labels,result.styles,result.fallback,result.fallback_types.len());
    if !result.fallback_types.is_empty() {
        let codes=result.fallback_types.iter().map(|(kind,code)|format!("{kind}:{code:05X}")).collect::<Vec<_>>().join(", ");
        eprintln!("Fallback types (0=polygon,1=line,2=point): {codes}");
    }
    Ok(())
}
fn main()->ExitCode {match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("render: {e}");ExitCode::FAILURE}}}
