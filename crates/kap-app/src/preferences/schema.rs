//! What kind of field a plugin's JSON Schema property needs, and turning input into values.

use crate::ui::accelerator;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text,
    Number { integer: bool },
    Boolean,
    Choice(Vec<Value>),
    Hotkey,
    Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub kind: Kind,
    pub default: Option<Value>,
    schema: Value,
}

impl Property {
    pub fn new(key: &str, schema: &Value) -> Self {
        let text = |name: &str| {
            schema
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|text| !text.is_empty())
        };
        let schema_type = schema.get("type").and_then(|value| match value {
            Value::Array(types) => types
                .iter()
                .filter_map(Value::as_str)
                .find(|name| *name != "null"),
            value => value.as_str(),
        });
        let custom = text("customType");
        let kind = match (custom.as_deref(), schema.get("enum"), schema_type) {
            (Some("keyboardShortcut" | "hotkey"), _, _) => Kind::Hotkey,
            (Some("hexColor" | "color"), _, _) => Kind::Color,
            (_, Some(Value::Array(choices)), _) if !choices.is_empty() => {
                Kind::Choice(choices.clone())
            }
            (_, _, Some("boolean")) => Kind::Boolean,
            (_, _, Some("number")) => Kind::Number { integer: false },
            (_, _, Some("integer")) => Kind::Number { integer: true },
            _ => Kind::Text,
        };
        Self {
            key: key.into(),
            title: text("title").unwrap_or_else(|| key.into()),
            description: text("description"),
            required: schema.get("required").and_then(Value::as_bool) == Some(true),
            kind,
            default: schema.get("default").cloned(),
            schema: schema.clone(),
        }
    }

    /// Turns typed text into a value. `Null` clears an optional field.
    pub fn parse(&self, text: &str) -> Result<Value, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return if self.required {
                Err("This is required".into())
            } else {
                Ok(Value::Null)
            };
        }
        match self.kind {
            Kind::Number { integer } => self.parse_number(trimmed, integer),
            Kind::Color => normalize_color(trimmed)
                .map(Value::String)
                .ok_or_else(|| "Use a color like #ff8800".into()),
            Kind::Hotkey if !accelerator::is_valid(trimmed) => Err("Not a valid shortcut".into()),
            Kind::Text => self.check_length(text),
            _ => Ok(Value::String(text.into())),
        }
    }

    fn limit(&self, name: &str) -> Option<f64> {
        self.schema.get(name).and_then(Value::as_f64)
    }

    fn parse_number(&self, text: &str, integer: bool) -> Result<Value, String> {
        let number: f64 = text.parse().map_err(|_| "Enter a number")?;
        if integer && number.fract() != 0. {
            return Err("Enter a whole number".into());
        }
        if let Some(minimum) = self.limit("minimum").filter(|minimum| number < *minimum) {
            return Err(format!("Must be at least {minimum}"));
        }
        if let Some(maximum) = self.limit("maximum").filter(|maximum| number > *maximum) {
            return Err(format!("Must be at most {maximum}"));
        }
        // Keeps 5 as `5`, which matters to schemas of type integer.
        let value = if number.fract() == 0. && number.abs() < 9e15 {
            Value::from(number as i64)
        } else {
            Value::from(number)
        };
        // `inf` and `NaN` parse as f64 but have no JSON form.
        if value.is_null() || !number.is_finite() {
            Err("Enter a number".into())
        } else {
            Ok(value)
        }
    }

    fn check_length(&self, text: &str) -> Result<Value, String> {
        let length = text.chars().count() as f64;
        if let Some(minimum) = self.limit("minLength").filter(|minimum| length < *minimum) {
            return Err(format!("Must have at least {minimum} characters"));
        }
        if let Some(maximum) = self.limit("maxLength").filter(|maximum| length > *maximum) {
            return Err(format!("Must have at most {maximum} characters"));
        }
        Ok(Value::String(text.into()))
    }
}

/// Text for an input field.
pub fn display(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
    }
}

/// `#rgb`, `rrggbb` and similar become `#rrggbb`.
pub fn normalize_color(text: &str) -> Option<String> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let digits = match digits.len() {
        3 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    Some(format!("#{}", digits.to_lowercase()))
}

pub fn color_value(text: &str) -> Option<u32> {
    let color = normalize_color(text)?;
    u32::from_str_radix(&color[1..7], 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn property(schema: Value) -> Property {
        Property::new("key", &schema)
    }

    #[test]
    fn kinds() {
        for (schema, kind) in [
            (json!({"type": "string"}), Kind::Text),
            (json!({"type": "boolean"}), Kind::Boolean),
            (
                json!({"type": ["null", "integer"]}),
                Kind::Number { integer: true },
            ),
            (
                json!({"type": "string", "enum": ["a", "b"]}),
                Kind::Choice(vec![json!("a"), json!("b")]),
            ),
            (json!({"type": "string", "enum": []}), Kind::Text),
            (
                json!({"type": "string", "customType": "hexColor"}),
                Kind::Color,
            ),
            (
                json!({"type": "string", "customType": "keyboardShortcut"}),
                Kind::Hotkey,
            ),
            (json!("nonsense"), Kind::Text),
        ] {
            assert_eq!(property(schema).kind, kind);
        }
        let named = property(json!({"title": "API key", "required": true, "description": ""}));
        assert_eq!(
            (named.title.as_str(), named.required, named.description),
            ("API key", true, None)
        );
        assert_eq!(property(json!({})).title, "key");
    }

    #[test]
    fn numbers() {
        let number = property(json!({"type": "number", "minimum": 0, "maximum": 1}));
        assert_eq!(number.parse("0.5"), Ok(json!(0.5)));
        assert_eq!(number.parse("1"), Ok(json!(1)));
        assert_eq!(number.parse(""), Ok(Value::Null));
        for bad in ["2", "-1", "x", "NaN", "inf"] {
            assert!(number.parse(bad).is_err(), "{bad}");
        }
        assert!(property(json!({"type": "integer"})).parse("1.5").is_err());
    }

    #[test]
    fn text_and_colors() {
        let text = property(json!({"type": "string", "minLength": 3, "required": true}));
        assert!(text.parse("").is_err());
        assert!(text.parse("ab").is_err());
        assert_eq!(text.parse("abc"), Ok(json!("abc")));
        let color = property(json!({"type": "string", "customType": "hexColor"}));
        assert_eq!(color.parse("#F80"), Ok(json!("#ff8800")));
        assert!(color.parse("red").is_err());
        assert_eq!(color_value("ff880080"), Some(0xff8800));
        assert_eq!(normalize_color("é1"), None);
    }

    #[test]
    fn displays() {
        assert_eq!(display(None), "");
        assert_eq!(display(Some(&json!(1.5))), "1.5");
        assert_eq!(display(Some(&json!("x"))), "x");
    }
}
