# M2J — Mouse 2 Joystick

Turn your mouse into a virtual joystick on Linux, so it can be used as a flight stick in games
like DCS — and any other game that reads joystick input, including Steam (native and Proton).

**Status: pre-alpha.** Phases 1–3 work: the headless input pipeline, the behaviour core and the
windowed Rune UI (live visualizer, settings, trigger capture, preset manager, mouse picker) are
covered by unit and fake-device tests; Phases 1–2 have been tested in War Thunder. The UI has had
its post-Phase-3 polish pass. See [Roadmap](#roadmap).

## Goals

- **Real joystick output**: the mouse becomes a virtual joystick device (`/dev/input/js*`) that
  every game and Steam recognizes — no per-game plugins, no X11-only tricks.
- **As lightweight as possible** — but never at the expense of features or UI quality/smoothness.
- **Native Linux, Wayland-first**: works under Hyprland, GNOME Wayland, KDE and X11 alike.
- **Configurable**: sensitivity, deadzone, centering, trigger, presets.

## How it works

M2J reads raw mouse events from the kernel input layer (evdev) and re-emits them as a virtual
joystick (uinput):

```
physical mouse ──evdev grab──▶ M2J ──mapping──▶ uinput virtual joystick ──▶ game / Steam
```

Because it operates below the display server, it is compositor-agnostic — Hyprland quirks with
window resizing affect only the UI layer, never the input pipeline.

A **trigger** (any key, mouse button or combo, captured in the app) toggles joystick mode from
anywhere — even while unfocused — via an evdev watcher, so it works on every compositor. In
joystick mode the mouse is grabbed exclusively (the cursor stops moving) and its motion becomes
joystick deflection: mouse down = stick back, left/right natural. Deactivating re-centers the stick.

The UI is built with [Rune](https://github.com/anomalyco/rune), a GPU-rendered Rust UI framework
that draws nothing when idle.

## Features (planned, settled)

**Joystick behaviour (headless core done in Phase 2)**
- Identifies as its own generic joystick (`4d32:4a32`, 2 axes, 5 buttons) so joystick setup
  sees exactly the controls M2J emits
- Mouse buttons mapped to standard joystick buttons (LMB = trigger/button 0, RMB = thumb/button 1,
  MMB = thumb 2/button 2, side = top/button 3, extra = top 2/button 4); trigger keys are reserved
  and not forwarded as joystick buttons
- Coupled (stick returns to center at *Center speed*) / Uncoupled (stays where you left it)
- Trigger toggle: Toggle (press on / press off) or Hold (on while held), any key/mouse button/combo
- Sensitivity (default 1.0) with optional per-axis percentages; Center speed with optional
  per-axis percentages
- Deadzone, Invert X / Invert Y, Smoothing, Polling rate (default 500 Hz), TOML config, presets
- Deactivating returns the stick to center; mouse disconnect deactivates automatically

**UI (Phase 3)**
- Live joystick visualizer: shows the virtual stick position even while inactive; renders
  nothing while the window is hidden or minimized
- Settings and trigger capture widget ("Set trigger": press any key, mouse button or combo;
  Del clears the trigger, Escape cancels)
- Click-to-type value readout beside every slider (click the value, type a new one); per-axis
  sensitivity and center speed as percentages of the general value via a persisted Individual
  toggle — off applies the general value to both axes, on restores your last per-axis values
- Presets: named, saved/loaded/deleted, imported and exported through native file dialogs;
  all settings included. A built-in "M2J Default" preset can be loaded and modified but not
  deleted. The loaded preset's name autofills the save box and is remembered across sessions;
  per-slider reset arrows appear only while a value differs from the loaded preset
- Mouse device picker; every setting auto-saved and restored on next launch

**Quality of life**
- Minimize to tray; tray menu (Show / Toggle joystick mode / Quit) and state icon
- Start minimized to tray; Launch at login (XDG autostart, works across desktops)
- Single instance
- Crash-safe: grab and virtual device die with the process
- Mouse disconnect → joystick mode deactivates automatically

**Parked for later**
- Response curve (exponent)
- Configurable button mapping
- Confirmation popup when a save overwrites an existing preset (currently overwrites silently)
- Per-app auto preset, CLI verbs, packaging (AUR), two-pane UI layout redesign
- Visualizer-only round gate: option to draw the reachable area as a circle (drawing only;
  stick motion stays square-axis)

## Requirements (Arch Linux)

```
sudo pacman -S --needed rust base-devel
```

Reading input devices and writing `/dev/uinput` requires membership in the `input` group:

```
sudo usermod -aG input $USER   # log out/in afterwards
```

## Usage

```
git clone git@github.com:Orangericce/M2J.git
cd M2J
cargo run --release -- --list        # list input devices, marks the mouse that will be used
cargo run --release                  # windowed UI (default); wait for the trigger
cargo run --release -- --headless    # headless core: stdout status, Ctrl+C quits
```

On first run the config file is created at `~/.config/m2j/config.toml` (or
`$XDG_CONFIG_HOME/m2j/config.toml`) with every setting at its default:

```toml
version = 4
trigger = "KEY_LEFTALT+KEY_SPACE"
trigger_mode = "toggle"   # toggle | hold
coupled = true
center_speed = 0.9
center_speed_x_pct = 100.0
center_speed_y_pct = 100.0
center_speed_individual = true
sensitivity = 1.0
sensitivity_x_pct = 100.0
sensitivity_y_pct = 100.0
sensitivity_individual = true
deadzone = 0.0
invert_x = false
invert_y = false
smoothing = 0.0
polling_hz = 500
```

Keep `version = 4` in the config; older configs (v3 without the Individual flags, v2, with
per-axis sensitivity and center speed, v1, where centering and smoothing were stored per 60 Hz
tick) are migrated automatically on load.

The selected mouse is remembered in the same config file (not part of presets):

```toml
[mouse]
path = "/dev/input/event9"
name = "Compx VXE NordicMouse 1K Dongle"
```

On launch, M2J uses the saved path only if that device still exists, is a mouse, and its name
matches. If the path is stale but a unique mouse with the saved name is connected at a new event
path, that mouse is used and the saved path updated; otherwise it auto-picks a mouse and saves
it. `--device` overrides and updates the saved selection. The UI has a mouse dropdown and shows
"Choose device" until a selection resolves; if the mouse disconnects, joystick mode deactivates
and the UI asks you to pick a device again instead of exiting.

- **trigger**: one evdev key name or a `+` combo, e.g. `KEY_LEFTALT+KEY_SPACE`,
  `KEY_LEFTALT+BTN_SIDE`, `KEY_F13`. Keyboard keys, mouse buttons and combos across devices
  are watched through evdev, so the trigger works on any compositor. The trigger press also
  reaches the focused app (pick one your games don't use) and trigger keys are not forwarded
  as joystick buttons. An empty trigger disables the joystick until a new one is set; in the UI,
  pressing Del during capture clears it.
- **trigger_mode**: `toggle` activates on press and deactivates on the next press; `hold` is
  active only while the trigger combo is held.
- **coupled**: `true` springs the stick back toward center at `center_speed` while active;
  `false` holds the stick where you left it. Deactivation always recenters.
- **center_speed**: fraction of remaining deflection removed per second (0..1, default 0.9;
  0.9 removes 90% per second, 1 snaps instantly, 0 disables centering). Based on real elapsed
  time, so feel does not change with polling rate or timer jitter. `center_speed_x_pct` and
  `center_speed_y_pct` scale it per axis as percentages of the general value (0..200, default
  100 each); `center_speed_individual` decides whether they apply at all — `false` uses the
  general value on both axes while keeping the percentages for later.
- **sensitivity**: general stick sensitivity (default 1.0). `sensitivity_x_pct` and
  `sensitivity_y_pct` scale it per axis as percentages of the general value (0..200, default
  100 each; 0 disables that axis); `sensitivity_individual` decides whether they apply at all
  (`false` = general value on both axes, percentages kept).
- **deadzone**: fraction of full axis ignored around center (0..0.95, default 0), with the
  remaining range rescaled.
- **smoothing**: fraction of previous output retained per second (0..<1, 0 = off; higher is
  smoother). Based on real elapsed time.
- **polling_hz**: timer-driven output/centering rate, 1..1000 Hz (default 500).

Options: `--list`, `--device <PATH|NAME>`, `--config <PATH>`, `--sensitivity <F>` (sets the
general sensitivity), `--trigger <COMBO>`, `--trigger-mode <toggle|hold>`, `--preset <NAME>`,
`--save-preset <NAME>`, `--import-preset <FILE>`, `--headless`, `--help`. Without `--headless`
the windowed Rune UI runs (the default); `--headless` runs the blocking core loop that prints
status to stdout. In the UI, CLI overrides such as `--sensitivity`, `--trigger` and `--preset`
apply to the running session; `--save-preset` and `--import-preset` still save and exit. Rune
tooling flags (`--snap`, `--tree`, `--script`, …) are accepted and forwarded to Rune in debug
builds; pass a bare `--` before other arguments.

Presets are stored under `[presets.<name>]` in the config file and include all settings.
`--save-preset <NAME>` saves the effective settings (config/preset plus CLI overrides) and
exits; `--import-preset <FILE>` imports a settings TOML file as a preset named after its file
stem and exits; `--preset <NAME>` loads one, remembers it as the loaded preset, and saves the
config. Every config also carries the built-in `M2J Default` preset (default values; loadable
and overwritable, not deletable). In the UI, presets are managed in the Presets section (save,
load, delete, and import/export through native file dialogs; exported files are versioned TOML
that migrate on import). The loaded preset persists: its name autofills the save box and the
reset controls restore its values instead of the built-in defaults. In headless mode, press
Ctrl+C to quit and release everything.

## Roadmap

- [x] Repository setup (README, license)
- [x] Phase 1 — headless pipeline proof: evdev mouse → uinput joystick (axis + buttons, udev-tagged
      joystick, fake-mouse end-to-end test); tested in War Thunder
- [x] Phase 2 — behaviour core: trigger, toggle/hold, coupled/uncoupled + center speed, deadzone,
      sensitivity, invert, smoothing, polling rate, TOML config, presets (unit + fake-device
      tests; tested in War Thunder)
- [x] Phase 3 — Rune UI: visualizer, settings, trigger capture widget, preset manager, mouse
      picker (layout and look decided after this phase)
- [ ] Phase 4 — tray, launch at login, Hyprland polish, udev rule, packaging (AUR)
- [ ] First release

## Notes

- DCS World on Linux runs through Proton; Proton games see uinput joysticks like any real stick.
- The virtual device presents as its own generic joystick (2 axes, 5 buttons), not an Xbox
  controller. Joystick/flight-sim setup sees exactly those controls; SDL_Gamepad/Steam Input
  auto-mapping won't recognise it as a known gamepad. An optional gamepad identity can be added
  later if Steam Input support is needed.
- Trigger detection is an evdev watcher, so the trigger combo also reaches the focused app when
  pressed — pick a combo your games don't use.

## License

[MIT](LICENSE)
