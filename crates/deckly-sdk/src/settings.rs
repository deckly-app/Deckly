//! Reading settings that may not fit their type: saved by an older version
//! of the plugin, edited by hand, or missing fields added later.
//!
//! The saved JSON is laid over the type's `Default`, so a missing field
//! keeps its default value without `#[serde(default)]`. A field that does
//! not fit (a string where a number belongs) falls back to its default too,
//! and the other fields keep their saved values.
//!
//! A value saved under a `#[serde(alias)]` counts as saved under the field's
//! own name. When both are saved, the field's own name wins; of several
//! aliases, the first in alphabetical order.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Settings with more fields than this are not repaired field by field
/// when they do not fit; they read as `Default` instead.
const MAX_REPAIRED_FIELDS: usize = 256;

/// Reads `saved` as `T`. The text says what was not used, for the log.
pub(crate) fn read<T>(saved: &Value) -> (T, Option<String>)
where
    T: Serialize + DeserializeOwned + Default,
{
    let base = match serde_json::to_value(T::default()) {
        Ok(Value::Object(base)) => base,
        // Not a struct: nothing to lay the saved value over.
        _ => {
            return match serde_json::from_value(saved.clone()) {
                Ok(v) => (v, None),
                Err(e) => (T::default(), Some(format!("{e}; using defaults"))),
            };
        }
    };
    let saved = match saved {
        Value::Object(saved) => saved,
        Value::Null => return parse(Value::Object(base)),
        other => {
            let what = kind(other);
            let (v, _) = parse(Value::Object(base));
            return (
                v,
                Some(format!("saved as {what}, not an object; using defaults")),
            );
        }
    };
    let mut merged = base.clone();
    for (k, v) in saved {
        overlay(&mut merged, k, v);
    }
    if let Ok(v) = serde_json::from_value(Value::Object(merged)) {
        return (v, None);
    }
    if saved.len() > MAX_REPAIRED_FIELDS {
        let (v, _) = parse(Value::Object(base));
        return (v, Some("they do not fit; using defaults".into()));
    }
    // The defaults have the field's own name already, so an alias next to it
    // is a duplicate for serde.
    let saved = &own_names::<T>(&base, &mut Vec::new(), saved);
    let mut merged = base.clone();
    for (k, v) in saved {
        overlay(&mut merged, k, v);
    }
    if let Ok(v) = serde_json::from_value(Value::Object(merged)) {
        return (v, None);
    }
    // Keep each saved field that fits, one at a time.
    let mut good = base;
    let mut dropped = Vec::new();
    for (k, v) in saved {
        let mut trial = good.clone();
        overlay(&mut trial, k, v);
        if serde_json::from_value::<T>(Value::Object(trial.clone())).is_ok() {
            good = trial;
        } else {
            dropped.push(k.as_str());
        }
    }
    let note = format!("{} did not fit; using the default", dropped.join(", "));
    match serde_json::from_value(Value::Object(good)) {
        Ok(v) => (v, Some(note)),
        Err(e) => (T::default(), Some(format!("{e}; using defaults"))),
    }
}

/// `saved`, which belongs at `path` in `base`, with every alias replaced by
/// the name that `base` has for it.
fn own_names<T>(
    base: &Map<String, Value>,
    path: &mut Vec<String>,
    saved: &Map<String, Value>,
) -> Map<String, Value>
where
    T: Serialize + DeserializeOwned,
{
    let Some(fields) = at(base, path) else {
        return saved.clone();
    };
    let (own, other): (Vec<_>, Vec<_>) = saved.iter().partition(|(k, _)| fields.contains_key(*k));
    let mut named: BTreeMap<_, _> = own.into_iter().map(|(k, v)| (k.clone(), v)).collect();
    let mut unknown = Map::new();
    let looks = saved.len() <= MAX_REPAIRED_FIELDS;
    for (k, v) in other {
        match fields
            .keys()
            .find(|f| looks && is_alias::<T>(base, path, k, f))
        {
            Some(field) => {
                named.entry(field.clone()).or_insert(v);
            }
            None => {
                unknown.insert(k.clone(), v.clone());
            }
        }
    }
    for (k, v) in named {
        let v = match v {
            Value::Object(inner) => {
                path.push(k.clone());
                let inner = own_names::<T>(base, path, inner);
                path.pop();
                Value::Object(inner)
            }
            other => other.clone(),
        };
        unknown.insert(k, v);
    }
    unknown
}

/// Whether `T` reads `key` as another name of `field`, both at `path`. Asked
/// with the default value, so it does not depend on what was saved: the key
/// can stand in for the field, but not next to it.
fn is_alias<T>(base: &Map<String, Value>, path: &[String], key: &str, field: &str) -> bool
where
    T: Serialize + DeserializeOwned,
{
    let mut both = base.clone();
    let Some(fields) = at_mut(&mut both, path) else {
        return false;
    };
    let Some(value) = fields.get(field).cloned() else {
        return false;
    };
    fields.insert(key.to_owned(), value);
    let mut instead = both.clone();
    if let Some(fields) = at_mut(&mut instead, path) {
        fields.remove(field);
    }
    let reads = |v| serde_json::from_value::<T>(Value::Object(v)).ok();
    // The same value again: a variant of an enum can also stand in for
    // another one, but is not the same.
    let same = |v: T| matches!(serde_json::to_value(v), Ok(Value::Object(v)) if v == *base);
    reads(both).is_none() && reads(instead).is_some_and(same)
}

fn at<'a>(mut map: &'a Map<String, Value>, path: &[String]) -> Option<&'a Map<String, Value>> {
    for key in path {
        map = map.get(key)?.as_object()?;
    }
    Some(map)
}

