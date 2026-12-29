use std::cell::Cell;
use std::fmt;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::detection::command_exists;
use super::{search_path, Privileges};

/// A package manager `great` can install from, as named in `great.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Manager {
    /// Homebrew formulae (macOS and Linux).
    #[serde(alias = "homebrew")]
    Brew,
    /// Homebrew casks (macOS only).
    BrewCask,
    /// Global npm packages.
    Npm,
    /// Debian and Ubuntu system packages; needs root.
    Apt,
    /// Crates built with `cargo install`.
    Cargo,
}

impl fmt::Display for Manager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Manager::Brew => "Homebrew",
            Manager::BrewCask => "Homebrew cask",
            Manager::Npm => "npm",
            Manager::Apt => "apt",
            Manager::Cargo => "cargo",
        })
    }
}

/// Installs packages, keeping per-run state such as whether apt's package
/// lists have been refreshed.
pub struct Installer {
    privileges: Privileges,
    apt_refreshed: Cell<bool>,
}

impl Installer {
    pub fn new(privileges: Privileges) -> Self {
        Self {
            privileges,
            apt_refreshed: Cell::new(false),
        }
    }

    /// Install one package, or do nothing if the manager already has it.
    pub fn install(&self, manager: Manager, package: &str, version: Option<&str>) -> Result<()> {
        match manager {
            Manager::Brew => brew_install(package, version, false),
            Manager::BrewCask => brew_install(package, version, true),
            Manager::Npm => npm_install(package, version),
            Manager::Cargo => cargo_install(package, version),
            Manager::Apt => {
                let spec = match version {
                    Some(v) => format!("{package}={v}"),
                    None => package.to_string(),
                };
                self.apt_install(&[&spec])
            }
        }
    }

    /// Install Debian packages, given as `name` or `name=version`.
    pub fn apt_install(&self, packages: &[&str]) -> Result<()> {
        if !command_exists("apt-get") {
            bail!("apt-get is not installed");
        }
        let missing: Vec<&str> = packages
            .iter()
            .copied()
            .filter(|p| p.contains('=') || !dpkg_installed(p))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }

        if !self.apt_refreshed.replace(true) {
            // Fresh machines and containers have no package lists. A failure
            // here is often one broken third-party repository, so let the
            // install itself decide.
            let _ = self.apt_get(&["update"]);
        }

        let mut args = vec!["install", "-y"];
        args.extend(&missing);
        self.apt_get(&args).with_context(|| {
            let hint = if self.privileges.non_interactive && !self.privileges.is_root {
                " (sudo may need a password, which --non-interactive forbids)"
            } else {
                ""
            };
            format!(
                "could not install with apt{hint} -- run: sudo apt-get install {}",
                missing.join(" ")
            )
        })
    }

    /// Run `apt-get` as root.
    pub fn apt_get(&self, args: &[&str]) -> Result<()> {
        let mut cmd = self.privileges.command("apt-get");
        cmd.args(args);
        run(cmd, &format!("apt-get {}", args.join(" ")))
    }
}

/// Run a command to completion, turning a non-zero exit into an error.
pub fn run(mut cmd: std::process::Command, label: &str) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("failed to run {label}"))?;
    if !status.success() {
        bail!("{label} failed ({status})");
    }
    Ok(())
}

/// Whether a quiet probe command succeeds.
fn probe(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether a Debian package is installed.
pub fn dpkg_installed(package: &str) -> bool {
    probe("dpkg", &["-s", package])
}

fn brew_install(package: &str, version: Option<&str>, cask: bool) -> Result<()> {
    if !command_exists("brew") {
        bail!("brew is not installed");
    }
    // Homebrew publishes old versions as separate `name@version` formulae.
    let spec = match version {
        Some(v) => format!("{package}@{v}"),
        None => package.to_string(),
    };
    let kind = if cask { "--cask" } else { "--formula" };
    if probe("brew", &["list", kind, &spec]) {
        return Ok(());
    }
    let mut cmd = std::process::Command::new("brew");
    cmd.args(["install", kind, &spec]);
    run(cmd, &format!("brew install {kind} {spec}"))
}

fn npm_install(package: &str, version: Option<&str>) -> Result<()> {
    if !command_exists("npm") {
        bail!("npm is not installed -- add node = \"22\" under [tools] in great.toml");
    }
    let spec = match version {
        Some(v) => format!("{package}@{v}"),
        None => package.to_string(),
    };
    let mut cmd = std::process::Command::new("npm");
    cmd.args(["install", "-g", &spec]);
    run(cmd, &format!("npm install -g {spec}"))
}

fn cargo_install(package: &str, version: Option<&str>) -> Result<()> {
    if !command_exists("cargo") {
        bail!("cargo is not installed -- see https://rustup.rs");
    }
    let mut cmd = std::process::Command::new("cargo");
    cmd.args(["install", "--locked", package]);
    if let Some(v) = version {
        cmd.args(["--version", v]);
    }
    run(cmd, &format!("cargo install {package}"))?;
    search_path::add_cargo_bin();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_packages_are_reported_as_not_installed() {
        assert!(!dpkg_installed("nonexistent_package_xyz_12345"));
        assert!(!probe("nonexistent_command_xyz_12345", &[]));
    }

    #[test]
    fn managers_have_config_names_and_labels() {
        for (name, manager) in [
            ("brew", Manager::Brew),
            ("homebrew", Manager::Brew),
            ("brew-cask", Manager::BrewCask),
            ("npm", Manager::Npm),
            ("apt", Manager::Apt),
            ("cargo", Manager::Cargo),
        ] {
            let parsed: Manager = serde_json::from_value(name.into()).unwrap();
            assert_eq!(parsed, manager);
            assert!(!manager.to_string().is_empty());
        }
    }

    #[test]
    fn run_reports_the_failing_command() {
        let err = run(std::process::Command::new("false"), "some step").unwrap_err();
        assert!(err.to_string().contains("some step failed"), "{err}");
    }
}
