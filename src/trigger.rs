//! Trigger parsing (single key, mouse button, or combo) and combo matching.

use std::collections::HashSet;
use std::str::FromStr;

use anyhow::{Result, bail};
use evdev::KeyCode;

/// Friendly display names for the keys most likely to appear in a trigger. Anything unmapped
/// formats and parses as its plain evdev name, so the two directions stay inverse.
const FRIENDLY: &[(KeyCode, &str)] = &[
    (KeyCode::KEY_DELETE, "Del"),
    (KeyCode::KEY_SPACE, "Space"),
    (KeyCode::KEY_ENTER, "Enter"),
    (KeyCode::KEY_BACKSPACE, "Backspace"),
    (KeyCode::KEY_TAB, "Tab"),
    (KeyCode::KEY_ESC, "Esc"),
    (KeyCode::KEY_LEFTCTRL, "Left Ctrl"),
    (KeyCode::KEY_LEFTSHIFT, "Left Shift"),
    (KeyCode::KEY_LEFTALT, "Left Alt"),
    (KeyCode::KEY_RIGHTCTRL, "Right Ctrl"),
    (KeyCode::KEY_RIGHTSHIFT, "Right Shift"),
    (KeyCode::KEY_RIGHTALT, "Right Alt"),
    (KeyCode::BTN_LEFT, "Left mouse"),
    (KeyCode::BTN_RIGHT, "Right mouse"),
    (KeyCode::BTN_MIDDLE, "Middle mouse"),
    (KeyCode::BTN_SIDE, "Side mouse"),
    (KeyCode::BTN_EXTRA, "Extra mouse"),
];

fn friendly_name(key: KeyCode) -> String {
    FRIENDLY
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, name)| (*name).to_string())
        .unwrap_or_else(|| format!("{key:?}"))
}

/// Maps a friendly name like `"Left mouse"` to its evdev name; unknown names pass through
/// unchanged (uppercased) for `KeyCode::from_str`.
fn resolve_key_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    FRIENDLY
        .iter()
        .find(|(_, friendly)| friendly.to_ascii_lowercase() == lower)
        .map(|(key, _)| format!("{key:?}"))
        .unwrap_or_else(|| name.to_ascii_uppercase())
}

/// Parses `"BTN_SIDE"`, a combo like `"KEY_LEFTALT+BTN_SIDE"`, or friendly names like
/// `"Left Alt+Space"`. An empty (or blank) spec means "no trigger set" and yields no keys.
pub fn parse_keys(spec: &str) -> Result<Vec<KeyCode>> {
    if spec.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut keys = Vec::new();
    for part in spec.split('+') {
        let name = part.trim();
        if name.is_empty() {
            bail!("trigger {spec:?} has an empty key");
        }
        let key = KeyCode::from_str(&resolve_key_name(name)).map_err(|_| {
            anyhow::anyhow!(
                "unknown trigger key {name:?} (use evdev names like KEY_F13 or BTN_SIDE)"
            )
        })?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

pub fn format_keys(keys: &[KeyCode]) -> String {
    keys.iter()
        .map(|key| friendly_name(*key))
        .collect::<Vec<_>>()
        .join("+")
}

#[derive(Clone, Debug)]
pub struct Trigger {
    keys: Vec<KeyCode>,
}

impl Trigger {
    pub fn parse(spec: &str) -> Result<Self> {
        Ok(Self {
            keys: parse_keys(spec)?,
        })
    }

    pub fn keys(&self) -> &[KeyCode] {
        &self.keys
    }

    pub fn label(&self) -> String {
        format_keys(&self.keys)
    }

    pub fn is_trigger_key(&self, key: KeyCode) -> bool {
        self.keys.contains(&key)
    }
}

/// True once every trigger key is held on at least one watched device. An empty trigger (no
/// trigger set) is never complete, so the joystick stays inactive until it is re-bound.
pub fn combo_complete(keys: &[KeyCode], pressed_by_device: &[HashSet<KeyCode>]) -> bool {
    !keys.is_empty()
        && keys.iter().all(|key| {
            pressed_by_device
                .iter()
                .any(|pressed| pressed.contains(key))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_and_combo() {
        assert_eq!(parse_keys("BTN_SIDE").unwrap(), vec![KeyCode::BTN_SIDE]);
        assert_eq!(
            parse_keys(" key_leftalt + BTN_SIDE ").unwrap(),
            vec![KeyCode::KEY_LEFTALT, KeyCode::BTN_SIDE]
        );
        assert_eq!(
            parse_keys("KEY_LEFTALT+KEY_LEFTALT").unwrap(),
            vec![KeyCode::KEY_LEFTALT]
        );
        assert_eq!(
            format_keys(&[KeyCode::KEY_LEFTALT, KeyCode::BTN_SIDE]),
            "Left Alt+Side mouse"
        );
    }

    #[test]
    fn empty_trigger_means_not_set() {
        assert_eq!(parse_keys("").unwrap(), Vec::new());
        assert_eq!(parse_keys("   ").unwrap(), Vec::new());
        assert_eq!(format_keys(&[]), "");
        assert!(!combo_complete(&[], &[HashSet::new()]));
    }

    #[test]
    fn friendly_labels_round_trip() {
        for spec in ["Del", "Space", "Left mouse", "Left Alt+Space", "left mouse"] {
            let keys = parse_keys(spec).unwrap();
            assert!(!keys.is_empty(), "{spec:?}");
            assert_eq!(
                parse_keys(&format_keys(&keys)).unwrap(),
                keys,
                "round trip failed for {spec:?}"
            );
        }
        assert_eq!(format_keys(&[KeyCode::KEY_DELETE]), "Del");
        assert_eq!(format_keys(&[KeyCode::KEY_SPACE]), "Space");
        assert_eq!(format_keys(&[KeyCode::BTN_LEFT]), "Left mouse");
        // Unmapped keys keep their evdev names in both directions.
        assert_eq!(format_keys(&[KeyCode::KEY_F13]), "KEY_F13");
        assert_eq!(
            parse_keys("KEY_F13+BTN_EXTRA").unwrap(),
            vec![KeyCode::KEY_F13, KeyCode::BTN_EXTRA]
        );
    }

    #[test]
    fn rejects_bad_triggers() {
        assert!(parse_keys("BTN_SIDE+").is_err());
        assert!(parse_keys("NOT_A_KEY").is_err());
        assert!(Trigger::parse("KEY_FOOBAR").is_err());
    }

    #[test]
    fn combo_spans_devices() {
        let keys = [KeyCode::KEY_LEFTALT, KeyCode::BTN_SIDE];
        let mut mouse = HashSet::new();
        let mut keyboard = HashSet::new();

        mouse.insert(KeyCode::BTN_SIDE);
        assert!(!combo_complete(&keys, &[mouse.clone(), keyboard.clone()]));

        keyboard.insert(KeyCode::KEY_LEFTALT);
        assert!(combo_complete(&keys, &[mouse.clone(), keyboard.clone()]));

        keyboard.remove(&KeyCode::KEY_LEFTALT);
        assert!(!combo_complete(&keys, &[mouse, keyboard]));
    }
}
