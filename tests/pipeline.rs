//! End-to-end check that never touches the real mouse: a fake uinput mouse feeds `m2j`,
//! which must expose a virtual joystick whose axes follow the injected motion.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{
    AbsoluteAxisCode, AttributeSet, BusType, Device, EventType, InputEvent, InputId, KeyCode,
    RelativeAxisCode,
};

const JOYSTICK_NAME: &str = "M2J Virtual Joystick";

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn find_device(name: &str) -> Option<PathBuf> {
    evdev::enumerate()
        .find(|(_, device)| device.name() == Some(name))
        .map(|(path, _)| path)
}

/// Waits until a device with this name exists and is openable by us (udev permissions lag).
fn wait_open_device(name: &str, timeout: Duration) -> Option<(PathBuf, Device)> {
    let start = Instant::now();
    loop {
        if let Some(path) = find_device(name)
            && let Ok(device) = Device::open(&path)
        {
            return Some((path, device));
        }
        if start.elapsed() > timeout {
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn fake_mouse() -> (PathBuf, VirtualDevice) {
    let mut buttons = AttributeSet::<KeyCode>::new();
    buttons.insert(KeyCode::BTN_LEFT);
    buttons.insert(KeyCode::BTN_RIGHT);
    buttons.insert(KeyCode::BTN_MIDDLE);

    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    axes.insert(RelativeAxisCode::REL_X);
    axes.insert(RelativeAxisCode::REL_Y);

    let mut mouse = VirtualDevice::builder()
        .unwrap()
        .name("M2J Test Mouse")
        .input_id(InputId::new(BusType::BUS_USB, 0x1234, 0x5678, 1))
        .with_keys(&buttons)
        .unwrap()
        .with_relative_axes(&axes)
        .unwrap()
        .build()
        .unwrap();

    let path = mouse
        .enumerate_dev_nodes_blocking()
        .unwrap()
        .next()
        .unwrap()
        .unwrap();

    // Give udev a moment to set permissions on the fresh node.
    thread::sleep(Duration::from_millis(200));
    (path, mouse)
}

fn axis_event(axis: RelativeAxisCode, delta: i32) -> InputEvent {
    InputEvent::new(EventType::RELATIVE.0, axis.0, delta)
}

fn expect_event(rx: &mpsc::Receiver<InputEvent>, event_type: EventType, code: u16, value: i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(event)
                if event.event_type() == event_type
                    && event.code() == code
                    && event.value() == value =>
            {
                return;
            }
            Ok(_) => {}
            Err(err) => panic!("expected {event_type:?} code {code:#x} = {value}: {err}"),
        }
    }
}

#[test]
fn mouse_motion_becomes_joystick_deflection() {
    let (mouse_path, mut mouse) = fake_mouse();

    let child = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_m2j"))
            .arg("--device")
            .arg(&mouse_path)
            .arg("--sensitivity")
            .arg("2")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );

    let (joystick_path, joystick) =
        wait_open_device(JOYSTICK_NAME, Duration::from_secs(5)).expect("m2j created no joystick");

    // The Xbox 360 identity is what makes SDL/Steam recognise it as a gamepad.
    let id = joystick.input_id();
    assert_eq!((id.vendor(), id.product()), (0x045e, 0x028e));

    // udev must tag it as a joystick, otherwise Steam/games won't treat it as one.
    let udevadm = Command::new("udevadm")
        .args(["info", "--query=property", "--name"])
        .arg(&joystick_path)
        .output()
        .unwrap();
    let properties = String::from_utf8_lossy(&udevadm.stdout);
    assert!(
        properties.contains("ID_INPUT_JOYSTICK=1"),
        "virtual device is not tagged as a joystick:\n{properties}"
    );

    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut joystick = joystick;
        while let Ok(events) = joystick.fetch_events() {
            for event in events {
                if tx.send(event).is_err() {
                    return;
                }
            }
        }
    });

    // sensitivity 2.0: 10 counts * 16 units * 2 = 320
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 320);

    // mouse down = stick back; 5 counts * 16 * 2 = 160
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_Y, 5)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_Y.0, 160);

    // accumulated movement: 320 + 5 * 16 * 2 = 480
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 5)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 480);

    // LMB becomes the pad's A button
    mouse
        .emit(&[InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.0, 1)])
        .unwrap();
    expect_event(&rx, EventType::KEY, KeyCode::BTN_SOUTH.0, 1);

    drop(child); // kills m2j -> ungrab + virtual device removed
    let _ = reader.join();
}
