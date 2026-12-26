//! Credentials are referred to, never stored: `${VAR}` or `${keychain:NAME}`.

use std::process::{Command, Stdio};

use super::auth;
use crate::exit::Error;

/// Whether a header or variable of this name usually holds a credential.
pub fn is_sensitive(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "authorization",
        "token",
        "secret",
        "password",
        "apikey",
        "api_key",
        "api-key",
        "cookie",
    ]
    .iter()
    .any(|word| name.contains(word))
}

/// Replaces references. Errors name the reference, never a value.
pub fn expand(template: &str) -> Result<String, Error> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        let (before, after) = rest.split_at(start);
        out.push_str(before);
        let end = after
            .find('}')
            .ok_or_else(|| auth("unterminated `${` in a configured value"))?;
        let reference = &after[2..end];
        out.push_str(&match reference.strip_prefix("keychain:") {
            Some(name) => keychain(name)?,
            None => std::env::var(reference)
                .map_err(|_| auth(format!("environment variable {reference} is not set")))?,
        });
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Reads the macOS keychain, or the Secret Service on Linux, under service `aifx`.
fn keychain(name: &str) -> Result<String, Error> {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        (
            "security",
            vec!["find-generic-password", "-s", "aifx", "-a", name, "-w"],
        )
    } else {
        (
            "secret-tool",
            vec!["lookup", "service", "aifx", "account", name],
        )
    };
    let out = Command::new(program)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| auth(format!("cannot run {program}: {e}")))?;
    let value = String::from_utf8_lossy(&out.stdout)
        .trim_end_matches(['\n', '\r'])
        .to_string();
    if !out.status.success() || value.is_empty() {
        return Err(auth(format!(
            "no keychain entry `{name}` for service `aifx`"
        )));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_references() {
        // SAFETY of the value: HOME is read, never written, by the tests.
        let home = std::env::var("HOME").unwrap();
        assert_eq!(expand("a ${HOME} b").unwrap(), format!("a {home} b"));
        assert_eq!(expand("plain $x").unwrap(), "plain $x");
        assert!(expand("${AIFX_SURELY_UNSET}").is_err());
        assert!(expand("${open").is_err());
        assert!(is_sensitive("X-Api-Key") && is_sensitive("GITHUB_TOKEN"));
        assert!(!is_sensitive("Accept"));
    }
}
