//! Persistent settings, TOML config file and named presets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::trigger;

/// Bumped when settings semantics change; v1 stored center/smoothing per 60 Hz tick, v2 stored
/// sensitivity and center speed per axis, v3 stores a general value plus per-axis percentages,
/// v4 adds the Individual on/off flags, which the serde struct default fills for older files.
const CONFIG_VERSION: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TriggerMode {
    Toggle,
    Hold,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub trigger: String,
    pub trigger_mode: TriggerMode,
    pub coupled: bool,
    /// Fraction of the remaining deflection removed per second (0..=1).
    pub center_speed: f64,
    /// Per-axis multipliers of the general values, in percent (0..=200).
    pub center_speed_x_pct: f64,
    pub center_speed_y_pct: f64,
    /// Whether the per-axis percentages apply; off applies the general value to both axes while
    /// keeping the percentages for when the flag is turned back on.
    pub center_speed_individual: bool,
    pub sensitivity: f64,
    pub sensitivity_x_pct: f64,
    pub sensitivity_y_pct: f64,
    pub sensitivity_individual: bool,
    /// Fraction of full deflection ignored around center (0..=0.95).
    pub deadzone: f64,
    pub invert_x: bool,
    pub invert_y: bool,
    /// Fraction of the previous output retained per second (0..<1, 0 = off).
    pub smoothing: f64,
    pub polling_hz: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            trigger: "KEY_LEFTALT+KEY_SPACE".to_string(),
            trigger_mode: TriggerMode::Toggle,
            coupled: true,
            center_speed: 0.9,
            center_speed_x_pct: 100.0,
            center_speed_y_pct: 100.0,
            center_speed_individual: true,
            sensitivity: 1.0,
            sensitivity_x_pct: 100.0,
            sensitivity_y_pct: 100.0,
            sensitivity_individual: true,
            deadzone: 0.0,
            invert_x: false,
            invert_y: false,
            smoothing: 0.0,
            polling_hz: 500,
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        trigger::parse_keys(&self.trigger).context("invalid trigger")?;
        if !self.sensitivity.is_finite() || self.sensitivity <= 0.0 {
            bail!("sensitivity must be a finite number > 0");
        }
        if !self.center_speed.is_finite() || !(0.0..=1.0).contains(&self.center_speed) {
            bail!("center_speed must be between 0 and 1");
        }
        for (name, value) in [
            ("sensitivity_x_pct", self.sensitivity_x_pct),
            ("sensitivity_y_pct", self.sensitivity_y_pct),
            ("center_speed_x_pct", self.center_speed_x_pct),
            ("center_speed_y_pct", self.center_speed_y_pct),
        ] {
            if !value.is_finite() || !(0.0..=200.0).contains(&value) {
                bail!("{name} must be between 0 and 200");
            }
        }
        if !self.deadzone.is_finite() || !(0.0..=0.95).contains(&self.deadzone) {
            bail!("deadzone must be between 0 and 0.95");
        }
        if !self.smoothing.is_finite() || !(0.0..1.0).contains(&self.smoothing) {
            bail!("smoothing must be at least 0 and less than 1");
        }
        if !(1..=1000).contains(&self.polling_hz) {
            bail!("polling_hz must be between 1 and 1000");
        }
        Ok(())
    }

    /// Serializes as a standalone versioned preset file so future config migrations apply on
    /// import.
    pub fn to_preset_toml(&self) -> Result<String> {
        #[derive(Serialize)]
        struct PresetFile {
            version: u32,
            #[serde(flatten)]
            settings: Settings,
        }
        toml::to_string_pretty(&PresetFile {
            version: CONFIG_VERSION,
            settings: self.clone(),
        })
        .context("cannot serialize preset")
    }
}

/// Last mouse selected (by evdev path and device name), remembered across launches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMouse {
    pub path: String,
    pub name: String,
}

/// Longest preset name allowed, in characters.
pub const PRESET_NAME_MAX_LEN: usize = 50;

/// The built-in preset every config carries: loads and saves like any other, but cannot be
/// deleted.
pub const DEFAULT_PRESET_NAME: &str = "M2J Default";

