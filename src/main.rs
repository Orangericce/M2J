mod capture;
mod config;
mod mapping;
mod output;
mod trigger;

use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode, Device, EventSummary, EventType, InputEvent, KeyCode};

use crate::config::{Config, SavedMouse, TriggerMode};
use crate::mapping::Stick;
use crate::trigger::{Trigger, combo_complete};

const USAGE: &str = "\
m2j — mouse to virtual joystick (headless core, Phase 2)

USAGE:
    m2j [OPTIONS]

OPTIONS:
    -l, --list                     List input devices and exit
    -d, --device <PATH|NAME>       Mouse to grab (default: last selected mouse, else auto-pick)
    -c, --config <PATH>            Config file (default: ~/.config/m2j/config.toml)
    -s, --sensitivity <F>          Override sensitivity for both axes, > 0
        --trigger <COMBO>          Trigger keys, e.g. KEY_LEFTALT+KEY_SPACE or BTN_SIDE
        --trigger-mode <MODE>      toggle (default) or hold
        --preset <NAME>            Load a named preset from the config file
        --save-preset <NAME>       Save the effective settings as a named preset and exit
        --import-preset <FILE>     Import a settings TOML file as a preset named after its file and exit
    -h, --help                     Show this help

The config file holds every setting (trigger, trigger_mode, coupled, center_speed_x/y,
sensitivity_x/y, deadzone, invert_x/y, smoothing, polling_hz), the last selected mouse and
named presets. The default trigger is KEY_LEFTALT+KEY_SPACE. The joystick is created at
startup; the mouse stays free until the trigger activates it, then is grabbed and
re-centered on every deactivation. Ctrl+C quits and releases everything.
";

