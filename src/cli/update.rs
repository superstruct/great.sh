use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;
use semver::Version;
use sha2::{Digest, Sha256};

use crate::cli::output;
use crate::platform::{self, Architecture, Platform};

/// Version of this binary, set at compile time from Cargo.toml.
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Checksum manifest published with every release, in `sha256sum` format.
const CHECKSUMS_ASSET: &str = "SHA256SUMS";

/// Shown with every update failure, because the installed binary is left untouched.
const MANUAL_UPDATE_HINT: &str = "the installed binary was not changed; to update manually, run: \
     curl -fsSL https://great.sh/install.sh | sh";

#[derive(ClapArgs)]
pub struct Args {
    /// Check for updates without installing
    #[arg(long)]
    pub check: bool,
}

/// Where releases are published.
///
/// Production code only ever uses [`ReleaseSource::github`]. There is
/// deliberately no flag or environment variable to override it: whoever
/// controls the source also controls the checksums.
struct ReleaseSource {
    latest_api_url: String,
    download_base_url: String,
    https_only: bool,
}

impl ReleaseSource {
    fn github() -> Self {
        Self {
            latest_api_url: "https://api.github.com/repos/superstruct/great.sh/releases/latest"
                .to_string(),
            download_base_url: "https://github.com/superstruct/great.sh/releases/download"
                .to_string(),
            https_only: true,
        }
    }

    fn asset_url(&self, version: &Version, asset: &str) -> String {
        format!("{}/v{}/{}", self.download_base_url, version, asset)
    }

    fn client(&self) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .user_agent(format!("great-sh/{}", CURRENT_VERSION))
            .https_only(self.https_only)
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .context("failed to create HTTP client")
    }
}

/// Check for or perform a self-update of the `great` CLI.
pub fn run(args: Args) -> Result<()> {
    output::header("great update");
    println!();
    output::info(&format!("Current version: {}", CURRENT_VERSION));

    let current = Version::parse(CURRENT_VERSION).context("invalid built-in version")?;
    let source = ReleaseSource::github();
    let rt = tokio::runtime::Runtime::new().context("failed to create async runtime")?;

    if args.check {
        return rt.block_on(check_for_update(&source, &current));
    }

    let current_exe = std::env::current_exe()
        // Resolve symlinks so the binary is replaced rather than a link to it.
        .and_then(std::fs::canonicalize)
        .context("failed to locate current binary")?;
    let asset = release_asset_name(&platform::detect_platform_info().platform)?;
    rt.block_on(self_update(&source, &current, &asset, &current_exe))
        .context(MANUAL_UPDATE_HINT)
}

/// Report whether a newer release is available.
async fn check_for_update(source: &ReleaseSource, current: &Version) -> Result<()> {
    output::info("Checking for updates...");

    let latest = fetch_latest_version(source, &source.client()?)
        .await
        .context("failed to check for updates")?;

    if latest > *current {
        output::warning(&format!("Update available: {} → {}", current, latest));
        output::info("Run `great update` to install the latest version.");
    } else {
        output::success(&format!("Already up to date ({})", current));
    }

    Ok(())
}

/// Download the latest release, verify it, and replace the binary at `target`.
async fn self_update(
    source: &ReleaseSource,
    current: &Version,
    asset: &str,
    target: &Path,
) -> Result<()> {
    output::info("Checking for updates...");

    let client = source.client()?;
    let latest = fetch_latest_version(source, &client)
        .await
        .context("failed to check for updates")?;

    if latest <= *current {
        output::success(&format!("Already up to date ({})", current));
        return Ok(());
    }

    output::info(&format!("Updating {} → {}...", current, latest));

    let spinner = output::spinner("Downloading...");
    let download = download_verified(source, &client, &latest, asset).await;
    spinner.finish_and_clear();

    replace_binary(target, &download?)?;
    output::success(&format!("Checksum verified, updated to v{}", latest));
    Ok(())
}

/// Download a release asset and check it against the release's checksum manifest.
async fn download_verified(
    source: &ReleaseSource,
    client: &reqwest::Client,
    version: &Version,
    asset: &str,
) -> Result<Vec<u8>> {
    let manifest = fetch(client, &source.asset_url(version, CHECKSUMS_ASSET)).await?;
    let manifest = String::from_utf8(manifest)
        .with_context(|| format!("{} is not valid text", CHECKSUMS_ASSET))?;
    let expected = expected_checksum(&manifest, asset)?;

    let bytes = fetch(client, &source.asset_url(version, asset)).await?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        bail!(
            "checksum mismatch for {}: expected {}, got {}",
            asset,
            expected,
            actual
        );
    }

    Ok(bytes)
}

/// Fetch a URL, treating any non-success status as an error.
async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("failed to download {}", url))?;
    let bytes = response
        .bytes()
        .await
        .with_context(|| format!("download of {} was interrupted", url))?;
    Ok(bytes.to_vec())
}

