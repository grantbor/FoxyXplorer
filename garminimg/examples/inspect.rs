use garminimg::{Img, Tre, degrees};
use std::{env, io, process::ExitCode};

fn run() -> io::Result<()> {
    let path = env::args_os().nth(1).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Usage: inspect <map.img>"))?;
    let mut img = Img::open(path)?;
    println!("IMG: {} bytes, block size {}, XOR 0x{:02x}", img.size(), img.block_size(), img.xor_byte());
    let names: Vec<_> = img.files().map(|f| f.name.clone()).collect();
    println!("Subfiles: {}", names.len());
    for f in img.files() { println!("  {:12} {:10} bytes {:5} blocks", f.name, f.size, f.block_count()); }
    let mut totals = 0;
    let mut sections = 0;
    for name in names.iter().filter(|n| n.ends_with(".TRE")) {
        let tre = Tre::read(&mut img, name)?;
        let b = tre.bounds;
        println!("\n{}: N {:.6} E {:.6} S {:.6} W {:.6}", name, degrees(b.north), degrees(b.east), degrees(b.south), degrees(b.west));
        for l in &tre.levels { println!("  level {:2}, {:2} bits, {:5} subdivisions{}", l.number, l.bits, l.subdivisions.len(), if l.inherited { " (inherited)" } else { "" }); }
        println!("  Standard RGN: {} bytes", tre.rgn_data.len());
        if let Some((r, width)) = &tre.extended_offsets { println!("  TRE7: {} bytes, record {} bytes", r.len(), width); }
        totals += tre.subdivisions.len();
        sections += 1;
    }
    println!("\nClassic sections: {sections}, subdivisions: {totals}");
    if names.iter().any(|n| n.ends_with(".GMP")) { println!("GMP present: not decoded by this version"); }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => { eprintln!("inspect: {err}"); ExitCode::FAILURE }
    }
}
