//! Which package provides which tool.
//!
//! Package names differ between managers, and the same name often belongs to
//! unrelated software (`gh`, `jq` and `rg` on npm are three examples). So a
//! tool is only ever installed from the table below or from the package the
//! user named in `great.toml`; an unknown name is an error, never a guess.

use super::package_manager::Manager;
use super::{Platform, PlatformInfo};
use crate::config::schema::{CliTool, ExtraTool, PackageSpec, ToolsConfig};

/// A tool with verified package names.
struct KnownTool {
    /// Names accepted in `great.toml`; the first is the canonical one.
    names: &'static [&'static str],
    /// The command the tool provides.
    binary: &'static str,
    /// Where to get it, most preferred first.
    sources: &'static [(Manager, &'static str)],
}

use Manager::{Apt, Brew, BrewCask, Cargo, Npm};

/// Shorthand for a table row.
const fn tool(
    names: &'static [&'static str],
    binary: &'static str,
    sources: &'static [(Manager, &'static str)],
) -> KnownTool {
    KnownTool {
        names,
        binary,
        sources,
    }
}

/// Sources are listed only where the package provides `binary` under that
/// name. Debian's `fd-find` and `bat`, for example, install `fdfind` and
/// `batcat`, and its `yq` is a different program.
const KNOWN_TOOLS: &[KnownTool] = &[
    // Search, viewing and shell utilities
    tool(
        &["ripgrep", "rg"],
        "rg",
        &[(Brew, "ripgrep"), (Apt, "ripgrep"), (Cargo, "ripgrep")],
    ),
    tool(
        &["fd", "fd-find"],
        "fd",
        &[(Brew, "fd"), (Cargo, "fd-find")],
    ),
    tool(&["bat"], "bat", &[(Brew, "bat"), (Cargo, "bat")]),
    tool(&["jq"], "jq", &[(Brew, "jq"), (Apt, "jq")]),
    tool(&["yq"], "yq", &[(Brew, "yq")]),
    tool(&["fzf"], "fzf", &[(Brew, "fzf"), (Apt, "fzf")]),
    tool(&["eza"], "eza", &[(Brew, "eza"), (Cargo, "eza")]),
    tool(
        &["zoxide"],
        "zoxide",
        &[(Brew, "zoxide"), (Cargo, "zoxide")],
    ),
    tool(&["tree"], "tree", &[(Brew, "tree"), (Apt, "tree")]),
    tool(&["tmux"], "tmux", &[(Brew, "tmux"), (Apt, "tmux")]),
    tool(&["direnv"], "direnv", &[(Brew, "direnv"), (Apt, "direnv")]),
    tool(
        &["starship"],
        "starship",
        &[(Brew, "starship"), (Cargo, "starship")],
    ),
    tool(
        &["neovim", "nvim"],
        "nvim",
        &[(Brew, "neovim"), (Apt, "neovim")],
    ),
    tool(&["coreutils"], "gls", &[(Brew, "coreutils")]),
    tool(&["gnu-sed", "gsed"], "gsed", &[(Brew, "gnu-sed")]),
    tool(&["wslu"], "wslview", &[(Apt, "wslu")]),
    // Transfer and archives
    tool(&["curl"], "curl", &[(Apt, "curl"), (Brew, "curl")]),
    tool(&["wget"], "wget", &[(Brew, "wget"), (Apt, "wget")]),
    tool(
        &["httpie", "http"],
        "http",
        &[(Brew, "httpie"), (Apt, "httpie")],
    ),
    tool(&["unzip"], "unzip", &[(Apt, "unzip"), (Brew, "unzip")]),
    // Git
    tool(&["git"], "git", &[(Brew, "git"), (Apt, "git")]),
    tool(&["gh"], "gh", &[(Brew, "gh"), (Apt, "gh")]),
    tool(
        &["delta", "git-delta"],
        "delta",
        &[(Brew, "git-delta"), (Cargo, "git-delta")],
    ),
    tool(&["lazygit"], "lazygit", &[(Brew, "lazygit")]),
    // Building, linting and benchmarking
    tool(&["build-essential"], "cc", &[(Apt, "build-essential")]),
    tool(&["cmake"], "cmake", &[(Brew, "cmake"), (Apt, "cmake")]),
    tool(&["just"], "just", &[(Brew, "just"), (Cargo, "just")]),
    tool(
        &["hyperfine"],
        "hyperfine",
        &[(Brew, "hyperfine"), (Cargo, "hyperfine")],
    ),
    tool(
        &["shellcheck"],
        "shellcheck",
        &[(Brew, "shellcheck"), (Apt, "shellcheck")],
    ),
    tool(&["shfmt"], "shfmt", &[(Brew, "shfmt")]),
    tool(&["hadolint"], "hadolint", &[(Brew, "hadolint")]),
    // Languages and their package managers
    tool(&["node"], "node", &[(Brew, "node")]),
    tool(&["npm"], "npm", &[(Brew, "node")]),
    tool(&["pnpm"], "pnpm", &[(Npm, "pnpm"), (Brew, "pnpm")]),
    tool(&["deno"], "deno", &[(Brew, "deno")]),
    tool(
        &["typescript", "tsc"],
        "tsc",
        &[(Npm, "typescript"), (Brew, "typescript")],
    ),
    tool(&["uv"], "uv", &[(Brew, "uv"), (Cargo, "uv")]),
    tool(&["ruff"], "ruff", &[(Brew, "ruff"), (Cargo, "ruff")]),
    tool(&["pipx"], "pipx", &[(Brew, "pipx"), (Apt, "pipx")]),
    tool(&["poetry"], "poetry", &[(Brew, "poetry")]),
    tool(&["go"], "go", &[(Brew, "go"), (Apt, "golang-go")]),
    tool(
        &["cargo", "rust"],
        "cargo",
        &[(Brew, "rust"), (Apt, "cargo")],
    ),
    tool(&["mise"], "mise", &[(Brew, "mise")]),
    // Cloud and infrastructure
    tool(&["aws", "awscli"], "aws", &[(Brew, "awscli")]),
    tool(
        &["cdk", "aws-cdk"],
        "cdk",
        &[(Npm, "aws-cdk"), (Brew, "aws-cdk")],
    ),
    tool(&["az", "azure-cli"], "az", &[(BrewCask, "azure-cli")]),
    tool(&["gcloud"], "gcloud", &[(BrewCask, "gcloud-cli")]),
    tool(&["kubectl"], "kubectl", &[(Brew, "kubernetes-cli")]),
    tool(&["helm"], "helm", &[(Brew, "helm")]),
    tool(&["opentofu", "tofu"], "tofu", &[(Brew, "opentofu")]),
    tool(&["hasura-cli", "hasura"], "hasura", &[(Npm, "hasura-cli")]),
    tool(&["docker"], "docker", &[(BrewCask, "docker-desktop")]),
    // Password managers
    tool(
        &["bw", "bitwarden-cli"],
        "bw",
        &[(Npm, "@bitwarden/cli"), (Brew, "bitwarden-cli")],
    ),
    tool(
        &["op", "1password-cli"],
        "op",
        &[(BrewCask, "1password-cli")],
    ),
    // Agent CLIs
    tool(
        &["codex"],
        "codex",
        &[(Npm, "@openai/codex"), (BrewCask, "codex")],
    ),
    tool(
        &["gemini", "gemini-cli"],
        "gemini",
        &[(Npm, "@google/gemini-cli")],
    ),
];