/// Rejects preset names that are empty after trimming or longer than [`PRESET_NAME_MAX_LEN`].
pub fn validate_preset_name(name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("preset name cannot be empty");
    }
    if name.chars().count() > PRESET_NAME_MAX_LEN {
        bail!("preset name cannot exceed {PRESET_NAME_MAX_LEN} characters");
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub version: u32,
    #[serde(flatten)]
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse: Option<SavedMouse>,
    /// Name of the preset whose values the reset controls restore, remembered across sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded_preset: Option<String>,
    #[serde(default)]
    pub presets: BTreeMap<String, Settings>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            settings: Settings::default(),
            mouse: None,
            loaded_preset: None,
            presets: BTreeMap::from([(DEFAULT_PRESET_NAME.to_string(), Settings::default())]),
        }
    }
}

fn center_per_second(old_per_tick: f64) -> f64 {
    1.0 - (1.0 - old_per_tick).powf(60.0)
}

/// Converts the Phase 2 legacy single `center_speed` key (fraction per 60 Hz tick).
fn migrate_legacy_center_speed(table: &mut toml::Table) {
    if let Some(legacy) = table.remove("center_speed") {
        for key in ["center_speed_x", "center_speed_y"] {
            if !table.contains_key(key) {
                let value = legacy
                    .as_float()
                    .map(center_per_second)
                    .map(toml::Value::Float)
                    .unwrap_or_else(|| legacy.clone());
                table.insert(key.to_string(), value);
            }
        }
    }
}

/// Converts v1 (Phase 2) settings from per-60 Hz-tick fractions to per-second fractions.
fn migrate_v1_settings(table: &mut toml::Table) {
    if let Some(legacy) = table.remove("center_speed") {
        for key in ["center_speed_x", "center_speed_y"] {
            if !table.contains_key(key) {
                table.insert(key.to_string(), legacy.clone());
            }
        }
    }
    for key in ["center_speed_x", "center_speed_y"] {
        if let Some(old) = table.get(key).and_then(toml::Value::as_float) {
            table.insert(key.to_string(), toml::Value::Float(center_per_second(old)));
        }
    }
    if let Some(old) = table.get("smoothing").and_then(toml::Value::as_float) {
        table.insert("smoothing".to_string(), toml::Value::Float(old.powf(60.0)));
    }
}

/// Converts v2 per-axis `sensitivity_x/y` and `center_speed_x/y` keys into the v3 general value
/// plus per-axis percentages. Missing axes are filled from the v2 defaults before the ratio
/// math, so the larger configured axis becomes the general value.
fn migrate_v2_to_v3(table: &mut toml::Table) {
    migrate_v2_axis_pair(table, "sensitivity", "sensitivity_x", "sensitivity_y", 1.0);
    migrate_v2_axis_pair(
        table,
        "center_speed",
        "center_speed_x",
        "center_speed_y",
        0.9,
    );
}

fn migrate_v2_axis_pair(
    table: &mut toml::Table,
    general: &str,
    x_key: &str,
    y_key: &str,
    fallback: f64,
) {
    // Only tables that still carry per-axis keys need converting; already-v3 tables keep theirs.
    if !table.contains_key(x_key) && !table.contains_key(y_key) {
        return;
    }
    let x = table
        .remove(x_key)
        .and_then(|value| value.as_float())
        .unwrap_or(fallback);
    let y = table
        .remove(y_key)
        .and_then(|value| value.as_float())
        .unwrap_or(fallback);
    let general_value = x.max(y);
    let (general_value, x_pct, y_pct) = if general_value > 0.0 {
        (
            general_value,
            x / general_value * 100.0,
            y / general_value * 100.0,
        )
    } else {
        // Both axes 0 (only reachable via a hand-edited v2 file): keep the pair neutral at
        // 100% and restore the old default magnitude so validation passes.
        (fallback, 100.0, 100.0)
    };
    table.insert(general.to_string(), toml::Value::Float(general_value));
    table.insert(format!("{general}_x_pct"), toml::Value::Float(x_pct));
    table.insert(format!("{general}_y_pct"), toml::Value::Float(y_pct));
}

fn table_version(table: &toml::Table) -> Result<i64> {
    match table.get("version") {
        Some(value) => value
            .as_integer()
            .context("config version must be an integer"),
        None => Ok(1),
    }
}

/// Applies the migration chain for one table (the top-level config or one preset) from
/// `version` up to the current one. In v3 `center_speed` is a real field, so the legacy
/// per-tick conversion only runs for tables older than v3. v4 only adds the Individual bools,
/// which `Settings`' serde defaults fill, so v3 tables need no conversion.
fn migrate_table(table: &mut toml::Table, version: i64) {
    if version < 2 {
        migrate_v1_settings(table);
        migrate_v2_to_v3(table);
    } else if version < 3 {
        migrate_legacy_center_speed(table);
        migrate_v2_to_v3(table);
    }
}

