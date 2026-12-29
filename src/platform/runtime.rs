use anyhow::{bail, Context, Result};

use super::detection::command_exists;
use super::search_path;

/// Manages runtimes via the `mise` tool version manager.
pub struct MiseManager;

impl MiseManager {
    /// Check if mise is installed.
    pub fn is_available() -> bool {
        command_exists("mise")
    }

    /// Install mise itself. Prefers Homebrew when available, falls back to curl installer.
    pub fn ensure_installed() -> Result<()> {
        if Self::is_available() {
            return Ok(());
        }

        if command_exists("brew") {
            // Prefer Homebrew when available (macOS, Linuxbrew)
            let status = std::process::Command::new("brew")
                .args(["install", "mise"])
                .status()
                .context("failed to run brew install mise")?;

            if !status.success() {
                bail!(
                    "brew install mise failed (exit code {:?}) — install manually: https://mise.jdx.dev",
                    status.code()
                );
            }
        } else {
            // Fall back to the official curl installer
            let status = std::process::Command::new("sh")
                .args(["-c", "curl -fsSL https://mise.jdx.dev/install.sh | sh"])
                .status()
                .context("failed to run mise installer")?;

            if !status.success() {
                bail!(
                    "mise install script failed (exit code {:?}) — install manually: https://mise.jdx.dev",
                    status.code()
                );
            }
        }

        // The installer writes to ~/.local/bin, which may not be on PATH yet.
        search_path::add_local_bin();

        // Verify it worked
        if !Self::is_available() {
            bail!(
                "mise was installed but not found on PATH — you may need to restart your shell or add ~/.local/bin to PATH"
            );
        }

        Ok(())
    }

    /// Install a runtime at a specific version.
    pub fn install_runtime(name: &str, version: &str) -> Result<()> {
        if !Self::is_available() {
            bail!("mise is not installed — run `great doctor` for installation instructions");
        }

        let spec = format!("{}@{}", name, version);

        // Install the runtime
        let status = std::process::Command::new("mise")
            .args(["install", &spec])
            .status()
            .context(format!("failed to run mise install {}", spec))?;

        if !status.success() {
            bail!(
                "mise install {} failed (exit code {:?}) — check runtime name and version are valid",
                spec,
                status.code()
            );
        }

        // Activate globally
        let status = std::process::Command::new("mise")
            .args(["use", "--global", &spec])
            .status()
            .context(format!("failed to run mise use --global {}", spec))?;

        if !status.success() {
            bail!(
                "mise use --global {} failed (exit code {:?}) — check mise is on PATH",
                spec,
                status.code()
            );
        }

        // Later steps may need the runtime, e.g. npm for `[tools.cli]`.
        search_path::add_mise_shims();
        Ok(())
    }

    /// Get the currently active version of a runtime.
    pub fn installed_version(name: &str) -> Option<String> {
        let output = std::process::Command::new("mise")
            .args(["current", name])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .ok()?;

        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let version = text.trim();
            let lower = version.to_lowercase();
            if version.is_empty() || lower.contains("no version") || lower.contains("not installed")
            {
                None
            } else {
                Some(version.to_string())
            }
        } else {
            None
        }
    }

    /// Check if an installed version matches the declared version.
    ///
    /// Uses prefix matching: declared "22" matches installed "22.11.0",
    /// declared "3.12" matches "3.12.5", declared "stable" always matches.
    /// Pre-release suffixes are not stripped: "2.0.0-beta" does NOT match "2.0.0".
    pub fn version_matches(declared: &str, installed: &str) -> bool {
        if declared == "latest" || declared == "stable" {
            return true;
        }
        if installed == declared {
            return true;
        }
        // Prefix match with dot-boundary: "22" matches "22.11.0" but NOT "220.0.0".
        // "3.12" matches "3.12.5" but NOT "3.120.0".
        if let Some(rest) = installed.strip_prefix(declared) {
            return rest.starts_with('.');
        }
        false
    }
}

// -------------------------------------------------------------------
// Tests
// -------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mise_is_available() {
        // Just verify it doesn't panic — mise may or may not be installed
        let _ = MiseManager::is_available();
    }

    #[test]
    fn test_version_matches_exact() {
        assert!(MiseManager::version_matches("22.11.0", "22.11.0"));
    }

    #[test]
    fn test_version_matches_prefix() {
        assert!(MiseManager::version_matches("22", "22.11.0"));
        assert!(MiseManager::version_matches("3.12", "3.12.5"));
    }

    #[test]
    fn test_version_matches_latest() {
        assert!(MiseManager::version_matches("latest", "22.11.0"));
        assert!(MiseManager::version_matches("stable", "1.75.0"));
    }

    #[test]
    fn test_version_no_match() {
        assert!(!MiseManager::version_matches("22", "20.11.0"));
        assert!(!MiseManager::version_matches("3.12", "3.11.5"));
        // Boundary bug regression: prefix must end at a dot, not mid-number
        assert!(!MiseManager::version_matches("22", "220.0.0"));
        assert!(!MiseManager::version_matches("3.12", "3.120.0"));
    }

    // ---------------------------------------------------------------
    // version_matches: additional coverage for boundary fix
    // ---------------------------------------------------------------

    #[test]
    fn test_version_matches_exact_only_declared() {
        // Declared version equals installed version exactly (no dots after)
        assert!(MiseManager::version_matches("22", "22"));
        assert!(MiseManager::version_matches("3.12.5", "3.12.5"));
    }

    #[test]
    fn test_version_matches_stable_keyword() {
        assert!(MiseManager::version_matches("stable", "1.78.0"));
        assert!(MiseManager::version_matches("stable", "2.0.0-beta"));
    }

    #[test]
    fn test_version_matches_no_false_longer_prefix() {
        // Regression test for the specific prefix-boundary bug.
        // "3.12" must NOT match "3.120.0" because "120" != "12".
        assert!(!MiseManager::version_matches("3.12", "3.120.0"));
        // "1.7" must NOT match "1.78.0" because "78" != "7".
        assert!(!MiseManager::version_matches("1.7", "1.78.0"));
    }

    #[test]
    fn test_version_matches_partial_major() {
        // "3" matches "3.12.5" (dot after "3")
        assert!(MiseManager::version_matches("3", "3.12.5"));
        // "3" does NOT match "30.0.0"
        assert!(!MiseManager::version_matches("3", "30.0.0"));
    }

    // ---------------------------------------------------------------
    // installed_version (no-panic + nonexistent runtime)
    // ---------------------------------------------------------------

    #[test]
    fn test_installed_version_nonexistent_runtime() {
        // Should return None for a runtime that can't exist
        let result = MiseManager::installed_version("nonexistent_runtime_xyz_12345");
        assert!(result.is_none());
    }

    #[test]
    fn test_installed_version_does_not_panic() {
        let _ = MiseManager::installed_version("node");
    }
}