fn known(name: &str) -> Option<&'static KnownTool> {
    KNOWN_TOOLS.iter().find(|t| t.names.contains(&name))
}

/// What can be used to install tools on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Available {
    pub brew: bool,
    /// Homebrew is missing but its installer supports this machine.
    pub brew_installable: bool,
    pub npm: bool,
    pub apt: bool,
    pub cargo: bool,
    pub macos: bool,
}

impl Available {
    /// Look at the machine, counting an npm that the declared Node.js runtime
    /// is about to provide.
    pub fn detect(info: &PlatformInfo, tools: Option<&ToolsConfig>) -> Self {
        let macos = matches!(info.platform, Platform::MacOS { .. });
        let debian_like = info.platform.is_apt_distro();
        let node_declared = tools.is_some_and(|t| t.runtimes.contains_key("node"));
        Self {
            brew: super::command_exists("brew"),
            brew_installable: (macos || debian_like)
                // The installer refuses to run as root outside a container.
                && (!info.is_root || super::detection::is_container()),
            npm: super::command_exists("npm") || node_declared,
            apt: super::command_exists("apt-get"),
            cargo: super::command_exists("cargo"),
            macos,
        }
    }

    fn has(&self, manager: Manager) -> bool {
        match manager {
            Brew => self.brew,
            BrewCask => self.brew && self.macos,
            Npm => self.npm,
            Apt => self.apt,
            Cargo => self.cargo,
        }
    }

