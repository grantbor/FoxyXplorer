//! Validate all geometry label references and count nonempty resolved names.
use garminimg::{Img, Tre, ExtendedRgn, Labels, LabelRef};
use std::{env, io, process::ExitCode};

#[derive(Default)]
struct Counts {
    refs: [u64;4],
    named: [u64;4],
    multiple: u64,
}
impl Counts {
    fn add(&mut self, r: LabelRef, names: &[String]) {
        let k = match r { LabelRef::None => 0, LabelRef::Lbl(_) => 1, LabelRef::Poi(_) => 2, LabelRef::Net(_) => 3 };
        self.refs[k] += 1;
        if !names.is_empty() { self.named[k] += 1; }
        if names.len() > 1 { self.multiple += 1; }
    }
    fn print(&self, name: &str) {
        println!("{name}: none={}, LBL={}/{}, POI={}/{}, NET={}/{} (named/refs), multiple={}", self.refs[0],self.named[1],self.refs[1],self.named[2],self.refs[2],self.named[3],self.refs[3],self.multiple);
    }
}
fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let path = args.next().filter(|_| args.next().is_none()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput,"Usage: labels <map.img>"))?;
    let mut img = Img::open(path)?;
    let names: Vec<_> = img.files().filter(|f| f.name.ends_with(".TRE")).map(|f| f.name.clone()).collect();
    if names.is_empty() { return Err(io::Error::new(io::ErrorKind::Unsupported,"No separate TRE sections")); }
    let mut total = Counts::default();
    for name in names {
        let tre = Tre::read(&mut img,&name)?;
        let extended = ExtendedRgn::read(&mut img,&tre)?;
        let labels = Labels::read(&mut img,&tre)?;
        let mut section = Counts::default();
        for index in 0..tre.subdivisions.len() {
            let standard = tre.standard_features(&mut img,index)?;
            let extra = extended.features(&mut img,&tre,index)?;
            for f in standard.into_iter().chain(extra) {
                let names = labels.resolve(f.label).map_err(|e| io::Error::new(e.kind(),format!("{name} subdivision {} {:?}: {e}",index+1,f.label)))?;
                section.add(f.label,&names);
                total.add(f.label,&names);
            }
        }
        println!("{name}: code page {}",labels.code_page());
        section.print(&name);
    }
    total.print("Total labels (all levels)");
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("labels: {e}"); ExitCode::FAILURE }
    }
}
