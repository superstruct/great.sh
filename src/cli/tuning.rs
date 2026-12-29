use std::io::Write;
use std::process::Stdio;

use anyhow::{bail, Context, Result};

use crate::cli::output;
use crate::platform::package_manager::run;
use crate::platform::sigpipe::IgnoreSigpipe;
use crate::platform::Privileges;

/// Minimum recommended value for inotify max_user_watches.
const MIN_INOTIFY_WATCHES: u64 = 524_288;

const SYSCTL_CONF: &str = "/etc/sysctl.d/99-great.conf";

/// Check the current inotify max_user_watches value.
///
/// Returns `(current_value, is_sufficient)`. `current_value` is `None` if the
/// sysctl file cannot be read (e.g. on macOS).
pub fn check_inotify_watches() -> (Option<u64>, bool) {
    let content = match std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches") {
        Ok(c) => c,
        Err(_) => return (None, true), // Not Linux — skip
    };

    let current = content.trim().parse::<u64>().unwrap_or(0);
    (Some(current), current >= MIN_INOTIFY_WATCHES)
}

/// Raise inotify max_user_watches to the recommended value, now and at boot.
pub fn raise_inotify_watches(privileges: Privileges) -> Result<()> {
    if check_inotify_watches().1 {
        return Ok(());
    }
    let setting = format!("fs.inotify.max_user_watches={MIN_INOTIFY_WATCHES}");
    let mut sysctl = privileges.command("sysctl");
    sysctl.args(["-w", &setting]);
    run(sysctl, "sysctl -w")?;

    write_as_root(privileges, SYSCTL_CONF, &format!("{setting}\n"))
        .context("the change will not survive a reboot")?;
    output::success(&format!("  Set {setting} and saved it to {SYSCTL_CONF}"));
    Ok(())
}

/// Write a system file by piping its contents to `tee` running as root.
pub fn write_as_root(privileges: Privileges, path: &str, contents: &str) -> Result<()> {
    let mut child = privileges
        .command("tee")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to write {path}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _guard = IgnoreSigpipe::new();
        stdin
            .write_all(contents.as_bytes())
            .with_context(|| format!("failed to write {path}"))?;
    }
    let status = child
        .wait()
        .with_context(|| format!("failed to write {path}"))?;
    if !status.success() {
        bail!("failed to write {path} ({status})");
    }
    Ok(())
}
