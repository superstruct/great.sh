//! Reading and storing project secrets through the configured provider.
//!
//! A lookup has three distinct outcomes: found, absent, and "the provider
//! could not answer" ([`ProviderError`]). Keeping the last one separate is
//! what lets a locked vault be reported as locked rather than as an unset
//! secret.

pub mod prompt;

use std::fmt;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use crate::config::GreatConfig;
use crate::platform::command_exists;
use crate::platform::sigpipe::IgnoreSigpipe;

/// A secret's value. It cannot be printed by accident: there is no `Display`,
/// and `Debug` hides the contents.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(String);

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself. Never log it or put it in a command line.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(..)")
    }
}

/// A provider could not answer, as opposed to answering "no such secret".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    provider: &'static str,
    problem: String,
    action: String,
}

impl ProviderError {
    fn new(provider: &'static str, problem: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            provider,
            problem: problem.into(),
            action: action.into(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} -- {}", self.provider, self.problem, self.action)
    }
}

impl std::error::Error for ProviderError {}

type ProviderResult<T> = Result<T, ProviderError>;

/// Somewhere secrets are kept.
pub trait SecretProvider {
    /// Name of this provider, as used in `secrets.provider`.
    fn name(&self) -> &'static str;

    /// Whether the provider's tooling is installed.
    fn is_available(&self) -> bool;

    /// Whether `great` can store secrets in it.
    fn is_writable(&self) -> bool;

    /// Look up a secret: `Ok(None)` means the provider has no such secret.
    fn get(&self, key: &str) -> ProviderResult<Option<SecretValue>>;

    /// Store a secret.
    fn set(&self, key: &str, value: &SecretValue) -> ProviderResult<()>;
}

/// Run a provider's CLI with no terminal input, capturing its output.
///
/// `input` is written to its standard input; secrets travel that way because
/// command-line arguments are visible to every process on the machine.
fn run_cli(
    provider: &'static str,
    program: &str,
    args: &[&str],
    input: Option<&str>,
    install_hint: &str,
) -> ProviderResult<Output> {
    if !command_exists(program) {
        return Err(ProviderError::new(
            provider,
            format!("the '{program}' command is not installed"),
            install_hint,
        ));
    }
    let failed = |e: std::io::Error| {
        ProviderError::new(
            provider,
            format!("could not run '{program}': {e}"),
            format!("check that '{program}' works in this shell"),
        )
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        // A CLI that exits early closes the pipe; its exit status and stderr
        // then explain why, so a write error here is not reported itself.
        let _guard = IgnoreSigpipe::new();
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output().map_err(failed)
}

/// The first meaningful line a CLI wrote to stderr.
fn first_error_line(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("exited with {}", output.status))
}

/// Standard output without the line ending the CLI added.
fn value_from_stdout(output: &Output) -> SecretValue {
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    SecretValue::new(text.strip_suffix('\r').unwrap_or(text))
}

// -------------------------------------------------------------------
// Environment variables
// -------------------------------------------------------------------

/// Reads secrets from environment variables. Always available, read-only.
pub struct EnvProvider;

/// A variable's value; unset and empty both count as absent.
pub fn env_value(key: &str) -> Option<SecretValue> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.is_empty())
        .map(SecretValue)
}

impl SecretProvider for EnvProvider {
    fn name(&self) -> &'static str {
        "env"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn is_writable(&self) -> bool {
        false
    }

    fn get(&self, key: &str) -> ProviderResult<Option<SecretValue>> {
        Ok(env_value(key))
    }

    fn set(&self, key: &str, _value: &SecretValue) -> ProviderResult<()> {
        Err(ProviderError::new(
            self.name(),
            "environment variables cannot be stored",
            format!(
                "export {key} in your shell, or set provider = \"keychain\" \
                 under [secrets] in great.toml"
            ),
        ))
    }
}

// -------------------------------------------------------------------
// 1Password
// -------------------------------------------------------------------

/// Reads secrets from 1Password via the `op` CLI.
///
/// A key given as `op://vault/item/field` is read as is; otherwise it names an
/// item, whose password (or API credential) field holds the secret.
pub struct OnePasswordProvider;

