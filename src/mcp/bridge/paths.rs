//! Resolves the file paths a client names, and enforces the allowlist.

use std::path::{Path, PathBuf};

use tokio::io::AsyncReadExt;

/// The most the bridge reads from one file.
pub const MAX_FILE_BYTES: usize = 100 * 1024;

/// Replace a leading `~` or `~/` with the home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    let rest = match path {
        "~" => Some(""),
        _ => path.strip_prefix("~/"),
    };
    match (rest, dirs::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

/// Directories the bridge may read files from and run backends in.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    /// `None` allows every path.
    dirs: Option<Vec<PathBuf>>,
}

impl Allowlist {
    /// Resolve the configured directories.
    ///
    /// A directory that does not exist is skipped with a warning. When none
    /// is left every read would be refused, so that is an error.
    pub fn resolve(dirs: Option<&[String]>) -> anyhow::Result<Self> {
        let Some(dirs) = dirs else {
            return Ok(Self::default());
        };
        let mut resolved = Vec::new();
        let mut problems = Vec::new();
        for dir in dirs {
            match std::fs::canonicalize(expand_tilde(dir)) {
                Ok(path) if path.is_dir() => resolved.push(path),
                Ok(_) => problems.push(format!("'{dir}' is not a directory")),
                Err(e) => problems.push(format!("'{dir}': {e}")),
            }
        }
        if resolved.is_empty() {
            let detail = if problems.is_empty() {
                "the list is empty".to_string()
            } else {
                problems.join("; ")
            };
            anyhow::bail!(
                "allowed-dirs contains no usable directory ({detail}). \
                 Fix the paths, or remove allowed-dirs to allow every path."
            );
        }
        for problem in problems {
            tracing::warn!("allowed-dirs: skipping {problem}");
        }
        Ok(Self {
            dirs: Some(resolved),
        })
    }

    /// Resolve a path, following symlinks, and check it against the list.
    pub fn check(&self, raw: &str) -> Result<PathBuf, String> {
        let path = std::fs::canonicalize(expand_tilde(raw))
            .map_err(|e| format!("cannot open '{raw}': {e}"))?;
        match &self.dirs {
            Some(dirs) if !dirs.iter().any(|dir| path.starts_with(dir)) => Err(format!(
                "'{raw}' is outside the allowed directories: {}",
                dirs.iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            _ => Ok(path),
        }
    }

    /// Resolve and check a working directory.
    pub fn check_dir(&self, raw: &str) -> Result<PathBuf, String> {
        let path = self.check(raw)?;
        if path.is_dir() {
            Ok(path)
        } else {
            Err(format!("'{raw}' is not a directory"))
        }
    }

    /// Read a file, up to [`MAX_FILE_BYTES`]. Says so in the text if the file
    /// is longer.
    pub async fn read(&self, raw: &str) -> Result<String, String> {
        let path = self.check(raw)?;
        // Opening a FIFO or device could block or never end.
        if !path.is_file() {
            return Err(format!("'{raw}' is not a regular file"));
        }
        read_bounded(&path)
            .await
            .map_err(|e| format!("cannot read '{raw}': {e}"))
    }
}

async fn read_bounded(path: &Path) -> std::io::Result<String> {
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() <= MAX_FILE_BYTES {
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    // Step back to the start of the character that crosses the limit.
    let mut end = MAX_FILE_BYTES;
    while end > MAX_FILE_BYTES - 3 && bytes[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    Ok(format!(
        "{}\n[truncated: only the first {MAX_FILE_BYTES} bytes are included]",
        String::from_utf8_lossy(&bytes[..end])
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_only_at_the_start() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/src"), home.join("src"));
        assert_eq!(expand_tilde("~other/src"), PathBuf::from("~other/src"));
        assert_eq!(expand_tilde("/a/~"), PathBuf::from("/a/~"));
    }

    #[test]
    fn unusable_allowlist_is_an_error() {
        for dirs in [vec![], vec!["/no/such/dir".to_string()]] {
            let error = Allowlist::resolve(Some(&dirs)).unwrap_err().to_string();
            assert!(error.contains("no usable directory"), "{error}");
        }
        assert!(Allowlist::resolve(None).unwrap().check("/").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_allowlist() {
        let dir = tempfile::tempdir().unwrap();
        let inside = dir.path().join("inside");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(dir.path().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(dir.path().join("secret"), inside.join("link")).unwrap();
        std::fs::write(inside.join("ok"), "x").unwrap();

        let allowlist = Allowlist::resolve(Some(&[inside.display().to_string()])).unwrap();
        assert!(allowlist.check(inside.join("ok").to_str().unwrap()).is_ok());
        let error = allowlist
            .check(inside.join("link").to_str().unwrap())
            .unwrap_err();
        assert!(error.contains("outside the allowed"), "{error}");
    }

    #[tokio::test]
    async fn long_files_are_cut_between_characters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.txt");
        // Three-byte characters, so the limit falls inside one.
        std::fs::write(&path, "\u{20ac}".repeat(MAX_FILE_BYTES)).unwrap();
        let text = Allowlist::default()
            .read(path.to_str().unwrap())
            .await
            .unwrap();
        assert!(text.contains("[truncated"));
        assert!(!text.contains('\u{fffd}'));
        assert!(text.len() < MAX_FILE_BYTES + 100);

        let error = Allowlist::default()
            .read(dir.path().to_str().unwrap())
            .await
            .unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
    }
}
