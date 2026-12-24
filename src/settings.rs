//! `get-settings` and `save-settings`: the settings in `<state>/settings.toml`, checked against
//! `schemas/settings.json`, which Prompting Time draws its Settings form from. A missing key takes
//! the schema's `default`. A save rewrites only the lines of the keys it changes, so comments stay.
//! Follows Rotom's settings.rs.

use std::path::Path;
use std::sync::OnceLock;
use std::{fs, io};

use jsonschema::Validator;
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item};

use eevee::spec::Level;

use crate::{Result, state};

const SCHEMA: &str = include_str!("../schemas/settings.json");
/// The first line of a settings file `save-settings` makes.
const HEADER: &str = "# Trubbish's settings. Prompting Time's Settings tab saves changes here and keeps your comments.\n";

/// The settings `trubbish run` and the actions use.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Items smaller than this, in bytes, are folded into their folder's total (`scan.rs`).
    pub smallest: u64,
    /// What was written to within this many hours is in use (`checks.rs`).
    pub recent_hours: u32,
    /// How long after a scan starts `trubbish run` scans again; 0, the default, is never
    /// (`run.rs`).
    pub scan_every_hours: u32,
    /// Below this many free bytes, `status` adds Disk almost full (`status.rs`).
    pub low_disk: u64,
    /// The level a new chat's agent runs at, ask or auto; `chat-level` sets it with the current
    /// chat's own, which applies from its next message (`chat.rs`).
    pub chat_level: Level,
}

impl Default for Settings {
    /// The schema's defaults.
    fn default() -> Self {
        from_values(&values(None))
    }
}

/// `value`, or an integer when it is a number with no fraction, such as `100.0`. JSON Schema counts
/// `100.0` as an integer, so the schema accepts it, and serde_json's `as_u64` doesn't; every value
/// read from the file or a save passes through here, so the two agree.
fn whole(value: Value) -> Value {
    match value.as_f64() {
        Some(number)
            if !value.is_i64()
                && !value.is_u64()
                && number.fract() == 0.0
                && number.abs() < 9.0e15 =>
        {
            Value::from(number as i64)
        }
        _ => value,
    }
}

/// `values` once the schema has accepted them, so each integer setting is a whole number in its
/// range (`whole` made a `100.0` one).
fn from_values(values: &Map<String, Value>) -> Settings {
    let mib = values["smallest_mib"]
        .as_u64()
        .expect("the schema makes smallest_mib a positive integer");
    let hours = |key: &str| {
        values[key]
            .as_u64()
            .and_then(|hours| u32::try_from(hours).ok())
            .unwrap_or_else(|| panic!("the schema makes {key} an integer in hours"))
    };
    let low_disk_gib = values["low_disk_gib"]
        .as_u64()
        .expect("the schema makes low_disk_gib a positive integer");
    let text = |key: &str| {
        values[key]
            .as_str()
            .unwrap_or_else(|| panic!("the schema makes {key} text"))
    };
    Settings {
        smallest: mib << 20,
        recent_hours: hours("recent_hours"),
        scan_every_hours: hours("scan_every_hours"),
        low_disk: low_disk_gib << 30,
        chat_level: match text("chat_level") {
            "auto" => Level::Auto,
            _ => Level::Ask,
        },
    }
}

fn schema() -> &'static Value {
    static SCHEMA_VALUE: OnceLock<Value> = OnceLock::new();
    SCHEMA_VALUE
        .get_or_init(|| serde_json::from_str(SCHEMA).expect("schemas/settings.json is JSON"))
}

fn validator() -> &'static Validator {
    static VALIDATOR: OnceLock<Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        jsonschema::validator_for(schema()).expect("schemas/settings.json is a JSON Schema")
    })
}

/// Refuses `values` unless they fit the schema, naming each problem, such as
/// `smallest_mib: 2 is less than the minimum of 16`.
fn check(values: &Map<String, Value>, source: &str) -> Result<()> {
    let values = Value::Object(values.clone());
    let problems: Vec<String> = validator()
        .iter_errors(&values)
        .map(|error| {
            let path = error.instance_path().to_string();
            match path.trim_start_matches('/') {
                "" => error.to_string(),
                key => format!("{key}: {error}"),
            }
        })
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{source}: {}", problems.join("; ")))
    }
}

/// The settings file, or None when there is none yet.
fn document(path: &Path) -> Result<Option<DocumentMut>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("can't read {}: {error}", path.display())),
    };
    text.parse()
        .map(Some)
        .map_err(|error| format!("{} is not TOML: {error}", path.display()))
}

/// Settings Trubbish once had, which a file may still hold and a load passes over: `chat_ai`,
/// now each chat's own choice, made in the chat's header (`chat.rs`).
const RETIRED: [&str; 1] = ["chat_ai"];