fn at_mut<'a>(
    mut map: &'a mut Map<String, Value>,
    path: &[String],
) -> Option<&'a mut Map<String, Value>> {
    for key in path {
        map = map.get_mut(key)?.as_object_mut()?;
    }
    Some(map)
}

fn parse<T: DeserializeOwned + Default>(value: Value) -> (T, Option<String>) {
    match serde_json::from_value(value) {
        Ok(v) => (v, None),
        Err(e) => (T::default(), Some(format!("{e}; using defaults"))),
    }
}

/// Sets `key` to `value`, merging objects into objects field by field.
fn overlay(into: &mut Map<String, Value>, key: &str, value: &Value) {
    match (into.get_mut(key), value) {
        (Some(Value::Object(old)), Value::Object(new)) => {
            for (k, v) in new {
                overlay(old, k, v);
            }
        }
        _ => {
            into.insert(key.to_owned(), value.clone());
        }
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Look {
        size: u32,
        color: String,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct S {
        name: String,
        step: u32,
        look: Look,
    }

    impl Default for S {
        fn default() -> Self {
            Self {
                name: "World".into(),
                step: 1,
                look: Look {
                    size: 12,
                    color: "#fff".into(),
                },
            }
        }
    }

    #[test]
    fn missing_fields_keep_their_defaults() {
        let (s, note) = read::<S>(&json!({ "name": "Ada", "look": { "size": 20 } }));
        assert_eq!(note, None);
        assert_eq!(s.name, "Ada");
        assert_eq!(s.step, 1);
        assert_eq!(s.look.size, 20);
        assert_eq!(s.look.color, "#fff");
    }

    #[test]
    fn a_wrong_field_does_not_reset_the_others() {
        let (s, note) = read::<S>(&json!({ "name": "Ada", "step": "three" }));
        assert_eq!(s.name, "Ada");
        assert_eq!(s.step, 1);
        assert!(note.is_some_and(|n| n.contains("step")));
    }

    #[test]
    fn empty_and_odd_settings_read_as_defaults() {
        assert_eq!(read::<S>(&json!({})).0, S::default());
        assert_eq!(read::<S>(&Value::Null), (S::default(), None));
        let (s, note) = read::<S>(&json!([1, 2]));
        assert_eq!(s, S::default());
        assert!(note.is_some());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let (s, note) = read::<S>(&json!({ "old": true, "step": 4 }));
        assert_eq!((s.step, note), (4, None));
    }

    #[test]
    fn values_that_are_not_structs_read_as_saved() {
        let (v, note) = read::<Value>(&json!({ "a": 1 }));
        assert_eq!((v, note), (json!({ "a": 1 }), None));
    }

    /// Version 2 of some settings: every name is new.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Renamed {
        #[serde(alias = "color", alias = "colour")]
        tint: String,
        #[serde(alias = "zoom")]
        size: u32,
        #[serde(alias = "look")]
        style: Style,
        mode: Mode,
        note: Option<String>,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Style {
        #[serde(alias = "wide")]
        width: u32,
        #[serde(alias = "hint")]
        help: Option<String>,
        round: bool,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum Mode {
        Count { step: u32 },
        Timer { step: u32 },
    }

    impl Default for Renamed {
        fn default() -> Self {
            Self {
                tint: "white".into(),
                size: 12,
                style: Style {
                    width: 1,
                    help: None,
                    round: true,
                },
                mode: Mode::Count { step: 1 },
                note: None,
            }
        }
    }

    #[test]
    fn a_value_saved_under_an_alias_is_read() {
        let (s, note) = read::<Renamed>(&json!({ "color": "red", "zoom": 20, "gone": 1 }));
        assert_eq!((s.tint.as_str(), s.size, note), ("red", 20, None));
        assert_eq!(s.style, Renamed::default().style);
    }

    #[test]
    fn an_alias_is_read_next_to_fields_that_do_not_fit() {
        let (s, note) = read::<Renamed>(&json!({ "color": "red", "zoom": "big", "note": 5 }));
        assert_eq!((s.tint.as_str(), s.size, s.note), ("red", 12, None));
        let note = note.unwrap();
        assert!(note.contains("size") && note.contains("note"), "{note}");
        assert!(!note.contains("tint"), "{note}");
    }

    #[test]
    fn aliases_of_nested_settings_are_read() {
        // Both the struct and its fields were renamed, and one is missing.
        let saved = json!({ "look": { "wide": 7, "hint": "hi" }, "color": "red" });
        let (s, note) = read::<Renamed>(&saved);
        assert_eq!((s.style.width, s.style.help.as_deref()), (7, Some("hi")));
        assert_eq!((s.style.round, s.tint.as_str(), note), (true, "red", None));
    }

    #[test]
    fn the_own_name_wins_over_its_aliases() {
        let saved = json!({ "color": "red", "tint": "blue", "style": { "wide": 7, "width": 8 } });
        let (s, note) = read::<Renamed>(&saved);
        assert_eq!((s.tint.as_str(), s.style.width, note), ("blue", 8, None));
        let (s, _) = read::<Renamed>(&json!({ "colour": "green", "color": "red" }));
        assert_eq!(s.tint, "red");
    }

    #[test]
    fn another_variant_is_not_an_alias() {
        // Not repaired today, but it must not be read as the default variant
        // with the other one's values.
        let saved = json!({ "mode": { "Timer": { "step": 9 } }, "color": "red" });
        let (s, _) = read::<Renamed>(&saved);
        assert_ne!(s.mode, Mode::Count { step: 9 });
        assert_eq!(s.tint, "red");
    }
}