impl OnePasswordProvider {
    fn op(&self, args: &[&str]) -> ProviderResult<Output> {
        run_cli(
            self.name(),
            "op",
            args,
            None,
            "install it from https://developer.1password.com/docs/cli/get-started/",
        )
    }

    /// Tell "no such item" from everything else that makes `op` fail.
    fn explain_failure(&self, output: &Output) -> ProviderResult<Option<SecretValue>> {
        let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
        if stderr.contains("isn't an item") {
            return Ok(None);
        }
        let not_signed_in = [
            "not currently signed in",
            "not signed in",
            "no accounts configured",
            "session expired",
            "no account found",
        ];
        if not_signed_in.iter().any(|m| stderr.contains(m)) {
            return Err(ProviderError::new(
                self.name(),
                "not signed in",
                "run: eval $(op signin)",
            ));
        }
        Err(ProviderError::new(
            self.name(),
            first_error_line(output),
            "check with: op whoami",
        ))
    }
}

/// The secret held by an item in `op item get --format json` output.
fn one_password_field(item: &serde_json::Value) -> Option<SecretValue> {
    let fields = item.get("fields")?.as_array()?;
    let value = |matches: &dyn Fn(&serde_json::Value) -> bool| {
        fields
            .iter()
            .filter(|f| matches(f))
            .find_map(|f| f.get("value")?.as_str())
            .filter(|v| !v.is_empty())
            .map(SecretValue::new)
    };
    value(&|f| f["purpose"] == "PASSWORD")
        .or_else(|| value(&|f| f["id"] == "credential"))
        .or_else(|| value(&|f| f["id"] == "password"))
}

impl SecretProvider for OnePasswordProvider {
    fn name(&self) -> &'static str {
        "1password"
    }

    fn is_available(&self) -> bool {
        command_exists("op")
    }

    fn is_writable(&self) -> bool {
        false
    }

    fn get(&self, key: &str) -> ProviderResult<Option<SecretValue>> {
        if key.starts_with("op://") {
            let output = self.op(&["read", key])?;
            if !output.status.success() {
                return self.explain_failure(&output);
            }
            return Ok(Some(value_from_stdout(&output)));
        }

        let output = self.op(&["item", "get", key, "--format", "json"])?;
        if !output.status.success() {
            return self.explain_failure(&output);
        }
        let item: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|_| {
            ProviderError::new(self.name(), "op returned invalid JSON", "update the op CLI")
        })?;
        match one_password_field(&item) {
            Some(value) => Ok(Some(value)),
            None => Err(ProviderError::new(
                self.name(),
                format!("item '{key}' has no password or credential value"),
                "store the secret in the item's password field",
            )),
        }
    }

    fn set(&self, key: &str, _value: &SecretValue) -> ProviderResult<()> {
        Err(ProviderError::new(
            self.name(),
            "great cannot write to 1Password",
            format!(
                "create an item named {key} in 1Password and put the secret in its password field"
            ),
        ))
    }
}

// -------------------------------------------------------------------
// Bitwarden
// -------------------------------------------------------------------

/// Reads secrets from Bitwarden via the `bw` CLI: the login password of the
/// item whose name is exactly the key.
pub struct BitwardenProvider;

impl BitwardenProvider {
    fn ambiguous(&self, key: &str) -> ProviderError {
        ProviderError::new(
            self.name(),
            format!("several items are named '{key}'"),
            "rename or remove the duplicates",
        )
    }
}