/// Find the SHA-256 digest for `asset` in a `sha256sum`-format manifest.
///
/// Fails unless there is exactly one well-formed entry for the asset.
fn expected_checksum(manifest: &str, asset: &str) -> Result<String> {
    let mut digests = manifest.lines().filter_map(|line| {
        let (digest, name) = line.split_once(char::is_whitespace)?;
        // The name follows a space (text mode) or an asterisk (binary mode).
        let name = name.trim();
        (name.strip_prefix('*').unwrap_or(name) == asset).then_some(digest)
    });

    let digest = match (digests.next(), digests.next()) {
        (Some(digest), None) => digest,
        (None, _) => bail!("{} has no entry for {}", CHECKSUMS_ASSET, asset),
        (Some(_), Some(_)) => bail!("{} has several entries for {}", CHECKSUMS_ASSET, asset),
    };
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{} has a malformed entry for {}", CHECKSUMS_ASSET, asset);
    }
    Ok(digest.to_ascii_lowercase())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect()
}

/// Atomically replace the file at `target` with an executable containing `bytes`.
///
/// The new file is completed in the same directory and then renamed over the
/// target, so an interruption leaves either the old or the new binary in place.
fn replace_binary(target: &Path, bytes: &[u8]) -> Result<()> {
    let dir = target
        .parent()
        .with_context(|| format!("{} has no parent directory", target.display()))?;

    let mut file = tempfile::Builder::new()
        .prefix(".great-update-")
        .tempfile_in(dir)
        .with_context(|| format!("cannot write to {}", dir.display()))?;
    file.write_all(bytes)
        .context("failed to write downloaded binary")?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o755))
            .context("failed to set permissions")?;
    }

    file.as_file()
        .sync_all()
        .context("failed to write downloaded binary")?;
    file.persist(target)
        .with_context(|| format!("failed to replace {}", target.display()))?;
    Ok(())
}

