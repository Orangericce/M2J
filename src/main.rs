mod capture;
mod config;
mod engine;
mod mapping;
mod output;
mod trigger;
mod ui;
mod worker;

use std::collections::HashSet;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use evdev::KeyCode;

use crate::config::{Config, SavedMouse, TriggerMode};
use crate::engine::{Engine, Notice, poll_timeout_ms};
use crate::trigger::{Trigger, combo_complete};

const USAGE: &str = "\
m2j — mouse to virtual joystick (Phase 3)

USAGE:
    m2j [OPTIONS]

OPTIONS:
    -l, --list                     List input devices and exit
    -d, --device <PATH|NAME>       Mouse to grab (default: last selected mouse, else auto-pick)
    -c, --config <PATH>            Config file (default: ~/.config/m2j/config.toml)
    -s, --sensitivity <F>          Set the general sensitivity, > 0
        --trigger <COMBO>          Trigger keys, e.g. Left Alt+Space or BTN_SIDE; empty clears
        --trigger-mode <MODE>      toggle (default) or hold
        --preset <NAME>            Load a named preset from the config file and remember it
        --save-preset <NAME>       Save the effective settings as a named preset and exit
        --import-preset <FILE>     Import a settings TOML file as a preset named after its file and exit
        --headless                 Run the headless core loop (stdout status, Ctrl+C quits)
    -h, --help                     Show this help

The windowed Rune UI is the default. Rune tooling flags such as --snap, --tree and --script
are accepted and passed through to Rune; pass a bare -- before other arguments.
The config file holds every setting (trigger, trigger_mode, coupled, center_speed,
sensitivity, deadzone, invert_x/y, smoothing, polling_hz), the last selected mouse and
named presets. The default trigger is Left Alt+Space. The joystick is created at
startup; the mouse stays free until the trigger activates it, then is grabbed and
re-centered on every deactivation. Ctrl+C quits and releases everything.
";

#[derive(Debug, Default)]
struct Args {
    headless: bool,
    list: bool,
    device: Option<String>,
    config: Option<PathBuf>,
    sensitivity: Option<f64>,
    trigger: Option<String>,
    trigger_mode: Option<TriggerMode>,
    preset: Option<String>,
    save_preset: Option<String>,
    import_preset: Option<PathBuf>,
    /// Rune tooling flags only, forwarded to Rune via `App::args`.
    rune_args: Vec<String>,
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

