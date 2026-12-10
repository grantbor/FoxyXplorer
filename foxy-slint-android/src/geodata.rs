//! A3.1: read the selected private dataset using the shared desktop importer.
use crate::{geometry::Geometry, map::Camera};
use std::{fs, io, path::{Path, PathBuf}};

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn files_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() { files.push(entry.path()); }
    }
    files.sort();
    Ok(files)
}

/// The transfer helper publishes `current` by rename only after upload.
/// No pointer (or an explicit `stress` pointer) keeps the original fixture.
/// An invalid or empty imported dataset is an error, not a stress fixture.
pub(crate) fn load(files: &Path, initial: Camera) -> io::Result<(Geometry, bool)> {
    let root = files.join("geodata");
    let current = match fs::read_to_string(root.join("current")) {
        Ok(id) => id,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok((Geometry::stress(initial, 10_000)?, false));
        }
        Err(err) => return Err(err),
    };
    let id = current.trim();
    if id == "stress" { return Ok((Geometry::stress(initial, 10_000)?, false)); }
    if !valid_id(id) { return Err(io::Error::other("invalid geodata dataset ID")); }
    let dir = root.join(id);
    let data = files_in(&dir.join("data"))?;
    let grids = files_in(&dir.join("grid"))?;
    let geometry = Geometry::load(&data, &grids)?;
    if !geometry.available() { return Err(io::Error::other("imported dataset contains no drawable geometry")); }
    Ok((geometry, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dataset_id_is_one_safe_component() {
        assert!(valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_id("../outside"));
        assert!(!valid_id("stress"));
        assert!(!valid_id(""));
    }
}
