//! Installing the system-level pieces other steps rely on.

use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::cli::{output, tuning, util};
use crate::platform::package_manager::{dpkg_installed, run, Installer};
use crate::platform::{command_exists, search_path, Platform, PlatformInfo, Privileges};

/// Returns true if the platform is Linux or WSL (i.e. can use Linux system commands).
pub fn is_linux_like(platform: &Platform) -> bool {
    matches!(platform, Platform::Linux { .. } | Platform::Wsl { .. })
}

// ── Prerequisites ───────────────────────────────────────────────────────

/// A basic command that installers need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prerequisite {
    Curl,
    Git,
    BuildTools,
    Unzip,
}

impl Prerequisite {
    pub fn name(self) -> &'static str {
        match self {
            Prerequisite::Curl => "curl",
            Prerequisite::Git => "git",
            Prerequisite::BuildTools => "build tools",
            Prerequisite::Unzip => "unzip",
        }
    }

    fn apt_packages(self) -> &'static [&'static str] {
        match self {
            Prerequisite::Curl => &["ca-certificates", "curl"],
            Prerequisite::Git => &["git"],
            // procps and file are part of Homebrew's documented requirements.
            Prerequisite::BuildTools => &["build-essential", "procps", "file"],
            Prerequisite::Unzip => &["unzip"],
        }
    }

    /// Whether it is present. Where there is no way to tell, it is assumed to be.
    pub fn is_installed(self, platform: &Platform) -> bool {
        match self {
            Prerequisite::Curl => command_exists("curl"),
            Prerequisite::Git => command_exists("git"),
            Prerequisite::Unzip => command_exists("unzip"),
            Prerequisite::BuildTools if matches!(platform, Platform::MacOS { .. }) => {
                Command::new("xcode-select")
                    .arg("-p")
                    .output()
                    .is_ok_and(|o| o.status.success())
            }
            Prerequisite::BuildTools if platform.is_apt_distro() => {
                dpkg_installed("build-essential")
            }
            Prerequisite::BuildTools => true,
        }
    }

    pub fn install(self, platform: &Platform, installer: &Installer) -> Result<()> {
        if platform.is_apt_distro() {
            return installer.apt_install(self.apt_packages());
        }
        if matches!(platform, Platform::MacOS { .. }) {
            let mut cmd = Command::new("xcode-select");
            cmd.arg("--install");
            run(cmd, "xcode-select --install")?;
            output::info("  Follow the system dialog to complete installation");
            return Ok(());
        }
        bail!(
            "{} is missing -- install it with your system's package manager",
            self.name()
        )
    }
}

// ── Homebrew ────────────────────────────────────────────────────────────

const HOMEBREW_INSTALLER: &str =
    "https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh";

/// Install Homebrew and make `brew` available to the rest of this run.
pub fn install_homebrew() -> Result<()> {
    // The script is fetched first, so that a failed download is an error
    // rather than an empty script that succeeds.
    let script =
        format!("script=\"$(curl -fsSL {HOMEBREW_INSTALLER})\" && exec /bin/bash -c \"$script\"");
    let mut cmd = Command::new("bash");
    cmd.args(["-c", &script]).env("NONINTERACTIVE", "1");
    run(cmd, "the Homebrew installer").context("install it manually: https://brew.sh")?;
    if !search_path::add_homebrew() {
        bail!("Homebrew was installed, but brew was not found in its usual locations");
    }
    output::info("  To use brew in new shells, follow the \"Next steps\" printed above.");
    Ok(())
}

// ── Docker ──────────────────────────────────────────────────────────────

/// Whether Docker Engine can be installed from Docker's apt repository.
/// Under WSL, Docker Desktop for Windows is the supported option.
pub fn can_install_docker(platform: &Platform) -> bool {
    platform.is_apt_distro() && !matches!(platform, Platform::Wsl { .. })
}

/// The value of a key in `/etc/os-release`.
fn os_release(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let value = line.strip_prefix(key)?.strip_prefix('=')?;
        Some(value.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    })
}

/// Install Docker Engine from Docker's apt repository (Ubuntu and Debian).
pub fn install_docker(installer: &Installer, privileges: Privileges) -> Result<()> {
    const KEYRINGS: &str = "/etc/apt/keyrings";
    const KEY: &str = "/etc/apt/keyrings/docker.asc";

    let release =
        std::fs::read_to_string("/etc/os-release").context("failed to read /etc/os-release")?;
    let distro = os_release(&release, "ID").context("no ID in /etc/os-release")?;
    let codename = os_release(&release, "UBUNTU_CODENAME")
        .or_else(|| os_release(&release, "VERSION_CODENAME"))
        .context("no release codename in /etc/os-release")?;
    if !matches!(distro.as_str(), "ubuntu" | "debian") {
        bail!("Docker's repository does not cover '{distro}'");
    }
    let repository = format!("https://download.docker.com/linux/{distro}");

    installer.apt_install(&["ca-certificates", "curl"])?;

    let key = Command::new("curl")
        .args(["-fsSL", &format!("{repository}/gpg")])
        .output()
        .context("failed to run curl")?;
    if !key.status.success() {
        bail!("could not download Docker's signing key ({})", key.status);
    }
    let architecture = Command::new("dpkg")
        .arg("--print-architecture")
        .output()
        .context("failed to run dpkg")?;
    let architecture = String::from_utf8_lossy(&architecture.stdout);

    let mut mkdir = privileges.command("install");
    mkdir.args(["-m", "0755", "-d", KEYRINGS]);
    run(mkdir, "install -d /etc/apt/keyrings")?;
    tuning::write_as_root(privileges, KEY, &String::from_utf8_lossy(&key.stdout))?;
    let mut chmod = privileges.command("chmod");
    chmod.args(["a+r", KEY]);
    run(chmod, "chmod")?;
    tuning::write_as_root(
        privileges,
        "/etc/apt/sources.list.d/docker.list",
        &format!(
            "deb [arch={} signed-by={KEY}] {repository} {codename} stable\n",
            architecture.trim()
        ),
    )?;

    installer.apt_get(&["update"])?;
    installer.apt_install(&[
        "docker-ce",
        "docker-ce-cli",
        "containerd.io",
        "docker-buildx-plugin",
        "docker-compose-plugin",
    ])
}