/// Fetch the version of the latest release from the GitHub Releases API.
async fn fetch_latest_version(source: &ReleaseSource, client: &reqwest::Client) -> Result<Version> {
    let release: serde_json::Value = client
        .get(&source.latest_api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .context("GitHub API request failed")?
        .json()
        .await
        .context("failed to parse GitHub response")?;

    let tag = release["tag_name"]
        .as_str()
        .context("no tag_name in release response")?;
    Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .with_context(|| format!("release tag '{}' is not a version", tag))
}

/// Return the release asset name for a platform, if one is published for it.
fn release_asset_name(platform: &Platform) -> Result<String> {
    let os = match platform {
        Platform::MacOS { .. } => "macos",
        Platform::Linux { .. } | Platform::Wsl { .. } => "linux",
        Platform::Windows { .. } | Platform::Unknown => {
            bail!(
                "no release is published for {}",
                platform.display_detailed()
            )
        }
    };
    let arch = match platform.arch() {
        Architecture::X86_64 => "x86_64",
        Architecture::Aarch64 => "aarch64",
        Architecture::Unknown => {
            bail!(
                "no release is published for {}",
                platform.display_detailed()
            )
        }
    };
    Ok(format!("great-{}-{}", os, arch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::PathBuf;

    use crate::platform::LinuxDistro;

    const ASSET: &str = "great-linux-x86_64";
    const OLD: &[u8] = b"old binary";
    const NEW: &[u8] = b"new binary";

    /// Serve fixed responses on a local port; any other path is a 404.
    /// The thread ends with the test process.
    fn serve(routes: Vec<(&'static str, Vec<u8>)>) -> ReleaseSource {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());

        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while !request.ends_with(b"\r\n\r\n") {
                    if reader.read_until(b'\n', &mut request).unwrap() == 0 {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let path = request.split_whitespace().nth(1).unwrap_or_default();
                let (status, body) = match routes.iter().find(|(route, _)| *route == path) {
                    Some((_, body)) => ("200 OK", body.as_slice()),
                    None => ("404 Not Found", b"not found".as_slice()),
                };
                write!(
                    stream,
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    status,
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });

        ReleaseSource {
            latest_api_url: format!("{}/latest", base),
            download_base_url: format!("{}/download", base),
            https_only: false,
        }
    }

    fn latest(tag: &str) -> (&'static str, Vec<u8>) {
        (
            "/latest",
            format!(r#"{{"tag_name":"{}"}}"#, tag).into_bytes(),
        )
    }

    fn manifest_for(asset: &str, bytes: &[u8]) -> Vec<u8> {
        format!("{}  {}\n", sha256_hex(bytes), asset).into_bytes()
    }

    struct Install {
        dir: tempfile::TempDir,
        exe: PathBuf,
    }

    impl Install {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("great");
            std::fs::write(&exe, OLD).unwrap();
            Self { dir, exe }
        }

        fn update(&self, source: &ReleaseSource) -> Result<()> {
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(self_update(
                    source,
                    &Version::new(1, 0, 0),
                    ASSET,
                    &self.exe,
                ))
        }

        /// The binary must hold `expected`, with no temporary files beside it.
        fn assert_contains(&self, expected: &[u8]) {
            assert_eq!(std::fs::read(&self.exe).unwrap(), expected);
            assert_eq!(std::fs::read_dir(self.dir.path()).unwrap().count(), 1);
        }

        fn assert_update_fails(&self, source: &ReleaseSource, message: &str) {
            let error = format!("{:#}", self.update(source).unwrap_err());
            assert!(error.contains(message), "unexpected error: {}", error);
            self.assert_contains(OLD);
        }
    }

    #[test]
    fn update_installs_verified_binary() {
        let install = Install::new();
        let source = serve(vec![
            latest("v1.1.0"),
            ("/download/v1.1.0/SHA256SUMS", manifest_for(ASSET, NEW)),
            ("/download/v1.1.0/great-linux-x86_64", NEW.to_vec()),
        ]);

        install.update(&source).unwrap();

        install.assert_contains(NEW);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&install.exe)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }

    #[test]
    fn update_rejects_tampered_binary() {
        let source = serve(vec![
            latest("v1.1.0"),
            ("/download/v1.1.0/SHA256SUMS", manifest_for(ASSET, NEW)),
            ("/download/v1.1.0/great-linux-x86_64", b"tampered".to_vec()),
        ]);
        Install::new().assert_update_fails(&source, "checksum mismatch");
    }

    #[test]
    fn update_rejects_missing_checksum_entry() {
        let source = serve(vec![
            latest("v1.1.0"),
            (
                "/download/v1.1.0/SHA256SUMS",
                manifest_for("great-macos-aarch64", NEW),
            ),
            ("/download/v1.1.0/great-linux-x86_64", NEW.to_vec()),
        ]);
        Install::new().assert_update_fails(&source, "no entry for great-linux-x86_64");
    }

    #[test]
    fn update_rejects_release_without_checksums() {
        let source = serve(vec![
            latest("v1.1.0"),
            ("/download/v1.1.0/great-linux-x86_64", NEW.to_vec()),
        ]);
        Install::new().assert_update_fails(&source, "SHA256SUMS");
    }

    #[test]
    fn update_fails_when_asset_is_missing() {
        let source = serve(vec![
            latest("v1.1.0"),
            ("/download/v1.1.0/SHA256SUMS", manifest_for(ASSET, NEW)),
        ]);
        Install::new().assert_update_fails(&source, "404");
    }

    #[test]
    fn update_fails_when_version_lookup_fails() {
        Install::new().assert_update_fails(&serve(vec![]), "failed to check for updates");
        Install::new().assert_update_fails(&serve(vec![latest("nightly")]), "not a version");
    }

    #[test]
    fn update_does_nothing_when_current() {
        for tag in ["v1.0.0", "v0.9.0", "v1.0.0-rc1"] {
            let install = Install::new();
            install.update(&serve(vec![latest(tag)])).unwrap();
            install.assert_contains(OLD);
        }
    }

    #[test]
    fn check_reports_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let current = Version::new(1, 0, 0);
        assert!(rt
            .block_on(check_for_update(&serve(vec![latest("v1.1.0")]), &current))
            .is_ok());
        assert!(rt
            .block_on(check_for_update(&serve(vec![]), &current))
            .is_err());
    }

    #[test]
    fn expected_checksum_parses_manifest() {
        let digest = "A".repeat(64);
        let manifest = format!(
            "{d}  great-linux-x86_64.sig\n{d} *great-linux-x86_64\nshort  great-linux-aarch64\n\
             {d}  great-macos-x86_64\n{d}  great-macos-x86_64\n",
            d = digest
        );

        assert_eq!(
            expected_checksum(&manifest, "great-linux-x86_64").unwrap(),
            "a".repeat(64)
        );
        for (asset, message) in [
            ("great-linux-aarch64", "malformed"),
            ("great-macos-x86_64", "several entries"),
            ("great-macos-aarch64", "no entry"),
        ] {
            let error = expected_checksum(&manifest, asset).unwrap_err().to_string();
            assert!(error.contains(message), "{}: {}", asset, error);
        }
    }

    #[test]
    fn production_source_requires_https() {
        let source = ReleaseSource::github();
        assert!(source.https_only);
        assert!(source.latest_api_url.starts_with("https://"));
        assert!(source.download_base_url.starts_with("https://"));
    }

    #[test]
    fn release_asset_name_matches_published_assets() {
        let linux = |arch| Platform::Linux {
            distro: LinuxDistro::Debian,
            version: None,
            arch,
        };
        let macos = |arch| Platform::MacOS {
            version: None,
            arch,
        };

        for (platform, expected) in [
            (linux(Architecture::X86_64), "great-linux-x86_64"),
            (linux(Architecture::Aarch64), "great-linux-aarch64"),
            (macos(Architecture::X86_64), "great-macos-x86_64"),
            (macos(Architecture::Aarch64), "great-macos-aarch64"),
        ] {
            assert_eq!(release_asset_name(&platform).unwrap(), expected);
        }

        for platform in [
            linux(Architecture::Unknown),
            Platform::Windows {
                arch: Architecture::X86_64,
            },
            Platform::Unknown,
        ] {
            assert!(release_asset_name(&platform).is_err());
        }
    }
}
