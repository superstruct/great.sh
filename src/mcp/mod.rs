pub mod bridge;
pub mod known;
pub mod probe;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use crate::config::file::write_atomic;
use crate::config::refs;
use crate::config::schema::{McpConfig, McpEndpoint};
use crate::config::GreatConfig;

/// Name under which the built-in bridge is registered.
pub const BRIDGE_SERVER: &str = "great-bridge";

/// Top-level `.mcp.json` key recording the servers `great` wrote.
///
/// It maps a server's name to a fingerprint of the entry as written. A server
/// belongs to `great` only while its entry still matches: one the user added,
/// or edited since, is never changed or removed. The record lives in the file
/// itself so that it travels with the repository; Claude Code ignores unknown
/// top-level keys and keeps them when it edits the file.
const MANAGED_KEY: &str = "x-great-managed";
const SERVERS_KEY: &str = "mcpServers";

/// The project's `.mcp.json`, edited in place.
///
/// The file is shared with other tools and people, so it is handled as plain
/// JSON: everything `great` does not change keeps its value and position.
pub struct McpJson {
    path: PathBuf,
    root: Map<String, Value>,
    indent: String,
    trailing_newline: bool,
}

/// What has to happen to one server's entry.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Not in the file yet.
    Add(Value),
    /// Written by `great` earlier; the declaration has changed since.
    Update(Value),
    /// Written by `great` earlier; now disabled.
    Remove,
    /// Nothing to do.
    None,
    /// Differs from the declaration, but was not written by `great`.
    Foreign,
}

impl McpJson {
    /// Load the file, or start an empty one if it does not exist.
    ///
    /// A file that cannot be understood is an error: continuing would replace
    /// whatever it contains.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
        };

        let root = if text.trim().is_empty() {
            Map::new()
        } else {
            let value: Value = serde_json::from_str(&text).with_context(|| {
                format!(
                    "{} is not valid JSON and was left unchanged -- fix it and try again",
                    path.display()
                )
            })?;
            match value {
                Value::Object(map) => map,
                _ => bail!(
                    "{} does not contain a JSON object and was left unchanged",
                    path.display()
                ),
            }
        };
        for key in [SERVERS_KEY, MANAGED_KEY] {
            if root.get(key).is_some_and(|v| !v.is_object()) {
                bail!(
                    "'{key}' in {} is not a JSON object; the file was left unchanged",
                    path.display()
                );
            }
        }

        let indent = text
            .lines()
            .find_map(|l| {
                let width = l.len() - l.trim_start().len();
                (width > 0 && width < l.len()).then(|| l[..width].to_string())
            })
            .unwrap_or_else(|| "  ".to_string());

        Ok(Self {
            path: path.to_path_buf(),
            root,
            indent,
            trailing_newline: text.is_empty() || text.ends_with('\n'),
        })
    }

    /// Names of all servers in the file.
    pub fn server_names(&self) -> impl Iterator<Item = &str> {
        self.servers()
            .into_iter()
            .flat_map(|s| s.keys())
            .map(String::as_str)
    }

    /// A server's entry.
    pub fn server(&self, name: &str) -> Option<&Value> {
        self.servers()?.get(name)
    }

    fn servers(&self) -> Option<&Map<String, Value>> {
        self.root.get(SERVERS_KEY)?.as_object()
    }

    /// Whether `great` wrote this entry and nobody has changed it since.
    pub fn is_managed(&self, name: &str) -> bool {
        let recorded = self
            .root
            .get(MANAGED_KEY)
            .and_then(|m| m.get(name))
            .and_then(Value::as_str);
        match (recorded, self.server(name)) {
            (Some(recorded), Some(entry)) => recorded == fingerprint(entry),
            _ => false,
        }
    }

    /// Compare a server with what it should be; `None` means disabled.
    pub fn compare(&self, name: &str, desired: Option<Value>) -> Change {
        match (self.server(name), desired) {
            (None, None) => Change::None,
            (None, Some(entry)) => Change::Add(entry),
            (Some(current), Some(entry)) if *current == entry => Change::None,
            (Some(_), Some(entry)) if self.is_managed(name) => Change::Update(entry),
            (Some(_), None) if self.is_managed(name) => Change::Remove,
            (Some(_), _) => Change::Foreign,
        }
    }

    /// Carry out a change found by [`Self::compare`].
    pub fn apply(&mut self, name: &str, change: Change) {
        match change {
            Change::Add(entry) | Change::Update(entry) => {
                let mark = Value::String(fingerprint(&entry));
                self.object(SERVERS_KEY).insert(name.to_string(), entry);
                self.object(MANAGED_KEY).insert(name.to_string(), mark);
            }
            Change::Remove => {
                // `shift_remove` keeps the order of the remaining entries.
                self.object(SERVERS_KEY).shift_remove(name);
                self.object(MANAGED_KEY).shift_remove(name);
                if self.object(MANAGED_KEY).is_empty() {
                    self.root.shift_remove(MANAGED_KEY);
                }
            }
            Change::None | Change::Foreign => {}
        }
    }

    /// The object under a top-level key, created if missing.
    fn object(&mut self, key: &str) -> &mut Map<String, Value> {
        let value = self
            .root
            .entry(key)
            .or_insert_with(|| Value::Object(Map::new()));
        match value {
            Value::Object(map) => map,
            _ => unreachable!("load() rejects a non-object '{key}'"),
        }
    }

    /// Write the file, keeping its indentation and mode.
    pub fn save(&self) -> Result<()> {
        use serde::Serialize;
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
        self.root
            .serialize(&mut serializer)
            .context("failed to serialize .mcp.json")?;
        if self.trailing_newline {
            out.push(b'\n');
        }
        write_atomic(&self.path, &out)
    }
}