    fn after_installing_homebrew(&self) -> Self {
        Self {
            brew: self.brew || self.brew_installable,
            ..*self
        }
    }
}

/// One package to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The name used in `great.toml`.
    pub tool: String,
    pub manager: Manager,
    pub package: String,
    /// `None` for the manager's current version.
    pub version: Option<String>,
    /// The command that shows the tool is installed.
    pub binary: String,
}

/// The command a declared tool provides.
pub fn binary_name<'a>(name: &'a str, tool: &'a CliTool) -> &'a str {
    match tool {
        CliTool::Package(spec) => spec.binary.as_deref().unwrap_or(name),
        CliTool::Version(_) => known(name).map_or(name, |k| k.binary),
    }
}

/// Decide how to install a tool declared in `[tools.cli]`.
pub fn resolve(name: &str, tool: &CliTool, available: Available) -> Result<Package, String> {
    match tool {
        CliTool::Package(spec) => resolve_explicit(name, name, spec, available),
        CliTool::Version(version) => resolve_known(name, version, available),
    }
}

/// The command an `extra_tools` entry provides.
pub fn extra_binary_name(tool: &ExtraTool) -> &str {
    match tool {
        ExtraTool::Name(name) => known(name).map_or(name, |k| k.binary),
        ExtraTool::Package(spec) => spec
            .binary
            .as_deref()
            .unwrap_or_else(|| last_segment(&spec.package)),
    }
}

/// Decide how to install a platform-specific extra tool.
pub fn resolve_extra(tool: &ExtraTool, available: Available) -> Result<Package, String> {
    match tool {
        ExtraTool::Name(name) => resolve_known(name, "latest", available),
        ExtraTool::Package(spec) => {
            resolve_explicit(&spec.package, extra_binary_name(tool), spec, available)
        }
    }
}

/// `tool` out of `@scope/tool` or `user/tap/tool`.
fn last_segment(package: &str) -> &str {
    package.rsplit('/').next().unwrap_or(package)
}

fn resolve_known(name: &str, version: &str, available: Available) -> Result<Package, String> {
    let how_to_specify = format!(
        "say which package to install in great.toml, for example: \
         {} = {{ manager = \"brew\", package = \"<package>\", binary = \"<command>\" }} \
         under [tools.cli] (manager is one of brew, brew-cask, npm, apt, cargo)",
        toml_key(name)
    );
    let Some(known) = known(name) else {
        return Err(format!(
            "'{name}' is not a tool great knows -- {how_to_specify}"
        ));
    };

    let pick = |available: Available| {
        known
            .sources
            .iter()
            .find(|(manager, _)| available.has(*manager))
    };
    let Some((manager, package)) =
        pick(available).or_else(|| pick(available.after_installing_homebrew()))
    else {
        return Err(format!(
            "'{name}' has no package great can install on this system -- \
             install it yourself, or {how_to_specify}"
        ));
    };

    Ok(Package {
        tool: name.to_string(),
        manager: *manager,
        package: (*package).to_string(),
        version: pinned(version),
        binary: known.binary.to_string(),
    })
}

fn resolve_explicit(
    name: &str,
    default_binary: &str,
    spec: &PackageSpec,
    available: Available,
) -> Result<Package, String> {
    if !available.after_installing_homebrew().has(spec.manager) {
        let hint = match spec.manager {
            Npm => " -- add node = \"22\" under [tools] to install Node.js",
            Cargo => " -- install Rust first: https://rustup.rs",
            BrewCask => " -- casks need Homebrew on macOS",
            Brew | Apt => "",
        };
        return Err(format!(
            "'{name}' needs {}, which is not available on this system{hint}",
            spec.manager
        ));
    }
    Ok(Package {
        tool: name.to_string(),
        manager: spec.manager,
        package: spec.package.clone(),
        version: spec.version.as_deref().and_then(pinned),
        binary: spec
            .binary
            .clone()
            .unwrap_or_else(|| default_binary.to_string()),
    })
}

fn pinned(version: &str) -> Option<String> {
    (!matches!(version, "latest" | "stable")).then(|| version.to_string())
}

