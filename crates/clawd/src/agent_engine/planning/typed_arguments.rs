use serde_json::Value;

pub(super) fn normalized_native_array_argument(value: Option<&Value>) -> Option<Vec<Value>> {
    match value? {
        Value::Array(items) => Some(items.clone()),
        Value::Object(wrapper) if wrapper.len() == 1 => {
            let item = wrapper.get("item")?;
            Some(match item {
                Value::Array(items) => items.clone(),
                item => vec![item.clone()],
            })
        }
        _ => None,
    }
}

pub(super) fn normalize_native_argument_to_schema(schema: &Value, value: &Value) -> Value {
    let schema_type = schema.get("type").and_then(Value::as_str);
    match schema_type {
        Some("object") => {
            let Some(input) = value.as_object() else {
                return value.clone();
            };
            let properties = schema.get("properties").and_then(Value::as_object);
            let mut normalized = input.clone();
            if let Some(properties) = properties {
                for (name, property_schema) in properties {
                    if let Some(field) = input.get(name) {
                        normalized.insert(
                            name.clone(),
                            normalize_native_argument_to_schema(property_schema, field),
                        );
                    }
                }
            }
            Value::Object(normalized)
        }
        Some("array") => {
            let Some(items) = normalized_native_array_argument(Some(value)) else {
                return value.clone();
            };
            let item_schema = schema.get("items");
            Value::Array(
                items
                    .iter()
                    .map(|item| {
                        item_schema
                            .map(|schema| normalize_native_argument_to_schema(schema, item))
                            .unwrap_or_else(|| item.clone())
                    })
                    .collect(),
            )
        }
        Some("integer") => value
            .as_str()
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .map(serde_json::Number::from)
            .map(Value::Number)
            .unwrap_or_else(|| value.clone()),
        Some("number") => value
            .as_str()
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| value.clone()),
        Some("boolean") => match value.as_str().map(str::trim) {
            Some("true") => Value::Bool(true),
            Some("false") => Value::Bool(false),
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}
