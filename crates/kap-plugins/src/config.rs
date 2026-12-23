//! Plugin settings: one JSON file per plugin, checked against the schemas its services declare.

use crate::ServiceInfo;
use kap_core::{Error, Result};
use serde_json::{Map, Value, json};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};

pub fn read(path: &Path) -> Map<String, Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            log::warn!("ignoring {}: {error}", path.display());
            Map::new()
        }),
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                log::warn!("could not read {}: {error}", path.display());
            }
            Map::new()
        }
    }
}

/// Replaces the file in one step. It may hold tokens, so only the user can read it: temporary files
/// are created with mode 0600 and keep it.
pub fn write(path: &Path, values: &Map<String, Value>) -> Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| Error::other("invalid config path"))?;
    let failed = |source| Error::File {
        path: path.to_owned(),
        source,
    };
    fs::create_dir_all(directory).map_err(failed)?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(failed)?;
    serde_json::to_writer_pretty(&mut file, values)?;
    file.write_all(b"\n").map_err(failed)?;
    file.persist(path).map_err(|error| failed(error.error))?;
    Ok(())
}

pub fn defaults(services: &[ServiceInfo]) -> Map<String, Value> {
    let mut values = Map::new();
    for (key, schema) in services.iter().flat_map(|service| &service.config) {
        if let Some(default) = schema.get("default")
            && !values.contains_key(key)
        {
            values.insert(key.clone(), default.clone());
        }
    }
    values
}

/// Turns a setting's definition into plain JSON Schema.
fn schema(definition: &Value) -> Value {
    let Value::Object(definition) = definition else {
        return json!({});
    };
    let mut schema = definition.clone();
    // A boolean here says whether the setting itself is required.
    if schema.get("required").is_some_and(Value::is_boolean) {
        schema.remove("required");
    }
    // Not a JSON type, but published plugins use it.
    if schema.get("type").and_then(Value::as_str) == Some("password") {
        schema.insert("type".into(), "string".into());
    }
    let custom = match schema.remove("customType").as_ref().and_then(Value::as_str) {
        Some("hexColor") => {
            json!({"type": "string", "pattern": "^((0x)|#)([0-9A-Fa-f]{8}|[0-9A-Fa-f]{6})$"})
        }
        Some("keyboardShortcut") => json!({"type": "string"}),
        _ => return Value::Object(schema),
    };
    json!({"allOf": [schema, custom]})
}

/// Why a value doesn't fit a setting's definition.
fn check(definition: &Value, value: &Value) -> std::result::Result<(), String> {
    let validator = jsonschema::draft7::options()
        .should_validate_formats(true)
        .should_ignore_unknown_formats(true)
        .build(&schema(definition))
        .map_err(|error| format!("the plugin declares an invalid setting: {error}"))?;
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(", "))
    }
}

pub fn check_value(services: &[ServiceInfo], key: &str, value: &Value) -> Result<()> {
    let mut found = false;
    for (name, definition) in services.iter().flat_map(|service| &service.config) {
        if name == key {
            found = true;
            check(definition, value).map_err(|reason| {
                let title = definition.get("title").and_then(Value::as_str);
                Error::other(format!("{}: {reason}", title.unwrap_or(key)))
            })?;
        }
    }
    if found {
        Ok(())
    } else {
        Err(Error::other(format!("Unknown setting “{key}”")))
    }
}

pub fn is_valid(service: &ServiceInfo, values: &Map<String, Value>) -> bool {
    service
        .config
        .iter()
        .all(|(key, definition)| match values.get(key) {
            Some(value) => check(definition, value).is_ok(),
            None => definition.get("required") != Some(&Value::Bool(true)),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(definition: Value, value: Value) -> bool {
        check(&definition, &value).is_ok()
    }

    #[test]
    fn validates_definitions() {
        let text = json!({"title": "T", "type": "string", "minLength": 3, "required": true});
        assert!(ok(text.clone(), json!("abc")));
        assert!(!ok(text.clone(), json!("ab")));
        assert!(!ok(text, json!(1)));
        assert!(ok(json!({"type": "password"}), json!("x")));
        assert!(!ok(json!({"enum": ["a", "b"]}), json!("c")));
        assert!(!ok(
            json!({"type": "number", "minimum": 0, "maximum": 1}),
            json!(2)
        ));
        assert!(!ok(
            json!({"type": "string", "format": "email"}),
            json!("nope")
        ));
        assert!(!ok(
            json!({"type": "string", "format": "uri"}),
            json!("nope")
        ));
        assert!(ok(
            json!({"type": "string", "format": "made-up"}),
            json!("x")
        ));
        // kap-dropbox's folder pattern
        let pattern = json!({"type": "string", "pattern": r"^\/(.|[\r\n])*[^/]$"});
        assert!(ok(pattern.clone(), json!("/Kaptures")));
        assert!(!ok(pattern, json!("/Kaptures/")));
        assert!(ok(json!({"customType": "hexColor"}), json!("#007aff")));
        assert!(!ok(json!({"customType": "hexColor"}), json!("blue")));
        assert!(ok(
            json!({"customType": "keyboardShortcut"}),
            json!("Command+5")
        ));
    }

    #[test]
    fn writes_private_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/@scope/x.json");
        assert!(read(&path).is_empty());
        let mut values = Map::new();
        values.insert("token".into(), "secret".into());
        write(&path, &values).unwrap();
        write(&path, &values).unwrap();
        assert_eq!(read(&path), values);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
