use crate::{invalid, unsupported, u16_at, u32_at};
use std::{collections::{BTreeMap, HashSet}, fs::File, io, path::Path};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom};

const SECTOR: u64 = 512;
const MAX_DIRECTORY: u64 = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Subfile {
    pub name: String,
    pub size: u32,
    blocks: Vec<u16>,
}

impl Subfile {
    pub fn block_count(&self) -> usize { self.blocks.len() }
}

/// The map remains on disk; only its directory is retained by this reader.
#[derive(Debug)]
pub struct Img {
    file: File,
    size: u64,
    block_size: u64,
    xor: u8,
    entries: BTreeMap<String, Subfile>,
}

fn read_at(file: &mut File, offset: u64, buf: &mut [u8], xor: u8) -> io::Result<()> {
    // On Unix (including Android), rendering and the index may use
    // clones of the same opened document. Positional reads do not share
    // or disturb its seek cursor, even while a fingerprint is being read.
    #[cfg(unix)]
    file.read_exact_at(buf, offset)?;
    #[cfg(not(unix))]
    {
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)?;
    }
    if xor != 0 { for byte in buf { *byte ^= xor; } }
    Ok(())
}

fn blocks(record: &[u8; 512]) -> io::Result<Vec<u16>> {
    let mut list = Vec::new();
    let mut ended = false;
    for p in (32..512).step_by(2) {
        let block = u16_at(record, p);
        if block == u16::MAX { ended = true; }
        else if ended { return Err(invalid("FAT block after terminator")); }
        else { list.push(block); }
    }
    Ok(list)
}

fn component(bytes: &[u8]) -> io::Result<&str> {
    let s = std::str::from_utf8(bytes).map_err(|_| invalid("non-ASCII FAT name"))?.trim_end_matches(' ');
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err(unsupported("unsupported FAT filename"));
    }
    Ok(s)
}

impl Img {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path=path.as_ref();
        // Reject directories and special files before opening them (a FIFO
        // can otherwise block the sole background worker indefinitely).
        if !std::fs::metadata(path)?.is_file() {return Err(invalid("IMG path is not a regular file"));}
        Self::from_file(File::open(path)?)
    }

    pub fn from_file(mut file: File) -> io::Result<Self> {
        let metadata=file.metadata()?;
        if !metadata.is_file() {return Err(invalid("IMG is not a regular file"));}
        let size = metadata.len();
        let mut h = [0; 512];
        read_at(&mut file, 0, &mut h, 0)?;
        let xor = h[0];
        for byte in &mut h { *byte ^= xor; }
        if &h[0x10..0x17] != b"DSKIMG\0" || &h[0x41..0x47] != b"GARMIN" {
            return Err(unsupported("not a supported DSKIMG container"));
        }
        let exponent = u32::from(h[0x61]) + u32::from(h[0x62]);
        if !(9..=24).contains(&exponent) { return Err(invalid("invalid IMG block size")); }
        let block_size = 1u64 << exponent;
        let root_at = u64::from(h[0x40]) * SECTOR;
        if root_at < SECTOR || root_at + SECTOR > size {
            return Err(invalid("invalid FAT root position"));
        }
        let mut record = [0; 512];
        read_at(&mut file, root_at, &mut record, xor)?;
        if record[0] != 1 || record[1..12].iter().any(|&b| b != b' ') {
            return Err(unsupported("missing supported FAT root entry"));
        }
        let directory_end = u64::from(u32_at(&record, 12));
        if directory_end < root_at + SECTOR || directory_end > size || directory_end > MAX_DIRECTORY || directory_end % SECTOR != 0 {
            return Err(invalid("invalid FAT directory extent"));
        }
        let root_blocks = blocks(&record)?;
        let reserved = directory_end.div_ceil(block_size);
        if root_blocks.len() as u64 != reserved || root_blocks.iter().enumerate().any(|(i, &b)| usize::from(b) != i) {
            return Err(unsupported("non-contiguous or multi-part FAT root"));
        }
        let mut entries: BTreeMap<String, Subfile> = BTreeMap::new();
        let mut next_part: BTreeMap<String, u32> = BTreeMap::new();
        let mut allocated = HashSet::new();
        for offset in ((root_at + SECTOR)..directory_end).step_by(SECTOR as usize) {
            read_at(&mut file, offset, &mut record, xor)?;
            if record[0] == 0 { continue; }
            if record[0] != 1 || record[16] != 0 { return Err(unsupported("unsupported FAT record type")); }
            let name = format!("{}.{}", component(&record[1..9])?, component(&record[9..12])?).to_ascii_uppercase();
            let part = u32::from(u16_at(&record, 17));
            let listed_size = u32_at(&record, 12);
            let list = blocks(&record)?;
            if part == 0 {
                if entries.contains_key(&name) { return Err(invalid("duplicate FAT file")); }
                entries.insert(name.clone(), Subfile { name: name.clone(), size: listed_size, blocks: Vec::new() });
                next_part.insert(name.clone(), 0);
            } else if listed_size != 0 {
                return Err(unsupported("FAT continuation with a size field"));
            }
            let expected = next_part.get_mut(&name).ok_or_else(|| invalid("FAT continuation without first part"))?;
            if *expected != part { return Err(invalid("out-of-order FAT continuation")); }
            *expected += 1;
            let entry = entries.get_mut(&name).ok_or_else(|| invalid("missing FAT file"))?;
            let required = u64::from(entry.size).div_ceil(block_size);
            if entry.blocks.len() as u64 + list.len() as u64 > required {
                return Err(invalid("too many FAT blocks"));
            }
            for block in list {
                let b = u64::from(block);
                if b < reserved || (b + 1) * block_size > size || !allocated.insert(block) {
                    return Err(invalid("overlapping or out-of-range FAT block"));
                }
                entry.blocks.push(block);
            }
        }
        for entry in entries.values() {
            if entry.blocks.len() as u64 != u64::from(entry.size).div_ceil(block_size) {
                return Err(invalid(format!("incomplete FAT allocation: {}", entry.name)));
            }
        }
        Ok(Self { file, size, block_size, xor, entries })
    }

    pub fn size(&self) -> u64 { self.size }
    pub fn block_size(&self) -> u64 { self.block_size }
    pub fn xor_byte(&self) -> u8 { self.xor }
    pub fn files(&self) -> impl Iterator<Item = &Subfile> { self.entries.values() }
    pub fn subfile(&self, name: &str) -> Option<&Subfile> { self.entries.get(&name.to_ascii_uppercase()) }

    /// Read exactly `out.len()` bytes from a logical subfile position.
    /// A range may cross physical blocks even when they are not adjacent.
    pub fn read_range(&mut self, name: &str, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let entry = self.entries.get(&name.to_ascii_uppercase()).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("IMG subfile {name}")))?;
        if offset > u64::from(entry.size) || out.len() as u64 > u64::from(entry.size) - offset {
            return Err(invalid("subfile read outside logical size"));
        }
        let mut logical = offset;
        let mut remaining = out;
        while !remaining.is_empty() {
            let index = (logical / self.block_size) as usize;
            let within = logical % self.block_size;
            let count = remaining.len().min((self.block_size - within) as usize);
            let physical = u64::from(entry.blocks[index]) * self.block_size + within;
            let (head, tail) = remaining.split_at_mut(count);
            read_at(&mut self.file, physical, head, self.xor)?;
            logical += count as u64;
            remaining = tail;
        }
        Ok(())
    }
}
