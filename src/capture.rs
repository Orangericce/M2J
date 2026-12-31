//! Finding and reading physical mice through evdev.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use evdev::{Device, KeyCode, RelativeAxisCode};

use crate::output;

pub struct MouseInfo {
    pub path: PathBuf,
    pub name: String,
    pub is_mouse: bool,
}

/// A device is treated as a mouse if it reports relative X/Y motion and a left button.
pub fn is_mouse(device: &Device) -> bool {
    let has_motion = device.supported_relative_axes().is_some_and(|axes| {
        axes.contains(RelativeAxisCode::REL_X) && axes.contains(RelativeAxisCode::REL_Y)
    });
    let has_left = device
        .supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::BTN_LEFT));
    has_motion && has_left
}

pub fn list_devices() -> Vec<MouseInfo> {
    evdev::enumerate()
        .map(|(path, device)| MouseInfo {
            name: device.name().unwrap_or("(unknown)").to_string(),
            is_mouse: is_mouse(&device),
            path,
        })
        .collect()
}

fn by_id_mouse_paths() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/dev/input/by-id") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with("-event-mouse")
        })
        .filter_map(|entry| std::fs::canonicalize(entry.path()).ok())
        .collect()
}

/// The mouse used when none is specified: a real (USB/Bluetooth) mouse listed under
/// `/dev/input/by-id` wins over internal touchpad emulation nodes.
pub fn default_mouse_path(devices: &[MouseInfo]) -> Option<PathBuf> {
    let external = by_id_mouse_paths();
    let mut mice = devices.iter().filter(|info| info.is_mouse);
    let first = mice.next()?;
    let preferred = devices
        .iter()
        .filter(|info| info.is_mouse)
        .find(|info| external.contains(&info.path));
    Some(preferred.unwrap_or(first).path.clone())
}

/// Picks the mouse to use: the saved path when its device name still matches, otherwise a
/// uniquely named mouse at a new event path, otherwise the default auto-pick.
pub fn pick_mouse_path(devices: &[MouseInfo], saved: Option<(&str, &str)>) -> Option<PathBuf> {
    if let Some((saved_path, saved_name)) = saved {
        let mice = || devices.iter().filter(|info| info.is_mouse);
        if let Some(info) =
            mice().find(|info| info.path == Path::new(saved_path) && info.name == saved_name)
        {
            return Some(info.path.clone());
        }
        let mut same_name = mice().filter(|info| info.name == saved_name);
        if let (Some(only), None) = (same_name.next(), same_name.next()) {
            return Some(only.path.clone());
        }
    }
    default_mouse_path(devices)
}

