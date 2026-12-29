//! Well-known MCP servers for `great mcp add <name>`.
//!
//! Every entry was checked against its registry or endpoint and is neither
//! deprecated nor archived. Names are never turned into package names: many
//! plausible ones (`@modelcontextprotocol/server-playwright`) do not exist, and
//! could be registered by anyone.

/// How to reach a well-known server.
pub enum Launch {
    /// A local process.
    Command {
        command: &'static str,
        args: &'static [&'static str],
    },
    /// A hosted streamable HTTP endpoint.
    Remote {
        url: &'static str,
        /// `Authorization` header, for servers that need a token up front.
        authorization: Option<&'static str>,
    },
}

/// A server that can be added by name alone.
pub struct KnownServer {
    pub name: &'static str,
    pub launch: Launch,
}

const fn command(
    name: &'static str,
    command: &'static str,
    args: &'static [&'static str],
) -> KnownServer {
    KnownServer {
        name,
        launch: Launch::Command { command, args },
    }
}

const fn remote(name: &'static str, url: &'static str) -> KnownServer {
    KnownServer {
        name,
        launch: Launch::Remote {
            url,
            authorization: None,
        },
    }
}

pub const KNOWN_SERVERS: &[KnownServer] = &[
    command(
        "chrome-devtools",
        "npx",
        &["-y", "chrome-devtools-mcp@latest"],
    ),
    remote("context7", "https://mcp.context7.com/mcp"),
    command("fetch", "uvx", &["mcp-server-fetch"]),
    command(
        "filesystem",
        "npx",
        &["-y", "@modelcontextprotocol/server-filesystem", "."],
    ),
    command("git", "uvx", &["mcp-server-git"]),
    KnownServer {
        name: "github",
        launch: Launch::Remote {
            url: "https://api.githubcopilot.com/mcp/",
            authorization: Some("Bearer ${GITHUB_PAT}"),
        },
    },
    remote("linear", "https://mcp.linear.app/mcp"),
    command(
        "memory",
        "npx",
        &["-y", "@modelcontextprotocol/server-memory"],
    ),
    remote("notion", "https://mcp.notion.com/mcp"),
    command("playwright", "npx", &["-y", "@playwright/mcp@latest"]),
    remote("sentry", "https://mcp.sentry.dev/mcp"),
    command(
        "sequential-thinking",
        "npx",
        &["-y", "@modelcontextprotocol/server-sequential-thinking"],
    ),
    command("time", "uvx", &["mcp-server-time"]),
];

/// Find a well-known server by name.
pub fn find(name: &str) -> Option<&'static KnownServer> {
    KNOWN_SERVERS.iter().find(|s| s.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_sorted_and_unique() {
        assert!(KNOWN_SERVERS.windows(2).all(|w| w[0].name < w[1].name));
    }

    #[test]
    fn invented_packages_are_not_offered() {
        for server in KNOWN_SERVERS {
            if let Launch::Command { args, .. } = &server.launch {
                assert!(!args.contains(&"@modelcontextprotocol/server-playwright"));
                assert!(!args.contains(&"@modelcontextprotocol/server-context7"));
            }
        }
        assert!(find("postgres").is_none(), "its package is archived");
    }
}