fn parse_settings(text: &str) -> Result<Settings> {
    let mut table: toml::Table = toml::from_str(text)?;
    let version = match table.get("version") {
        Some(_) => table_version(&table)?,
        // Version-less files predate the version key; a `center_speed` key there is the
        // Phase 2 legacy per-tick one, so run the legacy and v2 conversions for them.
        None => {
            migrate_legacy_center_speed(&mut table);
            migrate_v2_to_v3(&mut table);
            i64::from(CONFIG_VERSION)
        }
    };
    if version > i64::from(CONFIG_VERSION) {
        bail!("config version {version} is newer than supported version {CONFIG_VERSION}");
    }
    migrate_table(&mut table, version);
    table.remove("version");
    Ok(toml::Value::Table(table).try_into()?)
}

fn parse_config(text: &str) -> Result<(Config, bool)> {
    let mut table: toml::Table = toml::from_str(text)?;
    let version = table_version(&table)?;
    if version > i64::from(CONFIG_VERSION) {
        bail!("config version {version} is newer than supported version {CONFIG_VERSION}");
    }
    let migrated = version < i64::from(CONFIG_VERSION);
    if migrated {
        migrate_table(&mut table, version);
        if let Some(presets) = table.get_mut("presets").and_then(toml::Value::as_table_mut) {
            let names: Vec<String> = presets.keys().cloned().collect();
            for name in names {
                if let Some(preset) = presets.get_mut(&name).and_then(toml::Value::as_table_mut) {
                    migrate_table(preset, version);
                }
            }
        }
        table.insert(
            "version".to_string(),
            toml::Value::Integer(i64::from(CONFIG_VERSION)),
        );
    }
    let config: Config = toml::Value::Table(table).try_into()?;
    Ok((config, migrated))
}

pub fn default_path() -> Result<PathBuf> {
    let base =
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
            PathBuf::from(xdg)
        } else if let Some(home) = std::env::var_os("HOME") {
            PathBuf::from(home).join(".config")
        } else {
            bail!("cannot locate config directory (set HOME or XDG_CONFIG_HOME)");
        };
    Ok(base.join("m2j").join("config.toml"))
}

impl Config {
    /// Loads the config file, creating it with defaults when missing.
    pub fn load_or_init(path: &Path) -> Result<Self> {
        if !path.exists() {
            let config = Self::default();
            config.save(path)?;
            return Ok(config);
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read config {}", path.display()))?;
        let (mut config, migrated) =
            parse_config(&text).with_context(|| format!("invalid config {}", path.display()))?;
        config
            .settings
            .validate()
            .with_context(|| format!("invalid config {}", path.display()))?;
        let healed = config.heal_presets();
        if migrated || healed {
            config
                .save(path)
                .with_context(|| format!("cannot save migrated config {}", path.display()))?;
        }
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).context("cannot serialize config")?;
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    }

    pub fn load_preset(&self, name: &str) -> Result<Settings> {
        let preset = self
            .presets
            .get(name)
            .cloned()
            .with_context(|| format!("preset {name:?} not found"))?;
        preset
            .validate()
            .with_context(|| format!("invalid preset {name:?}"))?;
        Ok(preset)
    }

    pub fn save_preset(&mut self, name: &str, settings: Settings) -> Result<()> {
        validate_preset_name(name)?;
        let name = name.trim();
        settings
            .validate()
            .with_context(|| format!("invalid preset {name:?}"))?;
        self.presets.insert(name.to_string(), settings);
        Ok(())
    }

    /// Removes a preset. The built-in [`DEFAULT_PRESET_NAME`] cannot be deleted, and deleting
    /// the loaded preset also clears `loaded_preset`.
    pub fn delete_preset(&mut self, name: &str) -> Result<()> {
        if name == DEFAULT_PRESET_NAME {
            bail!("the built-in {DEFAULT_PRESET_NAME:?} preset cannot be deleted");
        }
        if self.presets.remove(name).is_none() {
            bail!("preset {name:?} not found");
        }
        if self.loaded_preset.as_deref() == Some(name) {
            self.loaded_preset = None;
        }
        Ok(())
    }

