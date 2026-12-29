//! Making freshly installed tools visible to this process.
//!
//! Installers add their directories to the user's shell profile, which only
//! affects new shells. Later steps of the same run need them on `PATH` now.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Put `dir` at the front of this process's `PATH` if it exists and is not
/// there already. Returns whether the directory is now on `PATH`.
fn prepend(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let current = std::env::var_os("PATH").unwrap_or_default();
    if let Some(updated) = with_dir(&current, dir) {
        std::env::set_var("PATH", updated);
    }
    true
}

/// `path` with `dir` in front, or `None` when it is already listed.
fn with_dir(path: &OsString, dir: &Path) -> Option<OsString> {
    let entries: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    if entries.iter().any(|p| p == dir) {
        return None;
    }
    std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(entries)).ok()
}

/// Locate Homebrew in its standard prefixes and put it on `PATH`.
///
/// `HOMEBREW_PREFIX`, which `brew shellenv` exports, takes precedence and is
/// then the only place searched. Returns whether `brew` can be run.
pub fn add_homebrew() -> bool {
    if super::command_exists("brew") {
        return true;
    }
    let prefixes = match std::env::var_os("HOMEBREW_PREFIX").filter(|p| !p.is_empty()) {
        Some(prefix) => vec![PathBuf::from(prefix)],
        None => {
            let mut dirs = vec![
                PathBuf::from("/opt/homebrew"),
                PathBuf::from("/usr/local"),
                PathBuf::from("/home/linuxbrew/.linuxbrew"),
            ];
            dirs.extend(dirs::home_dir().map(|h| h.join(".linuxbrew")));
            dirs
        }
    };
    for prefix in prefixes {
        if prefix.join("bin/brew").is_file() {
            prepend(&prefix.join("sbin"));
            prepend(&prefix.join("bin"));
            return super::command_exists("brew");
        }
    }
    false
}

fn local_bin() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".local/bin"))
}

/// Whether `~/.local/bin` is absent from `PATH`.
pub fn local_bin_missing() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    local_bin().is_some_and(|dir| !std::env::split_paths(&path).any(|entry| entry == dir))
}

/// Whether `~/.local/bin` exists.
pub fn has_local_bin() -> bool {
    local_bin().is_some_and(|dir| dir.is_dir())
}

/// Put `~/.local/bin`, used by the mise and Claude Code installers, on `PATH`.
pub fn add_local_bin() {
    if let Some(dir) = local_bin() {
        prepend(&dir);
    }
}

/// Put mise's shims on `PATH`, so runtimes it installed can be run.
pub fn add_mise_shims() {
    let data_dir = std::env::var_os("MISE_DATA_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .filter(|d| !d.is_empty())
                .map(|d| PathBuf::from(d).join("mise"))
        })
        .or_else(|| dirs::home_dir().map(|h| h.join(".local/share/mise")));
    if let Some(dir) = data_dir {
        prepend(&dir.join("shims"));
    }
}

/// Put the directory `cargo install` writes to on `PATH`.
pub fn add_cargo_bin() {
    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cargo")));
    if let Some(dir) = cargo_home {
        prepend(&dir.join("bin"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_goes_first_and_is_added_once() {
        let path = OsString::from("/usr/bin:/bin");
        let updated = with_dir(&path, Path::new("/opt/x/bin")).unwrap();
        assert_eq!(updated, OsString::from("/opt/x/bin:/usr/bin:/bin"));
        assert_eq!(with_dir(&updated, Path::new("/opt/x/bin")), None);
    }

    #[test]
    fn empty_entries_are_not_introduced() {
        // An empty PATH entry means "current directory".
        let updated = with_dir(&OsString::new(), Path::new("/opt/x/bin")).unwrap();
        assert_eq!(updated, OsString::from("/opt/x/bin"));
    }
}