struct Args {
    list: bool,
    device: Option<String>,
    config: Option<PathBuf>,
    sensitivity: Option<f64>,
    trigger: Option<String>,
    trigger_mode: Option<TriggerMode>,
    preset: Option<String>,
    save_preset: Option<String>,
    import_preset: Option<PathBuf>,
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
        let config_path = match &args.config {
            Some(path) => Some(path.clone()),
            None => config::default_path().ok(),
        };
        let saved = config_path
            .filter(|path| path.exists())
            .and_then(|path| Config::load_or_init(&path).ok())
            .and_then(|config| config.mouse);
        let selected = capture::pick_mouse_path(
            &devices,
            saved
                .as_ref()
                .map(|mouse| (mouse.path.as_str(), mouse.name.as_str())),
        );
        for info in devices {
            let marker = match (info.is_mouse, selected.as_ref() == Some(&info.path)) {
                (true, true) => "  [mouse, selected]",
                (true, false) => "  [mouse]",
                _ => "",
            };
            println!("{:<20} {}{marker}", info.path.display(), info.name);
        }
        return Ok(());
    }

    let config_path = match args.config {
        Some(path) => path,
        None => config::default_path()?,
    };
    let mut config = Config::load_or_init(&config_path)?;

    if let Some(file) = &args.import_preset {
        let name = config.import_preset(file)?;
        config.save(&config_path)?;
        println!("imported preset {name:?} into {}", config_path.display());
        return Ok(());
    }

    let mut settings = match &args.preset {
        Some(name) => config.load_preset(name)?,
        None => config.settings.clone(),
    };
    if let Some(sensitivity) = args.sensitivity {
        settings.sensitivity_x = sensitivity;
        settings.sensitivity_y = sensitivity;
    }
    if let Some(spec) = &args.trigger {
        settings.trigger = spec.clone();
    }
    if let Some(mode) = args.trigger_mode {
        settings.trigger_mode = mode;
    }
    settings.validate()?;

    if let Some(name) = &args.save_preset {
        config.save_preset(name, settings)?;
        config.save(&config_path)?;
        println!("saved preset {name:?} to {}", config_path.display());
        return Ok(());
    }

    let trigger = Trigger::parse(&settings.trigger)?;
    let saved_mouse = config
        .mouse
        .as_ref()
        .map(|saved| (saved.path.as_str(), saved.name.as_str()));
    let (mouse_path, mut mouse) = capture::open_mouse(args.device.as_deref(), saved_mouse)?;
    let mouse_name = mouse.name().unwrap_or("(unknown)").to_string();
    println!("mouse:    {} ({mouse_name})", mouse_path.display());

    let canonical_path = std::fs::canonicalize(&mouse_path).unwrap_or_else(|_| mouse_path.clone());
    let selection = SavedMouse {
        path: canonical_path.to_string_lossy().into_owned(),
        name: mouse_name,
    };
    if config.mouse.as_ref() != Some(&selection) {
        config.mouse = Some(selection);
        config
            .save(&config_path)
            .with_context(|| format!("cannot save mouse selection to {}", config_path.display()))?;
    }

    let mut watchers = capture::open_trigger_devices(&mouse_path, trigger.keys());
    let mut joystick = output::create_joystick()?;
    match output::device_node(&mut joystick) {
        Some(node) => println!("joystick: {} ({})", node.display(), output::DEVICE_NAME),
        None => println!("joystick: {}", output::DEVICE_NAME),
    }

    for device in std::iter::once(&mouse).chain(watchers.iter()) {
        device
            .set_nonblocking(true)
            .context("cannot set input device non-blocking")?;
    }

    let label = trigger.label();
    let mut engine = Engine {
        trigger,
        mode: settings.trigger_mode,
        label: label.clone(),
        active: false,
        combo_was_down: false,
        stick: Stick::new(&settings),
        joystick_buttons: HashSet::new(),
        last_out: (0, 0),
    };
    println!("inactive — mouse free (trigger {label}) — Ctrl+C quits");

    // Ctrl+C terminates the process; the kernel releases the grab and destroys the uinput
    // device when the file descriptors close, so no signal handler is needed.
    let poll_interval = Duration::from_secs_f64(1.0 / f64::from(settings.polling_hz));
    let mut last_tick = Instant::now();
    let mut next_tick = last_tick + poll_interval;
    let mut pressed_sets: Vec<HashSet<KeyCode>> = vec![HashSet::new(); 1 + watchers.len()];

    loop {
        // Only the polling loop needs a timer; while inactive poll blocks until a trigger key.
        let timeout = if engine.active {
            poll_timeout_ms(next_tick.saturating_duration_since(Instant::now()))
        } else {
            -1
        };
        let mut fds = Vec::with_capacity(1 + watchers.len());
        fds.push(libc::pollfd {
            fd: mouse.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        for device in &watchers {
            fds.push(libc::pollfd {
                fd: device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err).context("poll on input devices failed");
        }

        if ready > 0 && fds[0].revents != 0 {
            match mouse.fetch_events().map(Iterator::collect::<Vec<_>>) {
                Ok(events) => {
                    for event in events {
                        engine.handle_event(
                            0,
                            event,
                            &mut pressed_sets,
                            &mut mouse,
                            &mut joystick,
                        )?;
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    if engine.active {
                        let _ = engine.deactivate(&mut mouse, &mut joystick, false);
                    }
                    eprintln!("m2j: mouse disconnected ({err}); exiting");
                    return Ok(());
                }
            }
        }

        let mut dead_watchers = Vec::new();
        if ready > 0 {
            for index in 0..watchers.len() {
                if fds[index + 1].revents == 0 {
                    continue;
                }
                let events = match watchers[index]
                    .fetch_events()
                    .map(Iterator::collect::<Vec<_>>)
                {
                    Ok(events) => events,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(err) => {
                        eprintln!("m2j: trigger device disconnected ({err}); removing watcher");
                        dead_watchers.push(index);
                        continue;
                    }
                };
                for event in events {
                    engine.handle_event(
                        index + 1,
                        event,
                        &mut pressed_sets,
                        &mut mouse,
                        &mut joystick,
                    )?;
                }
            }
        }

        if !dead_watchers.is_empty() {
            for index in dead_watchers.into_iter().rev() {
                watchers.remove(index);
                pressed_sets.remove(index + 1);
            }
            let combo_now = combo_complete(engine.trigger.keys(), &pressed_sets);
            engine.combo_was_down = combo_now;
            if engine.mode == TriggerMode::Hold && engine.active && !combo_now {
                engine.deactivate(&mut mouse, &mut joystick, true)?;
            }
        }

        if engine.active {
            let now = Instant::now();
            if now >= next_tick {
                let dt = now.duration_since(last_tick).as_secs_f64();
                engine.tick(&mut joystick, dt)?;
                last_tick = now;
                next_tick = now + poll_interval;
            }
        } else {
            last_tick = Instant::now();
            next_tick = last_tick + poll_interval;
        }
    }
}

struct Engine {
    trigger: Trigger,
    mode: TriggerMode,
    label: String,
    active: bool,
    combo_was_down: bool,
    stick: Stick,
    joystick_buttons: HashSet<KeyCode>,
    last_out: (i32, i32),
}

impl Engine {
    fn handle_event(
        &mut self,
        device_index: usize,
        event: InputEvent,
        pressed_sets: &mut [HashSet<KeyCode>],
        mouse: &mut Device,
        joystick: &mut VirtualDevice,
    ) -> Result<()> {
        match event.destructure() {
            EventSummary::Key(_, key, value) => {
                if self.trigger.is_trigger_key(key) {
                    match value {
                        1 => {
                            pressed_sets[device_index].insert(key);
                        }
                        0 => {
                            pressed_sets[device_index].remove(&key);
                        }
                        _ => {}
                    }
                    let combo_now = combo_complete(self.trigger.keys(), pressed_sets);
                    let want_active = match self.mode {
                        TriggerMode::Toggle => {
                            if combo_now && !self.combo_was_down {
                                !self.active
                            } else {
                                self.active
                            }
                        }
                        TriggerMode::Hold => combo_now,
                    };
                    self.combo_was_down = combo_now;
                    if want_active != self.active {
                        if want_active {
                            self.activate(mouse, joystick)?;
                        } else {
                            self.deactivate(mouse, joystick, true)?;
                        }
                    }
                } else if device_index == 0
                    && self.active
                    && let Some(button) = mapping::joystick_button(key)
                {
                    match value {
                        1 => {
                            self.joystick_buttons.insert(button);
                            emit_key(joystick, button, 1)?;
                        }
                        0 => {
                            self.joystick_buttons.remove(&button);
                            emit_key(joystick, button, 0)?;
                        }
                        _ => {}
                    }
                }
            }
            EventSummary::RelativeAxis(_, axis, delta) if device_index == 0 && self.active => {
                self.stick.add_motion(axis, delta);
            }
            _ => {}
        }
        Ok(())
    }

    fn activate(&mut self, mouse: &mut Device, joystick: &mut VirtualDevice) -> Result<()> {
        if let Err(err) = mouse.grab() {
            eprintln!("m2j: cannot grab mouse ({err}); staying inactive");
            return Ok(());
        }
        self.active = true;
        self.stick.reset();
        self.joystick_buttons.clear();
        self.last_out = (0, 0);
        joystick
            .emit(&[
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, 0),
                InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, 0),
            ])
            .context("failed to emit joystick events")?;
        println!("active — mouse grabbed (trigger {})", self.label);
        Ok(())
    }

    fn deactivate(
        &mut self,
        mouse: &mut Device,
        joystick: &mut VirtualDevice,
        release_grab: bool,
    ) -> Result<()> {
        let mut batch = vec![
            InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_X.0, 0),
            InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_Y.0, 0),
        ];
        for button in self.joystick_buttons.drain() {
            batch.push(InputEvent::new(EventType::KEY.0, button.0, 0));
        }
        joystick
            .emit(&batch)
            .context("failed to emit joystick events")?;
        self.active = false;
        self.stick.reset();
        self.last_out = (0, 0);
        if release_grab && let Err(err) = mouse.ungrab() {
            eprintln!("m2j: failed to release mouse grab ({err})");
        }
        println!("inactive — mouse released (trigger {})", self.label);
        Ok(())
    }

    fn tick(&mut self, joystick: &mut VirtualDevice, dt: f64) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let (x, y) = self.stick.tick(dt);
        let mut batch = Vec::with_capacity(2);
        if x != self.last_out.0 {
            batch.push(InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_X.0,
                x,
            ));
            self.last_out.0 = x;
        }
        if y != self.last_out.1 {
            batch.push(InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_Y.0,
                y,
            ));
            self.last_out.1 = y;
        }
        if !batch.is_empty() {
            joystick
                .emit(&batch)
                .context("failed to emit joystick events")?;
        }
        Ok(())
    }
}

