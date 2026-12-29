use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, Subcommand};
use toml_edit::{DocumentMut, Item, TableLike};

use crate::cli::output;
use crate::config::file::{backup, write_atomic};
use crate::config::{self, ConfigMessage, GreatConfig};

#[derive(ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: TemplateCommand,
}

#[derive(Subcommand)]
pub enum TemplateCommand {
    /// List available templates
    List,
    /// Apply a template to the current project
    Apply {
        /// Template name
        name: String,
    },
    /// Download the latest templates, which then replace the built-in ones
    Update,
}

/// Built-in template definitions.
struct Template {
    name: &'static str,
    description: &'static str,
    content: &'static str,
}

/// Built-in templates.
///
/// Each template can declare its own `[tools.cli]` entries — `great apply`
/// installs them alongside any tools the user has added manually. This is
/// how domain-specific templates (e.g. SaaS requiring hasura-cli) pull in
/// the CLI tools they need without the user having to know upfront.
fn builtin_templates() -> Vec<Template> {
    vec![
        Template {
            name: "ai-fullstack-ts",
            description: "Full-stack TypeScript with AI agents and MCP servers",
            content: include_str!("../../templates/ai-fullstack-ts.toml"),
        },
        Template {
            name: "ai-fullstack-py",
            description: "Full-stack Python with AI agents and MCP servers",
            content: include_str!("../../templates/ai-fullstack-py.toml"),
        },
        Template {
            name: "ai-minimal",
            description: "Minimal AI setup with Claude only",
            content: include_str!("../../templates/ai-minimal.toml"),
        },
        Template {
            name: "saas-multi-tenant",
            description: "Multi-tenant SaaS with Hasura, AWS CDK, and AI agents",
            content: include_str!("../../templates/saas-multi-tenant.toml"),
        },
    ]
}

pub fn run(args: Args) -> Result<()> {
    match args.command {
        TemplateCommand::List => run_list(),
        TemplateCommand::Apply { name } => run_apply(&name),
        TemplateCommand::Update => run_update(),
    }
}

/// Where `great template update` stores templates.
///
/// The directory is specific to this version of `great`: once `great` itself is
/// updated, its built-in templates are newer than an earlier download.
fn updates_dir() -> Option<PathBuf> {
    user_templates_dir().map(|d| d.join(env!("CARGO_PKG_VERSION")))
}

/// Where users can put templates of their own.
fn user_templates_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("great").join("templates"))
}

/// Whether a name can be used as a file name in the template directories.
fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// A template's text: an updated copy if there is one, then the built-in
/// version, then the user's own.
fn find(name: &str, updates: Option<&Path>, user: Option<&Path>) -> Option<String> {
    if !is_valid_name(name) {
        return None;
    }
    let file = format!("{name}.toml");
    let read = |dir: Option<&Path>| std::fs::read_to_string(dir?.join(&file)).ok();
    read(updates)
        .or_else(|| {
            builtin_templates()
                .into_iter()
                .find(|t| t.name == name)
                .map(|t| t.content.to_string())
        })
        .or_else(|| read(user))
}

/// The text of the named template.
pub fn content(name: &str) -> Option<String> {
    find(
        name,
        updates_dir().as_deref(),
        user_templates_dir().as_deref(),
    )
}

/// Names of all available templates.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = builtin_templates()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    for dir in [updates_dir(), user_templates_dir()].into_iter().flatten() {
        for name in template_files(&dir) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn run_list() -> Result<()> {
    output::header("Available Templates");
    println!();

    let builtin = builtin_templates();
    let updated = updates_dir()
        .map(|d| template_files(&d))
        .unwrap_or_default();
    for name in names() {
        let description = match builtin.iter().find(|t| t.name == name) {
            Some(t) => format!(" — {}", t.description),
            None => String::new(),
        };
        let note = if updated.contains(&name) {
            " (updated)"
        } else {
            ""
        };
        output::info(&format!("  {name}{description}{note}"));
    }

    println!();
    output::info("Apply with: great template apply <name>");
    output::info("Update with: great template update");
    Ok(())
}

