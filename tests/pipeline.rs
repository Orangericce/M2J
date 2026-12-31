//! End-to-end checks that never touch the real mouse: fake uinput mice/keyboards feed `m2j`,
//! which must expose a virtual joystick driven by the configured trigger and settings.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{
    AbsoluteAxisCode, AttributeSet, BusType, Device, EventType, InputEvent, InputId, KeyCode,
    RelativeAxisCode,
};

const JOYSTICK_NAME: &str = "M2J Virtual Joystick";
// uinput devices and their names are global, so fake-device tests must not run concurrently.
static TEST_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TempConfig {
    dir: PathBuf,
    path: PathBuf,
}

impl TempConfig {
    fn new(contents: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("m2j-pipeline-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, contents).unwrap();
        Self { dir, path }
    }
}

impl Drop for TempConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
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
    buttons.insert(KeyCode::BTN_SIDE);
    buttons.insert(KeyCode::BTN_EXTRA);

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
    if wait_open_device("M2J Test Mouse", Duration::from_secs(5)).is_none() {
        panic!("fake mouse never became openable");
    }
    (path, mouse)
}

fn fake_keyboard() -> VirtualDevice {
    let mut keys = AttributeSet::<KeyCode>::new();
    keys.insert(KeyCode::KEY_LEFTALT);

    let keyboard = VirtualDevice::builder()
        .unwrap()
        .name("M2J Test Keyboard")
        .input_id(InputId::new(BusType::BUS_USB, 0x1234, 0x5679, 1))
        .with_keys(&keys)
        .unwrap()
        .build()
        .unwrap();

    if wait_open_device("M2J Test Keyboard", Duration::from_secs(5)).is_none() {
        panic!("fake keyboard never became openable");
    }
    keyboard
}

struct Run {
    child: KillOnDrop,
    lines: mpsc::Receiver<String>,
}

fn spawn_m2j(device: Option<&Path>, config_path: &Path, extra: &[&str]) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_m2j"));
    command.arg("--headless").arg("--config").arg(config_path);
    if let Some(device) = device {
        command.arg("--device").arg(device);
    }
    let mut child = command
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    Run {
        child: KillOnDrop(child),
        lines,
    }
}

fn expect_line(rx: &mpsc::Receiver<String>, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) if line.contains(needle) => return,
            Ok(_) => {}
            Err(err) => panic!("expected stdout line containing {needle:?}: {err}"),
        }
    }
}

fn joystick_reader() -> (Device, mpsc::Receiver<InputEvent>, thread::JoinHandle<()>) {
    let (_, joystick) =
        wait_open_device(JOYSTICK_NAME, Duration::from_secs(5)).expect("m2j created no joystick");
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
    (
        Device::open(find_device(JOYSTICK_NAME).unwrap()).unwrap(),
        rx,
        reader,
    )
}

fn axis_event(axis: RelativeAxisCode, delta: i32) -> InputEvent {
    InputEvent::new(EventType::RELATIVE.0, axis.0, delta)
}

fn key_event(key: KeyCode, value: i32) -> InputEvent {
    InputEvent::new(EventType::KEY.0, key.0, value)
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

fn expect_nonzero_abs_x(rx: &mpsc::Receiver<InputEvent>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(event)
                if event.event_type() == EventType::ABSOLUTE
                    && event.code() == AbsoluteAxisCode::ABS_X.0
                    && event.value() != 0 =>
            {
                return;
            }
            Ok(_) => {}
            Err(err) => panic!("expected nonzero ABS_X deflection: {err}"),
        }
    }
}

fn expect_silence(rx: &mpsc::Receiver<InputEvent>, duration: Duration) {
    let deadline = Instant::now() + duration;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(event) if event.event_type() == EventType::SYNCHRONIZATION => {}
            Ok(event) => panic!("unexpected joystick event while inactive: {event:?}"),
            Err(mpsc::RecvTimeoutError::Timeout) => return,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[test]
fn toggle_trigger_grabs_maps_and_releases_mouse() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mouse_path, mut mouse) = fake_mouse();
    let config = TempConfig::new(
        r#"
version = 2
trigger = "BTN_SIDE"
trigger_mode = "toggle"
coupled = false
sensitivity_x = 2.0
sensitivity_y = 2.0
polling_hz = 500
"#,
    );

    let run = spawn_m2j(Some(&mouse_path), &config.path, &[]);
    let (joystick, rx, reader) = joystick_reader();

    // M2J's own generic joystick identity with only the axes and buttons it actually emits.
    let id = joystick.input_id();
    assert_eq!((id.vendor(), id.product()), (0x4d32, 0x4a32));
    let axes = joystick.supported_absolute_axes().unwrap();
    assert_eq!(axes.iter().count(), 2);
    assert!(axes.contains(AbsoluteAxisCode::ABS_X));
    assert!(axes.contains(AbsoluteAxisCode::ABS_Y));
    let buttons = joystick.supported_keys().unwrap();
    assert_eq!(buttons.iter().count(), 5);

    // udev must tag it as a joystick, otherwise Steam/games won't treat it as one.
    let joystick_path = find_device(JOYSTICK_NAME).unwrap();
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

    // Inactive: motion and buttons must not reach the joystick.
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    mouse.emit(&[key_event(KeyCode::BTN_LEFT, 1)]).unwrap();
    expect_silence(&rx, Duration::from_millis(80));
    mouse.emit(&[key_event(KeyCode::BTN_LEFT, 0)]).unwrap();

    // Trigger toggles on.
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "active");
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();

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

    // LMB becomes joystick button 0
    mouse.emit(&[key_event(KeyCode::BTN_LEFT, 1)]).unwrap();
    expect_event(&rx, EventType::KEY, KeyCode::BTN_TRIGGER.0, 1);
    mouse.emit(&[key_event(KeyCode::BTN_LEFT, 0)]).unwrap();
    expect_event(&rx, EventType::KEY, KeyCode::BTN_TRIGGER.0, 0);

    // Trigger toggles off: stick recenters, then motion is ignored again.
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "inactive");
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 0);
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_Y.0, 0);
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();

    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    expect_silence(&rx, Duration::from_millis(80));

    drop(run); // kills m2j -> virtual device removed
    let _ = reader.join();
    let _ = joystick;
}