fn emit_key(joystick: &mut VirtualDevice, button: KeyCode, value: i32) -> Result<()> {
    joystick
        .emit(&[InputEvent::new(EventType::KEY.0, button.0, value)])
        .context("failed to emit joystick events")
}

fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    let micros = remaining.as_micros();
    if micros == 0 {
        return 0;
    }
    micros.div_ceil(1000).min(libc::c_int::MAX as u128) as libc::c_int
}

/// Returns `None` when `--help` was requested.
fn parse_args() -> Result<Option<Args>> {
    let mut parsed = Args {
        list: false,
        device: None,
        config: None,
        sensitivity: None,
        trigger: None,
        trigger_mode: None,
        preset: None,
        save_preset: None,
        import_preset: None,
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-l" | "--list" => parsed.list = true,
            "-d" | "--device" => {
                parsed.device = Some(args.next().context("--device needs a value")?)
            }
            "-c" | "--config" => {
                parsed.config = Some(PathBuf::from(
                    args.next().context("--config needs a value")?,
                ))
            }
            "-s" | "--sensitivity" => {
                let raw = args.next().context("--sensitivity needs a value")?;
                let value: f64 = raw
                    .parse()
                    .with_context(|| format!("invalid sensitivity {raw:?}"))?;
                if !value.is_finite() || value <= 0.0 {
                    bail!("sensitivity must be a finite number > 0");
                }
                parsed.sensitivity = Some(value);
            }
            "--trigger" => parsed.trigger = Some(args.next().context("--trigger needs a value")?),
            "--trigger-mode" => {
                let raw = args.next().context("--trigger-mode needs a value")?;
                parsed.trigger_mode = Some(match raw.to_ascii_lowercase().as_str() {
                    "toggle" => TriggerMode::Toggle,
                    "hold" => TriggerMode::Hold,
                    _ => bail!("trigger mode must be toggle or hold"),
                });
            }
            "--preset" => parsed.preset = Some(args.next().context("--preset needs a value")?),
            "--save-preset" => {
                parsed.save_preset = Some(args.next().context("--save-preset needs a value")?)
            }
            "--import-preset" => {
                parsed.import_preset = Some(PathBuf::from(
                    args.next().context("--import-preset needs a value")?,
                ))
            }
            "-h" | "--help" => return Ok(None),
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }

    Ok(Some(parsed))
}
