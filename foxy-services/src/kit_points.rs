//! Read the points archive locally, independent of HTTPS/FTP.
use std::{collections::BTreeMap, path::{Path, PathBuf}};
const MAX_ENTRIES: usize = 100_000;
fn detail(e: impl std::fmt::Display) -> String { e.to_string() }

// A portable, single filename: no traversal, device names, ADS, separators,
// or Windows trailing-dot/space aliases. Keep actual Unicode names intact.
pub fn safe_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(*prefix)
            .is_some_and(|s| matches!(s, "0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")));
    !name.is_empty() && name != "." && name != ".." && !device
        && !name.ends_with('.') && !name.ends_with(' ')
        && !name.chars().any(|c| c.is_control() || matches!(c, '/'|'\\'|':'|'*'|'?'|'"'|'<'|'>'|'|'))
}

pub(crate) fn archive_path(name: &str) -> Result<PathBuf, String> {
    let normalized = name.replace('\\', "/");
    // Some ZIP writers prefix every entry with ./.
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    let mut result = PathBuf::new();
    for part in normalized.trim_end_matches('/').split('/') {
        if !safe_name(part) { return Err(detail(format!("Unsafe ZIP path: {name}"))); }
        result.push(part);
    }
    Ok(result)
}

/// Read authoritative GPX bytes from the points archive itself. Extracted
/// files can be absent, or replaced by a later ZIP with the same member name.
/// Keep an optional, safe extracted path solely for the adjacent Wiki layer.
/// Never re-extract or read GPX contents from the working directory here.
pub(crate) fn points_grid_members(root: &Path) -> Result<Vec<(PathBuf, Option<PathBuf>, Vec<u8>)>, String> {
    points_entries(root, |path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gpx")))
}

/// Optional Wiki files use an independent budget. A bad WPT must never
/// disqualify the reference grid or affect FTP uploads.
pub(crate) fn points_entries(root: &Path, accept: impl Fn(&Path) -> bool)
    -> Result<Vec<(PathBuf, Option<PathBuf>, Vec<u8>)>, String> {
    use std::io::Read;
    const MAX_MEMBER: u64 = 32 * 1024 * 1024;
    const MAX_TOTAL: u64 = 64 * 1024 * 1024;
    const MAX_MEMBERS: usize = 1024;
    let archive = root.join("3-Points.zip");
    let meta = std::fs::symlink_metadata(&archive).map_err(detail)?;
    if !meta.is_file() || meta.file_type().is_symlink() { return Err(detail("Unsafe points archive")); }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).map_err(detail)?).map_err(detail)?;
    if zip.len() > MAX_ENTRIES { return Err(detail("Too many ZIP entries")); }
    zip.validate_header_consistency().map_err(detail)?;
    let mut members = BTreeMap::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut item = zip.by_index(i).map_err(detail)?;
        let name = item.name().map_err(detail)?;
        if item.is_dir() || name.ends_with('\\') { continue; }
        let relative = archive_path(name.as_ref())?;
        if !accept(&relative) { continue; }
        if item.unix_mode().is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000)) {
            return Err(detail("Unsupported points ZIP entry type"));
        }
        if members.contains_key(&relative) { return Err(detail("Duplicate points ZIP entry")); }
        let size = item.size();
        total = total.saturating_add(size);
        if size > MAX_MEMBER || total > MAX_TOTAL || members.len() >= MAX_MEMBERS {
            return Err(detail("Points ZIP size or count limit exceeded"));
        }
        let mut bytes = Vec::new();
        (&mut item).take(size + 1).read_to_end(&mut bytes).map_err(detail)?;
        if bytes.len() as u64 != size { return Err(detail("Incomplete points ZIP entry")); }
        // Missing extracted files do not prevent reading the archive. Reject
        // unsafe existing paths and never search Wiki through symlinked parents.
        let mut path = root.to_path_buf();
        let mut components = relative.components().peekable();
        let mut present = true;
        while let Some(component) = components.next() {
            path.push(component.as_os_str());
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    let expected_type = if components.peek().is_some() { meta.is_dir() } else { meta.is_file() };
                    if meta.file_type().is_symlink() || !expected_type {
                        return Err(detail("Unsafe extracted points path"));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => { present = false; break; }
                Err(error) => return Err(detail(error)),
            }
        }
        members.insert(relative, (present.then_some(path), bytes));
    }
    Ok(members.into_iter().map(|(relative, (path, bytes))| (relative, path, bytes)).collect())
}
