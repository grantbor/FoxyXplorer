//! Measure the on-demand read separately from search and index loading.
//! Uses the existing default-options sidecar, no rebuild or modification.
use garminimg::{Kind,index::{IndexOptions,cache::Source,classification::{MapFamily,Category},
    grouping::{group_matches,MAX_GROUPED_MATCHES},ranking::{RankContext,Ranker},geometry}};
use std::{io,env,process::ExitCode,sync::atomic::AtomicBool,time::Instant};

fn run()->io::Result<()> {
    let usage=||io::Error::new(io::ErrorKind::InvalidInput,
        "Usage: search_geometry [--liza-codes] [--category ID] <map.img> <query> <center-lat> <center-lon>");
    let mut args=env::args_os().skip(1);
    let mut path=args.next().ok_or_else(usage)?;
    let mut options=IndexOptions::default();
    let mut category=None;
    loop {
        if path=="--liza-codes" {options.liza_water_codes=true;}
        else if path=="--category" {
            category=Some(args.next().and_then(|v|v.to_str().and_then(Category::from_id)).ok_or_else(usage)?);
        } else {break;}
        path=args.next().ok_or_else(usage)?;
    }
    let query=args.next().and_then(|s|s.into_string().ok()).ok_or_else(usage)?;
    let mut value=||args.next().and_then(|s|s.to_str().and_then(|s|s.parse::<f64>().ok())).ok_or_else(usage);
    let center=[value()?,value()?];
    if args.next().is_some() {return Err(usage());}
    let context=RankContext::new(Some(center),None)?;
    let family=if options.liza_water_codes {MapFamily::LizaAlert} else {MapFamily::Standard};
    let cancel=AtomicBool::new(false);
    let start=Instant::now();
    let mut source=Source::open_cancellable(path,&cancel)?;
    let index=source.load_cancellable(options,&cancel)?;
    println!("Fingerprint + cached index load: {:.3} s",start.elapsed().as_secs_f64());
    let ids:Vec<_>=index.matching_entry_ids(&query).take(MAX_GROUPED_MATCHES+1).collect();
    let mut groups=group_matches(&index,&ids,family)?.groups;
    groups.retain(|group| {
        let entry=&index.entries()[group.representative];
        !group.is_collection(&index,family) && category.is_none_or(|c|entry.object_class(family).category()==c)
            && group.members.iter().any(|&id|matches!(index.entries()[id].kind,Kind::Line|Kind::Polygon))
    });
    let ranker=Ranker::new(&index,&query,context);
    ranker.rank_groups(&mut groups);
    let group=groups.first().ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"no matching shape"))?;
    let entry=&index.entries()[group.representative];
    println!("Selected: {} | {} | {} index members",index.names()[entry.name_id as usize].text,
        entry.object_class(family).id(),group.members.len());
    let started=Instant::now();
    let geometry=geometry::recover(&mut source.reader()?,&index,&group.members,&cancel)?;
    println!("Geometry read + replay: {:.3} s",started.elapsed().as_secs_f64());
    let started=Instant::now();
    source.check_unchanged_cancellable(&cancel)?;
    println!("Source recheck: {:.3} s",started.elapsed().as_secs_f64());
    println!("Recovered {} parts: {} lines, {} polygons; {} vertices",geometry.parts.len(),
        geometry.parts.iter().filter(|p|p.kind==Kind::Line).count(),
        geometry.parts.iter().filter(|p|p.kind==Kind::Polygon).count(),geometry.vertex_count());
    if let Some(p)=geometry.nearest(center,entry.kind==Kind::Line) {
        println!("Nearest point on displayed geometry: {:.7}, {:.7}",p[0],p[1]);
    }
    Ok(())
}
fn main()->ExitCode {
    match run() {Ok(())=>ExitCode::SUCCESS,Err(e)=>{eprintln!("{e}");ExitCode::FAILURE}}
}