#[test]
fn hold_mode_combo_can_span_mouse_and_keyboard() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mouse_path, mut mouse) = fake_mouse();
    let mut keyboard = fake_keyboard();
    let config = TempConfig::new(
        r#"
version = 2
trigger = "KEY_LEFTALT+BTN_SIDE"
trigger_mode = "hold"
coupled = false
sensitivity_x = 2.0
sensitivity_y = 2.0
polling_hz = 500
"#,
    );

    let run = spawn_m2j(Some(&mouse_path), &config.path, &[]);
    let (_, rx, reader) = joystick_reader();

    // Partial combo does nothing.
    keyboard
        .emit(&[key_event(KeyCode::KEY_LEFTALT, 1)])
        .unwrap();
    expect_silence(&rx, Duration::from_millis(80));

    // Completing the combo activates while held.
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "active");

    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 320);

    // Releasing either key releases the mouse and recenters.
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();
    expect_line(&run.lines, "inactive");
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 0);

    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    expect_silence(&rx, Duration::from_millis(80));
    keyboard
        .emit(&[key_event(KeyCode::KEY_LEFTALT, 0)])
        .unwrap();

    drop(run);
    let _ = reader.join();
}

#[test]
fn coupled_mode_springs_back_while_active() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mouse_path, mut mouse) = fake_mouse();
    let config = TempConfig::new(
        r#"
version = 2
trigger = "BTN_SIDE"
trigger_mode = "toggle"
coupled = true
center_speed_x = 0.99
center_speed_y = 0.99
polling_hz = 60
"#,
    );

    let run = spawn_m2j(Some(&mouse_path), &config.path, &[]);
    let (_, rx, reader) = joystick_reader();

    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "active");
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();

    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 100)])
        .unwrap();
    expect_nonzero_abs_x(&rx);
    // Still active (trigger never toggled again), yet the stick springs back to center.
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 0);

    drop(run);
    let _ = reader.join();
}

#[test]
fn mouse_disconnect_recenters_and_exits() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mouse_path, mut mouse) = fake_mouse();
    let config = TempConfig::new(
        r#"
version = 2
trigger = "BTN_SIDE"
trigger_mode = "toggle"
coupled = false
polling_hz = 500
"#,
    );

    let mut run = spawn_m2j(Some(&mouse_path), &config.path, &[]);
    let (_, rx, reader) = joystick_reader();

    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "active");
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 100)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 1600);

    drop(mouse);
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 0);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if run.child.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "m2j did not exit after mouse disconnect"
        );
        thread::sleep(Duration::from_millis(20));
    }

    drop(run);
    let _ = reader.join();
}

#[test]
fn saved_mouse_is_remembered_and_name_checked() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mouse_path, mut mouse) = fake_mouse();
    let config = TempConfig::new(
        r#"
version = 2
trigger = "BTN_SIDE"
trigger_mode = "toggle"
coupled = false
sensitivity_x = 2.0
sensitivity_y = 2.0
polling_hz = 500

[mouse]
path = "/dev/input/m2j-stale-event"
name = "M2J Test Mouse"
"#,
    );

    // No --device: the stale path is ignored but the saved name finds this fake mouse.
    let run = spawn_m2j(None, &config.path, &[]);
    let (_, rx, reader) = joystick_reader();
    expect_line(&run.lines, &mouse_path.display().to_string());

    let saved = std::fs::read_to_string(&config.path).unwrap();
    assert!(
        saved.contains(&format!("path = \"{}\"", mouse_path.display())),
        "saved config did not update the mouse path:\n{saved}"
    );
    assert!(saved.contains("name = \"M2J Test Mouse\""));

    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 1)]).unwrap();
    expect_line(&run.lines, "active");
    mouse.emit(&[key_event(KeyCode::BTN_SIDE, 0)]).unwrap();
    mouse
        .emit(&[axis_event(RelativeAxisCode::REL_X, 10)])
        .unwrap();
    expect_event(&rx, EventType::ABSOLUTE, AbsoluteAxisCode::ABS_X.0, 320);

    drop(run);
    let _ = reader.join();
}