/// Names of the templates stored in a directory.
fn template_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|e| e == "toml"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .filter(|name| is_valid_name(name))
        .collect();
    names.sort();
    names
}

fn run_apply(name: &str) -> Result<()> {
    let Some(template) = content(name) else {
        output::error(&format!("Unknown template: {}", name));
        output::info("Available templates:");
        for name in names() {
            output::info(&format!("  {}", name));
        }
        return Ok(());
    };

    let config_path = Path::new("great.toml");
    if !config_path.exists() {
        write_atomic(config_path, template.as_bytes())?;
        output::success(&format!("Created great.toml from template '{}'", name));
        output::info("Run `great apply` to provision your environment.");
        return Ok(());
    }

    output::info("Existing great.toml found — merging template.");
    // Only a valid file can be merged into
    config::load(config_path.to_str())?;
    let existing = std::fs::read_to_string(config_path).context("failed to read great.toml")?;

    let (merged, added) = merge(&existing, &template)
        .with_context(|| format!("failed to merge template '{name}'"))?;
    if added.is_empty() {
        output::success(&format!(
            "great.toml already has everything in template '{name}'; nothing was changed"
        ));
        return Ok(());
    }

    let saved = backup(config_path)?;
    write_atomic(config_path, merged.as_bytes())?;
    output::success(&format!("Merged template '{}' into great.toml", name));
    output::info(&format!("Added: {}", added.join(", ")));
    output::info(&format!("The previous version is in {}", saved.display()));
    output::info("Run `great apply` to provision your environment.");
    Ok(())
}

/// Tables whose entries are merged one by one. In all others the existing
/// table is kept whole, since its values belong together.
const MERGED_BY_ENTRY: [&str; 4] = ["tools", "tools.cli", "agents", "mcp"];

/// Add what a template has and `existing` lacks, leaving everything already
/// there, including comments and unknown tables, as it is.
///
/// Returns the new text and the dotted names of the additions.
fn merge(existing: &str, template: &str) -> Result<(String, Vec<String>)> {
    let mut target: DocumentMut = existing.parse().context("great.toml is not valid TOML")?;
    let source: DocumentMut = template.parse().context("the template is not valid TOML")?;

    let mut added = Vec::new();
    merge_table(target.as_table_mut(), source.as_table(), "", &mut added)?;

    let text = target.to_string();
    check(&text).context("the merged configuration would be invalid")?;
    Ok((text, added))
}