/// `name` as a TOML key, quoted if it has to be.
fn toml_key(name: &str) -> String {
    let bare = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if bare {
        name.to_string()
    } else {
        format!("{name:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: Available = Available {
        brew: false,
        brew_installable: false,
        npm: false,
        apt: false,
        cargo: false,
        macos: false,
    };

    fn latest(name: &str, available: Available) -> Result<Package, String> {
        resolve(name, &CliTool::Version("latest".into()), available)
    }

    #[test]
    fn names_are_unique_and_every_tool_has_a_source() {
        let mut seen = std::collections::HashSet::new();
        for tool in KNOWN_TOOLS {
            assert!(!tool.sources.is_empty(), "{:?}", tool.names);
            for name in tool.names {
                assert!(seen.insert(name), "duplicate tool name {name}");
            }
        }
    }

    #[test]
    fn common_tools_never_come_from_npm() {
        // npm has unrelated packages under each of these names.
        let only_npm = Available {
            npm: true,
            ..NOTHING
        };
        for name in ["gh", "jq", "rg", "ripgrep", "fd", "bat"] {
            let err = latest(name, only_npm).unwrap_err();
            assert!(err.contains("no package great can install"), "{err}");
        }
    }

    #[test]
    fn package_names_follow_the_manager() {
        let cargo = Available {
            cargo: true,
            ..NOTHING
        };
        let brew = Available {
            brew: true,
            ..NOTHING
        };
        assert_eq!(latest("fd", cargo).unwrap().package, "fd-find");
        assert_eq!(latest("fd", brew).unwrap().package, "fd");
        assert_eq!(latest("rg", brew).unwrap().package, "ripgrep");
        assert_eq!(latest("rg", brew).unwrap().binary, "rg");
    }

    #[test]
    fn unknown_tool_explains_how_to_specify_it() {
        let everything = Available {
            brew: true,
            brew_installable: true,
            npm: true,
            apt: true,
            cargo: true,
            macos: true,
        };
        let err = latest("no-such-tool", everything).unwrap_err();
        assert!(err.contains("no-such-tool = { manager = "), "{err}");
        assert!(err.contains("[tools.cli]"), "{err}");
    }

    #[test]
    fn homebrew_is_used_only_when_nothing_present_will_do() {
        let ubuntu = Available {
            apt: true,
            brew_installable: true,
            ..NOTHING
        };
        assert_eq!(latest("jq", ubuntu).unwrap().manager, Apt);
        assert_eq!(latest("uv", ubuntu).unwrap().manager, Brew);
    }

    #[test]
    fn casks_are_macos_only() {
        let linux = Available {
            brew: true,
            ..NOTHING
        };
        assert!(latest("az", linux).is_err());
        let mac = Available {
            macos: true,
            ..linux
        };
        assert_eq!(latest("az", mac).unwrap().manager, BrewCask);
    }

    #[test]
    fn explicit_package_is_used_as_written() {
        let spec: CliTool = toml::from_str::<ToolsConfig>(
            "[cli]\nx = { manager = \"npm\", package = \"@scope/x-cli\", version = \"1.2.3\", binary = \"xc\" }",
        )
        .unwrap()
        .cli
        .unwrap()
        .remove("x")
        .unwrap();
        let npm = Available {
            npm: true,
            ..NOTHING
        };
        assert_eq!(
            resolve("x", &spec, npm).unwrap(),
            Package {
                tool: "x".into(),
                manager: Npm,
                package: "@scope/x-cli".into(),
                version: Some("1.2.3".into()),
                binary: "xc".into(),
            }
        );
        let err = resolve("x", &spec, NOTHING).unwrap_err();
        assert!(err.contains("needs npm"), "{err}");
    }

    #[test]
    fn invalid_table_says_what_is_expected() {
        let err =
            toml::from_str::<ToolsConfig>("[cli]\nx = { manager = \"pip\", package = \"x\" }")
                .unwrap_err()
                .to_string();
        assert!(err.contains("brew, brew-cask, npm, apt or cargo"), "{err}");
    }

    #[test]
    fn extra_tool_binary_defaults_to_the_last_path_segment() {
        let extra = ExtraTool::Package(PackageSpec {
            manager: Brew,
            package: "hashicorp/tap/terraform".into(),
            version: None,
            binary: None,
        });
        assert_eq!(extra_binary_name(&extra), "terraform");
        assert_eq!(
            extra_binary_name(&ExtraTool::Name("wslu".into())),
            "wslview"
        );
    }
}
