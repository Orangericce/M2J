//! The uinput virtual joystick games see.
//!
//! SDL (used by Steam and most games) only treats a device as a gamepad when its
//! USB vendor/product GUID is in its controller database. We therefore identify as a
//! wired Xbox 360 pad (045e:028e, bcdDevice 0x0114) with the standard xpad layout.

use std::path::PathBuf;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, InputId, KeyCode, UinputAbsSetup};

use crate::mapping::{AXIS_MAX, AXIS_MIN, BUTTON_MAP};

pub const DEVICE_NAME: &str = "M2J Virtual Joystick";
const XBOX360_VENDOR: u16 = 0x045e; // Microsoft
const XBOX360_PRODUCT: u16 = 0x028e; // Xbox 360 wired controller
const XBOX360_VERSION: u16 = 0x0114;

const EXTRA_BUTTONS: [KeyCode; 11] = [
    KeyCode::BTN_TL,
    KeyCode::BTN_TR,
    KeyCode::BTN_SELECT,
    KeyCode::BTN_START,
    KeyCode::BTN_MODE,
    KeyCode::BTN_THUMBL,
    KeyCode::BTN_THUMBR,
    KeyCode::BTN_DPAD_UP,
    KeyCode::BTN_DPAD_DOWN,
    KeyCode::BTN_DPAD_LEFT,
    KeyCode::BTN_DPAD_RIGHT,
];

fn axes() -> Vec<(AbsoluteAxisCode, AbsInfo)> {
    let stick = AbsInfo::new(0, AXIS_MIN, AXIS_MAX, 0, 0, 0);
    let trigger = AbsInfo::new(0, 0, 255, 0, 0, 0);
    let hat = AbsInfo::new(0, -1, 1, 0, 0, 0);
    vec![
        (AbsoluteAxisCode::ABS_X, stick),
        (AbsoluteAxisCode::ABS_Y, stick),
        (AbsoluteAxisCode::ABS_RX, stick),
        (AbsoluteAxisCode::ABS_RY, stick),
        (AbsoluteAxisCode::ABS_Z, trigger),
        (AbsoluteAxisCode::ABS_RZ, trigger),
        (AbsoluteAxisCode::ABS_HAT0X, hat),
        (AbsoluteAxisCode::ABS_HAT0Y, hat),
    ]
}

pub fn create_joystick() -> Result<VirtualDevice> {
    let mut buttons = AttributeSet::<KeyCode>::new();
    for (_, joystick_button) in BUTTON_MAP {
        buttons.insert(joystick_button);
    }
    for button in EXTRA_BUTTONS {
        buttons.insert(button);
    }

    let mut builder = VirtualDevice::builder()
        .context("cannot open /dev/uinput (join the `input` group)")?
        .name(DEVICE_NAME)
        .input_id(InputId::new(
            BusType::BUS_USB,
            XBOX360_VENDOR,
            XBOX360_PRODUCT,
            XBOX360_VERSION,
        ))
        .with_keys(&buttons)?;
    for (code, info) in axes() {
        builder = builder.with_absolute_axis(&UinputAbsSetup::new(code, info))?;
    }
    builder
        .build()
        .context("failed to create the uinput joystick")
}

/// The `/dev/input/eventN` node created for the virtual device.
pub fn device_node(device: &mut VirtualDevice) -> Option<PathBuf> {
    device.enumerate_dev_nodes_blocking().ok()?.next()?.ok()
}
