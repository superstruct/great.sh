use std::io::BufRead;
use std::process::Command;

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, Subcommand};

use crate::cli::output;
use crate::config::{self, GreatConfig};
use crate::vault::{self, prompt, Resolver, SecretProvider, SecretValue, Source};

/// Arguments for the `great vault` subcommand.
#[derive(ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: VaultCommand,
}

/// Available vault subcommands.
#[derive(Subcommand)]
pub enum VaultCommand {
    /// Check that the configured provider can be used
    Login,
    /// Show vault provider status
    Unlock,
    /// Store a secret in the configured provider
    Set {
        /// Secret key name
        key: String,
        /// Secret value. Prefer leaving it out: you are then prompted without
        /// echo, and the value stays out of shell history and process lists
        value: Option<String>,
    },
    /// Import credentials from a .env file or the environment
    Import {
        /// Path to a .env file, or "env" for the current environment
        path: String,
    },
    /// Run a command with the project's secrets in its environment
    ///
    /// Resolves secrets.required and every ${NAME} referenced in great.toml,
    /// and passes them to the command only. Example: great vault run -- claude
    Run {
        /// The command and its arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

/// Run the vault subcommand specified in `args`.
pub fn run(args: Args) -> Result<()> {
    match args.command {
        VaultCommand::Login => run_login(),
        VaultCommand::Unlock => run_unlock(),
        VaultCommand::Set { key, value } => run_set(&key, value),
        VaultCommand::Import { path } => run_import(&path),
        VaultCommand::Run { command } => run_command(&command),
    }
}

/// The project's config, or `None` outside a project.
fn project_config() -> Result<Option<GreatConfig>> {
    match config::discover_config() {
        Ok(path) => config::load(path.to_str()).map(Some),
        Err(_) => Ok(None),
    }
}

/// The project's provider, if `great` can store secrets in it.
fn writable_provider() -> Result<Box<dyn SecretProvider>> {
    let provider = vault::provider_for(project_config()?.as_ref())?;
    if !provider.is_writable() {
        bail!(
            "the '{}' provider is read-only for great -- set provider = \"keychain\" under \
             [secrets] in great.toml, or add the secret to '{}' yourself",
            provider.name(),
            provider.name()
        );
    }
    Ok(provider)
}

/// Verify the configured provider: a round trip where `great` can write, and a
/// lookup where it can only read.
fn run_login() -> Result<()> {
    output::header("Vault login");
    println!();

    let provider = vault::provider_for(project_config()?.as_ref())?;
    const TEST_KEY: &str = "__great_sh_login_test";

    if provider.name() == "env" {
        bail!(
            "the 'env' provider has nothing to log in to and cannot store secrets -- \
             set provider = \"keychain\", \"1password\" or \"bitwarden\" under [secrets] in great.toml"
        );
    }
    output::info(&format!("Testing {} provider...", provider.name()));
    if provider.is_writable() {
        // Storing includes reading the value back.
        provider.set(TEST_KEY, &SecretValue::new("ok"))?;
        output::success(&format!(
            "Vault access verified via {} — secrets can be stored and retrieved.",
            provider.name()
        ));
    } else {
        provider.get(TEST_KEY)?;
        output::success(&format!(
            "Vault access verified via {} — secrets can be read. Add new ones in {} itself.",
            provider.name(),
            provider.name()
        ));
    }
    Ok(())
}

/// Show which providers are installed and which one this project uses.
fn run_unlock() -> Result<()> {
    output::header("Vault status");
    println!();

    let current = vault::provider_for(project_config()?.as_ref())?;
    for provider in vault::PROVIDER_NAMES
        .iter()
        .filter_map(|name| vault::get_provider(name))
    {
        let used = if provider.name() == current.name() {
            " (used here)"
        } else {
            ""
        };
        if provider.is_available() {
            output::success(&format!("  {} — installed{}", provider.name(), used));
        } else {
            output::warning(&format!("  {} — not installed{}", provider.name(), used));
        }
    }
    output::info("Check access with: great vault login");
    Ok(())
}

fn run_set(key: &str, value: Option<String>) -> Result<()> {
    output::header(&format!("Setting secret: {}", key));

    // Before asking for a value there is nowhere to put.
    let provider = writable_provider()?;

    let value = match value {
        Some(value) => {
            output::warning(
                "The value was given on the command line, where shell history and other \
                 processes can see it. Leave it out to be prompted instead.",
            );
            SecretValue::new(value)
        }
        None => prompt::read_secret(&format!("Value for {key} (hidden)"))?,
    };
    if value.expose().is_empty() {
        bail!("secret value cannot be empty; nothing was stored");
    }

    provider
        .set(key, &value)
        .with_context(|| format!("'{key}' was not stored"))?;
    output::success(&format!("Secret '{}' stored via {}", key, provider.name()));
    Ok(())
}

/// Resolve the project's secrets and run a command with them.
fn run_command(command: &[String]) -> Result<()> {
    let path = config::discover_config()
        .context("great vault run needs a great.toml declaring the project's secrets")?;
    let cfg = config::load(path.to_str())?;

    let mut resolver = Resolver::for_config(Some(&cfg))?;
    let mut secrets: Vec<(String, SecretValue)> = Vec::new();
    let mut missing = Vec::new();
    for name in cfg.declared_secrets() {
        match resolver.get(&name)? {
            Some((value, Source::Provider(_))) => secrets.push((name, value)),
            // Already in the environment the command inherits.
            Some((_, Source::Environment)) => {}
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        bail!(
            "{} not set in the '{}' provider or the environment: {} -- \
             store with: great vault set <NAME>",
            if missing.len() == 1 {
                "1 secret is"
            } else {
                "some secrets are"
            },
            resolver.provider_name(),
            missing.join(", ")
        );
    }
    for name in cfg.optional_secrets() {
        if let Some((value, Source::Provider(_))) = resolver.get(&name)? {
            secrets.push((name, value));
        }
    }

    let (program, args) = command.split_first().context("no command given")?;
    let mut child = Command::new(program);
    child.args(args);
    for (name, value) in &secrets {
        child.env(name, value.expose());
    }
    replace_process(child, program)
}

/// Become the command, so its exit code and signals are its own.
#[cfg(unix)]
fn replace_process(mut command: Command, program: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let error = command.exec();
    exit_not_started(program, &error)
}

#[cfg(not(unix))]
fn replace_process(mut command: Command, program: &str) -> Result<()> {
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => exit_not_started(program, &error),
    }
}

/// Report a command that could not be started, with the shell's exit codes.
fn exit_not_started(program: &str, error: &std::io::Error) -> Result<()> {
    output::error(&format!("could not run '{program}': {error}"));
    let code = if error.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    };
    std::process::exit(code);
}

/// Import secrets from a .env file or the environment.
fn run_import(path: &str) -> Result<()> {
    if path == "env" {
        return import_from_environment();
    }
    if vault::get_provider(path).is_some() {
        bail!(
            "'{path}' cannot be listed -- export the secrets to a .env file and run: \
             great vault import path/to/secrets.env"
        );
    }
    import_from_dotenv(path)
}

/// Find likely credentials in the environment and store them.
fn import_from_environment() -> Result<()> {
    output::header("Importing from environment");
    println!();

    const MARKERS: [&str; 4] = ["KEY", "TOKEN", "SECRET", "PASSWORD"];
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| MARKERS.iter().any(|m| name.contains(m)))
        .collect();
    names.sort();