    let config_path = match args.config.clone() {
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
        Some(name) => {
            let preset = config.load_preset(name)?;
            // Remember the loaded preset so the UI reopens with it.
            config.loaded_preset = Some(name.clone());
            config.save(&config_path)?;
            preset
        }
        None => config.settings.clone(),
    };
    if let Some(sensitivity) = args.sensitivity {
        settings.sensitivity = sensitivity;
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

    if args.headless {
        run_headless(&config_path, config, settings, args.device.as_deref())?;
        return Ok(());
    }

    let rune_headless = rune_headless_args(&args.rune_args);
    ui::run(
        config_path,
        config,
        settings,
        args.device,
        args.rune_args,
        rune_headless,
    );
    Ok(())
}

fn run_headless(
    config_path: &Path,
    mut config: Config,
    settings: config::Settings,
    device: Option<&str>,
) -> Result<()> {
    let trigger = Trigger::parse(&settings.trigger)?;
    let saved_mouse = config
        .mouse
        .as_ref()
        .map(|saved| (saved.path.as_str(), saved.name.as_str()));
    let (mouse_path, mut mouse) = capture::open_mouse(device, saved_mouse)?;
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
            .save(config_path)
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
    let mut engine = Engine::new(&settings, trigger);
    println!(
        "inactive — mouse free ({}) — Ctrl+C quits",
        crate::worker::trigger_detail(&label)
    );

    // Ctrl+C terminates the process; the kernel releases the grab and destroys the uinput
    // device when the file descriptors close, so no signal handler is needed.
    let poll_interval = Duration::from_secs_f64(1.0 / f64::from(settings.polling_hz));
    let mut last_tick = Instant::now();
    let mut next_tick = last_tick + poll_interval;
    let mut pressed_sets: Vec<HashSet<KeyCode>> = vec![HashSet::new(); 1 + watchers.len()];

    loop {
        // Only the polling loop needs a timer; while inactive poll blocks until a trigger key.
        let timeout = if engine.is_active() {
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
                        print_notices(&mut engine);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    if engine.is_active() {
                        let _ = engine.deactivate(&mut mouse, &mut joystick, false);
                        print_notices(&mut engine);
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
                    print_notices(&mut engine);
                }
            }
        }

        if !dead_watchers.is_empty() {
            for index in dead_watchers.into_iter().rev() {
                watchers.remove(index);
                pressed_sets.remove(index + 1);
            }
            let combo_now = combo_complete(engine.trigger_keys(), &pressed_sets);
            engine.set_combo_was_down(combo_now);
            if engine.mode() == TriggerMode::Hold && engine.is_active() && !combo_now {
                engine.deactivate(&mut mouse, &mut joystick, true)?;
                print_notices(&mut engine);
            }
        }

        if engine.is_active() {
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

fn print_notices(engine: &mut Engine) {
    for notice in engine.take_notices() {
        match notice {
            Notice::Active { label } => {
                println!(
                    "active — mouse grabbed ({})",
                    crate::worker::trigger_detail(&label)
                )
            }
            Notice::Inactive { label } => {
                println!(
                    "inactive — mouse released ({})",
                    crate::worker::trigger_detail(&label)
                )
            }
            Notice::GrabFailed { error } => {
                eprintln!("m2j: cannot grab mouse ({error}); staying inactive")
            }
            Notice::UngrabFailed { error } => {
                eprintln!("m2j: failed to release mouse grab ({error})")
            }
        }
    }
}

/// Returns `None` when `--help` was requested.
fn parse_args() -> Result<Option<Args>> {
    parse_args_from(std::env::args().skip(1))
}

fn parse_args_from<I>(raw: I) -> Result<Option<Args>>
where
    I: IntoIterator<Item = String>,
{
    let raw: Vec<String> = raw.into_iter().collect();
    let mut parsed = Args::default();
    let mut index = 0;
    while index < raw.len() {
        let arg = raw[index].clone();
        if arg == "--" {
            parsed.rune_args.push(arg);
            parsed.rune_args.extend(raw[index + 1..].iter().cloned());
            break;
        }
        match arg.as_str() {
            "-l" | "--list" => parsed.list = true,
            "-d" | "--device" => {
                index += 1;
                parsed.device = Some(raw.get(index).context("--device needs a value")?.clone());
            }
            "-c" | "--config" => {
                index += 1;
                parsed.config = Some(PathBuf::from(
                    raw.get(index).context("--config needs a value")?,
                ));
            }
            "-s" | "--sensitivity" => {
                index += 1;
                let raw_value = raw.get(index).context("--sensitivity needs a value")?;
                let value: f64 = raw_value
                    .parse()
                    .with_context(|| format!("invalid sensitivity {raw_value:?}"))?;
                if !value.is_finite() || value <= 0.0 {
                    bail!("sensitivity must be a finite number > 0");
                }
                parsed.sensitivity = Some(value);
            }
            "--trigger" => {
                index += 1;
                parsed.trigger = Some(raw.get(index).context("--trigger needs a value")?.clone());
            }
            "--trigger-mode" => {
                index += 1;
                let raw_mode = raw.get(index).context("--trigger-mode needs a value")?;
                parsed.trigger_mode = Some(match raw_mode.to_ascii_lowercase().as_str() {
                    "toggle" => TriggerMode::Toggle,
                    "hold" => TriggerMode::Hold,
                    _ => bail!("trigger mode must be toggle or hold"),
                });
            }
            "--preset" => {
                index += 1;
                parsed.preset = Some(raw.get(index).context("--preset needs a value")?.clone());
            }
            "--save-preset" => {
                index += 1;
                parsed.save_preset = Some(
                    raw.get(index)
                        .context("--save-preset needs a value")?
                        .clone(),
                );
            }
            "--import-preset" => {
                index += 1;
                parsed.import_preset = Some(PathBuf::from(
                    raw.get(index).context("--import-preset needs a value")?,
                ));
            }
            "--headless" => parsed.headless = true,
            "-h" | "--help" => return Ok(None),
            other => {
                let flags = rune::tooling::flags();
                let Some(spec) = rune_flag_spec(other, flags) else {
                    bail!("unknown argument {other:?} (try --help)");
                };
                parsed.rune_args.push(arg.clone());
                let (_, inline) = split_long_flag(other);
                if inline.is_none() {
                    match spec.value {
                        rune::tooling::FlagValue::None => {}
                        rune::tooling::FlagValue::Required(_) => {
                            index += 1;
                            let value = raw
                                .get(index)
                                .with_context(|| format!("{} needs a value", spec.name))?;
                            parsed.rune_args.push(value.clone());
                        }
                        rune::tooling::FlagValue::Optional(_)
                            if raw
                                .get(index + 1)
                                .is_some_and(|next| !next.starts_with('-')) =>
                        {
                            index += 1;
                            parsed.rune_args.push(raw[index].clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        index += 1;
    }
    Ok(Some(parsed))
}

fn split_long_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((name, value)) if name.starts_with("--") => (name, Some(value)),
        _ => (arg, None),
    }
}

fn rune_flag_spec<'a>(
    arg: &str,
    flags: &'a [rune::tooling::FlagSpec],
) -> Option<&'a rune::tooling::FlagSpec> {
    let (name, _) = split_long_flag(arg);
    let alias = name.strip_prefix("--rune-").map(|stem| {
        if stem == "help" {
            "--help".to_string()
        } else {
            format!("--{stem}")
        }
    });
    flags.iter().find(|spec| {
        spec.name == name || spec.short == Some(name) || alias.as_deref() == Some(spec.name)
    })
}

/// Whether the forwarded Rune arguments select a headless tooling run (matching `Args::headless`).
fn rune_headless_args(argv: &[String]) -> bool {
    let flags = rune::tooling::flags();
    let mut native = false;
    let mut inspect_socket = false;
    let mut realtime = false;
    let mut headless = false;
    let mut headless_if_not_native = false;
    let mut index = 0;
    while index < argv.len() {
        let arg = &argv[index];
        if arg == "--" {
            break;
        }
        let (name, inline) = split_long_flag(arg);
        let alias = name.strip_prefix("--rune-").map(|stem| {
            if stem == "help" {
                "--help".to_string()
            } else {
                format!("--{stem}")
            }
        });
        let spec = flags.iter().find(|spec| {
            spec.name == name || spec.short == Some(name) || alias.as_deref() == Some(spec.name)
        });
        if let Some(spec) = spec {
            let takes_value = match spec.value {
                rune::tooling::FlagValue::None => false,
                rune::tooling::FlagValue::Required(_) => true,
                rune::tooling::FlagValue::Optional(_) => {
                    inline.is_none()
                        && argv
                            .get(index + 1)
                            .is_some_and(|next| !next.starts_with('-'))
                }
                _ => false,
            };
            if takes_value && inline.is_none() {
                index += 1;
            }
            match spec.name {
                "--native" => native = true,
                "--inspect-socket" => inspect_socket = true,
                "--realtime" => realtime = true,
                "--snap" | "--plan" | "--tree" | "--html" | "--video" | "--strip"
                | "--list-scenes" | "--list-stories" | "--until-idle" | "--max-duration"
                | "--clip-out" | "--first-pixels" | "--list-windows" | "--desktop"
                | "--snap-on-patch" => headless = true,
                "--script" | "--trace" | "--frames" | "--duration" | "--out" => {
                    headless_if_not_native = true
                }
                _ => {}
            }
        }
        index += 1;
    }
    headless || (headless_if_not_native && !native) || (inspect_socket && realtime && !native)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headless_and_rune_flags_separately() {
        let args = parse_args_from(
            [
                "--headless",
                "--config",
                "x.toml",
                "--snap",
                "out.png",
                "--tree=tree.json",
                "--device",
                "/dev/input/event3",
            ]
            .map(String::from),
        )
        .unwrap()
        .unwrap();
        assert!(args.headless);
        assert_eq!(args.config.as_deref(), Some(Path::new("x.toml")));
        assert_eq!(args.device.as_deref(), Some("/dev/input/event3"));
        assert_eq!(
            args.rune_args,
            vec!["--snap", "out.png", "--tree=tree.json"]
        );
    }

    #[test]
    fn rune_headless_matches_tooling_flags() {
        let s = |items: &[&str]| -> Vec<String> { items.iter().map(|x| x.to_string()).collect() };
        assert!(rune_headless_args(&s(&["--snap", "out.png"])));
        assert!(rune_headless_args(&s(&["--tree=out.json"])));
        assert!(rune_headless_args(&s(&["--rune-snap", "out.png"])));
        assert!(rune_headless_args(&s(&["--script", "s.json"])));
        assert!(rune_headless_args(&s(&["--trace", "t.jsonl"])));
        assert!(rune_headless_args(&s(&["--frames", "10"])));
        assert!(rune_headless_args(&s(&["--duration", "2"])));
        assert!(rune_headless_args(&s(&["--out", "x.png"])));
        assert!(rune_headless_args(&s(&["--list-scenes"])));
        assert!(!rune_headless_args(&s(&["--native", "--trace", "t.jsonl"])));
        assert!(rune_headless_args(&s(&[
            "--realtime",
            "--inspect-socket",
            "sock"
        ])));
        assert!(!rune_headless_args(&s(&[
            "--realtime",
            "--native",
            "--inspect-socket",
            "sock"
        ])));
        assert!(!rune_headless_args(&s(&["--device", "mouse"])));
        assert!(!rune_headless_args(&s(&["--"])));
    }

    #[test]
    fn unknown_arguments_still_error() {
        assert!(parse_args_from(["--wat".to_string()]).is_err());
    }

    #[test]
    fn bare_double_dash_stops_m2j_parsing() {
        let args = parse_args_from(["--", "--device", "mouse"].map(String::from))
            .unwrap()
            .unwrap();
        assert_eq!(args.device, None);
        assert_eq!(args.rune_args, vec!["--", "--device", "mouse"]);
    }
}