impl SecretProvider for BitwardenProvider {
    fn name(&self) -> &'static str {
        "bitwarden"
    }

    fn is_available(&self) -> bool {
        command_exists("bw")
    }

    fn is_writable(&self) -> bool {
        false
    }

    fn get(&self, key: &str) -> ProviderResult<Option<SecretValue>> {
        // `bw get password` matches loosely and would return the secret of an
        // item merely containing the key, so search and compare names here.
        let output = run_cli(
            self.name(),
            "bw",
            &["--nointeraction", "list", "items", "--search", key],
            None,
            "install it with: npm install -g @bitwarden/cli",
        )?;
        if !output.status.success() {
            let line = first_error_line(&output);
            let lower = line.to_lowercase();
            return Err(if lower.contains("not logged in") {
                ProviderError::new(self.name(), "not logged in", "run: bw login")
            } else if lower.contains("locked") {
                ProviderError::new(
                    self.name(),
                    "the vault is locked",
                    "run: export BW_SESSION=\"$(bw unlock --raw)\"",
                )
            } else {
                ProviderError::new(self.name(), line, "check with: bw status")
            });
        }

        let items: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).map_err(|_| {
                ProviderError::new(self.name(), "bw returned invalid JSON", "update the bw CLI")
            })?;
        let mut matching = items.iter().filter(|i| i["name"] == key);
        let Some(item) = matching.next() else {
            return Ok(None);
        };
        if matching.next().is_some() {
            return Err(self.ambiguous(key));
        }
        match item["login"]["password"].as_str().filter(|p| !p.is_empty()) {
            Some(password) => Ok(Some(SecretValue::new(password))),
            None => Err(ProviderError::new(
                self.name(),
                format!("item '{key}' has no login password"),
                "store the secret as the password of a login item",
            )),
        }
    }

    fn set(&self, key: &str, _value: &SecretValue) -> ProviderResult<()> {
        Err(ProviderError::new(
            self.name(),
            "great cannot write to Bitwarden",
            format!("create a login item named {key} in Bitwarden with the secret as its password"),
        ))
    }
}

// -------------------------------------------------------------------
// System keychain (macOS Keychain / Linux Secret Service)
// -------------------------------------------------------------------

/// Stores secrets in the OS keychain through macOS `security` or Linux
/// `secret-tool`.
pub struct KeychainProvider;

const KEYCHAIN_PROGRAM: &str = if cfg!(target_os = "macos") {
    "security"
} else {
    "secret-tool"
};
const KEYCHAIN_INSTALL: &str = if cfg!(target_os = "macos") {
    "it is part of macOS; check that /usr/bin is on PATH"
} else {
    "install it, e.g. with: sudo apt install libsecret-tools"
};
/// `security` exits with the low byte of errSecItemNotFound (-25300).
const MACOS_ITEM_NOT_FOUND: i32 = 44;

impl KeychainProvider {
    fn cli(&self, args: &[&str], input: Option<&str>) -> ProviderResult<Output> {
        run_cli(self.name(), KEYCHAIN_PROGRAM, args, input, KEYCHAIN_INSTALL)
    }

    fn unavailable(&self, output: &Output) -> ProviderError {
        ProviderError::new(
            self.name(),
            first_error_line(output),
            if cfg!(target_os = "macos") {
                "unlock it with: security unlock-keychain"
            } else {
                "check that a keyring service (e.g. gnome-keyring) is running and unlocked"
            },
        )
    }
}

