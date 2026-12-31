//! Persistent settings, TOML config file and named presets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::trigger;

/// Bumped when settings semantics change; v1 stored center/smoothing per 60 Hz tick.
const CONFIG_VERSION: u32 = 2;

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
    pub center_speed_x: f64,
    pub center_speed_y: f64,
    pub sensitivity_x: f64,
    pub sensitivity_y: f64,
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
            center_speed_x: 0.9,
            center_speed_y: 0.9,
            sensitivity_x: 1.0,
            sensitivity_y: 1.0,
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
        for (name, value) in [
            ("sensitivity_x", self.sensitivity_x),
            ("sensitivity_y", self.sensitivity_y),
        ] {
            if !value.is_finite() || value <= 0.0 {
                bail!("{name} must be a finite number > 0");
            }
        }
        for (name, value) in [
            ("center_speed_x", self.center_speed_x),
            ("center_speed_y", self.center_speed_y),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                bail!("{name} must be between 0 and 1");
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
}

/// Last mouse selected (by evdev path and device name), remembered across launches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedMouse {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub version: u32,
    #[serde(flatten)]
    pub settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse: Option<SavedMouse>,
    #[serde(default)]
    pub presets: BTreeMap<String, Settings>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            settings: Settings::default(),
            mouse: None,
            presets: BTreeMap::new(),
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

fn table_version(table: &toml::Table) -> Result<i64> {
    match table.get("version") {
        Some(value) => value
            .as_integer()
            .context("config version must be an integer"),
        None => Ok(1),
    }
}

fn parse_settings(text: &str) -> Result<Settings> {
    let mut table: toml::Table = toml::from_str(text)?;
    let version = match table.get("version") {
        Some(_) => table_version(&table)?,
        None => i64::from(CONFIG_VERSION),
    };
    if version > i64::from(CONFIG_VERSION) {
        bail!("config version {version} is newer than supported version {CONFIG_VERSION}");
    }
    if version < i64::from(CONFIG_VERSION) {
        migrate_v1_settings(&mut table);
    } else {
        migrate_legacy_center_speed(&mut table);
    }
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
        migrate_v1_settings(&mut table);
        if let Some(presets) = table.get_mut("presets").and_then(toml::Value::as_table_mut) {
            let names: Vec<String> = presets.keys().cloned().collect();
            for name in names {
                if let Some(preset) = presets.get_mut(&name).and_then(toml::Value::as_table_mut) {
                    migrate_v1_settings(preset);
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
        let (config, migrated) =
            parse_config(&text).with_context(|| format!("invalid config {}", path.display()))?;
        config
            .settings
            .validate()
            .with_context(|| format!("invalid config {}", path.display()))?;
        if migrated {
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
        let name = name.trim();
        if name.is_empty() {
            bail!("preset name cannot be empty");
        }
        settings
            .validate()
            .with_context(|| format!("invalid preset {name:?}"))?;
        self.presets.insert(name.to_string(), settings);
        Ok(())
    }

    /// Imports a settings TOML file as a preset named after its file stem.
    pub fn import_preset(&mut self, path: &Path) -> Result<String> {
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::trim)
            .filter(|stem| !stem.is_empty())
            .with_context(|| format!("cannot derive a preset name from {}", path.display()))?;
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
            "version = 2",
            "trigger = \"KEY_LEFTALT+KEY_SPACE\"",
            "trigger_mode = \"toggle\"",
            "coupled = true",
            "center_speed_x = 0.9",
            "center_speed_y = 0.9",
            "sensitivity_x = 1.0",
            "sensitivity_y = 1.0",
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
            sensitivity_x: 2.0,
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
    fn partial_config_fills_defaults() {
        let dir = temp_dir("partial");
        let path = dir.join("config.toml");
        std::fs::write(&path, "trigger = \"KEY_F13\"\nsensitivity_y = 0.5\n").unwrap();

        let config = Config::load_or_init(&path).unwrap();
        assert_eq!(config.settings.trigger, "KEY_F13");
        assert_eq!(config.settings.sensitivity_y, 0.5);
        assert_eq!(config.settings.center_speed_x, 0.9);
        assert_eq!(config.settings.polling_hz, 500);
        assert!(config.settings.coupled);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("version = 2")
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
        assert!((config.settings.center_speed_x - expected_center).abs() < 1e-9);
        assert!((config.settings.center_speed_y - expected_center).abs() < 1e-9);
        assert!((config.settings.smoothing - expected_smoothing).abs() < 1e-9);
        let preset = config.load_preset("old").unwrap();
        assert!((preset.center_speed_x - expected_center).abs() < 1e-9);
        assert!((preset.center_speed_y - expected_center).abs() < 1e-9);

        // Migration is persisted as v2, so a reload does not convert the values again.
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("version = 2"));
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
        assert!((config.settings.center_speed_x - (1.0 - 0.96f64.powf(60.0))).abs() < 1e-9);
        assert!((config.settings.center_speed_y - (1.0 - 0.98f64.powf(60.0))).abs() < 1e-9);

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
    fn validation_rejects_bad_values() {
        let mut settings = Settings::default();
        settings.validate().unwrap();

        let bad = [
            Settings {
                sensitivity_x: 0.0,
                ..Settings::default()
            },
            Settings {
                sensitivity_y: f64::NAN,
                ..Settings::default()
            },
            Settings {
                center_speed_x: 1.5,
                ..Settings::default()
            },
            Settings {
                center_speed_y: f64::NAN,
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
    }
}
