//! Replace user data only after the complete new content has been written.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    replace(path, |file| file.write_all(bytes.as_ref()))
}

fn replace(path: &Path, write_content: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    // Preserve the usual meaning of saving through an existing symbolic link.
    // Reject a dangling link rather than silently replacing the link itself.
    let target = match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => fs::canonicalize(path)?,
        Ok(_) => path.to_path_buf(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(e) => return Err(e),
    };
    let permissions = match fs::metadata(&target) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "destination is not a regular file"));
            }
            // Do not bypass an existing file's write permissions merely because
            // the parent directory permits renaming. Never truncate this file.
            let existing = OpenOptions::new().write(true).open(&target)?;
            Some(existing.metadata()?.permissions())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    write_content(temporary.as_file_mut())?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
    }
    temporary.as_file().sync_all()?;
    // Same-directory replacement; a failed write or rename leaves the old
    // file untouched. NamedTempFile cleans up on every error path.
    temporary.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_partial_write_preserves_old_file_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.gpx");
        fs::write(&path, b"original").unwrap();
        let result = replace(&path, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated disk write failure"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_new_file_write_does_not_leave_partial_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.wpt");
        assert!(replace(&path, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("simulated failure"))
        }).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn creates_and_replaces_files_without_trailing_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.plt");
        write(&path, b"old content").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(write(dir.path(), b"not a file").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn follows_existing_symbolic_link_and_preserves_mode() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.gpx");
        let link = dir.path().join("alias.gpx");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&path, &link).unwrap();
        write(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
    }
}
