//! The uinput virtual joystick games see.
//!
//! It presents as its own generic Linux joystick (two axes, five buttons) instead of
//! impersonating a known controller, so joystick setup shows exactly the controls M2J emits.

use std::path::PathBuf;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, InputId, KeyCode, UinputAbsSetup};

use crate::mapping::{AXIS_MAX, AXIS_MIN, BUTTON_MAP};

pub const DEVICE_NAME: &str = "M2J Virtual Joystick";
const VENDOR_ID: u16 = 0x4d32; // "M2"
const PRODUCT_ID: u16 = 0x4a32; // "J2"
const VERSION: u16 = 0x0100;

pub fn create_joystick() -> Result<VirtualDevice> {
    let mut buttons = AttributeSet::<KeyCode>::new();
    for (_, joystick_button) in BUTTON_MAP {
        buttons.insert(joystick_button);
    }

    let axis = AbsInfo::new(0, AXIS_MIN, AXIS_MAX, 0, 0, 0);

    VirtualDevice::builder()
        .context("cannot open /dev/uinput (join the `input` group)")?
        .name(DEVICE_NAME)
        .input_id(InputId::new(
            BusType::BUS_USB,
            VENDOR_ID,
            PRODUCT_ID,
            VERSION,
        ))
        .with_keys(&buttons)?
        .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_X, axis))?
        .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisCode::ABS_Y, axis))?
        .build()
        .context("failed to create the uinput joystick")
}

/// The `/dev/input/eventN` node created for the virtual device.
pub fn device_node(device: &mut VirtualDevice) -> Option<PathBuf> {
    device.enumerate_dev_nodes_blocking().ok()?.next()?.ok()
}