fn merge_table(
    target: &mut dyn TableLike,
    source: &dyn TableLike,
    path: &str,
    added: &mut Vec<String>,
) -> Result<()> {
    for (key, item) in source.iter() {
        let name = if path.is_empty() {
            key.to_string()
        } else {
            format!("{path}.{key}")
        };
        match target.get_mut(key).filter(|i| !i.is_none()) {
            None => {
                target.insert(key, detached(item));
                added.push(name);
            }
            Some(current) if MERGED_BY_ENTRY.contains(&name.as_str()) => {
                let source = item
                    .as_table_like()
                    .with_context(|| format!("[{name}] in the template is not a table"))?;
                let current = current
                    .as_table_like_mut()
                    .with_context(|| format!("[{name}] in great.toml is not a table"))?;
                merge_table(current, source, &name, added)?;
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// A copy of an item without its position in the source document, so that new
/// tables follow the existing ones instead of being interleaved with them.
fn detached(item: &Item) -> Item {
    fn clear(item: &mut Item) {
        if let Item::Table(table) = item {
            table.set_position(isize::MAX as usize);
            for (_, child) in table.iter_mut() {
                clear(child);
            }
        }
    }
    let mut item = item.clone();
    clear(&mut item);
    item
}

/// Parse and validate a configuration.
fn check(text: &str) -> Result<()> {
    let config: GreatConfig = toml::from_str(text)?;
    for message in config.validate() {
        if let ConfigMessage::Error(e) = message {
            bail!("{e}");
        }
    }
    Ok(())
}

const TEMPLATES_URL: &str = "https://api.github.com/repos/superstruct/great.sh/contents/templates";

/// Fetch latest templates from the GitHub repository.
fn run_update() -> Result<()> {
    output::header("Updating templates");
    println!();

    let dir = updates_dir().context("could not determine template directory")?;
    let rt = tokio::runtime::Runtime::new().context("failed to create async runtime")?;
    let updated = rt.block_on(download_templates(TEMPLATES_URL, &dir))?;

    println!();
    output::info(&format!("{updated} templates are up to date"));
    Ok(())
}

/// Download every template listed at `url` into `dir`, returning how many.
///
/// A download that is not a valid configuration is rejected, so it can never
/// take the place of a working template.
async fn download_templates(url: &str, dir: &Path) -> Result<usize> {
    let client = reqwest::Client::builder()
        .user_agent("great-sh")
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .context("failed to create an HTTP client")?;

    let entries: Vec<serde_json::Value> = client
        .get(url)
        .header("Accept", "application/vnd.github.v3+json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .context("could not list templates on GitHub; the current ones stay in use")?
        .json()
        .await
        .context("failed to parse GitHub API response")?;

    let mut updated = 0;
    let mut failed = 0;
    for entry in &entries {
        let Some(name) = entry["name"].as_str().and_then(|n| n.strip_suffix(".toml")) else {
            continue;
        };
        match download_template(&client, name, &entry["download_url"], dir).await {
            Ok(()) => {
                output::success(&format!("  {name} — updated"));
                updated += 1;
            }
            Err(e) => {
                output::error(&format!("  {name} — {e:#}"));
                failed += 1;
            }
        }
    }
    if failed > 0 {
        bail!("{failed} templates could not be updated; the current ones stay in use");
    }
    if updated == 0 {
        bail!("no templates found; the current ones stay in use");
    }
    Ok(updated)
}

async fn download_template(
    client: &reqwest::Client,
    name: &str,
    url: &serde_json::Value,
    dir: &Path,
) -> Result<()> {
    if !is_valid_name(name) {
        bail!("not a valid template name");
    }
    let url = url.as_str().context("no download URL")?;
    let text = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .context("failed to download")?
        .text()
        .await
        .context("failed to download")?;
    check(&text).context("rejected, not a valid configuration for this version of great")?;
    std::fs::create_dir_all(dir).context("failed to create template directory")?;
    write_atomic(&dir.join(format!("{name}.toml")), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::schema::ExtraTool;
    use crate::platform::package_manager::Manager;
    use crate::platform::tools::{self, Available};

    fn merge_configs(existing: &str, template: &str) -> GreatConfig {
        toml::from_str(&merge(existing, template).unwrap().0).unwrap()
    }

    #[test]
    fn test_merge_both_empty() {
        let (text, added) = merge("", "").unwrap();
        assert_eq!(text, "");
        assert!(added.is_empty());
    }

    #[test]
    fn test_merge_existing_takes_precedence_project() {
        let result = merge_configs(
            "[project]\nname = \"existing\"\ndescription = \"existing desc\"",
            "[project]\nname = \"template\"\ndescription = \"template desc\"",
        );
        let proj = result.project.unwrap();
        assert_eq!(proj.name.as_deref(), Some("existing"));
        assert_eq!(proj.description.as_deref(), Some("existing desc"));
    }

    #[test]
    fn test_merge_template_fills_gap_project() {
        let result = merge_configs("", "[project]\nname = \"from-template\"");
        assert_eq!(
            result.project.unwrap().name.as_deref(),
            Some("from-template")
        );
    }

    #[test]
    fn test_merge_tools_runtimes_merged() {
        let result = merge_configs(
            "[tools]\nnode = \"20\"",
            "[tools]\nnode = \"22\"\npython = \"3.12\"",
        );
        let tools = result.tools.unwrap();
        assert_eq!(tools.runtimes["node"], "20");
        assert_eq!(tools.runtimes["python"], "3.12");
    }

    #[test]
    fn test_merge_tools_cli_merged() {
        let result = merge_configs(
            "[tools.cli]\nripgrep = \"14\"",
            "[tools.cli]\nripgrep = \"latest\"\nfd = \"latest\"",
        );
        let cli = result.tools.unwrap().cli.unwrap();
        assert_eq!(cli["ripgrep"].version(), "14");
        assert_eq!(cli["fd"].version(), "latest");
    }

    #[test]
    fn test_merge_tools_only_existing() {
        let result = merge_configs("[tools]\nnode = \"20\"", "");
        assert_eq!(result.tools.unwrap().runtimes["node"], "20");
    }

    #[test]
    fn test_merge_tools_only_template() {
        let result = merge_configs("", "[tools]\npython = \"3.12\"");
        assert_eq!(result.tools.unwrap().runtimes["python"], "3.12");
    }

    #[test]
    fn test_merge_agents_existing_wins() {
        let result = merge_configs(
            "[agents.claude]\nmodel = \"opus\"",
            "[agents.claude]\nprovider = \"anthropic\"\nmodel = \"sonnet\"",
        );
        assert_eq!(
            result.agents.unwrap()["claude"].model.as_deref(),
            Some("opus")
        );
    }

    #[test]
    fn test_merge_agents_template_fills_new_keys() {
        let result = merge_configs(
            "[agents.claude]\nprovider = \"anthropic\"",
            "[agents.gpt]\nprovider = \"openai\"\nmodel = \"some-model\"",
        );
        let agents = result.agents.unwrap();
        assert!(agents.contains_key("claude"));
        assert_eq!(agents["gpt"].model.as_deref(), Some("some-model"));
    }

    #[test]
    fn test_merge_mcp_existing_wins() {
        let result = merge_configs(
            "[mcp.fs]\ncommand = \"existing-cmd\"",
            "[mcp.fs]\ncommand = \"template-cmd\"\n[mcp.db]\ncommand = \"db-cmd\"",
        );
        let mcp = result.mcp.unwrap();
        assert_eq!(mcp["fs"].command.as_deref(), Some("existing-cmd"));
        assert_eq!(mcp["db"].command.as_deref(), Some("db-cmd"));
    }

    #[test]
    fn test_merge_secrets_existing_wins() {
        let result = merge_configs(
            "[secrets]\nprovider = \"1password\"\nrequired = [\"KEY_A\"]",
            "[secrets]\nprovider = \"env\"\nrequired = [\"KEY_B\"]",
        );
        let secrets = result.secrets.unwrap();
        assert_eq!(secrets.provider.as_deref(), Some("1password"));
        assert_eq!(secrets.required.unwrap(), ["KEY_A"]);
    }

    #[test]
    fn test_merge_platform_existing_wins() {
        let result = merge_configs(
            "[platform.macos]\nextra_tools = [\"coreutils\"]",
            "[platform.macos]\nextra_tools = [\"gnu-sed\"]",
        );
        assert_eq!(
            result.platform.unwrap().macos.unwrap().extra_tools.unwrap(),
            [ExtraTool::Name("coreutils".into())]
        );
    }

    #[test]
    fn merge_only_adds_to_the_text() {
        let existing = "# My project\n[project]\nname = \"p\" # short\n\n\
                        [custom] # not known to great\nx = 1\n\n\
                        [tools]\n# pinned for prod\nnode = \"20\"\n";
        let (text, added) = merge(
            existing,
            "[tools]\nnode = \"22\"\n\n[tools.cli]\ngh = \"latest\"\n\n\
             [agents.claude]\nprovider = \"anthropic\"\n",
        )
        .unwrap();
        assert!(text.starts_with(existing), "{text}");
        assert!(text.contains("[tools.cli]\ngh = \"latest\""), "{text}");
        assert_eq!(added, ["tools.cli", "agents"]);
    }

    #[test]
    fn merge_supports_inline_tables() {
        let result = merge_configs(
            "tools = { node = \"20\", cli = { jq = \"latest\" } }",
            "[tools]\npython = \"3.12\"\n[tools.cli]\ngh = \"latest\"",
        );
        let tools = result.tools.unwrap();
        assert_eq!(tools.runtimes.len(), 2);
        assert_eq!(tools.cli.unwrap().len(), 2);
    }

    #[test]
    fn updated_template_replaces_the_builtin_one() {
        let updates = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let read = |name: &str| find(name, Some(updates.path()), Some(user.path()));

        std::fs::write(user.path().join("ai-minimal.toml"), "# user").unwrap();
        std::fs::write(user.path().join("mine.toml"), "# mine").unwrap();
        // A user's file does not hide a built-in, as it may be an old download.
        assert!(read("ai-minimal").unwrap().contains("[project]"));
        assert_eq!(read("mine").unwrap(), "# mine");

        std::fs::write(updates.path().join("ai-minimal.toml"), "# updated").unwrap();
        assert_eq!(read("ai-minimal").unwrap(), "# updated");
        assert_eq!(read("../mine"), None);
    }

    /// Serve fixed bodies by path until the test ends.
    fn serve(bodies: impl Fn(&str, &str) -> Option<String> + Send + 'static) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let origin = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|l| !l.unwrap().is_empty()) {}
                let path = request.split(' ').nth(1).unwrap();
                let (status, body) = match bodies(&origin, path) {
                    Some(body) => ("200 OK", body),
                    None => ("404 Not Found", String::new()),
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        base
    }

    #[test]
    fn update_stores_valid_templates_and_rejects_others() {
        let base = serve(|origin, path| match path {
            "/list" => Some(format!(
                r#"[{{"name": "good.toml", "download_url": "{origin}/good"}},
                    {{"name": "bad.toml", "download_url": "{origin}/bad"}},
                    {{"name": "README.md", "download_url": "{origin}/readme"}}]"#
            )),
            "/good" => Some("[project]\nname = \"new\"\n".into()),
            "/bad" => Some("[mcp.x]\ntransport = \"http\"\n".into()),
            _ => None,
        });
        let dir = tempfile::tempdir().unwrap();
        let updates = dir.path().join("0.0.0");
        let runtime = tokio::runtime::Runtime::new().unwrap();

        let err = runtime
            .block_on(download_templates(&format!("{base}/list"), &updates))
            .unwrap_err();
        assert!(err.to_string().contains("1 templates"), "{err}");
        assert_eq!(template_files(&updates), ["good"]);

        let err = runtime
            .block_on(download_templates(&format!("{base}/missing"), &updates))
            .unwrap_err();
        assert!(err.to_string().contains("could not list"), "{err}");
    }

    #[test]
    fn builtin_templates_are_valid_and_can_be_provisioned() {
        // Typical machines: a Mac, and Ubuntu before anything is installed.
        // Node.js, declared by the templates that need npm, provides it.
        let mac = Available {
            brew: true,
            brew_installable: true,
            npm: true,
            apt: false,
            cargo: false,
            macos: true,
        };
        let ubuntu = Available {
            brew: false,
            apt: true,
            macos: false,
            ..mac
        };
        for template in builtin_templates() {
            let config: GreatConfig = toml::from_str(template.content).unwrap();
            assert!(
                config.validate().is_empty(),
                "{}: {:?}",
                template.name,
                config.validate()
            );
            let tools = config.tools.unwrap();
            for (name, tool) in tools.cli.iter().flatten() {
                for machine in [mac, ubuntu] {
                    let package = tools::resolve(name, tool, machine)
                        .unwrap_or_else(|e| panic!("{}: {e}", template.name));
                    if package.manager == Manager::Npm {
                        assert!(tools.runtimes.contains_key("node"), "{}", template.name);
                    }
                }
            }
            for extra in config
                .platform
                .iter()
                .filter_map(|p| p.macos.as_ref()?.extra_tools.as_ref())
                .flatten()
            {
                assert!(tools::resolve_extra(extra, mac).is_ok());
            }
        }
    }
}