/// Fingerprint of an entry, independent of the order of its keys.
///
/// This detects edits, not tampering, so a short non-cryptographic hash
/// (64-bit FNV-1a) of the canonical JSON is enough.
fn fingerprint(entry: &Value) -> String {
    fn canonical(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for key in keys {
                    out.push_str(&Value::String(key.clone()).to_string());
                    out.push(':');
                    canonical(&map[key], out);
                    out.push(',');
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for item in items {
                    canonical(item, out);
                    out.push(',');
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut text = String::new();
    canonical(entry, &mut text);
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// The `.mcp.json` entry for a server declared in `great.toml`.
///
/// `${NAME}` references are copied as they are. Claude Code expands them from
/// its environment, so secrets stay out of this commonly committed file.
pub fn entry_for(config: &McpConfig) -> Result<Value, String> {
    let mut entry = Map::new();
    match config.endpoint()? {
        McpEndpoint::Stdio { command } => {
            entry.insert("command".into(), json!(command));
            if let Some(args) = &config.args {
                entry.insert("args".into(), json!(args));
            }
            if let Some(env) = &config.env {
                entry.insert("env".into(), json!(env));
            }
        }
        endpoint @ (McpEndpoint::Http { url } | McpEndpoint::Sse { url }) => {
            entry.insert("type".into(), json!(endpoint.transport()));
            entry.insert("url".into(), json!(url));
            if let Some(headers) = &config.headers {
                entry.insert("headers".into(), json!(headers));
            }
        }
    }
    Ok(Value::Object(entry))
}

/// The servers `.mcp.json` should contain; `None` for disabled ones.
fn desired_servers(cfg: &GreatConfig) -> Result<BTreeMap<String, Option<Value>>> {
    let mut desired = BTreeMap::new();
    for (name, server) in cfg.mcp.iter().flatten() {
        let entry = if server.is_enabled() {
            let entry = entry_for(server).map_err(|e| anyhow::anyhow!("mcp '{name}': {e}"))?;
            Some(entry)
        } else {
            None
        };
        desired.insert(name.clone(), entry);
    }
    if let Some(bridge) = &cfg.mcp_bridge {
        let mut args = vec!["mcp-bridge".to_string()];
        if let Some(preset) = &bridge.preset {
            args.extend(["--preset".to_string(), preset.clone()]);
        }
        if let Some(backends) = &bridge.backends {
            args.extend(["--backends".to_string(), backends.join(",")]);
        }
        desired
            .entry(BRIDGE_SERVER.to_string())
            .or_insert_with(|| Some(json!({"command": "great", "args": args})));
    }
    Ok(desired)
}

/// What it takes to bring `.mcp.json` in line with `great.toml`, for every
/// declared server.
pub fn changes(cfg: &GreatConfig, json: &McpJson) -> Result<Vec<(String, Change)>> {
    Ok(desired_servers(cfg)?
        .into_iter()
        .map(|(name, desired)| {
            let change = json.compare(&name, desired);
            (name, change)
        })
        .collect())
}

/// Names of `env` variables and headers that hold a literal value in
/// `.mcp.json` although `great.toml` declares them as a `${NAME}` reference.
/// Earlier versions of `great` wrote resolved secrets there.
pub fn literal_secrets(entry: &Value, config: &McpConfig) -> Vec<String> {
    [("env", &config.env), ("headers", &config.headers)]
        .into_iter()
        .filter_map(|(section, declared)| Some((section, declared.as_ref()?)))
        .flat_map(|(section, declared)| {
            declared
                .iter()
                .filter(|(_, value)| !refs::find(value).is_empty())
                .filter(move |(key, _)| {
                    entry[section][key.as_str()]
                        .as_str()
                        .is_some_and(|v| !v.is_empty() && refs::find(v).is_empty())
                })
                .map(|(key, _)| key.clone())
        })
        .collect()
}

/// The `.mcp.json` that belongs to a `great.toml`: the one beside it.
pub fn mcp_json_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name(".mcp.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(toml: &str) -> McpConfig {
        toml::from_str(toml).unwrap()
    }

    fn load(text: &str) -> (tempfile::TempDir, McpJson) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        std::fs::write(&path, text).unwrap();
        let json = McpJson::load(&path).unwrap();
        (dir, json)
    }

    #[test]
    fn missing_file_is_empty_and_saves_as_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        let mut json = McpJson::load(&path).unwrap();
        assert_eq!(json.server_names().count(), 0);

        let entry = entry_for(&server("command = \"npx\"\nargs = [\"-y\", \"fs\"]")).unwrap();
        let change = json.compare("fs", Some(entry));
        assert!(matches!(change, Change::Add(_)));
        json.apply("fs", change);
        json.save().unwrap();

        let reloaded = McpJson::load(&path).unwrap();
        assert_eq!(
            reloaded.server("fs").unwrap(),
            &json!({"command": "npx", "args": ["-y", "fs"]})
        );
        assert!(reloaded.is_managed("fs"));
    }

    #[test]
    fn unknown_content_order_and_indentation_survive() {
        let text = "{\n    \"zeta\": 1,\n    \"mcpServers\": {\n        \"web\": {\n            \"type\": \"http\",\n            \"url\": \"https://x\",\n            \"oauth\": {}\n        },\n        \"alpha\": {\n            \"command\": \"a\"\n        }\n    },\n    \"beta\": [\n        true\n    ]\n}";
        let (dir, mut json) = load(text);
        let change = json.compare("new", Some(json!({"command": "n"})));
        json.apply("new", change);
        let change = json.compare("new", None);
        assert_eq!(change, Change::Remove);
        json.apply("new", change);
        json.save().unwrap();
        // Adding and removing a server is a perfect round trip.
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".mcp.json")).unwrap(),
            text
        );
    }

    #[test]
    fn invalid_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".mcp.json");
        for text in [
            "{\"mcpServers\": {\"a\": {},}}",
            "[]",
            "{\"mcpServers\": []}",
            "{\"x-great-managed\": 3}",
        ] {
            std::fs::write(&path, text).unwrap();
            let err = McpJson::load(&path).err().expect(text);
            assert!(err.to_string().contains("left unchanged"), "{err}");
        }
    }

    #[test]
    fn only_unmodified_great_entries_are_managed() {
        let (_dir, mut json) = load(r#"{"mcpServers": {"mine": {"command": "x"}}}"#);
        assert_eq!(json.compare("mine", None), Change::Foreign);
        assert_eq!(
            json.compare("mine", Some(json!({"command": "y"}))),
            Change::Foreign
        );
        // An identical entry needs no change, and is not adopted either.
        assert_eq!(
            json.compare("mine", Some(json!({"command": "x"}))),
            Change::None
        );
        assert!(!json.is_managed("mine"));

        let change = json.compare("ours", Some(json!({"command": "x"})));
        json.apply("ours", change);
        assert!(matches!(
            json.compare("ours", Some(json!({"command": "y"}))),
            Change::Update(_)
        ));

        json.object(SERVERS_KEY)
            .insert("ours".into(), json!({"command": "x", "timeout": 5}));
        assert_eq!(json.compare("ours", None), Change::Foreign);
    }

    #[test]
    fn fingerprint_ignores_key_order_only() {
        let a: Value = serde_json::from_str(r#"{"a": 1, "b": {"c": 2, "d": 3}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"b": {"d": 3, "c": 2}, "a": 1}"#).unwrap();
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert_ne!(fingerprint(&json!([1, 2])), fingerprint(&json!([2, 1])));
        // The value is stored in users' files, so it must never change.
        assert_eq!(fingerprint(&json!({"command": "x"})), "dd8036f132d87ab8");
    }

    #[test]
    fn entries_follow_the_transport_and_keep_references() {
        let http = server(
            "transport = \"http\"\nurl = \"https://x/mcp\"\nheaders = { Authorization = \"Bearer ${TOKEN}\" }",
        );
        assert_eq!(
            entry_for(&http).unwrap(),
            json!({"type": "http", "url": "https://x/mcp",
                   "headers": {"Authorization": "Bearer ${TOKEN}"}})
        );
        let url_only = server("url = \"https://x/mcp\"");
        assert_eq!(
            entry_for(&url_only).unwrap(),
            json!({"type": "http", "url": "https://x/mcp"})
        );
        let stdio = server("command = \"srv\"\nenv = { KEY = \"${TOKEN}\" }");
        assert_eq!(
            entry_for(&stdio).unwrap(),
            json!({"command": "srv", "env": {"KEY": "${TOKEN}"}})
        );
        assert!(entry_for(&server("enabled = true")).is_err());
    }

    #[test]
    fn literal_secrets_are_noticed() {
        let config = server("command = \"srv\"\nenv = { KEY = \"${TOKEN}\", MODE = \"fast\" }");
        let written_by_old_version = json!({"command": "srv", "env": {"KEY": "abc", "MODE": "x"}});
        assert_eq!(literal_secrets(&written_by_old_version, &config), ["KEY"]);
        let good = json!({"command": "srv", "env": {"KEY": "${OTHER}"}});
        assert!(literal_secrets(&good, &config).is_empty());
    }

    #[test]
    fn file_belongs_beside_the_config() {
        assert_eq!(
            mcp_json_path(Path::new("/p/great.toml")),
            Path::new("/p/.mcp.json")
        );
        assert_eq!(
            mcp_json_path(Path::new("great.toml")),
            Path::new(".mcp.json")
        );
    }
}