    if names.is_empty() {
        output::warning("No secret-like environment variables found.");
        output::info("Looking for variables containing KEY, TOKEN, SECRET, or PASSWORD.");
        return Ok(());
    }
    output::info(&format!("Found {} secret-like variables:", names.len()));

    let entries = names
        .into_iter()
        .filter_map(|name| vault::env_value(&name).map(|value| (name, value)))
        .collect();
    store_all(entries)
}

/// Parse a .env file and store each key-value pair.
fn import_from_dotenv(path: &str) -> Result<()> {
    output::header(&format!("Importing from {}", path));
    println!();

    let file = std::fs::File::open(path).context(format!("failed to open {}", path))?;
    let mut entries = Vec::new();
    for (index, line) in std::io::BufReader::new(file).lines().enumerate() {
        let line = line.context("failed to read line")?;
        let trimmed = line.trim();

        // Skip empty lines and comments
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Strip optional 'export ' prefix
        let trimmed = trimmed.strip_prefix("export ").unwrap_or(trimmed);

        let parsed = trimmed
            .split_once('=')
            .map(|(key, value)| (key.trim(), dotenv_value(value)));
        match parsed {
            Some((key, value)) if !key.is_empty() && !value.is_empty() => {
                entries.push((key.to_string(), SecretValue::new(value)));
            }
            // The line is not shown, as it may hold a secret.
            _ => output::warning(&format!("  line {} — skipped, no value", index + 1)),
        }
    }
    store_all(entries)
}

/// The value in a .env line, without its quotes and trailing comment.
///
/// As in other .env readers, `#` starts a comment after whitespace, but not
/// inside quotes or in the middle of a value.
fn dotenv_value(raw: &str) -> &str {
    let value = raw.trim();
    for quote in ['"', '\''] {
        if let Some((inner, rest)) = value
            .strip_prefix(quote)
            .and_then(|quoted| quoted.split_once(quote))
        {
            let rest = rest.trim_start();
            if rest.is_empty() || rest.starts_with('#') {
                return inner;
            }
        }
    }
    if value.starts_with('#') {
        return "";
    }
    let comment = value
        .match_indices('#')
        .find(|(i, _)| value[..*i].ends_with(char::is_whitespace));
    match comment {
        Some((i, _)) => value[..i].trim_end(),
        None => value,
    }
}

/// Store secrets one by one, failing if any could not be stored.
fn store_all(entries: Vec<(String, SecretValue)>) -> Result<()> {
    let provider = writable_provider()?;
    let total = entries.len();
    let mut failed = 0;
    for (key, value) in entries {
        match provider.set(&key, &value) {
            Ok(()) => output::success(&format!("  {} — imported to {}", key, provider.name())),
            Err(e) => {
                output::error(&format!("  {} — failed: {}", key, e));
                failed += 1;
            }
        }
    }
    println!();
    if failed > 0 {
        bail!("{failed} of {total} secrets were not stored");
    }
    output::info(&format!(
        "Imported {} secrets to {}.",
        total,
        provider.name()
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::dotenv_value;

    #[test]
    fn dotenv_values_drop_quotes_and_comments() {
        for (raw, expected) in [
            ("abc", "abc"),
            ("  abc  # note", "abc"),
            ("abc\t# note", "abc"),
            ("pa#ss", "pa#ss"),
            ("p# x #y", "p# x"),
            ("\"a # b\"", "a # b"),
            ("\"a\" # note", "a"),
            ("'a \"b\"' # note", "a \"b\""),
            ("# only a comment", ""),
            ("\"unclosed", "\"unclosed"),
            ("\"a\"b", "\"a\"b"),
            ("", ""),
        ] {
            assert_eq!(dotenv_value(raw), expected, "{raw:?}");
        }
    }
}
