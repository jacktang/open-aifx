//! Codex takes `--model` and one `-c key=<TOML value>` per setting.

use serde_json::Value;

use super::{Agent, CURRENT, Settings};
use crate::exit::{Code, Error};

pub(super) const AGENT: Agent = Agent {
    id: "codex",
    name: "Codex",
    aliases: &[],
    binary: "codex",
    binary_env: "AIFX_CODEX_BIN",
    capabilities: CURRENT,
    skills: ".agents/skills",
    home_env: None,
    render,
};

fn render(model: Option<&str>, settings: &Settings) -> Result<Vec<String>, Error> {
    let mut args = Vec::new();
    if let Some(model) = model {
        args.extend(["--model".to_string(), model.to_string()]);
    }
    for (path, value) in settings {
        let key = path
            .iter()
            .map(|part| bare_key(part))
            .collect::<Result<Vec<_>, _>>()?
            .join(".");
        args.extend(["-c".to_string(), format!("{key}={}", toml(value)?)]);
    }
    Ok(args)
}

fn invalid(message: String) -> Error {
    Error::new(Code::Config, format!("agents.codex.settings: {message}"))
}

/// Codex splits `-c` keys on dots, so a segment cannot need quoting.
fn bare_key(key: &str) -> Result<&str, Error> {
    let ok = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ok.then_some(key)
        .ok_or_else(|| invalid(format!("unsupported key `{}`", key.escape_default())))
}

fn toml(value: &Value) -> Result<String, Error> {
    Ok(match value {
        Value::Null => return Err(invalid("null has no TOML form".into())),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        // JSON string escapes are valid in TOML, except that DEL must be escaped too.
        Value::String(s) => Value::from(s.as_str())
            .to_string()
            .replace('\u{7f}', "\\u007F"),
        Value::Array(items) => {
            let items = items.iter().map(toml).collect::<Result<Vec<_>, _>>()?;
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) => {
            let pairs = map
                .iter()
                .map(|(k, v)| Ok(format!("{} = {}", bare_key(k)?, toml(v)?)))
                .collect::<Result<Vec<_>, Error>>()?;
            format!("{{{}}}", pairs.join(", "))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_toml_overrides() {
        let settings = [
            (vec!["approval_policy".into()], json!("on-request")),
            (
                vec!["sandbox_workspace_write".into(), "network_access".into()],
                json!(true),
            ),
            (vec!["list".into()], json!(["a\"b", 2, {"k": "v"}])),
        ];
        assert_eq!(
            render(Some("m"), &settings).unwrap(),
            [
                "--model",
                "m",
                "-c",
                r#"approval_policy="on-request""#,
                "-c",
                "sandbox_workspace_write.network_access=true",
                "-c",
                r#"list=["a\"b", 2, {k = "v"}]"#,
            ]
        );
        assert!(render(None, &[(vec!["a.b".into()], json!(1))]).is_err());
    }
}
