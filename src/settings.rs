//! `get-settings` and `save-settings`: the settings in `<state>/settings.toml`, checked against
//! `schemas/settings.json`, which Prompting Time draws its Settings form from. A missing key takes
//! the schema's `default`. A save changes only the keys it is given, keeping comments, through
//! `eevee_os::settings`. Follows Rotom's settings.rs.

use std::path::Path;
use std::sync::OnceLock;

use eevee_os::settings;
use jsonschema::Validator;
use serde_json::{Map, Value};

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
        from_values(&with_defaults(&Value::Null))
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

/// The schema's defaults under `file`'s values, such as `{"smallest_mib": 50}`, each passed
/// through `whole`. A value the schema doesn't allow, such as a table or a date (its TOML text),
/// is refused by the check.
fn with_defaults(file: &Value) -> Map<String, Value> {
    let mut values: Map<String, Value> = schema()["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, property)| Some((key.clone(), property.get("default")?.clone())))
        .collect();
    for (key, value) in file.as_object().into_iter().flatten() {
        values.insert(key.clone(), whole(value.clone()));
    }
    values
}

/// The settings as one JSON object, for `get-settings`.
pub fn read(state: &Path) -> Result<Value> {
    checked_values(state).map(Value::Object)
}

fn checked_values(state: &Path) -> Result<Map<String, Value>> {
    let path = state.join(state::SETTINGS);
    let file = settings::Settings::read(&path).map_err(|error| error.to_string())?;
    let values = with_defaults(&file.json());
    check(&values, &path.display().to_string())?;
    Ok(values)
}

pub fn load(state: &Path) -> Result<Settings> {
    checked_values(state).map(|values| from_values(&values))
}

/// Saves `changes_json`, the settings to change as one JSON object, such as `{"smallest_mib": 50}`,
/// once the changes and the settings they give all fit the schema; returns the settings saved.
/// Of two saves at once, such as from Prompting Time and a terminal, neither loses the other's
/// change (`eevee_os::settings`).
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
    let mut file = settings::Settings::read(&path).map_err(|error| error.to_string())?;
    file.set(&[], &Value::Object(changes))?;
    // The first save writes a file that says what it is; one another save made meanwhile is
    // saved to as any other.
    let made = !path.exists()
        && eevee_os::fs::write_new(&path, format!("{HEADER}{file}").as_bytes(), 0o600).is_ok();
    if !made {
        file.save(&path, |values| {
            check(&with_defaults(values), "the settings")
        })
        .map_err(|error| error.to_string())?;
    }
    Ok(Value::Object(with_defaults(&file.json())))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A file or a save may write an integer setting as a number with no fraction, which the
    /// schema accepts; it reads as that integer.
    #[test]
    fn an_integer_written_with_a_zero_fraction_reads_as_that_integer() {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        fs::write(
            state.join(state::SETTINGS),
            "smallest_mib = 100.0\nrecent_hours = 48.0\n",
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

    const EXAMPLE: &str = include_str!("../examples/settings.toml");

    /// examples/settings.toml loads as Trubbish's settings, names every setting the schema has,
    /// and shows each it leaves commented out with the schema's default.
    #[test]
    fn the_example_settings_load_and_show_every_setting_with_its_default() {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        fs::write(state.join(state::SETTINGS), EXAMPLE).unwrap();
        assert_eq!(load(state).unwrap().chat_level, Level::Auto);

        // The commented-out settings, uncommented, are the defaults.
        let commented: Vec<&str> = (EXAMPLE.lines())
            .filter_map(|line| line.strip_prefix("# "))
            .filter(|line| {
                line.split_once(" = ")
                    .is_some_and(|(key, _)| !key.contains(' '))
            })
            .collect();
        let path = state.join("commented.toml");
        fs::write(&path, commented.join("\n")).unwrap();
        let commented = settings::Settings::read(&path).unwrap().json();
        let defaults = with_defaults(&Value::Null);
        for (key, value) in commented.as_object().unwrap() {
            assert_eq!(Some(value), defaults.get(key), "{key}");
        }

        let set = settings::Settings::read(&state.join(state::SETTINGS))
            .unwrap()
            .json();
        for key in schema()["properties"].as_object().unwrap().keys() {
            assert!(
                set.get(key).is_some() || commented.get(key).is_some(),
                "examples/settings.toml doesn't show {key}"
            );
        }
    }
}
