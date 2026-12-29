//! Running commands with administrator rights.

use std::process::Command;

/// How commands that need root are run in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Privileges {
    /// The process is already root, so `sudo` is unnecessary (and is often
    /// missing altogether, e.g. in containers).
    pub is_root: bool,
    /// Never prompt: `sudo` fails at once if it would need a password.
    pub non_interactive: bool,
}

impl Privileges {
    /// A command that runs `program` as root.
    pub fn command(&self, program: &str) -> Command {
        if self.is_root {
            return Command::new(program);
        }
        let mut cmd = Command::new("sudo");
        if self.non_interactive {
            cmd.arg("-n");
        }
        cmd.arg(program);
        cmd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(is_root: bool, non_interactive: bool) -> Vec<String> {
        let cmd = Privileges {
            is_root,
            non_interactive,
        }
        .command("apt-get");
        std::iter::once(cmd.get_program())
            .chain(cmd.get_args())
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn sudo_is_used_only_when_needed_and_never_prompts_unattended() {
        assert_eq!(argv(true, true), ["apt-get"]);
        assert_eq!(argv(false, false), ["sudo", "apt-get"]);
        assert_eq!(argv(false, true), ["sudo", "-n", "apt-get"]);
    }
}
