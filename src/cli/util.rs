//! Shared CLI utility functions.
//!
//! Extracts helpers that are used by multiple subcommands to avoid duplication.

/// Try to get a command's version string.
///
/// Runs `<cmd> --version` and returns the first line of stdout, or `None`
/// if the command fails or produces no output.
pub fn get_command_version(cmd: &str) -> Option<String> {
    let output = std::process::Command::new(cmd)
        .arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .ok()?;

    if output.status.success() {
        let version = String::from_utf8_lossy(&output.stdout);
        let first_line = version.lines().next().unwrap_or("").trim();
        if first_line.is_empty() {
            None
        } else {
            Some(first_line.to_string())
        }
    } else {
        None
    }
}

/// Whether there is someone to answer a question.
pub fn can_prompt(non_interactive: bool) -> bool {
    use std::io::IsTerminal;
    !non_interactive && std::io::stdin().is_terminal()
}

/// Ask a yes/no question on stderr. Anything but an explicit yes, including
/// the end of input, means no.
pub fn confirm(question: &str) -> std::io::Result<bool> {
    use std::io::Write;
    eprint!("{question} [y/N]: ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}
