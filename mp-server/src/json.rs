//! Small helpers for reading the loosely typed JSON the game and the importer write.

use std::path::Path;

use serde_json::Value;

/// The content of a file the game or its mods wrote: UTF-8, perhaps with a byte order mark.
pub fn read_file(path: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

pub fn obj_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?.get(key)
}

pub fn arr(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// The entries of an object; none of anything else.
pub fn entries(v: Option<&Value>) -> impl Iterator<Item = (&String, &Value)> {
    v.and_then(|m| m.as_object()).into_iter().flatten()
}

pub fn as_f64(v: Option<&Value>) -> Option<f64> {
    v?.as_f64()
}

pub fn as_i64(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
}

/// The whole numbers in an array.
pub fn ints(v: Option<&Value>) -> Vec<i64> {
    arr(v).iter().filter_map(|n| as_i64(Some(n))).collect()
}

pub fn as_str(v: Option<&Value>) -> Option<&str> {
    v?.as_str()
}

/// Python truthiness of a JSON value (for flags written as true/1/"x").
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) | None => false,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}