/// Quote a word for the command language `security -i` reads.
fn quote_for_security(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('"');
    for c in word.chars() {
        if matches!(c, '\\' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

impl SecretProvider for KeychainProvider {
    fn name(&self) -> &'static str {
        "keychain"
    }

    fn is_available(&self) -> bool {
        command_exists(KEYCHAIN_PROGRAM)
    }

    fn is_writable(&self) -> bool {
        true
    }

    fn get(&self, key: &str) -> ProviderResult<Option<SecretValue>> {
        let output = if cfg!(target_os = "macos") {
            self.cli(
                &["find-generic-password", "-s", "great-sh", "-a", key, "-w"],
                None,
            )?
        } else {
            self.cli(&["lookup", "application", "great-sh", "key", key], None)?
        };
        if output.status.success() {
            return Ok(Some(value_from_stdout(&output)));
        }
        let absent = if cfg!(target_os = "macos") {
            output.status.code() == Some(MACOS_ITEM_NOT_FOUND)
        } else {
            // secret-tool exits 1 either way, but is silent when nothing matched.
            output.status.code() == Some(1) && output.stderr.iter().all(u8::is_ascii_whitespace)
        };
        if absent {
            Ok(None)
        } else {
            Err(self.unavailable(&output))
        }
    }

    fn set(&self, key: &str, value: &SecretValue) -> ProviderResult<()> {
        let output = if cfg!(target_os = "macos") {
            if key.contains(['\n', '\r']) || value.expose().contains(['\n', '\r']) {
                return Err(ProviderError::new(
                    self.name(),
                    "multi-line secrets are not supported",
                    "encode the value, for example with base64",
                ));
            }
            // `security -i` reads commands from stdin, keeping the secret out
            // of the process list.
            let command = format!(
                "add-generic-password -s great-sh -a {} -w {} -U\n",
                quote_for_security(key),
                quote_for_security(value.expose())
            );
            self.cli(&["-i"], Some(&command))?
        } else {
            let label = format!("great-sh: {key}");
            self.cli(
                &[
                    "store",
                    "--label",
                    &label,
                    "application",
                    "great-sh",
                    "key",
                    key,
                ],
                Some(value.expose()),
            )?
        };
        if !output.status.success() {
            return Err(self.unavailable(&output));
        }

        // Neither tool reports every failure through its exit status, so read
        // the secret back before claiming it was stored.
        if self.get(key)?.as_ref() == Some(value) {
            Ok(())
        } else {
            Err(ProviderError::new(
                self.name(),
                format!("'{key}' could not be read back after storing it"),
                "check that the keychain is unlocked and try again",
            ))
        }
    }
}

// -------------------------------------------------------------------
// Choosing a provider
// -------------------------------------------------------------------

/// Names accepted for `secrets.provider`.
pub const PROVIDER_NAMES: [&str; 4] = ["env", "1password", "bitwarden", "keychain"];

/// Get a provider by the name used in `secrets.provider`.
pub fn get_provider(name: &str) -> Option<Box<dyn SecretProvider>> {
    match name {
        "env" => Some(Box::new(EnvProvider)),
        "1password" => Some(Box::new(OnePasswordProvider)),
        "bitwarden" => Some(Box::new(BitwardenProvider)),
        "keychain" => Some(Box::new(KeychainProvider)),
        _ => None,
    }
}

/// The provider a project uses: the configured one, or the system keychain
/// (falling back to the environment where there is none).
pub fn provider_for(config: Option<&GreatConfig>) -> anyhow::Result<Box<dyn SecretProvider>> {
    let configured = config
        .and_then(|c| c.secrets.as_ref())
        .and_then(|s| s.provider.as_deref());
    match configured {
        Some(name) => get_provider(name).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown secrets provider '{name}' in great.toml -- use one of: {}",
                PROVIDER_NAMES.join(", ")
            )
        }),
        None if KeychainProvider.is_available() => Ok(Box::new(KeychainProvider)),
        None => Ok(Box::new(EnvProvider)),
    }
}

/// Where a secret was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The configured provider.
    Provider(&'static str),
    /// The environment, because the provider does not have it.
    Environment,
}

/// Looks up secrets for one command.
///
/// The configured provider is asked first; a variable already set in the
/// environment is used for secrets the provider does not have. Once the
/// provider fails, the same error is returned for every further lookup, so a
/// locked vault costs one attempt.
pub struct Resolver {
    provider: Box<dyn SecretProvider>,
    failure: Option<ProviderError>,
}

impl Resolver {
    pub fn new(provider: Box<dyn SecretProvider>) -> Self {
        Self {
            provider,
            failure: None,
        }
    }

    pub fn for_config(config: Option<&GreatConfig>) -> anyhow::Result<Self> {
        Ok(Self::new(provider_for(config)?))
    }

