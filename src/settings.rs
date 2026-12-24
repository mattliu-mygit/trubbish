//! `get-settings` and `save-settings`: the settings in `<state>/settings.toml`, checked against
//! `schemas/settings.json`, which Prompting Time draws its Settings form from, through
//! `prompting_time_plugin::settings`. A missing key takes the schema's `default`, a number with no
//! fraction reads as that integer, and a save changes only the keys it is given, keeping comments.

use std::path::Path;
use std::sync::LazyLock;

use eevee::spec::Level;
use prompting_time_plugin::settings::Schema;
use serde_json::Value;

use crate::Result;

/// The first line of a settings file `save-settings` makes.
const HEADER: &str = "# Trubbish's settings. Prompting Time's Settings tab saves changes here and keeps your comments.\n";
static SCHEMA: LazyLock<Schema> =
    LazyLock::new(|| Schema::new(include_str!("../schemas/settings.json"), HEADER));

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
        from_values(&SCHEMA.defaults())
    }
}

/// `values` once the schema has accepted them, so each integer setting is a whole number in its
/// range (a `100.0` reads as `100`).
fn from_values(values: &Value) -> Settings {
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

/// The settings as one JSON object, for `get-settings`.
pub fn read(state: &Path) -> Result<Value> {
    SCHEMA.read(state)
}

pub fn load(state: &Path) -> Result<Settings> {
    SCHEMA.read(state).map(|values| from_values(&values))
}

/// Saves `changes_json`, the settings to change as one JSON object, such as `{"smallest_mib": 50}`;
/// returns the settings saved.
pub fn save(state: &Path, changes_json: &str) -> Result<Value> {
    SCHEMA.save(state, changes_json)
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
            state.join(prompting_time_plugin::settings::FILE),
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
        fs::write(
            state.join(prompting_time_plugin::settings::FILE),
            "smallest_mib = 100.5\n",
        )
        .unwrap();
        assert!(load(state).is_err());
    }

    const EXAMPLE: &str = include_str!("../examples/settings.toml");

    /// examples/settings.toml loads as Trubbish's settings, names every setting the schema has,
    /// and shows each it leaves commented out with the schema's default.
    #[test]
    fn the_example_settings_load_and_show_every_setting_with_its_default() {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        fs::write(state.join(prompting_time_plugin::settings::FILE), EXAMPLE).unwrap();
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
        let commented = eevee_os::settings::Settings::read(&path).unwrap().json();
        let defaults = SCHEMA.defaults();
        for (key, value) in commented.as_object().unwrap() {
            assert_eq!(Some(value), defaults.get(key), "{key}");
        }

        let set =
            eevee_os::settings::Settings::read(&state.join(prompting_time_plugin::settings::FILE))
                .unwrap()
                .json();
        for key in SCHEMA.json()["properties"].as_object().unwrap().keys() {
            assert!(
                set.get(key).is_some() || commented.get(key).is_some(),
                "examples/settings.toml doesn't show {key}"
            );
        }
    }
}
