//! Detects a bridge that was started by a backend of another bridge.
//!
//! Backends load the user's MCP servers, and this bridge is often one of
//! them. Without a guard a backend could call the bridge again, without limit.

use std::collections::HashSet;

/// Set for every backend process, and inherited by the MCP servers it starts.
pub const DEPTH_ENV: &str = "GREAT_BRIDGE_DEPTH";

/// Whether this process runs, directly or not, under another bridge.
///
/// The environment variable is the main signal. Codex starts MCP servers with
/// a filtered environment that drops it, so the process ancestry is checked
/// as well.
pub fn is_nested() -> bool {
    let depth = std::env::var(DEPTH_ENV).unwrap_or_default();
    if !matches!(depth.trim(), "" | "0") {
        return true;
    }
    has_bridge_ancestor(std::process::id(), process_lookup())
}

/// Walk up from `pid`, looking for a `great mcp-bridge` command line. `lookup`
/// returns a process's parent and arguments.
fn has_bridge_ancestor(
    pid: u32,
    mut lookup: impl FnMut(u32) -> Option<(u32, Vec<String>)>,
) -> bool {
    let mut seen = HashSet::from([pid]);
    let mut next = lookup(pid).map(|(parent, _)| parent);
    while let Some(pid) = next.filter(|pid| *pid > 1 && seen.insert(*pid)) {
        let Some((parent, args)) = lookup(pid) else {
            return false;
        };
        if is_bridge_command(&args) {
            return true;
        }
        next = Some(parent);
    }
    false
}

fn is_bridge_command(args: &[String]) -> bool {
    args.split_first().is_some_and(|(program, rest)| {
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        matches!(name, "great" | "great.exe") && rest.iter().any(|arg| arg == "mcp-bridge")
    })
}

#[cfg(target_os = "linux")]
fn process_lookup() -> impl FnMut(u32) -> Option<(u32, Vec<String>)> {
    |pid| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (name) state ppid ...", where the name may contain anything.
        let (_, fields) = stat.rsplit_once(')')?;
        let parent = fields.split_whitespace().nth(1)?.parse().ok()?;
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let args = cmdline
            .split(|byte| *byte == 0)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect();
        Some((parent, args))
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_lookup() -> impl FnMut(u32) -> Option<(u32, Vec<String>)> {
    let table = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,command="])
        .output()
        .map(|output| parse_ps(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default();
    move |pid| table.get(&pid).cloned()
}

#[cfg(not(unix))]
fn process_lookup() -> impl FnMut(u32) -> Option<(u32, Vec<String>)> {
    |_| None
}

#[cfg(any(test, all(unix, not(target_os = "linux"))))]
fn parse_ps(table: &str) -> std::collections::HashMap<u32, (u32, Vec<String>)> {
    table
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            Some((pid, (parent, fields.map(str::to_string).collect())))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(table: &str, pid: u32) -> bool {
        let table = parse_ps(table);
        has_bridge_ancestor(pid, |pid| table.get(&pid).cloned())
    }

    #[test]
    fn finds_a_bridge_above_a_backend() {
        let table = "\
            10 1 /usr/bin/claude\n\
            20 10 /opt/bin/great mcp-bridge --preset agent\n\
            30 20 codex exec -s read-only -\n\
            40 30 great mcp-bridge\n";
        assert!(nested(table, 40));
        // The outer bridge must not mistake itself for its own ancestor.
        assert!(!nested(table, 20));
    }

    #[test]
    fn ignores_other_commands_and_loops() {
        let table = "\
            10 20 great status\n\
            20 10 cargo run -- mcp-bridge\n\
            30 20 great mcp-bridge\n";
        assert!(!nested(table, 30));
        assert!(!nested("", 30));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_this_process() {
        let (parent, args) = process_lookup()(std::process::id()).unwrap();
        assert!(parent > 0);
        assert!(!args[0].is_empty());
    }
}
