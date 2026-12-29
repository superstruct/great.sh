pub mod detection;
pub mod package_manager;
pub mod privilege;
pub mod runtime;
pub mod search_path;
pub mod sigpipe;
pub mod tools;

pub use detection::{
    command_exists, detect_platform_info, Architecture, LinuxDistro, Platform, PlatformInfo,
};
pub use privilege::Privileges;

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Platform::MacOS { .. } => write!(f, "macos"),
            Platform::Linux { .. } => write!(f, "linux"),
            Platform::Wsl { .. } => write!(f, "wsl"),
            Platform::Windows { .. } => write!(f, "windows"),
            Platform::Unknown => write!(f, "unknown"),
        }
    }
}

impl Platform {
    /// Whether this is Ubuntu or Debian, natively or under WSL.
    pub fn is_apt_distro(&self) -> bool {
        match self {
            Platform::Linux { distro, .. } | Platform::Wsl { distro, .. } => {
                matches!(distro, LinuxDistro::Ubuntu | LinuxDistro::Debian)
            }
            _ => false,
        }
    }

    /// Human-readable detailed description, e.g. "macOS 15.3.1 (aarch64)".
    pub fn display_detailed(&self) -> String {
        match self {
            Platform::MacOS { version, arch } => {
                let ver = version.as_deref().unwrap_or("unknown");
                format!("macOS {} ({})", ver, arch)
            }
            Platform::Linux {
                distro,
                version,
                arch,
            } => {
                let ver = version.as_deref().unwrap_or("unknown");
                format!("Linux {:?} {} ({})", distro, ver, arch)
            }
            Platform::Wsl {
                distro,
                version,
                arch,
            } => {
                let ver = version.as_deref().unwrap_or("unknown");
                format!("WSL {:?} {} ({})", distro, ver, arch)
            }
            Platform::Windows { arch } => format!("Windows ({})", arch),
            Platform::Unknown => "Unknown".to_string(),
        }
    }

    /// Return the architecture for this platform.
    pub fn arch(&self) -> Architecture {
        match self {
            Platform::MacOS { arch, .. } => *arch,
            Platform::Linux { arch, .. } => *arch,
            Platform::Wsl { arch, .. } => *arch,
            Platform::Windows { arch } => *arch,
            Platform::Unknown => Architecture::Unknown,
        }
    }
}
