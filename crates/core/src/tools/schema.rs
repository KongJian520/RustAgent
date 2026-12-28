//! Typed JSON Schema construction helpers for built-in tools.

use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy)]
enum SchemaType {
    String,
    Integer,
    Boolean,
}

impl SchemaType {
    const fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Boolean => "boolean",
        }
    }
}

/// Schema for one property in a tool's object schema.
pub(super) struct PropertySchema {
    kind: SchemaType,
    description: String,
    minimum: Option<u64>,
}

impl PropertySchema {
    pub(super) fn string(description: impl Into<String>) -> Self {
        Self {
            kind: SchemaType::String,
            description: description.into(),
            minimum: None,
        }
    }

    pub(super) fn integer(description: impl Into<String>) -> Self {
        Self {
            kind: SchemaType::Integer,
            description: description.into(),
            minimum: None,
        }
    }

    pub(super) fn boolean(description: impl Into<String>) -> Self {
        Self {
            kind: SchemaType::Boolean,
            description: description.into(),
            minimum: None,
        }
    }

    pub(super) fn minimum(mut self, minimum: u64) -> Self {
        self.minimum = Some(minimum);
        self
    }

    fn into_value(self) -> Value {
        let mut map = Map::new();
        map.insert(
            "type".to_owned(),
            Value::String(self.kind.name().to_owned()),
        );
        map.insert("description".to_owned(), Value::String(self.description));
        if let Some(minimum) = self.minimum {
            map.insert("minimum".to_owned(), Value::from(minimum));
        }
        Value::Object(map)
    }
}

/// Strict object schema used as the root of every built-in tool schema.
pub(super) struct ObjectSchema {
    properties: Vec<(&'static str, PropertySchema)>,
    required: Vec<&'static str>,
}

impl ObjectSchema {
    pub(super) const fn new() -> Self {
        Self {
            properties: Vec::new(),
            required: Vec::new(),
        }
    }

    pub(super) fn property(mut self, name: &'static str, property: PropertySchema) -> Self {
        self.properties.push((name, property));
        self
    }

    pub(super) fn required(mut self, names: &[&'static str]) -> Self {
        self.required.extend_from_slice(names);
        self
    }

    pub(super) fn into_value(self) -> Value {
        let mut properties = Map::new();
        for (name, property) in self.properties {
            properties.insert(name.to_owned(), property.into_value());
        }
        let mut root = Map::new();
        root.insert("type".to_owned(), Value::String("object".to_owned()));
        root.insert("properties".to_owned(), Value::Object(properties));
        if !self.required.is_empty() {
            root.insert(
                "required".to_owned(),
                Value::Array(
                    self.required
                        .into_iter()
                        .map(|name| Value::String(name.to_owned()))
                        .collect(),
                ),
            );
        }
        root.insert("additionalProperties".to_owned(), Value::Bool(false));
        Value::Object(root)
    }
}
