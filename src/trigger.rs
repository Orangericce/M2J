//! Trigger parsing (single key, mouse button, or combo) and combo matching.

use std::collections::HashSet;
use std::str::FromStr;

use anyhow::{Result, bail};
use evdev::KeyCode;

/// Parses `"BTN_SIDE"` or a combo like `"KEY_LEFTALT+BTN_SIDE"`.
pub fn parse_keys(spec: &str) -> Result<Vec<KeyCode>> {
    let mut keys = Vec::new();
    for part in spec.split('+') {
        let name = part.trim();
        if name.is_empty() {
            bail!("trigger {spec:?} has an empty key");
        }
        let key = KeyCode::from_str(&name.to_ascii_uppercase()).map_err(|_| {
            anyhow::anyhow!(
                "unknown trigger key {name:?} (use evdev names like KEY_F13 or BTN_SIDE)"
            )
        })?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        bail!("trigger cannot be empty");
    }
    Ok(keys)
}

pub fn format_keys(keys: &[KeyCode]) -> String {
    keys.iter()
        .map(|key| format!("{key:?}"))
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

/// True once every trigger key is held on at least one watched device.
pub fn combo_complete(keys: &[KeyCode], pressed_by_device: &[HashSet<KeyCode>]) -> bool {
    keys.iter().all(|key| {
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
            "KEY_LEFTALT+BTN_SIDE"
        );
    }

    #[test]
    fn rejects_bad_triggers() {
        assert!(parse_keys("").is_err());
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
