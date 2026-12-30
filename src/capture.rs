//! Finding and reading physical mice through evdev.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use evdev::{Device, KeyCode, RelativeAxisCode};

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
    evdev::enumerate()
        .filter(|(path, _)| !same_device(path, mouse_path))
        .filter(|(_, device)| {
            device
                .supported_keys()
                .is_some_and(|supported| keys.iter().any(|key| supported.contains(*key)))
        })
        .map(|(_, device)| device)
        .collect()
}

/// Opens the requested mouse: a `/dev/input/eventN` path, or the single device whose name
/// contains `spec` (case-insensitive). Without `spec`, the default mouse is used.
pub fn open_mouse(spec: Option<&str>) -> Result<(PathBuf, Device)> {
    let Some(spec) = spec else {
        let Some(path) = default_mouse_path(&list_devices()) else {
            bail!("no mouse found (need read access to /dev/input: join the `input` group)");
        };
        let device = Device::open(&path)?;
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
        .filter(|info| info.name.to_lowercase().contains(&needle))
        .collect();
    match matches.as_slice() {
        [] => bail!("no input device name contains {spec:?} (try --list)"),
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
