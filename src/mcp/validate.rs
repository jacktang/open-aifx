//! Arguments are checked against the tool's schema before anything is sent.

use serde_json::{Map, Value};

use super::client::Tool;
use crate::exit::{Code, Error};

fn usage(message: impl Into<String>) -> Error {
    Error::new(Code::Usage, message)
}

/// Combines a JSON object with `key=value` pairs. A value is text if the schema says the
/// property is a string; otherwise it is read as JSON where possible.
pub fn build_arguments(tool: &Tool, json: Option<&str>, pairs: &[String]) -> Result<Value, Error> {
    let mut arguments = match json {
        // The text itself is not repeated in errors: it may hold secrets.
        Some(text) => serde_json::from_str::<Map<String, Value>>(text).map_err(|e| {
            usage(format!(
                "arguments must be a JSON object: line {}, column {}",
                e.line(),
                e.column()
            ))
        })?,
        None => Map::new(),
    };
    for pair in pairs {
        let (key, raw) = pair
            .split_once('=')
            .ok_or_else(|| usage("--arg takes key=value"))?;
        let kind = &tool.input_schema["properties"][key]["type"];
        let value = match serde_json::from_str(raw) {
            Ok(value) if kind != "string" => value,
            _ => Value::from(raw),
        };
        arguments.insert(key.to_string(), value);
    }
    Ok(arguments.into())
}

/// Returns a warning if the schema cannot be used. Problems are described without values.
pub fn validate(tool: &Tool, arguments: &Value) -> Result<Option<String>, Error> {
    if !tool.input_schema.is_object() {
        return Ok(Some(
            "the tool publishes no input schema; arguments are not checked".into(),
        ));
    }
    let validator = match jsonschema::validator_for(&tool.input_schema) {
        Ok(validator) => validator,
        Err(_) => {
            return Ok(Some(
                "the tool's input schema cannot be read; arguments are not checked".into(),
            ));
        }
    };
    let problems: Vec<String> = validator
        .iter_errors(arguments)
        .take(5)
        .map(|e| {
            let at = e.instance_path().to_string();
            let at = if at.is_empty() {
                "arguments".to_string()
            } else {
                at
            };
            let rule = e.schema_path().to_string();
            match e.kind() {
                jsonschema::error::ValidationErrorKind::Required { property } => {
                    format!("{at}: missing {property}")
                }
                _ => format!("{at}: does not satisfy {rule}"),
            }
        })
        .collect();
    if problems.is_empty() {
        Ok(None)
    } else {
        Err(usage(format!("invalid arguments: {}", problems.join("; "))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool() -> Tool {
        Tool {
            name: "t".into(),
            description: String::new(),
            input_schema: json!({
                "type": "object",
                "properties": {"id": {"type": "string"}, "n": {"type": "integer"}},
                "required": ["id"],
            }),
        }
    }

    #[test]
    fn reads_values_by_schema_type() {
        let args = build_arguments(&tool(), None, &["id=123".into(), "n=4".into()]).unwrap();
        assert_eq!(args, json!({"id": "123", "n": 4}));
        assert!(validate(&tool(), &args).unwrap().is_none());
    }

    #[test]
    fn errors_name_the_rule_but_not_the_value() {
        let error = validate(&tool(), &json!({"n": "hunter2"})).unwrap_err();
        assert!(
            error.message.contains("missing \"id\""),
            "{}",
            error.message
        );
        assert!(error.message.contains("/n"));
        assert!(!error.message.contains("hunter2"));
    }
}