/// The schema's defaults under the file's values. A value TOML holds that JSON can't, such as a
/// date or a table, reads as null, which the schema then refuses.
fn values(document: Option<&DocumentMut>) -> Map<String, Value> {
    let mut values: Map<String, Value> = schema()["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, property)| Some((key.clone(), property.get("default")?.clone())))
        .collect();
    for (key, item) in document.into_iter().flat_map(DocumentMut::iter) {
        if RETIRED.contains(&key) {
            continue;
        }
        let value = match item.as_value() {
            Some(toml_edit::Value::Integer(number)) => Value::from(*number.value()),
            Some(toml_edit::Value::Float(number)) => whole(Value::from(*number.value())),
            Some(toml_edit::Value::String(text)) => Value::from(text.value().as_str()),
            Some(toml_edit::Value::Boolean(flag)) => Value::from(*flag.value()),
            _ => Value::Null,
        };
        values.insert(key.to_owned(), value);
    }
    values
}

/// The settings as one JSON object, for `get-settings`.
pub fn read(state: &Path) -> Result<Value> {
    checked_values(state).map(Value::Object)
}

fn checked_values(state: &Path) -> Result<Map<String, Value>> {
    let path = state.join(state::SETTINGS);
    let values = values(document(&path)?.as_ref());
    check(&values, &path.display().to_string())?;
    Ok(values)
}

pub fn load(state: &Path) -> Result<Settings> {
    checked_values(state).map(|values| from_values(&values))
}

/// Saves `changes_json`, the settings to change as one JSON object, such as `{"smallest_mib": 50}`,
/// once the changes and the settings they give all fit the schema; returns the settings saved.
///
/// Two saves at the same moment, such as from Prompting Time and a terminal, can each keep only
/// their own change, since neither locks the file; add a lock if something other than the
/// Settings tab starts saving.
pub fn save(state: &Path, changes_json: &str) -> Result<Value> {
    let changes: Value = serde_json::from_str(changes_json)
        .map_err(|error| format!("the settings are not JSON: {error}"))?;
    let Value::Object(changes) = changes else {
        return Err("the settings must be one JSON object".into());
    };
    let changes: Map<String, Value> = changes
        .into_iter()
        .map(|(key, value)| (key, whole(value)))
        .collect();
    check(&changes, "the settings")?;
    let path = state.join(state::SETTINGS);
    let existing = document(&path)?;
    let header = if existing.is_some() { "" } else { HEADER };
    let mut document = existing.unwrap_or_default();
    for (key, value) in &changes {
        set(&mut document, key, value)?;
    }
    let values = values(Some(&document));
    check(&values, "the settings")?;
    eevee_os::fs::write_atomic(&path, format!("{header}{document}").as_bytes(), 0o600)
        .map_err(|error| format!("can't write {}: {error}", path.display()))?;
    Ok(Value::Object(values))
}

/// Sets `key` to `value`, keeping the comments around its line.
fn set(document: &mut DocumentMut, key: &str, value: &Value) -> Result<()> {
    let new = if let Some(number) = value.as_i64() {
        toml_edit::Value::from(number)
    } else if let Some(text) = value.as_str() {
        toml_edit::Value::from(text)
    } else if let Some(flag) = value.as_bool() {
        toml_edit::Value::from(flag)
    } else {
        return Err(format!(
            "Trubbish can't save {key} = {value} in settings.toml"
        ));
    };
    match document.get_mut(key).and_then(Item::as_value_mut) {
        Some(old) => {
            let decor = old.decor().clone();
            *old = new;
            *old.decor_mut() = decor;
        }
        None => {
            document.insert(key, Item::Value(new));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file or a save may write an integer setting as a number with no fraction, which the
    /// schema accepts; it reads as that integer.
    #[test]
    fn an_integer_written_with_a_zero_fraction_reads_as_that_integer() {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        fs::write(
            state.join(state::SETTINGS),
            "smallest_mib = 100.0\nrecent_hours = 48.0\nchat_ai = \"Devin\"\n",
        )
        .unwrap();
        assert_eq!(
            load(state).unwrap(),
            Settings {
                smallest: 100 << 20,
                recent_hours: 48,
                scan_every_hours: 0,
                low_disk: 50 << 30,
                chat_level: Level::Auto,
            }
        );
        assert_eq!(
            read(state).unwrap(),
            serde_json::json!({"smallest_mib": 100, "recent_hours": 48, "scan_every_hours": 0, "low_disk_gib": 50, "chat_level": "auto"})
        );

        let saved = save(state, r#"{"recent_hours": 12.0}"#).unwrap();
        assert_eq!(saved["recent_hours"], 12);
        assert_eq!(load(state).unwrap().recent_hours, 12);

        // The schedule, off by default, turns on and off again.
        save(state, r#"{"scan_every_hours": 6}"#).unwrap();
        assert_eq!(load(state).unwrap().scan_every_hours, 6);
        save(state, r#"{"scan_every_hours": 0}"#).unwrap();
        assert_eq!(load(state).unwrap().scan_every_hours, 0);

        let refused = save(state, r#"{"recent_hours": 12.5}"#).unwrap_err();
        assert!(refused.contains("recent_hours"), "{refused}");
        fs::write(state.join(state::SETTINGS), "smallest_mib = 100.5\n").unwrap();
        assert!(load(state).is_err());
    }
}