fn same_device(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Opens every other input device that can produce one of the trigger keys, so keyboard
/// triggers and mouse+keyboard combos work without hardcoding device names.
pub fn open_trigger_devices(mouse_path: &Path, keys: &[KeyCode]) -> Vec<Device> {
    open_trigger_devices_opt(Some(mouse_path), keys)
}

/// Like [`open_trigger_devices`], but without a mouse path to exclude (the UI may run with no
/// mouse selected yet).
pub fn open_trigger_devices_opt(mouse_path: Option<&Path>, keys: &[KeyCode]) -> Vec<Device> {
    evdev::enumerate()
        .filter(|(path, _)| mouse_path.is_none_or(|mouse_path| !same_device(path, mouse_path)))
        .filter(|(_, device)| {
            device
                .supported_keys()
                .is_some_and(|supported| keys.iter().any(|key| supported.contains(*key)))
        })
        .map(|(_, device)| device)
        .collect()
}

/// Opens every key-capable input device except the selected mouse (handled separately) and
/// M2J's own virtual joystick, for the trigger capture widget.
pub fn open_capture_devices(mouse_path: Option<&Path>) -> Vec<Device> {
    evdev::enumerate()
        .filter(|(path, _)| mouse_path.is_none_or(|mouse_path| !same_device(path, mouse_path)))
        .filter(|(_, device)| device.name() != Some(output::DEVICE_NAME))
        .filter(|(_, device)| {
            device
                .supported_keys()
                .is_some_and(|keys| keys.iter().next().is_some())
        })
        .map(|(_, device)| device)
        .collect()
}

/// Opens the requested mouse: a `/dev/input/eventN` path, or the single mouse whose name
/// contains `spec` (case-insensitive). Without `spec`, the saved mouse is used if its name
/// still matches its path (or it is the only mouse with that name), else the default mouse.
pub fn open_mouse(spec: Option<&str>, saved: Option<(&str, &str)>) -> Result<(PathBuf, Device)> {
    let Some(spec) = spec else {
        let devices = list_devices();
        let Some(path) = pick_mouse_path(&devices, saved) else {
            bail!("no mouse found (need read access to /dev/input: join the `input` group)");
        };
        let device = Device::open(&path)
            .map_err(|err| anyhow::anyhow!("cannot open {}: {err}", path.display()))?;
        return Ok((path, device));
    };

    if spec.contains('/') {
        let device =
            Device::open(spec).map_err(|err| anyhow::anyhow!("cannot open {spec}: {err}"))?;
        if !is_mouse(&device) {
            bail!("{spec} does not report relative X/Y motion with a left button — not a mouse");
        }
        return Ok((PathBuf::from(spec), device));
    }

    let needle = spec.to_lowercase();
    let matches: Vec<MouseInfo> = list_devices()
        .into_iter()
        .filter(|info| info.is_mouse && info.name.to_lowercase().contains(&needle))
        .collect();
    match matches.as_slice() {
        [] => bail!("no mouse name contains {spec:?} (try --list)"),
        [one] => Ok((one.path.clone(), Device::open(&one.path)?)),
        many => {
            let paths: Vec<String> = many
                .iter()
                .map(|info| format!("{} ({})", info.path.display(), info.name))
                .collect();
            bail!("{spec:?} is ambiguous: {}", paths.join(", "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse(path: &str, name: &str) -> MouseInfo {
        MouseInfo {
            path: PathBuf::from(path),
            name: name.to_string(),
            is_mouse: true,
        }
    }

    #[test]
    fn saved_mouse_matches_path_and_name() {
        let devices = vec![
            mouse("/dev/input/event1", "Mouse A"),
            mouse("/dev/input/event2", "Mouse B"),
        ];
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event2", "Mouse B"))),
            Some(PathBuf::from("/dev/input/event2"))
        );
    }

    #[test]
    fn saved_mouse_finds_unique_name_at_new_event_path() {
        let devices = vec![
            mouse("/dev/input/event1", "Mouse A"),
            mouse("/dev/input/event2", "Mouse B"),
        ];
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event99", "Mouse B"))),
            Some(PathBuf::from("/dev/input/event2"))
        );
    }

    #[test]
    fn mismatched_saved_mouse_falls_back_to_default() {
        let devices = vec![
            mouse("/dev/input/event1", "Mouse A"),
            mouse("/dev/input/event2", "Mouse B"),
        ];
        // Name matches another device at a different path, so that device wins.
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event1", "Mouse B"))),
            Some(PathBuf::from("/dev/input/event2"))
        );
        // Path exists but name mismatches and the saved name is gone: auto-pick.
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event1", "Gone"))),
            Some(PathBuf::from("/dev/input/event1"))
        );
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event99", "Gone"))),
            Some(PathBuf::from("/dev/input/event1"))
        );
    }

    #[test]
    fn ambiguous_saved_name_falls_back_to_default() {
        let devices = vec![
            mouse("/dev/input/event1", "Same Mouse"),
            mouse("/dev/input/event2", "Same Mouse"),
        ];
        assert_eq!(
            pick_mouse_path(&devices, Some(("/dev/input/event99", "Same Mouse"))),
            Some(PathBuf::from("/dev/input/event1"))
        );
    }
}