/// Offer to let the user run `docker` without sudo.
///
/// Membership of the `docker` group is equivalent to root access, so this is
/// its own question, defaulting to no. Without someone to ask, the command is
/// only shown; `--yes` does not count as consent.
pub fn offer_docker_group(privileges: Privileges, can_ask: bool) -> Result<()> {
    if privileges.is_root {
        return Ok(());
    }
    let Some(user) = std::env::var("USER").ok().filter(|u| !u.is_empty()) else {
        return Ok(());
    };
    if can_ask
        && util::confirm(&format!(
            "Add {user} to the docker group? It allows docker without sudo, \
             but gives every program you run root access to this machine"
        ))?
    {
        let mut cmd = privileges.command("usermod");
        cmd.args(["-aG", "docker", &user]);
        run(cmd, "usermod")?;
        output::info("  Log out and back in for the group to take effect.");
    } else {
        output::info(&format!(
            "  Docker needs sudo. To change that, giving your account root-equivalent \
             access: sudo usermod -aG docker {user}"
        ));
    }
    Ok(())
}

// ── Claude Code ─────────────────────────────────────────────────────────

/// Install Claude Code with its official installer.
pub fn install_claude_code() -> Result<()> {
    let mut cmd = Command::new("bash");
    cmd.args([
        "-c",
        "set -o pipefail; curl -fsSL https://claude.ai/install.sh | bash",
    ]);
    run(cmd, "the Claude Code installer")?;
    search_path::add_local_bin();
    if !command_exists("claude") {
        bail!("the installer finished, but 'claude' is not on PATH");
    }
    Ok(())
}

/// Install Docker for `great doctor --fix`.
pub fn install_docker_for_doctor(info: &PlatformInfo, privileges: Privileges) -> Result<()> {
    if !can_install_docker(&info.platform) {
        bail!("see https://docs.docker.com/get-docker/");
    }
    install_docker(&Installer::new(privileges), privileges)?;
    offer_docker_group(privileges, util::can_prompt(privileges.non_interactive))
}

// ── Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{Architecture, LinuxDistro};

    #[test]
    fn is_apt_distro_ubuntu_linux() {
        let p = Platform::Linux {
            distro: LinuxDistro::Ubuntu,
            version: Some("24.04".into()),
            arch: Architecture::X86_64,
        };
        assert!(p.is_apt_distro());
    }

    #[test]
    fn is_apt_distro_debian_wsl() {
        let p = Platform::Wsl {
            distro: LinuxDistro::Debian,
            version: Some("12".into()),
            arch: Architecture::X86_64,
        };
        assert!(p.is_apt_distro());
    }

    #[test]
    fn is_apt_distro_fedora() {
        let p = Platform::Linux {
            distro: LinuxDistro::Fedora,
            version: Some("39".into()),
            arch: Architecture::X86_64,
        };
        assert!(!p.is_apt_distro());
    }

    #[test]
    fn is_apt_distro_macos() {
        let p = Platform::MacOS {
            version: Some("15.0".into()),
            arch: Architecture::Aarch64,
        };
        assert!(!p.is_apt_distro());
    }

    #[test]
    fn is_linux_like_linux() {
        let p = Platform::Linux {
            distro: LinuxDistro::Ubuntu,
            version: None,
            arch: Architecture::X86_64,
        };
        assert!(is_linux_like(&p));
    }

    #[test]
    fn is_linux_like_wsl() {
        let p = Platform::Wsl {
            distro: LinuxDistro::Ubuntu,
            version: None,
            arch: Architecture::X86_64,
        };
        assert!(is_linux_like(&p));
    }

    #[test]
    fn is_linux_like_macos() {
        let p = Platform::MacOS {
            version: None,
            arch: Architecture::Aarch64,
        };
        assert!(!is_linux_like(&p));
    }

    #[test]
    fn is_linux_like_windows() {
        let p = Platform::Windows {
            arch: Architecture::X86_64,
        };
        assert!(!is_linux_like(&p));
    }

    #[test]
    fn os_release_values_are_unquoted() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\nVERSION_CODENAME=\"noble\"\nUBUNTU_CODENAME=\n";
        assert_eq!(os_release(text, "ID").as_deref(), Some("ubuntu"));
        assert_eq!(
            os_release(text, "VERSION_CODENAME").as_deref(),
            Some("noble")
        );
        assert_eq!(os_release(text, "UBUNTU_CODENAME"), None);
        assert_eq!(os_release(text, "VERSION"), None);
    }
}
