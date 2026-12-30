mod capture;
mod mapping;
mod output;

use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use evdev::{
    AbsoluteAxisCode, EventSummary, EventType, InputEvent, RelativeAxisCode, SynchronizationCode,
};

use crate::mapping::Mapping;

const USAGE: &str = "\
m2j — mouse to virtual joystick (headless core, Phase 1)

USAGE:
    m2j [OPTIONS]

OPTIONS:
    -l, --list                 List input devices and exit
    -d, --device <PATH|NAME>   Mouse to grab (default: first mouse found)
    -s, --sensitivity <F>      Axis sensitivity, > 0 (default: 1.0)
    -h, --help                 Show this help

While running, the mouse is grabbed: the cursor stops moving and its motion and buttons
become a virtual joystick named \"M2J Virtual Joystick\" (Xbox 360 compatible). Press Ctrl+C to stop.
";

struct Args {
    list: bool,
    device: Option<String>,
    sensitivity: f64,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("m2j: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let Some(args) = parse_args()? else {
        print!("{USAGE}");
        return Ok(());
    };

    if args.list {
        let devices = capture::list_devices();
        let default = capture::default_mouse_path(&devices);
        for info in devices {
            let marker = match (info.is_mouse, default.as_deref() == Some(&info.path)) {
                (true, true) => "  [mouse, default]",
                (true, false) => "  [mouse]",
                _ => "",
            };
            println!("{:<20} {}{marker}", info.path.display(), info.name);
        }
        return Ok(());
    }

    let (mouse_path, mut mouse) = capture::open_mouse(args.device.as_deref())?;
    let mouse_name = mouse.name().unwrap_or("(unknown)").to_string();
    println!("mouse:    {} ({mouse_name})", mouse_path.display());

    mouse.grab().with_context(|| {
        format!(
            "cannot grab {} (in use by another app?)",
            mouse_path.display()
        )
    })?;

    let mut joystick = output::create_joystick()?;
    match output::device_node(&mut joystick) {
        Some(node) => println!("joystick: {} ({})", node.display(), output::DEVICE_NAME),
        None => println!("joystick: {}", output::DEVICE_NAME),
    }
    println!("active — Ctrl+C stops and releases the mouse");

    // Ctrl+C terminates the process; the kernel releases the grab and destroys the uinput
    // device when the file descriptors close, so no signal handler is needed.
    let mut mapping = Mapping::new(args.sensitivity, args.sensitivity);
    let mut batch: Vec<InputEvent> = Vec::with_capacity(8);

    loop {
        let events = match mouse.fetch_events() {
            Ok(events) => events,
            Err(err) => {
                eprintln!("m2j: mouse disconnected ({err}); exiting");
                return Ok(());
            }
        };
        for event in events {
            match event.destructure() {
                EventSummary::RelativeAxis(_, axis, delta) => {
                    if let Some(value) = mapping.apply(axis, delta) {
                        let abs = match axis {
                            RelativeAxisCode::REL_X => AbsoluteAxisCode::ABS_X,
                            _ => AbsoluteAxisCode::ABS_Y,
                        };
                        batch.push(InputEvent::new(EventType::ABSOLUTE.0, abs.0, value));
                    }
                }
                EventSummary::Key(_, key, value) => {
                    if let Some(button) = mapping::joystick_button(key) {
                        batch.push(InputEvent::new(EventType::KEY.0, button.code(), value));
                    }
                }
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _)
                    if !batch.is_empty() =>
                {
                    joystick
                        .emit(&batch)
                        .context("failed to emit joystick events")?;
                    batch.clear();
                }
                _ => {}
            }
        }
    }
}

/// Returns `None` when `--help` was requested.
fn parse_args() -> Result<Option<Args>> {
    let mut parsed = Args {
        list: false,
        device: None,
        sensitivity: 1.0,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-l" | "--list" => parsed.list = true,
            "-d" | "--device" => {
                parsed.device = Some(args.next().context("--device needs a value")?)
            }
            "-s" | "--sensitivity" => {
                let raw = args.next().context("--sensitivity needs a value")?;
                let value: f64 = raw
                    .parse()
                    .with_context(|| format!("invalid sensitivity {raw:?}"))?;
                if !value.is_finite() || value <= 0.0 {
                    bail!("sensitivity must be a finite number > 0");
                }
                parsed.sensitivity = value;
            }
            "-h" | "--help" => return Ok(None),
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }

    Ok(Some(parsed))
}
