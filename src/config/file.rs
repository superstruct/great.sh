//! Safe replacement of configuration files that belong to the user.
//!
//! Every config file `great` rewrites goes through [`write_atomic`], so an
//! interrupted or failed write leaves the previous contents in place.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Replace the contents of `path` in one step.
///
/// The new contents are written to a temporary file in the same directory and
/// renamed over the target, so readers see either the old file or the new one.
/// The mode and, where permitted, the owner of an existing file are kept, and
/// a symlink is followed rather than replaced by a regular file.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let target = resolve_symlink(path)?;
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };

    let (tmp_path, mut tmp) = create_temp_beside(&dir, &target)?;
    let result = (|| -> Result<()> {
        // Permissions first, so a private file's contents are never readable
        // through the temporary file.
        if let Ok(existing) = fs::metadata(&target) {
            copy_ownership(&existing, &tmp_path);
            tmp.set_permissions(existing.permissions())?;
        }
        tmp.write_all(contents)?;
        tmp.sync_all()?;
        fs::rename(&tmp_path, &target)?;
        Ok(())
    })();

    if result.is_err() {
        // The target is untouched; only the temporary file needs cleaning up.
        let _ = fs::remove_file(&tmp_path);
    }
    result.with_context(|| format!("failed to write {}", path.display()))
}

/// Copy `path` to a sibling `<name>.bak`, or `<name>.bak.N` when earlier
/// backups exist, and return the backup's path. Backups are never overwritten.
pub fn backup(path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?
        .to_string_lossy()
        .into_owned();

    let contents = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut n = 0u32;
    loop {
        let candidate = path.with_file_name(match n {
            0 => format!("{name}.bak"),
            n => format!("{name}.bak.{n}"),
        });
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                if let Ok(meta) = fs::metadata(path) {
                    file.set_permissions(meta.permissions())?;
                }
                file.write_all(&contents)
                    .with_context(|| format!("failed to back up {}", path.display()))?;
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => {
                return Err(e).with_context(|| format!("failed to back up {}", path.display()))
            }
        }
    }
}

/// Follow `path` if it is a symlink, including one whose target does not exist yet.
fn resolve_symlink(path: &Path) -> Result<PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(path.to_path_buf());
    }
    if let Ok(real) = fs::canonicalize(path) {
        return Ok(real);
    }
    let link = fs::read_link(path)
        .with_context(|| format!("failed to read symlink {}", path.display()))?;
    Ok(match path.parent() {
        Some(parent) => parent.join(link),
        None => link,
    })
}

fn create_temp_beside(dir: &Path, target: &Path) -> Result<(PathBuf, File)> {
    let name = target
        .file_name()
        .with_context(|| format!("{} has no file name", target.display()))?
        .to_string_lossy()
        .into_owned();
    let pid = std::process::id();
    let mut attempt = 0u32;
    loop {
        let candidate = dir.join(format!(".{name}.{pid}.{attempt}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 1000 => {
                attempt += 1;
            }
            Err(e) => {
                return Err(e).with_context(|| format!("failed to write {}", target.display()))
            }
        }
    }
}

/// Keep the original owner when running as another user (typically root).
/// Without the privilege to do so the rename still succeeds, as our own file.
#[cfg(unix)]
fn copy_ownership(existing: &fs::Metadata, tmp_path: &Path) {
    use std::os::unix::fs::{chown, MetadataExt};
    if let Ok(ours) = fs::metadata(tmp_path) {
        if (ours.uid(), ours.gid()) != (existing.uid(), existing.gid()) {
            let _ = chown(tmp_path, Some(existing.uid()), Some(existing.gid()));
        }
    }
}

#[cfg(not(unix))]
fn copy_ownership(_existing: &fs::Metadata, _tmp_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn creates_and_replaces_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(entries(dir.path()), ["a.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn preserves_mode_and_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("link.json");
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink("real.json", &link).unwrap();

        write_atomic(&link, b"new").unwrap();

        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn failed_write_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        // A directory at the target path makes the final rename fail.
        let target = dir.path().join("occupied");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), "x").unwrap();
        assert!(write_atomic(&target, b"data").is_err());
        assert_eq!(entries(dir.path()), ["occupied"]);
    }

    #[test]
    fn backups_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("great.toml");
        fs::write(&path, "first").unwrap();
        let a = backup(&path).unwrap();
        fs::write(&path, "second").unwrap();
        let b = backup(&path).unwrap();
        assert_eq!(a.file_name().unwrap(), "great.toml.bak");
        assert_eq!(b.file_name().unwrap(), "great.toml.bak.1");
        assert_eq!(fs::read(a).unwrap(), b"first");
        assert_eq!(fs::read(b).unwrap(), b"second");
    }
}