    pub fn provider_name(&self) -> &'static str {
        self.provider.name()
    }

    /// Look up a secret and where it came from.
    pub fn get(&mut self, key: &str) -> ProviderResult<Option<(SecretValue, Source)>> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        match self.provider.get(key) {
            Ok(Some(value)) => Ok(Some((value, Source::Provider(self.provider.name())))),
            Ok(None) => Ok(env_value(key).map(|value| (value, Source::Environment))),
            Err(e) => {
                self.failure = Some(e.clone());
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A provider with a fixed answer.
    struct Fixed(ProviderResult<Option<SecretValue>>);

    impl SecretProvider for Fixed {
        fn name(&self) -> &'static str {
            "fixed"
        }
        fn is_available(&self) -> bool {
            true
        }
        fn is_writable(&self) -> bool {
            false
        }
        fn get(&self, _key: &str) -> ProviderResult<Option<SecretValue>> {
            self.0.clone()
        }
        fn set(&self, _key: &str, _value: &SecretValue) -> ProviderResult<()> {
            Err(ProviderError::new("fixed", "read-only", "do not write"))
        }
    }

    #[test]
    fn env_provider_reads_variables_and_treats_empty_as_absent() {
        std::env::set_var("GREAT_TEST_VAULT_SET", "v");
        std::env::set_var("GREAT_TEST_VAULT_EMPTY", "");
        assert_eq!(
            EnvProvider.get("GREAT_TEST_VAULT_SET").unwrap(),
            Some(SecretValue::new("v"))
        );
        assert_eq!(EnvProvider.get("GREAT_TEST_VAULT_EMPTY").unwrap(), None);
        assert_eq!(EnvProvider.get("GREAT_TEST_VAULT_UNSET_XYZ").unwrap(), None);
        std::env::remove_var("GREAT_TEST_VAULT_SET");
        std::env::remove_var("GREAT_TEST_VAULT_EMPTY");
    }

    #[test]
    fn env_provider_set_returns_error() {
        let err = EnvProvider
            .set("FOO", &SecretValue::new("bar"))
            .unwrap_err();
        assert!(err.to_string().contains("export FOO"), "{err}");
        assert!(!err.to_string().contains("bar"), "{err}");
    }

    #[test]
    fn debug_output_hides_the_value() {
        assert!(!format!("{:?}", SecretValue::new("hunter2")).contains("hunter2"));
    }

    #[test]
    fn every_provider_name_resolves() {
        for name in PROVIDER_NAMES {
            assert_eq!(get_provider(name).unwrap().name(), name);
        }
        assert!(get_provider("nonexistent").is_none());
        assert!(get_provider("").is_none());
    }

    #[test]
    fn configured_provider_is_used_and_unknown_names_are_errors() {
        let config: GreatConfig = toml::from_str("[secrets]\nprovider = \"bitwarden\"").unwrap();
        assert_eq!(provider_for(Some(&config)).unwrap().name(), "bitwarden");
        let config: GreatConfig = toml::from_str("[secrets]\nprovider = \"typo\"").unwrap();
        assert!(provider_for(Some(&config)).is_err());
    }

    #[test]
    fn resolver_falls_back_to_the_environment_only_when_absent() {
        std::env::set_var("GREAT_TEST_RESOLVER_A", "from-env");

        let mut absent = Resolver::new(Box::new(Fixed(Ok(None))));
        assert_eq!(
            absent.get("GREAT_TEST_RESOLVER_A").unwrap(),
            Some((SecretValue::new("from-env"), Source::Environment))
        );

        let mut found = Resolver::new(Box::new(Fixed(Ok(Some(SecretValue::new("stored"))))));
        assert_eq!(
            found.get("GREAT_TEST_RESOLVER_A").unwrap(),
            Some((SecretValue::new("stored"), Source::Provider("fixed")))
        );

        let locked = ProviderError::new("fixed", "locked", "unlock it");
        let mut broken = Resolver::new(Box::new(Fixed(Err(locked.clone()))));
        assert_eq!(broken.get("GREAT_TEST_RESOLVER_A").unwrap_err(), locked);

        std::env::remove_var("GREAT_TEST_RESOLVER_A");
    }

    #[test]
    fn one_password_prefers_the_password_field() {
        let item = serde_json::json!({"fields": [
            {"id": "username", "purpose": "USERNAME", "value": "me"},
            {"id": "notesPlain", "purpose": "NOTES", "value": "n"},
            {"id": "password", "purpose": "PASSWORD", "value": "pw"},
        ]});
        assert_eq!(one_password_field(&item), Some(SecretValue::new("pw")));
        let api = serde_json::json!({"fields": [
            {"id": "username", "value": "me"},
            {"id": "credential", "type": "CONCEALED", "value": "tok"},
        ]});
        assert_eq!(one_password_field(&api), Some(SecretValue::new("tok")));
        assert_eq!(one_password_field(&serde_json::json!({"fields": []})), None);
    }

    #[test]
    fn security_quoting_escapes_quotes_and_backslashes() {
        assert_eq!(quote_for_security(r#"a"b\c d"#), r#""a\"b\\c d""#);
    }
}