    /// Restores invariants that older or hand-edited configs can break: the built-in preset
    /// exists and `loaded_preset` names a preset that is actually present. Returns whether
    /// anything changed so the caller can persist the repair.
    fn heal_presets(&mut self) -> bool {
        let mut healed = false;
        if !self.presets.contains_key(DEFAULT_PRESET_NAME) {
            self.presets
                .insert(DEFAULT_PRESET_NAME.to_string(), Settings::default());
            healed = true;
        }
        if self
            .loaded_preset
            .as_deref()
            .is_some_and(|name| !self.presets.contains_key(name))
        {
            self.loaded_preset = None;
            healed = true;
        }
        healed
    }

    /// Imports a settings TOML file as a preset named after its file stem.
    pub fn import_preset(&mut self, path: &Path) -> Result<String> {
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|stem| !stem.is_empty())
            .with_context(|| format!("cannot derive a preset name from {}", path.display()))?;
        validate_preset_name(name)?;
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read preset {}", path.display()))?;
        let settings: Settings =
            parse_settings(&text).with_context(|| format!("invalid preset {}", path.display()))?;
        settings
            .validate()
            .with_context(|| format!("invalid preset {}", path.display()))?;
        self.presets.insert(name.to_string(), settings);
        Ok(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("m2j-test-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_complete_default_config_and_roundtrips_presets() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("config.toml");

        let mut config = Config::load_or_init(&path).unwrap();
        assert_eq!(config.settings, Settings::default());
        let text = std::fs::read_to_string(&path).unwrap();
        for key in [
            "version = 4",
            "trigger = \"KEY_LEFTALT+KEY_SPACE\"",
            "trigger_mode = \"toggle\"",
            "coupled = true",
            "center_speed = 0.9",
            "center_speed_x_pct = 100.0",
            "center_speed_y_pct = 100.0",
            "center_speed_individual = true",
            "sensitivity = 1.0",
            "sensitivity_x_pct = 100.0",
            "sensitivity_y_pct = 100.0",
            "sensitivity_individual = true",
            "deadzone = 0.0",
            "invert_x = false",
            "invert_y = false",
            "smoothing = 0.0",
            "polling_hz = 500",
        ] {
            assert!(text.contains(key), "config missing {key:?}:\n{text}");
        }

        let preset = Settings {
            trigger: "KEY_F13".to_string(),
            trigger_mode: TriggerMode::Hold,
            sensitivity: 2.0,
            ..Settings::default()
        };
        config.save_preset("war-thunder", preset.clone()).unwrap();
        config.mouse = Some(SavedMouse {
            path: "/dev/input/event9".to_string(),
            name: "Test Mouse".to_string(),
        });
        config.save(&path).unwrap();

        let reloaded = Config::load_or_init(&path).unwrap();
        assert_eq!(reloaded.settings, Settings::default());
        assert_eq!(reloaded.mouse, config.mouse);
        assert_eq!(reloaded.load_preset("war-thunder").unwrap(), preset);
        assert!(reloaded.load_preset("missing").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_names_are_validated() {
        assert!(validate_preset_name("dcs").is_ok());
        assert!(validate_preset_name(" dcs ").is_ok());
        assert!(validate_preset_name("").is_err());
        assert!(validate_preset_name("   ").is_err());
        let longest = "x".repeat(PRESET_NAME_MAX_LEN);
        assert!(validate_preset_name(&longest).is_ok());
        assert!(validate_preset_name(&format!("{longest}x")).is_err());

        let mut config = Config::default();
        assert!(config.save_preset("", Settings::default()).is_err());
        assert!(
            config
                .save_preset(&format!("{longest}x"), Settings::default())
                .is_err()
        );
        assert!(
            config.save_preset(" padded ", Settings::default()).is_ok()
                && config.presets.contains_key("padded")
        );
    }

    #[test]
    fn built_in_preset_is_seeded_protected_and_loaded_preset_roundtrips() {
        let dir = temp_dir("built-in");
        let path = dir.join("config.toml");

        let mut config = Config::load_or_init(&path).unwrap();
        assert_eq!(
            config.load_preset(DEFAULT_PRESET_NAME).unwrap(),
            Settings::default()
        );
        assert!(config.delete_preset(DEFAULT_PRESET_NAME).is_err());
        assert!(config.presets.contains_key(DEFAULT_PRESET_NAME));

        // Saving under the built-in name overwrites it instead of creating a second preset.
        let modified = Settings {
            sensitivity: 3.0,
            ..Settings::default()
        };
        config
            .save_preset(DEFAULT_PRESET_NAME, modified.clone())
            .unwrap();
        assert_eq!(config.load_preset(DEFAULT_PRESET_NAME).unwrap(), modified);

        // The loaded preset persists across sessions; deleting it clears the memory.
        config.loaded_preset = Some("war-thunder".to_string());
        config
            .save_preset("war-thunder", Settings::default())
            .unwrap();
        config.save(&path).unwrap();
        let mut reloaded = Config::load_or_init(&path).unwrap();
        assert_eq!(reloaded.loaded_preset.as_deref(), Some("war-thunder"));
        reloaded.delete_preset("war-thunder").unwrap();
        assert_eq!(reloaded.loaded_preset, None);

        // A config whose loaded preset vanished self-heals to no loaded preset, and a config
        // missing the built-in gets it seeded back.
        std::fs::write(
            &path,
            "version = 4\nloaded_preset = \"gone\"\n\n[presets.other]\nsensitivity = 2.0\n",
        )
        .unwrap();
        let healed = Config::load_or_init(&path).unwrap();
        assert_eq!(healed.loaded_preset, None);
        assert!(healed.presets.contains_key(DEFAULT_PRESET_NAME));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains(DEFAULT_PRESET_NAME)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_config_fills_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("config.toml");
        std::fs::write(&path, "trigger = \"KEY_F13\"\nsensitivity_y_pct = 50\n").unwrap();

        let config = Config::load_or_init(&path).unwrap();
        assert_eq!(config.settings.trigger, "KEY_F13");
        assert_eq!(config.settings.sensitivity_y_pct, 50.0);
        assert_eq!(config.settings.sensitivity, 1.0);
        assert_eq!(config.settings.center_speed_x_pct, 100.0);
        assert_eq!(config.settings.polling_hz, 500);
        assert!(config.settings.coupled);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("version = 4")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_config_migrates_to_per_second_settings_and_saves() {
        let dir = temp_dir("legacy");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "trigger = \"KEY_F13\"\ncenter_speed = 0.04\nsmoothing = 0.99\n\n[presets.old]\ncenter_speed = 0.04\n",
        )
        .unwrap();

        let config = Config::load_or_init(&path).unwrap();
        let expected_center = 1.0 - 0.96f64.powf(60.0);
        let expected_smoothing = 0.99f64.powf(60.0);
        assert!((config.settings.center_speed - expected_center).abs() < 1e-9);
        assert_eq!(config.settings.center_speed_x_pct, 100.0);
        assert_eq!(config.settings.center_speed_y_pct, 100.0);
        assert!((config.settings.smoothing - expected_smoothing).abs() < 1e-9);
        let preset = config.load_preset("old").unwrap();
        assert!((preset.center_speed - expected_center).abs() < 1e-9);
        assert_eq!(preset.center_speed_x_pct, 100.0);
        assert_eq!(preset.center_speed_y_pct, 100.0);

        // Migration is persisted as v4, so a reload does not convert the values again.
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("version = 4"));
        let reloaded = Config::load_or_init(&path).unwrap();
        assert_eq!(reloaded.settings, config.settings);
        assert_eq!(reloaded.load_preset("old").unwrap(), preset);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_per_axis_center_speed_is_migrated() {
        let dir = temp_dir("legacy-axes");
        let path = dir.join("config.toml");
        std::fs::write(&path, "center_speed_x = 0.04\ncenter_speed_y = 0.02\n").unwrap();

        let config = Config::load_or_init(&path).unwrap();
        let expected_x = 1.0 - 0.96f64.powf(60.0);
        let expected_y = 1.0 - 0.98f64.powf(60.0);
        assert!((config.settings.center_speed - expected_x).abs() < 1e-9);
        assert_eq!(config.settings.center_speed_x_pct, 100.0);
        assert!(
            (config.settings.center_speed_y_pct - expected_y / expected_x * 100.0).abs() < 1e-9
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_config_migrates_per_axis_values_to_general_and_percentages() {
        let dir = temp_dir("v2-axes");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "version = 2\nsensitivity_x = 2.0\nsensitivity_y = 0.5\ncenter_speed_x = 0.8\ncenter_speed_y = 0.2\n",
        )
        .unwrap();

        let config = Config::load_or_init(&path).unwrap();
        assert_eq!(config.settings.sensitivity, 2.0);
        assert_eq!(config.settings.sensitivity_x_pct, 100.0);
        assert_eq!(config.settings.sensitivity_y_pct, 25.0);
        assert!((config.settings.center_speed - 0.8).abs() < 1e-9);
        assert_eq!(config.settings.center_speed_x_pct, 100.0);
        assert!((config.settings.center_speed_y_pct - 25.0).abs() < 1e-9);

        // Migration is persisted, so a reload does not convert the values again.
        let reloaded = Config::load_or_init(&path).unwrap();
        assert_eq!(reloaded.settings, config.settings);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_partial_axis_migration_fills_missing_axis_from_default() {
        let dir = temp_dir("v2-partial");
        let path = dir.join("config.toml");
        std::fs::write(&path, "version = 2\nsensitivity_x = 2.0\n").unwrap();

        let config = Config::load_or_init(&path).unwrap();
        // Missing y axis falls back to the v2 default of 1.0 before the ratio math.
        assert_eq!(config.settings.sensitivity, 2.0);
        assert_eq!(config.settings.sensitivity_x_pct, 100.0);
        assert_eq!(config.settings.sensitivity_y_pct, 50.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v3_config_keeps_values_and_gains_individual_flag_defaults() {
        let dir = temp_dir("v3-flags");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "version = 3\nsensitivity = 2.5\nsensitivity_y_pct = 40\ncenter_speed = 0.75\ncenter_speed_y_pct = 120\n",
        )
        .unwrap();

        let config = Config::load_or_init(&path).unwrap();
        // The v3 values must survive untouched: the general center_speed is a real field in v3,
        // so the per-tick legacy conversion must not run for it.
        assert_eq!(config.settings.sensitivity, 2.5);
        assert_eq!(config.settings.sensitivity_y_pct, 40.0);
        assert_eq!(config.settings.center_speed, 0.75);
        assert_eq!(config.settings.center_speed_y_pct, 120.0);
        // v3 files always applied the percentages, so the flags default to on.
        assert!(config.settings.sensitivity_individual);
        assert!(config.settings.center_speed_individual);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_preset_reads_settings_file() {
        let dir = temp_dir("import");
        let path = dir.join("config.toml");
        let preset_file = dir.join("dcs.toml");
        std::fs::write(&preset_file, "trigger = \"BTN_EXTRA\"\ndeadzone = 0.05\n").unwrap();

        let mut config = Config::load_or_init(&path).unwrap();
        let name = config.import_preset(&preset_file).unwrap();
        assert_eq!(name, "dcs");
        let imported = config.load_preset("dcs").unwrap();
        assert_eq!(imported.trigger, "BTN_EXTRA");
        assert_eq!(imported.deadzone, 0.05);
        assert_eq!(imported.polling_hz, 500);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exported_preset_toml_roundtrips_through_import() {
        let dir = temp_dir("export");
        let path = dir.join("config.toml");
        let preset_file = dir.join("exported.toml");
        let settings = Settings {
            trigger: "BTN_SIDE".to_string(),
            sensitivity: 1.5,
            sensitivity_y_pct: 50.0,
            ..Settings::default()
        };
        std::fs::write(&preset_file, settings.to_preset_toml().unwrap()).unwrap();

        let mut config = Config::load_or_init(&path).unwrap();
        config.import_preset(&preset_file).unwrap();
        assert_eq!(config.load_preset("exported").unwrap(), settings);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_rejects_bad_values() {
        let mut settings = Settings::default();
        settings.validate().unwrap();

        let bad = [
            Settings {
                sensitivity: 0.0,
                ..Settings::default()
            },
            Settings {
                sensitivity: f64::NAN,
                ..Settings::default()
            },
            Settings {
                sensitivity_x_pct: 250.0,
                ..Settings::default()
            },
            Settings {
                center_speed_x_pct: f64::NAN,
                ..Settings::default()
            },
            Settings {
                center_speed: 1.5,
                ..Settings::default()
            },
            Settings {
                deadzone: 0.96,
                ..Settings::default()
            },
            Settings {
                smoothing: 1.0,
                ..Settings::default()
            },
            Settings {
                polling_hz: 0,
                ..Settings::default()
            },
            Settings {
                trigger: "NOT_A_KEY".to_string(),
                ..Settings::default()
            },
        ];
        for settings in bad {
            assert!(
                settings.validate().is_err(),
                "{settings:?} should be rejected"
            );
        }

        settings.deadzone = 0.95;
        settings.validate().unwrap();
        // An empty trigger means "no trigger set" and is valid.
        settings.trigger = String::new();
        settings.validate().unwrap();
        settings.trigger = "KEY_F13".to_string();
        // A 0% axis is allowed (it disables the axis).
        settings.sensitivity_x_pct = 0.0;
        settings.validate().unwrap();
    }
}
