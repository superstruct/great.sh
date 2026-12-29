//! `${NAME}` references in configuration values.
//!
//! The syntax is the one Claude Code expands in `.mcp.json`: `${NAME}`, and
//! `${NAME:-default}` for a fallback used when the variable is not set.

use std::sync::OnceLock;

use regex::Regex;

/// A reference found in a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarRef {
    /// The variable's name.
    pub name: String,
    /// The fallback after `:-`, if there is one.
    pub default: Option<String>,
}

fn pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}").expect("valid regex")
    })
}

/// All references in `value`, in order of appearance.
pub fn find(value: &str) -> Vec<VarRef> {
    pattern()
        .captures_iter(value)
        .map(|c| VarRef {
            name: c[1].to_string(),
            default: c.get(2).map(|d| d.as_str().to_string()),
        })
        .collect()
}

/// Replace every reference using `lookup`, then its fallback.
///
/// Returns the names that had neither, so the caller can report them.
pub fn expand(
    value: &str,
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> Result<String, Vec<String>> {
    let mut missing = Vec::new();
    let expanded = pattern().replace_all(value, |c: &regex::Captures| {
        lookup(&c[1])
            .or_else(|| c.get(2).map(|d| d.as_str().to_string()))
            .unwrap_or_else(|| {
                missing.push(c[1].to_string());
                String::new()
            })
    });
    let expanded = expanded.into_owned();
    if missing.is_empty() {
        Ok(expanded)
    } else {
        Err(missing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(name: &str) -> Option<String> {
        match name {
            "A" => Some("alpha".into()),
            "B" => Some("beta".into()),
            _ => None,
        }
    }

    #[test]
    fn expands_values_and_fallbacks() {
        assert_eq!(expand("${A} and ${B}", lookup).unwrap(), "alpha and beta");
        assert_eq!(expand("${A:-x}/${NOPE:-y}", lookup).unwrap(), "alpha/y");
        assert_eq!(expand("plain $A {B}", lookup).unwrap(), "plain $A {B}");
        assert_eq!(expand("", lookup).unwrap(), "");
    }

    #[test]
    fn a_value_is_not_expanded_again() {
        let result = expand("${X}", |_| Some("${A}".into())).unwrap();
        assert_eq!(result, "${A}");
    }

    #[test]
    fn reports_missing_names() {
        assert_eq!(
            expand("${NOPE}:${A}:${GONE}", lookup).unwrap_err(),
            ["NOPE", "GONE"]
        );
    }

    #[test]
    fn finds_references_with_fallbacks() {
        let refs = find("https://${HOST:-example.com}/${path}");
        assert_eq!(refs[0].name, "HOST");
        assert_eq!(refs[0].default.as_deref(), Some("example.com"));
        assert_eq!(refs[1].name, "path");
        assert_eq!(refs[1].default, None);
    }
}
